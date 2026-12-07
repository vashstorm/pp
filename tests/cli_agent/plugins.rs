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
    let add = run_pp_cmd(&work, home, &["plugins", "marketplace", "add", &mkt_src]);
    assert!(
        add.status.success(),
        "marketplace add failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let mkt_list = run_pp_cmd(&work, home, &["plugins", "marketplace", "list"]);
    assert!(mkt_list.status.success());
    let mkt_out = String::from_utf8_lossy(&mkt_list.stdout);
    assert!(mkt_out.contains("impeccable@impeccable"), "{mkt_out}");

    // 2. Non-interactive install without --yes must fail confirmation check.
    let deny_install = run_pp_cmd(
        &work,
        home,
        &["plugins", "install", "impeccable@impeccable"],
    );
    assert!(!deny_install.status.success());

    // 3. Install with --yes succeeds, prints summary, and registers plugin under ~/.pp/plugins/.
    let install = run_pp_cmd(
        &work,
        home,
        &["plugins", "install", "impeccable@impeccable", "--yes"],
    );
    assert!(
        install.status.success(),
        "plugin install failed: {}",
        String::from_utf8_lossy(&install.stderr)
    );
    assert!(home.join(".pp/plugins/plugins.json").is_file());
    assert!(!home.join(".pp/agent/plugins").exists());
    let install_out = String::from_utf8_lossy(&install.stdout);
    assert!(
        install_out.contains("Installed and enabled plugin `impeccable`")
            && install_out.contains("hook [SessionStart]")
            && install_out.contains("mcp server: impeccable-tools"),
        "{install_out}"
    );
    let list = run_pp_cmd(&work, home, &["plugins", "list"]);
    assert!(list.status.success());
    let list_out = String::from_utf8_lossy(&list.stdout);
    assert!(
        list_out.contains("[x] impeccable")
            && list_out.contains("skills: internal-helper, polish")
            && list_out.contains("commands: /quick-audit")
            && list_out.contains("mcp: impeccable-tools"),
        "{list_out}"
    );

    // 4. Write config and run `/impeccable:polish spacing` non-interactively:
    //    covers skill expansion, PP_PLUGIN_ROOT/PP_SKILL_DIR replacement, PostToolUse Write/Edit hook bridge,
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

    // Turn 2: `read("skill://polish")` expanded `${PP_PLUGIN_ROOT}` / `${PP_SKILL_DIR}` / `${CLAUDE_SKILL_DIR}` and write triggers PostToolUse Edit|Write.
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
        !skill_out.contains("${PP_PLUGIN_ROOT}")
            && !skill_out.contains("${PP_SKILL_DIR}")
            && !skill_out.contains("${CLAUDE_SKILL_DIR}")
            && skill_out.contains("/reference/polish.md")
            && skill_out.contains("/skills/polish/scripts/local")
            && skill_out.contains("/skills/polish/scripts/impeccable"),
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
            let instr = body["instructions"].as_str().unwrap_or_default();
            assert!(
                !instr.contains("${PP_PLUGIN_ROOT}") && instr.contains("/scripts/impeccable"),
                "subagent prompt should expand plugin root: {instr}"
            );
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
    let install = run_pp_cmd(&work, home, &["plugins", "install", &plugin_dir, "--yes"]);
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );

    // Individually disable the plugin's skill and MCP server first; enabling the plugin should restore them.
    write_settings(
        home,
        json!({
            "rate_limit_retry_budget_seconds": 0,
            "disabled_skills": ["polish"]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        config_path(home, "mcp.json"),
        json!({"disabledServers": ["impeccable-tools"]}).to_string(),
    )
    .unwrap();
    std::fs::write(
        config_path(home, "models.yml"),
        response_models(&server, Some("response")),
    )
    .unwrap();

    // Re-enabling via CLI alias `pp plugin enable` clears per-item disable overrides for its components.
    let reenable_cli = run_pp_cmd(&work, home, &["plugin", "enable", "impeccable"]);
    assert!(reenable_cli.status.success());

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

    // 2. Interactive line mode:
    //    - `/skills`, `/help`, `/mcp list`, `/hooks` show plugin labels
    //    - `/quick-audit` expands command
    //    - `/plugins disable impeccable` hot-reloads skills/commands/MCP/hooks off
    //    - `/plugins enable impeccable` hot-reloads them back on
    let mut line_cli = Cli::start_env(
        &work,
        home,
        &["--yolo"],
        &[("IMPECCABLE_HOOK_LOG", &hook_log_str)],
    );
    line_cli.input("/skills\n/help\n/mcp list\n/hooks\n/quick-audit header\n");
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

    line_cli.input("/plugins disable impeccable\n/skills\n/mcp list\n/hooks\nafter-disable\n/plugins enable impeccable\n/hooks\nafter-reenable\n/quit\n");
    let (req_after, body_after) = receive_resp(&server);
    assert!(
        !response_has_tool(&body_after, "mcp__impeccable-tools__audit_token"),
        "plugin MCP tool should be removed after interactive /plugins disable; body={body_after}"
    );
    assert!(
        !body_after.to_string().contains("skill://polish"),
        "plugin skill should be removed after interactive /plugins disable"
    );
    response_final(req_after, "disabled-ok");

    let (req_reenabled, body_reenabled) = receive_resp(&server);
    assert!(
        response_has_tool(&body_reenabled, "mcp__impeccable-tools__audit_token"),
        "plugin MCP tool should be restored after interactive /plugins enable; body={body_reenabled}"
    );
    assert!(
        body_reenabled.to_string().contains("skill://polish"),
        "plugin skill should be restored after interactive /plugins enable"
    );
    response_final(req_reenabled, "reenabled-ok");

    let line_out = line_cli.finish_within(Duration::from_secs(10));
    assert!(
        line_out.status.success(),
        "{}",
        String::from_utf8_lossy(&line_out.stderr)
    );
    let stderr = String::from_utf8_lossy(&line_out.stderr);
    assert!(
        stderr.contains("[x] polish [plugin:impeccable]"),
        "expected plugin label in /skills output; stderr={stderr}"
    );
    assert!(
        stderr.contains("Quick plugin slash audit [plugin:impeccable]"),
        "expected plugin label in /help output; stderr={stderr}"
    );
    assert!(
        stderr.contains("plugin:impeccable"),
        "expected plugin label in /mcp list output; stderr={stderr}"
    );
    assert!(stderr.contains("Disabled plugin `impeccable`."), "{stderr}");
    assert!(stderr.contains("Enabled plugin `impeccable`."), "{stderr}");
    let (before, changed) = stderr.split_once("Disabled plugin `impeccable`.").unwrap();
    let (disabled, enabled) = changed.split_once("Enabled plugin `impeccable`.").unwrap();
    for listing in [before, enabled] {
        for event in ["SessionStart", "PostToolUse", "Stop"] {
            assert!(
                listing.contains(event)
                    && listing.contains(&format!("hook_probe.sh\" {event}  impeccable ·")),
                "expected plugin hook for {event} in /hooks output:\n{listing}"
            );
        }
    }
    assert!(
        disabled.contains("No lifecycle hooks are configured."),
        "{disabled}"
    );
    assert!(!disabled.contains("hook_probe.sh"), "{disabled}");

    let no_hooks = run_pp_cmd(&work, home, &["--no-hooks", "/hooks"]);
    assert!(no_hooks.status.success());
    let stderr = String::from_utf8_lossy(&no_hooks.stderr);
    assert!(stderr.contains("Lifecycle hooks are disabled"), "{stderr}");
    assert!(!stderr.contains("hook_probe.sh"), "{stderr}");

    // `pp plugins uninstall impeccable` cleans up cleanly.
    let uninstall = run_pp_cmd(&work, home, &["plugins", "uninstall", "impeccable"]);
    assert!(uninstall.status.success());

    // 3. Direct folder in `~/.pp/plugins/<name>/` is auto-discovered and toggleable.
    let direct_dir = home.join(".pp/plugins/impeccable");
    std::fs::create_dir_all(direct_dir.join(".claude-plugin")).unwrap();
    std::fs::create_dir_all(direct_dir.join("commands")).unwrap();
    std::fs::write(
        direct_dir.join(".claude-plugin/plugin.json"),
        r#"{"name":"direct-plug","version":"0.1.0","description":"Direct plugin"}"#,
    )
    .unwrap();
    std::fs::write(direct_dir.join("commands/direct.md"), "Direct $ARGUMENTS").unwrap();
    let direct_list = run_pp_cmd(&work, home, &["plugins", "list"]);
    assert!(direct_list.status.success());
    let direct_out = String::from_utf8_lossy(&direct_list.stdout);
    assert!(
        direct_out.contains("[x] direct-plug (0.1.0 · local)")
            && direct_out.contains("commands: /direct"),
        "{direct_out}"
    );
    assert!(
        run_pp_cmd(&work, home, &["plugins", "disable", "direct-plug"])
            .status
            .success()
    );
    let after_disable_list = run_pp_cmd(&work, home, &["plugins", "list"]);
    assert!(String::from_utf8_lossy(&after_disable_list.stdout).contains("[ ] direct-plug"));
    assert!(
        run_pp_cmd(&work, home, &["plugins", "enable", "direct-plug"])
            .status
            .success()
    );
    assert!(
        String::from_utf8_lossy(&run_pp_cmd(&work, home, &["plugins", "list"]).stdout)
            .contains("[x] direct-plug")
    );

    // 4. External `pp plugins install` while an interactive session is already running is visible in `/plugins`.
    let mut live = crate::streaming::LiveCli::new(Cli::start_env(
        &work,
        home,
        &["--yolo"],
        &[("IMPECCABLE_HOOK_LOG", &hook_log_str)],
    ));
    live.input("/plugins\n");
    live.wait_for(crate::streaming::Pipe::Stderr, "[x] direct-plug");
    let late_install = run_pp_cmd(&work, home, &["plugins", "install", &plugin_dir, "--yes"]);
    assert!(
        late_install.status.success(),
        "{}",
        String::from_utf8_lossy(&late_install.stderr)
    );
    live.input("/plugins\n");
    live.wait_for(crate::streaming::Pipe::Stderr, "[x] impeccable");
    live.input("/quit\n");
    let live_out = live.finish_within(Duration::from_secs(10));
    assert!(
        live_out.status.success(),
        "{}",
        String::from_utf8_lossy(&live_out.stderr)
    );
}

#[test]
fn plugin_strict_false_renames_and_marketplace_auto_update_cli() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let work = dir.path().join("workspace");
    let mkt = dir.path().join("claude-compat-mkt");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(mkt.join(".claude-plugin")).unwrap();
    std::fs::create_dir_all(mkt.join("plugins/clangd-lsp")).unwrap();
    std::fs::create_dir_all(mkt.join("plugins/my-skills/hello")).unwrap();
    std::fs::write(
        mkt.join("plugins/my-skills/hello/SKILL.md"),
        "---\nname: hello\ndescription: Hello skill\n---\nBody\n",
    )
    .unwrap();
    std::fs::write(
        mkt.join(".claude-plugin/marketplace.json"),
        json!({
            "name": "claude-compat",
            "renames": {
                "legacy-lsp": "clangd-lsp",
                "removed-pkg": null
            },
            "plugins": [
                {
                    "name": "clangd-lsp",
                    "description": "C++ LSP",
                    "version": "1.0.0",
                    "source": "./plugins/clangd-lsp",
                    "strict": false,
                    "lspServers": {
                        "clangd": { "command": "clangd" }
                    }
                },
                {
                    "name": "my-skills",
                    "description": "Skill pack",
                    "source": "./plugins/my-skills",
                    "strict": false,
                    "skills": ["./hello"]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let add = run_pp_cmd(
        &work,
        home,
        &["plugins", "marketplace", "add", mkt.to_str().unwrap()],
    );
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );

    let auto = run_pp_cmd(
        &work,
        home,
        &[
            "plugins",
            "marketplace",
            "auto-update",
            "claude-compat",
            "on",
        ],
    );
    assert!(
        auto.status.success(),
        "{}",
        String::from_utf8_lossy(&auto.stderr)
    );

    let removed = run_pp_cmd(
        &work,
        home,
        &["plugins", "install", "removed-pkg@claude-compat", "--yes"],
    );
    assert!(!removed.status.success());

    let install_lsp = run_pp_cmd(
        &work,
        home,
        &["plugins", "install", "legacy-lsp@claude-compat", "--yes"],
    );
    assert!(
        install_lsp.status.success(),
        "{}",
        String::from_utf8_lossy(&install_lsp.stderr)
    );
    let lsp_out = String::from_utf8_lossy(&install_lsp.stdout);
    assert!(
        lsp_out.contains("Installed and enabled plugin `clangd-lsp`")
            && lsp_out.contains("lsp server (manifest declaration): clangd")
            && lsp_out.contains("~/.pp/agent/lsp.json"),
        "{lsp_out}"
    );

    let install_skills = run_pp_cmd(
        &work,
        home,
        &["plugins", "install", "my-skills@claude-compat", "--yes"],
    );
    assert!(
        install_skills.status.success(),
        "{}",
        String::from_utf8_lossy(&install_skills.stderr)
    );
    let list = run_pp_cmd(&work, home, &["plugins", "list"]);
    let list_out = String::from_utf8_lossy(&list.stdout);
    assert!(
        list_out.contains("[x] my-skills")
            && list_out.contains("skills: hello")
            && list_out.contains("auto-update: on"),
        "{list_out}"
    );
}
