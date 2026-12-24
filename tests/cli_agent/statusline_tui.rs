fn statusline_home(server: &TestServer, protocol: &str, fast: bool) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let other = if protocol == "completion" {
        "response"
    } else {
        "completion"
    };
    let role = if fast {
        "  fast: {model: title/fast, effort: none}\n"
    } else {
        ""
    };
    std::fs::write(config_path(home.path(), "settings.yml"), format!("default_model: main/primary\nrate_limit_retry_budget_seconds: 0\nauto_compact: false\nmodel_roles:\n  slow: {{model: main/primary, effort: none}}\n{role}")).unwrap();
    let model = |name: &str, rate: f64| json!({"model":name,"context_window":40000,"cost":{"input":rate,"cacheRead":rate,"cacheWrite":rate,"output":rate}});
    std::fs::write(config_path(home.path(), "models.yml"), json!({"providers":{
        "main":slash_provider(server,"main",protocol,json!({"primary":model("main-model",1.0)})),
        "title":slash_provider(server,"title",other,json!({"fast":model("title-model",2.0)}))
    }}).to_string()).unwrap();
    home
}

fn statusline_start(server: &TestServer, protocol: &str, fast: bool) -> (tempfile::TempDir, Pty) {
    let home = statusline_home(server, protocol, fast);
    let mut pty = Pty::start_with_args(home.path(), home.path(), &["--yolo"]);
    pty.ready();
    pty.resize(30, 180);
    (home, pty)
}

fn statusline_reply_usage(request: CapturedRequest, protocol: &str, text: &str) {
    let mut stream = request.start_sse().unwrap();
    streaming_delta(&mut stream, protocol, text);
    context_tui_stream_usage(&mut stream, protocol, text);
    stream.finish();
}

fn statusline_requests(fixture: &TestServer) -> ((CapturedRequest, Value), (CapturedRequest, Value)) {
    let first = receive_raw(fixture);
    let second = receive_raw(fixture);
    if is_task_title(&first.1) {
        assert!(!is_task_title(&second.1));
        (second, first)
    } else {
        assert!(is_task_title(&second.1));
        (first, second)
    }
}

#[test]
fn statusline_out_accumulates_session_usage_across_requests_both_protocols() {
    for protocol in ["completion", "response"] {
        let fixture = server();
        let (_home, mut pty) = statusline_start(&fixture, protocol, false);
        pty.input("live out task\r");
        let (main, _) = receive_at(&fixture, api_path(protocol));
        let mut stream = main.start_sse().unwrap();
        // A 19-byte body; while this request has not terminated, out can only come from the byte estimate.
        streaming_delta(&mut stream, protocol, "statusline-live-out");
        pty.text("statusline-live-out");
        pty.wait_for(
            "out grows in real time with the bytes received while generating",
            |screen| screen.contents().contains("\u{f04e2} —/7"),
        );
        context_tui_stream_usage(&mut stream, protocol, "statusline-live-out");
        stream.finish();
        pty.completed_after("statusline-live-out");
        pty.wait_for(
            "after the first request completes out equals the session total",
            |screen| screen.contents().contains("\u{f04e2} 12K/300"),
        );
        // The second request in the same session: out stacks onto the previous 300 instead of restarting
        // from this request's usage.
        pty.input("second out task\r");
        let (main, _) = receive_at(&fixture, api_path(protocol));
        statusline_reply_usage(main, protocol, "statusline-second-out");
        pty.completed_after("statusline-second-out");
        pty.wait_for(
            "after the second request out accumulates for the whole session",
            |screen| screen.contents().contains("\u{f04e2} 12K/600"),
        );
        pty.input("/new\r");
        pty.wait_for(
            "a new session clears accumulated output and hides the no-data metrics row",
            |screen| {
                let text = screen.contents();
                !text.contains('\u{f04e2}') && !text.contains('\u{e62a}')
            },
        );
        pty.input("\x03\x03");
        pty.finish();
        no_more(&fixture);
    }
}

fn statusline_reasoning(id: &str, summaries: &[&str]) -> Value {
    let summary: Vec<_> = summaries
        .iter()
        .map(|text| json!({"type":"summary_text","text":text}))
        .collect();
    json!({"type":"reasoning","id":id,"summary":summary,"status":"completed"})
}

fn statusline_response(request: CapturedRequest, output: Value) {
    let mut response = response_body(output);
    response["usage"] = json!({
        "input_tokens":12000,
        "input_tokens_details":{"cached_tokens":40,"cache_write_tokens":120},
        "output_tokens":300,
        "output_tokens_details":{"reasoning_tokens":50},
        "total_tokens":12300
    });
    let mut stream = request.start_sse().unwrap();
    stream
        .event(&json!({
            "type":"response.completed","sequence_number":0,"response":response
        }))
        .unwrap();
    stream.finish();
}

#[test]
fn task_status_title_uses_fast_role_in_both_protocols_and_preserves_cost() {
    for (protocol, title_protocol) in [("response", "completion"), ("completion", "response")] {
        scenario_task_status_title_uses_fast_role(protocol, title_protocol);
    }
}

fn scenario_task_status_title_uses_fast_role(protocol: &str, title_protocol: &str) {
    let fixture = server();
    let (home, mut pty) = statusline_start(&fixture, protocol, true);
    pty.input("fix session history sqlite\r");
    // Both requests arrive before the fixture replies, regardless of their arrival order.
    let ((main, body), (title, title_body)) = statusline_requests(&fixture);
    assert_eq!(body["model"], "main-model");
    assert_eq!(main.target(), api_path(protocol));
    assert_eq!(title_body["model"], "title-model");
    assert_eq!(title.target(), api_path(title_protocol));
    assert!(title_body.get("max_output_tokens").is_none());
    assert!(title_body.get("max_completion_tokens").is_none());
    assert!(title_body.get("max_tokens").is_none());
    assert!(title_body["tools"].is_null());
    assert!(title_body["tool_choice"].is_null());
    assert!(task_title_instructions(&title_body).unwrap().contains("128 tokens"));

    statusline_reply_usage(title, title_protocol, "Fix session history");
    pty.wait_for(
        "the fast title and its cost appear before the main reply",
        |screen| {
            let text = screen.contents();
            text.contains("\u{f09a9} Fix session history")
                && text.contains("0.025")
                && text.contains("\u{f04e2} —/—")
        },
    );
    assert!(context_tui_speed(pty.parser.screen()).is_none());
    if protocol == "response" {
        statusline_response(
            main,
            json!([
                statusline_reasoning("rs-main", &["Verify updates"]),
                response_message(
                    "msg-final",
                    json!([response_text("statusline-main-answer")])
                )
            ]),
        );
    } else {
        statusline_reply_usage(main, protocol, "statusline-main-answer");
    }
    pty.completed_after("statusline-main-answer");
    pty.wait_for(
        "the fast title persists and its cost is added once",
        |screen| {
            let text = screen.contents();
            text.contains("\u{f09a9} Fix session history")
                && text.contains("0.037")
                && text.contains("\u{f04e2} 12K/300")
        },
    );
    let screen = pty.parser.screen();
    let (row, col) = context_tui_locate(screen, "0.037").unwrap();
    assert_eq!(
        screen.cell(row, col).unwrap().fgcolor(),
        vt100::Color::Idx(1)
    );
    let (title_row, title_col) =
        context_tui_locate(screen, "\u{f09a9} Fix session history").unwrap();
    assert_eq!(title_row, row);
    assert_eq!(
        screen.cell(row, title_col).unwrap().fgcolor(),
        vt100::Color::Rgb(254, 188, 56)
    );

    let db = rusqlite::Connection::open(home.path().join(".pp/stats/stats.db")).unwrap();
    let requests: Vec<(String, String, String)> = db
        .prepare("SELECT purpose,model_reference,session_file FROM requests ORDER BY purpose")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let [(main_purpose, main_model, main_file), (title_purpose, title_model, title_file)] =
        requests.as_slice()
    else {
        panic!("expected one main request and one fast title request: {requests:?}");
    };
    assert_eq!(
        (main_purpose.as_str(), main_model.as_str()),
        ("task", "main/primary")
    );
    assert_eq!(
        (title_purpose.as_str(), title_model.as_str()),
        ("task_title", "title/fast")
    );
    assert_eq!(title_file, main_file);
    assert!(!session_text(Path::new(main_file)).contains("Fix session history"));
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM request_contexts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );

    pty.input("start a separate task\r");
    let ((main, body), (_pending_title, _)) = statusline_requests(&fixture);
    assert!(!body.to_string().contains("Fix session history"));
    statusline_reply_usage(main, protocol, "statusline-answer-without-summary");
    pty.completed_after("statusline-answer-without-summary");
    assert!(!pty.parser.screen().contents().contains('\u{f09a9}'));

    pty.input("/new\r");
    pty.wait_for("a new session hides the title and metrics", |screen| {
        let text = screen.contents();
        !text.contains([
            '\u{e62a}',
            '\u{f04e2}',
            '\u{f09a9}',
            '\u{f01c1}',
            '\u{f051b}',
        ])
    });
    pty.input("\x03\x03");
    pty.finish();
    no_more(&fixture);
}
