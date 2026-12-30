use super::walk::EntryKind;
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{self, AtFlags, FileType, Mode, OFlags, RawMode},
    io::Errno,
};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

#[derive(Debug)]
pub struct Target {
    pub(super) parent: File,
    pub(super) name: OsString,
    mode: Option<Mode>,
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Shared plan message for `save_new` collisions; neither plan bodies nor the registry may
/// overwrite existing files, and a collision must not be disguised as any error other than a
/// save failure.
const PLAN_SAVE_NEW_CONFLICT: &str = "Plan file name already exists; choose another file_name.";

/// Conflict description for exclusive creation; plan saves and ordinary writes each supply
/// their own explicit reason.
#[derive(Clone, Copy)]
enum NewConflict {
    Message(&'static str),
}

/// Read-only resource handle: the parent directory is opened with NOFOLLOW and the final node
/// type is verified on read.
pub struct ResourceTarget {
    pub(super) parent: File,
    pub(super) name: OsString,
    pub(super) mode: Option<Mode>,
}

pub(super) fn open_target_at(parent: File, name: OsString) -> Result<Target> {
    let mode = match fs::statat(&parent, &name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            ensure!(
                FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile,
                "write/edit target must be a regular file; symlinks are forbidden"
            );
            Some(Mode::from_raw_mode(stat.st_mode))
        }
        Err(Errno::NOENT) => None,
        Err(error) => return Err(error).context("checking write/edit target"),
    };
    Ok(Target { parent, name, mode })
}

impl ResourceTarget {
    fn as_target(&self) -> Result<Target> {
        Ok(Target {
            parent: self.parent.try_clone()?,
            name: self.name.clone(),
            mode: self.mode,
        })
    }

    /// NOFOLLOW `lstat`: missing returns `Missing`; symlinks and special files are errors, so a name
    /// that merely looks like a file is never treated as a regular file.
    pub fn kind(&self) -> Result<EntryKind> {
        match fs::statat(&self.parent, &self.name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => match FileType::from_raw_mode(stat.st_mode) {
                FileType::RegularFile => Ok(EntryKind::File),
                FileType::Directory => Ok(EntryKind::Directory),
                _ => anyhow::bail!(
                    "resource target must be a regular file or directory; symlinks and special files are forbidden"
                ),
            },
            Err(Errno::NOENT) => Ok(EntryKind::Missing),
            Err(error) => Err(error).context("checking resource target"),
        }
    }

    /// Permission bits of the current target (`st_mode & 0o7777`, NOFOLLOW); missing returns
    /// `None`, symlinks and special files are errors. Snapshots and rollback rebuilds both use it
    /// to preserve the executable bit.
    pub fn permissions(&self) -> Result<Option<u32>> {
        match fs::statat(&self.parent, &self.name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => match FileType::from_raw_mode(stat.st_mode) {
                FileType::RegularFile | FileType::Directory => {
                    Ok(Some(permission_bits(stat.st_mode)))
                }
                _ => anyhow::bail!(
                    "resource target must be a regular file or directory; symlinks and special files are forbidden"
                ),
            },
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(error).context("reading resource permissions"),
        }
    }

    pub fn read(&self) -> Result<Vec<u8>> {
        self.as_target()?.read()
    }

    /// Open the directory itself with NOFOLLOW for recursive walking and removal.
    pub fn open_directory(&self) -> Result<File> {
        let fd = fs::openat(
            &self.parent,
            &self.name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .context("opening directory without symlinks")?;
        Ok(File::from(fd))
    }
}

impl Target {
    /// Opens the target for reading through the already-resolved parent
    /// directory handle; NOFOLLOW prevents a symlink from sneaking in after
    /// `Workspace::target` resolved the path.
    fn open_read(&self) -> rustix::io::Result<File> {
        let fd = fs::openat(
            &self.parent,
            &self.name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(File::from(fd))
    }

    /// Open the regular file through the already-resolved parent directory handle, rejecting
    /// symlinks and special files.
    pub fn open_regular_read(&self) -> Result<File> {
        let file = self.open_read().context("opening file without symlinks")?;
        ensure!(file.metadata()?.is_file(), "target must be a regular file");
        Ok(file)
    }

    pub fn read(&self) -> Result<Vec<u8>> {
        let file = self
            .open_read()
            .context("opening edit target without symlinks")?;
        read_regular_file(file)
    }

    /// Optional snapshot for diff display. Only a genuinely missing target is
    /// `None`; every other failure (permissions, IO, race with a symlink swap)
    /// is a real error so callers can fall back to `Unavailable` instead of
    /// inventing an empty baseline.
    pub fn read_optional(&self) -> Result<Option<Vec<u8>>> {
        match self.open_read() {
            Ok(file) => read_regular_file(file).map(Some),
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(error).context("reading previous content for diff"),
        }
    }

    /// Shared exact comparison; callers supply the redacted error appropriate to the operation.
    pub(super) fn compare_bytes(&self, expected: &[u8]) -> Result<()> {
        let mut file = self.open_read()?;
        let metadata = file.metadata()?;
        ensure!(metadata.is_file(), "target must be a regular file");
        ensure!(
            metadata.len() == expected.len() as u64,
            "target content length mismatch"
        );
        let mut buffer = [0_u8; 8192];
        for chunk in expected.chunks(buffer.len()) {
            file.read_exact(&mut buffer[..chunk.len()])?;
            ensure!(&buffer[..chunk.len()] == chunk, "target content mismatch");
        }
        match file.read_exact(&mut buffer[..1]) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(()),
            Err(error) => Err(error.into()),
            Ok(()) => anyhow::bail!("target content has additional bytes"),
        }
    }

    pub fn save(&self, content: &[u8]) -> Result<Option<String>> {
        self.save_with(content, &SystemSave, false)
    }

    /// Check the baseline captured at read time after the temporary file is synced, then commit atomically.
    pub fn save_if_unchanged(&self, expected: &[u8], content: &[u8]) -> Result<Option<String>> {
        self.save_checked_with(
            content,
            &SystemSave,
            false,
            Some((
                expected,
                "File changed since edit was staged; edit refused. Read the file again.",
            )),
        )
    }

    /// Atomically creates the target only when it does not already exist.
    /// A concurrent or pre-existing target is never overwritten; `EEXIST`
    /// becomes the exact plan-collision error so callers stay in Plan mode.
    pub fn save_new(&self, content: &[u8]) -> Result<Option<String>> {
        self.save_new_with_conflict(content, PLAN_SAVE_NEW_CONFLICT)
    }

    /// Exactly the same exclusive creation as `save_new` (`linkat`, no overwrite), but the caller
    /// supplies the collision message; non-body saves such as the plan registry use it to avoid a
    /// misleading plan hint.
    pub fn save_new_with_conflict(
        &self,
        content: &[u8],
        conflict: &'static str,
    ) -> Result<Option<String>> {
        self.save_checked_conflict(
            content,
            &SystemSave,
            true,
            None,
            NewConflict::Message(conflict),
        )
    }

    /// Exactly the same baseline-compared save as `save_if_unchanged`, but the caller supplies the
    /// conflict message.
    pub fn save_if_unchanged_custom(
        &self,
        expected: &[u8],
        content: &[u8],
        conflict: &'static str,
    ) -> Result<Option<String>> {
        self.save_checked_conflict(
            content,
            &SystemSave,
            false,
            Some((expected, conflict)),
            NewConflict::Message(PLAN_SAVE_NEW_CONFLICT),
        )
    }

    fn create_temporary(&self) -> Result<(String, File)> {
        loop {
            let name = format!(
                ".pp-save-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            );
            let mode = Mode::from_raw_mode(if self.mode.is_some() { 0o600 } else { 0o666 });
            match fs::openat(
                &self.parent,
                name.as_str(),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                mode,
            ) {
                Ok(fd) => return Ok((name, File::from(fd))),
                Err(Errno::EXIST) => continue,
                Err(error) => return Err(error).context("creating atomic save file"),
            }
        }
    }

    /// Shared atomic-commit path. `new_only` publishes via `linkat` and fails
    /// on an existing target instead of renaming over it.
    pub(super) fn save_with(
        &self,
        content: &[u8],
        operations: &impl SaveOperations,
        new_only: bool,
    ) -> Result<Option<String>> {
        self.save_checked_with(content, operations, new_only, None)
    }

    pub(super) fn save_checked_with(
        &self,
        content: &[u8],
        operations: &impl SaveOperations,
        new_only: bool,
        expected: Option<(&[u8], &'static str)>,
    ) -> Result<Option<String>> {
        self.save_checked_conflict(
            content,
            operations,
            new_only,
            expected,
            NewConflict::Message(PLAN_SAVE_NEW_CONFLICT),
        )
    }

    fn save_checked_conflict(
        &self,
        content: &[u8],
        operations: &impl SaveOperations,
        new_only: bool,
        expected: Option<(&[u8], &'static str)>,
        new_only_conflict: NewConflict,
    ) -> Result<Option<String>> {
        let (temporary, mut file) = self.create_temporary()?;
        let cleanup = Temporary {
            parent: &self.parent,
            name: &temporary,
        };
        operations
            .write(&mut file, content)
            .context("writing atomic save file; target unchanged")?;
        // Non-exclusive commits keep the existing target permissions; exclusive creation leaves it
        // to the umask.
        if !new_only && let Some(mode) = self.mode {
            fs::fchmod(&file, mode).context("setting target permissions; target unchanged")?;
        }
        operations
            .sync_file(&file)
            .context("syncing atomic save file; target unchanged")?;
        if let Some((expected, message)) = expected {
            // Keep this after the temporary file has been fully written and
            // synced, immediately before publishing it. This narrows, but does
            // not eliminate, the comparison-to-rename race with other writers.
            self.compare_bytes(expected).context(message)?;
        }
        let committed = if new_only {
            operations.commit_new(&self.parent, OsStr::new(&temporary), &self.name)
        } else {
            operations.commit(&self.parent, OsStr::new(&temporary), &self.name)
        };
        if let Err(error) = committed {
            if new_only && error.kind() == io::ErrorKind::AlreadyExists {
                match new_only_conflict {
                    NewConflict::Message(message) => anyhow::bail!(message),
                }
            }
            return Err(error).context("committing atomic save; target unchanged");
        }
        if new_only {
            // linkat has committed and the target name holds the same inode; remove the temporary
            // name, the target is unaffected.
            drop(cleanup);
        } else {
            // The rename has committed, so later errors can only surface as persistence warnings and
            // must not be disguised as an unmodified file.
            std::mem::forget(cleanup);
        }
        Ok(operations
            .sync_directory(&self.parent)
            .err()
            .map(|error| format!("file committed, but syncing parent directory failed: {error}")))
    }

    /// Bounded read through the safe NOFOLLOW handle: a regular-file check
    /// first, then at most `max_bytes + 1` bytes so callers can detect
    /// oversize files without allocating unbounded memory. FIFOs, directories
    /// and symlink targets are real errors, never partial reads.
    pub fn read_bounded(&self, max_bytes: usize) -> Result<Vec<u8>> {
        let mut file = self
            .open_read()
            .context("opening plan file without symlinks")?;
        let metadata = file.metadata()?;
        ensure!(metadata.is_file(), "plan file must be a regular file");
        let reserve = usize::try_from(metadata.len())
            .unwrap_or(max_bytes.saturating_add(1))
            .min(max_bytes.saturating_add(1));
        let mut bytes = Vec::with_capacity(reserve);
        (&mut file)
            .take(max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .context("reading plan file")?;
        Ok(bytes)
    }

    /// Read the target's device/inode through the NOFOLLOW handle; missing returns `None` and
    /// symlinks or non-regular files are errors. Used by plan identity tombstones and inode checks.
    pub fn stat_optional(&self) -> Result<Option<(u64, u64)>> {
        Ok(self
            .stat_optional_detailed()?
            .map(|(dev, ino, _)| (dev, ino)))
    }

    /// Read the target identity and modification time through the NOFOLLOW handle; missing returns
    /// `None` and symlinks or non-regular files are errors. Used by the management page listing to
    /// display `modified`.
    pub fn stat_optional_detailed(&self) -> Result<Option<(u64, u64, SystemTime)>> {
        match self.open_read() {
            Ok(file) => {
                let metadata = file.metadata().context("stating plan file")?;
                ensure!(metadata.is_file(), "plan file must be a regular file");
                Ok(Some((
                    metadata.dev(),
                    metadata.ino(),
                    metadata.modified().context("reading plan file mtime")?,
                )))
            }
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(error).context("stating plan file"),
        }
    }

    /// Safely remove the target name through the already-resolved parent directory handle; symlinks
    /// are not followed and only regular files are deleted. The caller verifies content and identity
    /// first (exact bytes/same inode); a missing target is an error and the caller decides how to
    /// report it upward.
    pub fn unlink(&self) -> Result<()> {
        let file = self
            .open_read()
            .context("opening target for removal without symlinks")?;
        ensure!(
            file.metadata()
                .context("checking target for removal")?
                .is_file(),
            "target must be a regular file"
        );
        fs::unlinkat(&self.parent, &self.name, AtFlags::empty()).context("removing target")?;
        Ok(())
    }
}

/// Permission bits of `st_mode` (the low 12 bits including setuid/setgid/sticky), used to restore
/// the executable bit on snapshot rebuild; file type bits are never mixed into permissions.
pub(super) fn permission_bits(mode: RawMode) -> u32 {
    (mode as u32) & 0o7777
}

pub(super) use pp_core::util::is_missing;

fn read_regular_file(file: File) -> Result<Vec<u8>> {
    let mut file = file;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "edit requires a regular file");
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    file.read_to_end(&mut bytes)
        .context("reading edit target")?;
    Ok(bytes)
}

struct Temporary<'a> {
    parent: &'a File,
    name: &'a str,
}
impl Drop for Temporary<'_> {
    fn drop(&mut self) {
        let _ = fs::unlinkat(self.parent, self.name, AtFlags::empty());
    }
}

/// Ordering barrier for atomic workspace saves: on macOS, `F_BARRIERFSYNC` orders the write ahead
/// of `renameat`/`linkat` across OS crashes without the ~7 ms NVMe cache flush of `F_FULLFSYNC`,
/// falling back to `sync_all` if the filesystem does not support barriers.
#[cfg(target_os = "macos")]
fn sync_barrier(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC) };
    if rc == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if matches!(error.raw_os_error(), Some(libc::ENOTSUP | libc::EINVAL)) {
        return file.sync_all();
    }
    Err(error)
}

#[cfg(not(target_os = "macos"))]
fn sync_barrier(file: &File) -> io::Result<()> {
    file.sync_all()
}

pub(super) trait SaveOperations {
    fn write(&self, file: &mut File, content: &[u8]) -> io::Result<()> {
        file.write_all(content)
    }
    fn sync_file(&self, file: &File) -> io::Result<()> {
        sync_barrier(file)
    }
    fn commit(&self, parent: &File, temporary: &OsStr, target: &OsStr) -> io::Result<()> {
        Ok(fs::renameat(parent, temporary, parent, target)?)
    }
    /// Publishes the temporary file under the target name only when the
    /// target does not exist yet; without AT_SYMLINK_FOLLOW an existing
    /// target fails with `EEXIST` instead of being replaced.
    fn commit_new(&self, parent: &File, temporary: &OsStr, target: &OsStr) -> io::Result<()> {
        Ok(fs::linkat(
            parent,
            temporary,
            parent,
            target,
            AtFlags::empty(),
        )?)
    }
    fn sync_directory(&self, parent: &File) -> io::Result<()> {
        sync_barrier(parent)
    }
}
pub(super) struct SystemSave;
impl SaveOperations for SystemSave {}
