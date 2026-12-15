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
