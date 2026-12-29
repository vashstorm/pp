use super::*;

#[test]
fn tree_escape_scan_and_preview() {
    scenario_tree_double_escape_deadline_and_empty_scan_keep_main_screen();
    scenario_tree_cancelled_scan_and_navigation_error_preserve_draft();
    scenario_tree_inline_preview_keeps_history_viewport_draft_and_paste_isolated();
}

fn scenario_tree_double_escape_deadline_and_empty_scan_keep_main_screen() {
    {
        let now = Instant::now();
        let mut tap = EscapeTap::default();
        assert!(!tap.press(now));
        assert!(tap.press(now + Duration::from_millis(900)));
        assert!(!tap.press(now + Duration::from_secs(1)));
        assert!(!tap.press(now + Duration::from_millis(1901)));
        tap.reset();
        assert!(!tap.press(now + Duration::from_millis(1902)));
    }

    for failed in [false, true] {
        let mut app = app();
        app.state = State::Ready;
        app.show_welcome = true;
        let (commands, requests) = mpsc::channel();
        let (events, replies) = mpsc::channel();
        app.commands = Some(commands);
        app.events = Some(replies);
        let before = draw_buffer(&mut app, 100, 30);
        let mut dirty = false;
        app.handle(key(KeyCode::Esc), &mut dirty);
        app.handle(key(KeyCode::Esc), &mut dirty);
        assert!(matches!(requests.try_recv(), Ok(WorkerCommand::ReadTree)));
        assert!(!app.needs_alternate());
        // Neither the main-screen nor the history-browsing draw path may temporarily replace the input box.
        for native in [false, true] {
            app.native_render = native;
            assert_eq!(draw_buffer(&mut app, 100, 30), before);
        }
        events
            .send(WorkerEvent::TreeRead(if failed {
                Err(anyhow::anyhow!("fixture tree read failed"))
            } else {
                Ok(pp_runtime::agent::persistence::tree::View {
                    tree: Default::default(),
                    records: vec![],
                })
            }))
            .unwrap();
        app.receive();
        assert!(matches!(app.state, State::Ready));
        assert!(app.tree_panel.is_none());
        assert!(!app.needs_alternate());
        let after = draw_buffer(&mut app, 100, 30);
        // An error dismisses the welcome page. An empty result keeps it and shows a toast.
        let prompt: String = (0..100).map(|x| after[(x, 27)].symbol()).collect();
        let expected = if failed {
            "❯   / commands · @ files · ! shell"
        } else {
            "❯"
        };
        assert_eq!(prompt.trim_end(), expected);
        assert_eq!(app.input_text(), "");
        if !failed {
            let notice: String = (0..100).map(|x| after[(x, 28)].symbol()).collect();
            assert!(notice.starts_with('─') && notice.ends_with("session tree. "));
        }
        for y in [26, 28, 29] {
            if y == 28 && !failed {
                continue;
            }
            for x in 0..100 {
                assert_eq!(after[(x, y)], before[(x, y)]);
            }
        }
    }
}

fn scenario_tree_cancelled_scan_and_navigation_error_preserve_draft() {
    {
        let mut app = app();
        app.state = State::Ready;
        let (commands, requests) = mpsc::channel();
        let (events, replies) = mpsc::channel();
        app.commands = Some(commands);
        app.events = Some(replies);
        let mut dirty = false;
        app.handle(key(KeyCode::Esc), &mut dirty);
        app.handle(key(KeyCode::Esc), &mut dirty);
        assert!(matches!(requests.try_recv(), Ok(WorkerCommand::ReadTree)));
        assert!(app.tree_panel.is_some());
        app.handle(key(KeyCode::Esc), &mut dirty);
        assert!(app.tree_panel.is_none());
        assert!(matches!(app.state, State::ReadingTree));
        events
            .send(WorkerEvent::TreeRead(Ok(
                pp_runtime::agent::persistence::tree::View {
                    tree: pp_runtime::agent::persistence::tree::Tree::fixture(
                        &[(
                            None,
                            pp_runtime::agent::persistence::tree::Kind::User,
                            "seed",
                        )],
                        Some(0),
                    ),
                    records: vec![vec![pp_runtime::agent::persistence::ReplayRecord::User(
                        "seed".into(),
                    )]],
                },
            )))
            .unwrap();
        app.receive();
        assert!(app.tree_panel.is_none());
        app.input.insert_str("保留草稿");
        app.handle(key(KeyCode::Esc), &mut dirty);
        app.handle(key(KeyCode::Esc), &mut dirty);
        assert!(requests.try_recv().is_err());
        assert_eq!(app.input.lines(), &["保留草稿"]);
        app.clear_input();
        app.handle(key(KeyCode::Esc), &mut dirty);
        app.handle(Event::Paste("".into()), &mut dirty);
        app.handle(key(KeyCode::Esc), &mut dirty);
        assert!(requests.try_recv().is_err());
        let token = CancellationToken::new();
        app.active_cancellation = Some(token.clone());
        app.state = State::Running;
        app.handle(key(KeyCode::Esc), &mut dirty);
        app.handle(key(KeyCode::Esc), &mut dirty);
        assert!(token.is_cancelled());
        assert!(requests.try_recv().is_err());
    }

    {
        let mut app = app();
        app.state = State::NavigatingTree;
        app.append("You", "original branch");
        app.input.insert_str("existing draft");
        app.tree_panel = Some(tree::Panel::new());
        app.tree_panel.as_mut().unwrap().pending = true;
        let (events, replies) = mpsc::channel();
        app.events = Some(replies);
        events
            .send(WorkerEvent::TreeNavigated(Err(anyhow::anyhow!(
                "cannot switch model: unsupported history item"
            ))))
            .unwrap();
        app.receive();
        assert!(matches!(app.state, State::Ready));
        assert_eq!(app.input.lines(), &["existing draft"]);
        assert!(!app.tree_panel.as_ref().unwrap().pending);
        app.tree_panel = None;
        assert!(draw(&mut app, 100, 30).contains("original branch"));
    }
}

fn scenario_tree_inline_preview_keeps_history_viewport_draft_and_paste_isolated() {
    use pp_runtime::agent::persistence::ReplayRecord;
    use pp_runtime::agent::persistence::tree::Kind;
    use pp_runtime::agent::persistence::tree::Tree;
    use pp_runtime::agent::persistence::tree::View;
    let mut app = app();
    app.state = State::Ready;
    for i in 0..40 {
        app.append("You", &format!("original message {i}"));
    }
    app.input.insert_str("existing draft");
    draw(&mut app, 100, 30);
    app.conversation.page_up();
    let before = draw(&mut app, 100, 30);
    let history = app.input_history.clone();
    let (commands, requests) = mpsc::channel();
    let (events, replies) = mpsc::channel();
    app.commands = Some(commands);
    app.events = Some(replies);
    app.open_tree();
    assert!(matches!(requests.try_recv(), Ok(WorkerCommand::ReadTree)));
    let loading = draw(&mut app, 100, 30);
    assert_eq!(loading, before);
    assert!(!app.needs_alternate());
    events
        .send(WorkerEvent::TreeRead(Ok(View {
            tree: Tree::fixture(
                &[
                    (None, Kind::User, "preview only"),
                    (Some(0), Kind::Assistant, "branch answer"),
                ],
                Some(1),
            ),
            records: vec![
                vec![ReplayRecord::User("preview only".into())],
                vec![
                    ReplayRecord::Event(AgentEvent::AssistantStarted),
                    ReplayRecord::Event(AgentEvent::AssistantFinished {
                        text: "branch answer".into(),
                    }),
                ],
            ],
        })))
        .unwrap();
    app.receive();
    assert!(app.needs_alternate());
    let preview = draw(&mut app, 100, 30);
    assert!(preview.contains("preview only") && preview.contains("branch answer"));
    assert!(!preview.contains("existing draft"));
    let mut dirty = false;
    for event in [
        key(KeyCode::Up),
        key(KeyCode::Char('f')),
        Event::Paste("must not search or edit".into()),
        key(KeyCode::PageDown),
    ] {
        app.handle(event, &mut dirty);
    }
    assert_eq!(app.input.lines(), &["existing draft"]);
    assert_eq!(app.input_history, history);
    app.handle(key(KeyCode::Esc), &mut dirty);
    assert!(app.tree_panel.is_none());
    assert_eq!(draw(&mut app, 100, 30), before);
    assert!(requests.try_recv().is_err());
}

#[test]
fn resume_search_guards_stale_replies_and_error_preserves_draft() {
    {
        let mut app = app();
        app.state = State::Ready;
        app.append("You", "original conversation");
        let (commands, requests) = mpsc::channel();
        let (_events, replies) = mpsc::channel();
        app.commands = Some(commands);
        app.events = Some(replies);
        let mut dirty = false;
        app.handle(Event::Paste("/resume".into()), &mut dirty);
        app.handle(key(KeyCode::Enter), &mut dirty);
        // Session search uses the dedicated history worker: no commands go to the Agent worker while the panel is open.
        assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
        assert!(app.needs_alternate());
        let generation = app
            .session_panel
            .as_ref()
            .expect("session panel opened")
            .generation();
        assert!(draw(&mut app, 100, 30).contains("Resume session"));
        app.handle(Event::Paste("must not enter editor".into()), &mut dirty);
        app.handle(function_key('p'), &mut dirty);
        app.handle(key(KeyCode::F(1)), &mut dirty);
        // First Esc clears pasted query; second Esc closes /resume.
        app.handle(key(KeyCode::Esc), &mut dirty);
        assert!(app.needs_alternate());
        app.handle(key(KeyCode::Esc), &mut dirty);
        assert!(!app.needs_alternate());
        assert!(draw(&mut app, 100, 30).contains("original conversation"));
        // Search results from the same generation arriving after close must neither reopen the panel nor overwrite the main screen.
        app.receive_session_search(
            generation,
            1,
            Ok(pp_runtime::agent::persistence::SessionListing {
                sessions: vec![pp_runtime::agent::persistence::SessionSummary {
                    id: "late".into(),
                    cwd: "/tmp".into(),
                    updated_at: std::time::SystemTime::now(),
                    summary: "late scan result".into(),
                    preview: String::new(),
                    bytes: 0,
                    done: false,
                    pinned: false,
                }],
                diagnostics: Vec::new(),
            }),
        );
        app.receive();
        let screen = draw(&mut app, 100, 30);
        assert!(app.session_panel.is_none());
        assert!(screen.contains("original conversation"));
        assert!(!screen.contains("Resume session"));
        assert!(!screen.contains("late scan result"));
        app.handle(Event::Paste("next prompt".into()), &mut dirty);
        app.handle(key(KeyCode::Enter), &mut dirty);
        assert!(
            matches!(requests.try_recv(), Ok(WorkerCommand::Run { prompt, .. }) if prompt == "next prompt")
        );
    }

    {
        fn listing(id: &str) -> pp_runtime::agent::persistence::SessionListing {
            pp_runtime::agent::persistence::SessionListing {
                sessions: vec![pp_runtime::agent::persistence::SessionSummary {
                    id: id.into(),
                    cwd: "/project".into(),
                    updated_at: std::time::SystemTime::now(),
                    summary: id.into(),
                    preview: String::new(),
                    bytes: 0,
                    done: true,
                    pinned: false,
                }],
                diagnostics: Vec::new(),
            }
        }
        fn open(app: &mut App, generation: u64) -> u64 {
            let mut panel = crate::sessions::Panel::new(generation, None, "/project".into());
            let (request_id, _, _) = panel.sync_request();
            app.session_panel = Some(panel);
            request_id
        }
        let first_id = |app: &App| {
            app.session_panel
                .as_ref()
                .and_then(|panel| panel.id(0))
                .map(str::to_owned)
        };

        let mut app = app();
        app.state = State::Ready;
        let generation = app.next_session_generation();
        let first = open(&mut app, generation);
        let second = app
            .session_panel
            .as_mut()
            .expect("panel")
            .refresh_request()
            .0;
        // Late results from an older panel generation are discarded entirely.
        app.receive_session_search(generation.wrapping_sub(1), second, Ok(listing("old-panel")));
        assert_eq!(first_id(&app), None);
        // Results from the same generation but an older request are discarded, and a failure reply must not clear the newer request either.
        app.receive_session_search(generation, first, Ok(listing("old-request")));
        assert_eq!(first_id(&app), None);
        app.receive_session_search(generation, first, Err(anyhow::anyhow!("stale")));
        assert_eq!(first_id(&app), None);
        // Only the latest request installs results.
        app.receive_session_search(generation, second, Ok(listing("current")));
        assert_eq!(first_id(&app).as_deref(), Some("current"));
        // After close, the panel never reopens even when both generation and request match.
        app.session_panel = None;
        app.receive_session_search(generation, second, Ok(listing("after-close")));
        assert!(app.session_panel.is_none());
        // A new panel generation rejects late replies from the old panel.
        let next = app.next_session_generation();
        let current = open(&mut app, next);
        app.receive_session_search(generation, second, Ok(listing("previous-panel")));
        assert_eq!(first_id(&app), None);
        app.receive_session_search(next, current, Ok(listing("new-panel")));
        assert_eq!(first_id(&app).as_deref(), Some("new-panel"));

        // Deleting a session updates the open /resume panel in place without flashing "Searching sessions…".
        let (commands, requests) = mpsc::channel();
        let (events, replies) = mpsc::channel();
        app.commands = Some(commands);
        app.events = Some(replies);
        let del_gen = app.next_session_generation();
        let del_req = open(&mut app, del_gen);
        app.receive_session_search(
            del_gen,
            del_req,
            Ok(pp_runtime::agent::persistence::SessionListing {
                sessions: vec![
                    pp_runtime::agent::persistence::SessionSummary {
                        id: "keep-me".into(),
                        cwd: "/project".into(),
                        updated_at: std::time::SystemTime::now(),
                        summary: "keep-me".into(),
                        preview: String::new(),
                        bytes: 0,
                        done: true,
                        pinned: false,
                    },
                    pp_runtime::agent::persistence::SessionSummary {
                        id: "delete-me".into(),
                        cwd: "/project".into(),
                        updated_at: std::time::SystemTime::now(),
                        summary: "delete-me".into(),
                        preview: String::new(),
                        bytes: 0,
                        done: true,
                        pinned: false,
                    },
                ],
                diagnostics: Vec::new(),
            }),
        );
        let mut dirty = false;
        app.handle(key(KeyCode::Down), &mut dirty);
        app.handle(key(KeyCode::Delete), &mut dirty);
        app.handle(key(KeyCode::Enter), &mut dirty);
        assert!(matches!(
            requests.try_recv(),
            Ok(WorkerCommand::DeleteSession(ref id)) if id == "delete-me"
        ));
        events.send(WorkerEvent::SessionDeleted(Ok(()))).unwrap();
        app.receive();
        let screen = draw(&mut app, 100, 30);
        assert!(screen.contains("keep-me"));
        assert!(!screen.contains("delete-me"));
        assert!(!screen.contains("Searching sessions…"));
        app.session_panel = None;
    }

    {
        let mut app = app();
        app.input.insert_str("草稿🙂");
        let cursor = app.input.cursor();
        let before = draw(&mut app, 100, 30);
        app.notify(Level::Error, "persistent error".into());
        let shown = draw(&mut app, 100, 30);
        assert!(shown.contains("persistent error"));
        assert!(!app.show_welcome);
        assert_eq!(app.input.cursor(), cursor);
        assert_eq!(app.input.lines(), &["草稿🙂"]);
        assert_eq!(shown.lines().last(), before.lines().last());
        assert_eq!(draw(&mut app, 100, 30), shown);
    }
}
