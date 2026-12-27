use super::{Workspace, fold_system_root_alias, is_missing, open_contained_directory, split_parts};
use anyhow::{Context, Result, ensure};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    path::{Path, PathBuf},
};

/// Lazy, symlink-safe handle to a project's plan storage directory (`<home>/.pp/plans/<hash_id>/`).
///
/// Constructing a `PlanStore` performs no directory creation on disk. Read-only callers use
/// [`Self::open_existing`], which returns `Ok(None)` when the directory does not exist yet while
/// failing closed on symlinks or non-directories. Mutating callers and locks use
/// [`Self::open_or_create`], creating missing levels under the canonicalized anchor with
/// `O_NOFOLLOW`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanStore {
    anchor: PathBuf,
    home: PathBuf,
    parts: Vec<OsString>,
    path: PathBuf,
}

fn resolve_lazy_anchor(path: &Path) -> Result<(PathBuf, Vec<OsString>)> {
    let mut current = path.to_path_buf();
    let mut tail = Vec::new();
    loop {
        match std::fs::symlink_metadata(&current) {
            Ok(_) => {
                let anchor = current.canonicalize().context("resolving home directory")?;
                tail.reverse();
                return Ok((anchor, tail));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = current.file_name().map(OsStr::to_os_string) else {
                    anyhow::bail!("resolving home directory: path has no existing ancestor");
                };
                ensure!(
                    name != "." && name != "..",
                    "HOME must not contain relative segments"
                );
                tail.push(name);
                current.pop();
            }
            Err(error) => {
                return Err(error).context("resolving home directory");
            }
        }
    }
}

/// Ensure and return `<home>/.pp/cache`, opening/creating each segment with `O_NOFOLLOW`.
pub fn cache_dir_in(home: &Path) -> Result<PathBuf> {
    ensure!(home.is_absolute(), "HOME must be an absolute path");
    let (anchor, mut parts) = resolve_lazy_anchor(home)?;
    let mut resolved_home = anchor.clone();
    for part in &parts {
        resolved_home.push(part);
    }
    parts.push(OsString::from(".pp"));
    parts.push(OsString::from("cache"));
    let root = File::open(&anchor).context("opening cache storage home")?;
    ensure!(
        root.metadata()?.is_dir(),
        "cache storage home must be a directory"
    );
    open_contained_directory(&root, &parts, true)?;
    Ok(resolved_home.join(".pp").join("cache"))
}

/// Ensure and return `$HOME/.pp/cache` with symlink-safe directory creation.
pub fn cache_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .context("HOME is required to locate ~/.pp/cache")?;
    cache_dir_in(Path::new(&home))
}

impl PlanStore {
    /// Plan storage for `project_root` under `home` (`<home>/.pp/plans/<hash_id>`).
    /// `project_root` should already be canonicalized (such as `Workspace::path`).
    pub fn for_home_and_project(home: &Path, project_root: &Path) -> Result<Self> {
        ensure!(home.is_absolute(), "HOME must be an absolute path");
        let (anchor, mut parts) = resolve_lazy_anchor(home)?;
        let mut resolved_home = anchor.clone();
        for part in &parts {
            resolved_home.push(part);
        }
        let hash = pp_core::plan::project_hash_id(project_root);
        parts.push(OsString::from(".pp"));
        parts.push(OsString::from("plans"));
        parts.push(OsString::from(&hash));
        let path = resolved_home.join(".pp").join("plans").join(&hash);
        Ok(Self {
            anchor,
            home: resolved_home,
            parts,
            path,
        })
    }

    /// Plan storage for `project_root` under `$HOME/.pp/plans/<hash_id>`.
    pub fn for_project(project_root: &Path) -> Result<Self> {
        let home = std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .context("HOME is required to locate ~/.pp/plans")?;
        Self::for_home_and_project(Path::new(&home), project_root)
    }

    /// Direct plan root (for isolated unit tests).
    pub fn from_root(root: &Path) -> Result<Self> {
        let anchor = root.canonicalize().context("resolving plan directory")?;
        Ok(Self {
            path: anchor.clone(),
            home: anchor.clone(),
            anchor,
            parts: Vec::new(),
        })
    }

    /// Canonical absolute path of the project plan directory (`<home>/.pp/plans/<hash_id>`).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Open the project plan directory without creating missing directories. Returns `Ok(None)` if
    /// any component below the anchor does not exist yet; symlinks and non-directories still error.
    pub fn open_existing(&self) -> Result<Option<Workspace>> {
        let anchor = File::open(&self.anchor).context("opening plan storage home")?;
        ensure!(
            anchor.metadata()?.is_dir(),
            "plan storage home must be a directory"
        );
        match open_contained_directory(&anchor, &self.parts, false) {
            Ok(root) => Ok(Some(Workspace::from_dir_fd(root, self.path.clone()))),
            Err(error) if is_missing(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Open or create the project plan directory level by level with `O_NOFOLLOW`.
    pub fn open_or_create(&self) -> Result<Workspace> {
        let anchor = File::open(&self.anchor).context("opening plan storage home")?;
        ensure!(
            anchor.metadata()?.is_dir(),
            "plan storage home must be a directory"
        );
        let root = open_contained_directory(&anchor, &self.parts, true)?;
        Ok(Workspace::from_dir_fd(root, self.path.clone()))
    }

    /// Resolve a path targeting this project's plan directory into normalized relative components
    /// (`["drafts", "file.md"]`, etc.). Accepts absolute paths under `self.path` (folding macOS
    /// system-root aliases) and `~/...` paths anchored at `self.home`. Rejects relative paths,
    /// paths outside `self.path`, and `..` escapes.
    pub fn components(&self, path: &Path) -> Result<Vec<OsString>> {
        let expanded = match path.to_str() {
            Some("~") => self.home.clone(),
            Some(raw) => match raw.strip_prefix("~/") {
                Some(rest) => self.home.join(rest),
                None => fold_system_root_alias(path),
            },
            None => fold_system_root_alias(path),
        };
        let relative = expanded
            .strip_prefix(&self.path)
            .context("path must stay inside the project plan directory")?;
        split_parts(relative)
    }

    /// True only when `changed_path` (resolved relative to `project_cwd` if relative, or folded as
    /// an absolute path) refers to the exact file `self.path.join(expected_relative)`.
    pub fn matches_path(
        &self,
        project_cwd: &Path,
        changed_path: &Path,
        expected_relative: &str,
    ) -> bool {
        let resolved = if changed_path.is_absolute() {
            fold_system_root_alias(changed_path)
        } else {
            project_cwd.join(changed_path)
        };
        match (
            resolved
                .strip_prefix(&self.path)
                .ok()
                .and_then(|rel| split_parts(rel).ok()),
            split_parts(Path::new(expected_relative)).ok(),
        ) {
            (Some(actual), Some(expected)) => actual == expected,
            _ => false,
        }
    }
}
