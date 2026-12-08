//! Safe reading of plan bodies, path checks and execution-progress write-back.
use anyhow::{Result, ensure};
use pp_core::plan;
use pp_core::plan::PLAN_MAX_BYTES;
use pp_core::plan::PlanDocument;
use pp_core::plan::PlanLocation;
use std::path::Path;

use super::{MOVED_PLAN, save};
use crate::tools::plan_catalog;

/// Safe read of the current plan document through the NOFOLLOW plan store
/// handle; oversize, non-UTF-8, symlink and special-type targets are errors,
/// never a fallback to the logged snapshot. A document without a saved
/// lifecycle path reports `No saved plan.` instead of a fake path.
pub(crate) fn read_plan(plan_store: &save::PlanStore, document: &PlanDocument) -> Result<String> {
    let path = document
        .path()
        .ok_or_else(|| anyhow::anyhow!("No saved plan."))?;
    let Some(workspace) = plan_store.open_existing()? else {
        return Err(anyhow::Error::new(rustix::io::Errno::NOENT).context("Plan file is missing."));
    };
    let target = workspace.target(Path::new(&path), false)?;
    let bytes = target.read_bounded(PLAN_MAX_BYTES)?;
    ensure!(bytes.len() <= PLAN_MAX_BYTES, "Plan file is too large.");
    let content = std::str::from_utf8(&bytes)
        .map_err(|_| anyhow::anyhow!("Plan file is not valid UTF-8."))?;
    ensure!(!content.trim().is_empty(), "Plan file is empty.");
    Ok(content.to_owned())
}

/// Conditional progress write-back for the plan todo adapter. The caller is
/// the Execute+Executed path that already holds the current task's PlanLease
/// (`ensure_task_plan_lease`); no lease is reacquired here and the lock order
/// stays lease → PlanCatalogLock. Within a short catalog lock the active
/// entry is re-checked by ID: non-tombstone, canonical file_name/location in
/// sync with the borrowed document, and located under Drafts — progress
/// write-back only happens on unfinished executing plans. Old bytes are read
/// through the bounded NOFOLLOW handle and must match the synced document
/// before `save_if_unchanged_custom` commits; an external edit between the
/// sync and this call fails without overwriting anything. The returned
/// warning (if any) describes an already-committed catalog sync and is
/// passed through to the tool result unchanged.
pub(in crate::tools) fn save_progress(
    plan_store: &save::PlanStore,
    document: &PlanDocument,
    content: &str,
) -> Result<Option<String>> {
    let workspace = plan_store.open_or_create()?;
    let _lock = plan_catalog::PlanCatalogLock::acquire(&workspace)?;
    let snapshot = plan_catalog::load_catalog(&workspace)?;
    let entry = snapshot
        .catalog
        .active_by_id(&document.id)
        .ok_or_else(|| anyhow::anyhow!("Plan is not registered; reopen it from /plan-list."))?;
    ensure!(
        entry.location == PlanLocation::Drafts,
        "Plan progress can only be saved to an executing plan under drafts/."
    );
    let bound_matches = match &document.file_name {
        Some(name) => name == &entry.file_name && document.location == entry.location,
        // Legacy record without a file name: accept the registered canonical name, but the location must match.
        None => document.location == entry.location,
    };
    ensure!(bound_matches, "{MOVED_PLAN}");
    let path = plan::path_for(&entry.file_name, entry.location);
    let target = workspace.target(Path::new(&path), false)?;
    let old = target.read_bounded(PLAN_MAX_BYTES)?;
    ensure!(
        old == document.content.as_bytes(),
        "Plan file changed externally; review it before writing."
    );
    target.save_if_unchanged_custom(
        document.content.as_bytes(),
        content.as_bytes(),
        "Plan file changed externally; review it before writing.",
    )
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{plan_document, plan_todo_registered};
    use super::*;

    #[test]
    fn read_plan_and_is_plan_path_reject_missing_unsaved_and_special_paths() {
        let dir = tempfile::tempdir().unwrap();
        let plan_store = save::PlanStore::from_root(dir.path()).unwrap();
        let document = plan_document(true, "Title", "- [ ] task\n");
        let path = document.path().unwrap();

        // An unsaved binding has no path, so it reports No saved plan. explicitly.
        let unsaved = plan_document(false, "", "");
        let error = read_plan(&plan_store, &unsaved).unwrap_err();
        assert_eq!(error.to_string(), "No saved plan.");

        std::fs::create_dir_all(plan_store.path().join("drafts")).unwrap();
        std::fs::write(plan_store.path().join(&path), "- [ ] task\n").unwrap();
        assert_eq!(read_plan(&plan_store, &document).unwrap(), "- [ ] task\n");

        // Missing, symlinked and non-UTF-8 targets are errors, not snapshots.
        let mut missing = plan_document(true, "Title", "- [ ] task\n");
        missing.file_name = None;
        missing.location = PlanLocation::Drafts;
        missing.id = "4".repeat(32);
        assert!(read_plan(&plan_store, &missing).is_err());
        let mut other = plan_document(true, "Title", "- [ ] task\n");
        other.file_name = None;
        other.location = PlanLocation::Drafts;
        std::os::unix::fs::symlink(
            plan_store.path().join(&path),
            plan_store.path().join(other.path().unwrap()),
        )
        .unwrap();
        assert!(read_plan(&plan_store, &other).is_err());
        let mut binary = plan_document(true, "Title", "- [ ] task\n");
        binary.file_name = None;
        binary.location = PlanLocation::Drafts;
        binary.id = "2".repeat(32);
        std::fs::write(plan_store.path().join(binary.path().unwrap()), b"\xff\xfe").unwrap();
        assert!(read_plan(&plan_store, &binary).is_err());
        let mut empty = plan_document(true, "Title", "- [ ] task\n");
        empty.file_name = None;
        empty.location = PlanLocation::Drafts;
        empty.id = "3".repeat(32);
        std::fs::write(plan_store.path().join(empty.path().unwrap()), b"  \n").unwrap();
        assert!(read_plan(&plan_store, &empty).is_err());

        // Only the exact plan file inside the project plan store counts as the plan path.
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let project_canon = project.path().canonicalize().unwrap();
        let plan_store =
            save::PlanStore::for_home_and_project(home.path(), &project_canon).unwrap();
        let document = plan_document(true, "Title", "- [ ] task\n");
        let relative = document.path().unwrap();
        let absolute = plan_store.path().join(&relative);
        assert!(plan_store.matches_path(&project_canon, &absolute, &relative));
        assert!(!plan_store.matches_path(&project_canon, Path::new(&relative), &relative));
        assert!(!plan_store.matches_path(
            &project_canon,
            &plan_store.path().join("drafts"),
            &relative
        ));
        assert!(!plan_store.matches_path(
            &project_canon,
            &plan_store.path().join("drafts/other.md"),
            &relative
        ));
        assert!(!plan_store.matches_path(&project_canon, Path::new("canary.txt"), &relative));
        assert!(!plan_store.matches_path(&project_canon, Path::new("../outside"), &relative));
    }

    #[test]
    fn plan_todo_save_progress_commits_conditionally_and_refuses_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let plan_store = save::PlanStore::from_root(dir.path()).unwrap();
        let content = "## Write\n- [ ] Write canary bytes.\n- [ ] Verify canary bytes.\n";
        let document = plan_document(true, "Progress", content);
        plan_todo_registered(&plan_store, &document, content);
        let updated = "## Write\n- [x] Write canary bytes.\n- [ ] Verify canary bytes.\n";
        assert_eq!(
            save_progress(&plan_store, &document, updated).unwrap(),
            None
        );
        assert_eq!(
            std::fs::read(plan_store.path().join(document.path().unwrap())).unwrap(),
            updated.as_bytes()
        );

        // External modification after the sync: the document snapshot no
        // longer matches the disk, so the write-back refuses and the
        // external bytes stay untouched.
        let external = "## Write\n- [x] Write canary bytes.\n- [ ] Verify canary bytes.\n\nExternally appended evidence.\n";
        std::fs::write(plan_store.path().join(document.path().unwrap()), external).unwrap();
        let error = save_progress(&plan_store, &document, updated).unwrap_err();
        assert!(error.to_string().contains("changed externally"), "{error}");
        assert_eq!(
            std::fs::read(plan_store.path().join(document.path().unwrap())).unwrap(),
            external.as_bytes()
        );

        // Unregistered plan: fail-closed instead of guessing a file name.
        let unregistered = plan_document(true, "Other", content);
        assert!(save_progress(&plan_store, &unregistered, updated).is_err());

        // Tombstoned entry: tombstones never resolve identities.
        let mut tombstoned = plan_document(true, "Progress", content);
        tombstoned.id = document.id.clone();
        {
            let workspace = plan_store.open_or_create().unwrap();
            let _lock = plan_catalog::PlanCatalogLock::acquire(&workspace).unwrap();
            let snapshot = plan_catalog::load_catalog(&workspace).unwrap();
            let mut catalog = snapshot.catalog;
            catalog
                .entries
                .iter_mut()
                .filter(|entry| entry.id == document.id)
                .for_each(|entry| entry.deleted = true);
            plan_catalog::save_catalog(&workspace, snapshot.raw.as_deref(), &catalog).unwrap();
        }
        assert!(save_progress(&plan_store, &tombstoned, updated).is_err());

        // Done location: progress write-back is limited to executing plans under drafts/.
        let mut done = plan_document(true, "Done", content);
        done.location = PlanLocation::Done;
        plan_todo_registered(&plan_store, &done, content);
        assert!(save_progress(&plan_store, &done, updated).is_err());
    }
}
