//! The seal on `sdk-bridge.json`, with a key that lives OUTSIDE every prepared folder.
//!
//! `sdk-bridge.json` holds the fingerprint of every file, the path and hash of the Python host,
//! the tools and the environment names. Anyone who can write the prepared folder could change it
//! to match a changed file. So `prepare` seals its exact bytes with HMAC-SHA256 and a key kept in
//! sdk-bridge's own state folder, and `serve` checks the seal before it reads anything else.
//!
//! The limit, said plainly: the key is a file of the user. Code that runs as the user can read it,
//! and plugin code runs as the user (in `check`, `prepare` and `serve`). The seal stops a change by
//! anyone who cannot read the user's files. It is not a sandbox.

use crate::{fingerprint, fsutil, token};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

pub const MANIFEST: &str = "sdk-bridge.json";
pub const SEAL: &str = "sdk-bridge.seal";
const KEY: &str = "key";

/// The state folder: $SDK_BRIDGE_STATE, else $XDG_STATE_HOME/sdk-bridge, else
/// $HOME/.local/state/sdk-bridge. It must be an absolute path.
pub fn state_dir() -> Result<PathBuf, String> {
    let absolute = |value: std::ffi::OsString, name: &str| {
        let path = PathBuf::from(value);
        if path.is_absolute() { Ok(path) } else { Err(format!("{name} must be an absolute path.")) }
    };
    if let Some(value) = std::env::var_os("SDK_BRIDGE_STATE").filter(|v| !v.is_empty()) {
        return absolute(value, "SDK_BRIDGE_STATE");
    }
    if let Some(value) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return Ok(absolute(value, "XDG_STATE_HOME")?.join("sdk-bridge"));
    }
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty()).ok_or("Set HOME or SDK_BRIDGE_STATE: sdk-bridge keeps its seal key there.")?;
    Ok(absolute(home, "HOME")?.join(".local/state/sdk-bridge"))
}

/// The seal key. `create` makes the folder (owner-only) and a new key when none exists.
fn key(state: &Path, create: bool) -> Result<Vec<u8>, String> {
    let path = state.join(KEY);
    if create {
        fsutil::private_dir(state)?;
        if !path.exists() {
            fsutil::write_private(&path, token::generate()?.as_bytes())?;
        }
    } else if !path.exists() {
        return Err(format!(
            "The seal key {} does not exist, so the folder cannot be checked. Run prepare again (with the same SDK_BRIDGE_STATE).",
            path.display()
        ));
    }
    let text = fsutil::read_private(&path, "seal key")?;
    let meta = fs::symlink_metadata(state).map_err(|e| format!("Could not read {}: {e}", state.display()))?;
    if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o077 != 0 {
        return Err(format!("Other users can open the state folder {}. Run: chmod 700 {}", state.display(), state.display()));
    }
    let key = text.trim().as_bytes().to_vec();
    if key.len() < 32 {
        return Err(format!("The seal key {} is too short.", path.display()));
    }
    Ok(key)
}

/// HMAC-SHA256 (RFC 2104).
pub fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    const BLOCK: usize = 64;
    let hashed;
    let key = if key.len() > BLOCK {
        hashed = Sha256::digest(key);
        hashed.as_slice()
    } else {
        key
    };
    let mut block = [0_u8; BLOCK];
    for (slot, byte) in block.iter_mut().zip(key) {
        *slot = *byte;
    }
    let inner_pad: Vec<u8> = block.iter().map(|b| b ^ 0x36).collect();
    let outer_pad: Vec<u8> = block.iter().map(|b| b ^ 0x5c).collect();
    let inner = Sha256::new().chain_update(&inner_pad).chain_update(data).finalize();
    Sha256::new().chain_update(&outer_pad).chain_update(inner).finalize().to_vec()
}

/// Write `sdk-bridge.json` with these bytes, and its seal.
pub fn write(out: &Path, manifest: &[u8], state: &Path) -> Result<(), String> {
    let seal = fingerprint::hex(&hmac(&key(state, true)?, manifest));
    fs::write(out.join(MANIFEST), manifest).map_err(|e| format!("Could not write {MANIFEST}: {e}"))?;
    fs::write(out.join(SEAL), seal).map_err(|e| format!("Could not write {SEAL}: {e}"))
}

/// The bytes of `sdk-bridge.json`, after the seal is checked.
pub fn open(out: &Path, state: &Path) -> Result<Vec<u8>, String> {
    let manifest = fs::read(out.join(MANIFEST)).map_err(|e| format!("{} is not a prepared folder ({e}). Run prepare first.", out.display()))?;
    let seal = fs::read_to_string(out.join(SEAL)).map_err(|_| {
        format!("{} has no seal ({SEAL}), so serve will not start. Run prepare again into a new folder.", out.display())
    })?;
    let expected = fingerprint::hex(&hmac(&key(state, false)?, &manifest));
    if !token::same(&expected, seal.trim()) {
        return Err(format!(
            "The seal of {} does not match, so serve will not start.\nThe file was changed after prepare, or the folder was prepared with another state folder ({}).\nRun prepare again into a new folder.",
            out.join(MANIFEST).display(),
            state.display()
        ));
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc_4231() {
        let short = hmac(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(fingerprint::hex(&short), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        let long = hmac(&[0xaa; 131], b"Test Using Larger Than Block-Size Key - Hash Key First");
        assert_eq!(fingerprint::hex(&long), "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54");
    }

    #[test]
    fn a_sealed_manifest_opens_and_any_change_is_refused() {
        let root = fsutil::scratch_dir("test-seal").unwrap();
        let (out, state) = (root.join("out"), root.join("state"));
        fs::create_dir(&out).unwrap();
        write(&out, b"{\"tools\":[\"echo\"]}", &state).unwrap();
        assert_eq!(open(&out, &state).unwrap(), b"{\"tools\":[\"echo\"]}");
        let mode = |p: &Path| std::os::unix::fs::PermissionsExt::mode(&fs::metadata(p).unwrap().permissions()) & 0o777;
        assert_eq!(mode(&state), 0o700);
        assert_eq!(mode(&state.join(KEY)), 0o600);

        // A change to the manifest without the key: refused.
        fs::write(out.join(MANIFEST), b"{\"tools\":[\"echo\",\"other\"]}").unwrap();
        assert!(open(&out, &state).unwrap_err().contains("does not match"));
        // A seal made with another key: refused.
        write(&out, b"{}", &root.join("other-state")).unwrap();
        assert!(open(&out, &state).unwrap_err().contains("does not match"));
        // No seal, or no key: refused.
        fs::remove_file(out.join(SEAL)).unwrap();
        assert!(open(&out, &state).unwrap_err().contains("no seal"));
        write(&out, b"{}", &state).unwrap();
        assert!(open(&out, &root.join("missing")).unwrap_err().contains("does not exist"));
        fs::remove_dir_all(root).unwrap();
    }
}
