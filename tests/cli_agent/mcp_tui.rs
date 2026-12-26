#[test]
fn mcp_tui_runs_tools_in_worker_and_keeps_input_draft_responsive() {
    let provider = server();
    let dir = tempfile::tempdir().unwrap();
    let mut settings = super::mcp::settings("call_timeout");
    settings["mcp"] = json!({"proxy": "always"});
    crate::write_settings(dir.path(), settings.to_string()).unwrap();
    std::fs::write(config_path(dir.path(), "models.yml"), fixture_models(&provider)).unwrap();
    let mut pty = Pty::start_with_args(dir.path(), dir.path(), &["--yolo"]);
    pty.ready();
    pty.input("MCP task\r");
    let (request, _) = pty.request(&provider);
    calls_reply(request, json!([call("slow", "mcp_call", json!({"tool":"mcp__local__echo","arguments":{"text":"hello"}}))]));
    pty.text("local/echo");
    pty.text(r#"text="hello""#);
    pty.input("keep this draft");
    pty.draft("keep this draft");
    let (request, body) = pty.request(&provider);
    let output = result(body["messages"].as_array().unwrap().last().unwrap(), "slow");
    assert_eq!(output["ok"], false);
    assert!(output["error"].as_str().unwrap().contains("timed out"));
    final_reply(request, "MCP recovered");
    pty.text("MCP recovered");
    pty.ready();
    pty.draft("keep this draft");
    pty.input("\u{3}\u{3}");
    pty.finish();
    super::mcp::assert_stopped(dir.path());
}

#[test]
fn mcp_tui_browses_discovered_tools_and_returns_without_calling_them() {
    let provider = server();
    let dir = tempfile::tempdir().unwrap();
    crate::write_settings(dir.path(), super::mcp::settings("old_version").to_string()).unwrap();
    std::fs::write(
        config_path(dir.path(), "models.yml"),
        fixture_models(&provider),
    )
    .unwrap();
    let mut pty = Pty::start_with_args(dir.path(), dir.path(), &["--yolo"]);
    pty.ready();
    pty.input("/mcp\r");
    pty.text("2 tools");
    pty.input("\r");
    pty.text("View tools");
    assert!(pty.contents().contains("2024-11-05"));
    pty.input("\r");
    pty.text("Tools for local");
    assert!(pty.contents().contains("fail"));
    pty.input("\r");
    pty.text("mcp__local__echo");
    assert!(pty.contents().contains("text (required): string"));
    for expected in ["Tools for local", "View tools", "MCP servers"] {
        pty.input("\x1b");
        pty.text(expected);
    }
    pty.input("\x1b");
    pty.wait_for("close MCP browser", |screen| {
        !screen.contents().contains("MCP servers")
    });
    pty.input("/mcp help\r");
    pty.text("/mcp reconnect");
    pty.input("\x1b");
    pty.wait_for("close MCP help", |screen| {
        !screen.contents().contains("/mcp reconnect")
    });
    pty.input("\x03\x03");
    pty.finish();
    super::mcp::assert_stopped(dir.path());
    let log = std::fs::read_to_string(dir.path().join("mcp-log")).unwrap();
    assert!(!log.contains("tools/call"));
    no_more_after_exit(&provider);
}
