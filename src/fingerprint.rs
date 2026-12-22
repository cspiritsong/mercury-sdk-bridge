//! Fingerprint of a prepared folder: the SHA-256 and the mode of every file, by relative path.
//! `serve` refuses to start when a file was changed, added, removed or re-moded after `prepare`.
//! Only regular files and folders are allowed. A name that is not UTF-8 is refused, so that two
//! names cannot share one record.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

pub type Prints = BTreeMap<String, String>;

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn file_hash(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    Ok(bytes_hash(&bytes))
}

pub fn bytes_hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Every regular file under `root`, keyed as `<label>/<relative path>`, valued "<sha256>:<mode>".
pub fn tree(root: &Path, label: &str) -> Result<Prints, String> {
    let mut prints = Prints::new();
    walk(root, label, &mut prints)?;
    Ok(prints)
}

fn walk(dir: &Path, prefix: &str, prints: &mut Prints) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("Could not read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Could not read {}: {e}", dir.display()))?;
        let path = entry.path();
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| format!("{} has a name that is not UTF-8; a prepared folder holds none.", path.display()))?;
        let key = format!("{prefix}/{name}");
        let kind = entry.file_type().map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        if kind.is_symlink() {
            return Err(format!("{} is a symbolic link; a prepared folder holds none.", path.display()));
        } else if kind.is_dir() {
            walk(&path, &key, prints)?;
        } else if kind.is_file() {
            let mode = entry.metadata().map_err(|e| format!("Could not read {}: {e}", path.display()))?.permissions().mode() & 0o7777;
            prints.insert(key, format!("{}:{mode:o}", file_hash(&path)?));
        } else {
            return Err(format!("{} is not a regular file or folder (a pipe, socket or device); a prepared folder holds none.", path.display()));
        }
    }
    Ok(())
}

/// Plain lines for each difference. Empty means the same.
pub fn differences(recorded: &Prints, now: &Prints) -> Vec<String> {
    let mut lines = Vec::new();
    for (path, hash) in recorded {
        match now.get(path) {
            None => lines.push(format!("removed: {path}")),
            Some(current) if current != hash => lines.push(format!("changed: {path}")),
            Some(_) => {}
        }
    }
    for path in now.keys().filter(|path| !recorded.contains_key(*path)) {
        lines.push(format!("added: {path}"));
    }
    lines
}

pub fn to_json(prints: &Prints) -> serde_json::Value {
    serde_json::Value::Object(prints.iter().map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone()))).collect())
}

pub fn from_json(value: &serde_json::Value) -> Result<Prints, String> {
    let object = value.as_object().ok_or("The fingerprint list in sdk-bridge.json is damaged.")?;
    object
        .iter()
        .map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())).ok_or_else(|| "The fingerprint list in sdk-bridge.json is damaged.".to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_an_addition_a_removal_and_a_mode_are_all_reported() {
        let root = crate::fsutil::scratch_dir("test-print").unwrap();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("a.py"), "a").unwrap();
        fs::write(root.join("sub/b.py"), "b").unwrap();
        fs::write(root.join("c.py"), "c").unwrap();
        let before = tree(&root, "plugin").unwrap();
        assert_eq!(before.len(), 3);
        assert!(before["plugin/a.py"].contains(':'), "the mode is recorded");
        assert!(differences(&before, &tree(&root, "plugin").unwrap()).is_empty());
        assert_eq!(from_json(&to_json(&before)).unwrap(), before);

        fs::write(root.join("a.py"), "A").unwrap();
        fs::write(root.join("new.py"), "n").unwrap();
        fs::remove_file(root.join("sub/b.py")).unwrap();
        fs::set_permissions(root.join("c.py"), fs::Permissions::from_mode(0o755)).unwrap();
        let mut lines = differences(&before, &tree(&root, "plugin").unwrap());
        lines.sort();
        assert_eq!(lines, ["added: plugin/new.py", "changed: plugin/a.py", "changed: plugin/c.py", "removed: plugin/sub/b.py"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pipes_and_names_that_are_not_utf8_are_refused() {
        use std::os::unix::ffi::OsStrExt;
        let root = crate::fsutil::scratch_dir("test-print-odd").unwrap();
        fs::write(root.join(std::ffi::OsStr::from_bytes(b"x\xfe.py")), "x").unwrap();
        assert!(tree(&root, "plugin").unwrap_err().contains("not UTF-8"));
        fs::remove_dir_all(&root).unwrap();
        fs::create_dir(&root).unwrap();
        let made = std::process::Command::new("mkfifo").arg(root.join("pipe")).status().unwrap();
        assert!(made.success());
        assert!(tree(&root, "plugin").unwrap_err().contains("not a regular file"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn hex_is_lowercase_and_padded() {
        assert_eq!(hex(&[0, 15, 255]), "000fff");
    }
}
