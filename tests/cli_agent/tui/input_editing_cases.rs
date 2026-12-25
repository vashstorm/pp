use super::*;

#[test]
fn tui_first_prompt_records_session_start_statistics() {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        config_path(home.path(), "hooks.yml"),
        "SessionStart:\n  - hooks:\n      - type: command\n        command: 'true'\n",
    )
    .unwrap();
    let mut pty = Pty::start(&server, home.path());
    pty.ready();
    pty.input("Run the first task\r");
    let (request, _) = pty.request(&server);
    final_reply(request, "First task completed");
    pty.text("First task completed");
    pty.completed();
    pty.input("/quit\r");
    pty.finish();

    let db = rusqlite::Connection::open_with_flags(
        home.path().join(".pp/stats/stats.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let status: String = db
        .query_row(
            "SELECT status FROM hook_runs WHERE event='SessionStart'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "ok");
    assert!(!super::super::logging::log_text(home.path()).contains("statistics_unavailable"));
}

#[test]
fn tui_statistics_failure_is_logged_without_touching_input() {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    // Make the stats database path unusable without affecting configuration or session storage.
    std::fs::create_dir_all(home.path().join(".pp/stats/stats.db")).unwrap();
    let mut pty = Pty::start(&server, home.path());
    pty.ready();
    pty.input("Run with unavailable statistics\r");
    let (request, _) = pty.request(&server);
    final_reply(request, "Task completed without statistics");
    pty.text("Task completed without statistics");
    pty.ready();
    assert!(
        !String::from_utf8_lossy(&pty.raw).contains("statistics unavailable"),
        "the statistics warning was displayed in the terminal"
    );
    assert_eq!(pty.prompt(), "");

    pty.input("Follow-up draft");
    pty.draft("Follow-up draft");
    pty.input("\x03\x03");
    pty.finish();

    let logs = super::super::logging::log_text(home.path());
    assert!(
        logs.lines().any(|line| {
            let record: Value = serde_json::from_str(line).unwrap();
            record["level"] == "WARN" && record["fields"]["event"] == "statistics_unavailable"
        }),
        "statistics failure was missing from the diagnostic log"
    );
}

#[test]
fn tui_real_task_keeps_draft_and_preserves_multiline() {
    let server = server();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(config_path(dir.path(), "settings.yml"), fixture_settings()).unwrap();
    std::fs::write(
        config_path(dir.path(), "models.yml"),
        fixture_models(&server),
    )
    .unwrap();
    let mut pty = Pty::start_with_args(dir.path(), dir.path(), &["--yolo"]);
    pty.ready();
    pty.text("fixture/primary");
    pty.input("line one\x0aline two\r");
    let (request, body) = pty.request(&server);
    assert_eq!(body["model"], "fixture-model");
    assert_eq!(body["messages"][1]["content"], "line one\nline two");

    // The terminal's DC2 byte must leave the draft focused and unchanged.
    pty.input("next \x12draft!");
    pty.draft("next draft!");
    pty.input("\x7f");
    pty.draft("next draft");
    assert!(input_is_ready(pty.parser.screen()));
    no_more(&server);
    pty.input("\x1b[200~\r\npasted line\x1b[201~");
    pty.text("pasted line");
    no_more(&server);

    let calls = json!([
        call(
            "write-proof",
            "write",
            json!({"path":"proof.txt","content":"tui-ok\n"})
        ),
        call("read-proof", "read", json!({"path":"proof.txt"}))
    ]);
    calls_reply(request, calls.clone());
    let (request, body) = pty.request(&server);
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages[2]["tool_calls"], calls);
    let written = result(&messages[3], "write-proof");
    assert_eq!(written["ok"], true);
    assert_eq!(written["bytes_written"], 7);
    let read = result(&messages[4], "read-proof");
    assert_eq!(read["ok"], true);
    assert_eq!(
        std::fs::read(dir.path().join("proof.txt")).unwrap(),
        b"tui-ok\n"
    );
    let history = messages.clone();
    final_reply(request, "tui-ok");
    pty.wait_for("answer and preserved busy draft", |screen| {
        let text = screen.contents();
        text.contains("tui-ok")
            && text.contains("next draft")
            && text.contains("pasted line")
            && input_is_ready(screen)
    });
    no_more(&server);

    pty.input("\r");
    let (request, body) = pty.request(&server);
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(&messages[..history.len()], history.as_slice());
    assert_eq!(messages.len(), history.len() + 2);
    assert_eq!(messages[history.len()]["role"], "assistant");
    assert_eq!(messages[history.len()]["content"], "tui-ok");
    assert_eq!(messages.last().unwrap()["role"], "user");
    assert_eq!(
        messages.last().unwrap()["content"],
        "next draft\npasted line"
    );
    final_reply(request, "second-ok");
    pty.text("second-ok");
    pty.ready();
    pty.input("/quit\r");
    pty.finish();
    no_more(&server);
}
