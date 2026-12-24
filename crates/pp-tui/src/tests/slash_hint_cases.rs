use super::*;
use pp_config::{
    config::HookEvent,
    plugins::PluginRegistry,
    skills::{InvocableSkill, SkillSource},
};
use pp_runtime::agent::{HookEntry, HookEventGroup, HookListing, NativeHook};

#[test]
fn command_menu_displays_argument_hints_and_expands_required_arg_commands_on_enter() {
    let (mut app, requests, _events) = plan_app();
    app.state = State::Ready;
    app.file_commands.entries.push(commands::FileCommand {
        name: "/deploy".into(),
        description: "Deploy target".into(),
        argument_hint: Some("<env>".into()),
        content: "Deploy $1".into(),
        plugin_name: None,
        plugin_root: None,
    });
    app.file_commands.entries.push(commands::FileCommand {
        name: "/review".into(),
        description: "Review source".into(),
        argument_hint: None,
        content: "Review $1".into(),
        plugin_name: None,
        plugin_root: None,
    });
    app.invocable_skills.push(InvocableSkill {
        name: "polish".into(),
        description: "Polish UI".into(),
        uri: "skill://polish".into(),
        base_dir: std::path::PathBuf::from("/tmp"),
        argument_hint: Some("<target>".into()),
        plugin_name: None,
        plugin_root: None,
    });

    // Main `/` menu attaches parameter hints only to commands that accept arguments.
    app.input.insert_str("/");
    app.refresh_candidates(true);
    let menu = active_menu(&app);
    let hint_for = |label: &str| {
        let idx = menu
            .items()
            .iter()
            .position(|item| item.label == label)
            .unwrap_or_else(|| panic!("missing command {label}"));
        menu.label_hints().get(idx).and_then(Option::as_deref)
    };
    for (label, expected) in [
        ("/btw", Some("<question>")),
        ("/compact", Some("[focus]")),
        ("/dump", Some("<all|result>")),
        ("/rename", Some("[name]")),
        ("/simplify", Some("[focus]")),
        ("/permissions", Some("[mode|rule]")),
        ("/hooks", Some("[list|enable|disable]")),
        ("/skills", Some("[enable|disable|sources]")),
        ("/stats", Some("[options]")),
        ("/plan", Some("[view|prompt]")),
        ("/deploy", Some("<env>")),
        ("/review", Some("<arg1>")),
        ("/polish", Some("<target>")),
        ("/help", Some("[command]")),
        ("/new (clear)", None),
        ("/quit (exit)", None),
    ] {
        assert_eq!(hint_for(label), expected, "{label}");
    }

    // Pressing Enter on required-argument commands inserts a trailing space and opens hints
    // instead of immediately failing with a usage error.
    let mut dirty = false;
    app.clear_input();
    app.insert_input("/btw".into());
    app.refresh_candidates(true);
    app.handle(key(KeyCode::Enter), &mut dirty);
    assert_eq!(app.input_text(), "/btw ");
    assert!(requests.try_recv().is_err());
    assert!(app.btw_panel.is_none());
    let btw_screen = draw(&mut app, 100, 20);
    assert!(btw_screen.contains("❯ /btw <question>"), "{btw_screen}");

    app.clear_input();
    app.insert_input("/dum".into());
    app.refresh_candidates(true);
    app.handle(key(KeyCode::Enter), &mut dirty);
    assert_eq!(app.input_text(), "/dump ");
    assert!(requests.try_recv().is_err());
    assert_eq!(
        menu_values(&app),
        vec![
            MenuAction::DumpMode(pp_runtime::agent::DumpMode::All),
            MenuAction::DumpMode(pp_runtime::agent::DumpMode::Result),
        ]
    );
}

#[test]
fn slash_argument_completions_cover_permissions_hooks_skills_plugins_stats_and_plan() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = app();
    app.state = State::Ready;
    app.invocable_skills.push(InvocableSkill {
        name: "rust-audit".into(),
        description: "Audit Rust crate".into(),
        uri: "skill://rust-audit".into(),
        base_dir: temp.path().to_path_buf(),
        argument_hint: Some("<crate>".into()),
        plugin_name: None,
        plugin_root: None,
    });
    app.hook_listing = Ok(HookListing {
        enabled: true,
        groups: vec![HookEventGroup {
            event: HookEvent::PreToolUse,
            entries: vec![
                HookEntry {
                    matcher: "*".into(),
                    command: "echo disabled-hook".into(),
                    args: None,
                    enabled: false,
                    plugin_name: None,
                    native: Some(NativeHook {
                        id: "h1".into(),
                        project: true,
                    }),
                },
                HookEntry {
                    matcher: "bash".into(),
                    command: "echo enabled-hook".into(),
                    args: None,
                    enabled: true,
                    plugin_name: None,
                    native: Some(NativeHook {
                        id: "h2".into(),
                        project: false,
                    }),
                },
            ],
        }],
    });
    {
        let mkt_dir = temp.path().join("official-mkt");
        std::fs::create_dir_all(mkt_dir.join(".claude-plugin")).unwrap();
        std::fs::write(
            mkt_dir.join(".claude-plugin/marketplace.json"),
            r#"{"name":"official","plugins":[]}"#,
        )
        .unwrap();
        let token = pp_core::cancellation::CancellationToken::new();
        let mut reg = PluginRegistry::from_dir(&temp.path().join("plugins"));
        reg.marketplace_add(mkt_dir.to_str().unwrap(), &token)
            .unwrap();
        *app.plugins.lock().unwrap() = reg;
    }

    let mut dirty = false;

    // 1. `/permissions ` includes both modes and rule subcommands; `allow` -> `--prefix` keeps trailing space.
    app.insert_input("/permissions ".into());
    app.refresh_candidates(true);
    let perm_labels: Vec<&str> = active_menu(&app)
        .items()
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    for expected in ["rules", "allow", "prompt", "deny", "revoke"] {
        assert!(perm_labels.contains(&expected), "{perm_labels:?}");
    }
    app.clear_input();
    app.insert_input("/permissions all".into());
    app.refresh_candidates(true);
    app.handle(key(KeyCode::Enter), &mut dirty);
    assert_eq!(app.input_text(), "/permissions allow ");
    assert_eq!(menu_values(&app), vec![MenuAction::PermissionPrefixFlag]);
    app.handle(key(KeyCode::Tab), &mut dirty);
    assert_eq!(app.input_text(), "/permissions allow --prefix ");

    // 2. `/hooks ` completes subcommands and filters native hook IDs by action.
    app.clear_input();
    app.insert_input("/hooks ".into());
    app.refresh_candidates(true);
    let hook_subs: Vec<&str> = active_menu(&app)
        .items()
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(hook_subs, vec!["list", "enable", "disable"]);

    app.clear_input();
    app.insert_input("/hooks enable ".into());
    app.refresh_candidates(true);
    assert_eq!(menu_values(&app), vec![MenuAction::HookNumber(1)]);
    app.clear_input();
    app.insert_input("/hooks disable ".into());
    app.refresh_candidates(true);
    assert_eq!(menu_values(&app), vec![MenuAction::HookNumber(2)]);

    // 3. `/skills ` completes subcommands, nested sources, and skill names.
    app.clear_input();
    app.insert_input("/skills ".into());
    app.refresh_candidates(true);
    let skill_subs: Vec<&str> = active_menu(&app)
        .items()
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(skill_subs, vec!["enable", "disable", "sources"]);

    app.clear_input();
    app.insert_input("/skills sources enable ".into());
    app.refresh_candidates(true);
    assert_eq!(
        menu_values(&app),
        vec![
            MenuAction::SkillSource(SkillSource::Claude),
            MenuAction::SkillSource(SkillSource::Codex),
        ]
    );
    app.clear_input();
    app.insert_input("/skills enable ".into());
    app.refresh_candidates(true);
    assert_eq!(menu_values(&app), vec![MenuAction::SkillTarget(0)]);

    // 4. `/plugins marketplace ` completes nested subcommands, marketplace names, and on/off.
    app.clear_input();
    app.insert_input("/plugins marketplace ".into());
    app.refresh_candidates(true);
    let mkt_subs: Vec<&str> = active_menu(&app)
        .items()
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(
        mkt_subs,
        vec!["add", "list", "update", "auto-update", "remove"]
    );
    app.clear_input();
    app.insert_input("/plugins marketplace auto-update ".into());
    app.refresh_candidates(true);
    assert_eq!(
        menu_values(&app),
        vec![MenuAction::PluginMarketplaceName(0)]
    );
    app.handle(key(KeyCode::Enter), &mut dirty);
    assert_eq!(
        app.input_text(),
        "/plugins marketplace auto-update official "
    );
    assert_eq!(
        menu_values(&app),
        vec![
            MenuAction::PluginAutoUpdateFlag(true),
            MenuAction::PluginAutoUpdateFlag(false),
        ]
    );

    // 5. `/stats ` completes unused options and prompts for value after `--host` / `--port`.
    app.clear_input();
    app.insert_input("/stats ".into());
    app.refresh_candidates(true);
    let stats_flags: Vec<&str> = active_menu(&app)
        .items()
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(stats_flags, vec!["--host", "--port", "--no-open"]);
    app.handle(key(KeyCode::Enter), &mut dirty);
    assert_eq!(app.input_text(), "/stats --host ");
    assert!(app.menu.is_none());
    app.insert_input("127.0.0.1 ".into());
    app.refresh_candidates(true);
    let remaining_flags: Vec<&str> = active_menu(&app)
        .items()
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(remaining_flags, vec!["--port", "--no-open"]);

    // 6. `/plan ` suggests `view`, while free-text prompts still fall back to `@` file completion.
    app.clear_input();
    app.insert_input("/plan ".into());
    app.refresh_candidates(true);
    assert_eq!(menu_values(&app), vec![MenuAction::PlanSubcommand(0)]);

    app.clear_input();
    app.insert_input("/plan inspect @src".into());
    app.refresh_candidates(true);
    assert!(app.file_query.is_some());
    app.file_paths = vec!["src/main.rs".into()];
    app.refresh_file_menu(true);
    assert_eq!(menu_values(&app), vec![MenuAction::File(0)]);
}

#[test]
fn inline_ghost_placeholder_and_border_usage_track_argument_slots() {
    let mut app = app();
    app.state = State::Ready;
    app.file_commands.entries.push(commands::FileCommand {
        name: "/review".into(),
        description: "Review source".into(),
        argument_hint: None,
        content: "Review $1".into(),
        plugin_name: None,
        plugin_root: None,
    });
    app.invocable_skills.push(InvocableSkill {
        name: "polish".into(),
        description: "Polish UI".into(),
        uri: "skill://polish".into(),
        base_dir: std::path::PathBuf::from("/tmp"),
        argument_hint: Some("<target>".into()),
        plugin_name: None,
        plugin_root: None,
    });

    for (draft, expected_placeholder, expected_usage) in [
        ("/btw ", "<question>", "/btw <question>"),
        ("/btw what port", "", "/btw <question>"),
        ("/compact ", "[focus]", "/compact [focus]"),
        ("/rename ", "[name]", "/rename [name]"),
        ("/simplify ", "[focus]", "/simplify [focus]"),
        (
            "/permissions allow ",
            "[--prefix] <cmd...>",
            "/permissions allow [--prefix] <cmd...>",
        ),
        (
            "/permissions allow --prefix ",
            "<cmd...>",
            "/permissions allow --prefix <cmd...>",
        ),
        (
            "/permissions revoke ",
            "<index|rule>",
            "/permissions revoke <index|rule>",
        ),
        (
            "/stats --port ",
            "<PORT>",
            "/stats [--host IP] [--port PORT] [--no-open]",
        ),
        (
            "/stats --host 127.0.0.1 ",
            "[--port PORT] [--no-open]",
            "/stats [--host IP] [--port PORT] [--no-open]",
        ),
        (
            "/themes nerd ",
            "[THEME] [TOOL_STYLE]",
            "/themes [nerd|unicode|ascii] [THEME] [TOOL_STYLE]",
        ),
        ("/review ", "<arg1>", "/review <arg1>"),
        ("/polish ", "<target>", "/polish <target>"),
    ] {
        app.clear_input();
        app.insert_input(draft.into());
        app.refresh_candidates(true);
        let hint = app
            .slash_argument_hint()
            .unwrap_or_else(|| panic!("expected hint for {draft:?}"));
        assert_eq!(hint.placeholder, expected_placeholder, "{draft:?}");
        assert_eq!(hint.usage, expected_usage, "{draft:?}");
    }

    // Inline ghost text renders in muted style at the caret without shifting the cursor position.
    app.clear_input();
    app.insert_input("/btw ".into());
    app.refresh_candidates(true);
    let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
    terminal
        .draw(|frame| app.draw(frame, &StatusContext::default()))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let input_row = 17;
    let caret = terminal.backend().cursor_position();
    assert_eq!(caret, (7, input_row).into());
    let row_text: String = (0..100).map(|x| buffer[(x, input_row)].symbol()).collect();
    assert!(row_text.contains("❯ /btw <question>"), "{row_text}");
    assert_eq!(buffer[(7, input_row)].symbol(), "<");
    assert_eq!(buffer[(7, input_row)].fg, transcript_style::muted());

    // Once the user starts typing, the ghost placeholder clears while the top border keeps usage.
    app.insert_input("why".into());
    app.refresh_candidates(true);
    let screen = draw(&mut app, 100, 20);
    let lines: Vec<&str> = screen.lines().collect();
    let row_idx = usize::from(input_row);
    assert_eq!(lines[row_idx].trim_end(), "❯ /btw why");
    assert!(
        lines[row_idx - 1].contains("/btw <question>"),
        "{}",
        lines[row_idx - 1]
    );

    // Moving the cursor away from the end suppresses inline ghost text.
    app.clear_input();
    app.insert_input("/btw ".into());
    app.input.move_cursor(ratatui_textarea::CursorMove::Back);
    let mid_screen = draw(&mut app, 100, 20);
    let mid_lines: Vec<&str> = mid_screen.lines().collect();
    assert_eq!(mid_lines[row_idx].trim_end(), "❯ /btw");
}

#[test]
fn help_argument_completion_and_inline_hint_cover_commands_and_skills() {
    let mut app = super::app();
    app.clear_input();
    app.insert_input("/help ".into());
    app.refresh_candidates(true);
    let hint = app.slash_argument_hint().expect("help argument hint");
    assert_eq!(hint.placeholder, "[command]");
    assert_eq!(hint.usage, "/help [command]");
    assert!(
        app.menu
            .as_ref()
            .is_some_and(|menu| menu.items().iter().any(|item| item.label == "doctor")),
        "expected /help completion to include doctor"
    );

    app.insert_input("mod".into());
    app.refresh_candidates(true);
    assert!(
        app.menu
            .as_ref()
            .is_some_and(|menu| menu.items().iter().any(|item| item.label == "model")),
        "expected /help mod completion to include model"
    );
}
