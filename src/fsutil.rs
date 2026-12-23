//! Small file helpers. Symbolic links are refused: a link could point outside the plugin, and the
//! fingerprint must cover what the host really loads.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Folder names that never belong in a copy: caches and version control.
const SKIPPED: [&str; 2] = ["__pycache__", ".git"];

pub fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("Could not create {}: {e}", to.display()))?;
    let mut entries: Vec<_> = fs::read_dir(from)
        .map_err(|e| format!("Could not read {}: {e}", from.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("Could not read {}: {e}", from.display()))?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        if SKIPPED.iter().any(|skip| name == *skip) {
            continue;
        }
        let source = entry.path();
        if name.to_str().is_none() {
            return Err(format!("{} has a name that is not UTF-8. Rename it first.", source.display()));
        }
        let kind = entry.file_type().map_err(|e| format!("Could not read {}: {e}", source.display()))?;
        let target = to.join(&name);
        if kind.is_symlink() {
            return Err(format!("{} is a symbolic link. Copy the real file into the plugin first.", source.display()));
        } else if kind.is_dir() {
            copy_tree(&source, &target)?;
        } else if kind.is_file() {
            fs::copy(&source, &target).map_err(|e| format!("Could not copy {}: {e}", source.display()))?;
        } else {
            return Err(format!("{} is not a regular file or folder.", source.display()));
        }
    }
    Ok(())
}

/// Write a new file that only the owner can read and write. An existing file is an error.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("Could not create {}: {e}", path.display()))?;
    file.write_all(bytes).map_err(|e| format!("Could not write {}: {e}", path.display()))
}

/// The user ID that this process runs as (the owner of /proc/self on Linux).
pub fn my_uid() -> Result<u32, String> {
    fs::metadata("/proc/self").map(|m| m.uid()).map_err(|e| format!("Could not read /proc/self: {e}"))
}

/// Read a file that must be a regular file, owned by this user, that no other user can read or
/// change. `what` names it in the error.
pub fn read_private(path: &Path, what: &str) -> Result<String, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("Could not read the {what} {}: {e}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!("The {what} {} is not a regular file.", path.display()));
    }
    if meta.uid() != my_uid()? {
        return Err(format!("The {what} {} belongs to another user. Use only your own files.", path.display()));
    }
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "Other users can read or change the {what} {}. Run: chmod 600 {}",
            path.display(),
            path.display()
        ));
    }
    fs::read_to_string(path).map_err(|e| format!("Could not read the {what} {}: {e}", path.display()))
}

/// Create a folder (and its parents) that only the owner can use, or tighten one that exists.
/// A folder that belongs to another user is refused.
pub fn private_dir(path: &Path) -> Result<(), String> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| format!("Could not create {}: {e}", path.display()))?;
    let meta = fs::symlink_metadata(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    if !meta.file_type().is_dir() {
        return Err(format!("{} is not a folder.", path.display()));
    }
    if meta.uid() != my_uid()? {
        return Err(format!("{} belongs to another user. Use a folder of your own.", path.display()));
    }
    if meta.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|e| format!("Could not limit {} to you: {e}", path.display()))?;
    }
    Ok(())
}

/// A new, empty scratch folder that the caller removes. Only the owner can use it.
pub fn scratch_dir(label: &str) -> Result<PathBuf, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("The clock is before 1970: {e}"))?
        .as_nanos();
    let path = std::env::temp_dir().join(format!("sdk-bridge-{label}-{}-{nanos}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&path).map_err(|e| format!("Could not create {}: {e}", path.display()))?;
    Ok(path)
}

/// The absolute form of a path that exists.
pub fn absolute(path: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(path).map_err(|e| format!("{} cannot be used: {e}", path.display()))
}

/// A program, as an absolute path. A bare name (no '/') is looked up on PATH first, as a shell
/// does; when PATH has no such program, the name is read as a path in the current folder.
pub fn program(name: &Path) -> Result<PathBuf, String> {
    let bare = !name.as_os_str().as_encoded_bytes().contains(&b'/');
    if bare && !name.as_os_str().is_empty() {
        let paths = std::env::var_os("PATH").unwrap_or_default();
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(name);
            let runnable = fs::metadata(&candidate).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
            if runnable {
                return absolute(&candidate);
            }
        }
        if !name.exists() {
            return Err(format!(
                "{} is not on PATH and not in this folder. Give the full path of mercury-python-host, for example --host /opt/mercury/bin/mercury-python-host.",
                name.display()
            ));
        }
    }
    absolute(name)
}

/// Remove the group and other write bits from every folder and file under `root` (and `root`).
pub fn drop_shared_write(root: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(root).map_err(|e| format!("Could not read {}: {e}", root.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{} is a symbolic link; a prepared folder holds none.", root.display()));
    }
    let mode = meta.permissions().mode();
    if mode & 0o022 != 0 {
        fs::set_permissions(root, fs::Permissions::from_mode(mode & !0o022 & 0o7777))
            .map_err(|e| format!("Could not limit {} to you: {e}", root.display()))?;
    }
    if meta.is_dir() {
        for entry in fs::read_dir(root).map_err(|e| format!("Could not read {}: {e}", root.display()))? {
            let entry = entry.map_err(|e| format!("Could not read {}: {e}", root.display()))?;
            drop_shared_write(&entry.path())?;
        }
    }
    Ok(())
}

/// `serve`'s check that nobody else can change the prepared files: the prepared folder is not
/// named through a symbolic link, belongs to the user and only the user can open it (700), and
/// every folder and file under `plugin/` and `packages/` (those two included) belongs to the user
/// and the group and others cannot write it. Returns the absolute path of the folder.
pub fn check_prepared(given: &Path) -> Result<PathBuf, String> {
    // components() drops a trailing '/', which would make the next call follow a link.
    let named: PathBuf = given.components().collect();
    let meta = fs::symlink_metadata(&named).map_err(|e| format!("{} cannot be used: {e}", given.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{} is a symbolic link. Name the prepared folder itself.", given.display()));
    }
    if !meta.is_dir() {
        return Err(format!("{} is not a folder.", given.display()));
    }
    let out = absolute(&named)?;
    let uid = my_uid()?;
    let meta = fs::symlink_metadata(&out).map_err(|e| format!("Could not read {}: {e}", out.display()))?;
    if meta.uid() != uid {
        return Err(format!("The prepared folder {} belongs to another user, so serve will not start.", out.display()));
    }
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "Other users can open the prepared folder {}, so serve will not start. Run: chmod 700 {}",
            out.display(),
            out.display()
        ));
    }
    for part in ["plugin", "packages"] {
        owned_and_closed(&out.join(part), uid)?;
    }
    Ok(out)
}

fn owned_and_closed(path: &Path, uid: u32) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{} is a symbolic link; a prepared folder holds none.", path.display()));
    }
    if meta.uid() != uid {
        return Err(format!("{} belongs to another user, so serve will not start. Run prepare again.", path.display()));
    }
    if meta.permissions().mode() & 0o022 != 0 {
        return Err(format!(
            "The group or other users can change {}, so serve will not start. Run prepare again into a new folder.",
            path.display()
        ));
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).map_err(|e| format!("Could not read {}: {e}", path.display()))? {
            let entry = entry.map_err(|e| format!("Could not read {}: {e}", path.display()))?;
            owned_and_closed(&entry.path(), uid)?;
        }
    }
    Ok(())
}

/// The absolute form of a NEW path whose parent folder exists.
pub fn absolute_new(path: &Path) -> Result<PathBuf, String> {
    let name = path.file_name().ok_or(format!("{} does not name a folder.", path.display()))?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let parent = fs::canonicalize(parent).map_err(|e| format!("The folder {} must exist first: {e}", parent.display()))?;
    Ok(parent.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_name_is_found_on_path_and_a_path_stays_a_path() {
        let sh = program(Path::new("sh")).unwrap();
        assert!(sh.is_absolute() && sh.is_file(), "{}", sh.display());
        let missing = program(Path::new("sdk-bridge-no-such-program")).unwrap_err();
        assert!(missing.contains("not on PATH") && missing.contains("full path"), "{missing}");
        let root = scratch_dir("test-program").unwrap();
        let file = root.join("host");
        fs::write(&file, "x").unwrap();
        assert_eq!(program(&file).unwrap(), absolute(&file).unwrap());
        assert!(program(&root.join("absent")).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_skips_caches_and_refuses_links() {
        let root = scratch_dir("test-copy").unwrap();
        let from = root.join("from");
        fs::create_dir_all(from.join("sub/__pycache__")).unwrap();
        fs::write(from.join("a.py"), "a").unwrap();
        fs::write(from.join("sub/b.py"), "b").unwrap();
        fs::write(from.join("sub/__pycache__/b.pyc"), "x").unwrap();
        copy_tree(&from, &root.join("to")).unwrap();
        assert_eq!(fs::read_to_string(root.join("to/sub/b.py")).unwrap(), "b");
        assert!(!root.join("to/sub/__pycache__").exists());

        std::os::unix::fs::symlink("/etc/hostname", from.join("link")).unwrap();
        let refused = copy_tree(&from, &root.join("to2")).unwrap_err();
        assert!(refused.contains("symbolic link"), "{refused}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_refuses_names_that_are_not_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let root = scratch_dir("test-copy-name").unwrap();
        let from = root.join("from");
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join(std::ffi::OsStr::from_bytes(b"bad\xff.py")), "x").unwrap();
        let refused = copy_tree(&from, &root.join("to")).unwrap_err();
        assert!(refused.contains("not UTF-8"), "{refused}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn private_files_are_owner_only_and_never_overwritten() {
        let root = scratch_dir("test-private").unwrap();
        assert_eq!(fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
        let path = root.join("secret");
        write_private(&path, b"x").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(write_private(&path, b"y").is_err());
        assert_eq!(read_private(&path, "test file").unwrap(), "x");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(read_private(&path, "test file").unwrap_err().contains("chmod 600"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn private_folders_are_created_or_tightened() {
        let root = scratch_dir("test-private-dir").unwrap();
        let open = root.join("open");
        fs::create_dir(&open).unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
        private_dir(&open).unwrap();
        assert_eq!(fs::metadata(&open).unwrap().permissions().mode() & 0o777, 0o700);
        private_dir(&root.join("new/deeper")).unwrap();
        assert_eq!(fs::metadata(root.join("new/deeper")).unwrap().permissions().mode() & 0o777, 0o700);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_prepared_folder_must_be_closed_to_others() {
        let root = scratch_dir("test-prepared").unwrap();
        let out = root.join("out");
        fs::create_dir_all(out.join("plugin/sdk_plugin")).unwrap();
        fs::create_dir_all(out.join("packages/hermes_sdk")).unwrap();
        fs::write(out.join("plugin/sdk_plugin/__init__.py"), "x").unwrap();
        fs::write(out.join("packages/hermes_sdk/a.py"), "x").unwrap();
        fs::set_permissions(out.join("packages/hermes_sdk"), fs::Permissions::from_mode(0o775)).unwrap();
        fs::set_permissions(out.join("plugin/sdk_plugin/__init__.py"), fs::Permissions::from_mode(0o666)).unwrap();
        fs::set_permissions(&out, fs::Permissions::from_mode(0o700)).unwrap();
        // Before prepare drops the shared write bits: refused.
        assert!(check_prepared(&out).unwrap_err().contains("can change"));
        drop_shared_write(&out.join("plugin")).unwrap();
        drop_shared_write(&out.join("packages")).unwrap();
        assert_eq!(fs::metadata(out.join("plugin/sdk_plugin/__init__.py")).unwrap().permissions().mode() & 0o777, 0o644);
        assert_eq!(check_prepared(&out).unwrap(), absolute(&out).unwrap());
        // A trailing '/' is the same folder.
        assert!(check_prepared(Path::new(&format!("{}/", out.display()))).is_ok());
        // The prepared folder open to others: refused.
        fs::set_permissions(&out, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(check_prepared(&out).unwrap_err().contains("chmod 700"));
        fs::set_permissions(&out, fs::Permissions::from_mode(0o700)).unwrap();
        // A folder deep inside that the group can write: refused.
        fs::set_permissions(out.join("packages/hermes_sdk"), fs::Permissions::from_mode(0o770)).unwrap();
        assert!(check_prepared(&out).unwrap_err().contains("hermes_sdk"));
        fs::set_permissions(out.join("packages/hermes_sdk"), fs::Permissions::from_mode(0o755)).unwrap();
        // Named through a link, with or without a trailing '/': refused.
        std::os::unix::fs::symlink(&out, root.join("link")).unwrap();
        assert!(check_prepared(&root.join("link")).unwrap_err().contains("symbolic link"));
        assert!(check_prepared(Path::new(&format!("{}/", root.join("link").display()))).unwrap_err().contains("symbolic link"));
        // A link inside plugin/: refused.
        std::os::unix::fs::symlink("/etc/hostname", out.join("plugin/link")).unwrap();
        assert!(check_prepared(&out).unwrap_err().contains("symbolic link"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn new_paths_resolve_against_an_existing_parent() {
        let root = scratch_dir("test-new").unwrap();
        assert_eq!(absolute_new(&root.join("x")).unwrap(), absolute(&root).unwrap().join("x"));
        assert!(absolute_new(&root.join("missing/x")).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
