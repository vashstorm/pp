//! Small pure cross-crate helpers with no runtime or domain dependencies.

use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// Lock a mutex, recovering the inner guard if a previous holder panicked.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Whether the error chain contains `Errno::NOENT` ("path does not exist").
pub fn is_missing(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.downcast_ref::<Errno>() == Some(&Errno::NOENT))
}

/// Current Unix epoch time in milliseconds, saturating to `0` before the epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

/// Whether `path` resolves to a regular file with any execute bit set.
pub fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
}

/// Locate the first executable file named `name` along `path_env`.
pub fn find_on_path(name: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let path_env = path_env?;
    std::env::split_paths(path_env)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

/// Expand a leading `~` or `~/` using `home`; returns `None` if `raw` does not start with a
/// tilde prefix or `home` is unavailable.
pub fn expand_tilde(raw: &str, home: Option<&Path>) -> Option<PathBuf> {
    let home = home?;
    if raw == "~" {
        return Some(home.to_path_buf());
    }
    raw.strip_prefix("~/").map(|rest| home.join(rest))
}
