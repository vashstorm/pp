use super::*;

#[test]
fn slash_dump_completion_submission_and_worker_result_display() {
    use pp_runtime::agent::{DumpFile, DumpMode, DumpOutput};
    use std::path::PathBuf;

    let (mut app, requests, _events) = plan_app();
    app.state = State::Ready;

    app.input.insert_str("/dump ");
    app.refresh_candidates(true);
    let menu = app.menu.as_ref().expect("dump completion menu");
    let labels: Vec<&str> = menu
        .items()
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(labels, vec!["all", "result"]);

    app.handle(key(KeyCode::Enter), &mut false);
    assert!(matches!(
        requests.try_recv(),
        Ok(WorkerCommand::Dump(DumpMode::All))
    ));
    assert!(app.raw_input_text().is_empty());

    let output = DumpOutput {
        mode: DumpMode::All,
        directory: PathBuf::from("/tmp"),
        files: vec![
            DumpFile {
                label: "Main transcript".into(),
                path: PathBuf::from("/tmp/pp-s1-main.jsonl"),
                file_name: "pp-s1-main.jsonl".into(),
            },
            DumpFile {
                label: "LLM request JSON".into(),
                path: PathBuf::from("/tmp/pp-s1-request.json"),
                file_name: "pp-s1-request.json".into(),
            },
        ],
    };
    app.receive_event_for_test(WorkerEvent::Dumped(Ok(output)));
    let rendered = draw(&mut app, 120, 30);
    assert!(rendered.contains("/tmp/pp-s1-main.jsonl"), "{rendered}");
    assert!(rendered.contains("/tmp/pp-s1-request.json"), "{rendered}");
}

#[test]
fn slash_compact_focus_copy_rename_and_btw_panel_lifecycle() {
    use crate::commands::CopyMode;

    let (mut app, requests, _events) = plan_app();
    app.state = State::Ready;

    // 1. /compact with focus sends focus instructions to the worker.
    app.input.insert_str("/compact keep auth errors");
    app.handle(key(KeyCode::Enter), &mut false);
    assert!(matches!(app.state, State::Compacting));
    match requests.try_recv() {
        Ok(WorkerCommand::Compact { focus, .. }) => {
            assert_eq!(focus.as_deref(), Some("keep auth errors"));
        }
        _ => panic!("expected Compact with focus"),
    }
    app.receive_event_for_test(WorkerEvent::Compacted(Ok(CompactionOutcome::Unchanged)));
    assert!(matches!(app.state, State::Ready));

    // 2. /copy argument completion and submission.
    app.input.insert_str("/copy ");
    app.refresh_candidates(true);
    let labels: Vec<&str> = app
        .menu
        .as_ref()
        .expect("copy completion menu")
        .items()
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(labels, vec!["response", "code"]);
    app.input = editor();
    app.input.insert_str("/copy code");
    app.refresh_candidates(true);
    app.handle(key(KeyCode::Enter), &mut false);
    assert!(matches!(
        requests.try_recv(),
        Ok(WorkerCommand::Copy(CopyMode::Code))
    ));

    // 3. /rename with and without argument.
    app.input.insert_str("/rename release-prep");
    app.handle(key(KeyCode::Enter), &mut false);
    assert!(matches!(
        requests.try_recv(),
        Ok(WorkerCommand::Rename(Some(ref name))) if name == "release-prep"
    ));
    app.receive_event_for_test(WorkerEvent::SessionRenamed {
        requested: true,
        result: Ok(Some("release-prep".into())),
    });
    assert!(
        draw(&mut app, 120, 30).contains("Session renamed to: release-prep"),
        "rename notification should be visible"
    );

    app.input.insert_str("/rename");
    app.handle(key(KeyCode::Enter), &mut false);
    assert!(matches!(
        requests.try_recv(),
        Ok(WorkerCommand::Rename(None))
    ));

    // 4. /btw streams into its overlay without touching the main transcript, and supports Esc cancel + Enter close.
    let before_btw = draw(&mut app, 120, 30);
    assert!(!before_btw.contains("Port 8080"));
    app.input.insert_str("/btw what port is used?");
    app.handle(key(KeyCode::Enter), &mut false);
    assert!(matches!(app.state, State::AskingBtw));
    assert!(app.btw_panel.is_some());
    let cancel_token = match requests.try_recv() {
        Ok(WorkerCommand::Btw {
            question,
            cancellation,
        }) => {
            assert_eq!(question, "what port is used?");
            cancellation
        }
        _ => panic!("expected Btw command"),
    };

    app.receive_event_for_test(WorkerEvent::BtwDelta("Port 8080".into()));
    let streaming_screen = draw(&mut app, 100, 24);
    assert!(streaming_screen.contains("Port 8080"), "{streaming_screen}");
    assert!(
        streaming_screen.contains("BTW · Side Question"),
        "{streaming_screen}"
    );

    // Esc while loading cancels the active side question.
    app.handle(key(KeyCode::Esc), &mut false);
    assert!(cancel_token.is_cancelled());
    app.receive_event_for_test(WorkerEvent::BtwCompleted(Ok(
        pp_runtime::agent::BtwOutcome::Cancelled,
    )));
    assert!(app.btw_panel.is_none());
    assert!(matches!(app.state, State::Ready));

    // Completed /btw stays open for reading until Enter closes it, and leaves no trace in the main transcript.
    app.input.insert_str("/btw another quick check");
    app.handle(key(KeyCode::Enter), &mut false);
    let _ = requests.try_recv().unwrap();
    app.receive_event_for_test(WorkerEvent::BtwCompleted(Ok(
        pp_runtime::agent::BtwOutcome::Answered("Final side answer".into()),
    )));
    assert!(matches!(app.state, State::Ready));
    let done_screen = draw(&mut app, 100, 24);
    assert!(done_screen.contains("Final side answer"), "{done_screen}");
    app.handle(key(KeyCode::Enter), &mut false);
    assert!(app.btw_panel.is_none());
    let after_close = draw(&mut app, 120, 30);
    assert!(!after_close.contains("Final side answer"), "{after_close}");
    assert!(!after_close.contains("Port 8080"), "{after_close}");
}
