mod integration {
    use super::super::*;
    use pp_test_support::TestServer;
    use std::time::Duration;

    #[test]
    fn exploration_rewind_preserves_changes_steering_and_resume() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            let keepalive = std::sync::Arc::new(TestServer::start().unwrap());
            let server = keepalive.clone();
            let mut agent =
                runtime_input_agent(dir.path(), protocol, &server.addr().to_string(), "");
            let queue = InputQueue::default();
            queue.begin_run().unwrap();
            let serving = std::thread::spawn(move || {
                let receive = || {
                    server
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap()
                };
                let req = receive();
                let initial: Value = req.json().unwrap();
                tool_call_for(
                    protocol,
                    req,
                    "checkpoint",
                    r#"{"goal":"cleanup investigation"}"#,
                );
                tool_call_for(
                    protocol,
                    receive(),
                    "write",
                    r#"{"path":"changed.py","content":"temporary marker"}"#,
                );
                tool_call_for(
                    protocol,
                    receive(),
                    "rewind",
                    r#"{"report":"cleanup checked"}"#,
                );
                let last = receive();
                let body: Value = last.json().unwrap();
                final_for(protocol, last, "done", true);
                (initial, body)
            });
            let mut turns = 0;
            agent
                .run(
                    "review cleanup",
                    &CancellationToken::new(),
                    Some(&queue),
                    &mut |event| {
                        if matches!(event, AgentEvent::ModelRequestStarted) {
                            turns += 1;
                            if turns == 2 {
                                queue
                                    .enqueue(
                                        input::PendingKind::Steering,
                                        "keep public API".into(),
                                        None,
                                        false,
                                    )
                                    .unwrap();
                            }
                        }
                    },
                )
                .unwrap();
            let (initial, last) = serving.join().unwrap();
            for name in ["ast_grep", "ast_edit", "find", "checkpoint", "rewind"] {
                assert!(
                    initial["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|t| t["name"] == name || t["function"]["name"] == name),
                    "{name}"
                );
            }
            let trace = last.to_string();
            assert!(
                trace.contains("cleanup checked") && trace.contains("changed.py"),
                "{protocol}"
            );
            assert!(!trace.contains("temporary marker"));
            assert_eq!(
                user_messages(protocol, &last),
                ["review cleanup", "keep public API"]
            );
            assert_eq!(
                std::fs::read_to_string(dir.path().join("changed.py")).unwrap(),
                "temporary marker"
            );
            let id = agent.session_id().unwrap().to_string();
            drop(agent);
            let restored = persistence::load_test(
                &dir.path().join("sessions"),
                &dir.path().join("sessions/.locks"),
                Some(&id),
                true,
            )
            .unwrap();
            assert_eq!(
                restored
                    .replay
                    .iter()
                    .filter(
                        |r| matches!(r,persistence::ReplayRecord::User(s) if s=="keep public API")
                    )
                    .count(),
                1
            );
            let native = serde_json::to_string(&restored.checkpoint.session).unwrap();
            assert_eq!(native.matches("keep public API").count(), 1);
            assert!(native.contains("cleanup checked") && !native.contains("temporary marker"));
        }
    }

    #[test]
    fn exploration_mixed_batch_rejects_all_calls_before_writes() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            let keepalive = std::sync::Arc::new(TestServer::start().unwrap());
            let server = keepalive.clone();
            let mut agent =
                runtime_input_agent(dir.path(), protocol, &server.addr().to_string(), "");
            let worker = std::thread::spawn(move || {
                let receive = || {
                    server
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap()
                };
                tool_batch_for(
                    protocol,
                    receive(),
                    &[
                        ("write", r#"{"path":"marker","content":"should not run"}"#),
                        ("checkpoint", r#"{"goal":"investigate"}"#),
                    ],
                );
                let req = receive();
                let body: Value = req.json().unwrap();
                final_for(protocol, req, "done", true);
                body
            });
            agent
                .run("investigate", &CancellationToken::new(), None, &mut |_| {})
                .unwrap();
            assert_eq!(
                worker
                    .join()
                    .unwrap()
                    .to_string()
                    .matches("exclusive_batch_required")
                    .count(),
                2
            );
            assert!(!dir.path().join("marker").exists());
        }
    }
    #[test]
    fn exploration_fast_ranking_is_isolated() {
        let dir = tempfile::tempdir().unwrap();
        for path in ["a.rs", "b.rs"] {
            std::fs::write(dir.path().join(path), "fn cleanup() {}").unwrap();
        }
        let keepalive = std::sync::Arc::new(TestServer::start().unwrap());
        let server = keepalive.clone();
        let mut agent = runtime_settings_agent(
            dir.path(),
            "completion",
            &server.addr().to_string(),
            "tools:\n  find: {rerank: true}\n",
        );
        agent
            .models
            .set_role(
                ModelRole::Fast,
                Some(pp_config::config::RoleAssignment {
                    enabled: true,
                    model: "fixture/one".into(),
                    effort: agent.think_level,
                    fallback: None,
                }),
            )
            .unwrap();
        let worker = std::thread::spawn(move || {
            let receive = || {
                server
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .unwrap()
            };
            tool_call_for(
                "completion",
                receive(),
                "find",
                r#"{"query":"cleanup","paths":["a.rs","b.rs"]}"#,
            );
            let req = receive();
            let rank: Value = req.json().unwrap();
            final_for("completion", req, "[1,0]", true);
            let req = receive();
            let body: Value = req.json().unwrap();
            final_for("completion", req, "complete", true);
            (rank, body)
        });
        agent
            .run(
                "main context marker",
                &CancellationToken::new(),
                None,
                &mut |_| {},
            )
            .unwrap();
        let (rank, body) = worker.join().unwrap();
        assert!(rank["tools"].is_null() && !rank.to_string().contains("main context marker"));
        let msg = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["role"] == "tool")
            .unwrap();
        let output: Value = serde_json::from_str(msg["content"].as_str().unwrap()).unwrap();
        assert_eq!(output["ranking"], "fast", "{output}");
        assert_eq!(output["results"][0]["path"], "b.rs");
    }
}

use super::*;

#[test]
fn exploration_snapshot_survives_two_journal_compactions() {
    for protocol in ["completion", "response"] {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = runtime_input_agent(dir.path(), protocol, "127.0.0.1:1", "");
        let token = CancellationToken::new();
        seed_session(&mut agent, "original question");
        let request = |agent: &Agent, name: &str, args: Value| {
            agent.tools.execute(
                name,
                &args.to_string(),
                "cp",
                pp_tools::ToolPolicy::Execute {
                    workflow: &agent.workflow,
                },
                &token,
                &mut |_| {},
            )
        };
        let result = request(&agent, "checkpoint", json!({"goal":"inspect"}));
        let (call, output) = if protocol == "completion" {
            (
                json!({"role":"assistant","tool_calls":[{"id":"cp","type":"function","function":{"name":"checkpoint","arguments":"{}"}}]}),
                json!({"role":"tool","tool_call_id":"cp","content":result.output}),
            )
        } else {
            (
                json!({"type":"function_call","call_id":"cp","name":"checkpoint","arguments":"{}"}),
                json!({"type":"function_call_output","call_id":"cp","output":result.output}),
            )
        };
        match &mut agent.session {
            Session::Completion(req) => req.messages.extend(
                [call, output]
                    .map(|x| serde_json::from_value::<ChatCompletionRequestMessage>(x).unwrap()),
            ),
            Session::Response(req) => turn::response_input(req)
                .extend([call, output].map(|x| serde_json::from_value::<InputItem>(x).unwrap())),
        }
        agent.journal.commit((&agent.session).into()).unwrap();
        agent.commit_exploration(&token).unwrap();
        let old = agent.journal.tree().unwrap().nodes[0].id.clone();
        let metadata = Metadata {
            role_route: None,
            cwd: agent.tools.cwd(),
            model_reference: &agent.current_model.reference,
            think_level: agent.think_level,
            edit_mode: agent.tools.edit_mode(),
            tool_limits: agent.tools.limits,
            base_system: &agent.base_system,
            prompt_source: agent.prompt_source.as_ref(),
        };
        for summary in ["first compressed", "second compressed"] {
            let mut compressed = Session::new(
                "one".into(),
                agent.current_model.protocol,
                "system".into(),
                EditMode::Replace,
            );
            append_user_to(&mut compressed, summary);
            agent
                .journal
                .commit_compaction(&metadata, (&compressed).into(), &agent.workflow, &token)
                .unwrap();
            agent.session = compressed;
        }
        assert!(
            agent
                .journal
                .tree()
                .unwrap()
                .nodes
                .iter()
                .all(|n| n.id != old)
        );
        request(
            &agent,
            "rewind",
            json!({"report":"unique investigation result"}),
        );
        assert!(agent.commit_exploration(&token).unwrap());
        let tree = agent.journal.tree().unwrap();
        let prepared = agent
            .journal
            .prepare_tree(&tree.nodes[tree.leaf.unwrap()].id)
            .unwrap();
        let native = serde_json::to_string(&prepared.session).unwrap();
        assert!(
            native.contains("original question")
                && native.contains("unique investigation result")
                && !native.contains("second compressed")
        );
        let duplicate = request(&agent, "rewind", json!({"report":"again"}));
        assert_eq!(
            serde_json::from_str::<Value>(&duplicate.output).unwrap()["code"],
            "no_checkpoint"
        );
    }
}
