mod integration {
    use super::super::*;

    fn wait_events(
        tools: &Tools,
        args: Value,
        token: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Value {
        let workflow = WorkflowState::default();
        let result = tools.execute(
            "wait",
            &args.to_string(),
            "wait-test",
            ToolPolicy::Execute {
                workflow: &workflow,
            },
            token,
            emit,
        );
        assert!(result.stop_error.is_none(), "{:?}", result.stop_error);
        serde_json::from_str(&result.output).unwrap()
    }

    #[test]
    fn wait_background_delivers_after_commit_and_collects_sibling_failures() {
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        assert_eq!(execute(&tools, "wait", json!({}))["jobs"], json!([]));
        let held = execute(
            &tools,
            "bash",
            json!({"command":"while [ ! -f release ]; do sleep 0.01; done; printf 'first-result'", "mode":"background"}),
        );
        let id = held["task_id"].as_str().unwrap();
        let mut updates = 0;
        let done = wait_events(
            &tools,
            json!({"task_ids":[id],"timeout_ms":0}),
            &Default::default(),
            &mut |event| {
                if let AgentEvent::ToolOutputSnapshot { output, .. } = event {
                    let snapshot: Value = serde_json::from_str(&output).unwrap();
                    assert_eq!(snapshot["pending"], true);
                    assert_eq!(snapshot["background_results"], json!([]));
                    updates += 1;
                    fs::write(dir.path().join("release"), "").unwrap();
                }
            },
        );
        assert!(updates > 0);
        assert_eq!(done["ok"], true, "{done}");
        assert_eq!(done["pending"], false);
        assert_eq!(done["timed_out"], false);
        assert_eq!(done["background_results"][0]["output"], "first-result");
        let repeated = execute(&tools, "wait", json!({"task_ids":[id]}));
        assert_eq!(repeated["background_results"], json!([]));
        assert_eq!(repeated["jobs"][0]["delivered"], true);
        tools.start_wait_batch();
        assert_eq!(
            execute(&tools, "wait", json!({}))["background_results"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        tools.commit_wait_results().unwrap();
        tools.start_wait_batch();
        assert_eq!(execute(&tools, "wait", json!({}))["jobs"], json!([]));
        assert_eq!(
            execute(&tools, "bash_task", json!({"task_id":id,"action":"status"}))["output"],
            "first-result"
        );
        tools.stop_background_tasks().unwrap();
        assert_eq!(
            execute(&tools, "wait", json!({"task_ids":[id]}))["ok"],
            false
        );

        // Failures surface only once every sibling settles, and an unknown ID fails the call.
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        let slow = execute(
            &tools,
            "bash",
            json!({"command":"while [ ! -f release ]; do sleep 0.01; done; printf sibling-result", "mode":"background"}),
        );
        let failed = execute(
            &tools,
            "bash",
            json!({"command":"printf 'failure-output'; exit 7", "mode":"background"}),
        );
        let failed_id = failed["task_id"].as_str().unwrap();
        background_wait(&tools, failed_id, |r| r["status"] == "failed");
        // An unknown ID must not swallow the valid results named in the same call.
        assert_eq!(
            execute(&tools, "wait", json!({"task_ids":[failed_id,"missing"]}))["ok"],
            false
        );
        let mut observed_partial = false;
        let result = wait_events(&tools, json!({}), &Default::default(), &mut |event| {
            if let AgentEvent::ToolOutputSnapshot { output, .. } = event {
                let snapshot: Value = serde_json::from_str(&output).unwrap();
                assert_eq!(snapshot["pending"], true);
                assert!(
                    snapshot["jobs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|job| job["status"] == "failed")
                );
                assert_eq!(snapshot["background_results"], json!([]));
                observed_partial = true;
                fs::write(dir.path().join("release"), "").unwrap();
            }
        });
        assert!(observed_partial);
        assert_eq!(result["ok"], true);
        assert_eq!(result["pending"], false);
        let results = result["background_results"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        assert!(
            results
                .iter()
                .any(|r| r["exit_code"] == 7 && r["output"] == "failure-output")
        );
        assert!(
            results
                .iter()
                .any(|r| r["task_id"] == slow["task_id"] && r["output"] == "sibling-result")
        );
    }

    #[test]
    fn wait_validates_arguments_cancels_and_preserves_settled_results() {
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        let definitions = tools.all_definitions(WorkMode::Execute);
        assert_eq!(definitions.iter().filter(|d| d.name == "wait").count(), 1);
        for args in [
            json!({"timeout_ms":-1}),
            json!({"timeout_ms":null}),
            json!({"timeout_ms":"1"}),
            json!({"task_ids":[" "]}),
            json!({"run_ids":["r1"]}),
            json!({"extra":true}),
        ] {
            let result = execute(&tools, "wait", args.clone());
            assert_eq!(result["ok"], false, "{args}");
            assert!(
                result["error"].as_str().unwrap().contains("wait_args"),
                "{result}"
            );
        }
        assert_eq!(
            crate::tools::permission::tier_of("wait"),
            crate::tools::permission::Tier::Read
        );
        assert_eq!(execute(&tools, "wait", json!({}))["ok"], true);
        let result = tools.execute(
            "wait",
            "{malformed",
            "review",
            ToolPolicy::Review,
            &Default::default(),
            &mut |_| {},
        );
        assert!(result.output.contains("not available during Plan review"));

        // A live cancel keeps settled background results for the next call.
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        let started = execute(
            &tools,
            "bash",
            json!({"command":"printf 'retained'; while [ ! -f release ]; do sleep 0.01; done","mode":"background"}),
        );
        let token = CancellationToken::new();
        let workflow = WorkflowState::default();
        let result = tools.execute(
            "wait",
            "{}",
            "live-cancel",
            ToolPolicy::Execute {
                workflow: &workflow,
            },
            &token,
            &mut |event| {
                if matches!(event, AgentEvent::ToolOutputSnapshot { .. }) {
                    token.cancel();
                }
            },
        );
        assert!(result.output.contains("cancelled"));
        fs::write(dir.path().join("release"), "").unwrap();
        background_wait(&tools, started["task_id"].as_str().unwrap(), |r| {
            r["status"] == "stopped"
        });
        let second = execute(
            &tools,
            "bash",
            json!({"command":"exit 9","mode":"background"}),
        );
        background_wait(&tools, second["task_id"].as_str().unwrap(), |r| {
            r["status"] == "failed"
        });
        let result = execute(
            &tools,
            "wait",
            json!({"task_ids":[started["task_id"],second["task_id"]],"timeout_ms":0}),
        );
        assert_eq!(result["background_results"].as_array().unwrap().len(), 2);
        assert_eq!(result["timed_out"], false);

        // A cancelled call never delivers a completed background result.
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        let task = execute(
            &tools,
            "bash",
            json!({"command":"printf 'kept'","mode":"background"}),
        );
        background_wait(&tools, task["task_id"].as_str().unwrap(), |r| {
            r["status"] == "exited"
        });
        let token = CancellationToken::new();
        token.cancel();
        let result = tools.execute(
            "wait",
            "{}",
            "cancel",
            ToolPolicy::Execute {
                workflow: &WorkflowState::default(),
            },
            &token,
            &mut |_| {},
        );
        assert!(result.output.contains("cancelled"));
        assert_eq!(
            execute(&tools, "wait", json!({}))["background_results"][0]["output"],
            "kept"
        );
    }

    #[test]
    fn wait_keepalive_publishes_snapshot_strips_model_output_and_keeps_finished_event() {
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        let started = execute(
            &tools,
            "bash",
            json!({"command":"while [ ! -f release ]; do sleep 0.01; done; printf 'done'", "mode":"background"}),
        );
        let id = started["task_id"].as_str().unwrap();
        let mut pinged = false;
        let mut snapshot_pings = Vec::new();
        let mut finished_event = None;
        let mut keepalive = |_token: &CancellationToken, is_settled: &mut dyn FnMut() -> bool| {
            if !pinged && !is_settled() {
                pinged = true;
                return crate::wait::KeepaliveTick::Pinged { pings: 2 };
            }
            if pinged {
                fs::write(dir.path().join("release"), "").unwrap();
            }
            crate::wait::KeepaliveTick::Idle
        };
        let workflow = WorkflowState::default();
        let exec = tools.execute_with_web_and_keepalive(
            "wait",
            &json!({"task_ids":[id]}).to_string(),
            "wait-ka",
            ToolPolicy::Execute {
                workflow: &workflow,
            },
            None,
            &CancellationToken::new(),
            &mut |event| match event {
                AgentEvent::ToolOutputSnapshot { output, .. } => {
                    let value: Value = serde_json::from_str(&output).unwrap();
                    if let Some(pings) = value.get("keepalive_pings").and_then(Value::as_u64) {
                        snapshot_pings.push(pings);
                    }
                }
                AgentEvent::ToolFinished { result, .. } => {
                    finished_event = Some(result);
                }
                _ => {}
            },
            &mut |_, _| anyhow::bail!("unused"),
            Some(&mut keepalive),
        );
        assert!(exec.stop_error.is_none());
        let model_output: Value = serde_json::from_str(&exec.output).unwrap();
        assert!(
            model_output.get("keepalive_pings").is_none(),
            "{model_output}"
        );
        assert_eq!(snapshot_pings, vec![2]);
        assert_eq!(finished_event.unwrap()["keepalive_pings"], 2);
        tools.stop_background_tasks().unwrap();
    }
}
