use super::*;

#[test]
fn todo_mode_gates_locks_progress_and_finished_detachment() {
    {
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        let execution = tools.execute(
            "todo",
            r#"{"op":"view"}"#,
            "review-todo",
            ToolPolicy::Review,
            &CancellationToken::new(),
            &mut |_| {},
        );
        assert!(execution.stop_error.is_none());
        let result: Value = serde_json::from_str(&execution.output).unwrap();
        assert_eq!(
            result["error"],
            json!("Tool is not available during Plan review.")
        );
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        assert!(
            tools
                .all_definitions(WorkMode::Plan)
                .iter()
                .all(|tool| tool.name != "todo")
        );
        let document = pp_core::plan::PlanDocument::new().unwrap();
        for arguments in [
            r#"{"op":"view"}"#,
            r#"{"op":"init","list":[]}"#,
            r#"{"op":"done"}"#,
            "invalid json",
        ] {
            let execution = tools.execute(
                "todo",
                arguments,
                "plan-todo",
                ToolPolicy::Plan {
                    document: &document,
                    sealed: false,
                    input: None,
                },
                &CancellationToken::new(),
                &mut |_| {},
            );
            assert!(execution.stop_error.is_none());
            assert!(execution.plan_change.is_none());
            assert!(execution.todo_change.is_none());
            let result: Value = serde_json::from_str(&execution.output).unwrap();
            assert_eq!(
                result,
                json!({"ok":false,"error":"Tool is not available in Plan mode."})
            );
        }
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let content = "## Phase\n- [ ] Write canary bytes.\n";
        let (tools, _document, workflow) =
            plan_todo_fixture(&dir, "todo-locked.md", PlanStatus::Executed, content);
        for arguments in [
            json!({"op":"init","list":[{"phase":"Extra","items":["new"]}]}),
            json!({"op":"append","phase":"Extra","items":["new"]}),
            json!({"op":"rm","task":"Write canary bytes."}),
            json!({"op":"drop","task":"Write canary bytes."}),
        ] {
            let execution = todo_call(&tools, &workflow, arguments);
            let result: Value = serde_json::from_str(&execution.output).unwrap();
            assert_eq!(result["ok"], false, "{result}");
            assert_eq!(
                result["error"],
                json!(
                    "Approved plan tasks cannot be added, removed, replaced, or dropped; re-plan first."
                )
            );
            assert_eq!(
                std::fs::read(tools.plan_dir().join("drafts/todo-locked.md")).unwrap(),
                content.as_bytes()
            );
        }
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let content = "## Phase\n- [ ] Write canary bytes.\n";
        let (tools, _document, mut workflow) =
            plan_todo_fixture(&dir, "todo-drift.md", PlanStatus::Executed, content);
        // External rewrite: document and file both show a task set that no
        // longer matches the approved vector.
        workflow.plan.as_mut().unwrap().content = "## Phase\n- [ ] Rewritten task.\n".into();
        let path = tools.plan_dir().join("drafts/todo-drift.md");
        std::fs::write(&path, workflow.plan.as_ref().unwrap().content.as_bytes()).unwrap();
        for arguments in [
            json!({"op":"view"}),
            json!({"op":"done","task":"Rewritten task."}),
        ] {
            let execution = todo_call(&tools, &workflow, arguments);
            let result: Value = serde_json::from_str(&execution.output).unwrap();
            assert_eq!(result["ok"], false, "{result}");
            assert_eq!(
                result["error"],
                json!("Plan tasks changed; re-plan before completing.")
            );
            assert_eq!(
                std::fs::read(&path).unwrap(),
                workflow.plan.as_ref().unwrap().content.as_bytes()
            );
        }
    }

    // Executed-plan progress, duplicates and start/done rules on the same fixture.
    {
        let dir = tempfile::tempdir().unwrap();
        let content = "## First\n- [ ] A\n- [ ] B\n## Second\n- [ ] C\n";
        let (tools, document, mut workflow) =
            plan_todo_fixture(&dir, "todo-parallel.md", PlanStatus::Executed, content);
        let path = tools.plan_dir().join("drafts/todo-parallel.md");
        for task in ["A", "B", "C"] {
            let execution = todo_call(&tools, &workflow, json!({"op":"start","task":task}));
            let result: Value = serde_json::from_str(&execution.output).unwrap();
            assert_eq!(result["ok"], true, "{result}");
            let change = execution.todo_change.unwrap();
            let plan = change.plan.unwrap();
            assert_eq!(plan.revision, document.revision);
            assert!(plan.content.is_none());
            workflow.todos = change.phases;
            // The on-disk file projection must also keep every in-progress item across phases.
            workflow.todos = todo::project_plan_todos(&document, &workflow.todos, true).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), content.as_bytes());
        }
        assert!(
            workflow
                .todos
                .iter()
                .flat_map(|phase| &phase.tasks)
                .all(|task| task.status == pp_core::todo::TodoStatus::InProgress)
        );
        let execution = todo_call(&tools, &workflow, json!({"op":"done","task":"A"}));
        let change = execution.todo_change.unwrap();
        assert_eq!(
            change.phases[0].tasks[0].status,
            pp_core::todo::TodoStatus::Completed
        );
        assert_eq!(
            change.phases[0].tasks[1].status,
            pp_core::todo::TodoStatus::InProgress
        );
        assert_eq!(
            change.phases[1].tasks[0].status,
            pp_core::todo::TodoStatus::InProgress
        );
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            content.replacen("[ ]", "[x]", 1)
        );
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let content = "## Write\n- [ ] Write canary bytes.\n  - Acceptance: read back.\n- [ ] Verify canary bytes.\n";
        let (tools, document, workflow) =
            plan_todo_fixture(&dir, "todo-executed.md", PlanStatus::Executed, content);
        let execution = todo_call(
            &tools,
            &workflow,
            json!({"op":"done","task":"Write canary bytes."}),
        );
        assert!(execution.stop_error.is_none(), "{:?}", execution.stop_error);
        assert!(execution.plan_change.is_none());
        let result: Value = serde_json::from_str(&execution.output).unwrap();
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["op"], "done");
        assert_eq!(result["plan"]["id"], document.id);
        assert_eq!(result["plan"]["revision"], 2);
        assert_eq!(result["plan"]["status"], "executed");
        assert_eq!(result["plan"]["readonly"], false);
        assert!(result.get("phases").is_none());
        let change = execution.todo_change.expect("done must report a change");
        assert_eq!(
            change.phases[0].tasks[0].status,
            pp_core::todo::TodoStatus::Completed
        );
        assert_eq!(
            change.phases[0].tasks[1].status,
            pp_core::todo::TodoStatus::InProgress
        );
        assert_eq!(
            change.plan.as_ref().expect("plan projection").plan_id,
            document.id
        );
        assert_eq!(change.plan.as_ref().unwrap().revision, 2);
        let new_content = change
            .plan
            .as_ref()
            .unwrap()
            .content
            .as_deref()
            .expect("checkbox write-back carries content");
        assert_eq!(
            new_content,
            "## Write\n- [x] Write canary bytes.\n  - Acceptance: read back.\n- [ ] Verify canary bytes.\n"
        );
        // The other bytes are untouched and the file is committed.
        let path = tools.plan_dir().join("drafts/todo-executed.md");
        assert_eq!(std::fs::read(&path).unwrap(), new_content.as_bytes());
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let content = "## Phase\n- [ ] Write canary bytes.\n- [ ] Write canary bytes.\n";
        let (tools, document, workflow) =
            plan_todo_fixture(&dir, "todo-duplicate.md", PlanStatus::Executed, content);
        let ambiguous = todo_call(
            &tools,
            &workflow,
            json!({"op":"done","task":"Write canary bytes."}),
        );
        let ambiguous: Value = serde_json::from_str(&ambiguous.output).unwrap();
        assert_eq!(ambiguous["ok"], false);
        assert_eq!(
            ambiguous["error"],
            json!("Ambiguous plan task; specify phase or occurrence.")
        );
        assert!(ambiguous.get("phases").is_none());
        assert!(
            ambiguous["content"]
                .as_str()
                .unwrap()
                .contains("Write canary bytes. (in progress)")
        );
        assert_eq!(
            std::fs::read(tools.plan_dir().join("drafts/todo-duplicate.md")).unwrap(),
            content.as_bytes()
        );

        // Phase filter alone is still ambiguous; occurrence picks by ordinal.
        let still_ambiguous = todo_call(
            &tools,
            &workflow,
            json!({"op":"done","task":"Write canary bytes.","phase":"Phase"}),
        );
        let still_ambiguous: Value = serde_json::from_str(&still_ambiguous.output).unwrap();
        assert_eq!(
            still_ambiguous["error"],
            json!("Ambiguous plan task; specify phase or occurrence.")
        );
        let second = todo_call(
            &tools,
            &workflow,
            json!({"op":"done","task":"Write canary bytes.","occurrence":2}),
        );
        let result: Value = serde_json::from_str(&second.output).unwrap();
        assert_eq!(result["ok"], true, "{result}");
        let change = second.todo_change.unwrap();
        assert_eq!(
            change.plan.unwrap().content.unwrap(),
            "## Phase\n- [ ] Write canary bytes.\n- [x] Write canary bytes.\n"
        );
        // Out-of-range occurrences fail without side effects.
        let over = todo_call(
            &tools,
            &workflow,
            json!({"op":"done","task":"Write canary bytes.","occurrence":3}),
        );
        let over: Value = serde_json::from_str(&over.output).unwrap();
        assert_eq!(over["ok"], false);
        assert!(over["error"].as_str().unwrap().contains("occurrence 3"));
        assert_eq!(
            std::fs::read(tools.plan_dir().join("drafts/todo-duplicate.md")).unwrap(),
            "## Phase\n- [ ] Write canary bytes.\n- [x] Write canary bytes.\n".as_bytes()
        );
        let _ = document;
    }

    // Block/unblock stay runtime-only; a finished plan is read-only and init detaches.
    {
        let dir = tempfile::tempdir().unwrap();
        let content = "## Phase\n- [ ] Write canary bytes.\n- [ ] Verify canary bytes.\n";
        let (tools, document, workflow) =
            plan_todo_fixture(&dir, "todo-blocked.md", PlanStatus::Executed, content);
        let execution = todo_call(
            &tools,
            &workflow,
            json!({"op":"block","task":"Write canary bytes.","reason":"wait for upstream"}),
        );
        let result: Value = serde_json::from_str(&execution.output).unwrap();
        assert_eq!(result["ok"], true, "{result}");
        assert!(result.get("phases").is_none());
        let change = execution.todo_change.expect("block reports a change");
        assert_eq!(
            change.phases[0].tasks[0].status,
            pp_core::todo::TodoStatus::Blocked
        );
        let plan = change.plan.expect("plan projection");
        assert_eq!(plan.revision, document.revision);
        assert!(plan.content.is_none(), "runtime-only state has no content");
        assert_eq!(
            std::fs::read(tools.plan_dir().join("drafts/todo-blocked.md")).unwrap(),
            content.as_bytes()
        );
        // Unblock clears the blocker without touching the file either.
        let unblock = todo_call(
            &tools,
            &workflow,
            json!({"op":"unblock","task":"Write canary bytes."}),
        );
        let result: Value = serde_json::from_str(&unblock.output).unwrap();
        assert_eq!(result["ok"], true);
        let change = unblock.todo_change.unwrap();
        let plan = change.plan.unwrap();
        assert_eq!(plan.revision, document.revision);
        assert!(plan.content.is_none());
        assert_eq!(
            change.phases[0].tasks[0].status,
            pp_core::todo::TodoStatus::InProgress
        );
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let content = "## Phase\n- [x] Write canary bytes.\n- [x] Verify canary bytes.\n";
        let (tools, document, workflow) =
            plan_todo_fixture(&dir, "todo-finished.md", PlanStatus::Completed, content);
        // Bound finished plan: mutations keep the historical diagnostic and
        // never touch the file.
        let done = todo_call(
            &tools,
            &workflow,
            json!({"op":"done","task":"Write canary bytes."}),
        );
        let done: Value = serde_json::from_str(&done.output).unwrap();
        assert_eq!(done["ok"], false);
        assert_eq!(
            done["error"],
            json!("Plan todos are read-only; initialize a new standalone list.")
        );
        assert_eq!(done["plan"]["readonly"], true);
        assert!(done.get("phases").is_none());
        assert!(
            done["content"]
                .as_str()
                .unwrap()
                .contains("[X] Write canary bytes.")
        );
        // View stays available against the document projection.
        let view = todo_call(&tools, &workflow, json!({"op":"view"}));
        let view: Value = serde_json::from_str(&view.output).unwrap();
        assert_eq!(view["ok"], true);
        assert_eq!(view["plan"]["readonly"], true);
        assert!(view.get("phases").is_none());
        assert!(
            view["content"]
                .as_str()
                .unwrap()
                .contains("[X] Write canary bytes.")
        );
        // Explicit init starts a standalone list: plan-less change, document
        // untouched.
        let init = todo_call(
            &tools,
            &workflow,
            json!({"op":"init","list":[{"phase":"Fresh","items":["standalone"] }]}),
        );
        let result: Value = serde_json::from_str(&init.output).unwrap();
        assert_eq!(result["ok"], true, "{result}");
        assert!(
            result.get("plan").is_none(),
            "standalone results carry no plan object"
        );
        let change = init.todo_change.expect("init reports a change");
        assert!(change.plan.is_none(), "detaching init has no plan effect");
        assert_eq!(change.phases[0].name, "Fresh");
        assert_eq!(
            std::fs::read(tools.plan_dir().join("done/todo-finished.md")).unwrap(),
            content.as_bytes()
        );
        let _ = document;
    }
}
