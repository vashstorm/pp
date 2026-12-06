use super::*;

#[test]
fn lsp_rust_workspace_reports_loading_then_supports_navigation_and_diagnostics() {
    let protocol = "response";
    let provider = server();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let cwd = root.join("src");
    fs::create_dir_all(&cwd).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(cwd.join("lib.rs"), LSP_LIB).unwrap();
    fs::write(cwd.join("helper.rs"), LSP_HELPER).unwrap();

    let log = dir.path().join("lsp-log.jsonl");
    let barrier = dir.path().join("barriers");
    fs::create_dir(&barrier).unwrap();
    lsp_fifo(&barrier.join("rust-workspace"));
    let config: Value = serde_json::from_str(&lsp_config(
        &log,
        &barrier,
        &["--rust-workspace-status", "--scan-extension", ".rs"],
    ))
    .unwrap();
    fs::write(
        config_path(dir.path(), "lsp.json"),
        json!({"servers": {"rust-analyzer": {
            "command": "python3",
            "args": config["servers"]["fixture"]["args"],
            "workspaceReadyTimings": {"timeoutMs": 250}
        }}})
        .to_string(),
    )
    .unwrap();
    write_settings(dir.path(), &lsp_settings(false, false)).unwrap();
    fs::write(
        config_path(dir.path(), "models.yml"),
        lsp_models(&provider, protocol),
    )
    .unwrap();
    let cli = Cli::start_env(
        &cwd,
        dir.path(),
        &[
            "--yolo",
            "--allowed-tools",
            "Lsp",
            "-p",
            "Check the Rust workspace",
        ],
        &[],
    );

    let (request, _) = lsp_receive(&provider, protocol);
    lsp_calls_reply(
        request,
        protocol,
        json!([lsp_call(
            protocol,
            "cold-diag",
            json!({"action":"diagnostics","file":"helper.rs"})
        )]),
    );
    let (request, body) = lsp_receive(&provider, protocol);
    let cold = lsp_tool_result(protocol, &body, "cold-diag");
    let content = cold["content"].as_str().unwrap();
    assert!(content.contains("indexing"), "{cold}");
    assert!(!content.contains("no issues found"), "{cold}");
    let events = lsp_log(&log);
    let initialize = events
        .iter()
        .find(|event| event["method"] == "initialize")
        .unwrap();
    assert_eq!(initialize["params"]["rootUri"], lsp_uri(&root));
    lsp_assert_no_method(&events, &["textDocument/diagnostic"]);

    let mut gate = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(barrier.join("rust-workspace"))
        .unwrap();
    gate.write_all(b"x").unwrap();
    lsp_wait_log(&log, "Rust workspace ready notification", |events| {
        events
            .iter()
            .any(|event| event["event"] == "rust-workspace-loaded")
    });
    drop(gate);
    lsp_calls_reply(
        request,
        protocol,
        json!([
            lsp_call(
                protocol,
                "ready-def",
                json!({"action":"definition","file":"lib.rs","line":3,"symbol":"value"})
            ),
            lsp_call(
                protocol,
                "ready-diag",
                json!({"action":"diagnostics","file":"helper.rs"})
            )
        ]),
    );
    let (request, body) = lsp_receive(&provider, protocol);
    let definition = lsp_tool_result(protocol, &body, "ready-def");
    assert!(
        definition["content"]
            .as_str()
            .unwrap()
            .contains("helper.rs:1:8"),
        "{definition}"
    );
    let diagnostics = lsp_tool_result(protocol, &body, "ready-diag");
    assert!(
        diagnostics["content"]
            .as_str()
            .unwrap()
            .contains("[error] [fixture] fixture: wrong value"),
        "{diagnostics}"
    );
    lsp_final(request, protocol, "Rust workspace checked.");
    let output = cli.finish();
    assert!(output.status.success(), "{output:?}");
}
