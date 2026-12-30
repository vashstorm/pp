fn diff_blocks_stream_delta(
    stream: &mut SseWriter,
    protocol: &str,
    name: &str,
    call_id: &str,
    item_id: &str,
    text: &str,
    first: bool,
) {
    if protocol == "completion" {
        let function = if first { json!({"name":name,"arguments":text}) } else { json!({"arguments":text}) };
        let mut call = json!({"index":0,"function":function});
        if first {
            call["id"] = json!(call_id);
            call["type"] = json!("function");
        }
        stream.event(&chat_chunk(json!({"tool_calls":[call]}), None)).unwrap();
    } else {
        if first {
            stream.event(&json!({"type":"response.output_item.added","sequence_number":0,"output_index":0,
                "item":{"type":"function_call","id":item_id,"call_id":call_id,"name":name,"arguments":""}})).unwrap();
        }
        stream.event(&json!({"type":"response.function_call_arguments.delta","sequence_number":1,
            "output_index":0,"item_id":item_id,"delta":text})).unwrap();
    }
}

#[test]
fn edit_preview_tui_streams_before_commit_both_protocols_and_edit_modes() {
    let protocol = "response";
        for mode in ["replace", "hashline"] {
            let provider = server();
            let home = tempfile::tempdir().unwrap();
            let project = tempfile::tempdir().unwrap();
            std::fs::write(config_path(home.path(), "settings.yml"), diff_blocks_settings(mode)).unwrap();
            std::fs::write(config_path(home.path(), "models.yml"), response_models(&provider, Some(protocol))).unwrap();
            let target = project.path().join("demo.txt");
            std::fs::write(&target, "old\nkeep\n").unwrap();
            let mut pty = Pty::start_with_args(project.path(), home.path(), &["--yolo"]);
            pty.ready();
            pty.input("stream-edit-task\r");
            let path = api_path(protocol);
            let (mut request, _) = pty.request_at(&provider, path);
            let args = if mode == "replace" {
                json!({"path":"demo.txt","edits":[{"oldText":"old","newText":"typing-中-READY"}]})
            } else {
                diff_blocks_calls_reply(request, protocol, json!([diff_blocks_call(protocol, "read-anchor", "read", json!({"path":"demo.txt"}))]));
                let body;
                (request, body) = pty.request_at(&provider, path);
                let result = diff_blocks_tool_result(&body, protocol, "read-anchor");
                let header = result["content"].as_str().unwrap().lines().next().unwrap();
                json!({"input":format!("{header}\nPUT 1.=1:\n+typing-中-READY")})
            };
            let arguments = args.to_string();
            let split = arguments.find("-READY").unwrap();
            let end = split + "-READY".len();
            let mut stream = request.start_sse().unwrap();
            diff_blocks_stream_delta(
                &mut stream,
                protocol,
                "edit",
                "stream-edit",
                "fc-edit",
                &arguments[..split],
                true,
            );
            pty.wait_for("the edit card streams before the arguments complete", |screen| {
                let text = screen.contents();
                text.contains("Edit:")
                    && text.contains("running")
                    && text.contains("typing-中")
                    && !text.contains("READY")
                    && !text.contains("preview")
                    && !text.contains("not saved")
            });
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "old\nkeep\n");
            pty.input("draft-preserved");
            pty.draft("draft-preserved");
            diff_blocks_stream_delta(
                &mut stream,
                protocol,
                "edit",
                "stream-edit",
                "fc-edit",
                &arguments[split..end],
                false,
            );
            pty.text("typing-中-READY");
            pty.draft("draft-preserved");
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "old\nkeep\n");
            diff_blocks_stream_delta(
                &mut stream,
                protocol,
                "edit",
                "stream-edit",
                "fc-edit",
                &arguments[end..],
                false,
            );
            if protocol == "completion" {
                stream.event(&chat_chunk(json!({}), Some("tool_calls"))).unwrap();
                stream.frame("[DONE]").unwrap();
            } else {
                stream.event(&json!({"type":"response.completed","sequence_number":2,
                    "response":response_body(json!([response_call("stream-edit", "edit", args)]))})).unwrap();
            }
            stream.finish();
            let (request, body) = pty.request_at(&provider, path);
            assert_eq!(diff_blocks_tool_result(&body, protocol, "stream-edit")["ok"], true);
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "typing-中-READY\nkeep\n");
            pty.wait_for("the transient preview becomes the single real committed card", |screen| {
                let text = screen.contents();
                text.contains("+1/-1") && !text.contains("not saved") && text.matches("Edit:").count() == 1
            });
            diff_blocks_final(request, protocol, "stream-edit-done");
            pty.text("stream-edit-done");
            pty.ready();
            pty.draft("draft-preserved");
            let (history, _) = diff_blocks_exit_scrollback(&mut pty, "stream-edit-done");
            assert!(!history.contains("not saved"), "{history}");
            pty.finish();
            for entry in std::fs::read_dir(resume_history_journal_dir(home.path())).unwrap() {
                let entry = entry.unwrap();
                if entry.path().extension().is_some_and(|extension| extension == "zst") {
                    let journal = session_text(&entry.path());
                    assert!(!journal.contains("tool_arguments_delta"));
                }
            }
            no_more(&provider);
        }
}


#[test]
fn builtin_preview_tui_streams_then_cancels_without_execution() {
    for protocol in ["completion", "response"] {
        let fixture = server();
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let mut pty = plan_start(&fixture, home.path(), project.path(), protocol);
        pty.ready();
        pty.input("preview command\r");
        let (request, _) = pty.request_at(&fixture, api_path(protocol));
        let mut stream = request.start_sse().unwrap();
        diff_blocks_stream_delta(
            &mut stream,
            protocol,
            "bash",
            "cmd",
            "fc",
            r#"{"command":"touch transient-"#,
            true,
        );
        pty.wait_for("partial command and progress", |screen| {
            let text = screen.contents();
            text.contains("Generating Bash") && text.contains("touch transient-")
        });
        diff_blocks_stream_delta(
            &mut stream,
            protocol,
            "bash",
            "cmd",
            "fc",
            r#"marker"}"#,
            false,
        );
        pty.text("touch transient-marker");
        assert!(!project.path().join("transient-marker").exists());
        if protocol == "completion" {
            pty.input("\x1b");
            cancel_wait_cancelled_ready(&mut pty);
            assert!(!pty.contents().contains("transient-marker"));
            pty.input("/quit\r");
        } else {
            let (history, _) = diff_blocks_exit_scrollback(&mut pty, "preview command");
            assert!(!history.contains("transient-marker"));
        }
        assert!(!project.path().join("transient-marker").exists());
        pty.finish();
    }
}

#[test]
fn builtin_preview_tui_plan_and_independent_review() {
    let protocol = "response";
    let fixture = server();
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut pty = plan_start(&fixture, home.path(), project.path(), protocol);
    plan_enter(&mut pty, &fixture);
    pty.input("inspect evidence\r");
    let (request, _) = pty.request_at(&fixture, api_path(protocol));
    let mut stream = request.start_sse().unwrap();
    diff_blocks_stream_delta(
        &mut stream,
        protocol,
        "read",
        "probe",
        "fc",
        r#"{"path":"draft-evidence"#,
        true,
    );
    pty.text("draft-evidence");
    pty.input("\x1b");
    cancel_wait_cancelled_ready(&mut pty);
    assert!(!pty.contents().contains("draft-evidence"));
    plan_drive_ready(
        &mut pty,
        &fixture,
        home.path(),
        project.path(),
        protocol,
        "Prepare plan",
        PLAN_TUI_BODY,
    );
    plan_choose(&mut pty, 3);
    let (request, _) = pty.request_at(&fixture, api_path(protocol));
    let mut review = request.start_sse().unwrap();
    diff_blocks_stream_delta(
        &mut review,
        protocol,
        "rg",
        "review",
        "search",
        r#"{"pattern":"review-evidence"#,
        true,
    );
    pty.text("review-evidence");
    assert!(pty.contents().contains("Generating Grep"));
    pty.input("\x1b");
    plan_wait_review(&mut pty);
    assert!(!pty.contents().contains("review-evidence"));
}

#[test]
fn builtin_preview_tui_parallel_subagents_restore_the_current_call() {
    let fixture = server();
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let protocol = "response";
    std::fs::write(
        config_path(home.path(), "settings.yml"),
        json!({
            "default_model":"fixture/primary",
            "model_roles":{"fast":{"model":"fixture/primary","effort":"none"}}
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        config_path(home.path(), "models.yml"),
        response_models(&fixture, Some(protocol)),
    )
    .unwrap();
    let mut pty = Pty::start_with_args(project.path(), home.path(), &["--yolo"]);
    pty.ready();
    pty.input("parallel preview\r");
    let mut children = hub_dispatch(
        &mut pty,
        &fixture,
        protocol,
        json!({
            "context":"inspect files",
            "tasks":[{"role":"fast","name":"First","task":"inspect one"},{"role":"fast","name":"Second","task":"inspect two"}]
        }),
        &["inspect one", "inspect two"],
    );
    let mut first = children.remove(0).start_sse().unwrap();
    let mut second = children.remove(0).start_sse().unwrap();
    diff_blocks_stream_delta(
        &mut first,
        protocol,
        "read",
        "call",
        "fc",
        r#"{"path":"first-preview"#,
        true,
    );
    diff_blocks_stream_delta(
        &mut second,
        protocol,
        "read",
        "call",
        "fc",
        r#"{"path":"second-preview"#,
        true,
    );
    pty.input("/tasks\r");
    pty.text("Roster ·");
    pty.text("First");
    pty.text("Second");
    pty.input("/First\r\r");
    pty.text("first-preview");
    assert!(!pty.contents().contains("second-preview"));
    hub_escape(&mut pty, "Roster ·");
    hub_clear_filter(&mut pty, "Second");
    pty.input("/Second\r\r");
    pty.text("second-preview");
    assert!(!pty.contents().contains("first-preview"));
    diff_blocks_stream_delta(&mut second, protocol, "read", "call", "fc", "-tail", false);
    pty.text("second-preview-tail");
    hub_escape(&mut pty, "Roster ·");
    pty.input("\r");
    pty.text("second-preview-tail");
    assert_eq!(hub_count(&pty.contents(), "second-preview-tail"), 1);
}
