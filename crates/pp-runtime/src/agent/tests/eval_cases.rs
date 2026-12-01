mod integration {
    use super::super::*;
    use pp_test_support::TestServer;
    use std::sync::Arc;
    use std::time::Duration;

    /// Both kernel languages share one six-request script: a value defined in the first turn is
    /// still readable in the second, and `/new` drops it again.
    fn assert_eval_state_persists_and_resets(
        language: &str,
        setup: &str,
        reset_error: &str,
        available: fn(&Agent) -> bool,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(TestServer::start().unwrap());
        let mut agent = runtime_input_agent(dir.path(), "response", &server.addr().to_string(), "");
        if !available(&agent) {
            return;
        }

        let init_arguments =
            format!(r#"{{"language":"{language}","title":"init","code":"{setup}"}}"#);
        let increment_arguments = format!(r#"{{"language":"{language}","code":"counter + 1"}}"#);
        let read_arguments = format!(r#"{{"language":"{language}","code":"counter"}}"#);

        let worker = Arc::clone(&server);
        let (tx, rx) = std::sync::mpsc::channel::<Value>();
        let server_thread = std::thread::spawn(move || {
            // Round 1: define the variable inside the kernel session.
            let r1 = worker
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap();
            tx.send(r1.json().unwrap()).unwrap();
            tool_call_for("response", r1, "eval", &init_arguments);
            let r2 = worker
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap();
            tx.send(r2.json().unwrap()).unwrap();
            final_for("response", r2, "turn 1 done", true);

            // Round 2: read and increment the variable in the same session.
            let r3 = worker
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap();
            tx.send(r3.json().unwrap()).unwrap();
            tool_call_for("response", r3, "eval", &increment_arguments);
            let r4 = worker
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap();
            tx.send(r4.json().unwrap()).unwrap();
            final_for("response", r4, "turn 2 done", true);

            // Round 3: after the /new reset the name is gone and the lookup fails.
            let r5 = worker
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap();
            tx.send(r5.json().unwrap()).unwrap();
            tool_call_for("response", r5, "eval", &read_arguments);
            let r6 = worker
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap();
            tx.send(r6.json().unwrap()).unwrap();
            final_for("response", r6, "after reset", true);
        });

        assert_eq!(
            agent
                .run("set counter", &CancellationToken::new(), None, &mut |_| {})
                .unwrap(),
            RunOutcome::Completed
        );
        assert_eq!(
            agent
                .run("read counter", &CancellationToken::new(), None, &mut |_| {})
                .unwrap(),
            RunOutcome::Completed
        );

        agent.reset();
        assert_eq!(
            agent
                .run("check reset", &CancellationToken::new(), None, &mut |_| {})
                .unwrap(),
            RunOutcome::Completed
        );

        server_thread.join().unwrap();
        let _req1 = rx.recv().unwrap();
        let req2 = rx.recv().unwrap();
        let _req3 = rx.recv().unwrap();
        let req4 = rx.recv().unwrap();
        let _req5 = rx.recv().unwrap();
        let req6 = rx.recv().unwrap();

        let out1 = req2["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["type"] == "function_call_output")
            .unwrap()["output"]
            .as_str()
            .unwrap();
        let v1: Value = serde_json::from_str(out1).unwrap();
        assert_eq!(v1["ok"], true, "{language}: {v1}");

        let out2 = req4["input"]
            .as_array()
            .unwrap()
            .iter()
            .rfind(|item| item["type"] == "function_call_output")
            .unwrap()["output"]
            .as_str()
            .unwrap();
        let v2: Value = serde_json::from_str(out2).unwrap();
        assert_eq!(v2["ok"], true, "{language}: {v2}");
        assert_eq!(v2["output"], "42\n", "{language}");

        let out3 = req6["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["type"] == "function_call_output")
            .unwrap()["output"]
            .as_str()
            .unwrap();
        let v3: Value = serde_json::from_str(out3).unwrap();
        assert_eq!(v3["ok"], false, "{language}: {v3}");
        assert!(
            v3["output"].as_str().unwrap().contains(reset_error),
            "{language}: {v3}"
        );
    }

    #[test]
    fn agent_eval_persists_state_and_respects_settings() {
        assert_eval_state_persists_and_resets("py", "counter = 41", "NameError", |agent| {
            agent.tools.eval_available()
        });
        assert_eval_state_persists_and_resets(
            "js",
            "const counter = 41;",
            "ReferenceError",
            |agent| agent.tools.eval_js_available(),
        );

        let dir = tempfile::tempdir().unwrap();
        let agent = runtime_settings_agent(
            dir.path(),
            "completion",
            "127.0.0.1:1",
            "eval:\n  enabled: false\n",
        );
        assert!(!agent.tools.eval_available());
        assert!(!agent.session.tool_names().iter().any(|name| name == "eval"));
        assert!(!agent.base_system.contains("<eval-first>"));
    }
}
