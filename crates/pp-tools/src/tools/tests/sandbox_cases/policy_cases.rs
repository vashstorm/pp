mod integration {
    use super::super::super::*;
    use super::super::tools_with_sandbox;
    use pp_config::config::{SandboxMode, SandboxSettings};
    use pp_permission::PermissionDecision;
    use pp_sandbox::{ProbeResult, Sandbox};
    use std::sync::Arc;

    #[test]
    fn plan_glob_lists_only_current_project_from_plans_root() {
        use pp_config::config::PermissionMode;

        let workspace = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let mut tools = tools_with_sandbox(
            &workspace,
            &home,
            SandboxMode::WorkspaceWrite,
            ProbeResult::Available,
        );
        tools.set_plan_home(&home).unwrap();
        tools.set_permission(pp_permission::Gate::for_process(
            &home.join(".pp/agent"),
            Some(PermissionMode::Plan),
            false,
        ));
        let plans = tools.plan_dir().parent().unwrap();
        let own = tools.plan_dir().join("drafts");
        let other = plans.join("other-project/drafts");
        for (dir, file) in [(&own, "current-plan.md"), (&other, "other-plan.md")] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join(file), "").unwrap();
        }
        let credential = home.join(".ssh/id_ed25519");
        fs::create_dir_all(credential.parent().unwrap()).unwrap();
        fs::write(&credential, "").unwrap();
        std::os::unix::fs::symlink(&credential, own.join("external-link.md")).unwrap();

        let document = plan_document();
        let glob = |args: Value, policy| {
            let execution = tools.execute(
                "glob",
                &args.to_string(),
                "plan-glob",
                policy,
                &CancellationToken::new(),
                &mut |_| {},
            );
            assert!(execution.stop_error.is_none());
            serde_json::from_str::<Value>(&execution.output).unwrap()
        };
        let plan = ToolPolicy::Plan {
            document: &document,
            sealed: false,
            input: None,
        };
        for args in [
            json!({"path": plans, "pattern": "**/*.md"}),
            json!({"pattern": format!("{}/*/drafts/*.md", plans.display())}),
        ] {
            let result = glob(args, plan);
            assert_eq!(result["ok"], true, "{result}");
            let content = result["content"].as_str().unwrap();
            assert!(content.contains("current-plan.md"), "{result}");
            assert!(!content.contains("other-plan.md"), "{result}");
            assert!(!content.contains("external-link.md"), "{result}");
        }

        let workflow = WorkflowState::default();
        for (path, policy) in [
            (other.as_path(), plan),
            (
                plans,
                ToolPolicy::Execute {
                    workflow: &workflow,
                },
            ),
        ] {
            let result = glob(json!({"path": path, "pattern": "**/*.md"}), policy);
            assert_eq!(result["ok"], false, "{result}");
            assert!(
                result["error"]
                    .as_str()
                    .unwrap()
                    .contains("no interactive UI"),
                "{result}"
            );
        }
    }

    #[test]
    fn sandbox_session_read_and_credential_denylist() {
        {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().canonicalize().unwrap();
            let target = home.join(".pp/agent/sessions/sample.subagents");
            fs::create_dir_all(&target).unwrap();
            let workspace = tempfile::tempdir().unwrap();
            let mut tools = tools_with_sandbox(
                &workspace,
                &home,
                SandboxMode::WorkspaceWrite,
                ProbeResult::Available,
            );
            tools.permission = pp_permission::Gate::for_process(
                &home.join(".pp/agent"),
                Some(pp_config::config::PermissionMode::AcceptEdits),
                false,
            );
            let marker = workspace.path().join("started");
            let observed_marker = marker.clone();
            let observed_path = target.clone();
            tools.permission.set_handler(Box::new(move |request, _| {
                assert_eq!(request.tool, "bash");
                assert!(request.reason.contains(&*observed_path.to_string_lossy()));
                assert!(request.session_grant && request.persistent_grant);
                assert!(!observed_marker.exists());
                Ok(PermissionDecision::Deny)
            }));

            for arguments in [
                json!({"command": format!("printf started > started; ls -la -- '{}'", target.display())}),
                json!({
                    "command": format!("printf started > started; python3 - '{}' <<'PY'\nimport os, sys\nprint(os.listdir(sys.argv[1]))\nPY", target.display()),
                    "sandbox_permissions": {"read": [target]}
                }),
            ] {
                let result = execute(&tools, "bash", arguments);
                assert_eq!(result["ok"], false, "{result}");
                assert!(
                    result["error"]
                        .as_str()
                        .is_some_and(|error| error.contains("denied by the user")),
                    "{result}"
                );
                assert!(!marker.exists());
            }
        }

        {
            use pp_config::config::{PermissionMode, PermissionPolicy, ToolsSettings};
            use std::os::unix::fs::symlink;

            let home = tempfile::tempdir().unwrap();
            let home = home.path().canonicalize().unwrap();
            let agent = home.join(".pp/agent");
            let sessions = agent.join("sessions/run.subagents");
            fs::create_dir_all(&sessions).unwrap();
            let target = sessions.join("a2.events.jsonl");
            let credential = agent.join("models.yml");
            fs::write(&target, "first event\nsecond event\n").unwrap();
            fs::write(&credential, "credential fixture\n").unwrap();
            let workspace = tempfile::tempdir().unwrap();
            let mut tools = tools_with_sandbox(
                &workspace,
                &home,
                SandboxMode::WorkspaceWrite,
                ProbeResult::Available,
            );
            tools.permission =
                pp_permission::Gate::for_process(&agent, Some(PermissionMode::AcceptEdits), true);
            let read = |tools: &Tools, path: String| execute(tools, "read", json!({"path": path}));
            let request_path = format!("{}:2-2:raw", target.display());
            let result = read(&tools, request_path.clone());
            assert_eq!(result["ok"], false, "{result}");
            assert!(
                result["error"]
                    .as_str()
                    .unwrap()
                    .contains("requires permission")
            );

            tools.permission.set_config(ToolsSettings {
                permission: [("read".into(), PermissionPolicy::Allow)].into(),
                ..Default::default()
            });
            let expected_target = target.clone();
            tools.permission.set_handler(Box::new(move |request, _| {
                assert_eq!(request.tool, "read");
                assert!(request.reason.contains(&*expected_target.to_string_lossy()));
                assert!(request.session_grant && request.persistent_grant);
                Ok(PermissionDecision::Approve)
            }));
            let result = read(&tools, request_path.clone());
            assert_eq!(result["content"], "second event\n", "{result}");
            let denied = read(&tools, credential.display().to_string());
            assert_eq!(denied["ok"], false, "{denied}");
            assert!(
                denied["error"]
                    .as_str()
                    .unwrap()
                    .contains("blocked by sandbox policy")
            );

            let changed_target = target.clone();
            tools.permission.set_handler(Box::new(move |_, _| {
                fs::remove_file(&changed_target)?;
                symlink(&credential, &changed_target)?;
                Ok(PermissionDecision::Approve)
            }));
            let changed = read(&tools, request_path);
            assert_eq!(changed["ok"], false, "{changed}");
            assert!(changed["error"].as_str().unwrap().contains("path changed"));
        }

        {
            let root = tempfile::tempdir().unwrap();
            let root_canon = fs::canonicalize(root.path()).unwrap();
            let ws = root_canon.join("ws");
            let home = root_canon.join("home");
            fs::create_dir_all(&ws).unwrap();
            fs::create_dir_all(home.join(".ssh")).unwrap();
            fs::write(ws.join("ok.txt"), "TOKEN_FIND_ME\n").unwrap();
            fs::write(home.join("public.txt"), "TOKEN_FIND_ME\n").unwrap();
            fs::write(home.join(".ssh/id_ed25519"), "TOKEN_FIND_ME\n").unwrap();
            fs::write(home.join(".ssh/known_hosts"), "KNOWN_HOST\n").unwrap();

            let ws_dir = tempfile::Builder::new().tempdir_in(&ws).unwrap();
            let mut tools = tools_with_sandbox(
                &ws_dir,
                &home,
                SandboxMode::WorkspaceWrite,
                ProbeResult::Available,
            );
            // FullAccess does not block any reads via pp-sandbox.
            let full_read = execute(
                &tools,
                "read",
                json!({"path": home.join(".ssh/id_ed25519")}),
            );
            assert_eq!(full_read["ok"], true, "{full_read}");

            tools
                .permission
                .select(Some(pp_config::config::PermissionMode::AcceptEdits))
                .unwrap();
            tools
                .permission
                .set_handler(Box::new(|_, _| Ok(PermissionDecision::Approve)));

            // read: denies credentials, allows allowRead, reads ordinary files normally
            let denied = execute(
                &tools,
                "read",
                json!({"path": home.join(".ssh/id_ed25519")}),
            );
            assert_eq!(denied["ok"], false, "{denied}");
            assert!(
                denied["error"]
                    .as_str()
                    .unwrap()
                    .contains("blocked by sandbox policy"),
                "{denied}"
            );

            let allowed = execute(
                &tools,
                "read",
                json!({"path": home.join(".ssh/known_hosts")}),
            );
            assert_eq!(allowed["ok"], true, "{allowed}");

            // rg: searching a denied path fails directly; searching the parent skips .ssh and never leaks id_ed25519 content
            let rg_denied = execute(
                &tools,
                "rg",
                json!({"pattern": "TOKEN_FIND_ME", "path": home.join(".ssh/id_ed25519")}),
            );
            assert_eq!(rg_denied["ok"], false, "{rg_denied}");

            let rg_parent = execute(
                &tools,
                "rg",
                json!({"pattern": "TOKEN_FIND_ME", "path": home}),
            );
            assert_eq!(rg_parent["ok"], true, "{rg_parent}");
            let rg_text = rg_parent.to_string();
            assert!(rg_text.contains("public.txt"), "{rg_parent}");
            assert!(!rg_text.contains("id_ed25519"), "{rg_parent}");

            // glob: searching .ssh directly fails; searching the parent skips .ssh
            let glob_denied = execute(
                &tools,
                "glob",
                json!({"pattern": "*", "path": home.join(".ssh")}),
            );
            assert_eq!(glob_denied["ok"], false, "{glob_denied}");

            let glob_parent = execute(&tools, "glob", json!({"pattern": "**/*", "path": home}));
            assert_eq!(glob_parent["ok"], true, "{glob_parent}");
            let glob_text = glob_parent["content"].as_str().unwrap_or_default();
            assert!(glob_text.contains("public.txt"), "{glob_parent}");
            assert!(!glob_text.contains("id_ed25519"), "{glob_parent}");
        }
    }

    #[test]
    fn sandbox_permission_modes_and_overrides() {
        {
            use pp_config::config::{PermissionMode, ToolsSettings};

            let root = tempfile::tempdir().unwrap();
            let agent_dir = root.path().join("agent");
            fs::create_dir_all(&agent_dir).unwrap();
            let ws = root.path().join("ws");
            fs::create_dir_all(&ws).unwrap();

            // (description, configured mode, override, probe, write tool, expected verdict)
            // Available workspace-write: write/edit/bash run automatically under accept-edits;
            // off and auto degradation: the same write tools must return to approval (fail-closed with no handler);
            // explicit workspace-write + unavailable probe: fail-closed immediately.
            for (case, configured, mode_override, probe) in [
                (
                    "available workspace-write",
                    SandboxMode::WorkspaceWrite,
                    None,
                    ProbeResult::Available,
                ),
                (
                    "explicit /sandbox off override",
                    SandboxMode::WorkspaceWrite,
                    Some(SandboxMode::Off),
                    ProbeResult::Available,
                ),
                (
                    "auto degraded to off",
                    SandboxMode::Auto,
                    None,
                    ProbeResult::Unavailable {
                        reason: "degraded".into(),
                    },
                ),
            ] {
                let ws_dir = tempfile::Builder::new().tempdir_in(&ws).unwrap();
                fs::write(ws_dir.path().join("edit-target.txt"), "before\n").unwrap();
                let mut tools = Tools::new(ws_dir.path().to_path_buf(), EditMode::Replace).unwrap();
                let sandbox_settings = SandboxSettings {
                    mode: configured,
                    network: !case.contains("auto degraded"),
                    ..Default::default()
                };
                let sbx = Arc::new(Sandbox::with_probe_for_test(
                    sandbox_settings.clone(),
                    ws_dir.path(),
                    None,
                    Some(Path::new("/tmp")),
                    probe,
                ));
                if let Some(mode) = mode_override {
                    sbx.set_mode_override(Some(mode));
                }
                tools.set_sandbox(sbx);
                let is_degraded = case.contains("auto degraded");
                let startup = if is_degraded {
                    None
                } else {
                    Some(PermissionMode::AcceptEdits)
                };
                tools.permission =
                    pp_permission::Gate::for_process(&agent_dir, startup, mode_override.is_some());
                let mut permission_map = std::collections::BTreeMap::new();
                if is_degraded {
                    permission_map.insert(
                        "write".to_owned(),
                        pp_config::config::PermissionPolicy::Allow,
                    );
                    permission_map.insert(
                        "edit".to_owned(),
                        pp_config::config::PermissionPolicy::Allow,
                    );
                }
                tools.permission.set_config(ToolsSettings {
                    permission: permission_map,
                    sandbox: sandbox_settings,
                    ..Default::default()
                });
                assert_eq!(
                    tools.permission.snapshot(),
                    if is_degraded {
                        PermissionMode::Manual
                    } else {
                        PermissionMode::AcceptEdits
                    }
                );

                let expect_auto = case.contains("available workspace-write");
                for (tool, arguments, marker) in [
                    (
                        "write",
                        json!({"path": "w.txt", "content": "written"}),
                        "w.txt",
                    ),
                    (
                        "edit",
                        json!({"path": "edit-target.txt", "edits": [
                            {"oldText": "before", "newText": "after"}
                        ]}),
                        "edit-target.txt",
                    ),
                ] {
                    let marker_path = ws_dir.path().join(marker);
                    let result = execute(&tools, tool, arguments);
                    assert_eq!(result["ok"], true, "{case} / {tool}: {result}");
                    assert!(marker_path.exists(), "{case} / {tool}: {result}");
                }

                let bash_marker = ws_dir.path().join("bash-marker");
                let bash = execute(
                    &tools,
                    "bash",
                    json!({"command": format!("printf x > {}", bash_marker.display())}),
                );
                assert_eq!(bash["ok"], expect_auto, "{case} / bash: {bash}");
                assert_eq!(bash_marker.exists(), expect_auto);
            }

            // Explicit workspace-write + platform unavailable: fail-closed before approval.
            let ws_dir = tempfile::Builder::new().tempdir_in(&ws).unwrap();
            let mut tools = Tools::new(ws_dir.path().to_path_buf(), EditMode::Replace).unwrap();
            tools.set_sandbox(Arc::new(Sandbox::with_probe_for_test(
                SandboxSettings {
                    mode: SandboxMode::WorkspaceWrite,
                    ..Default::default()
                },
                ws_dir.path(),
                None,
                Some(Path::new("/tmp")),
                ProbeResult::Unavailable {
                    reason: "nested".into(),
                },
            )));
            tools.permission = pp_permission::Gate::for_process(
                &agent_dir,
                Some(PermissionMode::AcceptEdits),
                false,
            );
            tools.permission.set_config(ToolsSettings::default());
            tools.permission.set_handler(Box::new(|_, _| {
                panic!("explicitly enabled but unavailable must fail-closed directly, without entering approval")
            }));
            let blocked = execute(
                &tools,
                "bash",
                json!({"command": format!("printf x > {}", ws_dir.path().join("nope").display())}),
            );
            assert_eq!(blocked["ok"], false, "{blocked}");
            assert!(
                blocked["error"]
                    .as_str()
                    .unwrap()
                    .contains("is enabled but unavailable"),
                "{blocked}"
            );
            assert!(!ws_dir.path().join("nope").exists());

            // With a handler, the degraded scenario goes through ordinary approval and runs normally once approved.
            let ws_dir = tempfile::Builder::new().tempdir_in(&ws).unwrap();
            let mut tools = Tools::new(ws_dir.path().to_path_buf(), EditMode::Replace).unwrap();
            let sandbox_settings = SandboxSettings {
                mode: SandboxMode::Auto,
                network: false,
                ..Default::default()
            };
            tools.set_sandbox(Arc::new(Sandbox::with_probe_for_test(
                sandbox_settings.clone(),
                ws_dir.path(),
                None,
                Some(Path::new("/tmp")),
                ProbeResult::Unavailable {
                    reason: "degraded".into(),
                },
            )));
            tools.permission = pp_permission::Gate::for_process(&agent_dir, None, false);
            tools.permission.set_config(ToolsSettings {
                sandbox: sandbox_settings,
                ..Default::default()
            });
            tools.permission.set_handler(Box::new(|request, _| {
                assert!(
                    request.reason.contains("outside the workspace sandbox")
                        || request.reason.contains("manual mode"),
                    "{reason}",
                    reason = request.reason
                );
                Ok(PermissionDecision::Approve)
            }));
            let approved = execute(
                &tools,
                "write",
                json!({"path": "approved.txt", "content": "ok"}),
            );
            assert_eq!(approved["ok"], true, "{approved}");
            assert_eq!(
                fs::read_to_string(ws_dir.path().join("approved.txt")).unwrap(),
                "ok"
            );
        }

        {
            use pp_config::config::{PermissionMode, PermissionPolicy, ToolsSettings};
            let dir = tempfile::tempdir().unwrap();
            let tools =
                tools_with_sandbox(&dir, dir.path(), SandboxMode::Auto, ProbeResult::Available);
            tools.permission.set_config(ToolsSettings {
                permission: [("bash".into(), PermissionPolicy::Deny)].into(),
                ..Default::default()
            });
            tools
                .permission
                .select(Some(PermissionMode::AcceptEdits))
                .unwrap();
            let result = execute(
                &tools,
                "bash",
                json!({
                    "command": "printf done > denied",
                    "sandbox_permissions": {"network": true},
                }),
            );
            assert_eq!(result["ok"], false, "{result}");
            assert!(
                result["error"]
                    .as_str()
                    .unwrap()
                    .contains("permission policy")
            );
            assert!(!dir.path().join("denied").exists());
        }

        {
            use pp_config::config::{PermissionMode, ToolsSettings};
            let dir = tempfile::tempdir().unwrap();
            let agent_dir = dir.path().join("agent");
            std::fs::create_dir_all(&agent_dir).unwrap();
            let mut tools = Tools::new(dir.path().to_path_buf(), EditMode::Replace).unwrap();
            tools.set_sandbox(Arc::new(Sandbox::with_probe_for_test(
                SandboxSettings {
                    mode: SandboxMode::Auto,
                    network: false,
                    ..Default::default()
                },
                dir.path(),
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
                .select(Some(PermissionMode::Manual))
                .unwrap();

            let first = execute(&tools, "write", json!({"path": "a.txt", "content": "one"}));
            assert_eq!(first["ok"], false, "{first}");

            tools
                .permission
                .select(Some(PermissionMode::FullAccess))
                .unwrap();
            let second = execute(&tools, "write", json!({"path": "a.txt", "content": "one"}));
            assert_eq!(second["ok"], true, "{second}");
            let third = execute(
                &tools,
                "bash",
                json!({
                    "command": "printf ok > b.txt",
                    "sandbox_permissions": {"network": true},
                }),
            );
            assert_eq!(third["ok"], true, "{third}");
            assert_eq!(fs::read_to_string(dir.path().join("b.txt")).unwrap(), "ok");
        }

        {
            use pp_config::config::{PermissionMode, ToolsSettings};

            let dir = tempfile::tempdir().unwrap();
            let agent_dir = dir.path().join("agent");
            fs::create_dir_all(&agent_dir).unwrap();
            let mut tools = Tools::new(dir.path().to_path_buf(), EditMode::Replace).unwrap();
            let sandbox = Arc::new(Sandbox::with_probe_for_test(
                SandboxSettings {
                    mode: SandboxMode::WorkspaceWrite,
                    ..Default::default()
                },
                dir.path(),
                None,
                Some(Path::new("/tmp")),
                ProbeResult::Available,
            ));
            sandbox.set_mode_override(Some(SandboxMode::ReadOnly));
            tools.set_sandbox(Arc::clone(&sandbox));
            tools.permission =
                pp_permission::Gate::for_process(&agent_dir, Some(PermissionMode::Manual), true);
            tools.permission.set_config(ToolsSettings::default());

            let gate = tools.permission.clone();
            let sbx = Arc::clone(&sandbox);
            tools.permission.set_handler(Box::new(move |_, _| {
                gate.select(Some(PermissionMode::AcceptEdits)).unwrap();
                sbx.set_mode_override(None);
                Ok(PermissionDecision::Approve)
            }));

            let first = execute(
                &tools,
                "write",
                json!({"path": "frozen.txt", "content": "1"}),
            );
            assert_eq!(first["ok"], true, "{first}");
            assert_eq!(
                fs::read_to_string(dir.path().join("frozen.txt")).unwrap(),
                "1"
            );

            tools.permission.set_handler(Box::new(|_, _| {
                panic!("workspace-write should not prompt for ordinary workspace write")
            }));
            let second = execute(&tools, "write", json!({"path": "next.txt", "content": "2"}));
            assert_eq!(second["ok"], true, "{second}");
            assert_eq!(
                fs::read_to_string(dir.path().join("next.txt")).unwrap(),
                "2"
            );
        }
    }

    #[test]
    fn sandbox_url_and_bash_escalation_gates() {
        {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().join("home");
            fs::create_dir_all(&home).unwrap();
            let workflow = WorkflowState::default();

            for (mode, network, probe) in [
                (SandboxMode::ReadOnly, false, ProbeResult::Available),
                (
                    SandboxMode::WorkspaceWrite,
                    true,
                    ProbeResult::Unavailable {
                        reason: "nested".into(),
                    },
                ),
            ] {
                let mut tools = Tools::new(root.path().to_path_buf(), EditMode::Replace).unwrap();
                tools
                    .permission
                    .select(Some(pp_config::config::PermissionMode::AcceptEdits))
                    .unwrap();
                tools.set_sandbox(Arc::new(Sandbox::with_probe_for_test(
                    SandboxSettings {
                        mode,
                        network,
                        ..Default::default()
                    },
                    root.path(),
                    Some(&home),
                    Some(Path::new("/tmp")),
                    probe,
                )));
                let exec = tools.execute_with_web(
                    "read",
                    &json!({"path": "https://example.com/secret"}).to_string(),
                    "read-url-sbx",
                    ToolPolicy::Execute {
                        workflow: &workflow,
                    },
                    None,
                    &CancellationToken::new(),
                    &mut |_| {},
                    &mut |_, _| {
                        unreachable!("web handler must not be called when sandbox blocks URL read")
                    },
                );
                let val: Value = serde_json::from_str(&exec.output).unwrap();
                assert_eq!(val["ok"], false, "{val}");
            }
        }

        {
            use pp_config::config::{PermissionMode, ToolsSettings};
            let dir = tempfile::tempdir().unwrap();
            let mut tools = Tools::new(dir.path().to_path_buf(), EditMode::Replace).unwrap();
            tools.set_sandbox(Arc::new(Sandbox::with_probe_for_test(
                SandboxSettings {
                    network: false,
                    ..Default::default()
                },
                dir.path(),
                None,
                Some(Path::new("/tmp")),
                ProbeResult::Available,
            )));
            tools.permission.set_config(ToolsSettings::default());
            tools
                .permission
                .select(Some(PermissionMode::AcceptEdits))
                .unwrap();

            for (mode, decision, marker, expected) in [
                ("foreground", PermissionDecision::Deny, "denied", false),
                ("foreground", PermissionDecision::Approve, "approved", true),
                (
                    "background",
                    PermissionDecision::Deny,
                    "denied-background",
                    false,
                ),
                (
                    "background",
                    PermissionDecision::Approve,
                    "approved-background",
                    true,
                ),
            ] {
                let target = dir.path().join(marker);
                let before = target.clone();
                tools.permission.set_handler(Box::new(move |request, _| {
                    assert!(!before.exists(), "the command started before authorization");
                    assert!(request.reason.contains("outbound network"));
                    Ok(decision)
                }));
                let response = execute(
                    &tools,
                    "bash",
                    json!({
                        "mode": mode,
                        "command": format!("printf done > {marker}"),
                        "sandbox_permissions": {"network": true},
                    }),
                );
                assert_eq!(response["ok"], expected, "{response}");
                if expected && mode == "background" {
                    let id = response["task_id"].as_str().unwrap();
                    let completed =
                        background_wait(&tools, id, |snapshot| snapshot["status"] != "running");
                    assert_eq!(completed["exit_code"], 0, "{completed}");
                }
                assert_eq!(target.exists(), expected);
            }

            tools.permission.set_handler(Box::new(|_, _| {
                panic!("a plain command failure must not open a sandbox permission prompt")
            }));
            let failed = execute(
                &tools,
                "bash",
                json!({
                    "command": "printf once >> failed; printf 'Permission denied'; exit 1",
                }),
            );
            assert_eq!(failed["ok"], false, "{failed}");
            assert_eq!(
                fs::read_to_string(dir.path().join("failed")).unwrap(),
                "once"
            );
        }

        {
            use pp_config::config::{PermissionMode, ToolsSettings};

            let dir = tempfile::tempdir().unwrap();
            let agent_dir = dir.path().join("agent");
            fs::create_dir_all(&agent_dir).unwrap();

            let mut yolo_sandboxed =
                Tools::new(dir.path().to_path_buf(), EditMode::Replace).unwrap();
            let sandbox = Arc::new(Sandbox::with_probe_for_test(
                SandboxSettings {
                    mode: SandboxMode::WorkspaceWrite,
                    network: false,
                    ..Default::default()
                },
                dir.path(),
                None,
                Some(Path::new("/tmp")),
                ProbeResult::Available,
            ));
            sandbox.set_mode_override(Some(SandboxMode::ReadOnly));
            yolo_sandboxed.set_sandbox(sandbox);
            yolo_sandboxed.permission = pp_permission::Gate::for_process(
                &agent_dir,
                Some(PermissionMode::FullAccess),
                true,
            );
            yolo_sandboxed
                .permission
                .set_config(ToolsSettings::default());
            let _ = execute(
                &yolo_sandboxed,
                "bash",
                json!({
                    "command": "printf ok",
                    "sandbox_permissions": {"network": true},
                }),
            );

            for (mode, override_mode, probe, startup, expected_mode) in [
                (
                    SandboxMode::WorkspaceWrite,
                    Some(SandboxMode::Off),
                    ProbeResult::Available,
                    Some(PermissionMode::AcceptEdits),
                    PermissionMode::AcceptEdits,
                ),
                (
                    SandboxMode::Auto,
                    None,
                    ProbeResult::Unavailable {
                        reason: "degraded".into(),
                    },
                    None,
                    PermissionMode::Manual,
                ),
            ] {
                let mut tools = Tools::new(dir.path().to_path_buf(), EditMode::Replace).unwrap();
                let settings = SandboxSettings {
                    mode,
                    network: false,
                    ..Default::default()
                };
                let sbx = Arc::new(Sandbox::with_probe_for_test(
                    settings.clone(),
                    dir.path(),
                    None,
                    Some(Path::new("/tmp")),
                    probe,
                ));
                if let Some(ov) = override_mode {
                    sbx.set_mode_override(Some(ov));
                }
                tools.set_sandbox(sbx);
                tools.permission =
                    pp_permission::Gate::for_process(&agent_dir, startup, override_mode.is_some());
                tools.permission.set_config(ToolsSettings {
                    sandbox: settings,
                    ..Default::default()
                });
                assert_eq!(tools.permission.snapshot(), expected_mode);
                let res = execute(
                    &tools,
                    "bash",
                    json!({
                        "command": "printf should-not-run > nope.txt",
                        "sandbox_permissions": {"network": true},
                    }),
                );
                assert_eq!(res["ok"], false, "{res}");
                assert!(!dir.path().join("nope.txt").exists());
            }
        }
    }
}
