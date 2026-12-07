//! Atomic `0o600` private file writes backed by `NamedTempFile`.

use std::fs::{File, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tempfile::NamedTempFile;

/// Write `bytes` to a `0o600` temporary file in `parent`, flushing and `sync_all`-ing it before
/// returning the handle so callers can perform pre-commit checks before `persist`.
pub fn write_private_temp(parent: &Path, bytes: &[u8]) -> io::Result<NamedTempFile> {
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.as_file()
        .set_permissions(Permissions::from_mode(0o600))?;
    temp.write_all(bytes)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

/// Atomically write `bytes` to `path` with `0o600` permissions, returning the persisted [`File`].
pub fn atomic_write_private(path: &Path, bytes: &[u8]) -> io::Result<File> {
    let parent = parent_dir(path);
    let temp = write_private_temp(parent, bytes)?;
    temp.persist(path).map_err(|err| err.error)
}

/// Atomically create `path` with `0o600` permissions only if it does not already exist.
/// Returns `Ok(None)` when `path` already exists.
pub fn atomic_write_private_noclobber(path: &Path, bytes: &[u8]) -> io::Result<Option<File>> {
    let parent = parent_dir(path);
    let temp = write_private_temp(parent, bytes)?;
    match temp.persist_noclobber(path) {
        Ok(file) => Ok(Some(file)),
        Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => Ok(None),
        Err(err) => Err(err.error),
    }
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn atomic_write_private_sets_mode_and_noclobber_preserves_existing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret.txt");

        let file = atomic_write_private(&path, b"first").unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&path).unwrap(), b"first");

        assert!(
            atomic_write_private_noclobber(&path, b"second")
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read(&path).unwrap(), b"first");

        let other = dir.path().join("fresh.txt");
        assert!(
            atomic_write_private_noclobber(&other, b"fresh")
                .unwrap()
                .is_some()
        );
        assert_eq!(fs::read(&other).unwrap(), b"fresh");
    }
}
