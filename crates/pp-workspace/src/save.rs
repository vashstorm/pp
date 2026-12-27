mod plan_store;
mod target;
mod walk;

use anyhow::{Context, Result, ensure};
pub use plan_store::{PlanStore, cache_dir, cache_dir_in};
use pp_core::cancellation::CancellationToken;
use rustix::{
    fs::{self, AtFlags, FileType, Mode, OFlags},
    io::Errno,
};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    path::{Component, Path, PathBuf},
};
pub use target::{ResourceTarget, Target};
#[cfg(test)]
use target::{SaveOperations, SystemSave};
use target::{is_missing, open_target_at, permission_bits};
pub use walk::{DirectoryEntry, EntryKind, RESOURCE_BYTE_LIMIT, RESOURCE_FILE_LIMIT};
use walk::{WalkBudget, walk_entries};

/// Workspace handle for the save layer: the startup directory is the primary managed root and
/// the temporary directory (`/tmp` and its real path) is the only additional managed root. Both
/// accept writes through NOFOLLOW directory fds opened level by level; symlinks and escaping
/// paths are still rejected outright.
pub struct Workspace {
    root: File,
    pub path: PathBuf,
    temp: Option<TempRoot>,
}

/// Managed temporary root: the canonicalized real path plus a directory fd.
struct TempRoot {
    root: File,
    path: PathBuf,
}

/// Managed root: the startup directory itself, or the temporary directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Anchor {
    Workspace,
    Temp,
}

/// Result of one path resolution: which managed root the path belongs to, that root's
/// directory fd and real path, and the components relative to that root.
struct Location<'a> {
    anchor: Anchor,
    root: &'a File,
    base: &'a Path,
    parts: Vec<OsString>,
}

/// Public spelling of the temporary directory: on macOS it is a symlink to `/private/tmp`,
/// on Linux it is usually the real directory; both spellings map to the same managed root.
const TEMP_ALIAS: &str = "/tmp";

impl Workspace {
    fn from_dir_fd(root: File, path: PathBuf) -> Self {
        Self {
            root,
            path,
            temp: None,
        }
    }

    pub fn open(path: &Path) -> Result<Self> {
        let original = if path.is_absolute() {
            path.to_owned()
        } else {
            std::env::current_dir()?.join(path)
        };
        let path = original
            .canonicalize()
            .context("resolving startup directory")?;
        let root = File::open(&path).context("opening startup directory")?;
        ensure!(
            root.metadata()?.is_dir(),
            "startup path must be a directory"
        );
        Ok(Self {
            root,
            path,
            temp: TempRoot::open(),
        })
    }

    /// Fold `/tmp/...` onto the real prefix of the temporary root; other spellings are returned
    /// unchanged. Pure value transform with no filesystem access, so `/tmp/a` and `/private/tmp/a`
    /// yield the same path.
    fn fold_temp(&self, path: &Path) -> PathBuf {
        match (&self.temp, path.strip_prefix(TEMP_ALIAS)) {
            (Some(temp), Ok(relative)) => temp.path.join(relative),
            _ => path.to_path_buf(),
        }
    }

    /// Path relative to the workspace root; returns `None` when an absolute path falls outside
    /// the workspace.
    fn workspace_relative<'a>(&self, folded: &'a Path) -> Option<&'a Path> {
        if folded.is_absolute() {
            folded.strip_prefix(&self.path).ok()
        } else {
            Some(folded)
        }
    }

    /// Resolve a managed path: workspace root first, then the temporary root; anything else is
    /// rejected. Relative paths always stay in the workspace and do not change meaning because a
    /// temporary root exists.
    fn resolve(&self, path: &Path) -> Result<Location<'_>> {
        let folded = self.fold_temp(path);
        if let Some(relative) = self.workspace_relative(&folded) {
            return Ok(Location {
                anchor: Anchor::Workspace,
                root: &self.root,
                base: &self.path,
                parts: split_parts(relative)?,
            });
        }
        if let Some(temp) = &self.temp
            && let Ok(relative) = folded.strip_prefix(&temp.path)
        {
            return Ok(Location {
                anchor: Anchor::Temp,
                root: &temp.root,
                base: &temp.path,
                parts: split_parts(relative)?,
            });
        }
        anyhow::bail!("path must stay inside the startup directory or /tmp")
    }

    /// Accept only path components inside the workspace root. Plan and LSP structural checks use
    /// it so temporary-root paths are never mistaken for workspace-relative paths.
    pub fn components(&self, path: &Path) -> Result<Vec<OsString>> {
        let folded = self.fold_temp(path);
        let relative = self
            .workspace_relative(&folded)
            .context("path must stay inside the startup directory")?;
        split_parts(relative)
    }

    /// Canonical key used by changes, undo and hashline snapshots: relative inside the workspace
    /// root, real absolute inside the temporary root, so `/tmp/a` and `/private/tmp/a` land on the
    /// same key.
    pub fn key(&self, path: &Path) -> Result<PathBuf> {
        let location = self.resolve(path)?;
        let relative = location.parts.iter().collect::<PathBuf>();
        Ok(match location.anchor {
            Anchor::Workspace => relative,
            Anchor::Temp => location.base.join(relative),
        })
    }

    pub fn directory(&self, parts: &[OsString], create: bool) -> Result<File> {
        open_contained_directory(&self.root, parts, create)
    }

    /// First step of a plan lifecycle move: after verifying the source regular file and its exact
    /// bytes, publish a hard link to the same inode at the destination with `linkat`; never copy
    /// over. An existing destination is only re-admitted idempotently on the same device/inode
    /// (returning `None`); same-name different inode, symlinks, path escapes and cross-filesystem
    /// targets all fail while keeping the source file. The post-publish identity check routes Err,
    /// mismatch and disappearance alike into the cleanup branch: remove the just-published
    /// destination name first, then return the fixed error, leaving no link pointing outside on
    /// disk. A parent-directory sync failure after the commit is returned only as a warning and
    /// does not retract the published link.
    pub fn link_plan(&self, from: &Path, to: &Path, expected: &[u8]) -> Result<Option<String>> {
        self.link_plan_impl(from, to, expected, &SystemPlanLink)
    }

    /// Same move flow as [`Self::link_plan`], but the publish action is injectable: only tests use
    /// it to build the deterministic interleaving "the source name is replaced between check and
    /// publish"; it is not compiled into production builds.
    #[cfg(test)]
    fn link_plan_with(
        &self,
        from: &Path,
        to: &Path,
        expected: &[u8],
        operations: &dyn PlanLinkOperations,
    ) -> Result<Option<String>> {
        self.link_plan_impl(from, to, expected, operations)
    }

    /// Move implementation: the publish action comes from a port; the production implementation
    /// is `linkat`.
    fn link_plan_impl(
        &self,
        from: &Path,
        to: &Path,
        expected: &[u8],
        operations: &dyn PlanLinkOperations,
    ) -> Result<Option<String>> {
        let source = self.target(from, false)?;
        source
            .compare_bytes(expected)
            .context("Plan source changed during the move; the source file is kept.")?;
        let identity = source
            .stat_optional()?
            .context("Plan source vanished during the move; the source file is kept.")?;
        let destination = self.target(to, true)?;
        match operations.publish(
            &source.parent,
            &source.name,
            &destination.parent,
            &destination.name,
        ) {
            Ok(()) => {}
            Err(Errno::EXIST) => {
                // Idempotent re-entry: only an existing destination on the same device/inode is
                // accepted; a different file with identical bytes is also a conflict and is never
                // overwritten.
                let current = destination.stat_optional()?;
                ensure!(
                    current == Some(identity),
                    "Plan target already exists with different content; the source file is kept."
                );
                return Ok(None);
            }
            Err(error) => return Err(error).context("publishing the plan link"),
        }
        // Verify the destination identity after commit: Err, identity mismatch and disappearance
        // all go to the cleanup branch, which removes the just-published destination name before
        // returning the fixed error and keeps the source file intact. Err includes the real IO
        // error (ELOOP) from the NOFOLLOW open when the source name was swapped for a symlink, and
        // the published destination must not be left behind on disk.
        if destination.stat_optional().ok().flatten() != Some(identity) {
            let _ = fs::unlinkat(&destination.parent, &destination.name, AtFlags::empty());
            anyhow::bail!("Plan move published an unverified link; the source file is kept.");
        }
        Ok(operations
            .sync_directory(&destination.parent)
            .err()
            .map(|error| {
                format!("plan link committed, but syncing parent directory failed: {error}")
            }))
    }

    /// Commit step of a plan lifecycle move: after confirming the destination and source are still
    /// the same inode and the bytes match exactly, remove the source name. A missing source with
    /// correct destination bytes counts as done (idempotent re-entry); symlinks, path escapes and
    /// byte/identity mismatches all fail and leave the current state. A parent-directory sync failure
    /// after the commit is returned only as a warning.
    pub fn finish_plan_move(
        &self,
        from: &Path,
        to: &Path,
        expected: &[u8],
    ) -> Result<Option<String>> {
        let destination = self.target(to, true)?;
        // `target` also returns Ok for a missing final file name, so use a NOFOLLOW stat here to
        // tell the source name disappearing (idempotent completion) from real errors such as a
        // missing directory or symlink.
        let source = match self.target(from, false) {
            Ok(source) => source.stat_optional()?.map(|_| source),
            Err(error) if is_missing(&error) => None,
            Err(error) => return Err(error),
        };
        let Some(source) = source else {
            // Source already gone: done only if the destination exists with exactly matching bytes.
            ensure!(
                destination.stat_optional()?.is_some(),
                "Plan move did not complete; neither the source nor the target exists."
            );
            destination.compare_bytes(expected).context(
                "Plan target does not match the moved content; refusing to report completion.",
            )?;
            return Ok(None);
        };
        source
            .compare_bytes(expected)
            .context("Plan source changed during the move; both files are kept.")?;
        let source_identity = source
            .stat_optional()?
            .context("Plan source vanished during the move; both files are kept.")?;
        let destination_identity = destination
            .stat_optional()?
            .context("Plan target vanished during the move; the source file is kept.")?;
        ensure!(
            source_identity == destination_identity,
            "Plan target does not match the source file; the source file is kept."
        );
        fs::unlinkat(&source.parent, &source.name, AtFlags::empty())
            .context("removing the source plan link")?;
        Ok(source.parent.sync_all().err().map(|error| {
            format!("plan source removed, but syncing parent directory failed: {error}")
        }))
    }

    pub fn target(&self, path: &Path, create_parents: bool) -> Result<Target> {
        let Location {
            root, mut parts, ..
        } = self.resolve(path)?;
        let name = parts.pop().context("write/edit requires a file path")?;
        let parent = open_contained_directory(root, &parts, create_parents)?;
        open_target_at(parent, name)
    }

    /// Save entry for absolute paths outside the workspace explicitly cleared by the permission
    /// gate: it keeps the same `O_NOFOLLOW` level-by-level directory opening, regular-file check and
    /// atomic replace as inside the workspace, folding prefixes only for macOS system-root aliases
    /// (`/tmp`, `/var`, `/etc`).
    pub fn external_target(&self, path: &Path, create_parents: bool) -> Result<Target> {
        ensure!(
            path.is_absolute(),
            "external write/edit target must be an absolute path"
        );
        let folded = fold_system_root_alias(path);
        let relative = folded
            .strip_prefix(Path::new("/"))
            .context("external write/edit path must be rooted")?;
        let mut parts = split_parts(relative)?;
        let name = parts.pop().context("write/edit requires a file path")?;
        let fs_root = File::open("/").context("opening filesystem root")?;
        let parent = open_contained_directory(&fs_root, &parts, create_parents)?;
        open_target_at(parent, name)
    }

    /// Unrestricted target handle for `fullAccess` mode: relies on OS permissions and follows
    /// ordinary parent symlinks rather than enforcing pp's workspace/symlink jail, while keeping
    /// the same atomic temporary-file commit path.
    pub fn unrestricted_target(&self, path: &Path, create_parents: bool) -> Result<Target> {
        ensure!(
            path.is_absolute(),
            "unrestricted write/edit target must be an absolute path"
        );
        let name = path
            .file_name()
            .context("write/edit requires a file path")?
            .to_os_string();
        let parent_path = path
            .parent()
            .context("write/edit target must have a parent directory")?;
        if create_parents {
            std::fs::create_dir_all(parent_path).context("creating parent directory")?;
        }
        let parent = File::open(parent_path).context("opening parent directory")?;
        ensure!(
            parent.metadata()?.is_dir(),
            "parent path must be a directory"
        );
        open_target_at(parent, name)
    }

    /// Resource operation entry: resolve the parent directory of the final name. With
    /// `create=false` a missing parent means the target does not exist yet (`Ok(None)`), so preview
    /// creates no directories; every existing level is verified through a NOFOLLOW directory handle
    /// and a symlink ancestor is still an error.
    pub fn resource_target(&self, path: &Path, create: bool) -> Result<Option<ResourceTarget>> {
        let Location {
            root, mut parts, ..
        } = self.resolve(path)?;
        let name = parts.pop().context("resource path requires a file name")?;
        let parent = match open_contained_directory(root, &parts, create) {
            Ok(parent) => parent,
            Err(error) if !create && is_missing(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        let mode = match fs::statat(&parent, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile => {
                Some(Mode::from_raw_mode(stat.st_mode))
            }
            _ => None,
        };
        Ok(Some(ResourceTarget { parent, name, mode }))
    }

    /// Same as [`Self::walk_directory`], but checks the cancellation signal before each node so a
    /// long directory walk can abort instead of reading the whole snapshot first.
    pub fn walk_directory_cancellable(
        &self,
        path: &Path,
        limit: usize,
        byte_budget: u64,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DirectoryEntry>> {
        self.walk_directory_bounded(path, limit, byte_budget, Some(cancellation))
    }

    fn walk_directory_bounded(
        &self,
        path: &Path,
        limit: usize,
        byte_budget: u64,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<DirectoryEntry>> {
        let target = self
            .resource_target(path, false)?
            .context("directory does not exist")?;
        ensure!(
            target.kind()? == EntryKind::Directory,
            "resource path must be a directory"
        );
        let dir = target.open_directory()?;
        let mut entries = Vec::new();
        let mut budget = WalkBudget::new(limit, byte_budget);
        walk_entries(&dir, Path::new(""), &mut entries, &mut budget, cancellation)?;
        Ok(entries)
    }
}

impl TempRoot {
    /// `canonicalize` resolves `/tmp` to the real directory (on macOS `/private/tmp`).
    /// When it is missing or not a directory no temporary root is offered, so writes to
    /// `/tmp` fall back to an out-of-bounds rejection.
    fn open() -> Option<Self> {
        let path = Path::new(TEMP_ALIAS).canonicalize().ok()?;
        let root = File::open(&path).ok()?;
        root.metadata()
            .ok()?
            .is_dir()
            .then_some(Self { root, path })
    }
}

#[cfg(target_os = "macos")]
fn fold_system_root_alias(path: &Path) -> PathBuf {
    for alias in ["/tmp", "/var", "/etc"] {
        if let Ok(relative) = path.strip_prefix(alias)
            && let Ok(canon) = Path::new(alias).canonicalize()
        {
            return canon.join(relative);
        }
    }
    path.to_path_buf()
}

#[cfg(not(target_os = "macos"))]
fn fold_system_root_alias(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// Open a directory level by level with NOFOLLOW from the given managed root, creating each
/// missing level when `create` is set.
fn open_contained_directory(root: &File, parts: &[OsString], create: bool) -> Result<File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut parent = root.try_clone()?;
    for part in parts {
        let next = match fs::openat(&parent, part, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) if create => {
                match fs::mkdirat(&parent, part, Mode::from_raw_mode(0o777)) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(error) => return Err(error).context("creating parent directory"),
                }
                File::from(
                    fs::openat(&parent, part, flags, Mode::empty())
                        .context("opening created directory without symlinks")?,
                )
            }
            Err(error) => {
                return Err(error)
                    .context("opening parent directory (symlink paths are forbidden)");
            }
        };
        parent = next;
    }
    Ok(parent)
}

/// Split a relative path into plain components; `..` may only pop an existing component and never
/// climbs above the managed root.
fn split_parts(relative: &Path) -> Result<Vec<OsString>> {
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(name) => parts.push(name.to_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                ensure!(
                    parts.pop().is_some(),
                    "write/edit path escapes startup directory"
                );
            }
            _ => anyhow::bail!("invalid write/edit path"),
        }
    }
    Ok(parts)
}

/// Injectable port for publishing plan links: the production implementation is `linkat`, while tests
/// use it to swap the source name for a symlink before publishing, building a deterministic
/// interleaving (category: external side effect that tests cannot construct).
trait PlanLinkOperations {
    fn publish(
        &self,
        source_parent: &File,
        source_name: &OsStr,
        destination_parent: &File,
        destination_name: &OsStr,
    ) -> rustix::io::Result<()> {
        fs::linkat(
            source_parent,
            source_name,
            destination_parent,
            destination_name,
            AtFlags::empty(),
        )
    }
    fn sync_directory(&self, parent: &File) -> io::Result<()> {
        parent.sync_all()
    }
}
struct SystemPlanLink;
impl PlanLinkOperations for SystemPlanLink {}

#[cfg(test)]
mod tests;
