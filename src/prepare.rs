//! `prepare`: write a NEW folder that `serve` can run. The original plugin is not changed.
//!
//! Layout of the new folder (owner-only):
//!   plugin/              the wrapper that Mercury's Python host loads
//!     __init__.py        the bridge (src/py/bridge.py)
//!     plugin.yaml        a minimal manifest
//!     bridge.json        the tools that may be served
//!     sdk_plugin/        a copy of the original plugin (copied first; the copy is inspected)
//!   packages/            hermes_sdk (copied from the named Hermes checkout) and pydantic
//!   token                the bearer token, owner-only
//!   sdk-bridge.json      what was prepared, the fingerprint of every file, the port
//!   sdk-bridge.seal      the seal of sdk-bridge.json (the key is in the state folder, see `seal`)

use crate::verdict::{self, Verdict};
use crate::{fingerprint, fsutil, inspect, seal, serve, token};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

const BRIDGE: &str = include_str!("py/bridge.py");
const MANIFEST: &str = seal::MANIFEST;

/// What the user chose on the command line for `prepare`.
pub struct Options {
    pub tools_only: bool,
    pub allow_unproven: bool,
}

/// What `serve` needs from `sdk-bridge.json`.
pub struct Manifest {
    pub name: String,
    pub host: PathBuf,
    pub host_sha256: String,
    pub port: u16,
    pub tools: Vec<String>,
    pub left_out: Vec<String>,
    pub requires_env: Vec<String>,
    pub token_sha256: String,
    pub files: fingerprint::Prints,
}

fn strings(value: &Value, field: &str) -> Result<Vec<String>, String> {
    value
        .get(field)
        .and_then(Value::as_array)
        .ok_or(format!("{MANIFEST} has no '{field}' list. Run prepare again."))?
        .iter()
        .map(|v| v.as_str().map(str::to_owned).ok_or(format!("{MANIFEST} has a damaged '{field}' list.")))
        .collect()
}

impl Manifest {
    /// Read `sdk-bridge.json` after its seal is checked.
    pub fn read(out: &Path, state: &Path) -> Result<Self, String> {
        let bytes = seal::open(out, state)?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|e| format!("{} is damaged: {e}", out.join(MANIFEST).display()))?;
        let text_field = |field: &str| value.get(field).and_then(Value::as_str).map(str::to_owned).ok_or(format!("{MANIFEST} has no '{field}'."));
        let port = value.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).ok_or(format!("{MANIFEST} has no valid port."))?;
        Ok(Self {
            name: text_field("name")?,
            host: PathBuf::from(text_field("host")?),
            host_sha256: text_field("host_sha256")?,
            port,
            tools: strings(&value, "tools")?,
            left_out: strings(&value, "left_out")?,
            requires_env: strings(&value, "requires_env")?,
            token_sha256: text_field("token_sha256")?,
            files: fingerprint::from_json(value.get("files").unwrap_or(&Value::Null))?,
        })
    }

    /// The bytes that `prepare` writes and seals.
    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        let value = json!({
            "name": self.name,
            "host": self.host.to_string_lossy(),
            "host_sha256": self.host_sha256,
            "port": self.port,
            "tools": self.tools,
            "left_out": self.left_out,
            "requires_env": self.requires_env,
            "token_sha256": self.token_sha256,
            "files": fingerprint::to_json(&self.files),
        });
        serde_json::to_vec_pretty(&value).map_err(|e| format!("Could not write {MANIFEST}: {e}"))
    }
}

/// A server name that Mercury accepts: letters, digits, '-' or '_', no "__", at most 48.
pub fn server_name(folder: &Path) -> String {
    let raw = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut name: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect();
    while name.contains("--") {
        name = name.replace("--", "-");
    }
    let name = name.trim_matches('-');
    let name = if name.is_empty() { "sdk-plugin" } else { name };
    name.chars().take(48).collect::<String>().trim_end_matches('-').to_owned()
}

/// A free loopback port, so the address in Mercury's settings stays the same each start.
fn free_port() -> Result<u16, String> {
    let probe = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("Could not find a free port: {e}"))?;
    probe.local_addr().map(|a| a.port()).map_err(|e| format!("Could not find a free port: {e}"))
}

/// The new folder, as an absolute path. It must not exist, and it must not be inside the plugin
/// (a copy into itself would never end).
fn new_folder(plugin: &Path, out: &Path) -> Result<PathBuf, String> {
    if out.exists() {
        return Err(format!("{} already exists. prepare writes a NEW folder; name one that does not exist.", out.display()));
    }
    let out = fsutil::absolute_new(out)?;
    if out.starts_with(fsutil::absolute(plugin)?) {
        return Err(format!("{} is inside the plugin folder. Name a folder outside it.", out.display()));
    }
    Ok(out)
}

pub fn prepare(inputs: &inspect::Inputs<'_>, out: &Path, options: &Options, state: &Path) -> Result<(), String> {
    if !inputs.plugin.join("__init__.py").is_file() {
        return Err(format!("{} has no __init__.py, so it is not a plugin folder.", inputs.plugin.display()));
    }
    let out = new_folder(inputs.plugin, out)?;
    println!("Warning: prepare imports the plugin. Its code runs with your rights. Mercury does not check a plugin");
    println!("that comes in through a tool server address; sdk-bridge does its own checks instead. This is not a sandbox.");
    fs::DirBuilder::new().mode(0o700).create(&out).map_err(|e| format!("Could not create {}: {e}", out.display()))?;
    let result = build(inputs, &out, options, state);
    if result.is_err() {
        // A half-written folder must not look prepared.
        if let Err(e) = fs::remove_dir_all(&out) {
            eprintln!("sdk-bridge: could not remove the unfinished folder {}: {e}", out.display());
        }
    }
    result
}

/// The copy and the packages, fingerprinted.
fn copy_prints(copy: &Path, packages: &Path) -> Result<fingerprint::Prints, String> {
    let mut prints = fingerprint::tree(copy, "plugin/sdk_plugin")?;
    prints.extend(fingerprint::tree(packages, "packages")?);
    Ok(prints)
}

/// The tools to serve and the labels of what is left out, under the user's options.
fn choose(judged: &[verdict::Judged], options: &Options) -> Result<(Vec<String>, Vec<String>), String> {
    let unproven: Vec<String> = judged.iter().filter(|j| j.serves() && j.verdict == Verdict::NotProven).map(verdict::Judged::label).collect();
    if !unproven.is_empty() && !options.allow_unproven {
        return Err(format!(
            "The plugin has {} tool(s) that no test proves yet: {}. Nothing was prepared.\nTo serve them anyway, run prepare again with --allow-unproven.",
            unproven.len(),
            verdict::clean(&unproven.join("; "))
        ));
    }
    let served: Vec<String> = judged.iter().filter(|j| j.serves()).map(|j| j.name.clone()).collect();
    let left_out: Vec<String> = judged.iter().filter(|j| !j.serves()).map(verdict::Judged::label).collect();
    if served.is_empty() {
        return Err("The plugin has no tool that sdk-bridge can serve. Nothing was prepared.".to_owned());
    }
    if !left_out.is_empty() && !options.tools_only {
        return Err(format!(
            "The plugin declares {} thing(s) that sdk-bridge cannot serve (listed above). Nothing was prepared.\nTo prepare only the tools, run prepare again with --tools-only.",
            left_out.len()
        ));
    }
    Ok((served, left_out))
}

fn build(inputs: &inspect::Inputs<'_>, out: &Path, options: &Options, state: &Path) -> Result<(), String> {
    let host = fsutil::absolute(inputs.host)?;
    let wrapper = out.join("plugin");
    let copy = wrapper.join("sdk_plugin");
    let packages = out.join("packages");
    // Copy first and inspect the copy, so that what was judged is what is served.
    fsutil::copy_tree(inputs.plugin, &copy)?;
    let on_copy = inspect::Inputs { plugin: &copy, ..*inputs };
    inspect::install_packages(&on_copy, &host, &packages)?;
    let before = copy_prints(&copy, &packages)?;
    let mut report = inspect::inspect(&on_copy, &host, &packages)?;
    let changed = fingerprint::differences(&before, &copy_prints(&copy, &packages)?);
    if !changed.is_empty() {
        return Err(format!(
            "The plugin changed files when it was imported, so nothing was prepared:\n  {}",
            changed.join("\n  ")
        ));
    }
    report.plugin = fsutil::absolute(inputs.plugin)?.to_string_lossy().into_owned();
    print!("{}", verdict::render(&report));
    if report.kind != "sdk" {
        if let Some(problem) = &report.error {
            return Err(format!("Nothing was prepared. {}", verdict::clean(problem)));
        }
        return Err("This is not a merged-SDK plugin. sdk-bridge prepares SDK plugins only. Mercury itself loads register(ctx) plugins only from its own plugin catalog.".to_owned());
    }
    let (served, left_out) = choose(&report.judged, options)?;
    let mut requires_env: Vec<String> = Vec::new();
    for name in report.judged.iter().filter(|j| j.serves()).flat_map(|j| j.requires_env.iter()) {
        if !requires_env.contains(name) {
            requires_env.push(name.clone());
        }
    }

    let write = |name: &str, text: &str| fs::write(wrapper.join(name), text).map_err(|e| format!("Could not write {name}: {e}"));
    write("__init__.py", BRIDGE)?;
    write("plugin.yaml", "name: sdk-bridge-wrapper\nversion: 0.1.0\ndescription: Written by sdk-bridge prepare\n")?;
    write("bridge.json", &json!({"tools": served}).to_string())?;
    let token = token::generate()?;
    fsutil::write_private(&out.join("token"), token.as_bytes())?;

    // Nothing that serve loads may be writable by the group or others (serve checks this).
    fsutil::drop_shared_write(&wrapper)?;
    fsutil::drop_shared_write(&packages)?;
    let mut files = fingerprint::tree(&wrapper, "plugin")?;
    files.extend(fingerprint::tree(&packages, "packages")?);
    let manifest = Manifest {
        name: server_name(inputs.plugin),
        host_sha256: fingerprint::file_hash(&host)?,
        host,
        port: free_port()?,
        tools: served,
        left_out,
        requires_env,
        token_sha256: fingerprint::bytes_hash(token.as_bytes()),
        files,
    };
    seal::write(out, &manifest.to_bytes()?, state)?;
    println!();
    println!("Prepared {} tool(s) in {}: {}", manifest.tools.len(), out.display(), verdict::clean(&manifest.tools.join(", ")));
    if !manifest.left_out.is_empty() {
        println!("Left out (not served): {}", verdict::clean(&manifest.left_out.join("; ")));
    }
    if !manifest.requires_env.is_empty() {
        println!(
            "The tools ask for these environment variables: {}. serve passes one only when you name it: serve --pass-env NAME.",
            verdict::clean(&manifest.requires_env.join(", "))
        );
    }
    println!("The seal key is in {}. serve needs the same state folder.", state.display());
    println!(
        "This folder has its own port ({}) and token. A new prepare makes a new port and token: then change Mercury's settings too.",
        manifest.port
    );
    println!("The original plugin was not changed. Next: {}", next_command(out, &manifest.requires_env));
    Ok(())
}

/// The `serve` command to run next: with a `--pass-env` for each variable that the tools ask for.
fn next_command(out: &Path, requires_env: &[String]) -> String {
    let names: Vec<&str> = requires_env.iter().map(String::as_str).collect();
    serve::serve_command(out, &names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_names_fit_mercury_rules() {
        assert_eq!(server_name(Path::new("/x/my_plugin")), "my-plugin");
        assert_eq!(server_name(Path::new("/x/__weird__")), "weird");
        assert_eq!(server_name(Path::new("/x/---")), "sdk-plugin");
        assert_eq!(server_name(Path::new(&format!("/x/{}", "a".repeat(60)))).len(), 48);
    }

    #[test]
    fn the_new_folder_must_be_new_and_outside_the_plugin() {
        let root = fsutil::scratch_dir("test-new-folder").unwrap();
        let plugin = root.join("plugin");
        fs::create_dir(&plugin).unwrap();
        assert!(new_folder(&plugin, &plugin.join("out")).unwrap_err().contains("inside the plugin"));
        assert!(new_folder(&plugin, &plugin).unwrap_err().contains("already exists"));
        assert_eq!(new_folder(&plugin, &root.join("out")).unwrap(), fsutil::absolute(&root).unwrap().join("out"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unproven_tools_need_their_own_flag_and_other_things_need_tools_only() {
        let judged = |verdict: Verdict, kind: &str, name: &str| verdict::Judged {
            kind: kind.into(),
            name: name.into(),
            verdict,
            reason: String::new(),
            requires_env: Vec::new(),
        };
        let both = Options { tools_only: false, allow_unproven: false };
        let plain = [judged(Verdict::Works, "tool", "a")];
        assert_eq!(choose(&plain, &both).unwrap(), (vec!["a".to_owned()], Vec::new()));
        let unproven = [judged(Verdict::Works, "tool", "a"), judged(Verdict::NotProven, "tool", "b")];
        assert!(choose(&unproven, &both).unwrap_err().contains("--allow-unproven"));
        let allowed = Options { tools_only: false, allow_unproven: true };
        assert_eq!(choose(&unproven, &allowed).unwrap().0, ["a", "b"]);
        let mixed = [judged(Verdict::Works, "tool", "a"), judged(Verdict::NeedsMercury, "hook", "h")];
        assert!(choose(&mixed, &both).unwrap_err().contains("--tools-only"));
        let only = Options { tools_only: true, allow_unproven: false };
        assert_eq!(choose(&mixed, &only).unwrap().1, ["event hook 'h' (needs Mercury)"]);
    }

    #[test]
    fn the_next_command_names_each_variable_to_pass() {
        assert_eq!(next_command(Path::new("/o"), &[]), "sdk-bridge serve /o");
        let names = ["KIT_DEMO_VALUE".to_owned(), "OTHER".to_owned()];
        assert_eq!(next_command(Path::new("/o"), &names), "sdk-bridge serve /o --pass-env KIT_DEMO_VALUE --pass-env OTHER");
        let unsafe_names = ["A".to_owned(), "B C".to_owned(), "PATH".to_owned(), "`x`".to_owned()];
        assert_eq!(next_command(Path::new("/o"), &unsafe_names), "sdk-bridge serve /o --pass-env A");
    }

    #[test]
    fn a_manifest_survives_a_round_trip_through_its_seal() {
        let root = fsutil::scratch_dir("test-manifest").unwrap();
        let manifest = Manifest {
            name: "n".into(),
            host: PathBuf::from("/h"),
            host_sha256: "a".repeat(64),
            port: 9000,
            tools: vec!["echo".into()],
            left_out: Vec::new(),
            requires_env: vec!["K".into()],
            token_sha256: "b".repeat(64),
            files: [("plugin/x".to_owned(), "c:644".to_owned())].into_iter().collect(),
        };
        seal::write(&root, &manifest.to_bytes().unwrap(), &root.join("state")).unwrap();
        let read = Manifest::read(&root, &root.join("state")).unwrap();
        assert_eq!(read.to_bytes().unwrap(), manifest.to_bytes().unwrap());
        fs::remove_dir_all(root).unwrap();
    }
}
