use super::{
    locks::{self, SessionLock},
    parse_session_file_name, validate_id,
};
use crate::history;
use anyhow::{Context, Error, Result, bail, ensure};
use pp_core::jsonl_frame::{FrameLayout, inspect_frame_layout, recompress_to_single_frame};
use std::{
    collections::{BTreeSet, HashSet},
    fs::{self, File, Metadata, OpenOptions, Permissions},
    io::{self, BufReader, Seek},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

pub struct GarbageCollection {
    pub sessions: (u64, u64),
    pub locks: (u64, u64),
    pub prompts_removed: u64,
    pub orphans: u64,
    pub recompressed_sessions: u64,
    pub recompressed_files: u64,
}

pub enum GcProgress {
    SessionProcessed {
        checked: u64,
        total: u64,
        removed: u64,
        recompressed: u64,
    },
    SweepingOrphans,
    CleaningLocks,
    ItemProcessed {
        checked: u64,
        total: u64,
    },
}

enum StatsPurge<'a> {
    Batch(&'a mut pp_stats::GarbageCollection),
    Immediate(&'a pp_stats::Database),
}

impl StatsPurge<'_> {
    fn remove_session(&mut self, journal: &Path) -> Result<()> {
        match self {
            Self::Batch(stats) => stats.remove_session(journal),
            Self::Immediate(database) => {
                pp_stats::GarbageCollection::delete_session(database, journal)
            }
        }
    }

    fn orphan_session_ids(&self, sessions_dir: &Path) -> Result<Vec<String>> {
        match self {
            Self::Batch(stats) => stats.orphan_session_ids(sessions_dir),
            Self::Immediate(_) => Ok(Vec::new()),
        }
    }
}

struct PurgeContext<'a> {
    dir: &'a Path,
    dir_exists: bool,
    stats: StatsPurge<'a>,
    history_path: &'a Path,
    history: Option<history::Store>,
    history_changed: bool,
    prompts_removed: u64,
}

impl<'a> PurgeContext<'a> {
    fn new(dir: &'a Path, dir_exists: bool, stats: StatsPurge<'a>, history_path: &'a Path) -> Self {
        Self {
            dir,
            dir_exists,
            stats,
            history_path,
            history: None,
            history_changed: false,
            prompts_removed: 0,
        }
    }

    fn ensure_history(&mut self) -> Result<Option<&mut history::Store>> {
        if self.history.is_none() && metadata(self.history_path)?.is_some() {
            self.history = Some(history::Store::open(self.history_path)?);
        }
        Ok(self.history.as_mut())
    }

    /// The single authoritative cleanup sequence for session-associated data (excluding
    /// the `.zst` main file and the lock file itself).
    fn purge_session_data(&mut self, id: &str, journal: &Path) -> Result<()> {
        self.stats
            .remove_session(journal)
            .context("cleaning session statistics")?;
        if let Some(history) = self.ensure_history()? {
            self.history_changed |= history
                .remove_session(id)
                .context("cleaning session search index")?;
        }
        pp_core::logging::remove_session_prompt(id)
            .map(|removed| self.prompts_removed += u64::from(removed))
            .context("cleaning session prompt log")?;
        if self.dir_exists {
            crate::subagent::remove_session_data(&journal.with_extension("subagents"))
                .context("cleaning subagent session data")?;
            pp_workspace::output::Store::remove(self.dir, id)
                .context("cleaning session artifacts")?;
        }
        Ok(())
    }
}

pub(super) fn purge_session_data_for_delete(
    dir: &Path,
    stats: &pp_stats::Database,
    history_path: &Path,
    id: &str,
    journal: &Path,
) -> Result<()> {
    let mut ctx = PurgeContext::new(dir, true, StatsPurge::Immediate(stats), history_path);
    ctx.purge_session_data(id, journal)
}

pub fn gc(
    cutoff: SystemTime,
    stats: &mut pp_stats::GarbageCollection,
    mut progress: impl FnMut(GcProgress),
) -> Result<GarbageCollection> {
    let agent = pp_config::config::global_dir()?;
    let root = agent.parent().context("missing pp data directory")?;
    let lock_dir = locks::directory()?;
    for dir in [root, &agent, &root.join("run")] {
        directory_exists(dir)?;
    }
    let dir = agent.join("sessions");
    let history_path = agent.join("history.db");
    let dir_exists = directory_exists(&dir)?;
    let mut ctx = PurgeContext::new(&dir, dir_exists, StatsPurge::Batch(stats), &history_path);
    let mut total = 0;
    let mut expired_removed = 0;
    let mut recompressed_sessions = 0;
    let mut recompressed_files = 0;
    let mut present = HashSet::new();
    let mut removed = HashSet::new();
    let mut errors: Vec<(String, Error)> = Vec::new();

    if dir_exists {
        let mut candidates = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some((id, staged)) = name.to_str().and_then(session_name) else {
                continue;
            };
            present.insert(id.to_owned());
            if entry.file_type()?.is_file() {
                candidates.push((id.to_owned(), staged, entry.path()));
            }
        }
        let count = candidates.len() as u64;
        for (index, (id, staged, path)) in candidates.into_iter().enumerate() {
            if let Some(metadata) = metadata(&path)?.filter(Metadata::is_file) {
                total += 1;
                if !staged && metadata.modified()? >= cutoff {
                    match recompress_kept_session(&dir, &lock_dir, &id, &path, &metadata) {
                        Ok(0) => {}
                        Ok(files) => {
                            recompressed_sessions += 1;
                            recompressed_files += files;
                        }
                        Err(error) => errors.push((id, error)),
                    }
                } else {
                    match clean_expired_session(
                        &mut ctx, &lock_dir, &id, staged, &path, &metadata, cutoff,
                    ) {
                        Ok(true) => {
                            expired_removed += 1;
                            removed.insert(id);
                        }
                        Ok(false) => {}
                        Err(error) => errors.push((id, error)),
                    }
                }
            }
            progress(GcProgress::SessionProcessed {
                checked: index as u64 + 1,
                total: count,
                removed: expired_removed,
                recompressed: recompressed_sessions,
            });
        }
    }

    progress(GcProgress::SweepingOrphans);
    let orphans = sweep_orphans(
        &mut ctx,
        &lock_dir,
        &present,
        &mut removed,
        &mut errors,
        &mut progress,
    )?;
    progress(GcProgress::CleaningLocks);
    let locks = locks::gc(&lock_dir, cutoff, &removed, |checked, total| {
        progress(GcProgress::ItemProcessed { checked, total });
    })
    .context("cleaning session lock files")?;
    finish_errors(errors)?;
    Ok(GarbageCollection {
        sessions: (total, expired_removed),
        locks,
        prompts_removed: ctx.prompts_removed,
        orphans,
        recompressed_sessions,
        recompressed_files,
    })
}

fn clean_expired_session(
    ctx: &mut PurgeContext<'_>,
    lock_dir: &Path,
    id: &str,
    staged: bool,
    path: &Path,
    expected: &Metadata,
    cutoff: SystemTime,
) -> Result<bool> {
    let Some(_lock) = SessionLock::try_open(lock_dir, id)? else {
        return Ok(false);
    };
    let Some(current) = metadata(path)? else {
        return Ok(false);
    };
    if !current.is_file()
        || current.dev() != expected.dev()
        || current.ino() != expected.ino()
        || (!staged && current.modified()? >= cutoff)
    {
        return Ok(false);
    }
    let journal = super::session_file_path(ctx.dir, id);
    let pending = ctx
        .dir
        .join(format!("{id}.{}.gc", super::SESSION_EXTENSION));
    if staged {
        ensure!(
            metadata(&journal)?.is_none(),
            "session cleanup conflicts with an existing journal"
        );
    } else {
        ensure!(
            metadata(&pending)?.is_none(),
            "session cleanup file already exists"
        );
        // Remove it from resume and index entry points first, then record cleanup progress
        // in the staged file so an interrupted run can be retried.
        fs::rename(&journal, &pending).context("staging expired session")?;
    }
    ctx.purge_session_data(id, &journal)?;
    fs::remove_file(pending).context("removing expired session")?;
    Ok(true)
}

fn sweep_orphans(
    ctx: &mut PurgeContext<'_>,
    lock_dir: &Path,
    present: &HashSet<String>,
    removed: &mut HashSet<String>,
    errors: &mut Vec<(String, Error)>,
    progress: &mut impl FnMut(GcProgress),
) -> Result<u64> {
    let candidates = collect_orphan_candidates(ctx, present)?;
    let mut orphans = 0;
    let total = candidates.len() as u64 + u64::from(ctx.history.is_some());
    for (index, id) in candidates.into_iter().enumerate() {
        if let Some(_lock) = SessionLock::try_open(lock_dir, &id)? {
            let journal = super::session_file_path(ctx.dir, &id);
            let pending = ctx
                .dir
                .join(format!("{id}.{}.gc", super::SESSION_EXTENSION));
            // Recheck under the lock that no journal file is present, so this cannot
            // race with a concurrent create/resume/stage.
            if metadata(&journal)?.is_none() && metadata(&pending)?.is_none() {
                match ctx.purge_session_data(&id, &journal) {
                    Ok(()) => {
                        orphans += 1;
                        removed.insert(id);
                    }
                    Err(error) => errors.push((id, error)),
                }
            }
        }
        progress(GcProgress::ItemProcessed {
            checked: index as u64 + 1,
            total,
        });
    }
    if let Some(history) = &mut ctx.history {
        if let Err(error) = history.compact(ctx.history_changed) {
            errors.push(("history.db".to_owned(), error));
        }
        progress(GcProgress::ItemProcessed {
            checked: total,
            total,
        });
    }
    Ok(orphans)
}

fn collect_orphan_candidates(
    ctx: &mut PurgeContext<'_>,
    present: &HashSet<String>,
) -> Result<BTreeSet<String>> {
    let mut candidates = BTreeSet::new();
    let mut record = |id: &str| {
        if validate_id(id).is_ok() && !present.contains(id) {
            candidates.insert(id.to_owned());
        }
    };
    if ctx.dir_exists {
        for entry in fs::read_dir(ctx.dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if let Some(id) = name.strip_suffix(".subagents") {
                if validate_id(id).is_ok()
                    && !present.contains(id)
                    && crate::subagent::has_session_data(&entry.path())?
                {
                    record(id);
                }
            } else {
                record(name);
            }
        }
    }
    for id in ctx.stats.orphan_session_ids(ctx.dir)? {
        record(&id);
    }
    if let Some(history) = ctx.ensure_history()? {
        for id in history.orphan_session_ids(present)? {
            record(&id);
        }
    }
    Ok(candidates)
}

fn finish_errors(mut errors: Vec<(String, Error)>) -> Result<()> {
    match errors.len() {
        0 => Ok(()),
        1 => Err(errors.pop().expect("single error").1),
        count => {
            let summary = errors
                .into_iter()
                .map(|(id, error)| format!("{id}: {error:#}"))
                .collect::<Vec<_>>()
                .join("; ");
            bail!("failed to clean {count} sessions: {summary}");
        }
    }
}

fn session_name(name: &str) -> Option<(&str, bool)> {
    let (id, staged) = name
        .strip_suffix(".zst.gc")
        .map(|id| (id, true))
        .or_else(|| name.strip_suffix(".zst").map(|id| (id, false)))?;
    validate_id(id).ok()?;
    Some((id, staged))
}

fn directory_exists(path: &Path) -> Result<bool> {
    let Some(metadata) = metadata(path)? else {
        return Ok(false);
    };
    ensure!(
        metadata.is_dir(),
        "session storage must be a directory, not a symlink"
    );
    Ok(true)
}

fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

struct RecompressCandidates {
    root: bool,
    sub_sessions: Vec<(String, PathBuf)>,
    sub_events: Vec<PathBuf>,
}

impl RecompressCandidates {
    fn is_empty(&self) -> bool {
        !self.root && self.sub_sessions.is_empty() && self.sub_events.is_empty()
    }
}

pub(super) fn recompress_kept_session(
    dir: &Path,
    lock_dir: &Path,
    id: &str,
    path: &Path,
    expected: &Metadata,
) -> Result<u64> {
    let candidates = collect_recompress_candidates(dir, id, path, expected)?;
    if candidates.is_empty() {
        return Ok(0);
    }
    let Some(_root_lock) = SessionLock::try_open_ephemeral(lock_dir, id)? else {
        return Ok(0);
    };
    let mut recompressed = 0u64;
    if candidates.root && recompress_zst_file(dir, path, Some((expected.dev(), expected.ino())))? {
        recompressed += 1;
    }
    let subagents_dir = path.with_extension("subagents");
    if !candidates.sub_sessions.is_empty() {
        let sub_sessions_dir = subagents_dir.join("sessions");
        let sub_lock_dir = sub_sessions_dir.join(".locks");
        for (sub_id, sub_path) in candidates.sub_sessions {
            let Some(_sub_lock) = SessionLock::try_open_ephemeral(&sub_lock_dir, &sub_id)? else {
                continue;
            };
            if recompress_zst_file(&sub_sessions_dir, &sub_path, None)? {
                recompressed += 1;
            }
        }
    }
    for events_path in candidates.sub_events {
        if recompress_zst_file(&subagents_dir, &events_path, None)? {
            recompressed += 1;
        }
    }
    Ok(recompressed)
}

fn collect_recompress_candidates(
    _dir: &Path,
    _id: &str,
    path: &Path,
    expected: &Metadata,
) -> Result<RecompressCandidates> {
    let root = probe_multiframe(path, Some((expected.dev(), expected.ino())))?;
    let mut sub_sessions = Vec::new();
    let mut sub_events = Vec::new();
    let subagents_dir = path.with_extension("subagents");
    if let Some(sub_meta) = metadata(&subagents_dir)?
        && sub_meta.is_dir()
    {
        for entry in fs::read_dir(&subagents_dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let entry_path = entry.path();
            if name_str == "sessions" {
                if metadata(&entry_path)?.is_some_and(|meta| meta.is_dir()) {
                    for sub in fs::read_dir(&entry_path)? {
                        let sub = sub?;
                        let sub_name = sub.file_name();
                        let Some(sub_id) = sub_name.to_str().and_then(parse_session_file_name)
                        else {
                            continue;
                        };
                        let sub_path = sub.path();
                        if probe_multiframe(&sub_path, None)? {
                            sub_sessions.push((sub_id.to_owned(), sub_path));
                        }
                    }
                }
            } else if crate::subagent::is_events_log_name(name_str)
                && probe_multiframe(&entry_path, None)?
            {
                sub_events.push(entry_path);
            }
        }
    }
    Ok(RecompressCandidates {
        root,
        sub_sessions,
        sub_events,
    })
}

fn open_regular_readonly(
    path: &Path,
    expected_identity: Option<(u64, u64)>,
) -> Result<Option<(File, Metadata)>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error)
            if error.raw_os_error() == Some(libc::ELOOP)
                || error.kind() == io::ErrorKind::InvalidInput =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Ok(None);
    }
    let Some(link_meta) = metadata(path)? else {
        return Ok(None);
    };
    if !link_meta.is_file() || link_meta.dev() != meta.dev() || link_meta.ino() != meta.ino() {
        return Ok(None);
    }
    if let Some((dev, ino)) = expected_identity
        && (meta.dev() != dev || meta.ino() != ino)
    {
        return Ok(None);
    }
    Ok(Some((file, meta)))
}

fn probe_multiframe(path: &Path, expected_identity: Option<(u64, u64)>) -> Result<bool> {
    let Some((mut file, _)) = open_regular_readonly(path, expected_identity)? else {
        return Ok(false);
    };
    Ok(inspect_frame_layout(&mut file)? == FrameLayout::MultiFrame)
}

fn recompress_zst_file(
    parent_dir: &Path,
    path: &Path,
    expected_identity: Option<(u64, u64)>,
) -> Result<bool> {
    let Some((mut file, meta)) = open_regular_readonly(path, expected_identity)? else {
        return Ok(false);
    };
    let original_mtime = meta.modified()?;
    if inspect_frame_layout(&mut file)? != FrameLayout::MultiFrame {
        return Ok(false);
    }
    file.rewind()?;
    let mut temp = tempfile::Builder::new()
        .prefix(".")
        .suffix(".zst.tmp")
        .tempfile_in(parent_dir)
        .context("creating temporary recompressed session file")?;
    match recompress_to_single_frame(BufReader::new(&file), temp.as_file_mut()) {
        Ok(()) => {}
        // Preserve corrupt or crash-truncated trailing frames untouched rather than discarding tail bytes.
        Err(error) if error.kind() == io::ErrorKind::InvalidData => return Ok(false),
        Err(error) => return Err(error).context("recompressing session file"),
    }
    temp.as_file()
        .sync_data()
        .context("syncing recompressed session file")?;
    temp.as_file()
        .set_permissions(Permissions::from_mode(0o600))
        .context("setting recompressed session permissions")?;
    temp.as_file()
        .set_modified(original_mtime)
        .context("restoring recompressed session mtime")?;
    temp.persist(path)
        .map_err(|error| error.error)
        .context("replacing recompressed session file")?;
    Ok(true)
}
