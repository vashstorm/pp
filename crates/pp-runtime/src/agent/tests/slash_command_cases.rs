mod integration {
    use super::super::*;
    use axum::{body::Body, response::Response};
    use pp_test_support::TestServer;
    use std::sync::Arc;

    #[test]
    fn btw_streams_answer_without_mutating_history_or_journal_in_both_protocols() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            let server = Arc::new(TestServer::start().unwrap());
            let mut agent =
                runtime_input_agent(dir.path(), protocol, &server.addr().to_string(), "");

            // 1. /btw on an empty session must not create a session journal.
            let serving = protocol.to_owned();
            let worker = Arc::clone(&server);
            let handle = std::thread::spawn(move || {
                let req = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let body: Value = req.json().unwrap();
                assert_eq!(body["tool_choice"], "none");
                assert!(body.to_string().contains("quick empty question"));
                final_for(&serving, req, "quick empty answer", true);
            });
            let mut deltas = String::new();
            let outcome = agent
                .ask_side_question(
                    "quick empty question",
                    &CancellationToken::new(),
                    &mut |chunk| deltas.push_str(chunk),
                )
                .unwrap();
            handle.join().unwrap();
            assert_eq!(outcome, BtwOutcome::Answered("quick empty answer".into()));
            assert_eq!(deltas, "quick empty answer");
            assert!(agent.session_id().is_none());

            // /btw records usage/timing in stats.db without storing a first-request body snapshot
            // or consuming the main session's first_request flag.
            let stats_db = dir.path().join("sessions/.stats/stats.db");
            {
                let conn = rusqlite::Connection::open(&stats_db).unwrap();
                let btw_rows: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM requests WHERE purpose = 'btw'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                let snapshots: i64 = conn
                    .query_row("SELECT COUNT(*) FROM request_contexts", [], |row| {
                        row.get(0)
                    })
                    .unwrap();
                assert_eq!(btw_rows, 1);
                assert_eq!(snapshots, 0);
            }

            // 2. Establish a real conversation turn, then run /btw and verify history & journal stay untouched.
            let serving = protocol.to_owned();
            let worker = Arc::clone(&server);
            let handle = std::thread::spawn(move || {
                let req = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let _: Value = req.json().unwrap();
                final_for(&serving, req, "main answer with context", true);
            });
            assert_eq!(
                agent
                    .run(
                        "remember secret port 9443",
                        &CancellationToken::new(),
                        None,
                        &mut |_| {}
                    )
                    .unwrap(),
                RunOutcome::Completed
            );
            handle.join().unwrap();

            let session_id = agent.session_id().expect("saved session id").to_owned();
            {
                let conn = rusqlite::Connection::open(&stats_db).unwrap();
                let snapshots: Vec<String> = conn
                    .prepare("SELECT request_json FROM request_contexts")
                    .unwrap()
                    .query_map([], |row| row.get(0))
                    .unwrap()
                    .collect::<std::result::Result<_, _>>()
                    .unwrap();
                assert_eq!(snapshots.len(), 1);
                assert!(snapshots[0].contains("remember secret port 9443"));
                assert!(!snapshots[0].contains("quick empty question"));
            }
            let journal_path = dir
                .path()
                .join("sessions")
                .join(format!("{session_id}.zst"));
            let journal_len_before = std::fs::metadata(&journal_path).unwrap().len();
            let history_len_before = persistence::SessionRef::from(&agent.session).len();

            let serving = protocol.to_owned();
            let worker = Arc::clone(&server);
            let handle = std::thread::spawn(move || {
                let req = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let body: Value = req.json().unwrap();
                assert_eq!(body["tool_choice"], "none");
                let text = body.to_string();
                assert!(text.contains("remember secret port 9443"));
                assert!(text.contains("what port did I mention?"));
                final_for(&serving, req, "You mentioned port 9443.", true);
            });
            let mut streamed = String::new();
            let outcome = agent
                .ask_side_question(
                    "what port did I mention?",
                    &CancellationToken::new(),
                    &mut |chunk| streamed.push_str(chunk),
                )
                .unwrap();
            handle.join().unwrap();
            assert_eq!(
                outcome,
                BtwOutcome::Answered("You mentioned port 9443.".into())
            );
            assert_eq!(streamed, "You mentioned port 9443.");
            assert_eq!(
                persistence::SessionRef::from(&agent.session).len(),
                history_len_before
            );
            assert_eq!(
                std::fs::metadata(&journal_path).unwrap().len(),
                journal_len_before
            );

            // 3. Cancellation restores temporary request state cleanly.
            let cancel = CancellationToken::new();
            let cancel_worker = cancel.clone();
            let worker = Arc::clone(&server);
            let handle = std::thread::spawn(move || {
                let req = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let _: Value = req.json().unwrap();
                cancel_worker.cancel();
                let _ = req.respond(Response::builder().status(200).body(Body::empty()).unwrap());
            });
            let outcome = agent
                .ask_side_question("cancelled question", &cancel, &mut |_| {})
                .unwrap();
            handle.join().unwrap();
            assert_eq!(outcome, BtwOutcome::Cancelled);
            assert_eq!(
                persistence::SessionRef::from(&agent.session).len(),
                history_len_before
            );
        }
    }

    #[test]
    fn compact_with_focus_forwards_user_instructions_in_both_protocols() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            let server = Arc::new(TestServer::start().unwrap());
            let mut agent =
                runtime_input_agent(dir.path(), protocol, &server.addr().to_string(), "");

            let serving = protocol.to_owned();
            let worker = Arc::clone(&server);
            let handle = std::thread::spawn(move || {
                for reply in ["first reply", "second reply"] {
                    let req = worker
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap()
                        .unwrap();
                    let _: Value = req.json().unwrap();
                    final_for(&serving, req, reply, true);
                }
                let summary_req = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let body: Value = summary_req.json().unwrap();
                let rendered = body.to_string();
                assert!(rendered.contains("Additional Focus Instructions"));
                assert!(rendered.contains("keep the auth migration constraints"));
                final_for(&serving, summary_req, "focused checkpoint", true);
            });

            for idx in 0..2 {
                assert_eq!(
                    agent
                        .run(
                            &format!("turn {idx} payload {}", "z".repeat(1500)),
                            &CancellationToken::new(),
                            None,
                            &mut |_| {},
                        )
                        .unwrap(),
                    RunOutcome::Completed
                );
            }
            let outcome = agent
                .compact(
                    Some("keep the auth migration constraints"),
                    &CancellationToken::new(),
                    &mut |_| {},
                )
                .unwrap();
            handle.join().unwrap();
            assert!(matches!(
                outcome,
                context::CompactionOutcome::Compacted { .. }
            ));
        }
    }

    #[test]
    fn rename_and_latest_assistant_text_persist_across_restore_and_index() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(TestServer::start().unwrap());
        let mut agent =
            runtime_input_agent(dir.path(), "completion", &server.addr().to_string(), "");

        // Empty session cannot be renamed and has no assistant text.
        assert!(agent.rename_session("too-early").is_err());
        assert!(agent.session_id().is_none());
        assert_eq!(agent.latest_assistant_text().unwrap(), None);

        let worker = Arc::clone(&server);
        let handle = std::thread::spawn(move || {
            let req = worker
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let _: Value = req.json().unwrap();
            final_for(
                "completion",
                req,
                "Here is the code:\n```rust\nfn ok() {}\n```",
                true,
            );
        });
        assert_eq!(
            agent
                .run("write helper", &CancellationToken::new(), None, &mut |_| {})
                .unwrap(),
            RunOutcome::Completed
        );
        handle.join().unwrap();

        assert_eq!(
            agent.latest_assistant_text().unwrap().as_deref(),
            Some("Here is the code:\n```rust\nfn ok() {}\n```")
        );
        assert!(agent.rename_session("   ").is_err());
        assert_eq!(
            agent.rename_session("  auth   migration  ").unwrap(),
            "auth migration"
        );
        assert_eq!(agent.session_title(), Some("auth migration"));
        assert_eq!(
            agent.rename_session("oauth pkce fix").unwrap(),
            "oauth pkce fix"
        );
        assert_eq!(agent.session_title(), Some("oauth pkce fix"));

        let session_id = agent.session_id().unwrap().to_owned();
        let sessions_dir = dir.path().join("sessions");
        let listing = persistence::indexed_listing(&sessions_dir).unwrap();
        let entry = listing
            .sessions
            .iter()
            .find(|item| item.id == session_id)
            .expect("indexed session");
        assert_eq!(entry.summary, "oauth pkce fix");

        // Release the session lock before restoring from disk.
        let models = Arc::clone(&agent.models);
        let cwd = agent.tools.cwd().to_path_buf();
        drop(agent);

        let restored = persistence::load_test(
            &sessions_dir,
            &sessions_dir.join(".locks"),
            Some(&session_id),
            true,
        )
        .unwrap();
        let tools = pp_tools::Tools::new(cwd, pp_config::config::EditMode::Replace).unwrap();
        let mut restored_agent = Agent::restore(models, tools, restored).unwrap();
        assert_eq!(restored_agent.session_title(), Some("oauth pkce fix"));
        assert_eq!(
            restored_agent.latest_assistant_text().unwrap().as_deref(),
            Some("Here is the code:\n```rust\nfn ok() {}\n```")
        );

        restored_agent.reset();
        assert_eq!(restored_agent.session_title(), None);
        assert_eq!(restored_agent.latest_assistant_text().unwrap(), None);
    }

    #[test]
    fn ephemeral_session_rejects_rename_and_still_exposes_latest_assistant_text() {
        for protocol in ["completion", "response"] {
            let dir = tempfile::tempdir().unwrap();
            let server = Arc::new(TestServer::start().unwrap());
            let base = runtime_input_agent(dir.path(), protocol, &server.addr().to_string(), "");
            let models = Arc::clone(&base.models);
            let prompt = base.prompt_source.clone().unwrap();
            let cwd = base.tools.cwd().to_path_buf();
            drop(base);
            let tools = pp_tools::Tools::new(cwd, pp_config::config::EditMode::Replace).unwrap();
            let mut agent = Agent::new_with_prompt_with_options(
                models,
                tools,
                dir.path().join("sessions"),
                dir.path().join("sessions/.locks"),
                prompt,
                dir.path().join("sessions/.stats/stats.db"),
                false,
                true,
                pp_config::plugins::PluginRegistry::empty().shared(),
            )
            .unwrap();

            let serving = protocol.to_owned();
            let worker = Arc::clone(&server);
            let handle = std::thread::spawn(move || {
                let req = worker
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let _: Value = req.json().unwrap();
                final_for(&serving, req, "ephemeral reply", true);
            });
            assert_eq!(
                agent
                    .run(
                        "hello ephemeral",
                        &CancellationToken::new(),
                        None,
                        &mut |_| {}
                    )
                    .unwrap(),
                RunOutcome::Completed
            );
            handle.join().unwrap();

            assert!(agent.rename_session("ephemeral-name").is_err());
            assert_eq!(
                agent.latest_assistant_text().unwrap().as_deref(),
                Some("ephemeral reply")
            );
        }
    }
}
