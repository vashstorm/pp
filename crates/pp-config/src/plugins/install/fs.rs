use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

use super::super::store::plugins_root;

const MAX_COPY_TREE_FILES: usize = 20_000;
const MAX_COPY_TREE_BYTES: u64 = 512 * 1024 * 1024;

struct CopyBudget {
    files: usize,
    bytes: u64,
}

/// Safely copies a plugin or marketplace directory tree, skipping `.git`, rejecting symlink escapes,
/// guarding against directory cycles, and bounding total copied files/bytes.
pub(crate) fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    let canonical_root =
        fs::canonicalize(src).with_context(|| format!("accessing source {}", src.display()))?;
    ensure!(
        canonical_root.is_dir(),
        "source `{}` is not a directory",
        src.display()
    );
    let mut ancestors = HashSet::new();
    let mut budget = CopyBudget { files: 0, bytes: 0 };
    copy_tree_inner(
        &canonical_root,
        &canonical_root,
        dst,
        &mut ancestors,
        &mut budget,
    )
}

fn copy_tree_inner(
    root: &Path,
    current: &Path,
    dst: &Path,
    ancestors: &mut HashSet<(u64, u64)>,
    budget: &mut CopyBudget,
) -> Result<()> {
    let dir_meta = fs::metadata(current)?;
    let dir_id = (dir_meta.dev(), dir_meta.ino());
    ensure!(
        ancestors.insert(dir_id),
        "symlink or directory cycle detected at `{}`",
        current.display()
    );
    let result = (|| -> Result<()> {
        fs::create_dir_all(dst).with_context(|| format!("creating {}", dst.display()))?;
        let _ = fs::set_permissions(dst, fs::Permissions::from_mode(0o700));
        for entry in
            fs::read_dir(current).with_context(|| format!("reading {}", current.display()))?
        {
            let entry = entry?;
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            let src_path = entry.path();
            let dst_path = dst.join(&name);
            let meta = fs::symlink_metadata(&src_path)?;
            let resolved = if meta.file_type().is_symlink() {
                let target = fs::canonicalize(&src_path)
                    .with_context(|| format!("resolving symlink {}", src_path.display()))?;
                ensure!(
                    target.starts_with(root),
                    "symlink `{}` points outside the plugin directory",
                    src_path.display()
                );
                target
            } else {
                src_path
            };
            let target_meta = fs::metadata(&resolved)?;
            if target_meta.is_dir() {
                copy_tree_inner(root, &resolved, &dst_path, ancestors, budget)?;
            } else if target_meta.is_file() {
                budget.files = budget.files.saturating_add(1);
                ensure!(
                    budget.files <= MAX_COPY_TREE_FILES,
                    "plugin directory exceeds maximum file count ({MAX_COPY_TREE_FILES})"
                );
                budget.bytes = budget.bytes.saturating_add(target_meta.len());
                ensure!(
                    budget.bytes <= MAX_COPY_TREE_BYTES,
                    "plugin directory exceeds maximum total size ({MAX_COPY_TREE_BYTES} bytes)"
                );
                fs::copy(&resolved, &dst_path)
                    .with_context(|| format!("copying {}", resolved.display()))?;
                let mode = target_meta.permissions().mode() & 0o777;
                // Keep private owner-only permissions while preserving executable bit.
                let sanitized_mode = if mode & 0o111 != 0 { 0o700 } else { 0o600 };
                fs::set_permissions(&dst_path, fs::Permissions::from_mode(sanitized_mode))?;
            }
        }
        Ok(())
    })();
    ancestors.remove(&dir_id);
    result
}

/// Replaces `dst` directory atomically within its parent filesystem.
pub(super) fn replace_dir(staged: &Path, dst: &Path) -> Result<()> {
    let parent = dst.parent().context("invalid destination directory")?;
    fs::create_dir_all(parent)?;
    let tmp_dest = tempfile::Builder::new()
        .prefix(".stage-")
        .tempdir_in(parent)
        .context("creating staging target")?;
    let staged_copy = tmp_dest.path().join("pkg");
    copy_tree(staged, &staged_copy)?;

    let backup = if dst.exists() {
        let backup_dir = tempfile::Builder::new()
            .prefix(".old-")
            .tempdir_in(parent)?;
        let backup_path = backup_dir.path().join("pkg");
        fs::rename(dst, &backup_path).context("moving previous installation aside")?;
        Some((backup_dir, backup_path))
    } else {
        None
    };

    if let Err(error) = fs::rename(&staged_copy, dst) {
        if let Some((_dir, backup_path)) = backup {
            let _ = fs::rename(&backup_path, dst);
        }
        return Err(error).context("activating installed plugin directory");
    }
    Ok(())
}

pub(super) fn ensure_tmp_root(plugins_dir: &Path) -> Result<PathBuf> {
    let dir = plugins_root(plugins_dir).join("tmp");
    fs::create_dir_all(&dir).context("creating plugins tmp directory")?;
    Ok(dir)
}
