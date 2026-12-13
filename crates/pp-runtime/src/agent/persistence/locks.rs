use super::validate_id;
use anyhow::{Context, Result, ensure};
use rustix::fs::{FlockOperation, OFlags, flock};
use std::{
    collections::HashSet,
    fs::{self, DirBuilder, File, OpenOptions},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// The file descriptor is kept for the session lifetime; the OS releases the lock on close
/// and the lock file is never removed.
pub(super) struct SessionLock {
    _file: File,
}

/// Exclusive maintenance lock that removes the lock file on drop only when it created it.
pub(super) struct EphemeralLock {
    _file: File,
    cleanup: Option<(PathBuf, u64, u64)>,
}

impl Drop for EphemeralLock {
    fn drop(&mut self) {
        if let Some((path, dev, ino)) = self.cleanup.take()
            && let Ok(current) = fs::symlink_metadata(&path)
            && current.is_file()
            && current.dev() == dev
            && current.ino() == ino
        {
            let _ = fs::remove_file(path);
        }
    }
}

pub fn directory() -> Result<PathBuf> {
    Ok(pp_config::config::global_dir()?
        .with_file_name("run")
        .join("sessions"))
}

impl SessionLock {
    pub(super) fn acquire(dir: &Path, id: &str) -> Result<Self> {
        Self::try_acquire(dir, id)?.with_context(|| format!("session is already in use: {id}"))
    }

    pub(super) fn try_acquire(dir: &Path, id: &str) -> Result<Option<Self>> {
        let lock = Self::try_open(dir, id)?;
        if let Some(lock) = &lock {
            lock._file
                .set_modified(SystemTime::now())
                .context("refreshing session lock timestamp")?;
        }
        Ok(lock)
    }

    pub(super) fn try_open(dir: &Path, id: &str) -> Result<Option<Self>> {
        validate_id(id)?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .context("creating session lock directory")?;
        ensure!(
            fs::symlink_metadata(dir)?.is_dir(),
            "session lock directory must be a directory, not a symlink"
        );
        let path = dir.join(format!("{id}.lock"));
        loop {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
                .open(&path)
                .context("opening session lock file")?;
            let metadata = file.metadata()?;
            ensure!(metadata.is_file(), "session lock is not a regular file");
            if !try_lock(&file)? {
                return Ok(None);
            }
            // GC may delete the old inode between open and flock, so the file must be
            // reopened to stay mutually exclusive with the lock at that path.
            match fs::symlink_metadata(&path) {
                Ok(current)
                    if current.dev() == metadata.dev() && current.ino() == metadata.ino() =>
                {
                    return Ok(Some(Self { _file: file }));
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).context("checking session lock file"),
            }
        }
    }

    /// Acquires an exclusive lock for non-destructive maintenance without refreshing an existing
    /// lock file's mtime or leaving behind a newly created lock file.
    pub(super) fn try_open_ephemeral(dir: &Path, id: &str) -> Result<Option<EphemeralLock>> {
        validate_id(id)?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .context("creating session lock directory")?;
        ensure!(
            fs::symlink_metadata(dir)?.is_dir(),
            "session lock directory must be a directory, not a symlink"
        );
        let path = dir.join(format!("{id}.lock"));
        loop {
            let (file, created) = match OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
                .open(&path)
            {
                Ok(file) => (file, false),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    match OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
                        .open(&path)
                    {
                        Ok(file) => (file, true),
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(err) => return Err(err).context("opening session lock file"),
                    }
                }
                Err(error) => return Err(error).context("opening session lock file"),
            };
            let metadata = file.metadata()?;
            ensure!(metadata.is_file(), "session lock is not a regular file");
            if !try_lock(&file)? {
                return Ok(None);
            }
            match fs::symlink_metadata(&path) {
                Ok(current)
                    if current.dev() == metadata.dev() && current.ino() == metadata.ino() =>
                {
                    let cleanup = created.then(|| (path, metadata.dev(), metadata.ino()));
                    return Ok(Some(EphemeralLock {
                        _file: file,
                        cleanup,
                    }));
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).context("checking session lock file"),
            }
        }
    }
}

fn try_lock(file: &File) -> Result<bool> {
    match flock(file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        Err(error) if error == rustix::io::Errno::WOULDBLOCK => Ok(false),
        Err(error) => Err(error).context("locking session"),
    }
}

/// Only counts regular lock files for valid session IDs and never creates missing storage.
pub(super) fn gc(
    dir: &Path,
    cutoff: SystemTime,
    deleted_sessions: &HashSet<String>,
    mut progress: impl FnMut(u64, u64),
) -> Result<(u64, u64)> {
    let metadata = match fs::symlink_metadata(dir) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(error) => return Err(error).context("reading session lock directory"),
    };
    ensure!(
        metadata.is_dir(),
        "session lock directory must be a directory, not a symlink"
    );
    let mut candidates = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".lock")) else {
            continue;
        };
        if validate_id(id).is_err() {
            continue;
        }
        if entry.file_type()?.is_file() {
            candidates.push(id.to_owned());
        }
    }
    let total = candidates.len() as u64;
    let mut removed = 0;
    for (index, id) in candidates.into_iter().enumerate() {
        let path = dir.join(format!("{id}.lock"));
        removed += u64::from(remove_idle_lock(
            &path,
            cutoff,
            deleted_sessions.contains(&id),
        )?);
        progress(index as u64 + 1, total);
    }
    Ok((total, removed))
}

fn remove_idle_lock(path: &Path, cutoff: SystemTime, deleted: bool) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).context("reading session lock metadata"),
    };
    if !metadata.is_file() {
        return Ok(false);
    }
    if !deleted && metadata.modified()? >= cutoff {
        return Ok(false);
    }
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).context("opening expired session lock"),
    };
    if !try_lock(&file)? {
        return Ok(false);
    }
    let metadata = file.metadata()?;
    if !metadata.is_file() || (!deleted && metadata.modified()? >= cutoff) {
        return Ok(false);
    }
    let current = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).context("checking expired session lock"),
    };
    if current.is_file() && current.dev() == metadata.dev() && current.ino() == metadata.ino() {
        match fs::remove_file(path) {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("removing expired session lock"),
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::{PermissionsExt, symlink},
        time::{Duration, UNIX_EPOCH},
    };

    fn id(number: u8) -> String {
        format!("2026-10-17T01-02-03-{number:032x}")
    }

    fn modified(path: &Path, time: SystemTime) {
        File::open(path).unwrap().set_modified(time).unwrap();
    }

    fn gc_in(dir: &Path, cutoff: SystemTime) -> Result<(u64, u64)> {
        gc(dir, cutoff, &HashSet::new(), |_, _| {})
    }

    #[test]
    fn session_lock_is_exclusive_persistent_and_refreshes_only_after_acquisition() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("run/sessions");
        let id = id(0);
        let path = dir.join(format!("{id}.lock"));
        let guard = SessionLock::acquire(&dir, &id).unwrap();
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let old = UNIX_EPOCH + Duration::from_secs(1);
        modified(&path, old);
        assert!(SessionLock::acquire(&dir, &id).is_err());
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old);
        let other = SessionLock::acquire(&dir, &self::id(1)).unwrap();
        drop(other);
        drop(guard);
        assert!(path.is_file());
        let before = SystemTime::now();
        let _guard = SessionLock::acquire(&dir, &id).unwrap();
        assert!(fs::metadata(&path).unwrap().modified().unwrap() >= before);
    }

    #[test]
    fn session_lock_rejects_symlinks_nonregular_files_and_invalid_ids() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("locks");
        fs::create_dir(&dir).unwrap();
        let sentinel = root.path().join("sentinel");
        fs::write(&sentinel, b"keep").unwrap();
        let path = dir.join(format!("{}.lock", id(0)));
        symlink(&sentinel, &path).unwrap();
        assert!(SessionLock::acquire(&dir, &id(0)).is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
        fs::create_dir(dir.join(format!("{}.lock", id(1)))).unwrap();
        assert!(SessionLock::acquire(&dir, &id(1)).is_err());
        assert!(SessionLock::acquire(&dir, "../escape").is_err());
        let link = root.path().join("link");
        symlink(&dir, &link).unwrap();
        assert!(SessionLock::acquire(&link, &id(2)).is_err());
        assert!(!dir.join(format!("{}.lock", id(2))).exists());
    }

    #[test]
    fn session_lock_gc_boundaries_and_missing_storage() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("locks");
        let cutoff = UNIX_EPOCH + Duration::from_secs(1_000);
        let old = cutoff - Duration::from_secs(1);
        let mut paths = Vec::new();
        for (number, time) in [old, cutoff, cutoff + Duration::from_secs(1), old, old]
            .into_iter()
            .enumerate()
        {
            drop(SessionLock::acquire(&dir, &id(number as u8)).unwrap());
            let path = dir.join(format!("{}.lock", id(number as u8)));
            modified(&path, time);
            paths.push(path);
        }
        let held = SessionLock::acquire(&dir, &id(3)).unwrap();
        modified(&paths[3], old);
        // A recently reused old lock file has a fresh timestamp, so it must survive this
        // GC even after release.
        drop(SessionLock::acquire(&dir, &id(4)).unwrap());
        let foreign = dir.join("unrelated.lock");
        fs::write(&foreign, b"keep").unwrap();
        modified(&foreign, old);
        let journal = dir.join(format!("{}.zst", id(5)));
        fs::write(&journal, b"saved session").unwrap();
        modified(&journal, old);
        let link = dir.join(format!("{}.lock", id(6)));
        symlink(&foreign, &link).unwrap();
        let directory = dir.join(format!("{}.lock", id(7)));
        fs::create_dir(&directory).unwrap();
        assert_eq!(gc_in(&dir, cutoff).unwrap(), (5, 1));
        assert!(!paths[0].exists());
        assert!(paths[1..].iter().all(|path| path.is_file()));
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(directory.is_dir());
        assert_eq!(fs::read(&journal).unwrap(), b"saved session");
        assert_eq!(fs::read(&foreign).unwrap(), b"keep");
        drop(held);
        assert_eq!(gc_in(&dir, cutoff).unwrap(), (4, 1));
        assert!(!paths[3].exists());
        assert_eq!(gc_in(&dir, cutoff).unwrap(), (3, 0));

        // GC must not create missing storage and must not follow a directory symlink.
        {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("missing");
            assert_eq!(gc_in(&dir, SystemTime::now()).unwrap(), (0, 0));
            assert!(!dir.exists());
            let target = root.path().join("target");
            fs::create_dir(&target).unwrap();
            symlink(&target, &dir).unwrap();
            assert!(gc_in(&dir, SystemTime::now()).is_err());
        }
    }

    #[test]
    fn ephemeral_lock_cleans_created_file_but_preserves_existing_lock_and_mtime() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("locks");
        let missing_id = id(0);
        let missing_path = dir.join(format!("{missing_id}.lock"));
        let eph = SessionLock::try_open_ephemeral(&dir, &missing_id)
            .unwrap()
            .expect("acquired ephemeral lock");
        assert!(missing_path.is_file());
        assert!(
            SessionLock::try_open_ephemeral(&dir, &missing_id)
                .unwrap()
                .is_none()
        );
        drop(eph);
        assert!(!missing_path.exists());

        let existing_id = id(1);
        let existing_path = dir.join(format!("{existing_id}.lock"));
        drop(SessionLock::acquire(&dir, &existing_id).unwrap());
        let old = UNIX_EPOCH + Duration::from_secs(42);
        modified(&existing_path, old);
        let eph = SessionLock::try_open_ephemeral(&dir, &existing_id)
            .unwrap()
            .expect("acquired existing lock");
        assert!(
            SessionLock::try_open_ephemeral(&dir, &existing_id)
                .unwrap()
                .is_none()
        );
        drop(eph);
        assert!(existing_path.is_file());
        assert_eq!(
            fs::metadata(&existing_path).unwrap().modified().unwrap(),
            old
        );
    }
}
