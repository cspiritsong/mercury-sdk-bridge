//! Find what a plugin needs, by running it in Mercury's own Python host. Nobody writes the list.
//!
//! 1. Copy `hermes_sdk` from the named Hermes checkout and install pydantic with Mercury's own
//!    `mercury-python-host install`: from `--wheels` files with no package index (`--no-index`),
//!    or from the network with the versions and SHA-256 hashes pinned in
//!    `src/py/pydantic-requirements.txt` (`--require-hashes`).
//! 2. Run `src/py/inspect.py` with `mercury-python-host run`: it imports the plugin and reports
//!    each SDK declaration, or each registrar that a register(ctx) plugin calls. This runs plugin
//!    code. It runs in its own process group with a time limit, and the group is stopped after.
//! 3. Read Mercury's plugin contract from the host's own `initialize` answer.
//! 4. For a register(ctx) plugin, also load it in the host and read `hermes/describe`.

use crate::group::Watched;
use crate::host::{self, Host};
use crate::verdict::{self, Contract, Described, Item, Report};
use crate::fsutil;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

const INSPECT: &str = include_str!("py/inspect.py");
/// Used only without --wheels: exact versions with their SHA-256 hashes (CPython 3.13, Linux).
const PINNED: &str = include_str!("py/pydantic-requirements.txt");
/// How long the plugin may take to import during `check` and `prepare`.
const INSPECT_LIMIT: Duration = Duration::from_secs(300);

#[derive(Clone, Copy)]
pub struct Inputs<'a> {
    pub plugin: &'a Path,
    pub sdk: &'a Path,
    pub host: &'a Path,
    pub wheels: Option<&'a Path>,
}

/// Run `work` in a new scratch folder, then remove the folder.
fn with_scratch<T>(label: &str, work: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
    let scratch = fsutil::scratch_dir(label)?;
    let result = work(&scratch);
    if let Err(e) = fs::remove_dir_all(&scratch) {
        eprintln!("sdk-bridge: could not remove the scratch folder {}: {e}", scratch.display());
    }
    result
}

pub fn check(inputs: &Inputs<'_>) -> Result<Report, String> {
    println!("Warning: check imports the plugin, so its code runs with your rights. check writes only to a scratch");
    println!("folder, and it is not a security scan: a plugin can behave differently later.");
    let host = fsutil::absolute(inputs.host)?;
    with_scratch("check", |scratch| {
        let packages = scratch.join("packages");
        install_packages(inputs, &host, &packages)?;
        inspect(inputs, &host, &packages)
    })
}

fn tail(bytes: &[u8], lines: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

fn wheel_files(dir: &Path) -> Result<Vec<OsString>, String> {
    let mut wheels: Vec<OsString> = fs::read_dir(dir)
        .map_err(|e| format!("Could not read the wheels folder {}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "whl"))
        .map(|path| path.into_os_string())
        .collect();
    wheels.sort();
    if wheels.is_empty() {
        return Err(format!("{} holds no .whl files.", dir.display()));
    }
    Ok(wheels)
}

/// The arguments after `install <packages>`. With wheels: no package index at all. Without:
/// the pinned requirements file (written into `scratch`), each file checked by its hash.
fn install_args(wheels: Option<&Path>, scratch: &Path) -> Result<Vec<OsString>, String> {
    match wheels {
        Some(dir) => {
            let dir = fsutil::absolute(dir)?;
            let files = wheel_files(&dir)?;
            let mut args: Vec<OsString> = vec!["--no-index".into(), "--find-links".into(), dir.into_os_string()];
            args.extend(files);
            Ok(args)
        }
        None => {
            let file = scratch.join("pydantic-requirements.txt");
            fs::write(&file, PINNED).map_err(|e| format!("Could not write {}: {e}", file.display()))?;
            Ok(vec!["--require-hashes".into(), "-r".into(), file.into_os_string()])
        }
    }
}

pub fn install_packages(inputs: &Inputs<'_>, host: &Path, packages: &Path) -> Result<(), String> {
    if !inputs.plugin.join("__init__.py").is_file() {
        return Err(format!("{} has no __init__.py, so it is not a plugin folder.", inputs.plugin.display()));
    }
    let sdk = inputs.sdk.join("hermes_sdk");
    if !sdk.join("__init__.py").is_file() || !sdk.join("plugin.py").is_file() {
        return Err(format!("{} is not a Hermes checkout: it has no hermes_sdk/ folder.", inputs.sdk.display()));
    }
    fsutil::copy_tree(&sdk, &packages.join("hermes_sdk"))?;
    with_scratch("install", |home| {
        let requirements = install_args(inputs.wheels, home)?;
        let mut env = host::environment(home, &[]);
        // No pip configuration file of the user or the system may add an index or a source.
        env.push(("PIP_CONFIG_FILE".to_owned(), OsString::from("/dev/null")));
        let output = host::command(host, &env)
            .arg("install")
            .arg(packages)
            .args(&requirements)
            .output()
            .map_err(|e| format!("Could not start the Python host {}: {e}", host.display()))?;
        if output.status.success() {
            return Ok(());
        }
        let hint = if inputs.wheels.is_none() {
            "\nWithout network, or for another Python version, download the wheels and pass --wheels <dir>."
        } else {
            ""
        };
        Err(format!(
            "Mercury's install command could not install pydantic:\n{}\n{}{hint}",
            tail(&output.stdout, 5),
            tail(&output.stderr, 10)
        ))
    })
}

fn items(report: &Value) -> Vec<Item> {
    let list = report.get("items").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    list.iter()
        .map(|v| {
            let text = |field: &str| v.get(field).and_then(Value::as_str).unwrap_or_default().to_owned();
            let names = |field: &str| -> Vec<String> {
                v.get(field).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
            };
            Item {
                kind: text("kind"),
                name: text("name"),
                availability: text("availability"),
                context: v.get("context").and_then(Value::as_bool).unwrap_or(false),
                is_async: v.get("is_async").and_then(Value::as_bool).unwrap_or(false),
                requires_env: names("requires_env"),
                services: names("services"),
                // A missing flag counts as "not read", so check never claims more than it knows.
                code_unread: !v.get("code_read").and_then(Value::as_bool).unwrap_or(false),
            }
        })
        .collect()
}

/// Run the inspection script in its own process group, with a time limit. Its output goes to
/// files, so a process that the plugin leaves behind cannot hold a pipe open.
fn run_inspection(host: &Path, script: &Path, env: &[(String, OsString)], scratch: &Path) -> Result<String, String> {
    crate::group::kill_program()?;
    let open = |name: &str| fs::File::create(scratch.join(name)).map_err(|e| format!("Could not create {name}: {e}"));
    let mut child = host::command(host, env)
        .arg("run")
        .arg(script)
        .stdin(Stdio::null())
        .stdout(open("inspect.stdout")?)
        .stderr(open("inspect.stderr")?)
        .process_group(0)
        .spawn()
        .map_err(|e| format!("Could not start the Python host {}: {e}", host.display()))?;
    let mut watch = match Watched::new(child.id()) {
        Ok(watch) => watch,
        Err(why) => {
            if let Err(e) = child.kill().and_then(|()| child.wait().map(|_| ())) {
                eprintln!("sdk-bridge: could not stop the inspection: {e}");
            }
            return Err(why);
        }
    };
    let end = Instant::now() + INSPECT_LIMIT;
    // Wait without reaping the host: while it is an unreaped zombie, its process ID (the group
    // number) cannot be reused, so `stop` below cannot reach a stranger's processes.
    let mut late = false;
    while !crate::group::exited(child.id()) {
        if Instant::now() >= end {
            late = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Stop whatever the plugin left running, then reap the host last.
    watch.stop();
    let killed = if late { child.kill() } else { Ok(()) };
    if let Err(e) = killed {
        eprintln!("sdk-bridge: could not stop the inspection: {e}");
    }
    let status = match child.wait() {
        Ok(_) if late => format!("stopped after {} seconds", INSPECT_LIMIT.as_secs()),
        Ok(status) => status.to_string(),
        Err(e) => format!("unknown ({e})"),
    };
    Ok(status)
}

pub fn inspect(inputs: &Inputs<'_>, host: &Path, packages: &Path) -> Result<Report, String> {
    let plugin = fsutil::absolute(inputs.plugin)?;
    with_scratch("inspect", |scratch| {
        let script = scratch.join("sdk_bridge_inspect.py");
        let report_path = scratch.join("report.json");
        fs::write(&script, INSPECT).map_err(|e| format!("Could not write {}: {e}", script.display()))?;
        let home = scratch.join("home");
        fs::create_dir_all(home.join("tmp")).map_err(|e| format!("Could not create {}: {e}", home.display()))?;
        let mut env = host::environment(&home, &[]);
        env.push(("SDK_BRIDGE_PACKAGES".to_owned(), packages.as_os_str().to_owned()));
        env.push(("SDK_BRIDGE_PLUGIN".to_owned(), plugin.as_os_str().to_owned()));
        env.push(("SDK_BRIDGE_REPORT".to_owned(), report_path.as_os_str().to_owned()));
        let status = run_inspection(host, &script, &env, scratch)?;
        let text = fs::read_to_string(&report_path).map_err(|_| {
            let errors = fs::read(scratch.join("inspect.stderr")).unwrap_or_default();
            format!("The inspection did not finish (exit {status}):\n{}", verdict::clean_lines(&tail(&errors, 10)))
        })?;
        let raw: Value = serde_json::from_str(&text).map_err(|e| format!("The inspection report is damaged: {e}"))?;
        let kind = raw.get("kind").and_then(Value::as_str).unwrap_or("none").to_owned();
        let error = raw.get("error").and_then(Value::as_str).map(str::to_owned);
        let found = items(&raw);
        let contract = contract(host, scratch)?;
        let described = if kind == "register" { describe(host, &plugin, packages, scratch) } else { Described::default() };
        Ok(Report {
            plugin: plugin.to_string_lossy().into_owned(),
            kind,
            error,
            judged: verdict::judge(&found, &contract, &described, &verdict::PROVEN),
        })
    })
}

/// Mercury's plugin contract, from the host's own `initialize` answer for an empty plugin.
fn contract(host: &Path, scratch: &Path) -> Result<Contract, String> {
    let empty = scratch.join("contract-probe");
    let home = scratch.join("contract-home");
    for dir in [&empty, &home.join("tmp")] {
        fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    }
    fs::write(empty.join("__init__.py"), "def register(ctx):\n    pass\n").map_err(|e| e.to_string())?;
    fs::write(empty.join("plugin.yaml"), "name: contract-probe\nversion: 0.0.0\n").map_err(|e| e.to_string())?;
    let env = host::environment(&home, &[]);
    let mut probe = Host::start(host, &empty, &empty, &env, &home.join("host-errors.log"))?;
    let hello = probe.request_within("initialize", &json!({"protocolVersion": "2025-06-18"}), host::FIRST_CALL_LIMIT)?;
    let classes = hello
        .pointer("/capabilities/experimental/hermes/contract/classes")
        .and_then(Value::as_array)
        .ok_or("The Python host did not report Mercury's plugin contract.")?;
    Ok(classes
        .iter()
        .filter_map(|c| Some((c.get("class")?.as_str()?.to_owned(), c.get("status")?.as_str()?.to_owned())))
        .collect())
}

/// Load a register(ctx) plugin in Mercury's host and read what it registered.
fn describe(host: &Path, plugin: &Path, packages: &Path, scratch: &Path) -> Described {
    let home = scratch.join("describe-home");
    if let Err(e) = fs::create_dir_all(home.join("tmp")) {
        return Described { load_error: Some(format!("Could not create {}: {e}", home.display())), ..Described::default() };
    }
    let env = host::environment(&home, &[]);
    let attempt = Host::start(host, plugin, packages, &env, &home.join("host-errors.log")).and_then(|mut running| {
        running.request_within("initialize", &json!({"protocolVersion": "2025-06-18"}), host::FIRST_CALL_LIMIT)?;
        running.request_within("hermes/describe", &json!({}), host::CALL_LIMIT)
    });
    match attempt {
        Err(error) => Described { load_error: Some(error), ..Described::default() },
        Ok(answer) => {
            let names = |field: &str| -> Vec<String> {
                answer.get(field).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
            };
            let kinds = answer
                .get("contributions")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|c| c.get("kind").and_then(Value::as_str)).map(str::to_owned).collect())
                .unwrap_or_default();
            Described { load_error: None, unsupported: names("unsupported"), kinds }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_items_are_read_with_safe_defaults() {
        let raw = json!({"items": [
            {"kind": "tool", "name": "echo", "availability": "zero", "context": true, "is_async": false, "requires_env": ["K"], "services": ["services"], "code_read": true},
            {"kind": "hook"}
        ]});
        let found = items(&raw);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].requires_env, ["K"]);
        assert_eq!(found[0].services, ["services"]);
        assert!(!found[0].code_unread);
        assert!(found[0].context);
        assert_eq!(found[1].name, "");
        assert!(found[1].services.is_empty());
        assert!(found[1].code_unread, "a missing code_read flag means the source was not read");
        assert!(items(&json!({})).is_empty());
    }

    #[test]
    fn tails_keep_the_last_lines() {
        assert_eq!(tail(b"a\nb\nc\n", 2), "b\nc");
        assert_eq!(tail(b"", 2), "");
    }

    #[test]
    fn install_never_uses_an_index_with_wheels_and_pins_hashes_without() {
        let root = fsutil::scratch_dir("test-install-args").unwrap();
        let wheels = root.join("wheels");
        fs::create_dir(&wheels).unwrap();
        fs::write(wheels.join("pydantic-2.13.4-py3-none-any.whl"), "x").unwrap();
        let args: Vec<String> = install_args(Some(&wheels), &root).unwrap().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args[0], "--no-index");
        assert_eq!(args[1], "--find-links");
        assert!(args[3].ends_with("pydantic-2.13.4-py3-none-any.whl"));
        let args: Vec<String> = install_args(None, &root).unwrap().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args[..2], ["--require-hashes", "-r"]);
        let pinned = fs::read_to_string(&args[2]).unwrap();
        let requirements: Vec<&str> = pinned.lines().filter(|l| !l.starts_with('#') && !l.starts_with(' ')).collect();
        assert_eq!(requirements.len(), 5, "pydantic and its four dependencies");
        assert!(requirements.iter().all(|r| r.contains("==")), "every version is exact");
        assert!(pinned.lines().filter(|l| l.contains("--hash=sha256:")).count() >= 5);
        fs::remove_dir_all(root).unwrap();
    }
}
