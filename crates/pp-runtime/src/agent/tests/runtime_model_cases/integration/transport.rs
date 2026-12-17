use super::*;
use crate::user_input::{Part, UserInput};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;
use tokio_tungstenite::tungstenite::{Message, WebSocket, accept};

fn configured(dir: &std::path::Path, protocol: &str, addr: &str, transport: Value) -> Agent {
    let mut agent = runtime_input_agent(dir, protocol, addr, "");
    let path = dir.join("models.yml");
    let mut file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    file["provider_transport"] = json!({"fixture":transport});
    std::fs::write(path, file.to_string()).unwrap();
    agent.reload_models().unwrap();
    agent.switch_model("fixture/one").unwrap();
    agent
}

fn connection(listener: &TcpListener) -> WebSocket<TcpStream> {
    let (tcp, _) = listener.accept().unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
    accept(tcp).unwrap()
}
fn read(socket: &mut WebSocket<TcpStream>) -> Value {
    let frame = socket.read().unwrap();
    let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "response.create");
    assert_eq!(body["store"], false);
    assert!(body.get("stream").is_none());
    body
}

fn done(socket: &mut WebSocket<TcpStream>, id: &str, tool: bool) {
    let item = if tool {
        json!({"type":"function_call","id":"fc-1","call_id":"call-1","name":"bash","arguments":r#"{"command":"printf x >> count; echo success"}"#,"status":"completed"})
    } else {
        json!({"type":"message","id":format!("msg-{id}"),"role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":"reply","annotations":[],"logprobs":null}]})
    };
    let event = json!({"type":"response.completed","sequence_number":1,
        "response":{"id":id,"object":"response","created_at":1,"model":"one","status":"completed","output":[item],
        "usage":{"input_tokens":100,"output_tokens":3,"total_tokens":103,"input_tokens_details":{"cached_tokens":20},"output_tokens_details":{"reasoning_tokens":0}}}});
    socket
        .send(Message::Text(event.to_string().into()))
        .unwrap();
}

fn append_image(agent: &mut Agent, marker: &str, len: usize) {
    turn::append_input_to(
        &mut agent.session,
        &UserInput {
            parts: vec![
                Part::Text(format!("caption {marker}")),
                Part::Image(format!("data:image/png;base64,{marker}{}", "A".repeat(len)).into()),
            ],
            ..Default::default()
        },
    );
}

#[test]
fn websocket_incremental_tools_tasks_and_missing_response_resync() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut agent = configured(
        dir.path(),
        "response",
        &listener.local_addr().unwrap().to_string(),
        json!({"websocket":true}),
    );
    append_image(&mut agent, "AAAA", 4096);
    let server = std::thread::spawn(move || {
        let mut socket = connection(&listener);
        let full = read(&mut socket);
        assert!(full.get("previous_response_id").is_none());
        assert!(full.to_string().contains("data:image/png"));
        done(&mut socket, "r1", true);
        let delta = read(&mut socket);
        assert_eq!(delta["previous_response_id"], "r1");
        assert_eq!(delta["input"][0]["type"], "function_call_output");
        assert_eq!(delta["input"][0]["call_id"], "call-1");
        assert!(!delta.to_string().contains("data:image/png"));
        assert_eq!(delta["instructions"], full["instructions"]);
        assert_eq!(delta["tools"], full["tools"]);
        done(&mut socket, "r2", false);
        let next = read(&mut socket);
        assert_eq!(next["previous_response_id"], "r2");
        assert_eq!(next["input"].as_array().unwrap().len(), 1);
        assert!(next["input"].to_string().contains("next task"));
        socket
            .send(Message::Text(
                json!({"type":"error","status":400,"error":{"code":"previous_response_not_found"}})
                    .to_string()
                    .into(),
            ))
            .unwrap();
        drop(socket);
        let mut socket = connection(&listener);
        let resync = read(&mut socket);
        assert!(resync.get("previous_response_id").is_none());
        let history = resync["input"].to_string();
        assert_eq!(history.matches("next task").count(), 1);
        assert_eq!(history.matches("function_call_output").count(), 1);
        assert!(history.contains("data:image/png"));
        done(&mut socket, "r3", false);
        let mut socket = connection(&listener);
        let fresh = read(&mut socket);
        assert!(fresh.get("previous_response_id").is_none());
        assert!(!fresh["input"].to_string().contains("data:image/png"));
        done(&mut socket, "r4", false);
    });
    let token = CancellationToken::new();
    agent.run("run once", &token, None, &mut |_| {}).unwrap();
    agent.run("next task", &token, None, &mut |_| {}).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("count")).unwrap(),
        "x"
    );
    assert_eq!(agent.context_usage().unwrap().session_output_tokens, 9);
    agent.reset();
    agent.run("fresh", &token, None, &mut |_| {}).unwrap();
    server.join().unwrap();
}

#[test]
fn websocket_unsupported_handshake_uses_http_without_probe_loop() {
    use axum::{body::Body, response::Response};
    let dir = tempfile::tempdir().unwrap();
    let server = Arc::new(TestServer::start().unwrap());
    let mut agent = configured(
        dir.path(),
        "response",
        &server.addr().to_string(),
        json!({"websocket":true}),
    );
    let worker = server.clone();
    let handle = std::thread::spawn(move || {
        let recv = || {
            worker
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap()
        };
        recv()
            .respond(Response::builder().status(404).body(Body::empty()).unwrap())
            .unwrap();
        for _ in 0..2 {
            let request = recv();
            let body = request.json().unwrap();
            assert!(body.get("previous_response_id").is_none());
            assert_eq!(body["stream"], true);
            final_for("response", request, "ok", true);
        }
    });
    for prompt in ["first", "second"] {
        agent
            .run(prompt, &CancellationToken::new(), None, &mut |_| {})
            .unwrap();
    }
    handle.join().unwrap();
}

#[test]
fn transport_budget_is_sticky_across_tasks_and_keeps_originals() {
    for protocol in ["completion", "response"] {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(TestServer::start().unwrap());
        let mut agent = configured(
            dir.path(),
            protocol,
            &server.addr().to_string(),
            json!({"max_request_bytes":650000}),
        );
        for marker in ["AAAA", "BBBB", "CCCC", "DDDD", "EEEE"] {
            append_image(&mut agent, marker, 150000);
            seed_exchange(&mut agent, "look", "seen");
        }
        seed_session(&mut agent, "ready");
        let worker = server.clone();
        let handle = std::thread::spawn(move || {
            let mut previous: Option<Vec<Value>> = None;
            for _ in 0..2 {
                let req = worker
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let body = req.json().unwrap();
                assert!(body.to_string().len() <= 650000);
                let field = if protocol == "response" {
                    "input"
                } else {
                    "messages"
                };
                let history = body[field].as_array().unwrap();
                let text = body[field].to_string();
                assert!(text.contains("caption AAAA") && !text.contains("base64,AAAA"));
                assert!(text.contains("base64,DDDD") && text.contains("base64,EEEE"));
                if let Some(prefix) = previous {
                    assert!(history.starts_with(&prefix));
                }
                previous = Some(history.clone());
                final_for(protocol, req, "done", true);
            }
        });
        for prompt in ["check images", "more"] {
            agent
                .run(prompt, &CancellationToken::new(), None, &mut |_| {})
                .unwrap();
        }
        handle.join().unwrap();
        assert_eq!(
            serde_json::to_string(&agent.session)
                .unwrap()
                .matches("data:image/png")
                .count(),
            5
        );
    }
}

#[test]
fn transport_budget_large_history_stays_native_and_wire_has_headroom() {
    let dir = tempfile::tempdir().unwrap();
    let server = Arc::new(TestServer::start().unwrap());
    let mut agent = configured(
        dir.path(),
        "response",
        &server.addr().to_string(),
        json!({"max_request_bytes":28*1024*1024}),
    );
    for idx in 0..34 {
        append_image(&mut agent, &format!("{idx:04}"), 1536 * 1024);
        seed_exchange(&mut agent, "describe", "ok");
        // Journal incrementally as real turns do. Each log frame has an independent byte limit.
        seed_session(&mut agent, "ready");
    }
    let worker = server.clone();
    let handle = std::thread::spawn(move || {
        let req = worker
            .recv_timeout(Duration::from_secs(20))
            .unwrap()
            .unwrap();
        let bytes = req.body().len();
        let text = std::str::from_utf8(req.body()).unwrap();
        let retained = text.matches("data:image/png").count();
        assert!(text.contains("base64,0033") && text.contains("base64,0032"));
        assert!(!text.contains("base64,0000") && text.contains("caption 0000"));
        final_for("response", req, "done", true);
        (bytes, retained)
    });
    let before = agent.context_usage().unwrap();
    agent
        .run("continue", &CancellationToken::new(), None, &mut |_| {})
        .unwrap();
    let (bytes, retained) = handle.join().unwrap();
    assert!(bytes <= 28 * 1024 * 1024 * 4 / 5);
    assert_eq!(retained, 14);
    assert!(agent.context_usage().unwrap().estimated_tokens >= before.estimated_tokens);
    let Session::Response(request) = &agent.session else {
        unreachable!()
    };
    let InputParam::Items(items) = &request.input else {
        unreachable!()
    };
    let originals = items.iter().filter(|item| match item {
        InputItem::EasyMessage(message) => matches!(&message.content,
            async_openai::types::responses::EasyInputContent::ContentList(parts)
            if parts.iter().any(|part|matches!(part,async_openai::types::responses::InputContent::InputImage(_)))),
        _ => false,
    });
    assert_eq!(originals.count(), 34);
}

#[test]
fn transport_budget_rejects_oversize_current_input_without_sending() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start().unwrap();
    let mut agent = configured(
        dir.path(),
        "response",
        &server.addr().to_string(),
        json!({"max_request_bytes":100000}),
    );
    append_image(&mut agent, "AAAA", 150000);
    let err = agent
        .run(
            "retain current",
            &CancellationToken::new(),
            None,
            &mut |_| {},
        )
        .unwrap_err();
    assert!(err.to_string().contains("100000"));
    assert!(server.try_recv().unwrap().is_none());
    assert!(agent.session_id().is_some());
    assert!(
        serde_json::to_string(&agent.session)
            .unwrap()
            .contains("data:image/png")
    );
}

#[test]
fn websocket_disconnect_rebuilds_full_input_and_cancel_discards_connection() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut agent = configured(
        dir.path(),
        "response",
        &listener.local_addr().unwrap().to_string(),
        json!({"websocket":true}),
    );
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let server = std::thread::spawn(move || {
        let mut socket = connection(&listener);
        read(&mut socket);
        done(&mut socket, "first", false);
        assert_eq!(read(&mut socket)["previous_response_id"], "first");
        drop(socket);
        let mut socket = connection(&listener);
        let body = read(&mut socket);
        assert!(body.get("previous_response_id").is_none());
        assert!(body["input"].to_string().contains("original"));
        done(&mut socket, "alternate", false);
        assert_eq!(read(&mut socket)["previous_response_id"], "alternate");
        stop.cancel();
        let mut socket = connection(&listener);
        assert!(read(&mut socket).get("previous_response_id").is_none());
        done(&mut socket, "final", false);
    });
    let token = CancellationToken::new();
    agent.run("original", &token, None, &mut |_| {}).unwrap();
    agent.run("follow up", &token, None, &mut |_| {}).unwrap();
    assert_eq!(
        agent.run("cancel", &cancel, None, &mut |_| {}).unwrap(),
        RunOutcome::Cancelled
    );
    agent.run("resume", &token, None, &mut |_| {}).unwrap();
    server.join().unwrap();
}
