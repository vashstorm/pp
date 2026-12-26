use super::*;
use pp_mcp::{ParameterView, ServerDetails};
use ratatui::{Terminal, backend::TestBackend};

fn server(name: &str, source: &str) -> EntryView {
    let tools = ["find", "query"].map(|tool| {
        Arc::new(ToolView {
            name: tool.into(),
            full_name: format!("mcp__{name}__{tool}"),
            behavior: vec!["read-only", "open-world"],
            description: "Search documentation. ".repeat(14),
            parameters: vec![ParameterView {
                name: "term".into(),
                required: true,
                kind: "string".into(),
                description: "Search term".into(),
            }],
            ..Default::default()
        })
    });
    EntryView {
        name: name.into(),
        source: source.into(),
        path: "mcp.json".into(),
        status: "connected",
        details: Some(Arc::new(ServerDetails {
            protocol: "2025-06-18".into(),
            resources: true,
            prompts: false,
            tools: tools.into(),
        })),
    }
}

fn draw(panel: &mut Panel, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| panel.draw(f, f.area())).unwrap();
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn press(panel: &mut Panel, code: KeyCode) -> Action {
    let event = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
    assert!(panel.captures(&event));
    panel.handle(&event)
}

#[test]
fn plugin_tools_scroll_and_return_to_the_filtered_server() {
    let mut panel = Panel::list(&View {
        entries: vec![server("local", "pp"), server("docs", "plugin:reference")],
        diagnostics: vec![],
    });
    let list = draw(&mut panel, 80, 20);
    assert!(list.contains("Plugin MCPs") && list.contains("plugin:reference:docs"));
    press(&mut panel, KeyCode::Char('/'));
    panel.handle(&Event::Paste("reference".into()));
    press(&mut panel, KeyCode::Enter);
    assert!(matches!(
        press(&mut panel, KeyCode::Char(' ')),
        Action::None
    ));
    press(&mut panel, KeyCode::Enter);
    let server = draw(&mut panel, 80, 20);
    assert!(server.contains("2 tools · resources") && !server.contains("Disable"));
    press(&mut panel, KeyCode::Enter);
    assert!(draw(&mut panel, 80, 14).contains("read-only · open-world"));
    press(&mut panel, KeyCode::Down);
    press(&mut panel, KeyCode::Enter);
    let top = draw(&mut panel, 38, 10);
    assert!(top.contains("mcp__docs__query") && !top.contains("Search term"));
    press(&mut panel, KeyCode::End);
    assert!(draw(&mut panel, 38, 10).contains("term (required): string"));
    press(&mut panel, KeyCode::Esc);
    press(&mut panel, KeyCode::Enter);
    assert!(draw(&mut panel, 80, 20).contains("mcp__docs__query"));
    for _ in 0..3 {
        press(&mut panel, KeyCode::Esc);
    }
    let list = draw(&mut panel, 80, 20);
    assert!(list.contains("1 of 2") && !list.contains("local"));
    press(&mut panel, KeyCode::Esc);
    assert!(draw(&mut panel, 80, 20).contains("local"));
    assert!(matches!(press(&mut panel, KeyCode::Esc), Action::Close));
}

#[test]
fn updates_follow_tool_identity_and_drop_missing_details() {
    let mut view = View {
        entries: vec![server("docs", "pp")],
        diagnostics: vec![],
    };
    let mut panel = Panel::list(&view);
    for _ in 0..3 {
        press(&mut panel, KeyCode::Enter);
    }
    Arc::make_mut(view.entries[0].details.as_mut().unwrap())
        .tools
        .reverse();
    panel.update_view(&view);
    assert!(draw(&mut panel, 80, 16).contains("mcp__docs__find"));
    Arc::make_mut(view.entries[0].details.as_mut().unwrap())
        .tools
        .pop();
    panel.update_view(&view);
    assert!(draw(&mut panel, 80, 16).contains("Tools for docs"));
    view.entries[0].details = None;
    view.entries[0].status = "failed (connection closed)";
    panel.update_view(&view);
    let text = draw(&mut panel, 80, 16);
    assert!(text.contains("failed") && !text.contains("View tools"));
    assert!(
        matches!(press(&mut panel, KeyCode::Enter), Action::Reconnect { name } if name == "docs")
    );
    press(&mut panel, KeyCode::Down);
    assert!(matches!(
        press(&mut panel, KeyCode::Enter),
        Action::Toggle { enabled: false, .. }
    ));
    view.entries[0].status = "disabled";
    panel.update_view(&view);
    assert!(matches!(
        press(&mut panel, KeyCode::Enter),
        Action::Toggle { enabled: true, .. }
    ));
    panel.update_view(&View::default());
    assert!(draw(&mut panel, 80, 16).contains("No MCP servers configured"));
}

#[test]
fn browser_pages_stay_bottom_aligned_after_resize() {
    let mut panel = Panel::list(&View {
        entries: vec![server("docs", "pp")],
        diagnostics: vec![],
    });
    for title in ["MCP servers", "docs", "Tools for docs", "find"] {
        let compact = draw(&mut panel, 80, 24);
        let tall = draw(&mut panel, 80, 34);
        assert!(tall.lines().take(10).all(|line| line.trim().is_empty()));
        assert!(tall.ends_with(&compact));
        assert_eq!(
            compact
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap()
                .trim(),
            title
        );
        assert!(compact.lines().last().unwrap().contains("Esc"));
        press(&mut panel, KeyCode::Enter);
    }
}
