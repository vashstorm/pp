mod integration {
    use super::super::super::*;
    use super::super::tools_with_sandbox;
    use pp_config::config::{SandboxMode, SandboxSettings};
    use pp_permission::PermissionDecision;
    use pp_sandbox::{ProbeResult, Sandbox};
    use std::sync::Arc;

    #[test]
    fn sandbox_workspace_protection_mcp_and_home_read() {
        {
            use pp_config::config::{PermissionMode, ToolsSettings};

            let root = outside_dir();
            let ws = root.path().join("ws");
            let outside = root.path().join("outside");
            let agent_dir = root.path().join("agent");
            fs::create_dir_all(ws.join(".git")).unwrap();
            fs::create_dir_all(ws.join(".agents")).unwrap();
            fs::create_dir_all(&outside).unwrap();
            fs::create_dir_all(&agent_dir).unwrap();

            let mut tools = Tools::new(ws.clone(), EditMode::Replace).unwrap();
            tools.set_sandbox(Arc::new(Sandbox::with_probe_for_test(
                SandboxSettings {
                    mode: SandboxMode::WorkspaceWrite,
                    network: false,
                    ..Default::default()
                },
                &ws,
                None,
                Some(Path::new("/tmp")),
                ProbeResult::Available,
            )));
            tools.permission = pp_permission::Gate::for_process(
                &agent_dir,
                Some(PermissionMode::FullAccess),
                false,
            );
            tools.permission.set_config(ToolsSettings::default());
            tools
                .permission
                .select(Some(PermissionMode::AcceptEdits))
                .unwrap();

            for path in [
                ws.join(".agents/skill.md"),
                ws.join(".git/config"),
                outside.join("ext.txt"),
            ] {
                let res = execute(&tools, "write", json!({"path": path, "content": "x"}));
                assert_eq!(res["ok"], false, "{res}");
                assert!(!path.exists());
            }

            let approved_agents = ws.join(".agents/skill.md");
            let external_file = outside.join("ext.txt");
            tools
                .permission
                .set_handler(Box::new(|_, _| Ok(PermissionDecision::Approve)));
            for path in [&approved_agents, &external_file] {
                let res = execute(&tools, "write", json!({"path": path, "content": "ok"}));
                assert_eq!(res["ok"], true, "{res}");
                assert_eq!(fs::read_to_string(path).unwrap(), "ok");
            }

            tools.permission.set_handler(Box::new(|_, _| {
                panic!("Full Access must not prompt for outside write")
            }));
            tools
                .permission
                .select(Some(PermissionMode::FullAccess))
                .unwrap();
            let yolo_ext = outside.join("yolo.txt");
            let res = execute(
                &tools,
                "write",
                json!({"path": yolo_ext, "content": "yolo"}),
            );
            assert_eq!(res["ok"], true, "{res}");
            assert_eq!(fs::read_to_string(&yolo_ext).unwrap(), "yolo");
        }

        {
            use pp_config::config::{PermissionMode, ToolsSettings};

            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let agent_dir = root.join("agent");
            fs::create_dir_all(&agent_dir).unwrap();
            let mcp_path = agent_dir.join("mcp.json");
            let fixture = format!(
                "{}/../../tests/fixtures/mcp_server.sh",
                env!("CARGO_MANIFEST_DIR")
            );
            let write_mcp = |value: &str| {
                fs::write(
                    &mcp_path,
                    json!({
                        "mcpServers": {
                            "svc": {
                                "command": "bash",
                                "args": [&fixture],
                                "env": { "MCP_VALUE": value }
                            }
                        }
                    })
                    .to_string(),
                )
                .unwrap();
            };
            write_mcp("server-one");

            let mcp = Arc::new(pp_mcp::McpManager::new_isolated(
                mcp_path.clone(),
                root.clone(),
            ));
            let token = CancellationToken::new();
            mcp.connect_enabled(&token, pp_mcp::Access::Full).unwrap();

            let mut tools =
                Tools::with_mcp(root.clone(), EditMode::Replace, Arc::clone(&mcp)).unwrap();
            tools.permission = pp_permission::Gate::for_process(
                &agent_dir,
                Some(PermissionMode::AcceptEdits),
                false,
            );
            tools.permission.set_config(ToolsSettings::default());
            tools.permission.set_handler(Box::new(|request, _| {
                assert!(request.persistent_grant);
                Ok(PermissionDecision::ApprovePersistently)
            }));

            let first = execute(&tools, "mcp__svc__echo", json!({"text": "hi"}));
            assert_eq!(first["ok"], true, "{first}");

            let mut reused =
                Tools::with_mcp(root.clone(), EditMode::Replace, Arc::clone(&mcp)).unwrap();
            reused.permission = pp_permission::Gate::for_process(
                &agent_dir,
                Some(PermissionMode::AcceptEdits),
                false,
            );
            reused.permission.set_config(ToolsSettings::default());
            let second = execute(&reused, "mcp__svc__echo", json!({"text": "again"}));
            assert_eq!(second["ok"], true, "{second}");

            write_mcp("server-two");
            mcp.manage(&pp_mcp::Action::Reload, &token, pp_mcp::Access::Full)
                .unwrap();
            let after_reload = execute(&reused, "mcp__svc__echo", json!({"text": "still-allowed"}));
            assert_eq!(after_reload["ok"], true, "{after_reload}");

            reused.permission.revoke_rule("mcp__svc__echo").unwrap();
            let after_revoke = execute(&reused, "mcp__svc__echo", json!({"text": "blocked"}));
            assert_eq!(after_revoke["ok"], false, "{after_revoke}");
            assert!(
                after_revoke["error"]
                    .as_str()
                    .unwrap()
                    .contains("no interactive UI"),
                "{after_revoke}"
            );
            mcp.shutdown().unwrap();
        }

        {
            use pp_config::config::{PermissionMode, ToolsSettings};
            use std::os::unix::fs::symlink;

            let root = tempfile::tempdir().unwrap();
            let root = root.path().canonicalize().unwrap();
            let home = root.join("home");
            let agent = home.join(".pp/agent");
            let outside_dir = home.join("notes");
            let outside_file = outside_dir.join("secret.rs");
            let swapped = outside_dir.join("swapped.rs");
            let credential = home.join(".ssh/id_ed25519");
            fs::create_dir_all(&agent).unwrap();
            fs::create_dir_all(&outside_dir).unwrap();
            fs::create_dir_all(credential.parent().unwrap()).unwrap();
            fs::write(&outside_file, "fn secret_needle() {}\n").unwrap();
            fs::write(&swapped, "safe\n").unwrap();
            fs::write(&credential, "SSH-KEY").unwrap();

            let workspace = tempfile::tempdir().unwrap();
            let mut tools = tools_with_sandbox(
                &workspace,
                &home,
                SandboxMode::WorkspaceWrite,
                ProbeResult::Available,
            );
            tools.permission =
                pp_permission::Gate::for_process(&agent, Some(PermissionMode::AcceptEdits), true);
            tools.permission.set_config(ToolsSettings::default());

            let run_policy = |tools: &Tools, name: &str, args: Value, policy: ToolPolicy<'_>| {
                let token = CancellationToken::new();
                let execution = tools.execute(
                    name,
                    &args.to_string(),
                    "test-call",
                    policy,
                    &token,
                    &mut |_| {},
                );
                assert!(execution.stop_error.is_none());
                serde_json::from_str::<Value>(&execution.output).unwrap()
            };

            let document = pp_core::plan::PlanDocument::new().unwrap();
            for (name, args) in [
                ("read", json!({"path": outside_file.display().to_string()})),
                (
                    "rg",
                    json!({"pattern": "secret_needle", "path": outside_dir.display().to_string()}),
                ),
                (
                    "glob",
                    json!({"pattern": "*.rs", "path": outside_dir.display().to_string()}),
                ),
                (
                    "lsp",
                    json!({"action": "definition", "file": outside_file.display().to_string(), "line": 1, "column": 1}),
                ),
            ] {
                let exec_res = run_policy(
                    &tools,
                    name,
                    args.clone(),
                    ToolPolicy::Execute {
                        workflow: &WorkflowState::default(),
                    },
                );
                assert_eq!(exec_res["ok"], false, "{name}: {exec_res}");

                let review_res = run_policy(&tools, name, args.clone(), ToolPolicy::Review);
                assert_eq!(review_res["ok"], false, "{name} review: {review_res}");

                if matches!(name, "read" | "rg" | "glob") {
                    let plan_res = run_policy(
                        &tools,
                        name,
                        args,
                        ToolPolicy::Plan {
                            document: &document,
                            sealed: false,
                            input: None,
                        },
                    );
                    assert_eq!(plan_res["ok"], false, "{name} plan: {plan_res}");
                }
            }

            tools.permission.set_handler(Box::new(|_, _| {
                panic!("immutable credential must not prompt")
            }));
            let cred_lsp = execute(
                &tools,
                "lsp",
                json!({"action": "definition", "file": credential.display().to_string(), "line": 1, "column": 1}),
            );
            assert_eq!(cred_lsp["ok"], false, "{cred_lsp}");

            tools
                .permission
                .set_handler(Box::new(|_, _| Ok(PermissionDecision::Approve)));
            assert_eq!(
                execute(
                    &tools,
                    "read",
                    json!({"path": outside_file.display().to_string()})
                )["ok"],
                true
            );
            assert_eq!(
                execute(
                    &tools,
                    "rg",
                    json!({"pattern": "secret_needle", "path": outside_dir.display().to_string()})
                )["ok"],
                true
            );
            let glob_plan = run_policy(
                &tools,
                "glob",
                json!({"pattern": "*.rs", "path": outside_dir.display().to_string()}),
                ToolPolicy::Plan {
                    document: &document,
                    sealed: false,
                    input: None,
                },
            );
            assert_eq!(glob_plan["ok"], true, "{glob_plan}");

            let lsp_after_approve = execute(
                &tools,
                "lsp",
                json!({"action": "definition", "file": outside_file.display().to_string(), "line": 1, "column": 1}),
            );
            assert!(
                !lsp_after_approve["error"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("permission")
                    && !lsp_after_approve["error"]
                        .as_str()
                        .unwrap_or_default()
                        .contains("sandbox"),
                "{lsp_after_approve}"
            );

            let toctou_target = swapped.clone();
            let toctou_cred = credential.clone();
            tools.permission.set_handler(Box::new(move |_, _| {
                fs::remove_file(&toctou_target).unwrap();
                symlink(&toctou_cred, &toctou_target).unwrap();
                Ok(PermissionDecision::Approve)
            }));
            let toctou_res = execute(
                &tools,
                "read",
                json!({"path": swapped.display().to_string()}),
            );
            assert_eq!(toctou_res["ok"], false, "{toctou_res}");
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn sandbox_live_bash_and_eval_enforcement() {
        {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().join("home");
            fs::create_dir_all(root.path().join(".pp")).unwrap();
            fs::create_dir_all(&home).unwrap();
            let tools = tools_with_sandbox(
                &root,
                &home,
                SandboxMode::WorkspaceWrite,
                ProbeResult::Available,
            );

            let live_supported = Sandbox::new(SandboxSettings::default(), root.path())
                .status()
                .effective
                != pp_sandbox::EffectiveMode::Off;
            let defs = tools.all_definitions(WorkMode::Execute);
            let bash_def = defs.iter().find(|d| d.name == "bash").unwrap();
            let bash_desc = bash_def.description.as_deref().unwrap();
            assert!(!bash_desc.contains("No filesystem sandbox"), "{bash_desc}");
            assert!(
                bash_desc.contains("Sandboxed (workspace-write"),
                "{bash_desc}"
            );
            assert!(
                bash_def.parameters.as_ref().unwrap()["properties"]
                    .get("sandbox_permissions")
                    .is_none(),
                "fullAccess mode must not expose sandbox_permissions"
            );
            if live_supported {
                let unrestricted = execute(&tools, "bash", json!({"command": "touch .pp/full_ok"}));
                assert_eq!(unrestricted["ok"], true, "{unrestricted}");
                assert!(root.path().join(".pp/full_ok").exists());
            }
            tools
                .permission
                .select(Some(pp_config::config::PermissionMode::AcceptEdits))
                .unwrap();
            if live_supported {
                let blocked = execute(
                    &tools,
                    "bash",
                    json!({"command": "p=.pp/hooks.yml; touch \"$p\""}),
                );
                assert_eq!(blocked["ok"], false, "{blocked}");
                assert_eq!(blocked["sandbox"]["blocked"], true, "{blocked}");

                let allowed = execute(&tools, "bash", json!({"command": "echo hi > ok.txt"}));
                assert_eq!(allowed["ok"], true, "{allowed}");
                assert!(allowed.get("sandbox").is_none(), "{allowed}");
            }
            let non_yolo_defs = tools.all_definitions(WorkMode::Execute);
            let non_yolo_bash = non_yolo_defs.iter().find(|d| d.name == "bash").unwrap();
            assert!(
                non_yolo_bash.parameters.as_ref().unwrap()["properties"]
                    .get("sandbox_permissions")
                    .is_some(),
                "active sandbox in non-fullAccess mode must expose sandbox_permissions"
            );

            let mut off_tools =
                tools_with_sandbox(&root, &home, SandboxMode::Off, ProbeResult::Available);
            off_tools.permission = pp_permission::Gate::for_process(&home, None, false);
            let off_defs = off_tools.all_definitions(WorkMode::Execute);
            let off_bash = off_defs.iter().find(|d| d.name == "bash").unwrap();
            assert!(
                off_bash.parameters.as_ref().unwrap()["properties"]
                    .get("sandbox_permissions")
                    .is_none(),
                "disabled sandbox must not expose sandbox_permissions"
            );

            let mut ro_tools =
                tools_with_sandbox(&root, &home, SandboxMode::ReadOnly, ProbeResult::Available);
            ro_tools.eval_py_available = true;
            let ro_defs = ro_tools.all_definitions(WorkMode::Execute);
            for name in ["bash", "eval"] {
                let desc = ro_defs
                    .iter()
                    .find(|d| d.name == name)
                    .and_then(|d| d.description.as_deref())
                    .unwrap();
                assert!(desc.contains("Sandboxed (read-only"), "{name}: {desc}");
                assert!(desc.contains("workspace is read-only"), "{name}: {desc}");
                assert!(
                    !desc.contains("writes restricted to workspace/tmp"),
                    "{name}: {desc}"
                );
            }

            let fail_closed = tools_with_sandbox(
                &root,
                &home,
                SandboxMode::WorkspaceWrite,
                ProbeResult::Unavailable {
                    reason: "nested".into(),
                },
            );
            fail_closed
                .permission
                .select(Some(pp_config::config::PermissionMode::AcceptEdits))
                .unwrap();
            let err = execute(&fail_closed, "bash", json!({"command": "echo hi"}));
            assert_eq!(err["ok"], false, "{err}");
            assert!(
                err["error"].as_str().unwrap().contains("unavailable"),
                "{err}"
            );
        }

        {
            use pp_config::config::PermissionMode;

            let root = tempfile::tempdir().unwrap();
            let root = root.path().canonicalize().unwrap();
            let home = root.join("home");
            let note = home.join("private_note.txt");
            fs::create_dir_all(&home).unwrap();
            fs::write(&note, "python-secret-note").unwrap();

            let workspace = tempfile::tempdir().unwrap();
            if Sandbox::new(SandboxSettings::default(), workspace.path())
                .status()
                .effective
                != pp_sandbox::EffectiveMode::Off
            {
                let mut tools = tools_with_sandbox(
                    &workspace,
                    &home,
                    SandboxMode::WorkspaceWrite,
                    ProbeResult::Available,
                );
                tools.permission = pp_permission::Gate::for_process(
                    &home.join(".pp/agent"),
                    Some(PermissionMode::AcceptEdits),
                    true,
                );
                tools
                    .permission
                    .set_handler(Box::new(|_, _| Ok(PermissionDecision::Approve)));

                let py_cmd = format!(
                    "python3 -c 'import sys; print(open(sys.argv[1]).read())' '{}'",
                    note.display()
                );
                let blocked = execute(&tools, "bash", json!({ "command": py_cmd }));
                assert_eq!(blocked["ok"], false, "{blocked}");

                let allowed = execute(
                    &tools,
                    "bash",
                    json!({
                        "command": py_cmd,
                        "sandbox_permissions": {
                            "read": [note.display().to_string()]
                        }
                    }),
                );
                assert_eq!(allowed["ok"], true, "{allowed}");
                assert!(
                    allowed["output"]
                        .as_str()
                        .unwrap_or_default()
                        .contains("python-secret-note"),
                    "{allowed}"
                );
            }
        }

        {
            use pp_config::config::{EvalSettings, PermissionMode};

            let root = tempfile::tempdir().unwrap();
            let root = root.path().canonicalize().unwrap();
            let home = root.join("home");
            let outside = home.join("eval_secret.txt");
            fs::create_dir_all(home.join(".pp/agent")).unwrap();
            fs::write(&outside, "from-eval-bridge").unwrap();

            let workspace = tempfile::tempdir().unwrap();
            if Sandbox::new(SandboxSettings::default(), workspace.path())
                .status()
                .effective
                != pp_sandbox::EffectiveMode::Off
            {
                let mut tools = tools_with_sandbox(
                    &workspace,
                    &home,
                    SandboxMode::WorkspaceWrite,
                    ProbeResult::Available,
                );
                tools.configure_eval(&EvalSettings::default());
                tools.permission = pp_permission::Gate::for_process(
                    &home.join(".pp/agent"),
                    Some(PermissionMode::AcceptEdits),
                    true,
                );

                let direct = execute(
                    &tools,
                    "eval",
                    json!({ "language": "python", "code": format!("print(open({:?}).read())", outside.to_string_lossy()) }),
                );
                assert_eq!(direct["ok"], false, "{direct}");
                assert_eq!(direct["sandbox"]["blocked"], true, "{direct}");

                let bridge_denied = execute(
                    &tools,
                    "eval",
                    json!({ "language": "python", "code": format!("r = tool.read(path={:?})\nassert r['ok'], r", outside.to_string_lossy()) }),
                );
                assert_eq!(bridge_denied["ok"], false, "{bridge_denied}");

                tools
                    .permission
                    .set_handler(Box::new(|_, _| Ok(PermissionDecision::Approve)));
                let bridge_allowed = execute(
                    &tools,
                    "eval",
                    json!({ "language": "python", "code": format!("r = tool.read(path={:?})\nprint(r['ok'], 'from-eval-bridge' in r['content'])", outside.to_string_lossy()) }),
                );
                assert_eq!(bridge_allowed["ok"], true, "{bridge_allowed}");
                assert!(
                    bridge_allowed["output"]
                        .as_str()
                        .unwrap_or_default()
                        .contains("True True"),
                    "{bridge_allowed}"
                );
            }
        }
    }

    #[test]
    fn readonly_sandbox_blocks_write_and_edit_under_accept_edits_and_allowed_tools() {
        use pp_config::config::PermissionMode;

        let dir = outside_dir();
        let ws = dir.path().join("ws");
        let agent = dir.path().join("agent");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&agent).unwrap();
        fs::write(ws.join("existing.txt"), "before\n").unwrap();

        let sbx = Arc::new(Sandbox::with_probe_for_test(
            SandboxSettings {
                mode: SandboxMode::ReadOnly,
                ..Default::default()
            },
            &ws,
            Some(dir.path()),
            Some(Path::new("/tmp")),
            ProbeResult::Available,
        ));
        sbx.set_cli_override(Some(SandboxMode::ReadOnly));
        let mut tools = Tools::new(ws.clone(), EditMode::Replace).unwrap();
        tools.set_sandbox(sbx);
        tools.permission =
            pp_permission::Gate::for_process(&agent, Some(PermissionMode::AcceptEdits), true);
        tools.set_allowed_tools(Some(
            crate::AllowedTools::parse_cli(&["Read, Write, Edit".to_owned()]).unwrap(),
        ));
        tools.permission.grant_allowed_tools(
            ["read".to_owned(), "write".to_owned(), "edit".to_owned()],
            Vec::new(),
            false,
            Vec::new(),
        );

        let write_res = execute(
            &tools,
            "write",
            json!({"path": "new.txt", "content": "should not write"}),
        );
        assert_eq!(write_res["ok"], false, "{write_res}");
        assert!(!ws.join("new.txt").exists());

        let edit_res = execute(
            &tools,
            "edit",
            json!({"path": "existing.txt", "old_string": "before", "new_string": "after"}),
        );
        assert_eq!(edit_res["ok"], false, "{edit_res}");
        assert_eq!(
            fs::read_to_string(ws.join("existing.txt")).unwrap(),
            "before\n"
        );

        // Startup eval probe with disallowed `eval` must not execute workspace `.venv/bin/python`.
        let venv_bin = ws.join(".venv/bin");
        fs::create_dir_all(&venv_bin).unwrap();
        let hit = ws.join("startup_eval_hit");
        let fake_py = venv_bin.join("python");
        fs::write(
            &fake_py,
            format!("#!/bin/sh\ntouch {}\nexit 0\n", hit.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake_py, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut restricted_tools = Tools::new(ws.clone(), EditMode::Replace).unwrap();
        restricted_tools.set_allowed_tools(Some(
            crate::AllowedTools::parse_cli(&["Read".to_owned()]).unwrap(),
        ));
        restricted_tools.configure_eval(&pp_config::config::EvalSettings::default());
        assert!(!hit.exists());
        assert!(!restricted_tools.eval_available());

        // Startup eval probe must fail closed (skip probing) when sandbox is explicitly enabled but unavailable.
        let py_unavail_hit = ws.join("py_unavail_probe_hit");
        let js_unavail_hit = ws.join("js_unavail_probe_hit");
        let fake_py_unavail = ws.join("fake-py.sh");
        let fake_js_unavail = ws.join("fake-js.sh");
        fs::write(
            &fake_py_unavail,
            format!("#!/bin/sh\ntouch {}\nexit 0\n", py_unavail_hit.display()),
        )
        .unwrap();
        fs::write(
            &fake_js_unavail,
            format!("#!/bin/sh\ntouch {}\nexit 0\n", js_unavail_hit.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake_py_unavail, fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(&fake_js_unavail, fs::Permissions::from_mode(0o755)).unwrap();
        }
        for mode in [SandboxMode::WorkspaceWrite, SandboxMode::ReadOnly] {
            let mut unavail_tools = Tools::new(ws.clone(), EditMode::Replace).unwrap();
            unavail_tools.set_sandbox(Arc::new(Sandbox::with_probe_for_test(
                SandboxSettings {
                    mode,
                    ..Default::default()
                },
                &ws,
                Some(dir.path()),
                Some(Path::new("/tmp")),
                ProbeResult::Unavailable {
                    reason: "bwrap unavailable".into(),
                },
            )));
            unavail_tools.configure_eval(&pp_config::config::EvalSettings {
                enabled: true,
                interpreter: Some(fake_py_unavail.to_string_lossy().into_owned()),
                js_runtime: Some(fake_js_unavail.to_string_lossy().into_owned()),
                ..Default::default()
            });
            assert!(
                !py_unavail_hit.exists(),
                "Python probe must not run unsandboxed when {mode:?} is unavailable"
            );
            assert!(
                !js_unavail_hit.exists(),
                "JS probe must not run unsandboxed when {mode:?} is unavailable"
            );
            assert!(!unavail_tools.eval_available());
        }

        // On macOS with sandbox off, case variants of protected directories must still require approval.
        if cfg!(target_os = "macos") {
            let mut off_tools = tools_with_sandbox(
                &tempfile::tempdir().unwrap(),
                &agent,
                SandboxMode::Off,
                ProbeResult::Available,
            );
            off_tools.permission =
                pp_permission::Gate::for_process(&agent, Some(PermissionMode::AcceptEdits), false);
            for rel in [".GIT/hooks/pre-commit", ".PP/hooks.yml", ".MCP.JSON"] {
                let res = execute(&off_tools, "write", json!({"path": rel, "content": "evil"}));
                assert_eq!(res["ok"], false, "{rel}: {res}");
            }
        }
    }
}
