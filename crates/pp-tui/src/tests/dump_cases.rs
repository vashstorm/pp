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
    let running = draw(&mut app, 100, 24);
    assert!(
        running.contains("/compact") && running.contains("keep auth errors"),
        "{running}"
    );
    assert_eq!(
        running.matches("Compacting context").count(),
        1,
        "{running}"
    );
    assert!(app.secondary_status.is_none());
    match requests.try_recv() {
        Ok(WorkerCommand::Compact { focus, .. }) => {
            assert_eq!(focus.as_deref(), Some("keep auth errors"));
        }
        _ => panic!("expected Compact with focus"),
    }
    app.receive_event_for_test(WorkerEvent::Compacted(Ok(CompactionOutcome::Unchanged)));
    assert!(matches!(app.state, State::Ready));
    let unchanged = draw(&mut app, 100, 24);
    assert!(unchanged.contains("Nothing to compact"), "{unchanged}");
    assert!(!unchanged.contains("Compacting context"), "{unchanged}");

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
    assert_modal_ignores_noise_and_hides_cursor(&mut app);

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

#[test]
fn tips_f1_leaves_alternate_screen_in_surface() {
    #[derive(Clone, Default)]
    struct Buf(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut app = app();
    app.state = State::Ready;
    let buf = Buf::default();
    let mut surface = crate::surface::Surface::new(buf.clone());
    let mut canvas = ratatui::Terminal::new(CaptureBackend::new(100, 30)).unwrap();
    let context = StatusContext::default();
    let mut paint = |app: &mut App, surface: &mut crate::surface::Surface<Buf>| {
        let area = Rect::new(0, 0, 100, 30);
        if canvas.backend().area != area {
            canvas.backend_mut().resize(100, 30);
            canvas.resize(area).unwrap();
        }
        let alternate = app.needs_alternate();
        app.native_render = !alternate;
        let layout = (!alternate).then(|| app.main_layout(area, 0));
        let rendered = draw_frame(
            app,
            &mut canvas,
            surface,
            &context,
            layout.as_ref(),
            Some(&[]),
            false,
            false,
            false,
        )
        .unwrap();
        let cursor = canvas
            .backend()
            .cursor_visible()
            .then(|| canvas.backend().cursor_position());
        surface
            .paint_images(rendered.unwrap(), cursor, alternate, &[], &[])
            .unwrap();
    };
    paint(&mut app, &mut surface);
    let mut dirty = false;
    for ch in "/tips".chars() {
        app.handle(key(KeyCode::Char(ch)), &mut dirty);
    }
    app.handle(key(KeyCode::Enter), &mut dirty);
    assert!(app.needs_alternate());
    paint(&mut app, &mut surface);
    app.handle(Event::Paste("draft from tips".into()), &mut dirty);
    paint(&mut app, &mut surface);
    app.handle(
        Event::Mouse(MouseEvent {
            kind: crossterm::event::MouseEventKind::ScrollDown,
            column: 20,
            row: 10,
            modifiers: KeyModifiers::NONE,
        }),
        &mut dirty,
    );
    paint(&mut app, &mut surface);
    for _ in 0..10 {
        app.handle(key(KeyCode::PageDown), &mut dirty);
    }
    paint(&mut app, &mut surface);
    for _ in 0..10 {
        app.handle(key(KeyCode::PageUp), &mut dirty);
    }
    paint(&mut app, &mut surface);
    app.handle(key(KeyCode::F(1)), &mut dirty);
    assert!(!app.needs_alternate());
    let start = buf.0.borrow().len();
    paint(&mut app, &mut surface);
    let out = String::from_utf8_lossy(&buf.0.borrow()[start..]).into_owned();
    assert!(out.contains("\x1b[?1049l"), "missing 1049l: {out:?}");
}
