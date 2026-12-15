use super::*;

#[test]
fn tui_saving_default_restarts_the_in_flight_request_from_the_model_picker() {
    for protocol in ["completion", "response"] {
        restart_default_request(protocol);
    }
}

fn restart_default_request(protocol: &str) {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        config_path(home.path(), "settings.yml"),
        "default_model: fixture/one\n",
    )
    .unwrap();
    std::fs::write(
        config_path(home.path(), "models.yml"),
        json!({"providers":{"fixture":slash_provider(&server, "fixture", protocol, json!({
            "one":{"model":"one"}, "two":{"model":"two"}
        }))}})
        .to_string(),
    )
    .unwrap();

    let mut pty = Pty::start_with_existing_files(home.path());
    pty.ready_model("fixture/one");
    pty.input("keep this prompt\r");
    let (pending, original) = pty.request_at(&server, api_path(protocol));
    assert_eq!(original["model"], "one");
    let mut partial = pending.start_sse().unwrap();
    let unfinished = "unfinished answer from the old model";
    streaming_delta(&mut partial, protocol, unfinished);
    pty.text(unfinished);

    pty.function_key('p');
    pty.text("fixture/two");
    pty.input("fixture/two");
    pty.model_search("fixture/two");
    pty.input("\x13");
    let (request, restarted) = pty.request_at(&server, api_path(protocol));
    assert_eq!(restarted["model"], "two");
    let history = if protocol == "completion" {
        "messages"
    } else {
        "input"
    };
    assert_eq!(restarted[history], original[history]);
    assert_eq!(restarted["tools"], original["tools"]);
    drop(partial);
    pty.wait_for(
        "running status line shows the new default model",
        |screen| {
            screen
                .contents()
                .lines()
                .last()
                .is_some_and(|line| line.contains("fixture/two"))
        },
    );
    pty.input("\x1b");
    let answer = "default switch finished the same task";
    let mut stream = request.start_sse().unwrap();
    streaming_delta(&mut stream, protocol, answer);
    streaming_complete(&mut stream, protocol, answer);
    drop(stream);
    pty.completed_after(answer);
    let screen = pty.parser.screen().contents();
    assert!(!screen.contains("Model attempt"), "{screen}");
    assert!(!screen.contains(unfinished), "{screen}");
    pty.input("\x03");
    pty.finish();
    let id = saved_session_id(home.path());
    let journal = session_text(
        &home
            .path()
            .join(".pp/agent/sessions")
            .join(format!("{id}.zst")),
    );
    assert!(journal.contains(answer));
    assert!(!journal.contains(unfinished));
    assert!(!journal.contains("model_attempt_failed"));
}

#[test]
fn tui_model_switch_safe_boundary_and_failure() {
    let a = server();
    let b = server();
    let bad = server();
    let dir = tempfile::tempdir().unwrap();
    let mut broken = slash_provider(
        &bad,
        "bad",
        "response",
        json!({"broken":{"model":"vendor-broken"}}),
    );
    broken["api_key"] = json!("tui-secret-marker\ninvalid-header");
    let models = json!({"providers": {
        "a": slash_provider(&a, "a", "completion", json!({
            "primary": {"model":"vendor-a"}})),
        "gateway": slash_provider(&b, "gateway", "completion", json!({
            "team/secondary": {"model":"vendor-b"}})),
        "bad": broken
    }})
    .to_string();
    std::fs::write(
        config_path(dir.path(), "settings.yml"),
        r#"{"default_model":"a/primary"}"#,
    )
    .unwrap();
    std::fs::write(config_path(dir.path(), "models.yml"), models).unwrap();
    let mut pty = Pty::start_with_existing_files(dir.path());
    pty.ready_model("a/primary");
    pty.input("hold busy history\r");
    let (pending, first) = pty.request(&a);
    pty.input("/models gateway/team/secondary\r");
    pty.text("Select effort · gateway/team/secondary");
    pty.input("\r");
    pty.text("pending next request");
    pty.input("draft-中");
    pty.draft("draft-中");
    no_more(&a);
    no_more(&b);
    no_more(&bad);
    final_reply(pending, "busy history retained");
    pty.text("busy history retained");
    pty.completed();
    pty.ready_model("gateway/team/secondary");
    pty.draft("draft-中");
    no_more(&a);
    no_more(&b);
    pty.input("\x01\x0b");
    pty.input("after busy switch\r");
    let (request, body) = pty.request(&b);
    assert_eq!(authorization(&request), "Bearer gateway-key");
    assert_eq!(body["model"], "vendor-b");
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(&messages[..2], first["messages"].as_array().unwrap());
    slash_assert_message(&messages[2], "assistant", "busy history retained");
    slash_assert_message(&messages[3], "user", "after busy switch");
    assert_eq!(messages.len(), 4);
    let history = messages.clone();
    final_reply(request, "busy switch retained");
    pty.text("busy switch retained");
    pty.completed();
    pty.ready_model("gateway/team/secondary");

    pty.input("/model bad/broken\r");
    pty.text("Select effort · bad/broken");
    pty.input("\r");
    pty.wait_for("failed switch is a red local error popup", |screen| {
        notification_bounds(screen, "Error", vt100::Color::Rgb(224, 108, 117)).is_some()
            && screen.contents().to_lowercase().contains("header")
    });
    pty.ready_model("gateway/team/secondary");
    no_more(&a);
    no_more(&b);
    no_more(&bad);
    pty.input("after failed switch\r");
    let (request, body) = pty.request(&b);
    assert_eq!(authorization(&request), "Bearer gateway-key");
    assert_eq!(body["model"], "vendor-b");
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(&messages[..history.len()], history.as_slice());
    slash_assert_message(&messages[4], "assistant", "busy switch retained");
    slash_assert_message(&messages[5], "user", "after failed switch");
    assert_eq!(messages.len(), 6);
    final_reply(request, "failed switch history retained");
    pty.text("failed switch history retained");
    pty.ready_model("gateway/team/secondary");
    for secret in [
        "tui-secret-marker",
        "invalid-header",
        "a-key",
        "gateway-key",
    ] {
        assert!(
            !String::from_utf8_lossy(&pty.raw).contains(secret),
            "TUI leaked {secret}"
        );
    }

    pty.input("exit with model request pending\r");
    let (pending, body) = pty.request(&b);
    assert_eq!(body["model"], "vendor-b");
    slash_assert_message(
        body["messages"].as_array().unwrap().last().unwrap(),
        "user",
        "exit with model request pending",
    );
    pty.input("/quit\r");
    pty.finish();
    drop(pending);
    no_more(&a);
    no_more(&b);
    no_more(&bad);
}
