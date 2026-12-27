use super::super::*;
use super::{plan_workflow, read_log, read_only, rewrite_records, test_metadata, write_log};
use pp_config::models::Protocol;
use std::fs;

#[test]
fn workflow_state_restore_validation_and_failed_sync_rollback() {
    {
        let dir = tempfile::tempdir().unwrap();
        let metadata = test_metadata(dir.path());
        let mut session = Session::new(
            "fixture".into(),
            Protocol::Response,
            "system".into(),
            EditMode::Replace,
        );
        session.set_think_level(ThinkLevel::None);
        crate::agent::turn::response_input(match &mut session {
            Session::Response(request) => request,
            _ => unreachable!(),
        })
        .push(
            serde_json::from_value(serde_json::json!({"role":"user","content":"plan task"}))
                .unwrap(),
        );
        let workflow = plan_workflow();
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &workflow,
                Some("plan task"),
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        let path = dir.path().join(format!("{id}.zst"));
        let before = fs::read(&path).unwrap();
        let nodes_before = journal.tree().unwrap().nodes.len();

        // Workflow-only updates append their own record and
        // never touch native history or the logical tree.
        let mut updated = workflow.clone();
        updated.plan.as_mut().unwrap().content = "- [x] Create hello.txt\n".into();
        journal.write_workflow(&updated).unwrap();
        let text = read_log(&path);
        assert!(text.contains(r#""customType":"pp.workflow""#));
        assert!(!text.contains(r#""version""#));
        assert!(fs::read(&path).unwrap().starts_with(&before));
        assert_eq!(journal.tree().unwrap().nodes.len(), nodes_before);
        drop(journal);

        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        assert_eq!(restored.work_mode(), WorkMode::Plan);
        assert_eq!(restored.checkpoint.workflow, updated);
        assert!(
            matches!(restored.replay.as_slice(), [ReplayRecord::User(text)] if text == "plan task")
        );
        // The workflow record is not a replay action and does not move the
        // native cursor or the restore checkpoint's native history.
        assert_eq!(
            serde_json::to_value(&restored.checkpoint.session).unwrap(),
            serde_json::to_value(&session).unwrap()
        );
        assert_eq!(
            restored.journal.committed,
            SessionRef::from(&restored.checkpoint.session).len()
        );

        drop(restored);
        // A state record without a workflow field restores as Execute/None.
        rewrite_records(&path, |record| {
            if record["customType"] == "pp.session_state" {
                record["data"]
                    .as_object_mut()
                    .unwrap()
                    .remove("workflow")
                    .expect("state embeds workflow");
            }
            if record["customType"] == "pp.workflow" {
                *record = serde_json::Value::Null;
            }
        });
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false).unwrap();
        assert_eq!(restored.checkpoint.workflow, WorkflowState::default());
        assert_eq!(restored.work_mode(), WorkMode::Execute);
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let metadata = test_metadata(dir.path());
        let session = Session::new(
            "fixture".into(),
            Protocol::Completion,
            "system".into(),
            EditMode::Replace,
        );
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                None,
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        let path = dir.path().join(format!("{id}.zst"));
        drop(journal);

        let mut ready = plan_workflow();
        ready.plan.as_mut().unwrap().content = "sensitive-plan-body".into();
        let ready_json = serde_json::to_value(&ready).unwrap();
        let base = read_log(&path);
        let records = [
            (
                serde_json::json!({"type":"custom", "customType":"pp.workflow",
                        "data":{"version":2, "workflow":{"mode":"execute", "plan":null, "review":null}}}),
                ("invalid session record", None),
            ),
            (
                serde_json::json!({"type":"custom", "customType":"pp.workflow",
                        "data":{"workflow":{"mode":"plan", "plan":null, "review":null}, "extra":1}}),
                ("invalid session record", None),
            ),
            (
                serde_json::json!({"type":"custom", "customType":"pp.workflow",
                        "data":{"workflow":{"mode":"admin", "plan":null, "review":null}}}),
                ("invalid session record", None),
            ),
            (
                serde_json::json!({"type":"custom", "customType":"pp.workflow",
                        "data":{"workflow":{"mode":"execute", "plan":ready_json["plan"], "review":null}}}),
                ("Invalid saved workflow state.", Some("sensitive-plan-body")),
            ),
        ];
        for (mut record, (expected, secret)) in records {
            let entries: Vec<serde_json::Value> = base
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            record["id"] = serde_json::json!("workflow-corruption");
            record["parentId"] = entries.last().unwrap()["id"].clone();
            record["timestamp"] = entries[0]["timestamp"].clone();
            write_log(&path, &format!("{base}{record}\n"));
            let error = format!(
                "{:#}",
                load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false)
                    .err()
                    .unwrap()
            );
            assert!(error.contains(expected), "{expected}: {error}");
            if let Some(secret) = secret {
                assert!(!error.contains(secret), "leaked saved content: {error}");
            }
        }

        // Corrupted embedded workflow inside pp.session_state also fails closed.
        rewrite_records(&path, |record| {
            if record["customType"] == "pp.session_state" {
                record["data"]["workflow"] = serde_json::json!({"mode":"admin"});
            }
            if record["customType"] == "pp.workflow" {
                *record = serde_json::Value::Null;
            }
        });
        let error = format!(
            "{:#}",
            load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false)
                .err()
                .unwrap()
        );
        assert!(error.contains("invalid session record"), "{error}");
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let metadata = test_metadata(dir.path());
        let session = Session::new(
            "fixture".into(),
            Protocol::Completion,
            "system".into(),
            EditMode::Replace,
        );
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                None,
                None,
            )
            .unwrap();
        let path = dir.path().join(format!("{}.zst", journal.id().unwrap()));
        let id = journal.id().unwrap().to_owned();
        let mut updated = plan_workflow();
        updated.plan.as_mut().unwrap().content = "- [ ] synced update\n".into();
        journal.write_workflow(&updated).unwrap();
        let mut next = plan_workflow();
        next.plan.as_mut().unwrap().content = "- [ ] failed update\n".into();
        let before = fs::read(&path).unwrap();

        // A read-only descriptor deterministically rejects writes even as root;
        // the failed sync must neither grant the newer snapshot nor corrupt the
        // file, and the last successfully synced state still restores.
        read_only(&path, &mut journal);
        let error = journal.write_workflow(&next).unwrap_err().to_string();
        assert!(error.contains("persisting session"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(journal.check().is_err());
        drop(journal);
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false).unwrap();
        assert_eq!(restored.work_mode(), WorkMode::Plan);
        assert_eq!(
            restored.checkpoint.workflow.plan.as_ref().unwrap().content,
            "- [ ] synced update\n"
        );
    }
}

#[test]
fn commit_plan_handoff_atomic_rollback_and_creation_latch() {
    for protocol in [Protocol::Completion, Protocol::Response] {
        let dir = tempfile::tempdir().unwrap();
        let metadata = test_metadata(dir.path());
        let workflow = plan_workflow();
        let mut session = Session::new(
            "fixture".into(),
            protocol,
            "system".into(),
            EditMode::Replace,
        );
        match &mut session {
            Session::Completion(request) => request.messages.push(
                serde_json::from_value(serde_json::json!(
                    {"role":"user", "content":"implement the approved plan"}
                ))
                .unwrap(),
            ),
            Session::Response(request) => {
                let input = crate::agent::turn::response_input(request);
                input.push(
                    serde_json::from_value(serde_json::json!(
                        {"role":"user", "content":"implement the approved plan"}
                    ))
                    .unwrap(),
                );
            }
        }
        session.set_think_level(ThinkLevel::None);
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .commit_plan_handoff(
                &metadata,
                (&session).into(),
                &workflow,
                "implement the approved plan",
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        assert_eq!(journal.take_notice().as_deref(), Some(id.as_str()));
        let path = dir.path().join(format!("{id}.zst"));
        let text = read_log(&path);
        let first: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(first["type"], "session");
        drop(journal);
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        assert_eq!(restored.work_mode(), WorkMode::Plan);
        assert_eq!(restored.checkpoint.workflow, workflow);
        // The user projection appears exactly once; the native history
        // already contains the same message at the sync commit point.
        assert!(
            matches!(restored.replay.as_slice(), [ReplayRecord::User(text)] if text == "implement the approved plan")
        );
        assert_eq!(
            serde_json::to_value(&restored.checkpoint.session).unwrap(),
            serde_json::to_value(&session).unwrap()
        );
        assert_eq!(
            restored.journal.committed,
            SessionRef::from(&restored.checkpoint.session).len()
        );

        // fork_empty shares only the sessions directory.
        let mut planner = SessionJournal::new(dir.path().to_owned());
        planner
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                None,
                None,
            )
            .unwrap();
        let planned_id = planner.id().unwrap().to_owned();
        let planned_path = dir.path().join(format!("{planned_id}.zst"));
        let planned_before = fs::read(&planned_path).unwrap();
        let mut forked = planner.fork_empty();
        assert!(forked.id().is_none());
        forked
            .commit_plan_handoff(
                &metadata,
                (&session).into(),
                &workflow,
                "implement the approved plan",
                None,
            )
            .unwrap();
        let forked_id = forked.id().unwrap().to_owned();
        assert_ne!(forked_id, planned_id);
        drop(forked);
        // The planning journal and its file are untouched by the fork.
        assert_eq!(fs::read(&planned_path).unwrap(), planned_before);
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let metadata = test_metadata(dir.path());
        let mut session = Session::new(
            "fixture".into(),
            Protocol::Response,
            "system".into(),
            EditMode::Replace,
        );
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                Some("first"),
                None,
            )
            .unwrap();
        let path = dir.path().join(format!("{}.zst", journal.id().unwrap()));
        let id = journal.id().unwrap().to_owned();
        if let Session::Response(request) = &mut session {
            crate::agent::turn::response_input(request).push(
                serde_json::from_value(
                    serde_json::json!({"role":"user", "content":"implement the approved plan"}),
                )
                .unwrap(),
            );
        }
        let before = fs::read(&path).unwrap();
        read_only(&path, &mut journal);
        let error = journal
            .commit_plan_handoff(
                &metadata,
                (&session).into(),
                &plan_workflow(),
                "implement the approved plan",
                None,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("persisting session"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(journal.check().is_err());
        drop(journal);
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        // Neither the execution projection nor the workflow grant survived.
        assert!(
            matches!(restored.replay.as_slice(), [ReplayRecord::User(text)] if text == "first")
        );
        assert_eq!(restored.work_mode(), WorkMode::Execute);
        assert!(restored.checkpoint.workflow.plan.is_none());
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("sessions");
        fs::write(&blocked, "not a directory").unwrap();
        let session = Session::new(
            "fixture".into(),
            Protocol::Response,
            "system".into(),
            EditMode::Replace,
        );
        let mut journal = SessionJournal::new(blocked.clone());
        let error = journal
            .commit_plan_handoff(
                &test_metadata(dir.path()),
                (&session).into(),
                &plan_workflow(),
                "implement the approved plan",
                None,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("persisting session"), "{error}");
        assert!(journal.id().is_none());
        assert_eq!(fs::read_to_string(blocked).unwrap(), "not a directory");
    }
}
