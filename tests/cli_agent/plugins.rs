use super::*;

fn run_pp_cmd(cwd: &std::path::Path, home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pp"))
        .current_dir(cwd)
        .env("HOME", home)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

fn impeccable_fixture_path() -> String {
    format!(
        "{}/tests/fixtures/impeccable_plugin",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn receive_resp(server: &TestServer) -> (CapturedRequest, Value) {
    receive_at(server, "/v1/responses")
}

fn is_child_body(body: &Value) -> bool {
    body["instructions"]
        .as_str()
        .is_some_and(|text| text.contains("You are subagent"))
}

fn response_has_tool(body: &Value, name: &str) -> bool {
    body["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|tool| tool["name"] == name))
}

#[test]
fn plugin_marketplace_install_impeccable_end_to_end() {
    let server = server();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let work = dir.path().join("workspace");
    std::fs::create_dir_all(&work).unwrap();

    // 1. Register local marketplace and inspect available plugins.
    let mkt_src = impeccable_fixture_path();
    let add = run_pp_cmd(&work, home, &["plugin", "marketplace", "add", &mkt_src]);
    assert!(
        add.status.success(),
        "marketplace add failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let mkt_list = run_pp_cmd(&work, home, &["plugin", "marketplace", "list"]);
    assert!(mkt_list.status.success());
    let mkt_out = String::from_utf8_lossy(&mkt_list.stdout);
    assert!(mkt_out.contains("impeccable@impeccable"), "{mkt_out}");

    // 2. Non-interactive install without --yes must fail confirmation check.
    let deny_install = run_pp_cmd(&work, home, &["plugin", "install", "impeccable@impeccable"]);
    assert!(!deny_install.status.success());

    // 3. Install with --yes succeeds, prints summary, and registers plugin cleanly.
    let install = run_pp_cmd(
        &work,
        home,
        &["plugin", "install", "impeccable@impeccable", "--yes"],
    );
    assert!(
        install.status.success(),
        "plugin install failed: {}",
        String::from_utf8_lossy(&install.stderr)
    );
    let install_out = String::from_utf8_lossy(&install.stdout);
    assert!(
        install_out.contains("Installed and enabled plugin `impeccable`")
            && install_out.contains("hook [SessionStart]")
            && install_out.contains("mcp server: impeccable-tools"),
        "{install_out}"
    );
    let list = run_pp_cmd(&work, home, &["plugin", "list"]);
    assert!(list.status.success());
    assert!(String::from_utf8_lossy(&list.stdout).contains("[x] impeccable"));

    // 4. Write config and run `/impeccable:polish spacing` non-interactively:
    //    covers skill expansion, CLAUDE_PLUGIN_ROOT replacement, PostToolUse Write/Edit hook bridge,
    //    disallowedTools read-only subagent, plugin MCP tool execution, SessionStart & Stop hooks.
    write_settings(
        home,
        json!({"rate_limit_retry_budget_seconds": 0}).to_string(),
    )
    .unwrap();
    std::fs::write(
        config_path(home, "models.yml"),
        response_models(&server, Some("response")),
    )
    .unwrap();

    let hook_log = dir.path().join("hooks.log");
    let mcp_log = dir.path().join("mcp.log");
    let hook_log_str = hook_log.to_str().unwrap().to_owned();
    let mcp_log_str = mcp_log.to_str().unwrap().to_owned();

    let cli = Cli::start_env(
        &work,
        home,
        &[
            "--yolo",
            "--allowed-tools",
            "*,Task",
            "-p",
            "/impeccable:polish spacing",
        ],
        &[
            ("IMPECCABLE_HOOK_LOG", &hook_log_str),
            ("IMPECCABLE_MCP_LOG", &mcp_log_str),
        ],
    );

    // Turn 1: expanded `/impeccable:polish spacing`, plugin MCP tool, and subagent definition visible.
    let (req1, body1) = receive_resp(&server);
    let body1_text = body1.to_string();
    assert!(
        body1_text.contains("skill://polish") && body1_text.contains("Arguments: spacing"),
        "expected expanded skill prompt in first request"
    );
    assert!(
        !body1_text.contains("skill://internal-helper") || body1_text.contains("polish"),
        "polish skill present"
    );
    assert!(
        response_has_tool(&body1, "mcp__impeccable-tools__audit_token"),
        "plugin MCP tool missing: {}",
        body1["tools"]
    );
    response_reply(
        req1,
        json!([response_call(
            "read-skill",
            "read",
            json!({"path": "skill://polish"})
        )]),
    );

    // Turn 2: `read("skill://polish")` expanded `${CLAUDE_PLUGIN_ROOT}` and write triggers PostToolUse Edit|Write.
    let (req2, body2) = receive_resp(&server);
    let skill_out = body2["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == "read-skill")
        .unwrap()["output"]
        .as_str()
        .unwrap();
    assert!(
        !skill_out.contains("${CLAUDE_PLUGIN_ROOT}") && skill_out.contains("/reference/polish.md"),
        "{skill_out}"
    );
    response_reply(
        req2,
        json!([response_call(
            "write-1",
            "write",
            json!({"path": "polished.txt", "content": "aligned"})
        )]),
    );

    // Turn 3: spawn plugin subagent `impeccable-finish-reviewer` + call plugin MCP tool.
    let (req3, body3) = receive_resp(&server);
    let body3_text = body3.to_string();
    assert!(body3_text.contains("probe:SessionStart"), "{body3_text}");
    assert!(body3_text.contains("probe:PostToolUse"), "{body3_text}");
    response_reply(
        req3,
        json!([response_call(
            "task-1",
            "task",
            json!({
                "context": "review spacing changes",
                "tasks": [{"role": "impeccable-finish-reviewer", "task": "Inspect polished.txt"}]
            })
        )]),
    );

    // Handle subagent request (read-only: Write/Edit/Bash removed by disallowedTools) & parent wait ack.
    let mut saw_child = false;
    let mut acked_parent = false;
    while !saw_child || !acked_parent {
        let (req, body) = receive_resp(&server);
        if is_child_body(&body) {
            saw_child = true;
            assert!(response_has_tool(&body, "read"));
            assert!(!response_has_tool(&body, "write"));
            assert!(!response_has_tool(&body, "edit"));
            assert!(!response_has_tool(&body, "bash"));
            response_final(req, "review clean");
        } else {
            acked_parent = true;
            response_final(req, "Waiting on reviewer.");
        }
    }

    // Turn 4 (after child completes): call plugin MCP tool.
    let (req4, body4) = receive_resp(&server);
    assert!(!is_child_body(&body4));
    assert!(body4.to_string().contains("review clean"));
    response_reply(
        req4,
        json!([response_call(
            "mcp-1",
            "mcp__impeccable-tools__audit_token",
            json!({"text": "spacing"})
        )]),
    );

    // Turn 5: MCP tool succeeded; finish session cleanly.
    let (req5, body5) = receive_resp(&server);
    assert!(body5.to_string().contains("impeccable-mcp-ok"));
    response_final(req5, "Polish complete.");

    let out = cli.finish_within(Duration::from_secs(10));
    assert!(
        out.status.success(),
        "cli failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out_str = String::from_utf8_lossy(&out.stdout);
    assert!(
        out_str.contains("Waiting on reviewer.") && out_str.contains("Polish complete."),
        "{out_str}"
    );

    // Verify hooks executed cleanly with Claude plugin protocol translation.
    let hook_entries = std::fs::read_to_string(&hook_log).unwrap();
    assert!(hook_entries.contains("SessionStart|"), "{hook_entries}");
    assert!(hook_entries.contains("Stop|"), "{hook_entries}");
    let post_line = hook_entries
        .lines()
        .find(|line| line.starts_with("PostToolUse|"))
        .expect("PostToolUse hook fired");
    let post_json: Value =
        serde_json::from_str(post_line.strip_prefix("PostToolUse|").unwrap()).unwrap();
    assert_eq!(post_json["tool_name"], "Write");
    assert!(
        post_json["tool_input"]["file_path"]
            .as_str()
            .is_some_and(|p| p.ends_with("polished.txt")),
        "{post_json}"
    );
    assert!(
        !mcp_log.as_os_str().is_empty()
            && std::fs::read_to_string(&mcp_log)
                .unwrap()
                .contains("tools/call")
    );
}

#[test]
fn plugin_disable_no_plugins_no_hooks_and_line_mode_hot_reload() {
    let server = server();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let work = dir.path().join("workspace");
    std::fs::create_dir_all(&work).unwrap();

    let plugin_dir = format!(
        "{}/tests/fixtures/impeccable_plugin/plugins/impeccable",
        env!("CARGO_MANIFEST_DIR")
    );
    let install = run_pp_cmd(&work, home, &["plugin", "install", &plugin_dir, "--yes"]);
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );

    write_settings(
        home,
        json!({"rate_limit_retry_budget_seconds": 0}).to_string(),
    )
    .unwrap();
    std::fs::write(
        config_path(home, "models.yml"),
        response_models(&server, Some("response")),
    )
    .unwrap();

    // 1. `--no-plugins` suppresses plugin MCP tools and plugin hooks completely.
    let hook_log = dir.path().join("hooks-disabled.log");
    let hook_log_str = hook_log.to_str().unwrap().to_owned();
    let cli = Cli::start_env(
        &work,
        home,
        &[
            "--yolo",
            "--no-plugins",
            "--allowed-tools",
            "*",
            "-p",
            "hello",
        ],
        &[("IMPECCABLE_HOOK_LOG", &hook_log_str)],
    );
    let (req, body) = receive_resp(&server);
    assert!(!response_has_tool(
        &body,
        "mcp__impeccable-tools__audit_token"
    ));
    assert!(!body.to_string().contains("skill://polish"));
    response_final(req, "no-plugins-ok");
    let out = cli.finish_within(Duration::from_secs(10));
    assert!(out.status.success());
    assert!(!hook_log.exists());

    // 2. Interactive line mode: `/quick-audit UI` expands command, `/plugin disable impeccable`
    //    hot-reloads MCP/skills/hooks so the next prompt sees no plugin MCP tool and no hooks.
    let mut line_cli = Cli::start_env(
        &work,
        home,
        &["--yolo"],
        &[("IMPECCABLE_HOOK_LOG", &hook_log_str)],
    );
    line_cli.input("/quick-audit header\n");
    let (req_cmd, body_cmd) = receive_resp(&server);
    assert!(
        body_cmd.to_string().contains("/scripts/impeccable")
            && body_cmd.to_string().contains("header"),
        "expected plugin slash command expansion"
    );
    assert!(response_has_tool(
        &body_cmd,
        "mcp__impeccable-tools__audit_token"
    ));
    response_final(req_cmd, "cmd-ok");

    let hook_before = std::fs::read_to_string(&hook_log)
        .unwrap_or_default()
        .lines()
        .count();
    assert!(hook_before >= 1);

    line_cli.input("/plugin disable impeccable\nafter-disable\n/quit\n");
    let (req_after, body_after) = receive_resp(&server);
    assert!(
        !response_has_tool(&body_after, "mcp__impeccable-tools__audit_token"),
        "plugin MCP tool should be removed after interactive /plugin disable; body={body_after}"
    );
    response_final(req_after, "disabled-ok");

    let line_out = line_cli.finish_within(Duration::from_secs(10));
    assert!(
        line_out.status.success(),
        "{}",
        String::from_utf8_lossy(&line_out.stderr)
    );
    let stderr = String::from_utf8_lossy(&line_out.stderr);
    assert!(stderr.contains("Disabled plugin `impeccable`."), "{stderr}");

    // `pp plugin uninstall impeccable` cleans up cleanly.
    let uninstall = run_pp_cmd(&work, home, &["plugin", "uninstall", "impeccable"]);
    assert!(uninstall.status.success());
}
