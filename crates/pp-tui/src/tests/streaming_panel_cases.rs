use super::*;

#[test]
fn ambiguous_command_accepts_the_visible_match_without_running_it() {
    for (keys, expected) in [
        (vec![KeyCode::Enter], "/login"),
        (vec![KeyCode::Down, KeyCode::Char(' ')], "/logout"),
        (vec![KeyCode::Tab, KeyCode::Enter], "/login"),
        (vec![KeyCode::Tab, KeyCode::Tab, KeyCode::Enter], "/logout"),
    ] {
        let (mut app, requests) = file_commands_app(commands::FileCommands::default());
        app.handle(Event::Paste("/l".into()), &mut false);
        for code in keys {
            app.handle(key(code), &mut false);
        }
        assert_eq!(app.input_text(), expected);
        assert!(app.completion_input_focused() && requests.try_recv().is_err());
    }
}

#[test]
fn tab_cycles_commands_and_accepts_only_into_the_draft() {
    for accept in [KeyCode::Char(' '), KeyCode::Enter] {
        let (mut app, requests) = file_commands_app(review_files());
        app.handle(Event::Paste("/re".into()), &mut false);
        let cursor = app.input.cursor();
        for index in [0, 1, 2, 0, 1, 2] {
            app.handle(key(KeyCode::Tab), &mut false);
            assert_eq!(active_menu(&app).selected_index(), Some(index));
            assert_eq!(app.input_text(), "/re");
            assert_eq!(app.input.cursor(), cursor);
        }
        app.handle(key(accept), &mut false);
        assert_eq!(app.input_text(), "/review");
        assert!(app.input_history.is_empty() && requests.try_recv().is_err());
        app.handle(key(KeyCode::Enter), &mut false);
        assert!(matches!(requests.try_recv(), Ok(WorkerCommand::Run { .. })));
    }
}

#[test]
fn tab_selection_resets_on_escape_and_does_not_execute_arguments() {
    let (mut app, requests, _events) = plan_app();
    app.state = State::Ready;
    app.handle(Event::Paste("/dump ".into()), &mut false);
    for code in [KeyCode::Tab, KeyCode::Tab, KeyCode::Esc, KeyCode::Tab] {
        app.handle(key(code), &mut false);
    }
    assert_eq!(active_menu(&app).selected_index(), Some(0));
    app.handle(key(KeyCode::Down), &mut false);
    app.handle(key(KeyCode::Enter), &mut false);
    assert_eq!(app.input_text(), "/dump result");
    assert!(requests.try_recv().is_err());
}

#[test]
fn command_menu_completion_and_diagnostics() {
    scenario_command_menu_unknown_init_skill_and_ranking();
    scenario_file_and_effort_command_completion_and_diagnostics();
}

fn scenario_command_menu_unknown_init_skill_and_ranking() {
    let mut app = app();
    app.state = State::Ready;
    app.show_welcome = true;
    app.input.insert_str("/bogus");
    let cursor = app.input.cursor();
    app.submit(PendingKind::Steering);
    let screen = draw(&mut app, 100, 30);
    assert!(!screen.contains("Error") && !screen.contains("unknown command"));
    assert!(app.show_welcome && app.input.lines() == ["/bogus"]);
    assert_eq!(app.input.cursor(), cursor);

    let mut registry = pp_config::skills::Skills::default();
    registry.diagnostics = vec![
        "skill root must be a directory: first".into(),
        "second diagnostic".into(),
    ];
    let shared = registry.shared();
    let history_dir = tempfile::tempdir().unwrap();
    let mut skill_app = App::new_with_skills(
        Err(anyhow::anyhow!("fixture unavailable")),
        shared.clone(),
        commands::FileCommands::default(),
        Path::new("."),
        Some(history_dir.path().join("history.db")),
    )
    .unwrap();
    assert_notification(&mut skill_app, Color::Rgb(224, 108, 117));
    let screen = draw(&mut skill_app, 100, 30).replace(' ', "");
    assert!(!screen.contains("Skillscanissues") && screen.contains("fixtureunavailable"));
    assert!(!skill_app.show_welcome && shared.lock().unwrap().diagnostics.len() == 2);
    skill_app.replace_settings_view(Some(crate::app::settings::SettingsView::Skills(
        skills::Panel::new(shared.lock().unwrap().clone()),
    )));
    skill_app.conversation = skill_app.conversation.fresh();
    skill_app.show_welcome = true;
    let list = draw(&mut skill_app, 100, 30);
    assert!(list.contains("d scan warnings") && !list.contains("second diagnostic"));
    skill_app.handle(key(KeyCode::Char('d')), &mut false);
    let screen = draw(&mut skill_app, 100, 30).replace(' ', "");
    assert!(
        screen.contains("skillrootmustbeadirectory:first") && screen.contains("seconddiagnostic")
    );
    skill_app.replace_settings_view(None);
    assert!(!draw(&mut skill_app, 100, 30).contains("Skill scan issues"));

    let (mut init_app, requests) = file_commands_app(commands::FileCommands::default());
    let mut dirty = false;
    init_app.handle(Event::Paste("/INt".into()), &mut dirty);
    assert!(draw(&mut init_app, 100, 30).contains("Create or update project AGENTS.md"));
    init_app.handle(key(KeyCode::Tab), &mut dirty);
    assert_eq!(init_app.input.lines(), &["/init"]);
    assert!(requests.try_recv().is_err());
    init_app.handle(key(KeyCode::Enter), &mut dirty);
    assert!(
        matches!(requests.try_recv(), Ok(WorkerCommand::Run { prompt, .. })
            if prompt == pp_tools::project_instructions::INIT_PROMPT)
    );
    let screen = draw(&mut init_app, 100, 30);
    assert!(screen.contains("/init") && !screen.contains("First inspect"));
    init_app.handle(key(KeyCode::Up), &mut dirty);
    assert_eq!(init_app.input.lines(), &["/init"]);

    let (mut simplify_app, simplify_requests) =
        file_commands_app(commands::FileCommands::default());
    simplify_app.handle(Event::Paste("/SIMP".into()), &mut dirty);
    assert!(draw(&mut simplify_app, 100, 30).contains("Review and simplify changed code"));
    simplify_app.handle(key(KeyCode::Tab), &mut dirty);
    assert_eq!(simplify_app.input.lines(), &["/simplify"]);
    assert!(simplify_requests.try_recv().is_err());
    simplify_app.handle(Event::Paste(" focus on allocations".into()), &mut dirty);
    simplify_app.handle(key(KeyCode::Enter), &mut dirty);
    assert!(matches!(
        simplify_requests.try_recv(),
        Ok(WorkerCommand::Run { prompt, .. })
            if prompt.contains("code-reuse-review") && prompt.contains("focus on allocations")
    ));
    let screen = draw(&mut simplify_app, 100, 30);
    assert!(
        screen.contains("/simplify focus on allocations") && !screen.contains("## Phase 1:"),
        "{screen}"
    );
    simplify_app.handle(key(KeyCode::Up), &mut dirty);
    assert_eq!(
        simplify_app.input.lines(),
        &["/simplify focus on allocations"]
    );

    let mut files = review_files();
    files.entries.push(commands::FileCommand {
        name: "/re".into(),
        description: "Exact match".into(),
        argument_hint: None,
        content: "Review now.".into(),
        plugin_name: None,
        plugin_root: None,
    });
    let (mut rank_app, rank_req) = file_commands_app(files);
    rank_app.handle(Event::Paste("/RE".into()), &mut dirty);
    let labels: Vec<_> = rank_app
        .menu
        .as_ref()
        .unwrap()
        .items()
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(labels, ["/re", "/resume", "/rename", "/review"]);
    rank_app.handle(key(KeyCode::Enter), &mut dirty);
    assert!(matches!(
        rank_req.try_recv(),
        Ok(WorkerCommand::Run { prompt, .. }) if prompt == "Review now."
    ));
}

fn scenario_file_and_effort_command_completion_and_diagnostics() {
    let (mut app, requests) = file_commands_app(review_files());
    let mut dirty = false;
    app.handle(Event::Paste("/RVW".into()), &mut dirty);
    assert_eq!(menu_values(&app), vec![MenuAction::FileCommand(0)]);
    assert!(draw(&mut app, 100, 30).contains("Review source"));
    app.handle(key(KeyCode::Tab), &mut dirty);
    assert_eq!(app.input.lines(), &["/review"]);
    assert!(requests.try_recv().is_err());
    app.handle(Event::Paste(" auth".into()), &mut dirty);
    assert!(app.menu.is_none());
    app.handle(key(KeyCode::Enter), &mut dirty);
    assert!(matches!(
        requests.try_recv(),
        Ok(WorkerCommand::Run { prompt: text, .. }) if text == "Review auth now."
    ));
    assert!(app.input.is_empty());
    let screen = draw(&mut app, 100, 30);
    assert!(screen.contains("Review auth now.") && !screen.contains("/review auth"));
    app.handle(key(KeyCode::Up), &mut dirty);
    assert_eq!(app.input.lines(), &["/review auth"]);
    app.input = editor();
    app.refresh_candidates(true);
    app.handle(Event::Paste("/review later".into()), &mut dirty);
    app.handle(key(KeyCode::Enter), &mut dirty);
    assert!(app.input.is_empty());
    assert_eq!(app.input_history.last().unwrap(), "/review later");
    let queued = app.input_queue.claim_next().unwrap().unwrap();
    assert_eq!(
        (queued.source.as_str(), queued.prompt()),
        ("/review later", "Review later now.")
    );
    assert!(!draw(&mut app, 100, 30).contains("Review later now."));
    for state in [State::Unavailable, State::Cancelling] {
        app.state = state;
        app.handle(Event::Paste("/review later".into()), &mut dirty);
        app.handle(key(KeyCode::Enter), &mut dirty);
        assert!(requests.try_recv().is_err() && app.input.lines() == ["/review later"]);
        app.input = editor();
        app.refresh_candidates(true);
    }

    let (mut diag_app, _) = file_commands_app(review_files());
    diag_app.handle(Event::Paste("/rev".into()), &mut dirty);
    diag_app.handle(key(KeyCode::Esc), &mut dirty);
    assert!(diag_app.menu.is_none() && diag_app.input.lines() == ["/rev"]);
    let mut files = review_files();
    files.diagnostics = vec![
        "commands/broken.md: Invalid command metadata".into(),
        "commands/dup.md: duplicate command name: /dup".into(),
    ];
    let shared = pp_config::skills::Skills::default().shared();
    let history_dir = tempfile::tempdir().unwrap();
    let mut help_app = App::new_with_skills(
        Err(anyhow::anyhow!("fixture unavailable")),
        shared,
        files,
        Path::new("."),
        Some(history_dir.path().join("history.db")),
    )
    .unwrap();
    assert_notification(&mut help_app, Color::Rgb(224, 108, 117));
    let screen = draw(&mut help_app, 100, 30).replace(' ', "");
    assert!(!screen.contains("Commandscanissues") && screen.contains("fixtureunavailable"));
    help_app.conversation = help_app.conversation.fresh();
    help_app.show_welcome = true;
    help_app.state = State::Ready;
    help_app.show_help();
    assert!(help_app.help_panel.is_some());
    assert!(help_app.needs_alternate());
    assert!(help_app.show_welcome);
    assert!(!help_app.conversation.has_entries());
    let text = draw(&mut help_app, 100, 200);
    assert!(
        text.contains("Review source")
            && text.contains("Command load issues:")
            && text.contains("commands/broken.md: Invalid command metadata")
            && text.contains("commands/dup.md: duplicate command name: /dup"),
        "{text}"
    );
    help_app.handle(key(KeyCode::Esc), &mut dirty);
    assert!(help_app.help_panel.is_none());
    assert!(!help_app.needs_alternate());
    assert!(help_app.show_welcome);
    assert!(!help_app.conversation.has_entries());

    let mut eff = super::app();
    eff.state = State::Ready;
    eff.handle(Event::Paste("/effort ".into()), &mut dirty);
    assert!(eff.menu.is_some());
    eff.handle(key(KeyCode::Esc), &mut dirty);
    assert!(eff.menu.is_none());
    eff.refresh_candidates(false);
    assert!(eff.menu.is_none() && eff.input.lines() == ["/effort "]);
    eff.handle(key(KeyCode::Char('x')), &mut dirty);
    assert_eq!(
        menu_values(&eff),
        vec![MenuAction::Effort(ThinkLevel::Xhigh)]
    );
    eff.handle(key(KeyCode::Tab), &mut dirty);
    assert_eq!(eff.input.lines(), &["/effort xhigh"]);
    assert_eq!(eff.think_level, ThinkLevel::None);
    eff.handle(key(KeyCode::Backspace), &mut dirty);
    eff.handle(Event::Paste("\nother".into()), &mut dirty);
    assert!(eff.menu.is_none());
}

#[test]
fn status_input_rules_and_mouse_scroll() {
    scenario_status_duration_and_token_speed_updates();
    scenario_input_uses_horizontal_rules_and_reserves_secondary_status_on_the_right();
    scenario_mouse_scroll_routes_without_editing_draft();
}

fn scenario_status_duration_and_token_speed_updates() {
    let mut app = app();
    app.usage = Some(pp_core::context::ContextUsage {
        estimated_tokens: 100,
        context_window: Some(40000),
        auto_compact: false,
        threshold_percent: 80,
        last_request: None,
        session_output_tokens: 0,
    });
    let render_status = |app: &App, width| {
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
        terminal
            .draw(|frame| app.draw_input_status(frame, frame.area()))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
    };
    assert!(render_status(&app, 100).trim().is_empty());
    let usage = app.usage.take();
    app.subagent_status = Some((
        1,
        pp_runtime::subagent::SubagentCounts {
            running: 0,
            completed: 21,
        },
    ));
    assert_eq!(render_status(&app, 6).trim(), "\u{f0c0} 21");
    assert!(render_status(&app, 5).trim().is_empty());
    app.subagent_status = None;
    app.usage = usage;

    app.conversation.begin_run();
    app.conversation
        .tick(Instant::now() + Duration::from_secs(85));
    assert!(
        render_status(&app, 100)
            .trim_end()
            .ends_with("\u{f051b} 1m25s")
    );
    assert!(render_status(&app, 100).contains("\u{e62a} 0.2%/40K"));
    let narrow = render_status(&app, 20);
    assert!(
        narrow.trim_end().ends_with("\u{e62a} 0.2%/40K")
            && !narrow.contains("1m")
            && !narrow.contains("25s"),
        "{narrow}"
    );
    app.conversation
        .finish_run("Completed", Duration::from_secs(85), chrono::Local::now());
    assert!(
        !app.conversation
            .tick(Instant::now() + Duration::from_secs(3600))
    );
    assert!(
        render_status(&app, 100)
            .trim_end()
            .ends_with("\u{f051b} 1m25s")
    );
    app.conversation.begin_run();
    assert!(
        render_status(&app, 100)
            .trim_end()
            .ends_with("\u{f051b} 0s")
    );
    app.conversation = app.conversation.fresh();
    assert!(render_status(&app, 100).trim().is_empty());

    let mut speed = super::app();
    speed.usage = Some(pp_core::context::ContextUsage {
        estimated_tokens: 100,
        context_window: Some(40000),
        auto_compact: false,
        threshold_percent: 80,
        last_request: None,
        session_output_tokens: 0,
    });
    let (events, receiver) = mpsc::channel();
    speed.events = Some(receiver);
    let usage = pp_core::context::TokenUsage {
        input_tokens: 12000,
        output_tokens: 300,
        cache_write_tokens: None,
        cached_tokens: Some(40),
        reasoning_tokens: None,
    };
    for event in [
        AgentEvent::ModelRequestStarted,
        AgentEvent::ModelOutputProgress { output_bytes: 600 },
        AgentEvent::ModelRequestFinished {
            elapsed_ms: 2000,
            usage: Some(usage),
            success: true,
        },
    ] {
        events.send(WorkerEvent::Progress(event)).unwrap();
    }
    speed.receive();
    assert_eq!(speed.usage.unwrap().last_request, Some(usage));
    assert_eq!(speed.token_speed.value(), Some((150.0, false)));
    speed.fail_worker();
    assert_eq!(speed.token_speed.value(), Some((150.0, false)));
    speed.events = Some(mpsc::channel().1);
    speed.token_speed.start(Instant::now());
    speed.token_speed.progress(600, Instant::now());
    speed.fail_worker();
    assert!(!speed.token_speed.is_active() && speed.token_speed.value().is_none());

    let mut missing = super::app();
    missing.usage = Some(pp_core::context::ContextUsage {
        estimated_tokens: 100,
        context_window: Some(40000),
        last_request: Some(usage),
        session_output_tokens: 300,
        auto_compact: false,
        threshold_percent: 80,
    });
    let (events, receiver) = mpsc::channel();
    missing.events = Some(receiver);
    for success in [false, true] {
        for event in [
            WorkerEvent::Progress(AgentEvent::ModelRequestStarted),
            WorkerEvent::Progress(AgentEvent::ModelOutputProgress { output_bytes: 600 }),
            WorkerEvent::Progress(AgentEvent::ModelRequestFinished {
                elapsed_ms: 2000,
                usage: None,
                success,
            }),
            WorkerEvent::Completed {
                result: Ok(RunOutcome::Completed),
                elapsed: Duration::from_secs(2),
                finished_at: chrono::Local::now(),
            },
        ] {
            events.send(event).unwrap();
        }
        missing.receive();
        assert_eq!(
            missing.usage.unwrap().last_request,
            if success { None } else { Some(usage) }
        );
        assert_eq!(
            missing.token_speed.value(),
            if success { Some((100.0, true)) } else { None }
        );
    }
}

fn scenario_input_uses_horizontal_rules_and_reserves_secondary_status_on_the_right() {
    let mut app = app();
    app.state = State::Ready;
    app.input.insert_str("draft-中\nsecond line");
    let screen = draw(&mut app, 100, 30);
    let lines: Vec<_> = screen.lines().collect();
    assert!(lines[26].starts_with("❯ draft-中"));
    assert!(lines[27].starts_with("  second line"));
    assert_eq!(lines[28], "─".repeat(100));
    assert!(lines[29].starts_with(" \u{f1d9} · \u{ec19} — · \u{f0766} off · \u{f07c} fixture-cwd"));

    app.secondary_status = Some("extra info".into());
    let screen = draw(&mut app, 100, 30);
    let top = screen.lines().nth(25).unwrap();
    assert!(top.starts_with(&"─".repeat(50)));
    assert!(top.ends_with(" extra info "));
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal
        .draw(|frame| app.draw(frame, &StatusContext::default()))
        .unwrap();
    let buffer = terminal.backend().buffer();
    for x in 0..88 {
        assert_eq!(buffer[(x, 25)].symbol(), "─");
        assert_eq!(buffer[(x, 25)].fg, statusline::accent());
    }
    assert_eq!(app.input.lines(), &["draft-中", "second line"]);
    for (width, height) in [(1, 1), (2, 2), (20, 4), (100, 30)] {
        draw(&mut app, width, height);
        assert_eq!(app.input.lines(), &["draft-中", "second line"]);
    }
}

#[test]
fn jump_to_bottom_adapts_to_viewport_overflow() {
    let mut app = app();
    app.state = State::Ready;
    app.show_welcome = false;
    app.append("Assistant", "Short reply");
    let _ = draw(&mut app, 80, 24);
    app.handle(key(KeyCode::PageUp), &mut false);
    assert!(!draw(&mut app, 80, 24).contains("Jump to bottom"));

    app.append("Assistant", &"More output\n".repeat(30));
    let narrow = draw(&mut app, 16, 10);
    assert!(narrow.contains("Bottom (Esc) ↓"));

    let tall = draw(&mut app, 80, 80);
    assert!(tall.contains("Short reply") && tall.contains("More output"));
    assert!(!tall.contains("Jump to bottom"));
}

fn scenario_mouse_scroll_routes_without_editing_draft() {
    // Report over the input area: wheel navigation is deliberately global.
    let mouse = |kind| {
        Event::Mouse(MouseEvent {
            kind,
            column: 10,
            row: 26,
            modifiers: KeyModifiers::NONE,
        })
    };
    for state in [State::Ready, State::Running, State::Unavailable] {
        let mut app = app();
        app.state = state;
        let (sender, requests) = mpsc::channel();
        app.commands = Some(sender);
        for index in 0..60 {
            app.append("Assistant", &format!("history-{index:02}"));
        }
        app.input.insert_str("draft-中");
        let cursor = app.input.cursor();
        let bottom = draw(&mut app, 100, 30);
        assert!(bottom.contains("history-59"));
        let mut dirty = false;
        assert!(!app.handle(mouse(MouseEventKind::ScrollUp), &mut dirty));
        assert!(dirty);
        let older = draw(&mut app, 100, 30);
        assert!(older.contains("history-57"));
        assert!(!older.contains("history-59"));
        assert_eq!(app.input.lines(), &["draft-中"]);
        assert_eq!(app.input.cursor(), cursor);
        dirty = false;
        assert!(!app.handle(mouse(MouseEventKind::ScrollDown), &mut dirty));
        assert!(dirty);
        assert_eq!(draw(&mut app, 100, 30), bottom);

        for kind in [
            MouseEventKind::Moved,
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::ScrollLeft,
            MouseEventKind::ScrollRight,
        ] {
            dirty = false;
            assert!(!app.handle(mouse(kind), &mut dirty));
            assert!(!dirty);
            assert_eq!(draw(&mut app, 100, 30), bottom);
            assert_eq!(app.input.cursor(), cursor);
            assert_eq!(app.input.lines(), &["draft-中"]);
        }

        app.menu = Some(SelectionMenu::new(
            vec![MenuItem {
                value: MenuAction::Model(0),
                label: "fixture".into(),
                description: "fixture model".into(),
                icon: None,
                current: true,
            }],
            0,
        ));
        for kind in [MouseEventKind::ScrollUp, MouseEventKind::ScrollDown] {
            dirty = false;
            assert!(!app.handle(mouse(kind), &mut dirty));
            assert!(dirty);
            assert!(app.menu.is_some());
        }
        app.menu = None;
        assert_eq!(draw(&mut app, 100, 30), bottom);
        assert_eq!(app.input.lines(), &["draft-中"]);
        assert_eq!(app.input.cursor(), cursor);
        assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));

        if !matches!(state, State::Running) {
            app.clear_input();
            app.input.insert_str("/");
            app.refresh_candidates(true);
            app.handle(key(KeyCode::Down), &mut dirty);
            let before = draw(&mut app, 100, 30);
            assert!(before.contains("Show available commands"));
            dirty = false;
            assert!(!app.handle(mouse(MouseEventKind::ScrollUp), &mut dirty));
            assert!(dirty);
            assert_ne!(draw(&mut app, 100, 30), before);
            assert_eq!(app.menu.as_ref().unwrap().selected_index(), Some(1));
            assert_eq!(app.input.lines(), &["/"]);
            assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
        }
    }
}

#[test]
fn streaming_receive_and_skills_panel() {
    scenario_streaming_receive_resize_batches_and_failure();
    scenario_skills_panel_cancel_busy_and_save_failure_notice();
}

fn scenario_streaming_receive_resize_batches_and_failure() {
    let mut app = app();
    let (sender, receiver) = mpsc::sync_channel(512);
    app.events = Some(receiver);
    app.state = State::Running;
    app.input.insert_str("draft-中");
    assert!(
        sender
            .send(WorkerEvent::Progress(AgentEvent::AssistantStarted))
            .is_ok()
    );
    for _ in 0..255 {
        assert!(
            sender
                .send(WorkerEvent::Progress(AgentEvent::AssistantDelta {
                    text: "x".into(),
                    refusal: false,
                }))
                .is_ok()
        );
    }
    assert!(
        sender
            .send(WorkerEvent::completed(
                Instant::now(),
                Ok(RunOutcome::Completed)
            ))
            .is_ok()
    );
    assert!(app.receive());
    assert!(matches!(app.state, State::Running) && app.input.lines() == ["draft-中"]);
    let mut batches = 0;
    while app.receive() && batches < 257 {
        batches += 1;
    }
    assert!(batches >= 3 && matches!(app.state, State::Running));
    // Soft-drain completes smoothly over subsequent frames and then delivers Completed.
    let clock = frame_clock::FrameClock::new(60);
    let start = Instant::now();
    for frame in 0..90u32 {
        app.advance_stream(start + clock.interval() * frame, &clock);
        if matches!(app.state, State::Ready) {
            break;
        }
    }
    assert!(matches!(app.state, State::Ready));
    assert_eq!(app.input.lines(), &["draft-中"]);
    assert!(draw(&mut app, 100, 30).contains("draft-中"));

    let mut resize = super::app();
    resize.state = State::Running;
    for index in 0..60 {
        resize.append("Assistant", &format!("history-{index}"));
    }
    resize.input.insert_str("draft-中");
    resize.conversation.progress(AgentEvent::AssistantStarted);
    resize.conversation.progress(AgentEvent::AssistantDelta {
        text: "live-first".into(),
        refusal: false,
    });
    draw(&mut resize, 100, 30);
    let mut dirty = false;
    assert!(!resize.handle(key(KeyCode::PageUp), &mut dirty));
    let before = draw(&mut resize, 100, 30);
    resize.conversation.progress(AgentEvent::AssistantDelta {
        text: "-last".into(),
        refusal: false,
    });
    assert_eq!(before, draw(&mut resize, 100, 30));
    assert_eq!(resize.input.lines(), &["draft-中"]);
    assert!(!resize.handle(Event::Resize(20, 4), &mut dirty));
    let small = draw(&mut resize, 20, 4);
    assert!(small.contains("❯") && resize.input.lines() == ["draft-中"]);
    assert!(!resize.handle(Event::Resize(100, 30), &mut dirty));
    assert!(draw(&mut resize, 100, 30).contains("draft-中"));
    for _ in 0..10 {
        resize.handle(key(KeyCode::PageDown), &mut dirty);
    }
    assert!(draw(&mut resize, 100, 30).contains("live-first-last"));
    let (sender, receiver) = mpsc::sync_channel(256);
    resize.events = Some(receiver);
    sender
        .send(WorkerEvent::completed(
            Instant::now(),
            Err(anyhow::anyhow!("stream failed")),
        ))
        .unwrap();
    resize.receive();
    assert!(matches!(resize.state, State::Ready) && resize.input.lines() == ["draft-中"]);
    let screen = draw(&mut resize, 100, 30);
    assert!(screen.contains("live-first-last") && screen.contains("stream failed"));
    assert!(!resize.handle(
        Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        &mut dirty,
    ));
    assert!(resize.handle(
        Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        &mut dirty,
    ));

    for outcome in [RunOutcome::Completed, RunOutcome::Cancelled] {
        let mut batch = super::app();
        batch.state = State::Running;
        batch.show_welcome = false;
        let (sender, receiver) = mpsc::sync_channel(512);
        batch.events = Some(receiver);
        sender
            .send(WorkerEvent::Progress(AgentEvent::AssistantStarted))
            .unwrap();
        for _ in 0..10 {
            sender
                .send(WorkerEvent::Progress(AgentEvent::ThinkingDelta {
                    text: "中🙂".into(),
                }))
                .unwrap();
        }
        batch.receive();
        assert!(batch.stream.take().is_some());
        for _ in 0..10 {
            sender
                .send(WorkerEvent::Progress(AgentEvent::AssistantDelta {
                    text: "part".into(),
                    refusal: false,
                }))
                .unwrap();
        }
        let cancelled = matches!(outcome, RunOutcome::Cancelled);
        sender
            .send(WorkerEvent::completed(Instant::now(), Ok(outcome)))
            .unwrap();
        batch.receive();
        if cancelled {
            // Cancellation bypasses soft-drain and flushes immediately.
            assert!(batch.stream.take().is_none());
        } else {
            // Normal completion soft-drains smoothly before delivering Completed.
            assert!(batch.has_pending_stream());
            let clock = frame_clock::FrameClock::new(60);
            let start = Instant::now();
            for frame in 0..90u32 {
                batch.advance_stream(start + clock.interval() * frame, &clock);
                if !batch.has_pending_stream() {
                    break;
                }
            }
            assert!(!batch.has_pending_stream());
        }
        let screen = draw(&mut batch, 100, 30);
        assert!(
            screen.contains("partpartpartpartpartpartpartpartpartpart"),
            "{screen}"
        );
    }
}

fn scenario_skills_panel_cancel_busy_and_save_failure_notice() {
    let mut app = app();
    let mut snapshot = pp_config::skills::Skills::default();
    snapshot.entries.push(pp_config::skills::Skill {
        name: "rust".into(),
        description: "Rust guidance".into(),
        path: "/skills/rust/SKILL.md".into(),
        enabled: true,
        user_invocable: true,
        argument_hint: None,
        plugin_name: None,
        plugin_root: None,
    });
    app.replace_settings_view(Some(crate::app::settings::SettingsView::Skills(
        skills::Panel::new(snapshot),
    )));
    app.input.insert_str("保留草稿");
    let mut dirty = false;
    app.handle(key(KeyCode::Char(' ')), &mut dirty);
    assert!(!app.skill_panel().unwrap().entries[0].enabled);
    for (width, height) in [(100, 30), (20, 4), (1, 1), (100, 30)] {
        draw(&mut app, width, height);
    }
    app.handle(key(KeyCode::Esc), &mut dirty);
    assert!(app.skill_panel().is_none() && app.input.lines() == ["保留草稿"]);
    app.input = editor();
    app.input.insert_str("/skills");
    app.state = State::Running;
    assert!(!app.submit(PendingKind::Steering));
    assert!(!app.skills_pending && app.input.lines() == ["/skills"]);

    let mut failed = super::app();
    failed.state = State::Ready;
    failed.input.insert_str("main draft");
    let mut sources = skills::Panel::new(pp_config::skills::Skills::default());
    sources.show_sources();
    failed.replace_settings_view(Some(crate::app::settings::SettingsView::Skills(sources)));
    let (requests, _receiver) = mpsc::channel();
    let (sender, replies) = mpsc::channel();
    failed.skill_worker = skills::Worker { requests, replies };
    failed.handle(key(KeyCode::Char(' ')), &mut dirty);
    let before = draw(&mut failed, 100, 30);
    let error = format!("save failed\n{}", "complete details\n".repeat(15));
    sender
        .send(skills::Reply {
            result: Err(anyhow::anyhow!(error)),
            saved: true,
            preview: false,
            open_sources: false,
        })
        .unwrap();
    failed.receive();
    let shown = draw(&mut failed, 100, 30);
    assert!(shown.contains("save failed") && shown.contains("Skills"));
    assert_eq!(
        shown.contains("\u{f0765} claude"),
        before.contains("\u{f0765} claude")
    );
    assert!(failed.skill_panel().is_some());
    failed.handle(key(KeyCode::Esc), &mut dirty);
    assert_eq!(failed.input.lines(), &["main draft"]);
    let mut history = Vec::new();
    let buffer = draw_buffer(&mut failed, 100, 30);
    failed
        .conversation
        .write_full_for_test(&mut history, &buffer)
        .unwrap();
    let text = String::from_utf8_lossy(&history);
    assert_eq!(text.matches("save failed").count(), 1);
    assert_eq!(text.matches("complete details").count(), 15);
}

#[test]
fn app_layout_worker_blocked_keeps_input_and_defers_native_batch() {
    let worker = crate::render_worker::Worker::start().unwrap();
    let pause = worker.pause();
    let mut app = App::new(Err(anyhow::anyhow!("fixture"))).unwrap();
    app.conversation = app.conversation.fresh();
    app.state = State::Running;
    app.show_welcome = false;
    app.native_render = true;
    app.conversation.progress(AgentEvent::AssistantStarted);
    app.conversation.progress(AgentEvent::AssistantDelta {
        text: "```rust\nlet value = 1;\n```".into(),
        refusal: false,
    });
    app.conversation.progress(AgentEvent::AssistantFinished {
        text: "```rust\nlet value = 1;\n```".into(),
    });
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal
        .draw(|frame| app.draw(frame, &Default::default()))
        .unwrap();
    assert!(
        app.conversation.render_pending()
            && app.conversation.next_native_batch(100, 1, true).is_none()
    );
    app.handle(Event::Paste("可继续输入🙂".into()), &mut false);
    assert_eq!(app.input.lines(), &["可继续输入🙂"]);
    drop(pause);
}

#[test]
fn high_rate_streaming_keeps_input_priority_diff_minimal_and_coalesces_tool_deltas() {
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct ByteSink(Rc<RefCell<Vec<u8>>>);

    impl std::io::Write for ByteSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let worker = crate::render_worker::Worker::start().unwrap();
    let mut app = App::new(Err(anyhow::anyhow!("fixture"))).unwrap();
    app.conversation = app.conversation.fresh();
    app.state = State::Running;
    app.show_welcome = false;
    app.native_render = true;

    // Seed a long scrolling assistant response so the conversation viewport is full.
    app.conversation.progress(AgentEvent::AssistantStarted);
    let mut initial = String::new();
    for i in 0..80 {
        initial.push_str(&format!(
            "Streaming paragraph line {i:03} with **markdown** and `code` tokens.\n"
        ));
    }
    app.conversation.progress(AgentEvent::AssistantDelta {
        text: initial,
        refusal: false,
    });

    let area = Rect::new(0, 0, 100, 30);
    let sink = ByteSink::default();
    let mut surface = crate::surface::Surface::new(sink.clone());
    let mut canvas = ratatui::Terminal::new(CaptureBackend::new(area.width, area.height)).unwrap();
    canvas.resize(area).unwrap();
    let context = StatusContext::default();

    let paint_once = |app: &mut App,
                      canvas: &mut ratatui::Terminal<CaptureBackend>,
                      surface: &mut crate::surface::Surface<ByteSink>,
                      reuse_cached: bool| {
        let layout = app.main_layout(area, 0);
        let rendered = draw_frame(
            app,
            canvas,
            surface,
            &context,
            Some(&layout),
            Some(&[]),
            false,
            reuse_cached,
            false,
        )
        .unwrap()
        .unwrap();
        let cursor = canvas
            .backend()
            .cursor_visible()
            .then(|| canvas.backend().cursor_position());
        surface
            .paint_images(rendered, cursor, false, &[], &[])
            .unwrap();
    };

    // Baseline frame so Surface has a full-screen previous buffer.
    paint_once(&mut app, &mut canvas, &mut surface, false);

    // Pause the background layout worker to simulate heavy Markdown layout pressure, and flood
    // the worker channel with a 1000-token burst (AssistantDelta + ModelOutputProgress).
    let pause = worker.pause();
    let (sender, receiver) = mpsc::sync_channel(4096);
    app.events = Some(receiver);
    for i in 0..1000u64 {
        sender
            .send(WorkerEvent::Progress(AgentEvent::AssistantDelta {
                text: format!("tok{i} "),
                refusal: false,
            }))
            .unwrap();
        sender
            .send(WorkerEvent::Progress(AgentEvent::ModelOutputProgress {
                output_bytes: (i + 1) * 6,
            }))
            .unwrap();
    }

    // First receive() hits the 64-event cap and marks `receive_saturated` so the main loop keeps
    // draining without sleeping for FrameClock.
    assert!(app.receive());
    assert!(app.receive_saturated);
    assert!(app.has_pending_stream());

    // Drain the full 2000-event burst in bounded 64-event batches into StreamBuffer.
    let mut drain_calls = 1usize;
    while app.receive_saturated {
        app.receive();
        drain_calls += 1;
        assert!(drain_calls < 64, "bounded drain must terminate");
    }
    assert!(!app.receive_saturated);
    assert!(app.has_pending_stream());

    // Type into the input bar (including CJK wide chars) while stream deltas remain buffered and
    // the layout worker is paused: input-priority paint reuses cached transcript layouts and emits
    // only the tiny input-bar diff instead of redrawing the scrolling conversation.
    sink.0.borrow_mut().clear();
    let mut input_dirty = false;
    app.handle(Event::Paste("及时响应".into()), &mut input_dirty);
    assert!(input_dirty);
    paint_once(&mut app, &mut canvas, &mut surface, true);
    let input_frame_bytes = sink.0.borrow().len();
    assert!(
        app.has_pending_stream(),
        "input-priority paint must not flush pending stream deltas"
    );
    assert_eq!(app.input.lines(), &["及时响应"]);
    assert!(
        input_frame_bytes > 0 && input_frame_bytes < 512,
        "input-priority frame should emit only the input-bar diff, got {input_frame_bytes} bytes"
    );

    // Flushing the 1000-token stream produces the scrolling conversation update and preserves the
    // user's draft intact.
    sink.0.borrow_mut().clear();
    app.flush_stream();
    assert!(!app.has_pending_stream());
    paint_once(&mut app, &mut canvas, &mut surface, false);
    let stream_frame_bytes = sink.0.borrow().len();
    assert!(
        stream_frame_bytes > input_frame_bytes * 4,
        "scrolling stream frame ({stream_frame_bytes}B) should dwarf input-only diff ({input_frame_bytes}B)"
    );
    assert_eq!(app.input.lines(), &["及时响应"]);
    assert!(draw(&mut app, 100, 30).contains("tok999"));
    drop(pause);

    // ToolArgumentsDelta bursts are also coalesced into StreamBuffer without flushing per token.
    for chunk in [
        r#"{"path":"demo.rs","#,
        r#""content":"line1\n"#,
        r#"line2"}"#,
    ] {
        sender
            .send(WorkerEvent::Progress(AgentEvent::ToolArgumentsDelta {
                tool: "write".into(),
                index: 0,
                text: chunk.into(),
            }))
            .unwrap();
    }
    assert!(app.receive());
    assert!(app.has_pending_stream());
    app.flush_stream();
    assert!(!app.has_pending_stream());
    let screen = draw(&mut app, 100, 30);
    assert!(screen.contains("demo.rs") && screen.contains("line2"));
}

#[test]
fn out_of_band_events_preserve_typewriter_pacing_and_btw_streams_smoothly() {
    let mut app = App::new(Err(anyhow::anyhow!("fixture"))).unwrap();
    app.show_welcome = false;
    let (sender, receiver) = mpsc::sync_channel(64);
    app.events = Some(receiver);
    // Settle initial startup snapshots (e.g. task status) before testing delta visibility.
    let _ = app.receive_with_visibility();

    // Buffering a delta marks a change for receive(), while deferring visible paint until
    // the stream scheduler reveals a slice.
    let main_reply = "Smooth streaming across multiple frames";
    sender
        .send(WorkerEvent::Progress(AgentEvent::AssistantDelta {
            text: main_reply.into(),
            refusal: false,
        }))
        .unwrap();
    let (any_changed, immediate_visible) = app.receive_with_visibility();
    assert!(any_changed);
    assert!(!immediate_visible);
    assert!(app.has_pending_stream());

    // Out-of-band status updates must not force-flush the buffered typewriter text.
    sender
        .send(WorkerEvent::Progress(AgentEvent::ContextUpdated {
            usage: pp_core::context::ContextUsage {
                estimated_tokens: 100,
                context_window: Some(40_000),
                last_request: None,
                session_output_tokens: 0,
                auto_compact: false,
                threshold_percent: 80,
            },
        }))
        .unwrap();
    let (any_changed, immediate_visible) = app.receive_with_visibility();
    assert!(any_changed && immediate_visible);
    assert!(app.has_pending_stream());

    let clock = frame_clock::FrameClock::new(60);
    let now = Instant::now();
    assert!(app.advance_stream(now, &clock));
    let first = draw(&mut app, 100, 30);
    assert!(first.contains('S') && !first.contains(main_reply));

    // Structural control events enter soft-drain instead of dumping the reservoir in one frame,
    // then deliver in order once the typewriter finishes smoothly.
    sender
        .send(WorkerEvent::Progress(AgentEvent::AssistantFinished {
            text: main_reply.into(),
        }))
        .unwrap();
    app.receive();
    assert!(app.has_pending_stream());
    assert!(!draw(&mut app, 100, 30).contains(main_reply));
    let mut drain_frames = 0usize;
    for step in 1..=90u32 {
        if app.advance_stream(now + clock.interval() * step, &clock) {
            drain_frames += 1;
        }
        if !app.has_pending_stream() {
            break;
        }
    }
    assert!(
        drain_frames >= 3,
        "expected multi-frame soft-drain, got {drain_frames} frames"
    );
    assert!(!app.has_pending_stream());
    assert!(draw(&mut app, 100, 30).contains(main_reply));

    // `/btw` deltas share the same paced reveal and clean up when dismissed.
    app.btw_panel = Some(crate::btw::Panel::loading("check pacing".into()));
    let reply = "Paced side question answer text";
    sender.send(WorkerEvent::BtwDelta(reply.into())).unwrap();
    let (any_changed, immediate_visible) = app.receive_with_visibility();
    assert!(any_changed && !immediate_visible);
    assert!(app.has_pending_stream());
    assert!(app.advance_stream(now, &clock));
    let btw_first = draw(&mut app, 100, 24);
    assert!(btw_first.contains('P') && !btw_first.contains(reply));
    app.clear_btw_panel();
    assert!(!app.has_pending_stream());
}

#[test]
fn soft_drain_orders_segment_switches_and_urgent_ask_flushes_immediately() {
    let mut app = App::new(Err(anyhow::anyhow!("fixture"))).unwrap();
    app.show_welcome = false;
    app.state = State::Running;
    app.active_cancellation = Some(CancellationToken::new());
    let (sender, receiver) = mpsc::sync_channel(64);
    app.events = Some(receiver);
    let _ = app.receive_with_visibility();

    // Thinking -> Assistant switch soft-drains Thinking first and queues Assistant deltas in order.
    let thinking = "Inspecting workspace files carefully";
    let answer = "Here is the final answer after thinking";
    sender
        .send(WorkerEvent::Progress(AgentEvent::ThinkingDelta {
            text: thinking.into(),
        }))
        .unwrap();
    let _ = app.receive_with_visibility();
    let clock = frame_clock::FrameClock::new(60);
    let start = Instant::now();
    assert!(app.advance_stream(start, &clock));

    sender
        .send(WorkerEvent::Progress(AgentEvent::AssistantDelta {
            text: answer.into(),
            refusal: false,
        }))
        .unwrap();
    sender
        .send(WorkerEvent::Progress(AgentEvent::AssistantFinished {
            text: answer.into(),
        }))
        .unwrap();
    // Trailing post-run snapshots (SessionStarted / Workflow / McpSnapshot) must not prematurely
    // hard-flush an active soft-drain.
    sender
        .send(WorkerEvent::SessionStarted("soft-drain-session".into()))
        .unwrap();
    sender
        .send(WorkerEvent::Workflow(app.workflow.clone()))
        .unwrap();
    sender
        .send(WorkerEvent::McpSnapshot(pp_mcp::View::default()))
        .unwrap();
    app.receive();
    assert!(app.has_pending_stream());
    assert!(!draw(&mut app, 100, 30).contains(answer));

    // Step frames until Thinking soft-drains and hands off to Assistant, then Assistant soft-drains.
    for step in 1..=160u32 {
        app.advance_stream(start + clock.interval() * step, &clock);
        if !app.has_pending_stream() {
            break;
        }
    }
    assert!(!app.has_pending_stream());
    let finished = draw(&mut app, 100, 30);
    assert!(finished.contains(answer), "{finished}");

    // Urgent Ask arriving behind a queued ToolStarted("ask") must immediately hard-flush both
    // buffered text and the deferred ToolStarted so the Ask dialog opens without delay.
    sender
        .send(WorkerEvent::Progress(AgentEvent::AssistantDelta {
            text: "Need clarification before proceeding.".into(),
            refusal: false,
        }))
        .unwrap();
    sender
        .send(WorkerEvent::Progress(AgentEvent::ToolStarted {
            id: "ask-call-1".into(),
            name: "ask".into(),
            arguments: r#"{"questions":[]}"#.into(),
        }))
        .unwrap();
    let (reply_tx, _reply_rx) = mpsc::sync_channel(1);
    let ask_args = pp_core::interaction::AskArgs::parse(
        r#"{"questions":[{"id":"q1","question":"Proceed with changes?","options":[{"label":"Yes"},{"label":"No"}]}]}"#,
    )
    .unwrap();
    sender
        .send(WorkerEvent::Ask {
            origin: crate::worker_bridge::DialogOrigin::Ask,
            request: pp_core::interaction::AskRequest {
                call_id: "ask-call-1".into(),
                args: std::sync::Arc::new(ask_args),
            },
            reply: reply_tx,
            cancellation: CancellationToken::new(),
        })
        .unwrap();
    app.receive();
    assert!(!app.has_pending_stream());
    assert!(app.ask_panel.is_some());
    assert!(draw(&mut app, 100, 30).contains("Need clarification before proceeding."));
}
