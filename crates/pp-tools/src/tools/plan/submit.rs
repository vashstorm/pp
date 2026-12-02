//! `plan_submit`: revision/task-list validation and the steering seal boundary.
use anyhow::{Result, ensure};
use pp_core::plan;
use pp_core::plan::PlanDocument;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{PlanChange, save, verified_target};
use crate::ports::PlanSubmitGate;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanSubmitArgs {
    expected_revision: u64,
}

pub(super) fn submit(
    plan_store: &save::PlanStore,
    document: &PlanDocument,
    input: Option<&dyn PlanSubmitGate>,
    args: PlanSubmitArgs,
) -> Result<(Value, Option<PlanChange>)> {
    ensure!(
        document.revision >= 1 && args.expected_revision == document.revision,
        "Plan revision changed; review the latest plan before writing."
    );
    // A commit likewise requires the disk bytes to match the snapshot; the handle is only used for this check.
    let path = document
        .path()
        .ok_or_else(|| anyhow::anyhow!("No saved plan."))?;
    let workspace = plan_store
        .open_existing()?
        .ok_or_else(|| anyhow::anyhow!("No saved plan."))?;
    verified_target(&workspace, &path, document.content.as_bytes())?;
    let (_, total) = plan::task_progress(&document.content);
    ensure!(
        total > 0,
        "Plan must contain at least one Markdown TODO item."
    );
    // The submit boundary closes steering reception inside one queue lock;
    // pending steering input defers the submission without consuming it.
    if let Some(queue) = input {
        ensure!(
            queue.seal_for_plan_review()?,
            "Apply pending input before submitting the plan."
        );
    }
    Ok((
        json!({"ok":true,"revision":document.revision}),
        Some(PlanChange::Submitted),
    ))
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::plan_document;
    use super::*;

    struct MockGate {
        allow: bool,
    }

    impl PlanSubmitGate for MockGate {
        fn seal_for_plan_review(&self) -> Result<bool> {
            Ok(self.allow)
        }
    }

    #[test]
    fn submit_requires_revision_tasklist_disk_match_and_queue_seal() {
        let dir = tempfile::tempdir().unwrap();
        let plan_store = save::PlanStore::from_root(dir.path()).unwrap();
        let tasks = "- [ ] task\n- [x] verified\n";

        // revision 0 cannot be submitted.
        let error = submit(
            &plan_store,
            &plan_document(0, "", ""),
            None,
            PlanSubmitArgs {
                expected_revision: 0,
            },
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Plan revision changed; review the latest plan before writing."
        );

        let ready = plan_document(1, "Title", tasks);
        let ready_path = ready.path().unwrap();
        std::fs::create_dir_all(plan_store.path().join("drafts")).unwrap();

        // A disk/snapshot mismatch is reported before the task-list gate.
        std::fs::write(plan_store.path().join(&ready_path), "- plain paragraph\n").unwrap();
        let error = submit(
            &plan_store,
            &ready,
            None,
            PlanSubmitArgs {
                expected_revision: 1,
            },
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Plan file changed externally; review it before writing."
        );
        std::fs::write(plan_store.path().join(&ready_path), tasks).unwrap();

        // Fenced examples do not count as a task list.
        let mut fenced = plan_document(2, "Title", "```\n- [ ] not a task\n```\n");
        fenced.file_name = Some("fenced-example.md".into());
        std::fs::write(
            plan_store.path().join(fenced.path().unwrap()),
            "```\n- [ ] not a task\n```\n",
        )
        .unwrap();
        let error = submit(
            &plan_store,
            &fenced,
            None,
            PlanSubmitArgs {
                expected_revision: 2,
            },
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Plan must contain at least one Markdown TODO item."
        );

        let (value, change) = submit(
            &plan_store,
            &ready,
            None,
            PlanSubmitArgs {
                expected_revision: 1,
            },
        )
        .unwrap();
        assert_eq!(value, json!({"ok":true,"revision":1}));
        assert!(matches!(change, Some(PlanChange::Submitted)));

        // Submitting seals the queue: deferred pending input refuses, an allowed gate proceeds.
        let dir = tempfile::tempdir().unwrap();
        let plan_store = save::PlanStore::from_root(dir.path()).unwrap();
        let tasks = "- [ ] task\n";
        let ready = plan_document(1, "Title", tasks);
        let ready_path = ready.path().unwrap();
        std::fs::create_dir_all(plan_store.path().join("drafts")).unwrap();
        std::fs::write(plan_store.path().join(&ready_path), tasks).unwrap();

        let deferred = MockGate { allow: false };
        let error = submit(
            &plan_store,
            &ready,
            Some(&deferred),
            PlanSubmitArgs {
                expected_revision: 1,
            },
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Apply pending input before submitting the plan."
        );

        let allowed = MockGate { allow: true };
        let (value, change) = submit(
            &plan_store,
            &ready,
            Some(&allowed),
            PlanSubmitArgs {
                expected_revision: 1,
            },
        )
        .unwrap();
        assert_eq!(value, json!({"ok":true,"revision":1}));
        assert!(matches!(change, Some(PlanChange::Submitted)));
    }
}
