mod integration {
    use super::super::*;
    use axum::{body::Body, response::Response};
    use pp_test_support::TestServer;
    use std::sync::Arc;

    #[test]
    fn instruction_loading_cards_failed_requests_record_frozen_body_once() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("AGENTS.md");
            std::fs::write(&path, "loaded-before-network-result").unwrap();
            let server = Arc::new(TestServer::start().unwrap());
            let mut agent =
                runtime_input_agent(dir.path(), protocol, &server.addr().to_string(), "");
            agent.tools.reset_project_instructions([dir
                .path()
                .canonicalize()
                .unwrap()
                .join("AGENTS.md")]);
            let mut initial_system: Option<String> = None;
            for (round, (expected, next, expected_loads)) in [
                (
                    "loaded-before-network-result",
                    "changed-after-request-open",
                    1,
                ),
                (
                    "changed-after-request-open",
                    "changed-after-request-open",
                    1,
                ),
                (
                    "changed-after-request-open",
                    "changed-after-request-open",
                    0,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let mut events = Vec::new();
                let mut captured_system = None;
                let server_ref = &server;
                let path_ref = &path;
                std::thread::scope(|scope| {
                    let captured = &mut captured_system;
                    let prev_system = initial_system.as_deref();
                    scope.spawn(move || {
                        let request = server_ref
                            .recv_timeout(std::time::Duration::from_secs(5))
                            .unwrap()
                            .expect("actual provider request");
                        let body: Value = request.json().unwrap();
                        let system = if protocol == "response" {
                            body["instructions"].as_str().unwrap()
                        } else {
                            body["messages"][0]["content"].as_str().unwrap()
                        };
                        if round == 0 {
                            assert!(system.contains(expected));
                            *captured = Some(system.to_owned());
                        } else {
                            // Rewriting AGENTS.md after conversation history exists keeps the system prefix cache intact by appending a developer message to the tail.
                            assert_eq!(Some(system), prev_system);
                            assert!(body.to_string().contains(expected));
                        }
                        // Rewrite the disk before the first connect result returns; the card must still use the snapshot that was sent.
                        std::fs::write(path_ref, next).unwrap();
                        request
                            .respond(Response::builder().status(500).body(Body::empty()).unwrap())
                            .unwrap();
                    });
                    assert!(
                        agent
                            .run(
                                "actual request",
                                &CancellationToken::new(),
                                None,
                                &mut |event| { events.push(event) }
                            )
                            .is_err()
                    );
                });
                if initial_system.is_none() {
                    initial_system = captured_system;
                }
                let loads: Vec<_> = events
                    .iter()
                    .filter_map(|event| match event {
                        AgentEvent::ProjectInstructionsLoaded { content, .. } => {
                            Some(content.as_str())
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(loads, vec![expected; expected_loads]);
            }
            let id = agent.session_id().unwrap().to_owned();
            drop(agent);
            let restored = persistence::load_test(
                &dir.path().join("sessions"),
                &dir.path().join("sessions/.locks"),
                Some(&id),
                true,
            )
            .unwrap();
            let loads: Vec<_> = restored
                .replay
                .iter()
                .filter_map(|record| match record {
                    persistence::ReplayRecord::Event(AgentEvent::ProjectInstructionsLoaded {
                        content,
                        ..
                    }) => Some(content.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                loads,
                ["loaded-before-network-result", "changed-after-request-open"]
            );
        }
    }

    #[test]
    fn resume_preparation_preserves_current_session_and_releases_failed_candidate() {
        const FIXTURE: &str = "PP_TEST_RESUME_PREPARATION";
        let Ok(root) = std::env::var(FIXTURE) else {
            let home = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "agent::tests::session_task_cases::integration::resume_preparation_preserves_current_session_and_releases_failed_candidate", "--nocapture"])
            .env("HOME", home.path())
            .env(FIXTURE, home.path())
            .status().unwrap();
            assert!(status.success());
            return;
        };
        let root = std::path::Path::new(&root);
        let global = root.join(".pp/agent");
        let sessions = global.join("sessions");
        std::fs::create_dir_all(&global).unwrap();
        let models = global.join("models.yml");
        let settings = global.join("settings.yml");
        let configuration =
        json!({"providers":{"fixture": {"api_key":"fixture","models":{"one": {"model":"one"}}}}})
            .to_string();
        std::fs::write(&models, &configuration).unwrap();
        let mut ids = Vec::new();
        let mut agents = Vec::new();
        for name in ["old", "saved"] {
            let cwd = root.join(name);
            std::fs::create_dir(&cwd).unwrap();
            let mut agent = Agent::new(
                ModelCatalog::from_files(&settings, &models).unwrap(),
                Tools::new(cwd, EditMode::Hashline).unwrap(),
                sessions.clone(),
            )
            .unwrap();
            let Session::Response(request) = &mut agent.session else {
                panic!()
            };
            response_input(request).push(InputItem::EasyMessage(EasyInputMessage {
                role: Role::User,
                content: name.into(),
                ..Default::default()
            }));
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
            agent
                .journal
                .sent(
                    &metadata,
                    (&agent.session).into(),
                    &agent.workflow,
                    Some(name),
                    None,
                )
                .unwrap();
            ids.push(agent.session_id().unwrap().to_owned());
            agents.push(agent);
        }
        let saved = agents.pop().unwrap();
        let expected = serde_json::to_value(&saved.session).unwrap();
        drop(saved);
        let mut old = agents.pop().unwrap();
        let before = serde_json::to_value(&old.session).unwrap();
        let cwd = std::env::current_dir().unwrap();
        assert!(old.resume(&ids[0], &CancellationToken::new()).is_err());
        // A resume while running uses the current config and does not re-read the model files on disk.
        std::fs::write(&models, "invalid configuration").unwrap();
        let candidate =
            persistence::load_test(&sessions, &sessions.join(".locks"), Some(&ids[1]), true)
                .unwrap();
        let definitions = old
            .tools
            .all_definitions(candidate.checkpoint.workflow.mode);
        let (candidate_session, _) = old
            .resumed_session(
                candidate.checkpoint,
                &old.current_model,
                old.think_level,
                definitions,
            )
            .unwrap();
        let mut expected = expected;
        expected["request"]["instructions"] = before["request"]["instructions"].clone();
        assert_eq!(candidate.journal.id(), Some(ids[1].as_str()));
        assert_eq!(serde_json::to_value(&candidate_session).unwrap(), expected);
        assert_eq!(old.session_id(), Some(ids[0].as_str()));
        assert_eq!(serde_json::to_value(&old.session).unwrap(), before);
        assert_eq!(std::env::current_dir().unwrap(), cwd);
        assert!(
            persistence::load_test(&sessions, &sessions.join(".locks"), Some(&ids[0]), true)
                .is_err()
        );
        assert!(
            persistence::load_test(&sessions, &sessions.join(".locks"), Some(&ids[1]), true)
                .is_err()
        );
        drop(candidate.journal);
        assert!(
            persistence::load_test(&sessions, &sessions.join(".locks"), Some(&ids[1]), true)
                .is_ok()
        );
        old.resume(&ids[1], &CancellationToken::new()).unwrap();
        assert_eq!(old.session_id(), Some(ids[1].as_str()));
        assert!(
            persistence::load_test(&sessions, &sessions.join(".locks"), Some(&ids[0]), true)
                .is_ok()
        );
        assert!(
            persistence::load_test(&sessions, &sessions.join(".locks"), Some(&ids[1]), true)
                .is_err()
        );
    }

    #[test]
    fn cancellation_before_request_and_background_finish_reclaim() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            let settings = dir.path().join("settings.yml");
            let models = dir.path().join("models.yml");
            let sessions = dir.path().join("sessions");
            std::fs::write(
                &models,
                json!({"providers":{"fixture": { "api_key":"fixture-key", "protocol":protocol,
                    "base_url":"http://127.0.0.1:1/v1", "models":{"one": {"model":"one"}}
                }}})
                .to_string(),
            )
            .unwrap();
            let mut agent = Agent::new(
                ModelCatalog::from_files(&settings, &models).unwrap(),
                Tools::new(dir.path().to_owned(), EditMode::Replace).unwrap(),
                sessions.clone(),
            )
            .unwrap();
            let cancellation = CancellationToken::new();
            cancellation.cancel();
            let outcome = agent
                .run("accepted input", &cancellation, None, &mut |event| {
                    assert!(
                        !matches!(
                            event,
                            AgentEvent::AssistantStarted | AgentEvent::ToolStarted { .. }
                        ),
                        "no request or tool may start"
                    );
                })
                .unwrap();
            assert_eq!(outcome, RunOutcome::Cancelled);
            let id = agent.session_id().unwrap().to_owned();
            drop(agent);
            let restored =
                persistence::load_test(&sessions, &sessions.join(".locks"), Some(&id), true)
                    .unwrap();
            assert!(
                matches!(restored.replay.as_slice(), [persistence::ReplayRecord::User(text), persistence::ReplayRecord::Cancelled] if text == "accepted input")
            );
            let native = serde_json::to_value(&restored.checkpoint.session).unwrap();
            let entries = if protocol == "completion" {
                native["request"]["messages"].as_array().unwrap()
            } else {
                native["request"]["input"].as_array().unwrap()
            };
            assert_eq!(
                entries
                    .iter()
                    .filter(|entry| entry["role"] == "user")
                    .count(),
                1
            );
            assert!(!persistence::indexed_listing(&sessions).unwrap().sessions[0].done);
        }

        {
            let dir = tempfile::tempdir().unwrap();
            // Send no real request, only build an Agent with the shared fixture; a placeholder address suffices.
            let mut agent = runtime_input_agent(dir.path(), "completion", "127.0.0.1:1", "");
            let mut previous = None;
            for outcome in [0, 1, 2] {
                let token = CancellationToken::new();
                let started = agent.tools.execute("bash", &json!({"command":"sh -c 'printf \"%s\\n%s\" \"$$\" \"$TMPDIR\" > marker.pending; mv marker.pending marker; exec sleep 60'","mode":"background"}).to_string(), "start", pp_tools::ToolPolicy::Execute { workflow: &agent.workflow }, &token, &mut |_| {});
                let snapshot: serde_json::Value = serde_json::from_str(&started.output).unwrap();
                let id = snapshot["task_id"].as_str().unwrap().to_owned();
                assert_ne!(previous.as_ref(), Some(&id));
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !dir.path().join("marker").exists() {
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                let marker = std::fs::read_to_string(dir.path().join("marker")).unwrap();
                let (pid, scratch) = marker.split_once('\n').unwrap();
                let pid = rustix::process::Pid::from_raw(pid.parse().unwrap()).unwrap();
                let result = match outcome {
                    0 => Ok(RunOutcome::Completed),
                    1 => Err(anyhow::anyhow!("provider failed")),
                    _ => {
                        token.cancel();
                        Err(Cancelled.into())
                    }
                };
                let finished = agent.finish_run(result, &token);
                match outcome {
                    0 => assert_eq!(finished.unwrap(), RunOutcome::Completed),
                    1 => assert!(
                        finished
                            .unwrap_err()
                            .to_string()
                            .contains("provider failed")
                    ),
                    _ => assert_eq!(finished.unwrap(), RunOutcome::Cancelled),
                }
                assert_eq!(
                    rustix::process::test_kill_process(pid),
                    Err(rustix::io::Errno::SRCH)
                );
                assert!(!std::path::Path::new(scratch).exists());
                let old = agent.tools.execute(
                    "bash_task",
                    &json!({"task_id":id,"action":"status"}).to_string(),
                    "status",
                    pp_tools::ToolPolicy::Execute {
                        workflow: &agent.workflow,
                    },
                    &CancellationToken::new(),
                    &mut |_| {},
                );
                assert!(old.output.contains("Unknown background task"));
                previous = Some(id);
                std::fs::remove_file(dir.path().join("marker")).unwrap();
            }
        }
    }

    #[test]
    fn finish_task_archives_completed_plan_only_on_success_boundary() {
        use pp_core::plan::PlanLocation;
        use pp_core::plan::PlanStatus;
        use pp_core::plan::plan_tasks;
        use pp_tools::plan_catalog::{self, PlanCatalogEntry, PlanCatalogLock};

        let archive_agent = |dir: &std::path::Path, protocol: &str| -> Agent {
            let mut agent = runtime_input_agent(dir, protocol, "127.0.0.1:1", "");
            let mut workflow = plan_workflow(PLAN_CONTENT, ORIGIN, PlanStatus::Executed);
            workflow.mode = pp_core::plan::WorkMode::Execute;
            {
                let document = workflow.plan.as_mut().expect("plan bound");
                document.file_name = Some("create-canary.md".into());
                document.approved_tasks = Some(
                    plan_tasks(PLAN_CONTENT)
                        .into_iter()
                        .map(|task| task.text)
                        .collect(),
                );
            }
            agent.workflow = workflow;
            let workspace = agent.tools.plan_store().open_or_create().unwrap();
            let _lock = PlanCatalogLock::acquire(&workspace).unwrap();
            let snapshot = plan_catalog::load_catalog(&workspace).unwrap();
            let mut catalog = snapshot.catalog;
            let id = agent.workflow.plan.as_ref().unwrap().id.clone();
            catalog.entries.push(PlanCatalogEntry {
                id,
                file_name: "create-canary.md".into(),
                location: PlanLocation::Drafts,
                deleted: false,
                deleted_file_identity: None,
            });
            plan_catalog::save_catalog(&workspace, snapshot.raw.as_deref(), &catalog).unwrap();
            drop(_lock);
            seed_session(&mut agent, EXPLORATION);
            write_plan_file(&agent, &PLAN_CONTENT.replace("- [ ]", "- [x]"));
            agent
        };

        for protocol in ["completion", "response"] {
            // Completed and not cancelled: archived into done.
            let dir = tempfile::tempdir().unwrap();
            let mut agent = archive_agent(dir.path(), protocol);
            let plan_root = agent.tools.plan_dir().to_owned();
            let cancellation = CancellationToken::new();
            let result = agent.finish_task(
                "test",
                std::time::Instant::now(),
                Ok(RunOutcome::Completed),
                &cancellation,
                None,
                &mut |_| {},
            );
            assert_eq!(result.unwrap(), RunOutcome::Completed);
            assert!(!plan_root.join("drafts/create-canary.md").exists());
            assert!(plan_root.join("done/create-canary.md").exists());
            let document = agent.workflow.plan.as_ref().unwrap();
            assert_eq!(document.status, PlanStatus::Completed);
            assert_eq!(document.location, PlanLocation::Done);

            // Completed but cancellation is set: progress is refreshed, no archive happens.
            let dir = tempfile::tempdir().unwrap();
            let mut agent = archive_agent(dir.path(), protocol);
            let plan_root = agent.tools.plan_dir().to_owned();
            let cancellation = CancellationToken::new();
            cancellation.cancel();
            let result = agent.finish_task(
                "test",
                std::time::Instant::now(),
                Ok(RunOutcome::Completed),
                &cancellation,
                None,
                &mut |_| {},
            );
            assert_eq!(result.unwrap(), RunOutcome::Completed);
            assert!(plan_root.join("drafts/create-canary.md").exists());
            assert!(!plan_root.join("done/create-canary.md").exists());
            assert_eq!(
                agent.workflow.plan.as_ref().unwrap().status,
                PlanStatus::Executed
            );

            // Task failed: no archive.
            let dir = tempfile::tempdir().unwrap();
            let mut agent = archive_agent(dir.path(), protocol);
            let plan_root = agent.tools.plan_dir().to_owned();
            let result = agent.finish_task(
                "test",
                std::time::Instant::now(),
                Err(anyhow::anyhow!("provider failed")),
                &CancellationToken::new(),
                None,
                &mut |_| {},
            );
            assert!(result.unwrap_err().to_string().contains("provider failed"));
            assert!(plan_root.join("drafts/create-canary.md").exists());
            assert!(!plan_root.join("done/create-canary.md").exists());

            // AwaitingPlanReview: no archive.
            let dir = tempfile::tempdir().unwrap();
            let mut agent = archive_agent(dir.path(), protocol);
            let plan_root = agent.tools.plan_dir().to_owned();
            let result = agent.finish_task(
                "test",
                std::time::Instant::now(),
                Ok(RunOutcome::AwaitingPlanReview),
                &CancellationToken::new(),
                None,
                &mut |_| {},
            );
            assert_eq!(result.unwrap(), RunOutcome::AwaitingPlanReview);
            assert!(plan_root.join("drafts/create-canary.md").exists());
            assert!(!plan_root.join("done/create-canary.md").exists());
        }
    }

    #[test]
    fn system_prompt_model_switch_failures_and_local_bang_shell() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            let settings = dir.path().join("settings.yml");
            let models = dir.path().join("models.yml");
            std::fs::write(&settings, "default_model: fixture/one\n").unwrap();
            std::fs::write(
                &models,
                json!({"providers":{"fixture":{
                    "protocol":protocol, "api_key":"fixture-key",
                    "models":{"one":{"model":"one"},"two":{"model":"two"}}
                }}})
                .to_string(),
            )
            .unwrap();
            std::fs::write(dir.path().join("base.md"), "{{#if (eq model \"two\")}}{{missing}}{{/if}}{{#if (eq work_mode \"plan\")}}{{missing}}{{/if}}custom {{model}}").unwrap();
            let source = crate::system_prompt::Snapshot::discover(
                dir.path(),
                dir.path(),
                None,
                Some("base.md"),
                None,
            )
            .unwrap();
            let mut agent = Agent::new_with_prompt(
                pp_config::model_state::ModelState::shared(
                    ModelCatalog::from_files(&settings, &models).unwrap(),
                ),
                Tools::new(dir.path().to_owned(), EditMode::Replace).unwrap(),
                dir.path().join("sessions"),
                dir.path().join("sessions/.locks"),
                source,
                dir.path().join("sessions/.stats/stats.db"),
            )
            .unwrap();
            seed_session(&mut agent, "preserve this input");
            let native = serde_json::to_value(&agent.session).unwrap();
            let path = dir
                .path()
                .join("sessions")
                .join(format!("{}.zst", agent.session_id().unwrap()));
            let journal = std::fs::read(&path).unwrap();
            assert!(
                format!("{:#}", agent.switch_model("fixture/two").unwrap_err()).contains("base.md")
            );
            assert_eq!(agent.current_model.reference, "fixture/one");
            assert_eq!(serde_json::to_value(&agent.session).unwrap(), native);
            assert_eq!(std::fs::read(&path).unwrap(), journal);
            agent.workflow.mode = pp_core::plan::WorkMode::Plan;
            assert!(agent.refresh_instructions().is_err());
            assert_eq!(serde_json::to_value(&agent.session).unwrap(), native);
            assert_eq!(std::fs::read(&path).unwrap(), journal);
        }

        {
            let dir = tempfile::tempdir().unwrap();
            let settings = dir.path().join("settings.yml");
            let models = dir.path().join("models.yml");
            std::fs::write(
                &models,
                json!({"providers": {
                "a": { "api_key":"fixture-key", "models":{
                    "one": {"model":"one"}, "two": {"model":"two"}}},
                "bad": { "api_key":"secret-marker\ninvalid", "models":{
                    "one": {"model":"bad"}}}}})
                .to_string(),
            )
            .unwrap();
            let catalog = ModelCatalog::from_files(&settings, &models).unwrap();
            let mut agent = Agent::new(
                catalog,
                Tools::new(dir.path().to_owned(), EditMode::Replace).unwrap(),
                dir.path().join("sessions"),
            )
            .unwrap();
            let Session::Response(request) = &mut agent.session else {
                panic!()
            };
            response_input(request).push(InputItem::EasyMessage(EasyInputMessage {
                role: Role::User,
                content: "remember me".into(),
                ..Default::default()
            }));
            let before = serde_json::to_value(&request).unwrap();
            for reference in ["bad/one", "missing/secret-marker", "secret-marker"] {
                let error = agent.switch_model(reference).unwrap_err().to_string();
                assert!(!error.contains("secret-marker"));
                assert_eq!(agent.current_model().reference, "a/one");
                let Session::Response(request) = &agent.session else {
                    panic!()
                };
                assert_eq!(serde_json::to_value(request).unwrap(), before);
            }
            agent.switch_model("a/one").unwrap();
            let Session::Response(request) = &agent.session else {
                panic!()
            };
            assert_eq!(serde_json::to_value(request).unwrap(), before);
            agent.switch_model("a/two").unwrap();
            let Session::Response(request) = &agent.session else {
                panic!()
            };
            let mut expected = before;
            expected["model"] = json!("two");
            assert_eq!(serde_json::to_value(request).unwrap(), expected);
            agent.reset();
            assert_eq!(agent.current_model().reference, "a/two");
            let Session::Response(request) = &agent.session else {
                panic!()
            };
            assert!(matches!(&request.input, InputParam::Items(items) if items.is_empty()));
            assert_eq!(
                serde_json::to_value(request).unwrap()["instructions"],
                expected["instructions"]
            );
        }

        {
            let dir = tempfile::tempdir().unwrap();
            let mut agent = runtime_input_agent(dir.path(), "completion", "127.0.0.1:9", "");
            let before = serde_json::to_value(&agent.session).unwrap();
            let mut events = Vec::new();
            agent
                .run_shell(
                    "printf local; exit 7",
                    "local",
                    &CancellationToken::new(),
                    &mut |event| events.push(event),
                )
                .unwrap();
            assert!(events.iter().any(
            |event| matches!(event, AgentEvent::ToolFinished { result, .. } if result["exit_code"] == 7)
        ));
            assert_eq!(serde_json::to_value(&agent.session).unwrap(), before);
            assert!(!dir.path().join("sessions").exists());
            agent.workflow.mode = pp_core::plan::WorkMode::Plan;
            let error = agent
                .run_shell(
                    "touch forbidden",
                    "local",
                    &CancellationToken::new(),
                    &mut |_| {},
                )
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "Shell commands are unavailable in Plan mode."
            );
            assert!(!dir.path().join("forbidden").exists());
        }
    }

    #[test]
    fn compact_after_cancelled_todo_reminder_succeeds_both_protocols() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            let server = Arc::new(TestServer::start().unwrap());
            let mut agent =
                runtime_input_agent(dir.path(), protocol, &server.addr().to_string(), "");
            let cancel = CancellationToken::new();
            let cancel_worker = cancel.clone();
            let serving = protocol.to_owned();
            let worker = Arc::clone(&server);
            let handle = std::thread::spawn(move || {
                // Round 1: initialize an incomplete todo batch (producing the 1st complete boundary).
                let request = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let _: Value = request.json().unwrap();
                tool_call_for(
                    &serving,
                    request,
                    "todo",
                    &json!({"op":"init","items":["step one","step two"]}).to_string(),
                );
                // Round 2: reply with plain text (producing the 2nd complete boundary); the unfinished todo injects a Developer reminder automatically and enters round 3.
                let request = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let _: Value = request.json().unwrap();
                final_for(&serving, request, "partial progress before reminder", true);
                // Round 3: trigger a manual cancellation after receiving the request carrying the Developer reminder.
                let request = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let body: Value = request.json().unwrap();
                assert!(
                    body.to_string()
                        .contains("You stopped with 2 incomplete todo item(s):")
                );
                cancel_worker.cancel();
                let _ =
                    request.respond(Response::builder().status(200).body(Body::empty()).unwrap());
                // Then serve the summary request issued by the manual /compact.
                let summary_req = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let summary_body: Value = summary_req.json().unwrap();
                assert!(
                    summary_body
                        .to_string()
                        .contains("Summarize the preceding conversation")
                );
                final_for(&serving, summary_req, "compact summary", true);
            });

            let outcome = agent
                .run(
                    &format!("start task {}", "x".repeat(2000)),
                    &cancel,
                    None,
                    &mut |_| {},
                )
                .unwrap();
            assert_eq!(outcome, RunOutcome::Cancelled);

            let compact_outcome = agent
                .compact(None, &CancellationToken::new(), &mut |_| {})
                .unwrap();
            assert!(matches!(
                compact_outcome,
                super::super::context::CompactionOutcome::Compacted { .. }
            ));
            handle.join().unwrap();
        }
    }

    #[test]
    fn prompt_cache_policy_applies_retention_disables_key_and_shares_subagent_batch_key() {
        let mut session = Session::new(
            "gpt-5.4".into(),
            Protocol::Response,
            "system".into(),
            EditMode::Replace,
        );
        session.apply_cache_policy(
            true,
            Some(pp_config::models::PromptCacheRetention::Hours24),
            || "pp-session-1".into(),
        );
        assert_eq!(session.prompt_cache_key(), Some("pp-session-1"));
        assert_eq!(
            session.prompt_cache_retention(),
            Some(async_openai::types::responses::PromptCacheRetention::Hours24)
        );

        // The key is cleared when prompt_cache_key is disabled; retention still follows the policy.
        session.apply_cache_policy(
            false,
            Some(pp_config::models::PromptCacheRetention::InMemory),
            || "pp-ignored".into(),
        );
        assert_eq!(session.prompt_cache_key(), None);
        assert_eq!(
            session.prompt_cache_retention(),
            Some(async_openai::types::responses::PromptCacheRetention::InMemory)
        );

        // The same role, shared context, plan and model derive the same subagent batch cache key; a change in any dimension separates them.
        let k1 = super::super::generate_subagent_prompt_cache_key(
            "explorer", "ctx-a", "plan-1", "gpt-5.4",
        );
        let k2 = super::super::generate_subagent_prompt_cache_key(
            "explorer", "ctx-a", "plan-1", "gpt-5.4",
        );
        let k_other_role = super::super::generate_subagent_prompt_cache_key(
            "review", "ctx-a", "plan-1", "gpt-5.4",
        );
        let k_other_ctx = super::super::generate_subagent_prompt_cache_key(
            "explorer", "ctx-b", "plan-1", "gpt-5.4",
        );
        assert_eq!(k1, k2);
        assert!(k1.starts_with("pp-sub-"));
        assert_ne!(k1, k_other_role);
        assert_ne!(k1, k_other_ctx);
    }

    #[test]
    fn subagent_token_and_cost_budgets_warn_at_limit_and_halt_at_150_percent() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        let sessions = dir.path().join("sessions");
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(work.join("note.txt"), "hello").unwrap();

        for (case, token_budget, cost_budget_usd, expected_err) in [
            ("token", Some(1000), None, "subagent token budget exhausted"),
            ("cost", None, Some(0.015), "subagent cost budget exhausted"),
        ] {
            let server = Arc::new(TestServer::start().unwrap());
            let models_path = config_dir.join(format!("models-{case}.yml"));
            let settings_path = config_dir.join(format!("settings-{case}.yml"));
            std::fs::write(
            &models_path,
            format!(
                "providers:\n  fixture:\n    protocol: response\n    api_key: secret\n    base_url: http://{}\n    models:\n      primary:\n        model: fixture-model\n        cost: {{ input: 10.0, cacheRead: 1.0, output: 20.0 }}\n",
                server.addr()
            ),
        )
        .unwrap();
            std::fs::write(&settings_path, "rate_limit_retry_budget_seconds: 0\n").unwrap();
            let catalog = ModelCatalog::from_files(&settings_path, &models_path).unwrap();
            let mut agent = Agent::new(
                catalog,
                Tools::new(work.clone(), EditMode::Replace).unwrap(),
                sessions.join(case),
            )
            .unwrap();
            let mut binding = crate::subagent::Binding::root(
                crate::subagent::RootOptions {
                    dir: dir.path().join(format!("sub-{case}")),
                    user: dir.path().to_path_buf(),
                    cwd: work.clone(),
                    model: "fixture/primary".into(),
                    thinking: ThinkLevel::None,
                    settings: pp_config::config::TaskSettings {
                        token_budget,
                        cost_budget_usd,
                        ..Default::default()
                    },
                    plan_mode: false,
                },
                std::sync::Arc::new(|_, _| anyhow::bail!("unused")),
                std::sync::Arc::new(|_| Ok(())),
            )
            .unwrap();
            binding.depth = 1;
            agent.subagent = Some(binding);

            let worker = Arc::clone(&server);
            let handle = std::thread::spawn(move || {
                // Two tool calls: each costs 600 input (0 cached) + 500 output = 1100 tokens,
                // cost = 600*10/1e6 + 500*20/1e6 = $0.016/turn:
                // - after turn 1 the total is 1100 tokens ($0.016) >= 1.0x but < 1.5x -> turn 2 injects the wrap-up hint;
                // - after turn 2 the total is 2200 tokens ($0.032) >= 1.5x -> a hard circuit break before turn 3.
                let sse_call = |call_id: &str| {
                    let response = json!({
                        "id": format!("resp_{call_id}"),
                        "object": "response",
                        "created_at": 0,
                        "model": "fixture-model",
                        "status": "completed",
                        "output": [{
                            "type": "function_call",
                            "id": format!("fc_{call_id}"),
                            "call_id": call_id,
                            "name": "read",
                            "arguments": "{\"path\":\"note.txt\"}",
                            "status": "completed"
                        }],
                        "usage": {
                            "input_tokens": 600,
                            "output_tokens": 500,
                            "total_tokens": 1100,
                            "input_tokens_details": {"cached_tokens": 0},
                            "output_tokens_details": {"reasoning_tokens": 0}
                        }
                    });
                    format!(
                        "data: {}\n\n",
                        json!({"type": "response.completed", "sequence_number": 1, "response": response})
                    )
                };

                let req1 = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let body1: Value = req1.json().unwrap();
                assert!(!body1.to_string().contains("Token or cost budget reached."));
                req1.respond(
                    Response::builder()
                        .status(200)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse_call("call_1")))
                        .unwrap(),
                )
                .unwrap();

                let req2 = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let body2: Value = req2.json().unwrap();
                assert!(
                    body2.to_string().contains("Token or cost budget reached."),
                    "case={case} expected soft wrap-up developer notice: {body2}"
                );
                req2.respond(
                    Response::builder()
                        .status(200)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse_call("call_2")))
                        .unwrap(),
                )
                .unwrap();
            });

            let err = agent
                .run("inspect", &CancellationToken::new(), None, &mut |_| {})
                .unwrap_err();
            assert!(
                format!("{err:#}").contains(expected_err),
                "case={case} unexpected error: {err:#}"
            );
            handle.join().unwrap();
        }
    }

    #[test]
    fn wait_keepalive_preserves_closed_prefix_and_records_quiet_stats_for_both_protocols() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            let server = Arc::new(TestServer::start().unwrap());
            let mut agent = super::super::runtime_settings_agent(
                dir.path(),
                protocol,
                &server.addr().to_string(),
                "cache_keepalive:\n  enabled: true\n  interval_seconds: 1\n  min_tokens: 1\n  max_pings: 2\n",
            );
            agent
                .tools
                .permission
                .select(Some(pp_config::config::PermissionMode::FullAccess))
                .unwrap();
            let release = dir.path().join("release");
            let command = format!(
                "while [ ! -f '{}' ]; do sleep 0.02; done; printf bg-done",
                release.display()
            );
            let sse_response = |body: Value| {
                Response::builder()
                    .status(200)
                    .header("content-type", "text/event-stream")
                    .body(Body::from(format!("data: {body}\n\n")))
                    .unwrap()
            };
            let turn_body = move |call_id: &str, name: &str, arguments: &str| -> Value {
                if protocol == "completion" {
                    json!({
                        "id": format!("cmpl_{call_id}"),
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": "one",
                        "choices": [{
                            "index": 0,
                            "delta": {
                                "role": "assistant",
                                "tool_calls": [{
                                    "index": 0,
                                    "id": call_id,
                                    "type": "function",
                                    "function": {"name": name, "arguments": arguments}
                                }]
                            },
                            "finish_reason": "tool_calls"
                        }],
                        "usage": {
                            "prompt_tokens": 1200,
                            "completion_tokens": 10,
                            "total_tokens": 1210,
                            "prompt_tokens_details": {"cached_tokens": 0}
                        }
                    })
                } else {
                    json!({
                        "type": "response.completed",
                        "sequence_number": 1,
                        "response": {
                            "id": format!("resp_{call_id}"),
                            "object": "response",
                            "created_at": 0,
                            "model": "one",
                            "status": "completed",
                            "output": [{
                                "type": "function_call",
                                "id": format!("fc_{call_id}"),
                                "call_id": call_id,
                                "name": name,
                                "arguments": arguments,
                                "status": "completed"
                            }],
                            "usage": {
                                "input_tokens": 1200,
                                "output_tokens": 10,
                                "total_tokens": 1210,
                                "input_tokens_details": {"cached_tokens": 0},
                                "output_tokens_details": {"reasoning_tokens": 0}
                            }
                        }
                    })
                }
            };
            let final_body = move || -> Value {
                if protocol == "completion" {
                    json!({
                        "id": "cmpl_final",
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": "one",
                        "choices": [{
                            "index": 0,
                            "delta": {"role": "assistant", "content": "finished"},
                            "finish_reason": "stop"
                        }],
                        "usage": {"prompt_tokens": 1300, "completion_tokens": 5, "total_tokens": 1305}
                    })
                } else {
                    json!({
                        "type": "response.completed",
                        "sequence_number": 1,
                        "response": {
                            "id": "resp_final",
                            "object": "response",
                            "created_at": 0,
                            "model": "one",
                            "status": "completed",
                            "output": [{
                                "type": "message",
                                "id": "msg_final",
                                "role": "assistant",
                                "status": "completed",
                                "content": [{"type": "output_text", "text": "finished", "annotations": []}]
                            }],
                            "usage": {
                                "input_tokens": 1300,
                                "output_tokens": 5,
                                "total_tokens": 1305,
                                "input_tokens_details": {"cached_tokens": 1200},
                                "output_tokens_details": {"reasoning_tokens": 0}
                            }
                        }
                    })
                }
            };
            let keepalive_body = move || -> Value {
                if protocol == "completion" {
                    json!({
                        "id": "cmpl_ka",
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": "one",
                        "choices": [{"index": 0, "delta": {"role": "assistant", "content": "."}, "finish_reason": "length"}],
                        "usage": {
                            "prompt_tokens": 1200,
                            "completion_tokens": 1,
                            "total_tokens": 1201,
                            "prompt_tokens_details": {"cached_tokens": 1152}
                        }
                    })
                } else {
                    json!({
                        "type": "response.incomplete",
                        "sequence_number": 1,
                        "response": {
                            "id": "resp_ka",
                            "object": "response",
                            "created_at": 0,
                            "model": "one",
                            "status": "incomplete",
                            "incomplete_details": {"reason": "max_output_tokens"},
                            "output": [],
                            "usage": {
                                "input_tokens": 1200,
                                "output_tokens": 16,
                                "total_tokens": 1216,
                                "input_tokens_details": {"cached_tokens": 1152},
                                "output_tokens_details": {"reasoning_tokens": 0}
                            }
                        }
                    })
                }
            };

            let worker = Arc::clone(&server);
            let release_path = release.clone();
            let handle = std::thread::spawn(move || {
                // Turn 1: launch background bash.
                let req1 = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let bash_args = json!({"command": command, "mode": "background"}).to_string();
                req1.respond(sse_response(turn_body("call_bash", "bash", &bash_args)))
                    .unwrap();

                // Turn 2: wait for background bash; remember the exact closed-prefix body sent here.
                let req2 = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let mut expected_ka_prefix: Value = req2.json().unwrap();
                req2.respond(sse_response(turn_body("call_wait", "wait", "{}")))
                    .unwrap();

                // Expect keep-alive ping after interval_seconds=1.
                let req_ka = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let ka_body: Value = req_ka.json().unwrap();
                if protocol == "completion" {
                    expected_ka_prefix["max_completion_tokens"] = json!(1);
                    expected_ka_prefix
                        .as_object_mut()
                        .unwrap()
                        .remove("max_tokens");
                } else {
                    expected_ka_prefix["max_output_tokens"] = json!(16);
                }
                assert_eq!(
                    ka_body, expected_ka_prefix,
                    "keep-alive must replay Turn 2's exact closed prefix without dangling wait call"
                );
                req_ka.respond(sse_response(keepalive_body())).unwrap();

                // Release background bash so wait settles.
                std::fs::write(&release_path, "").unwrap();

                // Turn 3: receives wait output without keepalive_pings and finishes.
                let req3 = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let body3: Value = req3.json().unwrap();
                assert!(
                    !body3.to_string().contains("keepalive_pings"),
                    "model-facing wait result must strip keepalive_pings: {body3}"
                );
                req3.respond(sse_response(final_body())).unwrap();
            });

            let mut events = Vec::new();
            let outcome = agent
                .run(
                    "run bg and wait",
                    &CancellationToken::new(),
                    None,
                    &mut |e| events.push(e),
                )
                .unwrap();
            assert_eq!(outcome, pp_core::cancellation::RunOutcome::Completed);
            handle.join().unwrap();

            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e, AgentEvent::ModelRequestStarted))
                    .count(),
                3,
                "keepalive must not emit ModelRequestStarted"
            );
            assert!(events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolOutputSnapshot { output, .. }
                    if serde_json::from_str::<Value>(output)
                        .ok()
                        .and_then(|v| v["keepalive_pings"].as_u64())
                        == Some(1)
            )));
            assert!(events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolFinished { id, result }
                    if id == "call_wait" && result["keepalive_pings"] == 1
            )));

            let conn = rusqlite::Connection::open(agent.journal.stats_database()).unwrap();
            let ka_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM requests WHERE purpose = 'cache_keepalive' AND status = 'ok'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(ka_count, 1);
            let wait_req_purpose: String = conn
                .query_row(
                    "SELECT r.purpose FROM tool_calls t JOIN requests r ON t.request_key = r.request_key WHERE t.call_id = 'call_wait'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(wait_req_purpose, "task");
        }
    }
}
