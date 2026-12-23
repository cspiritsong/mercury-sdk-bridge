//! `serve`: the tool server on 127.0.0.1, with Mercury's Python host behind it.
//!
//! Its own checks, because Mercury does not check a plugin that comes in this way:
//! the seal of `sdk-bridge.json` (key outside the folder), the files match the fingerprint from
//! `prepare` (before and after the plugin loads), the host binary is the same, the token file is
//! owner-only, it listens on loopback only, and each request needs the token, no browser Origin
//! header, a loopback Host header and a body under 1 MiB. The token is checked before the body is
//! read. Each connection has a deadline and its own thread, up to a fixed number, so a slow client
//! cannot stall the server. Logs never hold the token or arguments.

use crate::host::{self, Host};
use crate::http::{self, Refusal, Request};
use crate::prepare::Manifest;
use crate::rpc::{self, Backend, Reply};
use crate::{fingerprint, fsutil, seal, token, verdict};
use serde_json::{Value, json};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Connections served at the same time. One more gets 503 at once.
const MAX_CONNECTIONS: usize = 32;
/// The request line and headers must arrive within this time.
const HEAD_TIME: Duration = Duration::from_secs(5);
/// The whole request (head and body) must arrive within this time.
const BODY_TIME: Duration = Duration::from_secs(30);
const WRITE_TIME: Duration = Duration::from_secs(10);
const ACCEPT_PAUSE: Duration = Duration::from_millis(25);

/// What the user chose on the command line for `serve`.
pub struct Options<'a> {
    pub port: u16,
    pub pass_env: &'a [String],
    pub new_token: bool,
    pub show_token: bool,
}

/// Plain checks of a request head before any byte of the body is read. `None` means accepted.
pub fn refuse(request: &Request, port: u16, expected: &str) -> Option<(u16, &'static str)> {
    if request.header("origin").is_some() {
        return Some((403, "browser requests are refused"));
    }
    let host_ok = request
        .header("host")
        .is_some_and(|h| h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"));
    if !host_ok {
        return Some((403, "the Host header must name this computer's loopback address"));
    }
    let offered = request
        .header("authorization")
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, rest)| rest.trim());
    if !offered.is_some_and(|t| token::same(expected, t)) {
        return Some((401, "a valid bearer token is required"));
    }
    if request.path != "/mcp" {
        return Some((404, "the only address here is /mcp"));
    }
    if request.method != "POST" {
        return Some((405, "send JSON-RPC with POST"));
    }
    None
}

fn reply(stream: &mut TcpStream, status: u16, body: &str, what: &str) {
    let extra: &[(&str, &str)] = if status == 405 { &[("Allow", "POST")] } else { &[] };
    if let Err(e) = http::write_response(stream, status, body, extra) {
        eprintln!("sdk-bridge: could not answer ({e})");
    }
    eprintln!("sdk-bridge: {status} {what}");
}

/// The Python host behind a lock: each forwarded call takes it, so the plugin gets one call at a
/// time, and `initialize` and `ping` never wait for a slow tool.
struct Locked<'a>(&'a Mutex<Host>);

impl Backend for Locked<'_> {
    fn request(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let mut host = self.0.lock().map_err(|_| "The Python host is not usable after an earlier failure.".to_owned())?;
        host.request(method, params)
    }
}

struct Shared<'a> {
    port: u16,
    token: &'a str,
    allowed: &'a [String],
    backend: Mutex<Host>,
    stop: AtomicBool,
    active: AtomicUsize,
}

/// Frees a connection slot when the connection's thread ends.
struct Slot<'a>(&'a AtomicUsize);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn handle(stream: &mut TcpStream, shared: &Shared<'_>) {
    if stream.set_nonblocking(false).and_then(|()| stream.set_write_timeout(Some(WRITE_TIME))).is_err() {
        return;
    }
    let started = Instant::now();
    let failed = |stream: &mut TcpStream, refusal: &Refusal| {
        let body = json!({"error": refusal.text()}).to_string();
        reply(stream, refusal.status(), &body, refusal.text());
    };
    let mut request = match http::read_head(stream, started + HEAD_TIME) {
        Ok(request) => request,
        Err(refusal) => return failed(stream, &refusal),
    };
    if let Some((status, why)) = refuse(&request, shared.port, shared.token) {
        return reply(stream, status, &json!({"error": why}).to_string(), why);
    }
    if let Err(refusal) = http::read_body(stream, &mut request, started + BODY_TIME) {
        return failed(stream, &refusal);
    }
    let Ok(message) = serde_json::from_slice::<Value>(&request.body) else {
        let body = json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "The body is not JSON."}});
        return reply(stream, 400, &body.to_string(), "body is not JSON");
    };
    let name = rpc::log_name(&message);
    let mut backend = Locked(&shared.backend);
    match rpc::answer(&message, &mut backend, shared.allowed) {
        Reply::Message(answer) => reply(stream, 200, &answer.to_string(), &format!("{name}{}", rpc::outcome(&answer))),
        Reply::Accepted => reply(stream, 202, "", name),
    }
    // A health check after each request, only when the plugin is free: it never waits behind a
    // slow tool call, so this connection ends at once. A busy plugin is checked by the next call.
    match shared.backend.try_lock() {
        Ok(mut host) => {
            if let Err(why) = host.request("ping", &json!({})) {
                eprintln!("sdk-bridge: {why} serve stops.");
                shared.stop.store(true, Ordering::SeqCst);
            }
        }
        Err(std::sync::TryLockError::WouldBlock) => {}
        Err(std::sync::TryLockError::Poisoned(_)) => {
            eprintln!("sdk-bridge: the Python host is not usable after an earlier failure. serve stops.");
            shared.stop.store(true, Ordering::SeqCst);
        }
    }
}

/// Answer 503 at once when every connection slot is taken.
fn busy(stream: &mut TcpStream) {
    if stream.set_nonblocking(false).and_then(|()| stream.set_write_timeout(Some(Duration::from_secs(1)))).is_ok() {
        reply(stream, 503, &json!({"error": "too many connections; try again"}).to_string(), "too many connections");
    }
}

/// Accept connections until the Python host stops. Each connection gets its own thread.
fn accept_loop(listener: &TcpListener, shared: &Shared<'_>) -> Result<(), String> {
    listener.set_nonblocking(true).map_err(|e| format!("Could not set up the listener: {e}"))?;
    thread::scope(|scope| {
        while !shared.stop.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    if shared.active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                        busy(&mut stream);
                        continue;
                    }
                    shared.active.fetch_add(1, Ordering::SeqCst);
                    let spawned = thread::Builder::new().name("sdk-bridge-connection".to_owned()).spawn_scoped(scope, move || {
                        let _slot = Slot(&shared.active);
                        handle(&mut stream, shared);
                    });
                    if let Err(e) = spawned {
                        shared.active.fetch_sub(1, Ordering::SeqCst);
                        eprintln!("sdk-bridge: could not start a thread for a connection: {e}");
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(ACCEPT_PAUSE),
                Err(e) => {
                    eprintln!("sdk-bridge: a connection failed: {e}");
                    thread::sleep(ACCEPT_PAUSE);
                }
            }
        }
    });
    Ok(())
}

/// The fingerprint and the host binary, compared with what `prepare` recorded.
fn files_match(out: &Path, manifest: &Manifest) -> Result<(), String> {
    let mut now = fingerprint::tree(&out.join("plugin"), "plugin")?;
    now.extend(fingerprint::tree(&out.join("packages"), "packages")?);
    let changes = fingerprint::differences(&manifest.files, &now);
    if !changes.is_empty() {
        return Err(format!(
            "Files changed after prepare, so serve will not start:\n  {}\nRun prepare again into a new folder.",
            changes.join("\n  ")
        ));
    }
    if fingerprint::file_hash(&manifest.host)? != manifest.host_sha256 {
        return Err(format!("The Python host {} changed after prepare. Run prepare again.", manifest.host.display()));
    }
    Ok(())
}

/// The token, after the checks; a new one when the user asks for it.
fn the_token(out: &Path, manifest: &mut Manifest, state: &Path, new_token: bool) -> Result<String, String> {
    let path = out.join("token");
    if new_token {
        let token = token::replace(&path)?;
        manifest.token_sha256 = fingerprint::bytes_hash(token.as_bytes());
        seal::write(out, &manifest.to_bytes()?, state)?;
        println!("serve wrote a new token. Put it into Mercury's settings again (the old token no longer works).");
        return Ok(token);
    }
    let token = token::read(&path)?;
    if !token::same(&manifest.token_sha256, &fingerprint::bytes_hash(token.as_bytes())) {
        return Err(format!("The token file {} changed after prepare. To make a new token, run serve with --new-token.", path.display()));
    }
    Ok(token)
}

fn words(names: &[&str]) -> String {
    if names.is_empty() { "(none)".to_owned() } else { verdict::clean(&names.join(", ")) }
}

/// A path as one shell word: as it is when it holds only plain characters, else in single quotes.
fn shell_word(text: &str) -> String {
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "/._~+-=:,@".contains(c)) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// The `serve` command for a prepared folder, with one `--pass-env` for each name. A name that
/// `--pass-env` would refuse (`host::check_name`) is left out, so a plugin's text never becomes
/// part of a command that the user copies.
pub fn serve_command(out: &Path, names: &[&str]) -> String {
    let mut command = format!("sdk-bridge serve {}", shell_word(&out.to_string_lossy()));
    for name in names.iter().filter(|name| host::check_name(name).is_ok()) {
        command.push_str(" --pass-env ");
        command.push_str(name);
    }
    verdict::clean(&command)
}

/// What serve says about the tools: only the tools that Mercury's host offers now are counted.
/// For a prepared tool that is not offered, it names each variable that the tools ask for and that
/// is not named with --pass-env (with the command that passes it), or that is named but not set.
fn offer_lines(prepared: &[String], listed: &[&str], asked: &[&str], named: &[&str], set: &[&str], out: &Path) -> Vec<String> {
    let offered: Vec<&str> = prepared.iter().map(String::as_str).filter(|t| listed.contains(t)).collect();
    let hidden: Vec<&str> = prepared.iter().map(String::as_str).filter(|t| !listed.contains(t)).collect();
    let mut lines = vec![format!("sdk-bridge offers {} tool(s) to Mercury now: {}", offered.len(), words(&offered))];
    if hidden.is_empty() {
        return lines;
    }
    lines.push(format!(
        "Prepared but not offered now: {}. A tool is not offered when its 'available' check says no, or when a variable that it asks for is not passed.",
        words(&hidden)
    ));
    let unset: Vec<&str> = asked.iter().copied().filter(|name| named.contains(name) && !set.contains(name)).collect();
    if !unset.is_empty() {
        lines.push(format!("Named with --pass-env, but not set in this environment: {}. Set each one, then start serve again.", words(&unset)));
    }
    let (valid, invalid): (Vec<&str>, Vec<&str>) =
        asked.iter().copied().filter(|name| !named.contains(name)).partition(|name| host::check_name(name).is_ok());
    if !valid.is_empty() {
        let mut names: Vec<&str> = named.to_vec();
        names.extend(valid.iter().copied());
        lines.push(format!("Asked for and not named with --pass-env: {}. To pass them, stop serve and start it again with:", words(&valid)));
        lines.push(format!("  {}", serve_command(out, &names)));
    }
    if !invalid.is_empty() {
        lines.push(format!("Asked for, but --pass-env cannot pass these names: {}.", words(&invalid)));
    }
    lines
}

/// Say which environment variables the plugin asks for and which pass, before it starts.
fn show_environment(manifest: &Manifest, options: &Options<'_>) {
    let asked: Vec<&str> = manifest.requires_env.iter().map(String::as_str).collect();
    println!("The plugin's tools ask for these environment variables: {}", words(&asked));
    let named: Vec<&str> = options.pass_env.iter().map(String::as_str).collect();
    let (set, unset): (Vec<&str>, Vec<&str>) = named.iter().copied().partition(|name| std::env::var_os(name).is_some());
    println!("Passed, because you named them with --pass-env: {}", words(&set));
    if !unset.is_empty() {
        println!("Named with --pass-env, but not set in this environment: {}. Set each one, then start serve again.", words(&unset));
    }
    let left: Vec<&str> = asked.iter().copied().filter(|name| !named.contains(name)).collect();
    if !left.is_empty() {
        println!("Not passed, because you did not name them with --pass-env: {}", words(&left));
    }
}

pub fn serve(out: &Path, options: &Options<'_>, state: &Path) -> Result<(), String> {
    // First: nobody else can change what serve loads. Then the seal, then the fingerprint.
    let out = fsutil::check_prepared(out)?;
    let mut manifest = Manifest::read(&out, state)?;
    files_match(&out, &manifest)?;
    let expected = the_token(&out, &mut manifest, state, options.new_token)?;
    let port = if options.port == 0 { manifest.port } else { options.port };
    show_environment(&manifest, options);
    let data = host::data_dir(&out);
    fsutil::private_dir(&data.join("tmp"))?;
    fsutil::private_dir(&data)?;
    let env = host::environment(&data, options.pass_env);
    let log = data.join("host-errors.log");
    let mut backend = Host::start(&manifest.host, &out.join("plugin"), &out.join("packages"), &env, &log)?;
    backend
        .request_within("initialize", &json!({"protocolVersion": "2025-06-18"}), host::FIRST_CALL_LIMIT)
        .map_err(|e| format!("Mercury's Python host could not load the plugin: {e}\nDetails: {}", log.display()))?;
    let listed = backend.request_within("tools/list", &json!({}), host::CALL_LIMIT)?;
    // The plugin is loaded now. A file that changed while it loaded is caught here.
    files_match(&out, &manifest)?;
    let names: Vec<&str> = listed.get("tools").and_then(Value::as_array).map(|t| t.iter().filter_map(|x| x.get("name")?.as_str()).collect()).unwrap_or_default();
    let set_here: Vec<&str> = options.pass_env.iter().map(String::as_str).filter(|name| env.iter().any(|(k, _)| k == name)).collect();
    let named: Vec<&str> = options.pass_env.iter().map(String::as_str).collect();
    let asked: Vec<&str> = manifest.requires_env.iter().map(String::as_str).collect();

    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| {
        format!(
            "Could not listen on 127.0.0.1:{port}: {e}\nAnother program holds this port. It may belong to another user, so do not let Mercury connect to it:\nit would get your token. Start serve with --port <another number> --new-token, and change Mercury's settings."
        )
    })?;
    let address = format!("http://127.0.0.1:{port}/mcp");
    let passed: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
    for line in offer_lines(&manifest.tools, &names, &asked, &named, &set_here, &out) {
        println!("{line}");
    }
    if !manifest.left_out.is_empty() {
        println!("Left out at prepare (not served): {}", verdict::clean(&manifest.left_out.join("; ")));
    }
    println!();
    println!("Type this into Mercury's settings (Capabilities, MCP server card):");
    println!("  URL:          {address}");
    println!("  Bearer token: the text in {} (only you can read it).", out.join("token").display());
    println!("                Mercury's field says \"optional\", but sdk-bridge refuses every request without it.");
    if options.show_token {
        println!("  Token:        {expected}");
    }
    println!("For a named server through Mercury's gateway (mcp.servers.add): name \"{}\", the same URL and token.", manifest.name);
    println!();
    println!("Mercury does not check a plugin that comes in this way. sdk-bridge checked that the files match prepare,");
    println!("and it answers only requests from this computer that carry the token. The plugin runs with your rights;");
    println!("this is not a sandbox.");
    println!("The plugin sees only these environment variables: {}", passed.join(", "));
    println!("Stop with Ctrl-C. The plugin and every process it started stop with it. The log below shows each request,");
    println!("never the token or arguments.");
    let shared = Shared {
        port,
        token: &expected,
        allowed: &manifest.tools,
        backend: Mutex::new(backend),
        stop: AtomicBool::new(false),
        active: AtomicUsize::new(0),
    };
    accept_loop(&listener, &shared)?;
    Err(format!("The Python host stopped, so serve stops. Details: {}", log.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(headers: &[(&str, &str)], method: &str, path: &str) -> Request {
        Request {
            method: method.to_owned(),
            path: path.to_owned(),
            headers: headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
            length: 0,
            body: Vec::new(),
        }
    }

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    fn good() -> Vec<(&'static str, &'static str)> {
        vec![("Host", "127.0.0.1:9000"), ("Authorization", "Bearer 0123456789abcdef0123456789abcdef")]
    }

    #[test]
    fn a_good_request_passes() {
        assert_eq!(refuse(&request(&good(), "POST", "/mcp"), 9000, TOKEN), None);
        let mut lower = good();
        lower[1] = ("authorization", "bearer 0123456789abcdef0123456789abcdef");
        assert_eq!(refuse(&request(&lower, "POST", "/mcp"), 9000, TOKEN), None);
    }

    #[test]
    fn each_safety_rule_refuses() {
        let mut origin = good();
        origin.push(("Origin", "http://evil.example"));
        assert_eq!(refuse(&request(&origin, "POST", "/mcp"), 9000, TOKEN).map(|r| r.0), Some(403));
        let mut rebinding = good();
        rebinding[0] = ("Host", "evil.example:9000");
        assert_eq!(refuse(&request(&rebinding, "POST", "/mcp"), 9000, TOKEN).map(|r| r.0), Some(403));
        let mut wrong = good();
        wrong[1] = ("Authorization", "Bearer 0123456789abcdef0123456789abcdee");
        assert_eq!(refuse(&request(&wrong, "POST", "/mcp"), 9000, TOKEN).map(|r| r.0), Some(401));
        let none = vec![("Host", "127.0.0.1:9000")];
        assert_eq!(refuse(&request(&none, "POST", "/mcp"), 9000, TOKEN).map(|r| r.0), Some(401));
        let mut basic = good();
        basic[1] = ("Authorization", "Basic 0123456789abcdef0123456789abcdef");
        assert_eq!(refuse(&request(&basic, "POST", "/mcp"), 9000, TOKEN).map(|r| r.0), Some(401));
        assert_eq!(refuse(&request(&good(), "POST", "/other"), 9000, TOKEN).map(|r| r.0), Some(404));
        assert_eq!(refuse(&request(&good(), "GET", "/mcp"), 9000, TOKEN).map(|r| r.0), Some(405));
        assert_eq!(refuse(&request(&good(), "POST", "/mcp"), 9001, TOKEN).map(|r| r.0), Some(403));
    }

    #[test]
    fn only_offered_tools_are_counted_and_the_pass_env_command_is_shown() {
        let prepared = vec!["read_demo".to_owned(), "read_other".to_owned()];
        let out = Path::new("/srv/my plugin");
        let lines = offer_lines(&prepared, &["read_other"], &["KIT_DEMO_VALUE"], &[], &[], out);
        assert_eq!(lines[0], "sdk-bridge offers 1 tool(s) to Mercury now: read_other");
        assert!(lines[1].starts_with("Prepared but not offered now: read_demo."), "{lines:?}");
        assert!(lines[2].contains("KIT_DEMO_VALUE") && lines[2].contains("not named"), "{lines:?}");
        assert_eq!(lines[3], "  sdk-bridge serve '/srv/my plugin' --pass-env KIT_DEMO_VALUE");
        let passed = offer_lines(&prepared, &["read_other"], &["A", "B"], &["A"], &["A"], Path::new("/p"));
        assert_eq!(passed[3], "  sdk-bridge serve /p --pass-env A --pass-env B", "names already passed stay in the command");
        let all = offer_lines(&prepared, &["read_demo", "read_other"], &["KIT_DEMO_VALUE"], &["KIT_DEMO_VALUE"], &["KIT_DEMO_VALUE"], Path::new("/p"));
        assert_eq!(all, ["sdk-bridge offers 2 tool(s) to Mercury now: read_demo, read_other"]);
        assert_eq!(serve_command(Path::new("/p/it's"), &[]), r"sdk-bridge serve '/p/it'\''s'");
    }

    #[test]
    fn a_named_variable_that_is_not_set_is_called_not_set() {
        let prepared = vec!["read_demo".to_owned()];
        let lines = offer_lines(&prepared, &[], &["KIT_DEMO_VALUE"], &["KIT_DEMO_VALUE"], &[], Path::new("/p"));
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[2].starts_with("Named with --pass-env, but not set in this environment: KIT_DEMO_VALUE."), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains("To pass them") || l.contains("not named")), "{lines:?}");
    }

    #[test]
    fn a_name_that_pass_env_refuses_is_named_but_never_put_in_a_command() {
        let prepared = vec!["t".to_owned()];
        let lines = offer_lines(&prepared, &[], &["GOOD", "BAD;rm"], &[], &[], Path::new("/p"));
        assert_eq!(lines[3], "  sdk-bridge serve /p --pass-env GOOD");
        assert!(lines[4].starts_with("Asked for, but --pass-env cannot pass these names: BAD;rm"), "{lines:?}");
        assert!(!lines[2].contains("BAD"), "{lines:?}");
    }

    #[test]
    fn a_pass_env_command_holds_only_names_that_pass_the_name_check() {
        let names = ["OK_NAME", "BAD;rm -rf ~", "$(x)", "HOME", "1X"];
        assert_eq!(serve_command(Path::new("/p"), &names), "sdk-bridge serve /p --pass-env OK_NAME");
    }
}
