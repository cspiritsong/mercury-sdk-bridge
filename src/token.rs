//! The bearer token: random, kept in a file that only the owner can read, never logged.

use std::fs;
use std::io::Read;
use std::path::Path;

/// 32 random bytes from the operating system, as 64 hex digits.
pub fn generate() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|e| format!("Could not read random bytes from /dev/urandom: {e}"))?;
    Ok(crate::fingerprint::hex(&bytes))
}

/// Read the token. Refuse a file of another user, or one that other users can read or write.
pub fn read(path: &Path) -> Result<String, String> {
    let token = crate::fsutil::read_private(path, "token file")?.trim().to_owned();
    if token.len() < 32 {
        return Err(format!("The token in {} is too short. Run prepare again.", path.display()));
    }
    Ok(token)
}

/// Write a new token over the old one. The file stays owner-only.
pub fn replace(path: &Path) -> Result<String, String> {
    let token = generate()?;
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Could not remove the old token file {}: {e}", path.display())),
    }
    crate::fsutil::write_private(path, token.as_bytes())?;
    Ok(token)
}

/// Compare in constant time for equal lengths, so the answer time does not leak the token.
pub fn same(expected: &str, offered: &str) -> bool {
    let (a, b) = (expected.as_bytes(), offered.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn tokens_are_random_hex() {
        let (a, b) = (generate().unwrap(), generate().unwrap());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn comparison_needs_the_exact_token() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "ab"));
        assert!(!same("abc", ""));
    }

    #[test]
    fn a_token_file_others_can_read_is_refused() {
        let root = crate::fsutil::scratch_dir("test-token").unwrap();
        let path = root.join("token");
        crate::fsutil::write_private(&path, generate().unwrap().as_bytes()).unwrap();
        assert_eq!(read(&path).unwrap().len(), 64);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read(&path).unwrap_err().contains("chmod 600"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_new_token_replaces_the_old_one() {
        let root = crate::fsutil::scratch_dir("test-token-new").unwrap();
        let path = root.join("token");
        crate::fsutil::write_private(&path, generate().unwrap().as_bytes()).unwrap();
        let old = read(&path).unwrap();
        let new = replace(&path).unwrap();
        assert_ne!(old, new);
        assert_eq!(read(&path).unwrap(), new);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        fs::remove_dir_all(root).unwrap();
    }
}
