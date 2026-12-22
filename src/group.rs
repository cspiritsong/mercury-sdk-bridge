//! A process group for Mercury's Python host, so that the processes a plugin starts stop with it.
//!
//! The host starts as the leader of a new process group. sdk-bridge stops the whole group when the
//! host is dropped. A small guard process (`sdk-bridge __guard <group>`, in its own group) also
//! waits for its input pipe from sdk-bridge to close, which happens however sdk-bridge ends
//! (Ctrl-C, a kill, a crash), and then stops the group.
//!
//! The limits: a plugin process that leaves the group on purpose (a new session or group) is not
//! stopped. When sdk-bridge itself is killed, the system reaps the host at once, so the guard
//! works on a group whose leader may be gone; members are signalled by process ID, and a process
//! ID that is reused within milliseconds could get the signal. This is not a sandbox.

use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Where the `kill` program is looked for. std has no call to signal a process group.
const KILL: [&str; 2] = ["/usr/bin/kill", "/bin/kill"];
const STEP: Duration = Duration::from_millis(50);
const GRACE: Duration = Duration::from_secs(2);
const ROUND: Duration = Duration::from_millis(500);

/// From the text of /proc/<pid>/stat: is the process alive (not a zombie), and its group.
fn parse_stat(stat: &str) -> Option<(bool, u32)> {
    // The command name is in brackets and may hold spaces; the fields after it are: state ppid pgrp.
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace();
    let state = fields.next()?;
    let group = fields.nth(1)?.parse().ok()?;
    Some((state != "Z", group))
}

/// The live processes in a group.
pub fn members(group: u32) -> Vec<u32> {
    let Ok(entries) = fs::read_dir("/proc") else { return Vec::new() };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| parse_stat(&stat))
                .is_some_and(|(alive, owner)| alive && owner == group)
        })
        .collect()
}

/// The kill program, or an error. sdk-bridge starts no plugin without one, because it could not
/// stop the plugin's process group.
pub fn kill_program() -> Result<&'static str, String> {
    kill_program_in(&KILL)
}

fn kill_program_in(candidates: &[&'static str]) -> Result<&'static str, String> {
    candidates.iter().copied().find(|p| Path::new(p).is_file()).ok_or_else(|| {
        format!(
            "No kill program at {}. sdk-bridge needs it to stop the plugin's processes, so it starts no plugin.\nInstall the procps package.",
            candidates.join(" or ")
        )
    })
}

/// Has this process ended (gone, or a zombie that waits to be reaped)? It does not reap it.
pub fn exited(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|stat| parse_stat(&stat)).is_none_or(|(alive, _)| !alive)
}

fn signal(pids: &[u32], name: &str) -> Result<(), String> {
    let program = kill_program()?;
    // Each member by its own (positive) PID. A negative group number is not used: procps-ng kill
    // 4.0.4 reads a small one, such as -26, as a signal and refuses the call.
    // A process that ended in the meantime gives a non-zero exit. That is not an error here.
    Command::new(program)
        .arg("-s")
        .arg(name)
        .args(pids.iter().map(u32::to_string))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|_| ())
        .map_err(|e| format!("Could not run {program}: {e}"))
}

/// Wait until the group is empty, at most `limit`.
fn emptied(group: u32, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    loop {
        if members(group).is_empty() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        sleep(STEP);
    }
}

/// Stop every live process in a group: TERM, then KILL in rounds. Each round looks for the
/// members again, so a process that a member started in the meantime is found too.
pub fn stop(group: u32) -> Result<(), String> {
    if group <= 1 {
        return Err(format!("sdk-bridge will not signal process group {group}."));
    }
    let rounds = [("TERM", GRACE), ("KILL", ROUND), ("KILL", ROUND), ("KILL", ROUND), ("KILL", ROUND)];
    for (name, wait) in rounds {
        let pids = members(group);
        if pids.is_empty() {
            return Ok(());
        }
        signal(&pids, name)?;
        if emptied(group, wait) {
            return Ok(());
        }
    }
    let left = members(group);
    if left.is_empty() {
        return Ok(());
    }
    let states: Vec<String> = left
        .iter()
        .map(|pid| fs::read_to_string(format!("/proc/{pid}/stat")).map(|s| s.trim().chars().take(60).collect()).unwrap_or_default())
        .collect();
    Err(format!("Some processes in group {group} did not stop: {}", states.join(" | ")))
}

/// The guard command: wait until sdk-bridge closes our input, then stop the group.
pub fn guard(group: Option<&String>) -> Result<(), String> {
    let group: u32 = group.and_then(|g| g.parse().ok()).ok_or("__guard needs a process group number.")?;
    let mut input = std::io::stdin().lock();
    let mut sink = [0_u8; 64];
    loop {
        match input.read(&mut sink) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    stop(group)
}

/// The guard: this program, with the hidden `__guard` command.
#[cfg(not(test))]
fn guard_command(leader: u32) -> Result<Command, String> {
    let program = std::env::current_exe().map_err(|e| format!("Could not find the sdk-bridge program: {e}"))?;
    let mut command = Command::new(program);
    command.arg("__guard").arg(leader.to_string());
    Ok(command)
}

/// In unit tests the program is the test runner, which would read `__guard` as a test filter. A
/// stand-in that only waits for its input to close is used; the kit proves the real guard.
#[cfg(test)]
fn guard_command(leader: u32) -> Result<Command, String> {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "cat > /dev/null", "guard-stand-in"]).arg(leader.to_string());
    Ok(command)
}

/// A process group that is stopped when this value is dropped, or when sdk-bridge ends.
pub struct Watched {
    group: u32,
    guard: Child,
    input: Option<ChildStdin>,
}

impl Watched {
    /// Watch the group led by `leader` (a child started with `process_group(0)`).
    /// The caller reaps the leader only after `stop`: while the leader is an unreaped zombie, its
    /// number cannot be given to a new process group.
    pub fn new(leader: u32) -> Result<Self, String> {
        let mut guard = guard_command(leader)?
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("Could not start the sdk-bridge guard process: {e}"))?;
        let input = guard.stdin.take();
        Ok(Self { group: leader, guard, input })
    }

    /// The process group number (the leader's process ID).
    pub fn group(&self) -> u32 {
        self.group
    }

    /// Stop the group now. Safe to call more than once.
    pub fn stop(&mut self) {
        if let Err(why) = stop(self.group) {
            eprintln!("sdk-bridge: {why}");
        }
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.stop();
        // Closing the guard's input lets it end; the group is already empty.
        drop(self.input.take());
        if let Err(e) = self.guard.wait() {
            eprintln!("sdk-bridge: the guard process did not end: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_lines_give_the_state_and_the_group() {
        assert_eq!(parse_stat("42 (python3) S 1 42 42 0 -1"), Some((true, 42)));
        assert_eq!(parse_stat("43 (a) b (c) Z 42 42 42 0"), Some((false, 42)));
        assert_eq!(parse_stat("garbage"), None);
    }

    #[test]
    fn no_kill_program_is_an_error_and_an_ended_process_is_seen_without_reaping() {
        let missing = kill_program_in(&["/no/such/kill", "/no/such/other"]).unwrap_err();
        assert!(missing.contains("starts no plugin") && missing.contains("/no/such/kill"), "{missing}");
        assert!(kill_program().is_ok(), "the test host has a kill program");
        let mut child = Command::new("true").spawn().unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while !exited(child.id()) && Instant::now() < end {
            sleep(STEP);
        }
        assert!(exited(child.id()));
        // Still a zombie: exited() did not reap it.
        assert!(fs::read_to_string(format!("/proc/{}/stat", child.id())).is_ok());
        child.wait().unwrap();
        assert!(!exited(std::process::id()));
    }

    #[test]
    fn stopping_a_group_stops_its_children_too() {
        let mut leader = Command::new("sh")
            .args(["-c", "sleep 300 & sleep 300; true"])
            .stdin(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let group = leader.id();
        let end = Instant::now() + Duration::from_secs(5);
        while members(group).len() < 3 && Instant::now() < end {
            sleep(STEP);
        }
        assert_eq!(members(group).len(), 3, "the shell and two sleeps");
        stop(group).unwrap();
        leader.wait().unwrap();
        assert!(members(group).is_empty());
        assert!(stop(0).is_err() && stop(1).is_err());
    }
}
