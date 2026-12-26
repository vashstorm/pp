use super::*;
use pp_config::plugins::PluginRegistry;
use pp_config::skills::{InvocableSkill, Skill, Skills};
use pp_core::events::AgentEvent;

#[test]
fn plugin_panel_skill_completion_hot_reload_and_hook_status() {
    // 1. `/plugins list` dispatches a worker reload when idle so externally installed plugins appear in the panel,
    //    Space toggles enable/disable via worker, and Esc closes cleanly.
    let (mut app, requests, _events) = plan_app();
    let temp = tempfile::tempdir().unwrap();
    let plugin_src = temp.path().join("demo-plugin");
    std::fs::create_dir_all(plugin_src.join(".claude-plugin")).unwrap();
    std::fs::create_dir_all(plugin_src.join("commands")).unwrap();
    std::fs::write(
        plugin_src.join(".claude-plugin/plugin.json"),
        r#"{"name":"demo-plug","version":"0.2.0","description":"Demo UI plugin"}"#,
    )
    .unwrap();
    std::fs::write(
        plugin_src.join("commands/audit.md"),
        "---\ndescription: Audit UI\n---\nAudit",
    )
    .unwrap();
    let mut reg = PluginRegistry::from_dir(&temp.path().join("plugins"));
    let token = pp_core::cancellation::CancellationToken::new();
    let staged = reg
        .prepare_install(plugin_src.to_str().unwrap(), &token)
        .unwrap();
    reg.commit_install(staged, &token).unwrap();
    // Simulate a stale startup registry before `/plugins list` reloads it via worker.
    app.plugins = PluginRegistry::from_dir(&temp.path().join("empty-plugins")).shared();

    app.input.insert_str("/plugins list");
    app.submit(PendingKind::Steering);
    assert!(matches!(app.state, State::ManagingPlugins));
    assert!(matches!(
        requests.try_recv().unwrap(),
        WorkerCommand::Plugin {
            command: crate::commands::PluginCommand::List,
            keep_panel: false,
            ..
        }
    ));
    app.plugins = reg.clone().shared();
    app.receive_event_for_test(WorkerEvent::PluginManaged {
        result: Ok(crate::plugin_cli::format_registry_list(&reg)),
        registry: reg.clone(),
        invocable_skills: None,
        file_commands: None,
        mcp_view: None,
        hook_listing: None,
        show_panel: true,
        keep_panel: false,
    });
    assert!(matches!(app.state, State::Ready));
    assert!(app.plugin_panel.is_some());
    assert!(app.needs_alternate());
    assert_modal_ignores_noise_and_hides_cursor(&mut app);
    let panel_screen = draw(&mut app, 100, 30);
    assert!(
        panel_screen.contains("Discover")
            && panel_screen.contains("Installed")
            && panel_screen.contains("Marketplaces")
            && panel_screen.contains("Errors"),
        "{panel_screen}"
    );
    let mut dirty = false;
    // Switch to Installed tab, inspect details, then toggle with Space.
    app.handle(key(KeyCode::Tab), &mut dirty);
    let installed_screen = draw(&mut app, 100, 30);
    assert!(
        installed_screen.contains("1/1 enabled")
            && installed_screen.contains("demo-plug")
            && installed_screen.contains("1 cmd"),
        "{installed_screen}"
    );
    app.handle(key(KeyCode::Enter), &mut dirty);
    let detail_screen = draw(&mut app, 100, 30);
    assert!(
        detail_screen.contains("Commands: /audit"),
        "{detail_screen}"
    );
    app.handle(key(KeyCode::Esc), &mut dirty);

    app.handle(key(KeyCode::Char(' ')), &mut dirty);
    assert!(matches!(
        requests.try_recv().unwrap(),
        WorkerCommand::Plugin {
            command: crate::commands::PluginCommand::Disable(ref name),
            keep_panel: true,
            ..
        } if name == "demo-plug"
    ));

    // Keeping panel open while PluginManaged arrives updates panel snapshot cleanly.
    reg.set_enabled("demo-plug", false, &token).unwrap();
    app.receive_event_for_test(WorkerEvent::PluginManaged {
        result: Ok("Disabled plugin `demo-plug`.".into()),
        registry: reg.clone(),
        invocable_skills: Some(Vec::new()),
        file_commands: Some(commands::FileCommands::default()),
        mcp_view: None,
        hook_listing: None,
        show_panel: false,
        keep_panel: true,
    });
    assert!(app.plugin_panel.is_some());
    let disabled_screen = draw(&mut app, 100, 30);
    assert!(disabled_screen.contains("0/1 enabled"), "{disabled_screen}");

    app.handle(key(KeyCode::Esc), &mut dirty);
    assert!(app.plugin_panel.is_none());

    // While a task is running, `/plugins` still opens immediately with the current snapshot.
    app.state = State::Running;
    app.input.insert_str("/plugins");
    app.submit(PendingKind::Steering);
    assert!(app.plugin_panel.is_some());
    assert!(requests.try_recv().is_err());
    app.handle(key(KeyCode::Esc), &mut dirty);
    assert!(app.plugin_panel.is_none());
    app.state = State::Ready;

    // 2. WorkerEvent::PluginManaged refreshes invocable_skills and slash completion includes skills + file commands with plugin labels.
    reg.set_enabled("demo-plug", true, &token).unwrap();
    app.state = State::ManagingPlugins;
    app.receive_event_for_test(WorkerEvent::PluginManaged {
        result: Ok("Reloaded".into()),
        registry: reg,
        invocable_skills: Some(vec![
            InvocableSkill {
                name: "help".into(),
                description: "Shadowed skill".into(),
                uri: "skill://help".into(),
                base_dir: temp.path().to_path_buf(),
                argument_hint: None,
                plugin_name: Some("demo-plug".into()),
                plugin_root: None,
            },
            InvocableSkill {
                name: "polish".into(),
                description: "Fix visual details".into(),
                uri: "skill://polish".into(),
                base_dir: temp.path().to_path_buf(),
                argument_hint: Some("<target>".into()),
                plugin_name: Some("demo-plug".into()),
                plugin_root: None,
            },
        ]),
        file_commands: Some(commands::FileCommands {
            entries: vec![commands::FileCommand {
                name: "/audit".into(),
                description: "Audit UI".into(),
                argument_hint: None,
                content: "Audit".into(),
                plugin_name: Some("demo-plug".into()),
                plugin_root: None,
            }],
            diagnostics: Vec::new(),
        }),
        mcp_view: None,
        hook_listing: None,
        show_panel: false,
        keep_panel: false,
    });
    assert!(matches!(app.state, State::Ready));
    assert_eq!(app.invocable_skills.len(), 2);

    app.insert_input("/pol".into());
    app.refresh_candidates(true);
    let menu = app.menu.as_ref().expect("slash completion menu open");
    let polish_idx = menu
        .items()
        .iter()
        .position(|item| item.label == "/polish" && item.description.contains("[plugin:demo-plug]"))
        .expect("polish skill missing from menu");
    assert_eq!(menu.label_hints()[polish_idx].as_deref(), Some("<target>"));
    let menu_screen = draw(&mut app, 100, 20);
    assert!(menu_screen.contains("/polish <target>"), "{menu_screen}");

    app.clear_input();
    app.insert_input("/aud".into());
    app.refresh_candidates(true);
    let cmd_menu = app.menu.as_ref().expect("file command completion open");
    assert!(
        cmd_menu.items().iter().any(|item| {
            item.label == "/audit" && item.description.contains("[plugin:demo-plug]")
        }),
        "plugin command label missing from menu"
    );

    // `/plugins disable ` completes enabled plugin names.
    app.clear_input();
    app.insert_input("/plugins disable ".into());
    app.refresh_candidates(true);
    let plugin_menu = app.menu.as_ref().expect("plugin name completion open");
    assert!(
        plugin_menu
            .items()
            .iter()
            .any(|item| item.label == "demo-plug"),
        "demo-plug missing from `/plugins disable ` completion"
    );

    // Shadowed `/help` skill must not add a duplicate `/help` completion item.
    app.clear_input();
    app.insert_input("/hel".into());
    app.refresh_candidates(true);
    let help_count = app
        .menu
        .as_ref()
        .unwrap()
        .items()
        .iter()
        .filter(|item| item.label == "/help")
        .count();
    assert_eq!(help_count, 1);

    // Selecting SkillCommand item fills `/polish` in the editor cleanly.
    app.clear_input();
    app.insert_input("/pol".into());
    app.refresh_candidates(true);
    app.apply_menu_action(MenuAction::SkillCommand(1), false);
    assert_eq!(app.input.lines(), &["/polish"]);

    // 3. The skills list qualifies plugin names, and Enter opens the full description.
    let mut skills_snapshot = Skills::default();
    skills_snapshot.entries.push(Skill {
        name: "polish".into(),
        description: "Fix visual details".into(),
        path: temp.path().join("SKILL.md"),
        enabled: true,
        user_invocable: true,
        argument_hint: None,
        plugin_name: Some("demo-plug".into()),
        plugin_root: None,
    });
    let mut skill_panel = crate::skills::Panel::new(skills_snapshot);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 16)).unwrap();
    term.draw(|f| skill_panel.draw(f, f.area())).unwrap();
    let screen = |term: &ratatui::Terminal<ratatui::backend::TestBackend>| {
        term.backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>()
    };
    let skill_text = screen(&term);
    assert!(skill_text.contains("demo-plug:polish"), "{skill_text}");
    assert!(!skill_text.contains("Fix visual details"), "{skill_text}");
    skill_panel.handle(key(KeyCode::Enter));
    term.draw(|f| skill_panel.draw(f, f.area())).unwrap();
    let detail = screen(&term);
    assert!(detail.contains("Fix visual details"), "{detail}");
    assert!(detail.contains("Plugin: demo-plug"), "{detail}");

    let mut mcp_panel = crate::mcp::Panel::list(&pp_mcp::View {
        entries: vec![pp_mcp::EntryView {
            name: "demo-srv".into(),
            source: "plugin:demo-plug".into(),
            path: temp.path().join(".mcp.json"),
            status: "disabled",
            details: None,
        }],
        diagnostics: Vec::new(),
    });
    term.draw(|f| mcp_panel.draw(f, f.area())).unwrap();
    let mcp_text: String = term
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(mcp_text.contains("[plugin:demo-plug]"), "{mcp_text}");

    // 4. HookStatus updates live activity phase during an active run cleanly.
    app.clear_input();
    app.menu = None;
    app.show_welcome = false;
    app.state = State::Running;
    app.conversation
        .begin_recorded_run("Working", None, 0, Instant::now());
    app.receive_event_for_test(WorkerEvent::Progress(AgentEvent::HookStatus {
        event: "SessionStart".into(),
        message: Some("Loading demo plugin".into()),
    }));
    let status_screen = draw(&mut app, 100, 30);
    assert!(
        status_screen.contains("Loading demo plugin"),
        "{status_screen}"
    );
    app.receive_event_for_test(WorkerEvent::Progress(AgentEvent::HookStatus {
        event: "SessionStart".into(),
        message: None,
    }));
}
