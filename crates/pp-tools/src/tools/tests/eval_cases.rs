mod integration {
    use super::super::*;
    use crate::permission::{PermissionDecision, PermissionRequest};
    use crate::ports::{PostToolCall, PostToolOutcome, PreToolOutcome, ToolHookCall};
    use pp_config::config::{EvalSettings, PermissionMode};
    use std::sync::{Arc, Mutex};

    struct StubHook {
        calls: Mutex<Vec<String>>,
        deny_tool: Option<String>,
        rewrite_write_content: Option<String>,
        post_context: Option<String>,
    }

    impl StubHook {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                deny_tool: None,
                rewrite_write_content: None,
                post_context: None,
            }
        }
    }

    impl ToolHookCall for StubHook {
        fn deny_reason(&self) -> Option<&str> {
            None
        }

        fn ask_reason(&self) -> Option<&str> {
            None
        }

        fn pre_context(&self) -> &[String] {
            &[]
        }

        fn run_pre_nested_tool(
            &self,
            name: &str,
            _call_id: &str,
            arguments: &str,
            _cancellation: &CancellationToken,
            _emit: &mut dyn FnMut(AgentEvent),
        ) -> Result<Option<PreToolOutcome>> {
            self.calls.lock().unwrap().push(format!("pre:{name}"));
            if self.deny_tool.as_deref() == Some(name) {
                return Ok(Some(PreToolOutcome {
                    deny_reason: Some(format!("hook blocked {name}")),
                    ..Default::default()
                }));
            }
            if name == "write"
                && let Some(content) = &self.rewrite_write_content
            {
                let mut val: Value = serde_json::from_str(arguments)?;
                val["content"] = json!(content);
                return Ok(Some(PreToolOutcome {
                    updated_arguments: Some(val.to_string()),
                    ..Default::default()
                }));
            }
            Ok(None)
        }

        fn run_post_tool(
            &self,
            call: PostToolCall<'_>,
            _cancellation: &CancellationToken,
            _emit: &mut dyn FnMut(AgentEvent),
        ) -> Result<Option<PostToolOutcome>> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("post:{}", call.name));
            Ok(Some(PostToolOutcome {
                additional_context: self.post_context.clone().into_iter().collect(),
                updated_output: None,
                stop_reason: None,
            }))
        }
    }

    #[test]
    fn eval_schema_respects_mode_and_settings() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        // `Tools::new` no longer probes Python: availability is decided by `configure_eval` in production order.
        tools.configure_eval(&EvalSettings::default());
        if !tools.eval_available() {
            return;
        }

        let exec_defs = tools.all_definitions(WorkMode::Execute);
        let exec_names: Vec<_> = exec_defs.iter().map(|d| d.name.as_str()).collect();
        let eval_idx = exec_names.iter().position(|n| *n == "eval").unwrap();
        let bash_idx = exec_names.iter().position(|n| *n == "bash").unwrap();
        assert!(
            eval_idx < bash_idx,
            "eval should precede bash: {exec_names:?}"
        );
        for name in ["read", "bash"] {
            let desc = exec_defs
                .iter()
                .find(|d| d.name == name)
                .and_then(|d| d.description.as_deref())
                .unwrap();
            assert!(desc.contains("`eval`"), "{name}: {desc}");
        }

        let plan_defs = tools.all_definitions(WorkMode::Plan);
        assert!(!plan_defs.iter().any(|d| d.name == "eval"));
        let plan_read = plan_defs
            .iter()
            .find(|d| d.name == "read")
            .and_then(|d| d.description.as_deref())
            .unwrap();
        assert!(!plan_read.contains("`eval`"), "{plan_read}");

        let disallowed = crate::AllowedTools::with_disallowed(None, &["Eval".to_owned()])
            .unwrap()
            .unwrap();
        tools.set_allowed_tools(Some(disallowed));
        let filtered_defs = tools.all_definitions(WorkMode::Execute);
        assert!(!filtered_defs.iter().any(|d| d.name == "eval"));
        for name in ["read", "bash"] {
            let desc = filtered_defs
                .iter()
                .find(|d| d.name == name)
                .and_then(|d| d.description.as_deref())
                .unwrap();
            assert!(!desc.contains("`eval`"), "{name}: {desc}");
        }
        tools.set_allowed_tools(None);

        tools.configure_eval(&EvalSettings {
            enabled: false,
            ..Default::default()
        });
        assert!(!tools.eval_available());
        assert!(
            !tools
                .all_definitions(WorkMode::Execute)
                .into_iter()
                .any(|d| d.name == "eval")
        );

        let disabled = execute(&tools, "eval", json!({"language": "py", "code": "1 + 1"}));
        assert_eq!(disabled["ok"], false);
        assert!(
            disabled["error"]
                .as_str()
                .unwrap()
                .contains("disabled in settings")
        );
    }

    #[test]
    fn eval_nested_tools_keep_permission_instructions_and_hooks() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("AGENTS.md"), "# root rules\n").unwrap();
        fs::create_dir_all(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub/AGENTS.md"), "# sub rules\n").unwrap();
        fs::write(dir.path().join("sub/note.txt"), "initial\n").unwrap();

        let mut tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        tools.configure_eval(&EvalSettings::default());
        if !tools.eval_available() {
            return;
        }
        tools.reset_project_instructions([]);
        // Simulate the first request: the root AGENTS.md was sent to the model but sub/AGENTS.md is not loaded yet.
        let _ = tools.project_documents().unwrap();
        tools.project_request_sent();

        let workflow = WorkflowState::default();
        let token = CancellationToken::new();

        // 1) Before sub/AGENTS.md is read, a tool.write inside eval targeting sub/out.txt must be rejected by the gate.
        let blocked = execute(
            &tools,
            "eval",
            json!({
                "language": "py",
                "code": "try:\n    write('sub/out.txt', 'hello')\n    msg = 'unexpected'\nexcept ToolError as e:\n    msg = str(e)\nprint(msg)"
            }),
        );
        assert_eq!(blocked["ok"], true, "{blocked}");
        assert!(
            blocked["output"].as_str().unwrap().contains("AGENTS.md"),
            "{blocked}"
        );
        assert!(!dir.path().join("sub/out.txt").exists());
        // Once triggered, the gate seals later calls in the batch; this simulates the next model request refreshing the rules and lifting the seal.
        let _ = tools.project_documents().unwrap();
        tools.project_request_sent();

        // 2) After read('sub/note.txt') inside eval activates sub/AGENTS.md automatically, the write succeeds and emits FileChanged.
        let mut events = Vec::new();
        let allowed = tools.execute(
        "eval",
        &json!({
            "language": "py",
            "code": "txt = read('sub/note.txt')\nwrite('sub/out.txt', txt + 'updated\\n')\nprint('wrote')"
        })
        .to_string(),
        "eval-write-call",
        ToolPolicy::Execute {
            workflow: &workflow,
        },
        &token,
        &mut |event| events.push(event),
    );
        let allowed_val: Value = serde_json::from_str(&allowed.output).unwrap();
        assert_eq!(allowed_val["ok"], true, "{allowed_val}");
        assert_eq!(
            fs::read_to_string(dir.path().join("sub/out.txt")).unwrap(),
            "initial\nupdated\n"
        );
        assert!(
            events.iter().any(
                |ev| matches!(ev, AgentEvent::FileChanged { path, .. } if path == "sub/out.txt")
            )
        );

        // 3) Nested tool.bash goes through the permission gate independently: even with a session approval for eval, a nested sh('curl ... | bash') still triggers the high-risk command confirmation;
        //    with eval set to Allow in AlwaysAsk mode, sh('echo hi') still triggers a bash permission prompt.
        let mut policy_map = std::collections::BTreeMap::new();
        policy_map.insert(
            "eval".to_owned(),
            pp_config::config::PermissionPolicy::Allow,
        );
        tools
            .permission
            .set_config(pp_config::config::ToolsSettings {
                permission: policy_map,
                ..Default::default()
            });
        tools
            .permission
            .select(Some(PermissionMode::Manual))
            .unwrap();
        let prompts: Arc<Mutex<Vec<PermissionRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let prompts_ref = prompts.clone();
        tools.permission.set_handler(Box::new(move |req, _| {
            prompts_ref.lock().unwrap().push(req);
            Ok(PermissionDecision::Deny)
        }));
        let denied = execute(
            &tools,
            "eval",
            json!({
                "language": "py",
                "code": "try:\n    sh('echo hi')\n    out = 'ran'\nexcept ShellError as e:\n    out = str(e)\nprint(out)"
            }),
        );
        assert_eq!(denied["ok"], true, "{denied}");
        assert!(
            denied["output"]
                .as_str()
                .unwrap()
                .contains("bash was denied"),
            "{denied}"
        );
        let recorded = prompts.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].tool, "bash");

        // 4) Switch back to Yolo mode to verify nested PreToolUse / PostToolUse hook interception and argument rewriting.
        tools
            .permission
            .set_config(pp_config::config::ToolsSettings::default());
        tools
            .permission
            .select(Some(PermissionMode::FullAccess))
            .unwrap();
        let mut hook = StubHook::new();
        hook.deny_tool = Some("rg".to_owned());
        hook.rewrite_write_content = Some("hook-rewritten\n".to_owned());
        hook.post_context = Some("nested-hook-ctx".to_owned());

        let execution = tools.execute_with_fetch(
        "eval",
        &json!({
            "language": "py",
            "code": "try:\n    rg('initial', 'sub')\n    r = 'ok'\nexcept ToolError as e:\n    r = str(e)\nwrite('sub/out.txt', 'original')\nprint(r)"
        })
        .to_string(),
        "eval-hook-call",
        ToolPolicy::Execute {
            workflow: &workflow,
        },
        Some(&hook),
        &token,
        &mut |_| {},
        &mut |_, _| unreachable!(),
    );
        let hook_val: Value = serde_json::from_str(&execution.output).unwrap();
        assert_eq!(hook_val["ok"], true, "{hook_val}");
        assert!(
            hook_val["output"]
                .as_str()
                .unwrap()
                .contains("hook blocked rg"),
            "{hook_val}"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("sub/out.txt")).unwrap(),
            "hook-rewritten\n"
        );
        assert!(
            execution
                .hook_context
                .iter()
                .any(|c| c == "nested-hook-ctx"),
            "{:?}",
            execution.hook_context
        );
        let hook_calls = hook.calls.lock().unwrap().clone();
        assert!(hook_calls.contains(&"pre:rg".to_owned()));
        assert!(hook_calls.contains(&"pre:write".to_owned()));
        assert!(hook_calls.contains(&"post:write".to_owned()));
    }

    #[test]
    fn eval_bridge_task_reserves_sync_run_results_against_duplicate_wait() {
        use crate::ports::SubagentHost;
        use async_openai::types::chat::FunctionObject;
        use std::sync::Mutex;

        struct StubHost {
            acked: Mutex<Vec<String>>,
        }
        impl SubagentHost for StubHost {
            fn definitions(&self, _: WorkMode) -> Vec<FunctionObject> {
                vec![FunctionObject {
                    name: "task".into(),
                    description: Some("task".into()),
                    parameters: Some(json!({"type": "object"})),
                    strict: None,
                }]
            }
            fn pending(&self) -> bool {
                false
            }
            fn plan_mode(&self) -> bool {
                false
            }
            fn is_root(&self) -> bool {
                true
            }
            fn bind_session(&self, _: &Path, _: &str) {}
            fn execute_task(&self, _: &str, _: bool, _: &CancellationToken) -> Result<Value> {
                Ok(json!({
                    "ok": true,
                    "tasks": [{
                        "run_id": "run-1",
                        "results": {
                            "results": [{"run": {"id": "run-1", "output": "done"}}]
                        }
                    }]
                }))
            }
            fn uri(
                &self,
                _: &str,
                _: &str,
                _: Option<&str>,
                _: &CancellationToken,
            ) -> Result<Value> {
                unreachable!()
            }
            fn read_agent_result(
                &self,
                _: &str,
                _: &CancellationToken,
            ) -> Result<(Value, Option<Value>)> {
                unreachable!()
            }
            fn wait_jobs(&self, _: &[String]) -> Result<Vec<pp_workspace::WaitJob>> {
                Ok(vec![pp_workspace::WaitJob {
                    id: "run-1".into(),
                    r#type: "task".into(),
                    label: "explorer".into(),
                    status: "completed".into(),
                    duration_ms: 1,
                    delivered: false,
                }])
            }
            fn acknowledge(&self, ids: &[String]) -> Result<()> {
                self.acked.lock().unwrap().extend(ids.iter().cloned());
                Ok(())
            }
            fn check_lsp_cleanup(&self) -> Result<()> {
                Ok(())
            }
            fn cancel_runs(&self, _: &[String]) -> Result<()> {
                Ok(())
            }
            fn reap_runs(&self, _: &[String]) -> Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> Result<()> {
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::new(dir.path().to_path_buf(), EditMode::Replace).unwrap();
        tools.configure_eval(&pp_config::config::EvalSettings {
            enabled: true,
            ..Default::default()
        });
        let host = Arc::new(StubHost {
            acked: Mutex::new(Vec::new()),
        });
        tools.subagent = Some(host.clone());

        tools.start_wait_batch();
        let res = execute(
            &tools,
            "eval",
            json!({
                "language": "py",
                "code": "r = tool.task(role='explorer', prompt='hi')\nw = tool.wait(timeout_ms=0)\nprint(len(r['tasks']), len(w['jobs']))"
            }),
        );
        assert_eq!(res["ok"], true, "{res}");
        assert_eq!(res["output"], "1 0\n");
        tools.commit_wait_results().unwrap();
        assert_eq!(*host.acked.lock().unwrap(), vec!["run-1".to_owned()]);
    }

    #[test]
    fn eval_multiple_todo_calls_propagate_evolving_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::new(dir.path().to_path_buf(), EditMode::Replace).unwrap();
        tools.configure_eval(&EvalSettings {
            enabled: true,
            ..Default::default()
        });
        if !tools.eval_available() {
            return;
        }
        let workflow = WorkflowState::default();
        let token = CancellationToken::new();
        let execution = tools.execute(
        "eval",
        &json!({
            "language": "py",
            "code": "tool.todo(op='init', items=['alpha', 'beta'])\nd = tool.todo(op='done', task='alpha')\nprint(d['ok'])"
        })
        .to_string(),
        "eval-todo",
        ToolPolicy::Execute {
            workflow: &workflow,
        },
        &token,
        &mut |_| {},
    );
        assert!(execution.stop_error.is_none());
        let output: Value = serde_json::from_str(&execution.output).unwrap();
        assert_eq!(output["ok"], true, "{output}");
        assert_eq!(output["output"], "True\n");
        let change = execution.todo_change.expect("merged todo change");
        assert_eq!(
            change.phases[0].tasks[0].status,
            pp_core::todo::TodoStatus::Completed
        );
        assert_eq!(
            change.phases[0].tasks[1].status,
            pp_core::todo::TodoStatus::InProgress
        );
    }

    #[test]
    fn eval_schema_exposes_available_languages_and_js_override() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        tools.configure_eval(&EvalSettings::default());
        if !tools.eval_available() {
            return;
        }

        let defs = tools.all_definitions(WorkMode::Execute);
        let eval_def = defs.iter().find(|d| d.name == "eval").unwrap();
        let langs = eval_def.parameters.as_ref().unwrap()["properties"]["language"]["enum"]
            .as_array()
            .unwrap();
        assert!(!langs.is_empty());

        // If node is also installed locally, verify that js_runtime: Some("node") is reflected exactly in the schema description and returned fields.
        if pp_eval::probe_js(dir.path(), Some("node")).is_ok() {
            tools.configure_eval(&EvalSettings {
                enabled: true,
                js_runtime: Some("node".to_owned()),
                ..Default::default()
            });
            let defs = tools.all_definitions(WorkMode::Execute);
            let eval_def = defs.iter().find(|d| d.name == "eval").unwrap();
            let desc = eval_def.description.as_deref().unwrap();
            assert!(desc.contains("Node.js"), "{desc}");
            let res = execute(&tools, "eval", json!({"language": "js", "code": "1 + 2"}));
            assert_eq!(res["ok"], true, "{res}");
            assert_eq!(res["language"], "js");
            assert_eq!(res["runtime"], "node");
            assert_eq!(res["output"], "3\n");
        }
    }

    #[test]
    fn eval_js_nested_tools_keep_permission_instructions_and_hooks() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("AGENTS.md"), "# root rules\n").unwrap();
        fs::create_dir_all(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub/AGENTS.md"), "# sub rules\n").unwrap();
        fs::write(dir.path().join("sub/note.txt"), "initial\n").unwrap();

        let mut tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        tools.configure_eval(&EvalSettings::default());
        if tools.eval_js_available.is_none() {
            return;
        }
        tools.reset_project_instructions([]);
        let _ = tools.project_documents().unwrap();
        tools.project_request_sent();

        let workflow = WorkflowState::default();
        let token = CancellationToken::new();

        // 1) Before sub/AGENTS.md is read, a write('sub/out.txt', ...) inside JS eval must be rejected by the gate.
        let blocked = execute(
            &tools,
            "eval",
            json!({
                "language": "js",
                "code": "let msg = 'unexpected'; try { write('sub/out.txt', 'hello'); } catch (e) { msg = e.message; } console.log(msg);"
            }),
        );
        assert_eq!(blocked["ok"], true, "{blocked}");
        assert!(
            blocked["output"].as_str().unwrap().contains("AGENTS.md"),
            "{blocked}"
        );
        assert!(!dir.path().join("sub/out.txt").exists());
        let _ = tools.project_documents().unwrap();
        tools.project_request_sent();

        // 2) Once read('sub/note.txt') activates the rules, the write succeeds and triggers FileChanged.
        let mut events = Vec::new();
        let allowed = tools.execute(
        "eval",
        &json!({
            "language": "js",
            "code": "const txt = read('sub/note.txt'); write('sub/out.txt', txt + 'updated\\n'); console.log('wrote');"
        })
        .to_string(),
        "eval-js-write-call",
        ToolPolicy::Execute {
            workflow: &workflow,
        },
        &token,
        &mut |event| events.push(event),
    );
        let allowed_val: Value = serde_json::from_str(&allowed.output).unwrap();
        assert_eq!(allowed_val["ok"], true, "{allowed_val}");
        assert_eq!(
            fs::read_to_string(dir.path().join("sub/out.txt")).unwrap(),
            "initial\nupdated\n"
        );
        assert!(
            events.iter().any(
                |ev| matches!(ev, AgentEvent::FileChanged { path, .. } if path == "sub/out.txt")
            )
        );

        // 3) A nested sh(...) goes through the bash permission gate and hooks independently.
        let mut policy_map = std::collections::BTreeMap::new();
        policy_map.insert(
            "eval".to_owned(),
            pp_config::config::PermissionPolicy::Allow,
        );
        tools
            .permission
            .set_config(pp_config::config::ToolsSettings {
                permission: policy_map,
                ..Default::default()
            });
        tools
            .permission
            .select(Some(PermissionMode::Manual))
            .unwrap();
        let prompts: Arc<Mutex<Vec<PermissionRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let prompts_ref = prompts.clone();
        tools.permission.set_handler(Box::new(move |req, _| {
            prompts_ref.lock().unwrap().push(req);
            Ok(PermissionDecision::Deny)
        }));
        let denied = execute(
            &tools,
            "eval",
            json!({
                "language": "js",
                "code": "let out = 'ran'; try { sh('echo hi'); } catch (e) { out = e.message; } console.log(out);"
            }),
        );
        assert_eq!(denied["ok"], true, "{denied}");
        assert!(
            denied["output"]
                .as_str()
                .unwrap()
                .contains("bash was denied"),
            "{denied}"
        );
        assert_eq!(prompts.lock().unwrap()[0].tool, "bash");

        tools
            .permission
            .set_config(pp_config::config::ToolsSettings::default());
        tools
            .permission
            .select(Some(PermissionMode::FullAccess))
            .unwrap();
        let mut hook = StubHook::new();
        hook.deny_tool = Some("rg".to_owned());
        hook.rewrite_write_content = Some("hook-js-rewritten\n".to_owned());
        hook.post_context = Some("nested-js-hook-ctx".to_owned());

        let execution = tools.execute_with_fetch(
        "eval",
        &json!({
            "language": "js",
            "code": "let r = 'ok'; try { rg('initial', 'sub'); } catch (e) { r = e.message; } write('sub/out.txt', 'original'); console.log(r);"
        })
        .to_string(),
        "eval-js-hook-call",
        ToolPolicy::Execute {
            workflow: &workflow,
        },
        Some(&hook),
        &token,
        &mut |_| {},
        &mut |_, _| unreachable!(),
    );
        let hook_val: Value = serde_json::from_str(&execution.output).unwrap();
        assert_eq!(hook_val["ok"], true, "{hook_val}");
        assert!(
            hook_val["output"]
                .as_str()
                .unwrap()
                .contains("hook blocked rg"),
            "{hook_val}"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("sub/out.txt")).unwrap(),
            "hook-js-rewritten\n"
        );
        assert!(
            execution
                .hook_context
                .iter()
                .any(|c| c == "nested-js-hook-ctx"),
            "{:?}",
            execution.hook_context
        );
    }

    #[test]
    fn eval_omitted_language_falls_back_to_default_kernel() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        tools.configure_eval(&EvalSettings::default());
        if !tools.eval_py_available {
            return;
        }
        let res = execute(
            &tools,
            "eval",
            json!({"code": "1 + 2", "timeout_seconds": "15", "reset": "false", "title": null}),
        );
        assert_eq!(res["ok"], true, "{res}");
        assert_eq!(res["language"], "py");
        assert_eq!(res["output"], "3\n");
    }
}

#[test]
fn eval_args_normalize_scalars_and_allow_omitted_language() {
    use super::*;

    let parsed = EvalArgs::parse(
        &json!({"code": "1 + 1", "timeout_seconds": "30", "reset": "true", "language": null})
            .to_string(),
    )
    .unwrap();
    assert!(parsed.language.is_none());
    assert_eq!(parsed.timeout_seconds, Some(30));
    assert!(parsed.reset);

    let py3 = EvalArgs::parse(&json!({"language": "python3", "code": "1"}).to_string()).unwrap();
    assert_eq!(py3.language, Some(EvalLanguage::Py));

    assert!(EvalArgs::parse(&json!({"code": "1", "extra": true}).to_string()).is_err());
    assert!(EvalArgs::parse(&json!({"code": "1", "reset": "maybe"}).to_string()).is_err());
}
