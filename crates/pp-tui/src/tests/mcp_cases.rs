use super::*;

#[test]
fn mcp_suggestions_align_descriptions_and_keep_the_cursor_clear() {
    let mut app = app();
    app.state = State::Ready;
    app.handle(Event::Paste("/mcp ".into()), &mut false);
    let buffer = draw_buffer(&mut app, 55, 20);
    let row = |y| (0..55).map(|x| buffer[(x, y)].symbol()).collect::<String>();
    for (y, name) in [(13, "reconnect"), (14, "enable"), (15, "disable")] {
        let line = row(y);
        assert_eq!(line[..16].trim_end(), format!("    {name}"));
        assert!(!line[16..].starts_with(' '));
        assert_eq!(buffer[(4, y)].fg, transcript_style::muted());
        assert_eq!(buffer[(16, y)].fg, transcript_style::muted());
    }
    assert!(!row(12).contains("Usage:"));
    assert_eq!(
        row(17).trim_end(),
        "❯ /mcp  [reconnect|enable|disable <server>]"
    );
    assert_eq!(buffer[(2, 17)].fg, menu::selected());
    assert_eq!(buffer[(8, 17)].fg, transcript_style::muted());
    assert_eq!(app.input_text(), "/mcp ");

    app.handle(key(KeyCode::Down), &mut false);
    assert!(draw(&mut app, 55, 20).contains("❯ reconnect"));
    app.handle(key(KeyCode::Tab), &mut false);
    app.handle(key(KeyCode::Enter), &mut false);
    assert_eq!(app.input_text(), "/mcp reconnect ");
    assert!(draw(&mut app, 55, 20).contains("❯ /mcp reconnect  <server>"));

    for (prefix, name) in [("l", "list"), ("rel", "reload"), ("h", "help")] {
        app.clear_input();
        app.handle(Event::Paste(format!("/mcp {prefix}")), &mut false);
        assert_eq!(active_menu(&app).items()[0].label, name);
    }
}

#[test]
fn mcp_list_preserves_draft_and_viewport_and_subcommands_complete() {
    let mut app = app();
    app.state = State::Ready;
    app.input.insert_str("pending draft");
    app.conversation.append("You", "previous conversation");
    let view = pp_mcp::View {
        entries: vec![pp_mcp::EntryView {
            name: "context7".into(),
            source: "Claude Code".into(),
            path: "/fixture/.claude.json".into(),
            status: "connected",
            details: None,
        }],
        diagnostics: vec![],
    };
    app.mcp_panel = Some(crate::mcp::Panel::list(&view));
    app.mcp_view = view;
    assert!(app.needs_alternate());
    let text = draw(&mut app, 110, 25);
    assert!(text.contains("MCP servers"));
    assert!(text.contains("context7"));
    app.handle(key(KeyCode::Char('!')), &mut false);
    assert!(app.mcp_panel.is_some());
    app.handle(key(KeyCode::Enter), &mut false);
    assert!(draw(&mut app, 110, 25).contains("Reconnect"));
    app.handle(key(KeyCode::Esc), &mut false);
    assert!(draw(&mut app, 110, 25).contains("MCP servers"));
    app.handle(key(KeyCode::Esc), &mut false);
    assert!(app.mcp_panel.is_none());
    assert_eq!(app.input.lines(), ["pending draft!"]);
    app.input = editor();
    app.input.insert_str("/mcp rec");
    app.refresh_candidates(true);
    assert_eq!(app.menu.as_ref().unwrap().items()[0].label, "reconnect");
    let buffer = draw_buffer(&mut app, 110, 25);
    assert!(
        buffer
            .content
            .iter()
            .any(|cell| cell.fg == Color::Rgb(255, 190, 55))
    );
    app.apply_menu_action(MenuAction::McpSubcommand(3), false);
    assert_eq!(app.input.lines()[0], "/mcp reconnect ");
    assert_eq!(app.menu.as_ref().unwrap().items()[0].label, "context7");
    app.apply_menu_action(MenuAction::McpServer(0), false);
    assert_eq!(app.input.lines()[0], "/mcp reconnect context7");

    assert!(cursor_visible(&mut app, 110, 28));
    app.mcp_panel = Some(crate::mcp::Panel::help());
    assert_modal_ignores_noise_and_hides_cursor(&mut app);
}
