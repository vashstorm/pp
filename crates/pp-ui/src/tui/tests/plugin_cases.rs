use super::*;
use pp_config::plugins::PluginRegistry;
use pp_config::skills::InvocableSkill;
use pp_core::events::AgentEvent;

#[test]
fn plugin_panel_skill_completion_hot_reload_and_hook_status() {
    // 1. `/plugin list` opens the read-only plugin panel and Esc closes it cleanly.
    let mut app = app();
    let temp = tempfile::tempdir().unwrap();
    let plugin_src = temp.path().join("demo-plugin");
    std::fs::create_dir_all(plugin_src.join(".claude-plugin")).unwrap();
    std::fs::write(
        plugin_src.join(".claude-plugin/plugin.json"),
        r#"{"name":"demo-plug","version":"0.2.0","description":"Demo UI plugin"}"#,
    )
    .unwrap();
    let mut reg = PluginRegistry::from_dir(&temp.path().join("agent"));
    let token = pp_core::cancellation::CancellationToken::new();
    let staged = reg
        .prepare_install(plugin_src.to_str().unwrap(), &token)
        .unwrap();
    reg.commit_install(staged, &token).unwrap();
    app.plugins = reg.clone().shared();

    app.input.insert_str("/plugin list");
    app.submit(PendingKind::Steering);
    assert!(app.plugin_panel.is_some());
    assert!(app.needs_alternate());
    let panel_screen = draw(&mut app, 100, 30);
    assert!(
        panel_screen.contains("Installed Plugins") && panel_screen.contains("demo-plug"),
        "{panel_screen}"
    );
    let mut dirty = false;
    app.handle(key(KeyCode::Esc), &mut dirty);
    assert!(app.plugin_panel.is_none());

    // 2. WorkerEvent::PluginManaged refreshes invocable_skills and slash completion includes skills
    //    while built-ins still shadow conflicting skill names.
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
        file_commands: None,
        mcp_view: None,
        show_panel: false,
    });
    assert!(matches!(app.state, State::Ready));
    assert_eq!(app.invocable_skills.len(), 2);

    app.insert_input("/pol".into());
    app.refresh_candidates(true);
    let menu = app.menu.as_ref().expect("slash completion menu open");
    assert!(
        menu.items().iter().any(|item| {
            item.label == "/polish"
                && item.description.contains("<target>")
                && item.description.contains("[plugin:demo-plug]")
        }),
        "polish skill missing from menu"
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

    // 3. HookStatus updates live activity phase during an active run cleanly.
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
