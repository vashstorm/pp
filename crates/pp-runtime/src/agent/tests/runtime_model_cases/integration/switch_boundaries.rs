use super::*;
use std::time::Duration;

#[test]
fn model_switch_during_request_preparation_routes_the_committed_tool_batch_once() {
    for protocol in ["completion", "response"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("marker.txt"), "committed marker").unwrap();
        let server = Arc::new(TestServer::start().unwrap());
        let address = server.addr().to_string();
        let mut agent = runtime_input_agent(dir.path(), protocol, &address, "");
        add_other_provider(dir.path(), protocol, &address);
        agent.reload_models().unwrap();
        let service = control(&agent);
        agent.runtime_models = Some(Binding::main(service.registry.clone()));
        // Keep the server alive until the agent has consumed the final SSE frame.
        let worker = Arc::clone(&server);
        let responder = std::thread::spawn(move || {
            let receive = || {
                worker
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .unwrap()
            };
            let first = receive();
            assert_eq!(first.json().unwrap()["model"], "one");
            tool_batch_for(
                protocol,
                first,
                &[
                    ("bash", r#"{"command":"printf x >> runs; cat marker.txt"}"#),
                    ("read", r#"{"path":"marker.txt"}"#),
                ],
            );
            let next = receive();
            let body: Value = next.json().unwrap();
            final_for(protocol, next, "done", true);
            body
        });
        let mut finished = false;
        let mut updates = 0;
        let outcome = agent
            .run(
                "inspect marker",
                &CancellationToken::new(),
                None,
                &mut |event| {
                    match event {
                        AgentEvent::ToolFinished { .. } => finished = true,
                        AgentEvent::ContextUpdated { .. } if finished => {
                            // The first update follows commit. The second is the next request's estimate.
                            updates += 1;
                            if updates == 2 {
                                assert!(service.submit(Change::Override(selection(
                                    "other/two",
                                    ThinkLevel::High
                                ))));
                                service.flush();
                            }
                        }
                        _ => {}
                    }
                },
            )
            .unwrap();
        assert_eq!(outcome, RunOutcome::Completed);
        let body = responder.join().unwrap();
        assert!(server.try_recv().unwrap().is_none());
        assert_eq!(body["model"], "two");
        assert_eq!(request_effort(protocol, &body), "high");
        let history = body.to_string();
        assert_eq!(history.matches("committed marker").count(), 2);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("runs")).unwrap(),
            "x"
        );
    }
}

#[test]
fn fallback_payload_limit_omits_only_old_wire_images_and_keeps_session_usage() {
    use crate::user_input::{Part, UserInput};
    use axum::{body::Body, response::Response};

    const OLD: &str = "data:image/png;base64,b2xk";
    const RECENT: &str = "data:image/png;base64,bmV3";

    for protocol in ["completion", "response"] {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(TestServer::start().unwrap());
        let address = server.addr().to_string();
        let mut agent = runtime_input_agent(dir.path(), protocol, &address, "");
        add_other_provider(dir.path(), protocol, &address);
        let path = dir.path().join("models.yml");
        let mut models: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for (provider, model) in [("fixture", "one"), ("other", "two")] {
            models["providers"][provider]["models"][model]["context_window"] = json!(1_000_000);
        }
        std::fs::write(path, models.to_string()).unwrap();
        agent.reload_models().unwrap();
        agent.switch_model("fixture/one").unwrap();
        agent
            .save_model_role(
                ModelRole::Default,
                Some(RoleAssignment {
                    enabled: true,
                    model: "fixture/one".into(),
                    effort: ThinkLevel::None,
                    fallback: Some(RoleModel {
                        model: "other/two".into(),
                        effort: ThinkLevel::None,
                    }),
                }),
            )
            .unwrap();

        for (image, label) in [(OLD, "old caption"), (RECENT, "recent caption")] {
            turn::append_input_to(
                &mut agent.session,
                &UserInput {
                    parts: vec![Part::Text(label.into()), Part::Image(image.into())],
                    ..Default::default()
                },
            );
            seed_exchange(&mut agent, "describe", "description");
        }
        seed_exchange(&mut agent, "continue", "continued");
        seed_session(&mut agent, "committed");
        let worker = Arc::clone(&server);
        let responder = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for status in [429, 413, 200, 200] {
                let request = worker
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                requests.push(request.json().unwrap());
                if status == 200 {
                    final_for(protocol, request, "done", true);
                } else {
                    let body = if status == 413 {
                        r#"{"error":{"code":"request_too_large","message":"Request body exceeds 32 MB"}}"#
                    } else {
                        "rate limited"
                    };
                    request
                        .respond(
                            Response::builder()
                                .status(status)
                                .body(Body::from(body))
                                .unwrap(),
                        )
                        .unwrap();
                }
            }
            requests
        });
        let mut usage = None;
        let mut sent = Vec::new();
        agent
            .run(
                "first task",
                &CancellationToken::new(),
                None,
                &mut |event| match event {
                    AgentEvent::ContextUpdated { usage: update } => usage = Some(update),
                    AgentEvent::ModelRequestStarted => sent.push(usage.unwrap()),
                    AgentEvent::CompactionStarted { .. } => panic!("unexpected compaction"),
                    _ => {}
                },
            )
            .unwrap();
        agent
            .run("next task", &CancellationToken::new(), None, &mut |_| {})
            .unwrap();
        let requests = responder.join().unwrap();
        assert_eq!(sent.len(), 3);
        assert!(sent.iter().all(|u| u.context_window == Some(1_000_000)));
        assert_eq!(sent[1].estimated_tokens, sent[2].estimated_tokens);
        assert_eq!(sent[0].percent(), sent[2].percent());
        for (body, (model, keep_old)) in
            requests
                .iter()
                .zip([("one", true), ("two", true), ("two", false), ("one", true)])
        {
            assert_eq!(body["model"], model);
            let text = body.to_string();
            assert_eq!(text.contains(OLD), keep_old);
            assert!(text.contains("old caption") && text.contains(RECENT));
            assert_eq!(text.matches("first task").count(), 1);
        }
    }
}

#[test]
fn payload_limit_retries_only_once_and_only_with_removable_images() {
    use crate::user_input::{Part, UserInput};
    use axum::{body::Body, response::Response};

    for (old_image, attempts) in [(false, 1), (true, 2)] {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(TestServer::start().unwrap());
        let mut agent = runtime_input_agent(dir.path(), "response", &server.addr().to_string(), "");
        let image = UserInput {
            parts: vec![Part::Image("data:image/png;base64,YWJj".into())],
            ..Default::default()
        };
        if old_image {
            turn::append_input_to(&mut agent.session, &image);
        }
        for _ in 0..3 {
            seed_exchange(&mut agent, "question", "answer");
        }
        turn::append_input_to(&mut agent.session, &image);
        seed_session(&mut agent, "committed");
        let worker = Arc::clone(&server);
        let responder = std::thread::spawn(move || {
            for _ in 0..attempts {
                let request = worker
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                request
                    .respond(Response::builder().status(413).body(Body::empty()).unwrap())
                    .unwrap();
            }
        });
        let error = agent
            .run("continue", &CancellationToken::new(), None, &mut |event| {
                assert!(!matches!(event, AgentEvent::CompactionStarted { .. }));
            })
            .unwrap_err();
        responder.join().unwrap();
        assert!(pp_llm::retry::is_payload_too_large(&error));
        assert!(server.try_recv().unwrap().is_none());
        let history = serde_json::to_string(&agent.session).unwrap();
        assert_eq!(history.matches("data:image/png").count(), attempts);
    }
}
