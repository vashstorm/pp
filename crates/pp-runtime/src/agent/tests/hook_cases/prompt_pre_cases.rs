mod integration {
    use super::super::super::*;
    use super::super::{
        assistant_arguments, developer_texts, hook_script, hook_yaml, no_more_requests,
        tool_outputs,
    };
    use pp_test_support::TestServer;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn hooks_user_prompt_submit_steering_and_plan_isolation() {
        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let script = hook_script(
                    dir.path(),
                    "deny.sh",
                    "cat > /dev/null\nprintf 'blocked by policy' >&2\nexit 2",
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &hook_yaml("UserPromptSubmit", &script),
                );
                let error = agent
                    .run("hello", &CancellationToken::new(), None, &mut |_| {})
                    .unwrap_err();
                assert!(
                    format!("{error:#}").contains("blocked by policy"),
                    "{error:#}"
                );
                assert!(
                    server
                        .recv_timeout(Duration::from_millis(150))
                        .unwrap()
                        .is_none(),
                    "a rejected prompt must not reach the provider"
                );
                // Rejecting the first input may leave a valid empty session, but must not leave a user record.
                let id = agent
                    .session_id()
                    .expect("a valid session was established before the hook")
                    .to_owned();
                drop(agent);
                let restored = persistence::load_test(
                    &dir.path().join("sessions"),
                    &dir.path().join("sessions/.locks"),
                    Some(&id),
                    true,
                )
                .unwrap();
                assert!(
                    restored
                        .replay
                        .iter()
                        .all(|record| !matches!(record, persistence::ReplayRecord::User(_)))
                );
            }
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let counted = dir.path().join("input-runs");
                let script = hook_script(
                    dir.path(),
                    "input.sh",
                    &format!(
                        r#"payload=$(cat)
echo run >> {counted}
if [[ $payload == *"steer bad"* ]]; then
  printf 'rejected by policy' >&2
  exit 2
fi
printf '{{"hookSpecificOutput":{{"hookEventName":"UserPromptSubmit","additionalContext":"input context"}}}}'"#,
                        counted = counted.display()
                    ),
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &hook_yaml("UserPromptSubmit", &script),
                );
                let queue = InputQueue::default();
                queue.begin_run().unwrap();
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let handle = std::thread::spawn(move || {
                    let mut bodies = Vec::new();
                    for text in ["first reply", "final reply"] {
                        let request = worker
                            .recv_timeout(Duration::from_secs(10))
                            .unwrap()
                            .unwrap();
                        bodies.push(request.json().unwrap());
                        final_for(&serving, request, text, true);
                    }
                    bodies
                });
                let mut enqueued = false;
                let mut accepted = Vec::new();
                let mut rejected = Vec::new();
                let outcome = agent
                    .run(
                        "initial prompt",
                        &CancellationToken::new(),
                        Some(&queue),
                        &mut |event| match event {
                            AgentEvent::ModelRequestStarted if !enqueued => {
                                enqueued = true;
                                queue
                                    .enqueue(
                                        input::PendingKind::Steering,
                                        "steer bad".into(),
                                        None,
                                        false,
                                    )
                                    .unwrap();
                                queue
                                    .enqueue(
                                        input::PendingKind::Steering,
                                        "steer good".into(),
                                        None,
                                        false,
                                    )
                                    .unwrap();
                            }
                            AgentEvent::UserInputAccepted { text, .. } => accepted.push(text),
                            AgentEvent::UserInputRejected { text, reason, .. } => {
                                rejected.push((text, reason))
                            }
                            _ => {}
                        },
                    )
                    .unwrap();
                assert_eq!(outcome, RunOutcome::Completed);
                assert_eq!(accepted, vec!["steer good".to_owned()]);
                assert_eq!(
                    rejected,
                    vec![("steer bad".to_owned(), "rejected by policy".to_owned())]
                );
                let bodies = handle.join().unwrap();
                assert_eq!(user_messages(protocol, &bodies[0]), ["initial prompt"]);
                assert_eq!(
                    user_messages(protocol, &bodies[1]),
                    ["initial prompt", "steer good"]
                );
                assert!(
                    developer_texts(protocol, &bodies[1])
                        .iter()
                        .filter(|text| text.contains("input context"))
                        .count()
                        >= 1,
                    "allowed supplementary input must carry its own context"
                );
                // Rejected items are not journaled: a restore replays only really committed input.
                let id = agent.session_id().unwrap().to_owned();
                drop(agent);
                let restored = persistence::load_test(
                    &dir.path().join("sessions"),
                    &dir.path().join("sessions/.locks"),
                    Some(&id),
                    true,
                )
                .unwrap();
                let users: Vec<String> = restored
                    .replay
                    .iter()
                    .filter_map(|record| match record {
                        persistence::ReplayRecord::User(text) => Some(text.clone()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(users, vec!["initial prompt", "steer good"]);
                drop(restored);
                // A restore replays only saved history: the script side-effect counter does not grow by reading the session.
                assert_eq!(
                    std::fs::read_to_string(&counted).unwrap().lines().count(),
                    3
                );
                let restored = persistence::load_test(
                    &dir.path().join("sessions"),
                    &dir.path().join("sessions/.locks"),
                    Some(&id),
                    true,
                )
                .unwrap();
                drop(restored);
                assert_eq!(
                    std::fs::read_to_string(&counted).unwrap().lines().count(),
                    3
                );
            }
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let script = hook_script(
                    dir.path(),
                    "boom.sh",
                    r#"payload=$(cat)
if [[ $payload == *"steer boom"* ]]; then
  exit 7
fi"#,
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &hook_yaml("UserPromptSubmit", &script),
                );
                let queue = InputQueue::default();
                queue.begin_run().unwrap();
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let handle = std::thread::spawn(move || {
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    final_for(&serving, request, "first reply", true);
                });
                let mut enqueued = false;
                let error = agent
                    .run(
                        "initial prompt",
                        &CancellationToken::new(),
                        Some(&queue),
                        &mut |event| {
                            if let AgentEvent::ModelRequestStarted = event
                                && !enqueued
                            {
                                enqueued = true;
                                queue
                                    .enqueue(
                                        input::PendingKind::Steering,
                                        "steer boom".into(),
                                        None,
                                        false,
                                    )
                                    .unwrap();
                            }
                        },
                    )
                    .unwrap_err();
                handle.join().unwrap();
                assert!(format!("{error:#}").contains("status 7"), "{error:#}");
                // A failed item stays in the queue awaiting explicit recovery; it is neither retried automatically nor lost.
                assert_eq!(queue.snapshot_since(None).unwrap().unwrap().steering(), 1);
                assert!(queue.recall(1).unwrap().is_some());
                no_more_requests(&server);
            }
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                std::fs::write(dir.path().join("exists.txt"), "REAL-CONTENT").unwrap();
                let marker = dir.path().join("ran");
                let script = hook_script(
                    dir.path(),
                    "mark.sh",
                    &format!(
                        "cat > /dev/null
echo ran >> {}",
                        marker.display()
                    ),
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &hook_yaml("PreToolUse", &script),
                );
                // Plan read-only path: even with the same hooks configured, no script may start.
                agent.workflow.mode = pp_core::plan::WorkMode::Plan;
                agent.workflow.plan = Some(pp_core::plan::PlanDocument::new().unwrap());
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let read = serde_json::json!({"path": "exists.txt"}).to_string();
                let handle = std::thread::spawn(move || {
                    let batch = vec![("read", read.as_str())];
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    tool_batch_for(&serving, request, &batch);
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    let body = request.json().unwrap();
                    final_for(&serving, request, "done", true);
                    body
                });
                agent
                    .run(
                        "inspect the tree",
                        &CancellationToken::new(),
                        None,
                        &mut |_| {},
                    )
                    .unwrap();
                let next = handle.join().unwrap();
                assert!(!marker.exists(), "Plan mode must not run hook scripts");
                let outputs = tool_outputs(protocol, &next);
                assert!(outputs[0].1.contains("REAL-CONTENT"), "{}", outputs[0].1);
            }
        }
    }

    #[test]
    fn hooks_pre_tool_use_rewrite_permission_and_human_isolation() {
        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let source = dir.path().join("second.txt");
                std::fs::write(&source, "REAL-CONTENT").unwrap();
                let written = dir.path().join("written.txt");
                // The rewrite target is a workspace-relative path: the temporary directory is spelled /var on macOS, while the save
                // layer canonicalizes it to /private/var, so an absolute path would be misjudged as outside the workspace.
                let read_script = hook_script(
                    dir.path(),
                    "read-rewrite.sh",
                    "cat > /dev/null\nprintf '{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"updatedInput\":{\"path\":\"second.txt\"}}}'",
                );
                let write_script = hook_script(
                    dir.path(),
                    "write-rewrite.sh",
                    "cat > /dev/null\nprintf '{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"updatedInput\":{\"path\":\"written.txt\",\"content\":\"rewritten\"}}}'",
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &format!(
                        "PreToolUse:\n  - matcher: read\n    hooks:\n      - type: command\n        command: '{read_script}'\n  - matcher: write\n    hooks:\n      - type: command\n        command: '{write_script}'\n"
                    ),
                );
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let read = serde_json::json!({"path": "first.txt"}).to_string();
                let write =
                    serde_json::json!({"path": "target.txt", "content": "original"}).to_string();
                let handle = std::thread::spawn(move || {
                    let batch = vec![("read", read.as_str()), ("write", write.as_str())];
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    tool_batch_for(&serving, request, &batch);
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    let body = request.json().unwrap();
                    final_for(&serving, request, "done", true);
                    body
                });
                let mut started_arguments = Vec::new();
                agent
                    .run(
                        "touch two files",
                        &CancellationToken::new(),
                        None,
                        &mut |event| {
                            if let AgentEvent::ToolStarted { arguments, .. } = event {
                                started_arguments.push(arguments);
                            }
                        },
                    )
                    .unwrap();
                let next = handle.join().unwrap();
                // Only the rewritten target changes.
                assert!(!dir.path().join("target.txt").exists());
                assert!(!dir.path().join("first.txt").exists());
                assert_eq!(std::fs::read_to_string(&written).unwrap(), "rewritten");
                assert_eq!(started_arguments.len(), 2);
                assert!(
                    started_arguments[0].contains("second.txt"),
                    "{}",
                    started_arguments[0]
                );
                assert!(
                    started_arguments[1].contains("written.txt"),
                    "{}",
                    started_arguments[1]
                );
                // The model result comes from the rewritten call: it reads the real content and reports the write as successful.
                let outputs = tool_outputs(protocol, &next);
                assert_eq!(outputs[0].0, "call-1");
                assert!(outputs[0].1.contains("REAL-CONTENT"), "{}", outputs[0].1);
                assert!(outputs[1].1.contains("\"ok\":true"), "{}", outputs[1].1);
                // The native assistant call stores the same effective arguments.
                let calls = assistant_arguments(protocol, &next);
                assert_eq!(calls[0].0, "read");
                assert!(calls[0].1.contains("second.txt"), "{}", calls[0].1);
                assert_eq!(calls[1].0, "write");
                assert!(calls[1].1.contains("written.txt"), "{}", calls[1].1);
            }
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                std::fs::create_dir_all(dir.path().join("sub")).unwrap();
                std::fs::write(dir.path().join("sub/AGENTS.md"), "sub rules").unwrap();
                let target = dir.path().join("sub/blocked.txt");
                // The rewrite target is a workspace-relative path and is unaffected by the temporary directory's symlink spelling.
                let script = hook_script(
                    dir.path(),
                    "rewrite.sh",
                    "cat > /dev/null\nprintf '{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"updatedInput\":{\"path\":\"sub/blocked.txt\",\"content\":\"x\"}}}'",
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &hook_yaml("PreToolUse", &script),
                );
                // The top-level rule was not sent with the request, and `sub`'s rule certainly did not enter the request snapshot.
                agent.tools.reset_project_instructions([]);
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let arguments =
                    serde_json::json!({"path": "plain.txt", "content": "x"}).to_string();
                let handle = std::thread::spawn(move || {
                    let batch = vec![("write", arguments.as_str())];
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    tool_batch_for(&serving, request, &batch);
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    let body = request.json().unwrap();
                    final_for(&serving, request, "done", true);
                    body
                });
                agent
                    .run("write a file", &CancellationToken::new(), None, &mut |_| {})
                    .unwrap();
                let next = handle.join().unwrap();
                assert!(
                    !target.exists(),
                    "the rewritten target must also pass the rule gate"
                );
                let outputs = tool_outputs(protocol, &next);
                assert!(outputs[0].1.contains("AGENTS.md"), "{}", outputs[0].1);
                assert!(outputs[0].1.contains("Not executed"), "{}", outputs[0].1);
                assert!(!dir.path().join("plain.txt").exists());
            }
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let script = hook_script(
                    dir.path(),
                    "deny.sh",
                    "cat > /dev/null\nprintf '{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"deny\",\"permissionDecisionReason\":\"policy says no\"}}'",
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &hook_yaml("PreToolUse", &script),
                );
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let arguments =
                    serde_json::json!({"path": "denied.txt", "content": "x"}).to_string();
                let handle = std::thread::spawn(move || {
                    let batch = vec![("write", arguments.as_str())];
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    tool_batch_for(&serving, request, &batch);
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    let body = request.json().unwrap();
                    final_for(&serving, request, "done", true);
                    body
                });
                agent
                    .run("write", &CancellationToken::new(), None, &mut |_| {})
                    .unwrap();
                let next = handle.join().unwrap();
                assert!(!dir.path().join("denied.txt").exists());
                let outputs = tool_outputs(protocol, &next);
                assert!(outputs[0].1.contains("policy says no"), "{}", outputs[0].1);
                assert!(outputs[0].1.contains("\"ok\":false"), "{}", outputs[0].1);
            }
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let script = hook_script(
                    dir.path(),
                    "allow.sh",
                    "cat > /dev/null\nprintf '{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"allow\"}}'",
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    "",
                    Some(&hook_yaml("PreToolUse", &script)),
                );
                agent
                    .permission_gate()
                    .select(Some(pp_config::config::PermissionMode::Manual))
                    .unwrap();
                agent.set_permission_handler(Box::new(|_request, _cancellation| {
                    Ok(pp_tools::permission::PermissionDecision::Deny)
                }));
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let handle = std::thread::spawn(move || {
                    let batch = vec![("bash", r#"{"command":"true"}"#)];
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    tool_batch_for(&serving, request, &batch);
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    let body = request.json().unwrap();
                    final_for(&serving, request, "done", true);
                    body
                });
                agent
                    .run(
                        "run a command",
                        &CancellationToken::new(),
                        None,
                        &mut |_| {},
                    )
                    .unwrap();
                let next = handle.join().unwrap();
                let outputs = tool_outputs(protocol, &next);
                assert!(
                    outputs[0].1.contains("denied by the user"),
                    "{}",
                    outputs[0].1
                );
            }
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let script = hook_script(
                    dir.path(),
                    "ask.sh",
                    "cat > /dev/null\nprintf '{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"ask\",\"permissionDecisionReason\":\"confirm this write\"}}'",
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &hook_yaml("PreToolUse", &script),
                );
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let arguments =
                    serde_json::json!({"path": "asked.txt", "content": "x"}).to_string();
                let handle = std::thread::spawn(move || {
                    let batch = vec![("write", arguments.as_str())];
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    tool_batch_for(&serving, request, &batch);
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    let body = request.json().unwrap();
                    final_for(&serving, request, "done", true);
                    body
                });
                agent
                    .run("write", &CancellationToken::new(), None, &mut |_| {})
                    .unwrap();
                let next = handle.join().unwrap();
                assert!(!dir.path().join("asked.txt").exists());
                let outputs = tool_outputs(protocol, &next);
                assert!(
                    outputs[0].1.contains("no interactive UI"),
                    "{}",
                    outputs[0].1
                );
            }
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                std::fs::write(dir.path().join("exists.txt"), "REAL-CONTENT").unwrap();
                let script = hook_script(
                    dir.path(),
                    "context.sh",
                    "cat > /dev/null\nprintf '{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"additionalContext\":\"ONLY-ONCE-CONTEXT\"}}'",
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &hook_yaml("PreToolUse", &script),
                );
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let read = serde_json::json!({"path": "exists.txt"}).to_string();
                let handle = std::thread::spawn(move || {
                    let batch = vec![("read", read.as_str())];
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    tool_batch_for(&serving, request, &batch);
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    let body = request.json().unwrap();
                    final_for(&serving, request, "done", true);
                    body
                });
                agent
                    .run("read", &CancellationToken::new(), None, &mut |_| {})
                    .unwrap();
                let next = handle.join().unwrap();
                let developer = developer_texts(protocol, &next).join("\n");
                assert_eq!(
                    developer.matches("ONLY-ONCE-CONTEXT").count(),
                    1,
                    "pre-hook context may enter history only once: {developer}"
                );
            }
        }

        {
            let dir = tempfile::tempdir().unwrap();
            let marker = dir.path().join("ran");
            let script = hook_script(
                dir.path(),
                "mark.sh",
                &format!("cat > /dev/null\necho ran >> {}", marker.display()),
            );
            // Third-party project config files are not a source: pp reads only its own hooks.yml and .pp/hooks.yml.
            std::fs::create_dir_all(dir.path().join(".other-tool")).unwrap();
            std::fs::write(
                dir.path().join(".other-tool/settings.json"),
                serde_json::json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": script}]}]}})
                    .to_string(),
            )
            .unwrap();
            let mut agent = runtime_input_agent(
                dir.path(),
                "completion",
                "127.0.0.1:1",
                &hook_yaml("PreToolUse", &script),
            );
            agent
                .run_shell("true", "shell-1", &CancellationToken::new(), &mut |_| {})
                .unwrap();
            assert!(
                !marker.exists(),
                "neither the manual shell nor the foreign config may start scripts"
            );
        }
    }
}
