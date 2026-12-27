use super::super::format::Message;
use super::super::*;
use super::{read_log, test_metadata};
use axum::{body::Body, response::Response};
use pp_config::models::Protocol;
use pp_test_support::TestServer;
use std::fs::{self, OpenOptions};
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[test]
fn replay_repair_incomplete_commit_and_transient_snapshots() {
    for protocol in [Protocol::Completion, Protocol::Response] {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new(
            "fixture".into(),
            protocol,
            "system".into(),
            EditMode::Replace,
        );
        session.set_think_level(ThinkLevel::None);
        let metadata = Metadata {
            role_route: None,
            cwd: dir.path(),
            model_reference: "fixture/primary",
            think_level: ThinkLevel::None,
            edit_mode: EditMode::Replace,
            tool_limits: ToolLimits::default(),
            base_system: "system",
            prompt_source: None,
        };
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                Some("user"),
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        let path = dir.path().join(format!("{id}.zst"));
        drop(journal);
        let complete = fs::read(&path).unwrap();
        let mut partial_frame = pp_core::jsonl_frame::FrameEncoder::new();
        let partial_bytes = partial_frame.encode(b"{unfinished\n").unwrap();
        let cut = partial_bytes.len() / 2;
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&partial_bytes[..cut])
            .unwrap();
        let mut restored =
            load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        assert_eq!(
            serde_json::to_value(&restored.checkpoint.session).unwrap(),
            serde_json::to_value(&session).unwrap()
        );
        assert!(matches!(restored.replay.as_slice(), [ReplayRecord::User(text)] if text == "user"));
        assert_eq!(fs::read(&path).unwrap().len(), complete.len() + cut);
        restored.journal.think(ThinkLevel::High).unwrap();
        drop(restored);
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false).unwrap();
        assert_eq!(restored.checkpoint.think_level, ThinkLevel::High);
        assert!(restored.replay.is_empty());
    }

    for protocol in [Protocol::Completion, Protocol::Response] {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new(
            "fixture".into(),
            protocol,
            "system".into(),
            EditMode::Replace,
        );
        session.set_think_level(ThinkLevel::None);
        let metadata = Metadata {
            role_route: None,
            cwd: dir.path(),
            model_reference: "fixture/primary",
            think_level: ThinkLevel::None,
            edit_mode: EditMode::Replace,
            tool_limits: ToolLimits::default(),
            base_system: "system",
            prompt_source: None,
        };
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                Some("user"),
                None,
            )
            .unwrap();
        journal
            .record(
                PayloadRef::Message {
                    message: &Message::Assistant {
                        api: "openai-completions",
                        provider: "fixture",
                        model: "fixture",
                        content: vec![format::Content::Text {
                            text: "not native committed".into(),
                        }],
                        stop_reason: "stop",
                        timestamp: 42,
                    },
                },
                false,
            )
            .unwrap();
        journal
            .record(
                PayloadRef::ModelChange {
                    model: "fixture/not-committed",
                    role: "default",
                },
                false,
            )
            .unwrap();
        let previous_tail = journal.active.as_ref().unwrap().tail.clone();
        let id = journal.id().unwrap().to_owned();
        let path = dir.path().join(format!("{id}.zst"));
        drop(journal);
        let mut partial_frame = pp_core::jsonl_frame::FrameEncoder::new();
        let partial_bytes = partial_frame
            .encode(b"{\"type\":\"custom\",\"customType\":\"pp.native_append\"}\n")
            .unwrap();
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&partial_bytes[..partial_bytes.len() / 2])
            .unwrap();
        let mut restored =
            load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        assert_eq!(restored.checkpoint.model_reference, "fixture/primary");
        assert_eq!(
            serde_json::to_value(&restored.checkpoint.session).unwrap(),
            serde_json::to_value(&session).unwrap()
        );
        assert!(matches!(restored.replay.as_slice(), [ReplayRecord::User(text)] if text == "user"));
        assert_eq!(
            restored.journal.active.as_ref().unwrap().tail,
            previous_tail
        );
        restored.journal.think(ThinkLevel::High).unwrap();
        drop(restored);
        let records: Vec<serde_json::Value> = read_log(&path)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records.last().unwrap()["parentId"], previous_tail.unwrap());
        assert_eq!(
            records
                .iter()
                .filter(|record| record["type"] == "session")
                .count(),
            1
        );
        assert_eq!(
            load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false)
                .unwrap()
                .checkpoint
                .think_level,
            ThinkLevel::High
        );
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::new(
            "fixture".into(),
            Protocol::Completion,
            "system".into(),
            EditMode::Replace,
        );
        let mut journal = SessionJournal::new(dir.path().join("sessions"));
        journal
            .sent(
                &test_metadata(dir.path()),
                (&session).into(),
                &WorkflowState::default(),
                Some("user"),
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        let path = dir.path().join("sessions").join(format!("{id}.zst"));
        let before = fs::read(&path).unwrap();
        journal.event(&AgentEvent::ToolOutputSnapshot {
            id: "call".into(),
            output: "transient tool output".into(),
        });
        journal.event(&AgentEvent::ToolArgumentsDelta {
            tool: "edit".into(),
            index: 0,
            text: "temporary edit arguments".into(),
        });
        // Transient previews do not enter the recoverable journal.
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn context_failed_history_replacement_restores_native_memory_and_disk() {
    use crate::agent::Agent;
    use pp_config::config::ModelCatalog;
    use pp_core::cancellation::CancellationToken;
    use pp_tools::Tools;
    use serde_json::json;
    for protocol in ["completion", "response"] {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(TestServer::start().unwrap());
        let models = dir.path().join("models.yml");
        fs::write(&models, json!({"providers":{"fixture": {"protocol":protocol,"api_key":"fixture-key","base_url":format!("http://{}/v1",server.addr()),"models":{"primary": {"model":"fixture-model"}}}}}).to_string()).unwrap();
        let catalog = ModelCatalog::from_files(&dir.path().join("settings.yml"), &models).unwrap();
        let mut agent = Agent::new(
            catalog,
            Tools::new(dir.path().to_owned(), EditMode::Replace).unwrap(),
            dir.path().join("sessions"),
        )
        .unwrap();
        for index in 0..3 {
            let text = format!("old-{index} {}", "retained-data ".repeat(5000));
            match &mut agent.session {
                Session::Completion(request) => {
                    request.messages.push(
                        serde_json::from_value(json!({"role":"user","content":text})).unwrap(),
                    );
                    request.messages.push(
                        serde_json::from_value(
                            json!({"role":"assistant","content":format!("answer-{index}")}),
                        )
                        .unwrap(),
                    );
                }
                Session::Response(request) => {
                    let InputParam::Items(input) = &mut request.input else {
                        panic!()
                    };
                    input.push(
                        serde_json::from_value(json!({"role":"user","content":text})).unwrap(),
                    );
                    input.push(serde_json::from_value(json!({"type":"message","id":format!("msg-{index}"),"role":"assistant","status":"completed","content":[{"type":"output_text","text":format!("answer-{index}"),"annotations":[],"logprobs":null}]})).unwrap());
                }
            }
        }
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
                &WorkflowState::default(),
                None,
                None,
            )
            .unwrap();
        let id = agent.session_id().unwrap().to_owned();
        let path = agent.journal.dir.join(format!("{id}.zst"));
        let before = fs::read(&path).unwrap();
        let native = serde_json::to_value(&agent.session).unwrap();
        agent.journal.active.as_mut().unwrap().file = File::open(&path).unwrap();
        let worker = Arc::clone(&server);
        let responder = std::thread::spawn(move || {
            let request = worker
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .expect("summary request");
            let body: serde_json::Value = request.json().unwrap();
            // Cache-friendly compaction keeps the main session's tools definitions and bans
            // tool calls through tool_choice="none".
            assert_eq!(body["tool_choice"], "none");
            assert!(
                !body.to_string().contains("old-2"),
                "latest exchange must not enter summary request"
            );
            let sse = if protocol == "completion" {
                format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    json!({"id":"summary","object":"chat.completion.chunk","created":1,"model":"fixture-model","choices":[{"index":0,"delta":{"role":"assistant","content":"short factual summary"},"finish_reason":"stop"}]})
                )
            } else {
                format!(
                    "data: {}\n\n",
                    json!({"type":"response.completed","sequence_number":1,"response":{"id":"summary","object":"response","created_at":1,"model":"fixture-model","status":"completed","output":[{"type":"message","id":"summary-message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"short factual summary","annotations":[],"logprobs":null}]}]}})
                )
            };
            request
                .respond(
                    Response::builder()
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap(),
                )
                .unwrap();
            assert!(
                worker
                    .recv_timeout(std::time::Duration::from_millis(100))
                    .unwrap()
                    .is_none()
            );
        });
        let mut finished = false;
        let error = agent
            .compact(None, &CancellationToken::new(), &mut |event| {
                finished |= matches!(event, AgentEvent::CompactionFinished { .. });
            })
            .unwrap_err()
            .to_string();
        responder.join().unwrap();
        assert!(error.contains("persisting session"), "{error}");
        assert!(
            !finished,
            "failed checkpoint cannot announce compaction success"
        );
        assert_eq!(serde_json::to_value(&agent.session).unwrap(), native);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(agent.journal.check().is_err());
        drop(agent);
        let restored = load_test(
            &dir.path().join("sessions"),
            &dir.path().join("sessions/.locks"),
            Some(&id),
            false,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&restored.checkpoint.session).unwrap(),
            native
        );
    }
}

#[test]
fn write_failure_preserves_settings_and_blocks_requests_until_reset() {
    use crate::agent::Agent;
    use pp_config::config::ModelCatalog;
    use pp_tools::Tools;
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models.yml");
    let server = TestServer::start().unwrap();
    fs::write(&models, serde_json::json!({"providers":{
            "a": {"protocol":"completion","api_key":"fixture", "base_url":format!("http://{}/v1", server.addr()),
             "models":{"one": {"model":"one"},"two": {"model":"two","thinking":{"defaultLevel":"max"}}}},
            "b": {"protocol":"response","api_key":"fixture", "models":{"one": {"model":"other","thinking":{"defaultLevel":"high"}},"two": {"model":"two","thinking":{"defaultLevel":"max"}}}}}}).to_string()).unwrap();
    pp_config::agent_store::initialize(
        dir.path(),
        &pp_core::cancellation::CancellationToken::new(),
    )
    .unwrap();
    for (source, target) in [
        ("a/one", "a/two"),
        ("a/one", "b/one"),
        ("b/one", "b/two"),
        ("b/one", "a/one"),
        ("a/one", "effort"),
    ] {
        fs::write(dir.path().join("settings.yml"), "{}\n").unwrap();
        pp_config::agent_store::AgentStore::open(&dir.path().join("agent.db"))
            .unwrap()
            .set_default_model(source, pp_config::models::ModelThinking::default())
            .unwrap();
        let catalog = ModelCatalog::from_files(&dir.path().join("settings.yml"), &models).unwrap();
        let mut agent = Agent::new(
            catalog,
            Tools::new(dir.path().to_owned(), EditMode::Replace).unwrap(),
            dir.path().join("sessions"),
        )
        .unwrap();
        let original_level = agent.think_level;
        if let Session::Response(request) = &mut agent.session {
            request.reasoning.as_mut().unwrap().summary =
                Some(async_openai::types::responses::ReasoningSummary::Detailed);
        }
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
                &WorkflowState::default(),
                None,
                None,
            )
            .unwrap();
        let path = agent
            .journal
            .dir
            .join(format!("{}.zst", agent.session_id().unwrap()));
        let before = fs::read(&path).unwrap();
        let native = serde_json::to_value(&agent.session).unwrap();
        // A read-only descriptor deterministically rejects writes even as root.
        agent.journal.active.as_mut().unwrap().file = File::open(&path).unwrap();
        let error = if target == "effort" {
            agent
                .set_think_level(ThinkLevel::High)
                .unwrap_err()
                .to_string()
        } else {
            agent.switch_model(target).unwrap_err().to_string()
        };
        assert!(error.contains("persisting session"));
        assert_eq!(agent.current_model.reference, source);
        assert_eq!(serde_json::to_value(&agent.session).unwrap(), native);
        assert_eq!(
            agent
                .set_think_level(ThinkLevel::High)
                .unwrap_err()
                .to_string(),
            error
        );
        assert_eq!(agent.think_level, original_level);
        assert_eq!(serde_json::to_value(&agent.session).unwrap(), native);
        assert_eq!(
            agent
                .continue_session(
                    &pp_core::cancellation::CancellationToken::new(),
                    None,
                    &mut |_| {},
                )
                .unwrap_err()
                .to_string(),
            error
        );
        assert!(
            server
                .recv_timeout(std::time::Duration::from_millis(30))
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        agent.reset();
        assert!(agent.session_id().is_none());
        agent.set_think_level(ThinkLevel::High).unwrap();
        assert_eq!(agent.think_level, ThinkLevel::High);
    }
}

#[test]
fn instruction_loading_and_stats_context_journal_boundaries() {
    for protocol in [Protocol::Completion, Protocol::Response] {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = SessionJournal::new(dir.path().to_owned());
        let metadata = test_metadata(dir.path());
        let session = Session::new("model".into(), protocol, "system".into(), EditMode::Replace);
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                Some("accepted input"),
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        let path = dir.path().join(format!("{id}.zst"));
        // Force a real write failure through a read-only handle; a load that never reached
        // disk must not be reported as success.
        journal.active.as_mut().unwrap().file = File::open(&path).unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "frozen project body").unwrap();
        let mut state = pp_tools::project_instructions::State::new(dir.path());
        state.activate(dir.path().to_owned()).unwrap();
        let mut pending = state.refresh().unwrap();
        let mut reported = Default::default();
        let mut events = Vec::new();
        assert!(
            crate::agent::turn::publish_project_load(
                &mut pending,
                &mut reported,
                &mut journal,
                &mut |event| events.push(event),
            )
            .is_err()
        );
        assert!(events.is_empty());
        assert_eq!(pending[0].content, "frozen project body");
        assert!(reported.is_empty());
        drop(journal);

        let mut restored =
            load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        assert!(!restored.replay.iter().any(|record| matches!(
            record,
            ReplayRecord::Event(AgentEvent::ProjectInstructionsLoaded { .. })
        )));
        crate::agent::turn::publish_project_load(
            &mut pending,
            &mut reported,
            &mut restored.journal,
            &mut |event| events.push(event),
        )
        .unwrap();
        assert!(matches!(
            events.as_slice(),
            [AgentEvent::ProjectInstructionsLoaded { content, path }]
                if content == "frozen project body"
                    && path == &dir.path().join("AGENTS.md").display().to_string()
        ));
        drop(restored);
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        assert!(matches!(
            restored.replay.as_slice(),
            [ReplayRecord::User(user), ReplayRecord::Event(
                AgentEvent::ProjectInstructionsLoaded { content, .. }
            )] if user == "accepted input" && content == "frozen project body"
        ));
    }

    for protocol in [Protocol::Completion, Protocol::Response] {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = SessionJournal::new(dir.path().to_owned());
        let metadata = test_metadata(dir.path());
        let session = Session::new("model".into(), protocol, "system".into(), EditMode::Replace);
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                Some("accepted input"),
                None,
            )
            .unwrap();
        let context = journal.stats_context(&metadata, "task", &[]);
        assert!(context.first_request.load(Ordering::Relaxed));
        let native = match &session {
            Session::Completion(request) => serde_json::to_value(request).unwrap(),
            Session::Response(request) => serde_json::to_value(request).unwrap(),
        };
        assert_eq!(context.capture(&native).unwrap().request, native);
        assert!(
            journal
                .stats_context(&metadata, "task", &[])
                .capture(&native)
                .is_none()
        );
        let id = journal.id().unwrap().to_owned();
        drop(journal);
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false).unwrap();
        assert!(
            restored
                .journal
                .stats_context(&metadata, "task", &[])
                .capture(&native)
                .is_none()
        );
        let mut journal = restored.journal;
        journal.reset();
        assert!(
            journal
                .stats_context(&metadata, "task", &[])
                .capture(&native)
                .is_some()
        );
    }
}
