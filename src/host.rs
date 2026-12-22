//! Mercury's own Python host (`mercury-python-host serve`) as a child process.
//! It speaks newline-delimited JSON-RPC on stdin and stdout.
//! The child gets a small, listed environment and its own data folder. It leads its own process
//! group, and the whole group stops when sdk-bridge ends (see `group`).

use crate::group::Watched;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// The longest reply line accepted from the host (Mercury's own client takes 2 MiB).
const MAX_LINE: usize = 8 * 1024 * 1024;
/// Time for the first call after the host starts: it imports the plugin.
pub const FIRST_CALL_LIMIT: Duration = Duration::from_secs(300);
/// Time for one of the other calls made before `serve` listens (contract, describe, tool list).
pub const CALL_LIMIT: Duration = Duration::from_secs(60);

/// Names that the host always gets from sdk-bridge. The user cannot pass them.
pub const FIXED: [&str; 5] = ["HOME", "HERMES_HOME", "TMPDIR", "PYTHONDONTWRITEBYTECODE", "PATH"];
/// Names that pass when they are set, for the language and the time zone.
const LOCALE: [&str; 3] = ["LANG", "LC_ALL", "TZ"];

/// A name that `--pass-env` accepts: letters, digits and '_', not a digit first, not a fixed name.
pub fn check_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    if !first_ok || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(format!("--pass-env needs a variable name (letters, digits and '_'); '{name}' is not one."));
    }
    if FIXED.contains(&name) {
        return Err(format!("{name} is set by sdk-bridge and cannot be passed."));
    }
    Ok(())
}

/// The whole environment of the Python host: the fixed names, the locale names, and the names in
/// `passed` (which only the user chooses). Nothing else from the caller passes. Values are taken
/// as they are (`var_os`), so a value that is not UTF-8 passes too, as `serve` says it does.
pub fn environment(data: &Path, passed: &[String]) -> Vec<(String, OsString)> {
    let mut env: Vec<(String, OsString)> = vec![
        ("HOME".to_owned(), data.as_os_str().to_owned()),
        ("HERMES_HOME".to_owned(), data.as_os_str().to_owned()),
        ("TMPDIR".to_owned(), data.join("tmp").into_os_string()),
        ("PYTHONDONTWRITEBYTECODE".to_owned(), OsString::from("1")),
        ("PATH".to_owned(), std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin"))),
    ];
    let wanted = LOCALE.into_iter().chain(passed.iter().map(String::as_str));
    for name in wanted {
        if FIXED.contains(&name) || env.iter().any(|(have, _)| have == name) {
            continue;
        }
        if let Some(value) = std::env::var_os(name) {
            env.push((name.to_owned(), value));
        }
    }
    env
}

/// A command for the host binary with exactly `env` as its environment.
pub fn command(host: &Path, env: &[(String, OsString)]) -> Command {
    let mut command = Command::new(host);
    command.env_clear().envs(env.iter().map(|(k, v)| (k.as_str(), v.as_os_str())));
    command
}

pub struct Host {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
    watch: Watched,
}

impl Host {
    /// Start `<host> serve <plugin> <packages>` in a new process group. The host's own messages go to `log`.
    pub fn start(host: &Path, plugin: &Path, packages: &Path, env: &[(String, OsString)], log: &Path) -> Result<Self, String> {
        crate::group::kill_program()?;
        let errors = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(log)
            .map_err(|e| format!("Could not open {}: {e}", log.display()))?;
        let mut child = command(host, env)
            .arg("serve")
            .arg(plugin)
            .arg(packages)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(errors)
            .process_group(0)
            .spawn()
            .map_err(|e| format!("Could not start the Python host {}: {e}", host.display()))?;
        let watch = match Watched::new(child.id()) {
            Ok(watch) => watch,
            Err(why) => {
                if let Err(e) = child.kill().and_then(|()| child.wait().map(|_| ())) {
                    eprintln!("sdk-bridge: could not stop the Python host: {e}");
                }
                return Err(why);
            }
        };
        let stdin = child.stdin.take().ok_or("The Python host has no input pipe.")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("The Python host has no output pipe.")?);
        Ok(Self { child, stdin, stdout, next: 0, watch })
    }

    fn read_line(&mut self) -> Result<String, String> {
        let mut line = String::new();
        let limit = u64::try_from(MAX_LINE + 1).map_err(|e| e.to_string())?;
        let count = (&mut self.stdout)
            .take(limit)
            .read_line(&mut line)
            .map_err(|e| format!("Could not read from the Python host: {e}"))?;
        if count == 0 {
            return Err("The Python host stopped.".to_owned());
        }
        if line.len() > MAX_LINE {
            return Err("The Python host sent a reply that is too large.".to_owned());
        }
        Ok(line)
    }

    fn send(&mut self, message: &Value) -> Result<(), String> {
        writeln!(self.stdin, "{message}")
            .and_then(|()| self.stdin.flush())
            .map_err(|e| format!("Could not write to the Python host: {e}"))
    }

    /// One request. The result, or the host's error message.
    pub fn request(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let line = self.read_line()?;
            let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
            if message.get("method").is_some() {
                // The host asks its parent for Hermes services. sdk-bridge has none to give.
                if let Some(asked) = message.get("id") {
                    let refusal = json!({"jsonrpc": "2.0", "id": asked,
                        "error": {"code": -32601, "message": "sdk-bridge offers no Hermes services"}});
                    self.send(&refusal)?;
                }
                continue;
            }
            if message.get("id") != Some(&json!(id)) {
                continue;
            }
            return answer(message);
        }
    }

    /// One request that must be answered within `limit`. When the time is up, the host's whole
    /// process group is stopped, so a plugin that hangs (for example at import) cannot hold
    /// sdk-bridge. Used for the first calls, before the server listens.
    pub fn request_within(&mut self, method: &str, params: &Value, limit: Duration) -> Result<Value, String> {
        let group = self.watch.group();
        let fired = AtomicBool::new(false);
        let fired_flag = &fired;
        let (done, wait) = mpsc::channel::<()>();
        let result = std::thread::scope(|scope| {
            scope.spawn(move || {
                if let Err(mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(limit) {
                    fired_flag.store(true, Ordering::SeqCst);
                    if let Err(why) = crate::group::stop(group) {
                        eprintln!("sdk-bridge: {why}");
                    }
                }
            });
            let result = self.request(method, params);
            // The watcher ends when it gets this. If it already ended (time up), nothing waits.
            if done.send(()).is_err() {
                eprintln!("sdk-bridge: the time limit for '{method}' had already passed.");
            }
            result
        });
        if fired.load(Ordering::SeqCst) {
            return Err(format!("The Python host did not answer '{method}' within {} seconds, so it was stopped.", limit.as_secs()));
        }
        result
    }
}

fn answer(message: Value) -> Result<Value, String> {
    let Value::Object(mut fields) = message else { return Err("The Python host sent a damaged reply.".to_owned()) };
    if let Some(error) = fields.remove("error") {
        let text = error.get("message").and_then(Value::as_str).unwrap_or("no message");
        return Err(format!("The Python host refused: {text}"));
    }
    fields.remove("result").ok_or_else(|| "The Python host sent a reply with no result.".to_owned())
}

impl Drop for Host {
    fn drop(&mut self) {
        // Stop the whole group (the host and every process it started), then collect the host's exit.
        self.watch.stop();
        if let Err(error) = self.child.kill().and_then(|()| self.child.wait().map(|_| ())) {
            eprintln!("sdk-bridge: could not stop the Python host: {error}");
        }
    }
}

/// Where the host keeps its data inside a prepared folder.
pub fn data_dir(out: &Path) -> PathBuf {
    out.join("data")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_names_pass_to_the_host() {
        let data = Path::new("/tmp/sdk-bridge-data");
        let env = environment(data, &["PATH".to_owned(), "SDK_BRIDGE_UNSET_NAME_FOR_TEST".to_owned()]);
        let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        assert!(names.starts_with(&["HOME", "HERMES_HOME", "TMPDIR", "PYTHONDONTWRITEBYTECODE", "PATH"]));
        assert_eq!(names.iter().filter(|n| **n == "PATH").count(), 1, "a second PATH cannot be added");
        assert!(!names.contains(&"SDK_BRIDGE_UNSET_NAME_FOR_TEST"));
        assert!(!names.contains(&"USER") && !names.contains(&"SSH_AUTH_SOCK"));
        assert_eq!(env[0].1, "/tmp/sdk-bridge-data");
        let none = environment(data, &[]);
        assert!(none.iter().all(|(k, _)| FIXED.contains(&k.as_str()) || LOCALE.contains(&k.as_str())), "nothing passes unless named");
    }

    #[test]
    fn pass_env_names_are_checked() {
        assert!(check_name("API_KEY").is_ok());
        assert!(check_name("_x1").is_ok());
        assert!(check_name("1X").is_err());
        assert!(check_name("A-B").is_err());
        assert!(check_name("").is_err());
        assert!(check_name("HOME").unwrap_err().contains("set by sdk-bridge"));
    }

    #[test]
    fn a_host_that_never_answers_is_stopped_at_the_time_limit() {
        use std::os::unix::fs::PermissionsExt;
        let root = crate::fsutil::scratch_dir("test-limit").unwrap();
        let fake = root.join("silent-host");
        fs::write(&fake, "#!/bin/sh\nexec sleep 30\n").unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
        let env = environment(&root, &[]);
        // A file that was just written can be busy for a moment while another test starts a process.
        let mut started = Host::start(&fake, &root, &root, &env, &root.join("log"));
        for _ in 0..20 {
            match &started {
                Err(why) if why.contains("busy") => {
                    std::thread::sleep(Duration::from_millis(100));
                    started = Host::start(&fake, &root, &root, &env, &root.join("log"));
                }
                _ => break,
            }
        }
        let mut host = started.unwrap();
        let group = host.watch.group();
        let begun = std::time::Instant::now();
        let refused = host.request_within("initialize", &json!({}), Duration::from_secs(1)).unwrap_err();
        assert!(refused.contains("did not answer 'initialize' within 1 seconds"), "{refused}");
        assert!(begun.elapsed() < Duration::from_secs(10));
        assert!(crate::group::members(group).is_empty(), "the silent host was stopped");
        drop(host);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn host_errors_become_plain_messages() {
        let refused = answer(json!({"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"ValueError: Unknown tool: x"}}));
        assert_eq!(refused.unwrap_err(), "The Python host refused: ValueError: Unknown tool: x");
        assert_eq!(answer(json!({"jsonrpc":"2.0","id":1,"result":{"a":1}})).unwrap(), json!({"a":1}));
        assert!(answer(json!({"jsonrpc":"2.0","id":1})).is_err());
    }
}
