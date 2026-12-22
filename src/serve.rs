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
        Reply::Message(answer) => reply(stream, 200, &answer.to_string(), name),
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

/// Say which environment variables the plugin asks for and which pass, before it starts.
fn show_environment(manifest: &Manifest, options: &Options<'_>) {
    let asked: Vec<&str> = manifest.requires_env.iter().map(String::as_str).collect();
    println!("The plugin's tools ask for these environment variables: {}", words(&asked));
    let named: Vec<&str> = options.pass_env.iter().map(String::as_str).collect();
    let (set, unset): (Vec<&str>, Vec<&str>) = named.iter().copied().partition(|name| std::env::var_os(name).is_some());
    println!("Passed, because you named them with --pass-env: {}", words(&set));
    if !unset.is_empty() {
        println!("Named but not set here, so not passed: {}", words(&unset));
    }
    let left: Vec<&str> = asked.iter().copied().filter(|name| !named.contains(name)).collect();
    if !left.is_empty() {
        println!("Not passed (name them with --pass-env to pass them): {}", words(&left));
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
    let hidden: Vec<&str> = manifest.tools.iter().map(String::as_str).filter(|t| !names.contains(t)).collect();

    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| {
        format!(
            "Could not listen on 127.0.0.1:{port}: {e}\nAnother program holds this port. It may belong to another user, so do not let Mercury connect to it:\nit would get your token. Start serve with --port <another number> --new-token, and change Mercury's settings."
        )
    })?;
    let address = format!("http://127.0.0.1:{port}/mcp");
    let passed: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
    println!("sdk-bridge is serving {} tool(s): {}", manifest.tools.len(), verdict::clean(&manifest.tools.join(", ")));
    if !hidden.is_empty() {
        println!("Not offered right now (their 'available' check or environment says no): {}", verdict::clean(&hidden.join(", ")));
    }
    if !manifest.left_out.is_empty() {
        println!("Left out at prepare (not served): {}", verdict::clean(&manifest.left_out.join("; ")));
    }
    println!();
    println!("Type this into Mercury's settings (Capabilities, MCP server card):");
    println!("  URL:          {address}");
    println!("  Bearer token: the text in {} (only you can read it)", out.join("token").display());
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
}
