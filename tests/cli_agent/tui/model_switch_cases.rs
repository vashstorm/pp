use super::*;

#[test]
fn tui_saving_default_preserves_the_stream_until_the_next_request() {
    for protocol in ["completion", "response"] {
        save_default_during_stream(protocol, protocol, false);
        let other = if protocol == "completion" {
            "response"
        } else {
            "completion"
        };
        save_default_during_stream(protocol, other, true);
    }
}

fn save_default_during_stream(protocol: &str, next_protocol: &str, with_tool: bool) {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        config_path(home.path(), "settings.yml"),
        "default_model: fixture/one\n",
    )
    .unwrap();
    std::fs::write(
        config_path(home.path(), "models.yml"),
        json!({"providers":{
            "fixture":slash_provider(&server, "fixture", protocol, json!({"one":{"model":"one"}})),
            "other":slash_provider(&server, "other", next_protocol, json!({"two":{"model":"two"}}))
        }})
        .to_string(),
    )
    .unwrap();

    std::fs::write(home.path().join("marker.txt"), "committed marker").unwrap();
    let mut pty = Pty::start_with_existing_files(home.path());
    pty.ready_model("fixture/one");
    pty.input("keep this prompt\r");
    let (pending, original) = pty.request_at(&server, api_path(protocol));
    assert_eq!(original["model"], "one");
    let mut partial = pending.start_sse().unwrap();
    let first = "answer from the original model";
    streaming_delta(&mut partial, protocol, first);
    pty.text(first);

    pty.function_key('p');
    pty.text("other/two");
    pty.input("other/two");
    pty.model_search("other/two");
    pty.input("\x13");
    pty.text("other/two ");
    pty.input("\x1b");
    pty.wait_for("current stream stays on the original model", |screen| {
        let text = screen.contents();
        text.contains(first)
            && text
                .lines()
                .last()
                .is_some_and(|line| line.contains("fixture/one"))
    });
    no_more(&server);

    if with_tool {
        finish_with_read(&mut partial, protocol, first);
    } else {
        streaming_complete(&mut partial, protocol, first);
    }
    drop(partial);
    if !with_tool {
        pty.completed_after(first);
        pty.ready_model("other/two");
        no_more(&server);
        pty.input("continue the conversation\r");
    }
    let (request, next) = pty.request_at(&server, api_path(next_protocol));
    assert_eq!(next["model"], "two");
    pty.wait_for("next request shows the new default model", |screen| {
        screen
            .contents()
            .lines()
            .last()
            .is_some_and(|line| line.contains("other/two"))
    });
    let history = if next_protocol == "completion" {
        "messages"
    } else {
        "input"
    };
    let items = next[history].as_array().unwrap();
    assert_eq!(next[history].to_string().matches(first).count(), 1);
    if with_tool {
        let last = items.last().unwrap();
        let output = if next_protocol == "completion" {
            result(last, "read-marker")
        } else {
            response_result(last, "read-marker")
        };
        assert!(output.to_string().contains("committed marker"), "{output}");
    } else {
        assert!(items.starts_with(original[history].as_array().unwrap()));
        assert_eq!(next["tools"], original["tools"]);
    }

    let answer = "answer from the new model";
    let mut stream = request.start_sse().unwrap();
    streaming_delta(&mut stream, next_protocol, answer);
    streaming_complete(&mut stream, next_protocol, answer);
    drop(stream);
    pty.completed_after(answer);
    let screen = pty.parser.screen().contents();
    assert!(!screen.contains("Model attempt"), "{screen}");
    pty.input("\x03\x03");
    pty.finish();
    no_more_after_exit(&server);
    let id = saved_session_id(home.path());
    let journal = session_text(
        &home
            .path()
            .join(".pp/agent/sessions")
            .join(format!("{id}.zst")),
    );
    assert!(journal.contains(answer));
    assert!(journal.contains(first));
    assert!(!journal.contains("model_attempt_failed"));
}

fn finish_with_read(partial: &mut SseWriter, protocol: &str, first: &str) {
    let args = json!({"path":"marker.txt"});
    if protocol == "completion" {
        let mut read = call("read-marker", "read", args);
        read["index"] = json!(0);
        partial
            .event(&chat_chunk(json!({"tool_calls":[read]}), None))
            .unwrap();
        partial
            .event(&chat_chunk(json!({}), Some("tool_calls")))
            .unwrap();
        partial.frame("[DONE]").unwrap();
    } else {
        partial
            .event(&json!({
                "type":"response.completed", "sequence_number":1,
                "response":response_body(json!([
                    response_message("msg-live", json!([response_text(first)])),
                    response_call("read-marker", "read", args)
                ]))
            }))
            .unwrap();
    }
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
