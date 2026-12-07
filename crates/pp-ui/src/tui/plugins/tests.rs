use super::*;
use crate::tui::worker_bridge::PreparedPluginItem;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use pp_config::plugins::{PluginInstallSummary, PluginRegistry};
use pp_core::cancellation::CancellationToken;
use std::fs;

fn draw_panel(panel: &mut Panel, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| panel.draw(frame, frame.area()))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect()
}

fn press(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn ctrl(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::CONTROL))
}

#[test]
fn four_tabs_discover_search_filter_multiselect_and_confirm_install() {
    let dir = tempfile::tempdir().unwrap();
    let mkt_a = dir.path().join("mkt-a");
    let mkt_b = dir.path().join("mkt-b");
    for (mkt, name, desc, count) in [
        (
            &mkt_a,
            "code-review",
            "Automated code review for PRs",
            482_500u64,
        ),
        (
            &mkt_b,
            "figma",
            "Figma design platform integration",
            193_700u64,
        ),
    ] {
        let plug = mkt.join("plugin");
        fs::create_dir_all(mkt.join(".claude-plugin")).unwrap();
        fs::create_dir_all(plug.join(".claude-plugin")).unwrap();
        fs::write(
            mkt.join(".claude-plugin/marketplace.json"),
            serde_json::json!({
                "name": mkt.file_name().unwrap().to_str().unwrap(),
                "plugins": [{
                    "name": name,
                    "version": "1.0.0",
                    "description": desc,
                    "installCount": count,
                    "source": "./plugin"
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            plug.join(".claude-plugin/plugin.json"),
            serde_json::json!({"name": name, "version": "1.0.0", "description": desc}).to_string(),
        )
        .unwrap();
    }

    let token = CancellationToken::new();
    let mut registry = PluginRegistry::from_dir(&dir.path().join(".pp/plugins"));
    registry
        .marketplace_add(mkt_a.to_str().unwrap(), &token)
        .unwrap();
    registry
        .marketplace_add(mkt_b.to_str().unwrap(), &token)
        .unwrap();

    let mut panel = Panel::list(&registry);
    assert!(!panel.allows_input());

    let screen = draw_panel(&mut panel, 110, 24);
    assert!(
        screen.contains("Discover")
            && screen.contains("Installed")
            && screen.contains("Marketplaces")
            && screen.contains("Errors"),
        "{screen}"
    );
    assert!(screen.contains("All 2"), "{screen}");
    assert!(screen.contains("mkt-a 1"), "{screen}");
    assert!(screen.contains("mkt-b 1"), "{screen}");
    assert!(
        screen.contains("ctrl+s to filter by marketplace"),
        "{screen}"
    );
    assert!(screen.contains("482.5K installs"), "{screen}");
    assert!(screen.contains("193.7K installs"), "{screen}");

    // Ctrl+S cycles marketplace filter to `mkt-a`, then `mkt-b`, then `All`.
    panel.handle(&ctrl(KeyCode::Char('s')));
    let filtered = draw_panel(&mut panel, 110, 24);
    assert!(filtered.contains("code-review"), "{filtered}");
    assert!(!filtered.contains("figma"), "{filtered}");
    panel.handle(&ctrl(KeyCode::Char('s')));
    panel.handle(&ctrl(KeyCode::Char('s')));

    // Search filters by description/name and clears with Esc.
    panel.handle(&press(KeyCode::Char('/')));
    panel.handle(&press(KeyCode::Char('f')));
    panel.handle(&press(KeyCode::Char('i')));
    panel.handle(&press(KeyCode::Char('g')));
    let searched = draw_panel(&mut panel, 110, 24);
    assert!(
        searched.contains("figma") && !searched.contains("code-review"),
        "{searched}"
    );
    panel.handle(&press(KeyCode::Esc));
    assert!(draw_panel(&mut panel, 110, 24).contains("code-review"));

    // Multi-select with Space, then press `i` -> PrepareInstall.
    panel.handle(&press(KeyCode::Char(' ')));
    panel.handle(&press(KeyCode::Down));
    panel.handle(&press(KeyCode::Char(' ')));
    let multi_screen = draw_panel(&mut panel, 110, 24);
    assert!(multi_screen.contains("2 selected"), "{multi_screen}");
    assert!(matches!(
        panel.handle(&press(KeyCode::Char('i'))),
        Action::PrepareInstall { ref targets }
            if targets == &vec!["code-review@mkt-a".to_owned(), "figma@mkt-b".to_owned()]
    ));

    // ConfirmInstall modal displays hooks/MCP summary and emits CommitInstall or CancelInstall.
    panel.open_confirm_install(
        7,
        vec![PreparedPluginItem {
            target: "code-review@mkt-a".into(),
            summary: PluginInstallSummary {
                name: "code-review".into(),
                marketplace: Some("mkt-a".into()),
                version: Some("1.0.0".into()),
                description: Some("Review PRs".into()),
                skills_count: 1,
                commands_count: 0,
                agents_count: 2,
                hook_commands: vec![("SessionStart".into(), "echo hi".into())],
                mcp_servers: vec!["gh".into()],
                lsp_servers: vec!["clangd".into()],
            },
        }],
        vec![],
    );
    let confirm_screen = draw_panel(&mut panel, 110, 24);
    assert!(
        confirm_screen.contains("Confirm Plugin Installation")
            && confirm_screen.contains("hook [SessionStart]: echo hi")
            && confirm_screen.contains("mcp server: gh")
            && confirm_screen.contains("lsp declaration: clangd"),
        "{confirm_screen}"
    );
    assert_eq!(panel.pending_install_batch_id(), Some(7));
    assert!(matches!(
        panel.handle(&press(KeyCode::Esc)),
        Action::CancelInstall { batch_id: 7 }
    ));
    assert_eq!(panel.pending_install_batch_id(), None);

    // Re-open ConfirmInstall and press Enter -> CommitInstall.
    panel.open_confirm_install(
        8,
        vec![PreparedPluginItem {
            target: "code-review@mkt-a".into(),
            summary: PluginInstallSummary {
                name: "code-review".into(),
                ..Default::default()
            },
        }],
        vec![],
    );
    assert!(matches!(
        panel.handle(&press(KeyCode::Enter)),
        Action::CommitInstall { batch_id: 8 }
    ));
}

#[test]
fn installed_marketplaces_and_errors_tabs_actions_and_narrow_layout() {
    let dir = tempfile::tempdir().unwrap();
    let plugins_dir = dir.path().join(".pp/plugins");
    let mkt_src = dir.path().join("design-mkt");
    let plug_src = mkt_src.join("plugin");
    fs::create_dir_all(mkt_src.join(".claude-plugin")).unwrap();
    fs::create_dir_all(plug_src.join(".claude-plugin")).unwrap();
    fs::create_dir_all(plug_src.join("commands")).unwrap();
    fs::write(
        mkt_src.join(".claude-plugin/marketplace.json"),
        r#"{"name":"design-mkt","plugins":[{"name":"impeccable","version":"1.0.0","description":"Design pack","source":"./plugin"}]}"#,
    )
    .unwrap();
    fs::write(
        plug_src.join(".claude-plugin/plugin.json"),
        r#"{"name":"impeccable","version":"1.0.0","description":"Design pack"}"#,
    )
    .unwrap();
    fs::write(plug_src.join("commands/check.md"), "Check $ARGUMENTS").unwrap();

    // Also add a broken local plugin so `Errors` tab displays a diagnostic badge.
    let broken = plugins_dir.join("broken");
    fs::create_dir_all(broken.join(".claude-plugin")).unwrap();
    fs::write(broken.join(".claude-plugin/plugin.json"), "{not-json").unwrap();

    let token = CancellationToken::new();
    let mut registry = PluginRegistry::from_dir(&plugins_dir);
    registry
        .marketplace_add(mkt_src.to_str().unwrap(), &token)
        .unwrap();
    registry.install("impeccable@design-mkt", &token).unwrap();

    let mut panel = Panel::list(&registry);
    // Tab 1 -> Installed
    panel.handle(&press(KeyCode::Tab));
    let installed_screen = draw_panel(&mut panel, 100, 22);
    assert!(
        installed_screen.contains("impeccable") && installed_screen.contains("1 cmd"),
        "{installed_screen}"
    );
    assert!(matches!(
        panel.handle(&press(KeyCode::Char(' '))),
        Action::Toggle { ref name, enabled: false } if name == "impeccable"
    ));

    // Open Installed Detail and trigger Uninstall confirmation.
    panel.handle(&press(KeyCode::Enter));
    let detail_screen = draw_panel(&mut panel, 100, 22);
    assert!(
        detail_screen.contains("Commands: /check"),
        "{detail_screen}"
    );
    panel.handle(&press(KeyCode::Down));
    panel.handle(&press(KeyCode::Down));
    panel.handle(&press(KeyCode::Enter));
    let confirm_uninstall = draw_panel(&mut panel, 100, 22);
    assert!(
        confirm_uninstall.contains("Uninstall Plugin"),
        "{confirm_uninstall}"
    );
    assert!(matches!(
        panel.handle(&press(KeyCode::Char('y'))),
        Action::UninstallPlugin { ref name } if name == "impeccable"
    ));

    // Tab 2 -> Marketplaces: AddMarketplace input and Browse in Discover.
    panel.handle(&press(KeyCode::Tab));
    let mkt_screen = draw_panel(&mut panel, 100, 22);
    assert!(
        mkt_screen.contains("+ Add marketplace") && mkt_screen.contains("design-mkt"),
        "{mkt_screen}"
    );
    panel.handle(&press(KeyCode::Enter));
    let add_screen = draw_panel(&mut panel, 100, 22);
    assert!(add_screen.contains("Add Marketplace"), "{add_screen}");
    for ch in "owner/repo".chars() {
        panel.handle(&press(KeyCode::Char(ch)));
    }
    assert!(matches!(
        panel.handle(&press(KeyCode::Enter)),
        Action::MarketplaceAdd { ref spec } if spec == "owner/repo"
    ));

    // Tab 3 -> Errors: shows diagnostic count badge and details, and narrow render does not panic.
    panel.handle(&press(KeyCode::Tab));
    let err_screen = draw_panel(&mut panel, 100, 22);
    assert!(err_screen.contains("Errors (1)"), "{err_screen}");
    assert!(err_screen.contains("local:broken"), "{err_screen}");
    let _narrow = draw_panel(&mut panel, 36, 12);

    // Busy panel lets bare Esc escape to worker cancellation while ignoring edits.
    panel.busy = true;
    assert!(!panel.captures(&press(KeyCode::Esc)));
    assert!(panel.captures(&press(KeyCode::Char(' '))));
}
