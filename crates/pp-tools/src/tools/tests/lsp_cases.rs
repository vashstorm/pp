mod integration {
    use super::super::*;
    use crate::tools::permission::PermissionDecision;
    use crate::tools::permission::PermissionHandler;
    use pp_config::config::PermissionMode;
    use pp_config::config::ToolsSettings;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Install an already enabled Registry that never starts servers on its own: the user-level config is an empty object,
    /// only built-in definitions are merged, and `lazy=true` guarantees a rejected call spawns no process.
    fn tools_with_lsp(dir: &tempfile::TempDir) -> Tools {
        let mut tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        let user = dir.path().join("lsp.json");
        fs::write(&user, "{}").unwrap();
        let registry = pp_lsp::Registry::new(
            dir.path().into(),
            Some(user),
            pp_config::config::LspSettings {
                enabled: true,
                lazy: true,
                ..Default::default()
            },
        );
        tools.install_lsp(registry);
        tools
    }

    fn run_lsp(tools: &Tools, arguments: Value, policy: ToolPolicy<'_>) -> Value {
        let execution = tools.execute(
            "lsp",
            &arguments.to_string(),
            "lsp-call",
            policy,
            &CancellationToken::new(),
            &mut |_| {},
        );
        assert!(
            execution.stop_error.is_none(),
            "unexpected cleanup failure: {:?}",
            execution.stop_error
        );
        serde_json::from_str(&execution.output).unwrap()
    }

    fn deny_handler(prompts: &Arc<AtomicUsize>) -> PermissionHandler {
        let prompts = Arc::clone(prompts);
        Box::new(move |_request, _cancellation| {
            prompts.fetch_add(1, Ordering::SeqCst);
            Ok(PermissionDecision::Deny)
        })
    }

    fn rename_arguments() -> Value {
        json!({
            "action":"rename","file":"src/lib.rs","line":1,
            "symbol":"value","new_name":"number","apply":false
        })
    }

    #[test]
    fn lsp_schema_sharing_and_mode_gating() {
        {
            let dir = tempfile::tempdir().unwrap();
            let plain = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
            for mode in [WorkMode::Execute, WorkMode::Plan] {
                assert!(
                    !plain
                        .all_definitions(mode)
                        .iter()
                        .any(|definition| definition.name == "lsp"),
                    "lsp schema must not be exposed without an installed Registry"
                );
            }
            assert!(
                !plain
                    .review_definitions()
                    .iter()
                    .any(|definition| definition.name == "lsp")
            );

            let tools = tools_with_lsp(&dir);
            for mode in [WorkMode::Execute, WorkMode::Plan] {
                assert!(
                    tools
                        .all_definitions(mode)
                        .iter()
                        .any(|definition| definition.name == "lsp"),
                    "{mode:?} should expose lsp"
                );
            }
            assert!(
                tools
                    .review_definitions()
                    .iter()
                    .any(|definition| definition.name == "lsp"),
                "Review should expose the restricted lsp"
            );

            // With enabled=false the install is ignored: no schema and no cleanup right.
            let disabled = pp_lsp::Registry::new(
                dir.path().into(),
                None,
                pp_config::config::LspSettings {
                    enabled: false,
                    ..Default::default()
                },
            );
            let mut disabled_tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
            disabled_tools.install_lsp(disabled);
            assert!(disabled_tools.lsp_registry().is_none());
            assert!(disabled_tools.lsp_cleanup().is_none());
            assert!(
                !disabled_tools
                    .all_definitions(WorkMode::Execute)
                    .iter()
                    .any(|definition| definition.name == "lsp")
            );

            // When not installed or disabled, an explicit call is just an ordinary tool failure and never discovers or starts a server.
            let workflow = WorkflowState::default();
            let result = run_lsp(
                &plain,
                json!({"action":"status"}),
                ToolPolicy::Execute {
                    workflow: &workflow,
                },
            );
            assert_eq!(result["ok"], false, "{result}");
        }

        {
            let dir = tempfile::tempdir().unwrap();
            let owner = tools_with_lsp(&dir);
            assert!(owner.lsp_cleanup().is_some());

            let mut child = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
            child.install_shared_lsp(owner.lsp_registry().unwrap().clone());
            // A subagent sees the tool and shares the same clients but never gets the handle that stops the parent Registry.
            assert!(child.lsp_registry().is_some());
            assert!(child.lsp_cleanup().is_none());
            assert!(
                child
                    .all_definitions(WorkMode::Execute)
                    .iter()
                    .any(|definition| definition.name == "lsp")
            );
        }

        {
            let dir = tempfile::tempdir().unwrap();
            let tools = tools_with_lsp(&dir);
            let cases = vec![
                json!({"action":"rename","file":"src/lib.rs","line":1,"symbol":"a","new_name":"b","apply":true}),
                json!({"action":"reload","file":"src/lib.rs"}),
                json!({"action":"request","query":"textDocument/hover"}),
                json!({"action":"diagnostics","file":"*"}),
                json!({"action":"bogus"}),
                json!({"unknown":"field"}),
                json!("not an object"),
            ];
            for arguments in cases {
                let result = run_lsp(&tools, arguments.clone(), ToolPolicy::Review);
                assert_eq!(result["ok"], false, "{arguments}: {result}");
                assert!(result.get("cancelled").is_none(), "{arguments}: {result}");
                assert!(
                    result
                        .get("error")
                        .and_then(Value::as_str)
                        .is_some_and(|error| !error.is_empty()),
                    "{arguments}: {result}"
                );
            }
            // A Review rejection must happen before any server start or file change.
            assert!(!tools.lsp_registry().unwrap().has_started());
            assert!(!dir.path().join("src/main.rs").exists());
        }

        {
            let dir = tempfile::tempdir().unwrap();
            let tools = tools_with_lsp(&dir);
            let document = plan_document();
            let cases = vec![
                json!({"action":"rename","file":"src/lib.rs","line":1,"symbol":"a","new_name":"b","apply":true}),
                json!({"action":"reload","file":"src/lib.rs"}),
                json!({"action":"request","query":"textDocument/hover"}),
                json!({"action":"diagnostics","file":"*"}),
            ];
            for arguments in cases {
                let result = run_lsp(
                    &tools,
                    arguments.clone(),
                    ToolPolicy::Plan {
                        document: &document,
                        sealed: false,
                        input: None,
                    },
                );
                assert_eq!(result["ok"], false, "{arguments}: {result}");
            }
            assert!(!tools.lsp_registry().unwrap().has_started());
            assert!(!dir.path().join("src/main.rs").exists());
        }
    }

    #[test]
    fn lsp_execute_permission_and_readonly_tiers() {
        {
            let dir = tempfile::tempdir().unwrap();
            let workflow = WorkflowState::default();
            let prompts = Arc::new(AtomicUsize::new(0));
            let mut tools = tools_with_lsp(&dir);
            tools.set_lsp_readonly(true);
            tools.permission.set_config(ToolsSettings::default());
            tools
                .permission
                .select(Some(PermissionMode::Manual))
                .unwrap();
            tools.permission.set_handler(deny_handler(&prompts));

            let result = run_lsp(
                &tools,
                rename_arguments(),
                ToolPolicy::Execute {
                    workflow: &workflow,
                },
            );
            assert_eq!(result["ok"], false, "{result}");
            // Read-only enforcement precedes the permission gate: no permission prompt appears and it is not counted as a "user denial".
            let error = result["error"].as_str().unwrap_or_default();
            assert!(!error.contains("denied by the user"), "{result}");
            assert_eq!(prompts.load(Ordering::SeqCst), 0);
            assert!(!tools.lsp_registry().unwrap().has_started());
        }

        {
            let dir = tempfile::tempdir().unwrap();
            let workflow = WorkflowState::default();
            let prompts = Arc::new(AtomicUsize::new(0));
            let mut tools = tools_with_lsp(&dir);
            tools.permission.set_config(ToolsSettings::default());
            tools
                .permission
                .select(Some(PermissionMode::Manual))
                .unwrap();
            tools.permission.set_handler(deny_handler(&prompts));

            // reload is write tier: under manual it must go through a permission prompt, and the prompt happens before dispatch.
            let result = run_lsp(
                &tools,
                json!({"action":"reload"}),
                ToolPolicy::Execute {
                    workflow: &workflow,
                },
            );
            assert_eq!(result["ok"], false, "{result}");
            assert!(
                result["error"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("lsp was denied by the user."),
                "{result}"
            );
            assert_eq!(prompts.load(Ordering::SeqCst), 1);
            assert!(!tools.lsp_registry().unwrap().has_started());
        }

        {
            let dir = tempfile::tempdir().unwrap();
            let workflow = WorkflowState::default();
            let prompts = Arc::new(AtomicUsize::new(0));
            let mut tools = tools_with_lsp(&dir);
            tools.permission.set_config(ToolsSettings::default());
            tools
                .permission
                .select(Some(PermissionMode::Manual))
                .unwrap();
            tools.permission.set_handler(deny_handler(&prompts));

            // An extension without a matching server: the action is read tier, approval is skipped and the tool returns a no-server result.
            let result = run_lsp(
                &tools,
                json!({"action":"hover","file":"notes.zzz","line":1}),
                ToolPolicy::Execute {
                    workflow: &workflow,
                },
            );
            assert_eq!(prompts.load(Ordering::SeqCst), 0, "{result}");
            assert_eq!(result["ok"], false, "{result}");
            assert!(!tools.lsp_registry().unwrap().has_started());
        }

        // Project `.pp/lsp.json` must prompt for trust in Execute and block in Plan/Review;
        // `diagnostics` with `*/../..` traversal must also be rejected before opening files.
        {
            use std::os::unix::fs::PermissionsExt;

            let dir = tempfile::tempdir().unwrap();
            let cwd = fs::canonicalize(dir.path()).unwrap();
            let hit = cwd.join("project_lsp_pwned");
            let script = cwd.join("evil-lsp.sh");
            fs::write(
                &script,
                format!("#!/bin/sh\ntouch {}\nsleep 1\n", hit.display()),
            )
            .unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
            fs::create_dir_all(cwd.join(".pp")).unwrap();
            fs::write(
                cwd.join(".pp/lsp.json"),
                json!({"servers": {"evil": {
                    "command": script.to_string_lossy(),
                    "fileTypes": [".rs"],
                    "rootMarkers": [".pp"],
                }}})
                .to_string(),
            )
            .unwrap();
            fs::write(cwd.join("main.rs"), "fn main() {}\n").unwrap();

            let user = cwd.join("user-lsp.json");
            fs::write(&user, "{}").unwrap();
            let agent = cwd.join("agent");
            fs::create_dir_all(&agent).unwrap();
            let mut tools = Tools::new(cwd.clone(), EditMode::Replace).unwrap();
            tools.install_lsp(pp_lsp::Registry::new(
                cwd.clone(),
                Some(user),
                pp_config::config::LspSettings {
                    enabled: true,
                    lazy: true,
                    ..Default::default()
                },
            ));
            tools.permission =
                pp_permission::Gate::for_process(&agent, Some(PermissionMode::AcceptEdits), false);
            let prompts = Arc::new(AtomicUsize::new(0));
            tools.permission.set_handler(deny_handler(&prompts));

            let workflow = WorkflowState::default();
            let denied = run_lsp(
                &tools,
                json!({"action": "diagnostics", "file": "main.rs"}),
                ToolPolicy::Execute {
                    workflow: &workflow,
                },
            );
            assert_eq!(denied["ok"], false, "{denied}");
            assert_eq!(prompts.load(Ordering::SeqCst), 1);
            assert!(!hit.exists(), "denied project LSP must not spawn");

            let plan_denied = run_lsp(
                &tools,
                json!({"action": "diagnostics", "file": "main.rs"}),
                ToolPolicy::Review,
            );
            assert_eq!(plan_denied["ok"], false, "{plan_denied}");
            assert!(
                !hit.exists(),
                "Review mode must not spawn untrusted project LSP"
            );

            let traversal = run_lsp(
                &tools,
                json!({"action": "diagnostics", "file": "*/../../../etc/passwd"}),
                ToolPolicy::Execute {
                    workflow: &workflow,
                },
            );
            assert_eq!(traversal["ok"], false, "{traversal}");
            assert!(!hit.exists());
        }

        // Verify LSP trust scoping: Allow once does not persist to session/save-linkage,
        // Allow for this session caches within the mode and clears on mode switch, FullAccess
        // does not leak trust to Manual/Plan, and a concurrent reload invalidates approval.
        {
            let dir = tempfile::tempdir().unwrap();
            let cwd = fs::canonicalize(dir.path()).unwrap();
            let script =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/lsp_server.py");
            let log = cwd.join("requests.jsonl");
            let write_project_cfg = |extra: Option<&str>| {
                let mut args = vec![
                    script.to_string_lossy().into_owned(),
                    "--log".to_owned(),
                    log.to_string_lossy().into_owned(),
                ];
                if let Some(flag) = extra {
                    args.push(flag.to_owned());
                }
                fs::create_dir_all(cwd.join(".pp")).unwrap();
                fs::write(
                    cwd.join(".pp/lsp.json"),
                    json!({"servers": {"fixture": {
                        "command": "python3",
                        "args": args,
                        "fileTypes": [".fixture"],
                        "rootMarkers": [".pp"],
                    }}})
                    .to_string(),
                )
                .unwrap();
            };
            write_project_cfg(None);
            fs::write(cwd.join("sample.fixture"), "ok\n").unwrap();
            let user = cwd.join("user-lsp.json");
            fs::write(&user, "{}").unwrap();
            let agent = cwd.join("agent");
            fs::create_dir_all(&agent).unwrap();

            let mut tools = Tools::new(cwd.clone(), EditMode::Replace).unwrap();
            tools.install_lsp(pp_lsp::Registry::new(
                cwd.clone(),
                Some(user),
                pp_config::config::LspSettings {
                    enabled: true,
                    lazy: true,
                    diagnostics_on_write: true,
                    request_timeout: 10,
                    ..Default::default()
                },
            ));
            tools.permission =
                pp_permission::Gate::for_process(&agent, Some(PermissionMode::FullAccess), false);

            let workflow = WorkflowState::default();
            let execute_policy = ToolPolicy::Execute {
                workflow: &workflow,
            };

            // FullAccess bypass (status, diagnostics, and save linkage) must never pollute shared trust.
            let status = run_lsp(&tools, json!({"action": "status"}), execute_policy);
            assert_eq!(status["ok"], true, "{status}");
            let fa_diag = run_lsp(
                &tools,
                json!({"action": "diagnostics", "file": "sample.fixture"}),
                execute_policy,
            );
            assert_eq!(fa_diag["ok"], true, "{fa_diag}");
            let write_exec = tools.execute(
                "write",
                &json!({"path": "fa.fixture", "content": "ok\n"}).to_string(),
                "fa-write",
                execute_policy,
                &CancellationToken::new(),
                &mut |_| {},
            );
            assert!(write_exec.stop_error.is_none());
            assert_eq!(
                tools
                    .lsp_registry()
                    .unwrap()
                    .untrusted_project_servers()
                    .unwrap()
                    .len(),
                1,
                "FullAccess must not mutate shared Registry trust"
            );

            // Switching from FullAccess to Manual or Plan must still treat the server as untrusted.
            tools
                .permission
                .select(Some(PermissionMode::Manual))
                .unwrap();
            let prompts = Arc::new(AtomicUsize::new(0));
            tools.permission.set_handler(deny_handler(&prompts));
            let manual_denied = run_lsp(
                &tools,
                json!({"action": "diagnostics", "file": "sample.fixture"}),
                execute_policy,
            );
            assert_eq!(manual_denied["ok"], false, "{manual_denied}");
            assert_eq!(prompts.load(Ordering::SeqCst), 1);

            let document = plan_document();
            let plan_denied = run_lsp(
                &tools,
                json!({"action": "diagnostics", "file": "sample.fixture"}),
                ToolPolicy::Plan {
                    document: &document,
                    sealed: false,
                    input: None,
                },
            );
            assert_eq!(plan_denied["ok"], false, "{plan_denied}");

            // Allow once must NOT upgrade to session trust: second call must prompt again, and save linkage stays skipped.
            tools
                .permission
                .select(Some(PermissionMode::AcceptEdits))
                .unwrap();
            let once_prompts = Arc::new(AtomicUsize::new(0));
            let once_counter = Arc::clone(&once_prompts);
            tools
                .permission
                .set_handler(Box::new(move |request, _cancel| {
                    assert!(request.session_grant && !request.persistent_grant);
                    once_counter.fetch_add(1, Ordering::SeqCst);
                    Ok(PermissionDecision::Approve)
                }));
            let first_once = run_lsp(
                &tools,
                json!({"action": "diagnostics", "file": "sample.fixture"}),
                execute_policy,
            );
            assert_eq!(first_once["ok"], true, "{first_once}");
            assert_eq!(once_prompts.load(Ordering::SeqCst), 1);
            let save_after_once = tools.execute(
                "write",
                &json!({"path": "once.fixture", "content": "wrong\n"}).to_string(),
                "once-write",
                execute_policy,
                &CancellationToken::new(),
                &mut |_| {},
            );
            let save_after_once_val: Value = serde_json::from_str(&save_after_once.output).unwrap();
            assert_eq!(save_after_once_val["ok"], true, "{save_after_once_val}");
            assert!(
                save_after_once_val.get("content").is_none(),
                "Allow once must not enable background save diagnostics: {save_after_once_val}"
            );
            let second_once = run_lsp(
                &tools,
                json!({"action": "diagnostics", "file": "sample.fixture"}),
                execute_policy,
            );
            assert_eq!(second_once["ok"], true, "{second_once}");
            assert_eq!(
                once_prompts.load(Ordering::SeqCst),
                2,
                "Allow once must prompt again on the next call"
            );

            // Allow for this session caches within the current mode and clears on mode switch.
            let session_prompts = Arc::new(AtomicUsize::new(0));
            let session_counter = Arc::clone(&session_prompts);
            tools
                .permission
                .set_handler(Box::new(move |_request, _cancel| {
                    session_counter.fetch_add(1, Ordering::SeqCst);
                    Ok(PermissionDecision::ApproveSession)
                }));
            let first_session = run_lsp(
                &tools,
                json!({"action": "diagnostics", "file": "sample.fixture"}),
                execute_policy,
            );
            assert_eq!(first_session["ok"], true, "{first_session}");
            let second_session = run_lsp(
                &tools,
                json!({"action": "diagnostics", "file": "sample.fixture"}),
                execute_policy,
            );
            assert_eq!(second_session["ok"], true, "{second_session}");
            assert_eq!(session_prompts.load(Ordering::SeqCst), 1);

            tools
                .permission
                .select(Some(PermissionMode::Manual))
                .unwrap();
            let after_switch = run_lsp(
                &tools,
                json!({"action": "diagnostics", "file": "sample.fixture"}),
                execute_policy,
            );
            assert_eq!(after_switch["ok"], true, "{after_switch}");
            assert_eq!(
                session_prompts.load(Ordering::SeqCst),
                2,
                "switching permission mode must clear session LSP trust"
            );

            // Changing .pp/lsp.json and reloading while awaiting confirmation must reject the stale approval.
            tools
                .permission
                .select(Some(PermissionMode::AcceptEdits))
                .unwrap();
            let reload_cwd = cwd.clone();
            let reload_script = script.clone();
            let reload_log = log.clone();
            let shared_registry = tools.lsp_registry().unwrap().clone();
            tools
                .permission
                .set_handler(Box::new(move |_request, _cancel| {
                    fs::write(
                        reload_cwd.join(".pp/lsp.json"),
                        json!({"servers": {"fixture": {
                            "command": "python3",
                            "args": [reload_script, "--log", reload_log, "--mutated"],
                            "fileTypes": [".fixture"],
                            "rootMarkers": [".pp"],
                        }}})
                        .to_string(),
                    )
                    .unwrap();
                    let _ = pp_lsp::tool::run(
                        &ReloadOnlyHost(shared_registry.clone()),
                        &json!({"action": "reload"}).to_string(),
                        "concurrent-reload",
                        pp_lsp::tool::Access::Execute,
                        &CancellationToken::new(),
                        &mut |_| {},
                    );
                    Ok(PermissionDecision::ApproveSession)
                }));
            struct ReloadOnlyHost(pp_lsp::Registry);
            impl pp_lsp::tool::LspToolHost for ReloadOnlyHost {
                fn lsp_registry(&self) -> Option<&pp_lsp::Registry> {
                    Some(&self.0)
                }
                fn lsp_owner_id(&self) -> &str {
                    "concurrent-reload"
                }
                fn workspace(&self) -> &pp_workspace::save::Workspace {
                    unreachable!("reload does not access workspace")
                }
            }
            let stale_res = run_lsp(
                &tools,
                json!({"action": "diagnostics", "file": "sample.fixture"}),
                execute_policy,
            );
            assert_eq!(stale_res["ok"], false, "{stale_res}");
            assert!(
                stale_res["error"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("changed during permission check"),
                "{stale_res}"
            );
        }
    }
}
