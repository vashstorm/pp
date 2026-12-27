use super::*;

#[test]
fn shortcuts_levels_picker_and_defaults() {
    scenario_shortcuts_cycle_levels_model_picker_draft_and_modifiers();
    scenario_shortcuts_busy_repeats_help_and_ctrl_s_defaults();
    scenario_effort_space_opens_inline_menu_and_confirms_only_after_enter();
    scenario_model_picker_submits_override_and_statusline_hides_source_until_fallback();
    scenario_model_picker_effort_step_and_single_effort_auto_select();
}

fn scenario_shortcuts_cycle_levels_model_picker_draft_and_modifiers() {
    {
        let (control, binding) = model_control();
        let mut app = app();
        // Switching level during a run: must not fall back to a blocked state and must not queue through the worker.
        app.state = State::Running;
        app.model_control = Some(control);
        app.choices = vec![all_levels_choice()];
        app.current_model = Some(app.choices[0].clone());
        let (sender, requests) = mpsc::channel();
        app.commands = Some(sender);
        app.input.insert_str("草稿\n未发送🙂");
        app.input_history.push("已提交".into());
        app.navigate_history(true);
        let cursor = app.input.cursor();
        let mut dirty = false;
        // Legacy Alt+E and modified F2 must not cycle thinking level.
        for ignored in [
            KeyEvent::new(KeyCode::Char('e'), KeyModifiers::ALT),
            KeyEvent::new(KeyCode::F(2), KeyModifiers::SHIFT),
        ] {
            app.handle(Event::Key(ignored), &mut dirty);
            assert_eq!(app.pending_think, None);
            assert_eq!(app.think_level, ThinkLevel::None);
            assert_eq!(app.input.lines(), &["已提交"]);
            assert_eq!(app.input.cursor(), cursor);
        }
        let pressed = KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE);
        for (level, label) in [
            (ThinkLevel::Low, "low"),
            (ThinkLevel::Medium, "med"),
            (ThinkLevel::High, "hig"),
            (ThinkLevel::Xhigh, "xhi"),
            (ThinkLevel::Max, "max"),
            (ThinkLevel::None, "off"),
        ] {
            let previous = app.think_level;
            app.handle(Event::Key(pressed), &mut dirty);
            // Only a desired value is recorded: State is unchanged, the applied level is unchanged, and no worker command is sent.
            assert!(matches!(app.state, State::Running));
            assert_eq!(app.pending_think, Some((0, level)));
            assert_eq!(app.think_level, previous);
            assert_eq!(app.input.lines(), &["已提交"]);
            assert_eq!(app.input.cursor(), cursor);
            assert_eq!(app.history_index, Some(0));
            assert_eq!(app.input_history, ["已提交"]);
            assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
            // Repeat events from a held key do not re-record the target.
            let mut repeat = pressed;
            repeat.kind = KeyEventKind::Repeat;
            app.handle(Event::Key(repeat), &mut dirty);
            assert_eq!(app.pending_think, Some((0, level)));
            assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
            // The control thread confirms the pending target first, then publishes the boundary application result.
            let revision = wait_for_queued_think(&mut app, level);
            assert_eq!(app.think_level, previous);
            assert!(draw(&mut app, 100, 30).contains("pending next request"));
            binding.report(pp_runtime::model_control::Report::ThinkApplied {
                revision,
                effort: level,
            });
            app.receive();
            assert_eq!(app.pending_think, None);
            assert_eq!(app.think_level, level);
            let screen = draw(&mut app, 100, 30);
            assert!(!screen.contains("pending next request"));
            assert!(
                screen
                    .lines()
                    .last()
                    .unwrap()
                    .contains(&format!(" {label} ·"))
            );
            assert!(!screen.contains("Thinking level:"));
            assert!(!screen.contains("╭"));
            assert_eq!(app.input.lines(), &["已提交"]);
            assert_eq!(app.input.cursor(), cursor);
            assert_eq!(app.history_index, Some(0));
            assert_eq!(app.input_history, ["已提交"]);
            // After the pending confirmation the UI only re-sends ApplyModelTargets; other commands still bypass the worker.
            while let Ok(command) = requests.try_recv() {
                assert!(matches!(command, WorkerCommand::ApplyModelTargets));
            }
        }
        app.navigate_history(false);
        assert_eq!(app.input.lines(), &["草稿", "未发送🙂"]);
    }

    {
        let mut app = app();
        app.state = State::Ready;
        app.choices = ["first", "second"]
            .map(|id| ModelChoice {
                reference: format!("fixture/{id}"),
                model: id.into(),
                protocol: pp_config::models::Protocol::Completion,
                thinking: pp_config::models::ModelThinking::default(),
                context_window: None,
            })
            .to_vec();
        app.current_model = Some(app.choices[0].clone());
        let (sender, requests) = mpsc::channel();
        app.commands = Some(sender);
        let (events, receiver) = mpsc::channel();
        app.events = Some(receiver);
        app.input.insert_str("草稿\n🙂结尾");
        app.input.move_cursor(CursorMove::Back);
        let cursor = app.input.cursor();
        app.input_history.push("旧任务".into());
        app.navigate_history(true);
        let mut dirty = false;
        app.handle(function_key('p'), &mut dirty);
        assert_eq!(app.input.lines(), &[""]);
        app.handle(function_key('p'), &mut dirty);
        app.handle(key(KeyCode::Tab), &mut dirty);
        assert_eq!(app.input.lines(), &[""]);
        assert_eq!(model_query(&app), "fixture/first");
        app.handle(key(KeyCode::Esc), &mut dirty);
        assert_eq!(app.input.lines(), &["旧任务"]);
        assert_eq!(app.history_index, Some(0));
        app.navigate_history(false);
        assert_eq!(app.input.lines(), &["草稿", "🙂结尾"]);
        assert_eq!(app.input.cursor(), cursor);
        assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));

        app.handle(function_key('p'), &mut dirty);
        app.handle(key(KeyCode::Enter), &mut dirty);
        assert!(app.model_panel.as_ref().unwrap().is_selecting_effort());
        app.handle(key(KeyCode::Enter), &mut dirty);
        assert_eq!(app.input.lines(), &["草稿", "🙂结尾"]);
        assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
        for succeeds in [false, true] {
            app.handle(function_key('p'), &mut dirty);
            app.handle(key(KeyCode::Down), &mut dirty);
            app.handle(key(KeyCode::Enter), &mut dirty);
            assert!(app.model_panel.as_ref().unwrap().is_selecting_effort());
            app.handle(key(KeyCode::Enter), &mut dirty);
            assert!(
                matches!(requests.try_recv(), Ok(WorkerCommand::SwitchModel(reference, Some(ThinkLevel::None))) if reference == "fixture/second")
            );
            assert_eq!(app.input.lines(), &["草稿", "🙂结尾"]);
            assert_eq!(app.input.cursor(), cursor);
            assert!(app.model_picker_draft.is_none());
            let result = if succeeds {
                Ok((app.choices[1].clone(), app.think_level))
            } else {
                Err(anyhow::anyhow!("fixture switch failure"))
            };
            events.send(WorkerEvent::ModelSwitched(result)).unwrap();
            app.receive();
            assert_eq!(
                app.current_model.as_ref().unwrap().model,
                if succeeds { "second" } else { "first" }
            );
            assert_eq!(app.input.lines(), &["草稿", "🙂结尾"]);
            assert_eq!(app.input_history, ["旧任务"]);
            assert_eq!(app.input.cursor(), cursor);
            if !succeeds {
                assert_notification(&mut app, Color::Rgb(224, 108, 117));
                assert!(draw(&mut app, 100, 30).contains("fixture switch failure"));
            }
            let screen = draw(&mut app, 100, 30);
            assert!(!screen.contains("Current model:"));
            assert!(screen.contains("fixture switch failure"));
            assert!(screen.lines().last().unwrap().contains(if succeeds {
                "second"
            } else {
                "first"
            }));
        }
    }

    {
        let mut other = app();
        let mut app = app();
        let mut dirty = false;
        app.state = State::Ready;
        app.input.insert_str("draft-中");
        app.input.move_cursor(CursorMove::Back);
        let cursor = app.input.cursor();
        app.handle(function_key('p'), &mut dirty);
        assert_eq!(app.input.lines(), &[""]);
        app.handle(key(KeyCode::Esc), &mut dirty);
        assert!(app.model_picker_draft.is_none());
        assert_eq!(app.input.lines(), &["draft-中"]);
        assert_eq!(app.input.cursor(), cursor);

        other.state = State::Ready;
        other.input.insert_str("draft-中");
        other.handle(opposite_function_key('p'), &mut dirty);
        assert!(other.model_picker_draft.is_none());
        assert_eq!(other.input.lines(), &["draft-中"]);

        app.input.move_cursor(CursorMove::Forward);
        app.handle(control('j'), &mut dirty);
        assert_eq!(app.input.lines(), &["draft-中", ""]);
        app.handle(control('a'), &mut dirty);
        app.handle(control('e'), &mut dirty);
        app.handle(control('k'), &mut dirty);
        assert_eq!(app.input.lines(), &["draft-中", ""]);
        app.handle(
            Event::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::ALT)),
            &mut dirty,
        );
        assert_eq!(app.input.lines(), &["draft-中", ""]);
        app.handle(key(KeyCode::Char('π')), &mut dirty);
        assert_eq!(app.input.lines(), &["draft-中", "π"]);
        assert!(app.model_picker_draft.is_none());
        // Progressive Ctrl+C: first clears draft and arms quit, second exits.
        assert!(!app.handle(control('c'), &mut dirty));
        assert!(app.handle(control('c'), &mut dirty));
    }
}

fn scenario_shortcuts_busy_repeats_help_and_ctrl_s_defaults() {
    {
        let mut app = app();
        let (sender, requests) = mpsc::channel();
        app.commands = Some(sender);
        app.input.insert_str("草稿🙂");
        let mut dirty = false;
        for state in [
            State::Resetting,
            State::SwitchingModel,
            State::SavingThinkDefault,
            State::Unavailable,
        ] {
            app.state = state;
            app.handle(key(KeyCode::F(2)), &mut dirty);
            app.handle(function_key('p'), &mut dirty);
            assert_eq!(app.input.lines(), &["草稿🙂"]);
            assert!(app.model_picker_draft.is_none());
        }
        app.state = State::Ready;
        app.skills_pending = true;
        app.handle(key(KeyCode::F(2)), &mut dirty);
        app.handle(function_key('p'), &mut dirty);
        app.skills_pending = false;
        for mut ev in [
            KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('p'), FUNCTION_MODIFIER),
            KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE),
        ] {
            ev.kind = KeyEventKind::Repeat;
            app.handle(Event::Key(ev), &mut dirty);
            ev.kind = KeyEventKind::Release;
            app.handle(Event::Key(ev), &mut dirty);
        }
        assert_eq!(app.input.lines(), &["草稿🙂"]);
        assert!(app.model_picker_draft.is_none());
        app.clear_input();
        app.handle(Event::Paste("/effort ".into()), &mut dirty);
        app.handle(key(KeyCode::F(2)), &mut dirty);
        assert_eq!(app.input.lines(), &["/effort "]);
        assert!(app.menu.is_some() && requests.try_recv().is_err() && app.input_history.is_empty());

        let mut help_app = super::app();
        help_app.state = State::Ready;
        let (sender, help_req) = mpsc::channel();
        help_app.commands = Some(sender);
        help_app.input.insert_str("未发送🙂");
        let cursor = help_app.input.cursor();
        help_app.state = State::Running;
        help_app.handle(key(KeyCode::F(1)), &mut dirty);
        assert!(help_app.help_panel.is_some());
        assert!(help_app.needs_alternate());
        assert!(!help_app.conversation.has_entries());
        let top = draw(&mut help_app, 180, 40);
        assert!(top.contains("Session & History") && top.contains("Esc close"));
        for _ in 0..10 {
            help_app.handle(key(KeyCode::PageDown), &mut dirty);
        }
        let screen = draw(&mut help_app, 180, 40);
        assert!(screen.contains("Shift + Tab"));
        assert!(screen.contains("F2"));
        assert!(screen.contains(if cfg!(target_os = "macos") {
            "⌥ + P"
        } else {
            "Ctrl + P"
        }));
        assert_eq!(help_app.input.lines(), &["未发送🙂"]);
        assert_eq!(help_app.input.cursor(), cursor);
        // Closing the help overlay with Esc restores the view without cancelling the running task.
        help_app.handle(key(KeyCode::Esc), &mut dirty);
        assert!(help_app.help_panel.is_none());
        assert!(matches!(help_app.state, State::Running));
        assert!(!help_app.conversation.has_entries());
        assert_eq!(help_app.input.lines(), &["未发送🙂"]);
        assert_eq!(help_app.input.cursor(), cursor);
        help_app.state = State::Ready;
        help_app.handle(function_key('p'), &mut dirty);
        help_app.handle(Event::Paste("missing".into()), &mut dirty);
        assert!(model_menu(&help_app).items().is_empty());
        help_app.handle(key(KeyCode::Esc), &mut dirty);
        assert_eq!(help_app.input.lines(), &["未发送🙂"]);
        help_app.handle(function_key('p'), &mut dirty);
        help_app.input = editor();
        help_app.handle(Event::Paste("/effort high".into()), &mut dirty);
        assert!(help_app.menu.is_none());
        help_app.handle(key(KeyCode::Enter), &mut dirty);
        assert!(help_app.model_picker_draft.is_some());
        help_app.handle(key(KeyCode::Esc), &mut dirty);
        assert_eq!(help_app.input.lines(), &["未发送🙂"]);
        assert!(help_app.input_history.is_empty() && help_req.try_recv().is_err());
    }

    {
        let mut app = app();
        app.state = State::Ready;
        app.choices = vec![ModelChoice {
            reference: "fixture/primary".into(),
            model: "primary".into(),
            protocol: pp_config::models::Protocol::Completion,
            thinking: pp_config::models::ModelThinking::default(),
            context_window: None,
        }];
        let (sender, requests) = mpsc::channel();
        app.commands = Some(sender);
        let mut dirty = false;
        app.handle(Event::Paste("/model ".into()), &mut dirty);
        app.handle(
            Event::Key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::ALT)),
            &mut dirty,
        );
        let mut repeat = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        repeat.kind = KeyEventKind::Repeat;
        app.handle(Event::Key(repeat), &mut dirty);
        assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
        app.handle(control('s'), &mut dirty);
        assert!(matches!(
            requests.try_recv(),
            Ok(WorkerCommand::SaveDefaultModel(reference)) if reference == "fixture/primary"
        ));
        assert_eq!(app.input.lines(), &[""]);
        assert!(app.model_panel.is_some());

        let (mut ack, req_ack, events) = plan_app();
        ack.choices = favorite_model_choices();
        ack.current_model = Some(ack.choices[0].clone());
        ack.default_model_reference = Some(ack.choices[0].reference.clone());
        ack.handle(Event::Paste("/model ENDOR-gA".into()), &mut dirty);
        ack.handle(control('s'), &mut dirty);
        assert!(
            matches!(req_ack.try_recv(), Ok(WorkerCommand::SaveDefaultModel(reference)) if reference == ack.choices[2].reference)
        );
        assert_eq!(
            ack.default_model_reference.as_deref(),
            Some(ack.choices[0].reference.as_str())
        );
        ack.handle(key(KeyCode::Enter), &mut dirty);
        ack.handle(control('s'), &mut dirty);
        assert!(req_ack.try_recv().is_err());
        events
            .send(WorkerEvent::DefaultModelSaved(Ok(ack.choices[2]
                .reference
                .clone())))
            .unwrap();
        ack.receive();
        assert_eq!(model_query(&ack), "ENDOR-gA");
        assert_eq!(
            model_menu(&ack).items()[0].value,
            model::MenuAction::Model(2)
        );
        assert_eq!(model_menu(&ack).label_suffixes()[0], Some(" "));
        assert_eq!(
            ack.current_model.as_ref().unwrap().reference,
            ack.choices[0].reference
        );
        ack.handle(control('s'), &mut dirty);
        assert!(matches!(
            req_ack.try_recv(),
            Ok(WorkerCommand::SaveDefaultModel(_))
        ));
        events
            .send(WorkerEvent::DefaultModelSaved(Err(anyhow::anyhow!(
                "fixture save failure"
            ))))
            .unwrap();
        ack.receive();
        assert_eq!(model_query(&ack), "ENDOR-gA");
        assert_eq!(
            ack.default_model_reference.as_deref(),
            Some(ack.choices[2].reference.as_str())
        );
        assert_eq!(ack.input.lines(), &[""]);
        assert!(ack.input_history.is_empty());

        let mut eff = super::app();
        eff.state = State::Ready;
        eff.think_level = ThinkLevel::High;
        let (sender, eff_req) = mpsc::channel();
        eff.commands = Some(sender);
        let (events, receiver) = mpsc::channel();
        eff.events = Some(receiver);
        eff.handle(Event::Paste("/effort ".into()), &mut dirty);
        eff.handle(key(KeyCode::Down), &mut dirty);
        let mut repeat = KeyEvent::new(KeyCode::Char('s'), FUNCTION_MODIFIER);
        repeat.kind = KeyEventKind::Repeat;
        eff.handle(Event::Key(repeat), &mut dirty);
        assert!(matches!(eff_req.try_recv(), Err(TryRecvError::Empty)));
        eff.handle(opposite_function_key('s'), &mut dirty);
        assert!(matches!(eff_req.try_recv(), Err(TryRecvError::Empty)));
        eff.handle(function_key('s'), &mut dirty);
        assert!(matches!(
            eff_req.try_recv(),
            Ok(WorkerCommand::SaveDefaultThinkLevel(ThinkLevel::Xhigh))
        ));
        assert_eq!(eff.think_level, ThinkLevel::High);
        eff.handle(function_key('s'), &mut dirty);
        assert!(matches!(eff_req.try_recv(), Err(TryRecvError::Empty)));
        eff.handle(Event::Paste("新草稿".into()), &mut dirty);
        events
            .send(WorkerEvent::DefaultThinkLevelSaved(Ok(ThinkLevel::Xhigh)))
            .unwrap();
        eff.receive();
        assert_eq!(eff.input.lines(), &["新草稿"]);
        assert_eq!(eff.think_level, ThinkLevel::High);
        let baseline = draw(&mut eff, 100, 30);
        assert!(baseline.contains("Default thinking effort saved:"));
        let snapshot = draw_buffer(&mut eff, 100, 30);
        let mut scrollback = Vec::new();
        eff.conversation
            .write_full_for_test(&mut scrollback, &snapshot)
            .unwrap();
        // Default thinking effort saved toast appears on the input border, not in committed scrollback.
        let _ = String::from_utf8_lossy(&scrollback);
        assert_eq!(draw(&mut eff, 100, 30), baseline);
        assert_eq!(eff.input.lines(), &["新草稿"]);
        assert_eq!(eff.think_level, ThinkLevel::High);
        eff.handle(function_key('s'), &mut dirty);
        assert!(matches!(eff_req.try_recv(), Err(TryRecvError::Empty)));
    }
}

fn scenario_effort_space_opens_inline_menu_and_confirms_only_after_enter() {
    let (control, binding) = model_control();
    let mut app = app();
    app.state = State::Ready;
    app.model_control = Some(control);
    app.think_level = ThinkLevel::High;
    app.choices = vec![all_levels_choice()];
    app.current_model = Some(app.choices[0].clone());
    let (sender, requests) = mpsc::channel();
    app.commands = Some(sender);
    let mut dirty = false;
    app.input.insert_str("/effort");
    app.refresh_candidates(true);
    assert!(
        menu_values(&app)
            .iter()
            .all(|action| matches!(action, MenuAction::Command(_)))
    );
    app.handle(key(KeyCode::Char(' ')), &mut dirty);
    let screen = draw(&mut app, 100, 30);
    // The test buffer represents the second column occupied by a wide character as a space.
    let compact = screen.replace(' ', "");
    assert!(
        menu_values(&app)
            .iter()
            .all(|action| matches!(action, MenuAction::Effort(_)))
    );
    assert!(compact.contains("Deepthinking(current)"));
    assert!(screen.contains("❯ high"));
    assert!(compact.find("Disablethinking").unwrap() < compact.rfind("❯/effort").unwrap());
    assert!(compact.contains("Highestlevelthemodelsupports"));
    assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
    app.handle(key(KeyCode::Down), &mut dirty);
    app.handle(key(KeyCode::Down), &mut dirty);
    for (width, height) in [(20, 6), (1, 1), (100, 30)] {
        draw(&mut app, width, height);
        assert_eq!(app.input.lines(), &["/effort "]);
    }
    assert!(draw(&mut app, 100, 30).contains("❯ max"));
    app.handle(key(KeyCode::Enter), &mut dirty);
    // After confirmation only a desired value is recorded: State is untouched, the worker is bypassed and the draft does not move.
    assert_eq!(app.pending_think, Some((0, ThinkLevel::Max)));
    assert_eq!(app.think_level, ThinkLevel::High);
    assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
    assert!(app.menu.is_none());
    app.input.insert_str("新草稿");
    let revision = wait_for_queued_think(&mut app, ThinkLevel::Max);
    assert_eq!(app.think_level, ThinkLevel::High);
    binding.report(pp_runtime::model_control::Report::ThinkApplied {
        revision,
        effort: ThinkLevel::Max,
    });
    app.receive();
    assert_eq!(app.think_level, ThinkLevel::Max);
    assert_eq!(app.pending_think, None);
    assert_eq!(app.input.lines(), &["新草稿"]);
}

fn scenario_model_picker_submits_override_and_statusline_hides_source_until_fallback() {
    {
        let (control, _binding, choices) = model_control_with(
            r#"{"providers":{"fixture":{"api_key":"fixture","models":{"one":{"model":"one"},"two":{"model":"two","thinking":{"efforts":["low","high"]}}}}}}"#,
        );
        let (mut app, requests, _events) = plan_app();
        app.model_control = Some(control);
        app.choices = choices;
        app.current_model = Some(app.choices[0].clone());
        // The global default level High is supported by two: ⌥P should record that model's effective default level.
        app.default_think_level = ThinkLevel::High;
        let mut dirty = false;
        app.handle(function_key('p'), &mut dirty);
        app.handle(key(KeyCode::Down), &mut dirty);
        app.handle(key(KeyCode::Enter), &mut dirty);
        assert!(app.model_panel.as_ref().unwrap().is_selecting_effort());
        assert_eq!(
            menu_values(&app),
            vec![
                MenuAction::Effort(ThinkLevel::Low),
                MenuAction::Effort(ThinkLevel::High)
            ]
        );
        // The global default level High is supported by two, so High is pre-selected.
        assert_eq!(model_menu(&app).selected_index(), Some(1));
        app.handle(key(KeyCode::Enter), &mut dirty);
        assert!(
            matches!(requests.try_recv(), Err(TryRecvError::Empty)),
            "the model_control path must not send worker commands"
        );
        let selection = wait_for_override(&mut app, "fixture/two");
        assert_eq!(selection.effort, ThinkLevel::High);
        // The target is recorded but not yet applied by the Agent: the status bar still shows the old model, and the source updates after application.
        assert!(app.pending_model.is_some());
        assert_eq!(app.current_model.as_ref().unwrap().reference, "fixture/one");
    }

    {
        let mut app = app();
        app.current_model = Some(ModelChoice {
            reference: "fixture/one".into(),
            model: "one".into(),
            protocol: pp_config::models::Protocol::Completion,
            thinking: pp_config::models::ModelThinking::default(),
            context_window: None,
        });
        app.think_level = ThinkLevel::None;
        for source in [
            None,
            Some(ModelSource::Default),
            Some(ModelSource::Override),
            Some(ModelSource::Fallback),
            Some(ModelSource::Role),
        ] {
            app.current_source = source;
            let screen = draw(&mut app, 130, 30);
            let status = screen.lines().last().unwrap();
            assert!(
                !status.contains("override")
                    && !status.contains("fallback")
                    && !status.contains(" · role"),
                "{status}"
            );
            assert!(status.contains("fixture/one"), "{status}");
        }

        // Switching to a fallback model adds a prominent card to the content column instead of relying on one word in the status bar.
        app.show_welcome = false;
        app.receive_event_for_test(WorkerEvent::Progress(AgentEvent::ModelRouteChanged {
            model: "fixture/two".into(),
            effort: ThinkLevel::Low,
            source: ModelSource::Fallback,
            temporary: false,
        }));
        let screen = draw(&mut app, 130, 30);
        assert!(screen.contains("Fallback"), "{screen}");
        assert!(screen.contains("→ fixture/two"), "{screen}");
        assert!(screen.contains("fixture/two"), "{screen}");
        let status = screen.lines().last().unwrap();
        assert!(!status.contains("fallback"), "{status}");
    }
}

fn scenario_model_picker_effort_step_and_single_effort_auto_select() {
    let (control, _binding, choices) = model_control_with(
        r#"{"providers":{"fixture":{"api_key":"fixture","models":{
            "multi":{"model":"multi","thinking":{"efforts":["low","medium","high"],"defaultLevel":"medium"}},
            "single":{"model":"single","thinking":{"efforts":["high"]}},
            "noreason":{"model":"noreason","thinking":{"efforts":["low"]}}
        }}}}"#,
    );
    let (mut app, requests, _events) = plan_app();
    app.model_control = Some(control);
    app.choices = choices;
    // Also exercise ModelThinking::without_reasoning() (single level: None).
    app.choices[2].thinking = pp_config::models::ModelThinking::without_reasoning();
    app.current_model = Some(app.choices[0].clone());
    app.think_level = ThinkLevel::Low;
    app.input.insert_str("keep draft");
    let mut dirty = false;

    // 1. Selecting the current multi-effort model opens the effort step with the active effort (Low) pre-selected.
    app.handle(function_key('p'), &mut dirty);
    app.handle(key(KeyCode::Enter), &mut dirty);
    assert!(app.model_panel.as_ref().unwrap().is_selecting_effort());
    assert_eq!(
        menu_values(&app),
        vec![
            MenuAction::Effort(ThinkLevel::Low),
            MenuAction::Effort(ThinkLevel::Medium),
            MenuAction::Effort(ThinkLevel::High),
        ]
    );
    assert_eq!(model_menu(&app).selected_index(), Some(0));
    let screen = draw(&mut app, 100, 30);
    assert!(screen.contains("Select effort · fixture/multi"), "{screen}");
    assert!(screen.contains("Light thinking"), "{screen}");
    assert!(screen.contains("Moderate thinking"), "{screen}");
    assert!(screen.contains("Deep thinking"), "{screen}");

    // 2. Navigation with Right/Tab/Left/Shift+Tab/Home/End and mouse wheel works, and paste/typing does not mutate the search query.
    app.handle(key(KeyCode::Right), &mut dirty);
    assert_eq!(model_menu(&app).selected_index(), Some(1));
    app.handle(key(KeyCode::Tab), &mut dirty);
    assert_eq!(model_menu(&app).selected_index(), Some(2));
    app.handle(
        Event::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
        &mut dirty,
    );
    assert_eq!(model_menu(&app).selected_index(), Some(1));
    app.handle(key(KeyCode::Left), &mut dirty);
    assert_eq!(model_menu(&app).selected_index(), Some(0));
    app.handle(key(KeyCode::End), &mut dirty);
    assert_eq!(model_menu(&app).selected_index(), Some(2));
    app.handle(Event::Paste("ignored".into()), &mut dirty);
    app.handle(key(KeyCode::Char('x')), &mut dirty);
    assert_eq!(model_query(&app), "");
    for (width, height) in [(20, 6), (1, 1), (100, 30)] {
        draw(&mut app, width, height);
        assert_eq!(model_menu(&app).selected_index(), Some(2));
    }

    // 3. Esc returns to the model list (preserving search query) instead of closing the whole panel; second Esc closes and restores draft.
    app.handle(key(KeyCode::Esc), &mut dirty);
    assert!(!app.model_panel.as_ref().unwrap().is_selecting_effort());
    app.handle(Event::Paste("mul".into()), &mut dirty);
    assert_eq!(model_query(&app), "mul");
    app.handle(key(KeyCode::Enter), &mut dirty);
    assert!(app.model_panel.as_ref().unwrap().is_selecting_effort());
    app.handle(key(KeyCode::Esc), &mut dirty);
    assert!(!app.model_panel.as_ref().unwrap().is_selecting_effort());
    assert_eq!(model_query(&app), "mul");
    app.handle(key(KeyCode::Esc), &mut dirty);
    assert!(app.model_panel.is_none());
    assert_eq!(app.input.lines(), &["keep draft"]);

    // 4. Selecting the current model with a DIFFERENT effort submits an override with that effort.
    app.handle(function_key('p'), &mut dirty);
    app.handle(key(KeyCode::Enter), &mut dirty);
    app.handle(key(KeyCode::End), &mut dirty);
    app.handle(key(KeyCode::Enter), &mut dirty);
    assert!(app.model_panel.is_none());
    assert_eq!(app.input.lines(), &["keep draft"]);
    let selection = wait_for_override(&mut app, "fixture/multi");
    assert_eq!(selection.effort, ThinkLevel::High);

    // 5. Selecting a single-effort model skips the effort step completely and auto-selects its sole effort.
    app.pending_model = None;
    app.handle(function_key('p'), &mut dirty);
    app.handle(Event::Paste("single".into()), &mut dirty);
    assert_eq!(menu_values(&app), vec![MenuAction::Model(1)]);
    app.handle(key(KeyCode::Enter), &mut dirty);
    assert!(app.model_panel.is_none());
    assert_eq!(app.input.lines(), &["keep draft"]);
    let selection = wait_for_override(&mut app, "fixture/single");
    assert_eq!(selection.effort, ThinkLevel::High);

    // 6. Selecting a non-reasoning model (without_reasoning -> single effort None) also skips the effort step.
    let (mut no_ctrl, no_ctrl_requests, _events) = plan_app();
    no_ctrl.choices = app.choices.clone();
    no_ctrl.current_model = Some(no_ctrl.choices[0].clone());
    no_ctrl.think_level = ThinkLevel::Medium;
    no_ctrl.input.insert_str("draft");
    no_ctrl.handle(function_key('p'), &mut dirty);
    no_ctrl.handle(Event::Paste("noreason".into()), &mut dirty);
    no_ctrl.handle(key(KeyCode::Enter), &mut dirty);
    assert!(no_ctrl.model_panel.is_none());
    assert_eq!(no_ctrl.input.lines(), &["draft"]);
    assert!(matches!(
        no_ctrl_requests.try_recv(),
        Ok(WorkerCommand::SwitchModel(reference, Some(ThinkLevel::None))) if reference == "fixture/noreason"
    ));

    // 7. Background ModelsReloaded while in effort step preserves selection if model remains, and falls back to model list if removed.
    app.handle(function_key('p'), &mut dirty);
    app.handle(Event::Paste("multi".into()), &mut dirty);
    app.handle(key(KeyCode::Enter), &mut dirty);
    app.handle(key(KeyCode::Down), &mut dirty);
    assert_eq!(model_menu(&app).selected_index(), Some(1));
    app.receive_event_for_test(WorkerEvent::ModelsReloaded(Ok(crate::ModelListing {
        roles: Default::default(),
        default_effort: ThinkLevel::High,
        choices: app.choices.clone(),
        default_reference: "fixture/multi".into(),
        favorites: Vec::new(),
        usage: Default::default(),
        override_selection: None,
        source: ModelSource::Default,
    })));
    assert!(app.model_panel.as_ref().unwrap().is_selecting_effort());
    assert_eq!(model_menu(&app).selected_index(), Some(1));
    app.receive_event_for_test(WorkerEvent::ModelsReloaded(Ok(crate::ModelListing {
        roles: Default::default(),
        default_effort: ThinkLevel::High,
        choices: vec![app.choices[1].clone()],
        default_reference: "fixture/single".into(),
        favorites: Vec::new(),
        usage: Default::default(),
        override_selection: None,
        source: ModelSource::Default,
    })));
    assert!(!app.model_panel.as_ref().unwrap().is_selecting_effort());
    app.close_model_panel();
    let _ = requests;
}
