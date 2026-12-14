mod integration {
    use super::super::*;
    use pp_test_support::TestServer;
    use std::sync::Arc;

    #[test]
    fn plan_submit_seals_batch_without_another_model_request() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            let server = Arc::new(TestServer::start().unwrap());
            let mut agent =
                runtime_input_agent(dir.path(), protocol, &server.addr().to_string(), "");
            agent.workflow.mode = pp_core::plan::WorkMode::Plan;
            agent.workflow.plan = Some(pp_core::plan::PlanDocument::new().unwrap());
            agent
                .session
                .set_tools(agent.tools.all_definitions(agent.workflow.mode));
            let content = "# Create hello\n\n- [ ] Create hello.txt and read back hello.\n";
            let draft_path = agent
                .tools
                .plan_dir()
                .join("drafts/create-canary.md")
                .display()
                .to_string();
            let draft_path_worker = draft_path.clone();
            let serving = protocol.to_owned();
            let worker = Arc::clone(&server);
            let handle = std::thread::spawn(move || {
                let request = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let _: Value = request.json().unwrap();
                tool_call_for(
                    &serving,
                    request,
                    "write",
                    &json!({"path":draft_path_worker,"content":content}).to_string(),
                );
                let request = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let _: Value = request.json().unwrap();
                let calls = [
                    ("submit", "plan_submit", json!({})),
                    ("shell", "bash", json!({"command":"touch forbidden"})),
                    (
                        "rewrite",
                        "write",
                        json!({"path":draft_path_worker,"content":"- [ ] wrong"}),
                    ),
                ];
                if serving == "completion" {
                    let calls: Vec<_> = calls.into_iter().enumerate().map(|(index,(id,name,args))| json!({"id":id,"type":"function","index":index,"function":{"name":name,"arguments":args.to_string()}})).collect();
                    completion_stream(
                        request,
                        json!({"role":"assistant","content":null,"tool_calls":calls}),
                        "tool_calls",
                    );
                } else {
                    let calls: Vec<_> = calls.into_iter().map(|(id,name,args)| json!({"type":"function_call","id":format!("fc-{id}"),"call_id":id,"name":name,"arguments":args.to_string(),"status":"completed"})).collect();
                    response_stream(request, &calls, true);
                }
            });
            let queue = InputQueue::default();
            queue.begin_run().unwrap();
            let mut results = Vec::new();
            let outcome = agent
                .run(
                    "Plan hello",
                    &CancellationToken::new(),
                    Some(&queue),
                    &mut |event| {
                        if let AgentEvent::ToolFinished { id, result } = event {
                            results.push((id, result));
                        }
                    },
                )
                .unwrap();
            handle.join().unwrap();
            assert_eq!(outcome, RunOutcome::AwaitingPlanReview);
            assert!(server.try_recv().unwrap().is_none());
            assert_eq!(results.len(), 4);
            assert_eq!(results[1].0, "submit");
            assert_eq!(results[1].1["ok"], true);
            for (id, result) in &results[2..] {
                assert!(matches!(id.as_str(), "shell" | "rewrite"));
                assert_eq!(result["error"], "Not executed: plan submitted for review.");
            }
            let plan = agent.workflow.plan.as_ref().unwrap();
            assert!(plan.is_saved());
            assert_eq!(plan.status, pp_core::plan::PlanStatus::Ready);
            assert_eq!(plan.file_name.as_deref(), Some("create-canary.md"));
            assert_eq!(
                std::fs::read_to_string(plan.path_in(agent.tools.plan_dir()).unwrap()).unwrap(),
                content
            );
            assert!(
                agent
                    .tools
                    .plan_dir()
                    .join("drafts/create-canary.md")
                    .exists()
            );
            assert!(!dir.path().join(".pp/drafts").exists());
            assert!(!dir.path().join("forbidden").exists());
            let saved: Value = serde_json::to_value(&agent.session).unwrap();
            let history = &saved["request"][if protocol == "completion" {
                "messages"
            } else {
                "input"
            }];
            let outputs = history
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["role"] == "tool" || item["type"] == "function_call_output")
                .count();
            assert_eq!(outputs, 4);
            let id = agent.session_id().unwrap().to_owned();
            let expected = agent.workflow.clone();
            drop(agent);
            let restored = persistence::load_test(
                &dir.path().join("sessions"),
                &dir.path().join("sessions/.locks"),
                Some(&id),
                true,
            )
            .unwrap();
            assert_eq!(restored.checkpoint.workflow, expected);
            assert!(server.try_recv().unwrap().is_none());
        }
    }

    #[test]
    fn prepare_plan_task_allocates_only_on_first_non_blank_task() {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = runtime_input_agent(dir.path(), "completion", "127.0.0.1:1", "");
        seed_session(&mut agent, EXPLORATION);
        agent.workflow.mode = pp_core::plan::WorkMode::Plan;
        // An empty task while idle (the continue/steering boundary) allocates no document.
        agent.prepare_plan_task("").unwrap();
        assert!(agent.workflow.plan.is_none());
        // The first non-blank task creates the binding and records the origin.
        agent.prepare_plan_task("Research the toggle flow").unwrap();
        let plan = agent.workflow.plan.as_ref().unwrap();
        assert!(!plan.is_saved());
        assert_eq!(plan.origin_prompt, "Research the toggle flow");
        // Later empty tasks keep the current binding, creating nothing and never resetting the origin.
        agent.prepare_plan_task("").unwrap();
        assert_eq!(
            agent.workflow.plan.as_ref().unwrap().origin_prompt,
            "Research the toggle flow"
        );
    }

    #[test]
    fn plan_protocols_deny_side_effects_and_continue_reading() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("canary"), "original\n").unwrap();
            let server = Arc::new(TestServer::start().unwrap());
            let mut agent =
                runtime_input_agent(dir.path(), protocol, &server.addr().to_string(), "");
            let mut document = pp_core::plan::PlanDocument::new().unwrap();
            document.origin_prompt = "Research canary".into();
            agent.workflow.mode = pp_core::plan::WorkMode::Plan;
            agent.workflow.plan = Some(document);
            agent
                .session
                .set_tools(agent.tools.all_definitions(agent.workflow.mode));
            let serving = protocol.to_owned();
            let worker = Arc::clone(&server);
            let handle = std::thread::spawn(move || {
                for (name, args) in [
                    ("write", json!({"path":"canary","content":"changed"})),
                    (
                        "edit",
                        json!({"path":"canary","edits":[{"oldText":"original","newText":"changed"}]}),
                    ),
                    ("bash", json!({"command":"touch marker"})),
                    (
                        "bash",
                        json!({"command":"touch marker","mode":"background"}),
                    ),
                    ("bash_task", json!({"task_id":"unknown","action":"status"})),
                    ("plan_search", json!({"query":"original","path":"canary"})),
                    ("find", json!({"args":[".","-exec","touch","marker",";"]})),
                    ("mcp__unseen__write", json!({})),
                    ("read", json!({"path":"canary"})),
                ] {
                    let request = worker
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap()
                        .unwrap();
                    let _: Value = request.json().unwrap();
                    tool_call_for(&serving, request, name, &args.to_string());
                }
                let request = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                final_for(&serving, request, "Read-only research completed", true);
            });
            let mut results = Vec::new();
            let result = agent.run(
                "Research canary",
                &CancellationToken::new(),
                None,
                &mut |event| {
                    if let AgentEvent::ToolFinished { result, .. } = event {
                        results.push(result);
                    }
                },
            );
            assert_eq!(result.unwrap(), RunOutcome::Completed);
            handle.join().unwrap();
            assert_eq!(results.len(), 9);
            for result in &results[..8] {
                assert_eq!(
                    *result,
                    json!({"ok":false,"error":"Tool is not available in Plan mode."})
                );
            }
            assert_eq!(results[8]["content"], "original\n");
            assert_eq!(
                std::fs::read(dir.path().join("canary")).unwrap(),
                b"original\n"
            );
            assert!(!dir.path().join("marker").exists());
        }
    }

    #[test]
    fn cli_sandbox_override_survives_enter_and_leave_plan() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(TestServer::start().unwrap());
        let mut agent =
            runtime_input_agent(dir.path(), "completion", &server.addr().to_string(), "");
        let shared = pp_sandbox::SharedSandbox::default();
        let sbx = shared.get_or_init_with_override(
            &pp_config::config::SandboxSettings {
                mode: pp_config::config::SandboxMode::Off,
                ..Default::default()
            },
            dir.path(),
            Some(pp_config::config::SandboxMode::ReadOnly),
        );
        agent.tools.set_sandbox(sbx);
        agent.tools.permission = pp_permission::Gate::for_process(
            &dir.path().join(".pp/agent"),
            Some(pp_config::config::PermissionMode::FullAccess),
            true,
        );
        assert_eq!(
            agent.tools.sandbox_status().effective,
            pp_sandbox::EffectiveMode::ReadOnly
        );

        agent.enter_plan(&CancellationToken::new()).unwrap();
        assert_eq!(
            agent.tools.sandbox_status().effective,
            pp_sandbox::EffectiveMode::ReadOnly
        );

        agent
            .leave_plan_to_permission(
                &CancellationToken::new(),
                None,
                Some(pp_config::config::PermissionMode::FullAccess),
            )
            .unwrap();
        assert_eq!(
            agent.tools.sandbox_status().effective,
            pp_sandbox::EffectiveMode::ReadOnly
        );
    }
}
