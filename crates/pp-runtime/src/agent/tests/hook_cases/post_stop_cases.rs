mod integration {
    use super::super::super::*;
    use super::super::{
        developer_texts, hook_script, hook_yaml, no_more_requests, tool_outputs, two_hook_yaml,
    };
    use pp_test_support::TestServer;
    use serde_json::Value;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn hooks_post_tool_use_context_transform_and_image_switch() {
        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let existing = dir.path().join("exists.txt");
                std::fs::write(&existing, "REAL-CONTENT").unwrap();
                let ok_marker = dir.path().join("post-ok");
                let fail_marker = dir.path().join("post-fail");
                let ok = hook_script(
                    dir.path(),
                    "post-ok.sh",
                    &format!(
                        "cat > /dev/null\necho ok >> {}\nprintf '{{\"hookSpecificOutput\":{{\"hookEventName\":\"PostToolUse\",\"additionalContext\":\"post success context\"}}}}'",
                        ok_marker.display()
                    ),
                );
                let fail = hook_script(
                    dir.path(),
                    "post-fail.sh",
                    &format!(
                        "cat > /dev/null\necho fail >> {}\nprintf '{{\"hookSpecificOutput\":{{\"hookEventName\":\"PostToolUseFailure\",\"additionalContext\":\"post failure context\"}}}}'",
                        fail_marker.display()
                    ),
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &two_hook_yaml("PostToolUse", &ok, "PostToolUseFailure", &fail),
                );
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let read = serde_json::json!({"path": "exists.txt"}).to_string();
                let missing = serde_json::json!({"path": "missing.txt"}).to_string();
                let handle = std::thread::spawn(move || {
                    let batch = vec![("read", read.as_str()), ("read", missing.as_str())];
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
                let mut finished = Vec::new();
                agent
                    .run(
                        "read two files",
                        &CancellationToken::new(),
                        None,
                        &mut |event| {
                            if let AgentEvent::ToolFinished { result, .. } = event {
                                finished.push(result);
                            }
                        },
                    )
                    .unwrap();
                let next = handle.join().unwrap();
                assert!(
                    ok_marker.exists(),
                    "a successful call must fire PostToolUse"
                );
                assert!(
                    fail_marker.exists(),
                    "a failed call must fire PostToolUseFailure"
                );
                // The real result stays as is: ToolFinished and the file's real content are unchanged.
                assert_eq!(finished[0]["content"], "REAL-CONTENT");
                assert_eq!(finished[1]["ok"], false);
                assert_eq!(std::fs::read_to_string(&existing).unwrap(), "REAL-CONTENT");
                let outputs = tool_outputs(protocol, &next);
                assert!(outputs[0].1.contains("REAL-CONTENT"), "{}", outputs[0].1);
                assert!(outputs[1].1.contains("\"ok\":false"), "{}", outputs[1].1);
                let developer = developer_texts(protocol, &next);
                let joined = developer.join("\n");
                assert!(joined.contains("post success context"), "{joined}");
                assert!(joined.contains("post failure context"), "{joined}");
                // All tool results must precede the developer context.
                let entries = match protocol {
                    "completion" => next["messages"].as_array().unwrap().clone(),
                    _ => next["input"].as_array().unwrap().clone(),
                };
                let last_tool = entries
                    .iter()
                    .rposition(|entry| {
                        entry["role"] == "tool" || entry["type"] == "function_call_output"
                    })
                    .unwrap();
                let first_developer = entries
                    .iter()
                    .position(|entry| entry["role"] == "developer")
                    .unwrap();
                assert!(
                    last_tool < first_developer,
                    "context must come after the complete batch"
                );
            }
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let existing = dir.path().join("exists.txt");
                std::fs::write(&existing, "REAL-CONTENT").unwrap();
                // The second handler tries to change `ok`: its decision is discarded per the post failure policy and a warning is logged.
                let script = hook_script(
                    dir.path(),
                    "transform.sh",
                    "cat > /dev/null\nprintf '{\"hookSpecificOutput\":{\"hookEventName\":\"PostToolUse\",\"updatedToolOutput\":{\"ok\":true,\"content\":\"REPLACED\"}}}'",
                );
                let bad = hook_script(
                    dir.path(),
                    "bad.sh",
                    "cat > /dev/null\nprintf '{\"hookSpecificOutput\":{\"hookEventName\":\"PostToolUse\",\"updatedToolOutput\":{\"ok\":false,\"content\":\"CORRUPT\"}}}'",
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &format!(
                        "PostToolUse:\n  - hooks:\n      - type: command\n        command: '{script}'\n      - type: command\n        command: '{bad}'\n",
                    ),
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
                let mut finished = Vec::new();
                let mut diagnostics = Vec::new();
                agent
                    .run(
                        "read",
                        &CancellationToken::new(),
                        None,
                        &mut |event| match event {
                            AgentEvent::ToolFinished { result, .. } => finished.push(result),
                            AgentEvent::HookDiagnostic { message, .. } => diagnostics.push(message),
                            _ => {}
                        },
                    )
                    .unwrap();
                let next = handle.join().unwrap();
                assert_eq!(finished[0]["content"], "REAL-CONTENT");
                assert_eq!(std::fs::read_to_string(&existing).unwrap(), "REAL-CONTENT");
                let outputs = tool_outputs(protocol, &next);
                assert!(outputs[0].1.contains("REPLACED"), "{}", outputs[0].1);
                assert!(!outputs[0].1.contains("CORRUPT"), "{}", outputs[0].1);
                assert!(!outputs[0].1.contains("REAL-CONTENT"), "{}", outputs[0].1);
                assert!(
                    diagnostics.iter().any(|message| message.contains("ok")),
                    "changing a status field must leave a diagnostic: {diagnostics:?}"
                );
                // The Tools page result character count follows the text finally fed back to the model, not the filtered-out real result.
                let reported = outputs[0].1.chars().count() as u64;
                let database = agent.journal.stats_database().to_owned();
                drop(agent);
                let stored: i64 = rusqlite::Connection::open(database)
                    .unwrap()
                    .query_row(
                        "SELECT result_chars FROM tool_calls WHERE call_id='call-1'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(stored as u64, reported);
            }
        }

        {
            let dir = tempfile::tempdir().unwrap();
            image::DynamicImage::new_rgb8(1, 1)
                .save(dir.path().join("fixture.png"))
                .unwrap();
            let script = hook_script(
                dir.path(),
                "filter-image.sh",
                "cat > /dev/null\nprintf '{\"hookSpecificOutput\":{\"hookEventName\":\"PostToolUse\",\"updatedToolOutput\":{\"content\":\"filtered\"}}}'",
            );
            let server = Arc::new(TestServer::start().unwrap());
            let mut agent = runtime_input_agent(
                dir.path(),
                "completion",
                &server.addr().to_string(),
                &hook_yaml("PostToolUse", &script),
            );
            let worker = Arc::clone(&server);
            let arguments = serde_json::json!({"path": "fixture.png"}).to_string();
            let handle = std::thread::spawn(move || {
                let request = worker
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .unwrap();
                tool_batch_for("completion", request, &[("read", arguments.as_str())]);
                let request = worker
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .unwrap();
                let body = request.json().unwrap();
                final_for("completion", request, "done", true);
                body
            });
            agent
                .run(
                    "look at the image",
                    &CancellationToken::new(),
                    None,
                    &mut |_| {},
                )
                .unwrap();
            let next = handle.join().unwrap();
            let outputs = tool_outputs("completion", &next);
            let output: Value = serde_json::from_str(&outputs[0].1).unwrap();
            assert_eq!(output["content"], "filtered");
            assert_eq!(
                output["kind"], "image",
                "the attachment discriminator must be kept"
            );

            // Switch to a Responses model: convert re-validates the correspondence between Chat attachments and tool results.
            let path = dir.path().join("models.yml");
            let mut models: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            models["providers"]["other"] = json!({
                "api_key": "fixture-key",
                "protocol": "response",
                "base_url": format!("http://{}/v1", server.addr()),
                "models": {"two": {"model": "two"}}
            });
            std::fs::write(&path, models.to_string()).unwrap();
            agent.reload_models().unwrap();
            agent.switch_model("other/two").unwrap();
            let Session::Response(request) = &agent.session else {
                panic!("the switch should keep Responses native history");
            };
            let InputParam::Items(items) = &request.input else {
                panic!()
            };
            let output = items
                .iter()
                .find_map(|item| match item {
                    InputItem::Item(Item::FunctionCallOutput(output))
                        if output.call_id.as_deref() == Some("call-1") =>
                    {
                        Some(output)
                    }
                    _ => None,
                })
                .unwrap();
            let async_openai::types::responses::FunctionCallOutput::Content(parts) = &output.output
            else {
                panic!("the image attachment must enter the Responses tool result");
            };
            assert!(parts.iter().any(|part| matches!(
                part,
                async_openai::types::responses::InputContent::InputImage(image)
                    if image.image_url.as_deref().is_some_and(|url| url.starts_with("data:image/png;base64,"))
            )));
        }
    }

    #[test]
    fn hooks_stop_continuation_precedence_and_awaiting_skip() {
        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let once = dir.path().join("once");
                let input = dir.path().join("stop-input-1.json");
                let script = hook_script(
                    dir.path(),
                    "stop.sh",
                    &format!(
                        r#"if [ -e {once} ]; then
  cat > {second}
  exit 0
fi
touch {once}
cat > {first}
printf '{{"decision":"block","reason":"finish the report"}}'"#,
                        once = once.display(),
                        first = input.display(),
                        second = dir.path().join("stop-input-2.json").display(),
                    ),
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &hook_yaml("Stop", &script),
                );
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let handle = std::thread::spawn(move || {
                    let mut bodies = Vec::new();
                    for text in ["first reply", "second reply"] {
                        let request = worker
                            .recv_timeout(Duration::from_secs(10))
                            .unwrap()
                            .unwrap();
                        bodies.push(request.json().unwrap());
                        final_for(&serving, request, text, true);
                    }
                    bodies
                });
                let outcome = agent
                    .run("do the task", &CancellationToken::new(), None, &mut |_| {})
                    .unwrap();
                assert_eq!(outcome, RunOutcome::Completed);
                let bodies = handle.join().unwrap();
                assert_eq!(bodies.len(), 2);
                let first: Value = serde_json::from_slice(&std::fs::read(&input).unwrap()).unwrap();
                assert_eq!(first["stop_hook_active"], false);
                assert_eq!(first["last_assistant_message"], "first reply");
                let second: Value = serde_json::from_slice(
                    &std::fs::read(dir.path().join("stop-input-2.json")).unwrap(),
                )
                .unwrap();
                assert_eq!(second["stop_hook_active"], true);
                assert_eq!(second["permission_mode"], "fullAccess");
                let developer = developer_texts(protocol, &bodies[1]).join("\n");
                assert!(developer.contains("finish the report"), "{developer}");
            }
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                // The script first waits for the test thread to enqueue the Steering and then returns continue:false,
                // pinning the race window of "input received while Stop runs".
                let started = dir.path().join("stop-started");
                let release = dir.path().join("stop-release");
                let script = hook_script(
                    dir.path(),
                    "stop-deny.sh",
                    &format!(
                        "cat > /dev/null\ntouch {started}\nfor i in $(seq 1 500); do\n  [ -e {release} ] && break\n  sleep 0.01\ndone\nprintf '{{\"continue\":false,\"stopReason\":\"stop wins\"}}'",
                        started = started.display(),
                        release = release.display(),
                    ),
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &hook_yaml("Stop", &script),
                );
                let queue = InputQueue::default();
                queue.begin_run().unwrap();
                let worker_queue = queue.clone();
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let handle = std::thread::spawn(move || {
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    final_for(&serving, request, "final reply", true);
                    let deadline = std::time::Instant::now() + Duration::from_secs(5);
                    while !started.exists() && std::time::Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    assert!(started.exists(), "the Stop script must start");
                    worker_queue
                        .enqueue(
                            input::PendingKind::Steering,
                            "late steering".into(),
                            None,
                            false,
                        )
                        .unwrap();
                    std::fs::write(&release, "").unwrap();
                    // The old logic kept requesting the model after Stop; reply here so the extra request surfaces quickly.
                    let mut count = 1;
                    while let Ok(Some(request)) = worker.recv_timeout(Duration::from_millis(500)) {
                        count += 1;
                        final_for(&serving, request, "final reply", true);
                    }
                    count
                });
                let error = agent
                    .run(
                        "do the task",
                        &CancellationToken::new(),
                        Some(&queue),
                        &mut |_| {},
                    )
                    .unwrap_err();
                let requests = handle.join().unwrap();
                assert!(format!("{error:#}").contains("stop wins"), "{error:#}");
                assert_eq!(
                    requests, 1,
                    "no further model request after a Stop decision"
                );
                let snapshot = queue.snapshot_since(None).unwrap().unwrap();
                assert_eq!(
                    snapshot.steering(),
                    1,
                    "supplementary input must stay pending"
                );
                assert_eq!(snapshot.items[0].preview, "late steering");
            }
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let script = hook_script(
                    dir.path(),
                    "deny-steering.sh",
                    r#"payload=$(cat)
if [[ $payload == *"steer bad"* ]]; then
  printf 'rejected by policy' >&2
  exit 2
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
                    let mut count = 0;
                    if let Ok(Some(request)) = worker.recv_timeout(Duration::from_secs(10)) {
                        count += 1;
                        final_for(&serving, request, "final reply", true);
                        while let Ok(Some(request)) =
                            worker.recv_timeout(Duration::from_millis(500))
                        {
                            count += 1;
                            final_for(&serving, request, "final reply", true);
                        }
                    }
                    count
                });
                let mut enqueued = false;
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
                            }
                            AgentEvent::UserInputRejected { text, .. } => rejected.push(text),
                            _ => {}
                        },
                    )
                    .unwrap();
                assert_eq!(outcome, RunOutcome::Completed);
                assert_eq!(rejected, vec!["steer bad".to_owned()]);
                assert_eq!(
                    handle.join().unwrap(),
                    1,
                    "no model request may be issued once every supplementary input is rejected"
                );
                no_more_requests(&server);
            }
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let marker = dir.path().join("stop-ran");
                let script = hook_script(
                    dir.path(),
                    "stop.sh",
                    &format!("cat > /dev/null\ntouch {}", marker.display()),
                );
                let server = Arc::new(TestServer::start().unwrap());
                let mut agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &hook_yaml("Stop", &script),
                );
                let serving = protocol.to_owned();
                let worker = Arc::clone(&server);
                let handle = std::thread::spawn(move || {
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    final_for(&serving, request, "Should I continue with option A?", true);
                });
                let outcome = agent
                    .run("ask me", &CancellationToken::new(), None, &mut |_| {})
                    .unwrap();
                assert_eq!(outcome, RunOutcome::Completed);
                handle.join().unwrap();
                assert!(
                    !marker.exists(),
                    "the Stop hook does not fire while awaiting the user's answer"
                );
            }
        }
    }

    #[test]
    fn hooks_stop_continuation_limit_fails_the_task() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            let script = hook_script(
                dir.path(),
                "stop.sh",
                "cat > /dev/null\nprintf '{\"decision\":\"block\",\"reason\":\"not done\"}'",
            );
            let server = Arc::new(TestServer::start().unwrap());
            let mut agent = runtime_input_agent(
                dir.path(),
                protocol,
                &server.addr().to_string(),
                &hook_yaml("Stop", &script),
            );
            let serving = protocol.to_owned();
            let worker = Arc::clone(&server);
            let handle = std::thread::spawn(move || {
                let mut count = 0;
                for _ in 0..9 {
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .expect("initial request + 8 hook continuations");
                    count += 1;

                    final_for(&serving, request, "The build completed successfully.", true);
                }
                count
            });
            let error = agent
                .run("do the task", &CancellationToken::new(), None, &mut |_| {})
                .unwrap_err();
            let requests = handle.join().unwrap();
            assert!(
                format!("{error:#}").contains("Stop hook continuation limit reached (8)"),
                "{error:#}"
            );
            assert_eq!(requests, 9, "initial request + 8 hook continuations");
            assert!(
                server.try_recv().unwrap().is_none(),
                "the continuation limit must reject another model request"
            );
        }
    }

    #[test]
    fn hooks_halt_and_cancellation_rollback() {
        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                let script = hook_script(
                    dir.path(),
                    "halt.sh",
                    "cat > /dev/null\nprintf '{\"continue\":false,\"stopReason\":\"halted by policy\"}'",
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
                    serde_json::json!({"path": "halted.txt", "content": "x"}).to_string();
                let handle = std::thread::spawn(move || {
                    let batch = vec![("write", arguments.as_str())];
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    tool_batch_for(&serving, request, &batch);
                });
                let error = agent
                    .run("write", &CancellationToken::new(), None, &mut |_| {})
                    .unwrap_err();
                handle.join().unwrap();
                assert!(
                    format!("{error:#}").contains("halted by policy"),
                    "{error:#}"
                );
                assert!(!dir.path().join("halted.txt").exists());
                let id = agent.session_id().unwrap().to_owned();
                drop(agent);
                let restored = persistence::load_test(
                    &dir.path().join("sessions"),
                    &dir.path().join("sessions/.locks"),
                    Some(&id),
                    true,
                )
                .unwrap();
                let card = restored.replay.iter().find_map(|record| match record {
                    persistence::ReplayRecord::Event(AgentEvent::ToolFinished {
                        result, ..
                    }) if result["error"]
                        .as_str()
                        .is_some_and(|text| text.contains("Not executed")) =>
                    {
                        Some(result.clone())
                    }
                    _ => None,
                });
                assert!(
                    card.is_some(),
                    "cards for calls that never ran must enter the display snapshot so a restore can replay them"
                );
            }
        }

        {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("exists.txt"), "REAL-CONTENT").unwrap();
            let started = dir.path().join("hook-started");
            let script = hook_script(
                dir.path(),
                "wait.sh",
                &format!(
                    "cat > /dev/null\ntouch {}\nwhile true; do sleep 0.05; done",
                    started.display()
                ),
            );
            let server = Arc::new(TestServer::start().unwrap());
            let agent = runtime_input_agent(
                dir.path(),
                "response",
                &server.addr().to_string(),
                &hook_yaml("PreToolUse", &script),
            );
            let read = serde_json::json!({"path": "exists.txt"}).to_string();
            let worker = Arc::clone(&server);
            let serve = std::thread::spawn(move || {
                let batch = vec![("read", read.as_str())];
                let request = worker
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .unwrap();
                tool_batch_for("response", request, &batch);
            });
            let token = CancellationToken::new();
            let cancelled = token.clone();
            let runner = std::thread::spawn(move || {
                let mut agent = agent;
                let result = agent.run("read the file", &cancelled, None, &mut |_| {});
                (agent, result)
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !started.exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the PreToolUse script did not start"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            token.cancel();
            let (mut agent, result) = runner.join().unwrap();
            serve.join().unwrap();
            // Cancellation ends as `RunOutcome::Cancelled`, not as a tool failure or task error.
            assert_eq!(result.unwrap(), RunOutcome::Cancelled);
            // After cancellation the native history must not keep a function_call without a result.
            let Session::Response(request) = &mut agent.session else {
                panic!("response protocol fixture")
            };
            assert!(
                !crate::agent::turn::response_input(request)
                    .iter()
                    .any(|item| matches!(item, InputItem::Item(Item::FunctionCall(_)))),
                "cancellation must roll back this turn's calls"
            );
            // The native request of the next task is equally clean.
            let worker = Arc::clone(&server);
            let handle = std::thread::spawn(move || {
                let request = worker
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .unwrap();
                let body = request.json().unwrap();
                final_for("response", request, "done", true);
                body
            });
            let outcome = agent
                .run("again", &CancellationToken::new(), None, &mut |_| {})
                .unwrap();
            assert_eq!(outcome, RunOutcome::Completed);
            let next = handle.join().unwrap();
            assert!(
                !next["input"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["type"] == "function_call"),
                "the next request must not carry a call without a result: {next}"
            );
            assert_eq!(user_messages("response", &next), ["read the file", "again"]);
        }

        {
            for protocol in ["completion", "response"] {
                let dir = tempfile::tempdir().unwrap();
                std::fs::write(dir.path().join("first.txt"), "FIRST").unwrap();
                std::fs::write(dir.path().join("second.txt"), "SECOND").unwrap();
                let started = dir.path().join("hook-started");
                let script = hook_script(
                    dir.path(),
                    "wait.sh",
                    &format!(
                        "cat > /dev/null\ntouch {}\nwhile true; do sleep 0.05; done",
                        started.display()
                    ),
                );
                let server = Arc::new(TestServer::start().unwrap());
                let agent = runtime_input_agent(
                    dir.path(),
                    protocol,
                    &server.addr().to_string(),
                    &hook_yaml("PostToolUse", &script),
                );
                let first = serde_json::json!({"path": "first.txt"}).to_string();
                let second = serde_json::json!({"path": "second.txt"}).to_string();
                let worker = Arc::clone(&server);
                let serving = protocol.to_owned();
                let serve = std::thread::spawn(move || {
                    let batch = vec![("read", first.as_str()), ("read", second.as_str())];
                    let request = worker
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap()
                        .unwrap();
                    tool_batch_for(&serving, request, &batch);
                });
                let token = CancellationToken::new();
                let cancelled = token.clone();
                let runner = std::thread::spawn(move || {
                    let mut agent = agent;
                    let result = agent.run("read both files", &cancelled, None, &mut |_| {});
                    (agent, result)
                });
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while !started.exists() {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the PostToolUse script did not start"
                    );
                    std::thread::sleep(Duration::from_millis(20));
                }
                token.cancel();
                let (agent, result) = runner.join().unwrap();
                serve.join().unwrap();
                assert_eq!(result.unwrap(), RunOutcome::Cancelled);
                let id = agent.session_id().unwrap().to_owned();
                drop(agent);
                let restored = persistence::load_test(
                    &dir.path().join("sessions"),
                    &dir.path().join("sessions/.locks"),
                    Some(&id),
                    true,
                )
                .unwrap();
                let skipped = restored
                    .replay
                    .iter()
                    .find_map(|record| match record {
                        persistence::ReplayRecord::Event(AgentEvent::ToolFinished {
                            result,
                            ..
                        }) if result["error"]
                            .as_str()
                            .is_some_and(|text| text.contains("Not executed")) =>
                        {
                            Some(result.clone())
                        }
                        _ => None,
                    })
                    .expect("a call that did not run must have a card");
                assert_eq!(
                    skipped["cancelled"].as_bool(),
                    Some(true),
                    "skips caused by cancellation must keep the cancelled marker: {skipped}"
                );
            }
        }
    }
}
