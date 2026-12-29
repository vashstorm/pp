use super::*;
use crate::settings;
use pp_config::config::{
    CacheKeepaliveSettings, EditMode, IconMode, Theme, ToolStyle, read_settings,
};
use std::time::{Duration, Instant};

struct ThemeGuard(crate::themes::Appearance);

impl ThemeGuard {
    fn reset_default() -> Self {
        let prev = crate::themes::current_appearance();
        crate::themes::set_active_appearance(Theme::Default, IconMode::Nerd, ToolStyle::Classic);
        Self(prev)
    }
}

impl Drop for ThemeGuard {
    fn drop(&mut self) {
        crate::themes::set_active_appearance(self.0.theme, self.0.icons, self.0.tools);
    }
}

fn flush_settings(app: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while app.settings_panel().is_some_and(|panel| panel.busy) && Instant::now() < deadline {
        if !app.receive() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(
        !app.settings_panel().is_some_and(|panel| panel.busy),
        "timed out waiting for settings worker reply"
    );
}

/// Name of the level currently highlighted in the Roles page Effort picker.
fn highlighted_effort(app: &mut App) -> String {
    let selected_bg = crate::themes::palette().panel_alt_bg;
    let buffer = draw_buffer(app, 110, 30);
    let area = app
        .roles_panel()
        .map(|panel| panel.area)
        .unwrap_or_default();
    for y in area.top()..area.bottom() {
        let mut text = String::new();
        for x in area.left()..area.right() {
            let cell = &buffer[(x, y)];
            if cell.bg == selected_bg {
                text.push_str(cell.symbol());
            }
        }
        if let Some(option) = text
            .strip_prefix('[')
            .and_then(|text| text.strip_suffix(']'))
        {
            return option
                .split_whitespace()
                .last()
                .unwrap_or_default()
                .to_owned();
        }
    }
    String::new()
}

fn wait_for_skills(app: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while app.skills_pending && Instant::now() < deadline {
        if !app.receive() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(
        !app.skills_pending,
        "timed out waiting for skills worker reply"
    );
}

fn assert_first_sidebar_item(screen: &str, label: &str) {
    let row = screen.lines().nth(3).unwrap();
    let sidebar = row.trim_start_matches('│').split('│').next().unwrap();
    assert!(
        sidebar.starts_with("❯ ") && sidebar.contains(label),
        "{screen}"
    );
}

fn selected_sidebar_item(screen: &str, label: &str) -> bool {
    screen.lines().any(|row| {
        row.strip_prefix("│❯ ")
            .and_then(|text| text.split_once('│'))
            .is_some_and(|(sidebar, _)| sidebar.contains(label))
    })
}

#[test]
fn setting_general_tabs_persist_revert_and_geometry() {
    scenario_setting_aliases_and_general_tab_persist_and_complete();
    scenario_setting_tabs_switch_revert_and_keep_stable_geometry();
}

#[test]
fn setting_general_renders_groups_and_selects_rows_after_headings() {
    let _guard = ThemeGuard::reset_default();
    let (mut app, _requests, _events) = plan_app();
    app.open_settings(settings::Tab::General);
    flush_settings(&mut app);
    let buf = draw_buffer(&mut app, 110, 30);

    let heading_cells: Vec<_> = (3..buf.area.height)
        .filter_map(|row| {
            let cells = (0..buf.area.width)
                .filter(|&col| {
                    buf[(col, row)]
                        .modifier
                        .contains(ratatui::style::Modifier::UNDERLINED)
                })
                .collect::<Vec<_>>();
            let label = cells
                .iter()
                .map(|&col| buf[(col, row)].symbol())
                .collect::<String>();
            Some((row, *cells.first()?, label))
        })
        .collect();
    let first = heading_cells
        .iter()
        .position(|(_, _, label)| label == "Editing & Tools")
        .unwrap();
    let (context_row, context_col, label) = &heading_cells[first + 1];
    assert_eq!(label, "Context & Model");
    let item_row = context_row + 1;
    let item_col = (0..buf.area.width)
        .find(|&col| buf[(col, item_row)].symbol() == "A")
        .unwrap();
    assert_eq!(
        item_col,
        context_col + 2,
        "setting label should be indented"
    );

    // Clicking the first setting in the next group selects it without toggling the value.
    app.handle(
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: item_col,
            row: item_row,
            modifiers: KeyModifiers::NONE,
        }),
        &mut false,
    );
    let screen = draw(&mut app, 110, 30);
    assert!(screen.contains("❯ Auto compact"), "{screen}");
    app.handle(key(KeyCode::Up), &mut false);
    let screen = draw(&mut app, 110, 30);
    assert!(screen.contains("❯ Search timeout"), "{screen}");
    app.handle(key(KeyCode::Down), &mut false);
    let screen = draw(&mut app, 40, 9);
    assert!(screen.contains("❯ Auto compact"), "{screen}");
}

#[test]
fn setting_general_edits_and_persists_cache_keepalive() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.yml");
    std::fs::write(
        &path,
        "cache_keepalive: {enabled: true, interval_seconds: 120, min_tokens: 2048, max_pings: 10}\n",
    )
    .unwrap();
    let (mut app, _requests, _events) = plan_app();
    app.settings_path = Some(path.clone());
    app.insert_input("/setting general".into());
    app.submit(PendingKind::Steering);
    flush_settings(&mut app);

    app.handle(key(KeyCode::Down), &mut false);
    let screen = draw(&mut app, 110, 30);
    for (label, value) in [
        ("Cache keepalive", "on"),
        ("Keepalive interval", "120s"),
        ("Keepalive min tokens", "2048"),
        ("Keepalive max pings", "10"),
    ] {
        assert!(
            screen
                .lines()
                .any(|line| line.contains(label) && line.contains(value)),
            "{screen}"
        );
    }

    app.handle(key(KeyCode::Tab), &mut false);
    for _ in 0..4 {
        app.handle(key(KeyCode::Down), &mut false);
    }
    app.handle(key(KeyCode::Char(' ')), &mut false);
    flush_settings(&mut app);

    app.handle(key(KeyCode::Down), &mut false);
    app.handle(key(KeyCode::Char('+')), &mut false);
    flush_settings(&mut app);

    app.handle(key(KeyCode::Down), &mut false);
    app.handle(key(KeyCode::Enter), &mut false);
    for _ in 0..4 {
        app.handle(key(KeyCode::Backspace), &mut false);
    }
    for digit in "8192".chars() {
        app.handle(key(KeyCode::Char(digit)), &mut false);
    }
    app.handle(key(KeyCode::Enter), &mut false);
    flush_settings(&mut app);

    app.handle(key(KeyCode::Down), &mut false);
    app.handle(key(KeyCode::Char('-')), &mut false);
    flush_settings(&mut app);

    assert_eq!(
        read_settings(&path).unwrap().cache_keepalive,
        CacheKeepaliveSettings {
            enabled: false,
            interval_seconds: 150,
            min_tokens: 8192,
            max_pings: 9,
        }
    );
}

#[test]
fn setting_general_edits_validates_and_clears_external_editor() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.yml");
    let (mut app, _requests, _events) = plan_app();
    app.settings_path = Some(path.clone());
    app.insert_input("/setting general".into());
    app.submit(PendingKind::Steering);
    flush_settings(&mut app);

    // Move sidebar to `Display & System`, draw so sidebar geometry is populated, then focus list.
    for _ in 0..4 {
        app.handle(key(KeyCode::Down), &mut false);
    }
    let _ = draw(&mut app, 110, 30);
    app.handle(key(KeyCode::Tab), &mut false);
    // TUI max FPS -> Cost currency -> Exchange rate -> Stats page style -> External editor.
    for _ in 0..4 {
        app.handle(key(KeyCode::Down), &mut false);
    }
    let screen = draw(&mut app, 110, 30);
    assert!(
        screen
            .lines()
            .any(|line| line.contains("❯ External editor") && line.contains("auto")),
        "{screen}"
    );

    // Non-Enter adjust keys do not error on text items.
    app.handle(key(KeyCode::Char('+')), &mut false);
    assert!(!app.settings_panel().unwrap().busy);

    // Enter text inline edit, reject malformed quoting, then save a valid editor command.
    app.handle(key(KeyCode::Enter), &mut false);
    app.handle(Event::Paste("code 'unterminated".into()), &mut false);
    app.handle(key(KeyCode::Enter), &mut false);
    let screen = draw(&mut app, 110, 30);
    assert!(screen.contains("Unclosed single quote"), "{screen}");
    assert!(!path.exists());

    app.handle(
        Event::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
        &mut false,
    );
    app.handle(Event::Paste("code --wait\n".into()), &mut false);
    app.handle(key(KeyCode::Enter), &mut false);
    flush_settings(&mut app);
    assert_eq!(app.external_editor.as_deref(), Some("code --wait"));
    assert_eq!(
        read_settings(&path).unwrap().tui.editor.as_deref(),
        Some("code --wait")
    );

    // Clearing via Ctrl+U and Enter resets tui.editor back to None (`auto`).
    app.handle(key(KeyCode::Enter), &mut false);
    app.handle(
        Event::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
        &mut false,
    );
    app.handle(key(KeyCode::Enter), &mut false);
    flush_settings(&mut app);
    assert_eq!(app.external_editor, None);
    assert_eq!(read_settings(&path).unwrap().tui.editor, None);
}

#[test]
fn setting_general_edits_and_validates_log_retention_days() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.yml");
    let (mut app, _requests, _events) = plan_app();
    app.settings_path = Some(path.clone());
    app.insert_input("/setting general".into());
    app.submit(PendingKind::Steering);
    flush_settings(&mut app);

    // Move sidebar to `Display & System`, draw so sidebar geometry is populated, then focus list.
    for _ in 0..4 {
        app.handle(key(KeyCode::Down), &mut false);
    }
    let _ = draw(&mut app, 110, 30);
    app.handle(key(KeyCode::Tab), &mut false);
    // Jump directly to the last setting (`Log retention (days)`).
    app.handle(key(KeyCode::End), &mut false);
    let screen = draw(&mut app, 110, 30);
    assert!(
        screen
            .lines()
            .any(|line| line.contains("❯ Log retention (days)") && line.contains("7d")),
        "{screen}"
    );

    // `+` increments by 1 day and persists immediately.
    app.handle(key(KeyCode::Char('+')), &mut false);
    flush_settings(&mut app);
    assert_eq!(read_settings(&path).unwrap().log_retention_days, 8);

    // Inline edit rejects 0 without modifying settings.yml, then saves 14.
    app.handle(key(KeyCode::Enter), &mut false);
    app.handle(
        Event::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
        &mut false,
    );
    app.handle(key(KeyCode::Char('0')), &mut false);
    app.handle(key(KeyCode::Enter), &mut false);
    let screen = draw(&mut app, 110, 30);
    assert!(
        screen.contains("log_retention_days must be >= 1"),
        "{screen}"
    );
    assert_eq!(read_settings(&path).unwrap().log_retention_days, 8);

    app.handle(
        Event::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
        &mut false,
    );
    for digit in "14".chars() {
        app.handle(key(KeyCode::Char(digit)), &mut false);
    }
    app.handle(key(KeyCode::Enter), &mut false);
    flush_settings(&mut app);
    assert_eq!(read_settings(&path).unwrap().log_retention_days, 14);
}

fn scenario_setting_aliases_and_general_tab_persist_and_complete() {
    {
        let _guard = ThemeGuard::reset_default();
        let (mut app, _requests, _events) = plan_app();
        app.choices = favorite_model_choices();
        app.current_model = Some(app.choices[0].clone());

        for (cmd, expected_tab, marker) in [
            ("/setting", settings::Tab::General, "\u{f013} General"),
            ("/config", settings::Tab::General, "\u{f013} General"),
            ("/settings", settings::Tab::General, "\u{f013} General"),
            ("/setting roles", settings::Tab::Roles, "\u{f0c0} Roles"),
            ("/config themes", settings::Tab::Themes, "\u{f1fc} Themes"),
            ("/setting hooks", settings::Tab::Hooks, "\u{f0c1} Hooks"),
        ] {
            app.insert_input(cmd.into());
            app.submit(PendingKind::Steering);
            assert_eq!(app.active_settings_tab(), Some(expected_tab), "{cmd}");
            assert!(app.needs_alternate());
            let screen = draw(&mut app, 110, 30);
            let tabs = screen.lines().nth(1).unwrap();
            assert!(tabs.contains(marker), "{cmd}:\n{screen}");
            assert!(!tabs.contains(['[', ']']), "{tabs}");
            app.handle(key(KeyCode::Esc), &mut false);
            assert_eq!(app.active_settings_tab(), None, "{cmd}");
        }

        // After the merge the main menu only shows `/setting (config)` and no longer lists `/config` separately.
        app.insert_input("/".into());
        app.refresh_candidates(true);
        let top_labels: Vec<_> = active_menu(&app)
            .items()
            .iter()
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(
            top_labels
                .iter()
                .filter(|label| **label == "/setting (config)")
                .count(),
            1
        );
        assert!(!top_labels.contains(&"/setting"));
        assert!(!top_labels.contains(&"/config"));

        // Command completion accepts `setting` and `config` (prefix and fuzzy matching) and completes to `/setting`.
        for query in ["/sett", "/setting", "/settings", "/conf", "/config", "/cfg"] {
            app.clear_input();
            app.insert_input(query.into());
            app.refresh_candidates(true);
            let labels: Vec<_> = active_menu(&app)
                .items()
                .iter()
                .map(|item| item.label.as_str())
                .collect();
            assert_eq!(labels, vec!["/setting (config)"], "{query}");
            app.handle(key(KeyCode::Tab), &mut false);
            assert_eq!(app.input_text(), "/setting", "{query}");
        }

        // Shared prefixes keep each matching command visible.
        for (query, expected) in [
            ("/set", vec!["/setting (config)", "/setup"]),
            ("/con", vec!["/setting (config)", "/context"]),
            (
                "/co",
                vec!["/setting (config)", "/compact", "/copy", "/context"],
            ),
        ] {
            app.clear_input();
            app.insert_input(query.into());
            app.refresh_candidates(true);
            let labels: Vec<_> = active_menu(&app)
                .items()
                .iter()
                .map(|item| item.label.as_str())
                .collect();
            assert_eq!(labels, expected, "{query}");
        }

        // Tab completion accepts `/settings <tab>`, `/setting <tab>` and `/config <tab>`.
        for (typed, expected) in [
            ("/settings r", "/settings roles"),
            ("/setting r", "/setting roles"),
            ("/config r", "/config roles"),
        ] {
            app.clear_input();
            app.insert_input(typed.into());
            app.refresh_candidates(true);
            let actions: Vec<_> = active_menu(&app)
                .items()
                .iter()
                .map(|item| item.value)
                .collect();
            assert_eq!(
                actions,
                vec![MenuAction::SettingTab(settings::Tab::Roles)],
                "{typed}"
            );
            app.handle(key(KeyCode::Tab), &mut false);
            assert_eq!(app.input_text(), expected, "{typed}");
        }
    }

    {
        let _guard = ThemeGuard::reset_default();
        let temp = tempfile::tempdir().unwrap();
        let settings_path = temp.path().join("settings.yml");
        let (mut app, _requests, _events) = plan_app();
        app.settings_path = Some(settings_path.clone());

        app.insert_input("/setting".into());
        app.submit(PendingKind::Steering);
        flush_settings(&mut app);
        let rendered = draw(&mut app, 110, 30);
        assert!(rendered.contains("Editing & Tools"), "{rendered}");
        assert!(rendered.contains("Read max lines"), "{rendered}");

        // 1. The first item is `edit`; Space toggles it to hashline and writes to disk.
        app.handle(key(KeyCode::Tab), &mut false);
        app.handle(key(KeyCode::Char(' ')), &mut false);
        flush_settings(&mut app);
        assert_eq!(
            read_settings(&settings_path).unwrap().edit,
            EditMode::Hashline
        );

        // 2. Move to the third item `read.maxLines` (skipping sandbox.mode), enter inline number editing and type digits containing `2` and `3`, which must not switch tabs.
        app.handle(key(KeyCode::Down), &mut false);
        app.handle(key(KeyCode::Down), &mut false);
        app.handle(key(KeyCode::Enter), &mut false);
        for _ in 0..4 {
            app.handle(key(KeyCode::Backspace), &mut false);
        }
        for ch in ['2', '3', '4'] {
            app.handle(key(KeyCode::Char(ch)), &mut false);
        }
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::General));
        app.handle(key(KeyCode::Enter), &mut false);
        flush_settings(&mut app);
        assert_eq!(read_settings(&settings_path).unwrap().read_max_lines, 234);

        // 3. Switch to `Display & System` to change `tui.max_fps` and `cost.currency` and verify they take effect at runtime.
        app.handle(key(KeyCode::Tab), &mut false);
        for _ in 0..4 {
            app.handle(key(KeyCode::Down), &mut false);
        }
        app.handle(key(KeyCode::Tab), &mut false);
        app.handle(key(KeyCode::Enter), &mut false);
        for _ in 0..3 {
            app.handle(key(KeyCode::Backspace), &mut false);
        }
        for ch in ['7', '5'] {
            app.handle(key(KeyCode::Char(ch)), &mut false);
        }
        app.handle(key(KeyCode::Enter), &mut false);
        flush_settings(&mut app);
        assert_eq!(app.pending_max_fps, Some(75));
        assert_eq!(read_settings(&settings_path).unwrap().tui.max_fps, 75);

        app.handle(key(KeyCode::Down), &mut false);
        app.handle(key(KeyCode::Char('+')), &mut false);
        flush_settings(&mut app);
        assert_ne!(app.cost_display.currency, "USD");
        assert_eq!(
            read_settings(&settings_path).unwrap().cost.currency,
            app.cost_display.currency
        );
    }
}

fn scenario_setting_tabs_switch_revert_and_keep_stable_geometry() {
    {
        let _guard = ThemeGuard::reset_default();
        let (mut app, _requests, _events) = plan_app();
        app.choices = favorite_model_choices();
        app.current_model = Some(app.choices[0].clone());

        app.insert_input("/setting".into());
        app.submit(PendingKind::Steering);
        flush_settings(&mut app);
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::General));

        // Digits and `[/]` no longer switch tabs.
        for code in [
            KeyCode::Char('['),
            KeyCode::Char(']'),
            KeyCode::Char('1'),
            KeyCode::Char('2'),
            KeyCode::Char('3'),
            KeyCode::Char('4'),
        ] {
            app.handle(key(code), &mut false);
            assert_eq!(app.active_settings_tab(), Some(settings::Tab::General));
        }

        // `→` switches to Roles.
        app.handle(key(KeyCode::Right), &mut false);
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::Roles));

        // Typing into the model search on Roles or pressing the left/right arrows must not switch tabs.
        app.handle(key(KeyCode::Tab), &mut false);
        app.handle(key(KeyCode::Enter), &mut false);
        app.handle(key(KeyCode::Char('3')), &mut false);
        app.handle(key(KeyCode::Right), &mut false);
        app.handle(key(KeyCode::Left), &mut false);
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::Roles));
        app.handle(key(KeyCode::Esc), &mut false);
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::Roles));

        // Inside the Effort picker, ←/→ and Tab/Shift+Tab only cycle levels and never switch the outer tab.
        app.handle(key(KeyCode::Enter), &mut false);
        app.handle(key(KeyCode::Enter), &mut false);
        let effort_screen = draw(&mut app, 110, 30);
        assert!(
            effort_screen.contains("←/→ or Tab to switch effort"),
            "{effort_screen}"
        );
        let initial = highlighted_effort(&mut app);
        app.handle(key(KeyCode::Right), &mut false);
        let after_right = highlighted_effort(&mut app);
        assert_ne!(after_right, initial, "{after_right}");
        app.handle(key(KeyCode::Tab), &mut false);
        let after_tab = highlighted_effort(&mut app);
        assert_ne!(after_tab, after_right, "{after_tab}");
        app.handle(
            Event::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
            &mut false,
        );
        assert_eq!(highlighted_effort(&mut app), after_right);
        app.handle(key(KeyCode::Left), &mut false);
        assert_eq!(highlighted_effort(&mut app), initial);
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::Roles));

        // Ctrl + ←/→ remains an explicit tab-switch gesture and is not swallowed by the Effort picker.
        app.handle(
            Event::Key(KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL)),
            &mut false,
        );
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::Themes));
        app.handle(key(KeyCode::Left), &mut false);
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::Roles));

        // Pressing `→` switches to Themes and triggers an Icon Style preview change (default Nerd -> Down previews Unicode, Down again previews ASCII).
        app.handle(key(KeyCode::Right), &mut false);
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::Themes));
        let bar = draw(&mut app, 110, 30);
        assert!(bar.contains("\u{f1fc} Themes"), "{bar}");
        app.handle(key(KeyCode::Enter), &mut false);
        app.handle(key(KeyCode::Down), &mut false);
        assert_eq!(
            crate::themes::current(),
            (Theme::Default, IconMode::Unicode)
        );
        app.handle(key(KeyCode::Down), &mut false);
        assert_eq!(crate::themes::current(), (Theme::Default, IconMode::Ascii));

        // Clicking the top General icon leaves Themes: even after the ASCII preview changed the icons, the hit test must work and roll back.
        let preview = draw_buffer(&mut app, 110, 30);
        let general_col = (0..preview.area.width)
            .find(|&x| preview[(x, 1)].symbol() == "*")
            .unwrap();
        app.handle(
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: general_col,
                row: 1,
                modifiers: KeyModifiers::NONE,
            }),
            &mut false,
        );
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::General));
        assert_first_sidebar_item(&draw(&mut app, 110, 30), "Editing & Tools");
        assert_eq!(crate::themes::current(), (Theme::Default, IconMode::Nerd));

        // `←` wraps backwards to Hooks and then Skills.
        app.handle(key(KeyCode::Left), &mut false);
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::Hooks));
        app.handle(key(KeyCode::Left), &mut false);
        wait_for_skills(&mut app);
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::Skills));

        app.handle(key(KeyCode::Right), &mut false);
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::Hooks));
        app.handle(key(KeyCode::Right), &mut false);
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::General));
    }

    {
        let _guard = ThemeGuard::reset_default();
        let temp = tempfile::tempdir().unwrap();
        let settings_path = temp.path().join("settings.yml");
        let (mut app, _requests, _events) = plan_app();
        app.settings_path = Some(settings_path);
        app.choices = favorite_model_choices();
        app.current_model = Some(app.choices[0].clone());

        app.insert_input("/config".into());
        app.submit(PendingKind::Steering);
        flush_settings(&mut app);

        let mut screens = Vec::new();
        let mut buffers = Vec::new();
        for (expected, first_item) in [
            (settings::Tab::General, "Editing & Tools"),
            (settings::Tab::Roles, "Roles"),
            (settings::Tab::Themes, "Icon Style"),
            (settings::Tab::Skills, "All Skills"),
        ] {
            if expected != settings::Tab::General {
                app.handle(key(KeyCode::Right), &mut false);
            }
            assert_eq!(app.active_settings_tab(), Some(expected));
            // Even before the Skills background reply arrives the panel must stay on the alternate screen without flashing back to the main screen.
            assert!(
                app.needs_alternate(),
                "{expected:?} should stay on alternate screen"
            );
            let buf = draw_buffer(&mut app, 110, 30);
            let screen = draw(&mut app, 110, 30);
            assert_first_sidebar_item(&screen, first_item);
            buffers.push((expected, buf));
            screens.push((expected, screen));
        }
        wait_for_skills(&mut app);
        let skills_loaded_screen = draw(&mut app, 110, 30);
        assert!(!skills_loaded_screen.contains("Loading skills..."));
        assert_first_sidebar_item(&skills_loaded_screen, "All Skills");
        let skills_loaded_buf = draw_buffer(&mut app, 110, 30);

        // Switching back to General must render the full settings list from the cached snapshot immediately, with no blank loading frame.
        app.handle(key(KeyCode::Right), &mut false);
        assert_eq!(app.active_settings_tab(), Some(settings::Tab::Hooks));
        app.handle(key(KeyCode::Right), &mut false);
        assert!(app.needs_alternate());
        let general_revisit = draw(&mut app, 110, 30);
        assert!(!general_revisit.contains("Loading settings.yml..."));
        assert!(general_revisit.contains("Edit mode"));
        flush_settings(&mut app);

        // The Settings title, tab bar and separator stay aligned across the settings panels.
        let tab_labels = ["General", "Roles", "Themes", "Skills", "Hooks"];
        let expected_cols: Vec<usize> = tab_labels
            .iter()
            .map(|label| screens[0].1.lines().nth(1).unwrap().find(label).unwrap())
            .collect();
        for (tab, screen) in screens
            .iter()
            .map(|(t, s)| (*t, s.as_str()))
            .chain(std::iter::once((
                settings::Tab::Skills,
                skills_loaded_screen.as_str(),
            )))
        {
            assert!(screen.lines().next().unwrap().contains(" Settings "));
            let top_line = screen.lines().nth(1).unwrap();
            let cols: Vec<usize> = tab_labels
                .iter()
                .map(|label| top_line.find(label).unwrap())
                .collect();
            assert_eq!(
                cols, expected_cols,
                "tab header shifted on {tab:?}: {top_line}"
            );
            let sep_line = screen.lines().nth(2).unwrap();
            assert!(
                sep_line.starts_with('├')
                    && sep_line.ends_with('┤')
                    && sep_line[3..sep_line.len() - 3].chars().all(|c| c == '─'),
                "row 2 separator misaligned on {tab:?}: {sep_line}"
            );
        }

        // The active tab is highlighted in the shared frame, and only General underlines its headings.
        let expected_border_fg = buffers[0].1[(0, 5)].fg;
        let palette = crate::themes::palette();
        for (tab, buf) in buffers
            .iter()
            .map(|(t, b)| (*t, b))
            .chain(std::iter::once((settings::Tab::Skills, &skills_loaded_buf)))
        {
            assert_eq!(
                buf[(0, 5)].fg,
                expected_border_fg,
                "border color mismatch on {tab:?}"
            );
            let mut accented_tab = String::new();
            for col in 1..buf.area.width - 1 {
                let label = &buf[(col, 1)];
                let selected = label.fg == palette.accent;
                assert_eq!(label.bg, palette.panel_bg);
                assert_eq!(buf[(col, 2)].fg, palette.panel_border);
                assert_eq!(
                    label.modifier.contains(ratatui::style::Modifier::BOLD),
                    selected,
                );
                if selected {
                    accented_tab.push_str(label.symbol());
                }
            }
            let (icon, label) = accented_tab.split_once(' ').unwrap();
            assert_eq!(icon.chars().count(), 1);
            assert_eq!(label, tab.label());
            let has_underlined_heading = (0..buf.area.width).any(|col| {
                buf[(col, 3)]
                    .modifier
                    .contains(ratatui::style::Modifier::UNDERLINED)
            });
            assert_eq!(
                has_underlined_heading,
                tab == settings::Tab::General,
                "{tab:?}"
            );
        }

        // The sidebar divider sits at the same column on all four tabs.
        let general_pipe = screens[0]
            .1
            .lines()
            .nth(4)
            .unwrap()
            .chars()
            .skip(1)
            .position(|ch| ch == '│')
            .unwrap();
        for (tab, screen) in screens
            .iter()
            .map(|(t, s)| (*t, s.as_str()))
            .chain(std::iter::once((
                settings::Tab::Skills,
                skills_loaded_screen.as_str(),
            )))
        {
            let pipe = screen
                .lines()
                .nth(4)
                .unwrap()
                .chars()
                .skip(1)
                .position(|ch| ch == '│')
                .unwrap();
            assert_eq!(
                pipe, general_pipe,
                "sidebar divider shifted on {tab:?}:\n{screen}"
            );
        }
    }
}

#[test]
fn themes_and_skills_sidebars_mouse_focus_and_arrow() {
    scenario_themes_and_skills_sidebars_mouse_focus_and_resize();
    scenario_setting_tabs_show_arrow_only_on_focused_pane();
}

fn scenario_themes_and_skills_sidebars_mouse_focus_and_resize() {
    {
        let _guard = ThemeGuard::reset_default();
        let (mut app, _requests, _events) = plan_app();

        // 1. Themes tab: clicking Color Theme on the left switches category, clicking a list row previews it.
        app.insert_input("/config themes".into());
        app.submit(PendingKind::Steering);
        let screen = draw(&mut app, 110, 30);
        assert!(screen.contains("Icon Style"));
        assert!(screen.contains("Color Theme"));

        let col_of = |screen: &str, row: u16, needle: &str| -> u16 {
            let line = screen.lines().nth(usize::from(row)).unwrap();
            let byte_idx = line.find(needle).unwrap();
            ratatui::text::Line::raw(&line[..byte_idx]).width() as u16
        };

        let color_row = screen
            .lines()
            .position(|line| line.contains("Color Theme"))
            .unwrap() as u16;
        let color_col = col_of(&screen, color_row, "Color Theme");
        app.handle(
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: color_col,
                row: color_row,
                modifiers: KeyModifiers::NONE,
            }),
            &mut false,
        );
        let theme_screen = draw(&mut app, 110, 30);
        assert!(selected_sidebar_item(&theme_screen, "Color Theme"));
        assert!(theme_screen.contains("Tokyo Night"));
        assert!(theme_screen.lines().any(|line| line.starts_with("│❯ ")));

        let tokyo_row = theme_screen
            .lines()
            .position(|line| line.contains("Tokyo Night"))
            .unwrap() as u16;
        let tokyo_col = col_of(&theme_screen, tokyo_row, "Tokyo Night");
        app.handle(
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: tokyo_col,
                row: tokyo_row,
                modifiers: KeyModifiers::NONE,
            }),
            &mut false,
        );
        assert_eq!(
            crate::themes::current(),
            (Theme::TokyoNight, IconMode::Nerd)
        );
        assert!(
            !draw(&mut app, 110, 30)
                .lines()
                .any(|line| line.starts_with("│❯ "))
        );

        // 2. Skills tab: click All Skills on the left, then click the toggle icon to disable a skill.
        app.handle(key(KeyCode::Right), &mut false);
        wait_for_skills(&mut app);
        let mut snapshot = pp_config::skills::Skills::default();
        snapshot.entries.push(pp_config::skills::Skill {
            name: "rust".into(),
            description: "Rust skill".into(),
            path: "/skills/rust/SKILL.md".into(),
            enabled: true,
            user_invocable: true,
            argument_hint: None,
            plugin_name: None,
            plugin_root: None,
        });
        let mut sources = skills::Panel::new(snapshot);
        sources.show_sources();
        app.replace_settings_view(Some(crate::app::settings::SettingsView::Skills(sources)));
        let skills_screen = draw(&mut app, 110, 30);
        let all_skills_row = skills_screen
            .lines()
            .position(|line| line.contains("All Skills"))
            .unwrap() as u16;
        let all_skills_col = col_of(&skills_screen, all_skills_row, "All Skills");
        app.handle(
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: all_skills_col,
                row: all_skills_row,
                modifiers: KeyModifiers::NONE,
            }),
            &mut false,
        );
        let all_skills_screen = draw(&mut app, 110, 30);
        assert!(selected_sidebar_item(&all_skills_screen, "All Skills"));
        assert!(
            all_skills_screen
                .lines()
                .any(|line| line.starts_with("│❯ "))
        );
        let rust_row = all_skills_screen
            .lines()
            .position(|line| line.contains("rust"))
            .unwrap() as u16;
        let switch_col = col_of(&all_skills_screen, rust_row, "✓");
        app.handle(
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: switch_col,
                row: rust_row,
                modifiers: KeyModifiers::NONE,
            }),
            &mut false,
        );
        assert!(!app.skill_panel().unwrap().entries[0].enabled);
        assert!(
            !draw(&mut app, 110, 30)
                .lines()
                .any(|line| line.starts_with("│❯ "))
        );
    }

    {
        let _guard = ThemeGuard::reset_default();
        let (mut app, _requests, _events) = plan_app();
        for (tab, first, second, last) in [
            (settings::Tab::Themes, "Icon Style", "Tokyo Night", "Tools"),
            (settings::Tab::Skills, "All Skills", "claude", "Sources"),
        ] {
            for (code, modifiers) in [
                (KeyCode::Tab, KeyModifiers::NONE),
                (KeyCode::BackTab, KeyModifiers::SHIFT),
                (KeyCode::Tab, KeyModifiers::SHIFT),
            ] {
                if tab == settings::Tab::Themes {
                    app.open_settings(tab);
                    app.handle(key(KeyCode::Enter), &mut false);
                } else {
                    app.replace_settings_view(Some(crate::app::settings::SettingsView::Skills(
                        skills::Panel::new(pp_config::skills::Skills::default()),
                    )));
                }
                draw(&mut app, 110, 30);
                let focus = Event::Key(KeyEvent::new(code, modifiers));
                app.handle(focus.clone(), &mut false);
                for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                    let mut event = KeyEvent::new(code, modifiers);
                    event.kind = kind;
                    app.handle(Event::Key(event), &mut false);
                }
                // Repeats and key releases do not move focus; End / Home drive the sidebar even when the right-hand skill list is empty.
                for (code, marker) in [
                    (KeyCode::End, last),
                    (KeyCode::End, last),
                    (KeyCode::Home, first),
                ] {
                    app.handle(key(code), &mut false);
                    let screen = draw(&mut app, 110, 30);
                    assert!(selected_sidebar_item(&screen, marker), "{tab:?}: {screen}");
                }
                app.handle(focus, &mut false);
                let right = draw(&mut app, 110, 30);
                assert!(
                    !right.lines().any(|line| line.starts_with("│❯ ")),
                    "{right}"
                );

                // Narrowing the window clears focus from the invisible sidebar, and Tab returns to category switching.
                app.handle(key(KeyCode::Tab), &mut false);
                draw(&mut app, 40, 30);
                app.handle(key(KeyCode::Tab), &mut false);
                let narrow = draw(&mut app, 40, 30);
                assert!(narrow.contains(second), "{narrow}");
                app.handle(
                    Event::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
                    &mut false,
                );
                if tab == settings::Tab::Themes {
                    app.handle(key(KeyCode::Down), &mut false);
                    assert_eq!(
                        crate::themes::current(),
                        (Theme::Default, IconMode::Unicode)
                    );
                    app.handle(key(KeyCode::Down), &mut false);
                    assert_eq!(crate::themes::current(), (Theme::Default, IconMode::Ascii));
                    app.handle(key(KeyCode::Esc), &mut false);
                } else {
                    assert!(draw(&mut app, 40, 30).contains("No skills found"));
                    app.handle(key(KeyCode::Tab), &mut false);
                    app.handle(key(KeyCode::Down), &mut false);
                    let screen = draw(&mut app, 40, 30);
                    assert!(
                        screen
                            .lines()
                            .any(|line| line.contains('❯') && line.contains("codex")),
                        "{screen}"
                    );
                }
            }
        }
    }
}

fn scenario_setting_tabs_show_arrow_only_on_focused_pane() {
    let _guard = ThemeGuard::reset_default();
    let (mut app, _requests, _events) = plan_app();

    let pane_arrows = |screen: &str| -> (usize, usize) {
        let mut left = 0;
        let mut right = 0;
        for line in screen.lines() {
            let trimmed = line.trim_start_matches('│').trim_end_matches('│');
            if let Some((sidebar, content)) = trimmed.split_once('│') {
                left += sidebar.matches('❯').count();
                right += content.matches('❯').count();
            }
        }
        (left, right)
    };

    // 1. General: focus starts on the first sidebar row, and Tab moves it to the list.
    let palette = crate::themes::palette();
    let assert_no_selected_bg = |buf: &ratatui::buffer::Buffer| {
        let mut arrows = 0;
        for cell in buf.content() {
            assert_ne!(cell.bg, palette.panel_selected_bg);
            if cell.symbol() == "❯" {
                arrows += 1;
                assert_eq!(cell.bg, palette.panel_bg);
                assert_eq!(cell.fg, palette.accent);
            }
        }
        assert_eq!(arrows, 1);
    };
    app.insert_input("/config".into());
    app.submit(PendingKind::Steering);
    flush_settings(&mut app);
    let general_left = draw(&mut app, 110, 30);
    assert_eq!(pane_arrows(&general_left), (1, 0), "{general_left}");
    assert!(general_left.contains("❯ Editing & Tools"), "{general_left}");
    assert_no_selected_bg(&draw_buffer(&mut app, 110, 30));
    app.handle(key(KeyCode::Down), &mut false);
    let general_context = draw(&mut app, 110, 30);
    assert!(
        general_context.contains("❯ Context & Model"),
        "{general_context}"
    );
    app.handle(key(KeyCode::Tab), &mut false);
    let general_right = draw(&mut app, 110, 30);
    assert_eq!(pane_arrows(&general_right), (0, 1), "{general_right}");
    assert_no_selected_bg(&draw_buffer(&mut app, 110, 30));

    // 2. Themes: the arrow keys switch categories and Shift+Tab focuses the list.
    app.handle(key(KeyCode::Right), &mut false);
    app.handle(key(KeyCode::Right), &mut false);
    let themes_icons = draw(&mut app, 110, 30);
    assert_eq!(pane_arrows(&themes_icons), (1, 0), "{themes_icons}");
    assert!(selected_sidebar_item(&themes_icons, "Icon Style"));
    app.handle(key(KeyCode::Down), &mut false);
    let themes_colors = draw(&mut app, 110, 30);
    assert_eq!(pane_arrows(&themes_colors), (1, 0), "{themes_colors}");
    assert!(selected_sidebar_item(&themes_colors, "Color Theme"));
    assert_eq!(crate::themes::current(), (Theme::Default, IconMode::Nerd));
    app.handle(
        Event::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
        &mut false,
    );
    assert_eq!(pane_arrows(&draw(&mut app, 110, 30)), (0, 1));
    app.handle(key(KeyCode::Down), &mut false);
    assert_eq!(
        crate::themes::current(),
        (Theme::TokyoNight, IconMode::Nerd)
    );

    // 3. Skills: the sidebar only navigates categories; skills toggle only after Enter focuses the list.
    let mut snapshot = pp_config::skills::Skills::default();
    snapshot.entries.push(pp_config::skills::Skill {
        name: "rust".into(),
        description: "Rust skill".into(),
        path: "/skills/rust/SKILL.md".into(),
        enabled: true,
        user_invocable: true,
        argument_hint: None,
        plugin_name: None,
        plugin_root: None,
    });
    app.handle(key(KeyCode::Right), &mut false);
    wait_for_skills(&mut app);
    app.skill_panel_mut()
        .unwrap()
        .apply_snapshot(snapshot, false);
    assert_first_sidebar_item(&draw(&mut app, 110, 30), "All Skills");
    app.handle(key(KeyCode::Down), &mut false);
    let sources = draw(&mut app, 110, 30);
    assert_eq!(pane_arrows(&sources), (1, 0), "{sources}");
    assert!(selected_sidebar_item(&sources, "Sources"));
    app.handle(key(KeyCode::Up), &mut false);
    app.handle(key(KeyCode::Char(' ')), &mut false);
    assert_first_sidebar_item(&draw(&mut app, 110, 30), "All Skills");
    assert!(app.skill_panel().unwrap().entries[0].enabled);
    app.handle(key(KeyCode::Enter), &mut false);
    assert_eq!(pane_arrows(&draw(&mut app, 110, 30)), (0, 1));
    app.handle(key(KeyCode::Char(' ')), &mut false);
    assert!(!app.skill_panel().unwrap().entries[0].enabled);

    // Revisiting a tab returns to its first category after the list had focus.
    app.handle(key(KeyCode::Right), &mut false);
    assert_eq!(app.active_settings_tab(), Some(settings::Tab::Hooks));
    app.handle(key(KeyCode::Right), &mut false);
    assert_first_sidebar_item(&draw(&mut app, 110, 30), "Editing & Tools");
    app.handle(key(KeyCode::Left), &mut false);
    assert_eq!(app.active_settings_tab(), Some(settings::Tab::Hooks));
    app.handle(key(KeyCode::Left), &mut false);
    assert_first_sidebar_item(&draw(&mut app, 110, 30), "All Skills");
    let skills_buffer = draw_buffer(&mut app, 110, 30);
    let themes_column = (0..skills_buffer.area.width)
        .find(|&x| skills_buffer[(x, 1)].symbol() == "T")
        .unwrap();
    app.handle(
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: themes_column,
            row: 1,
            modifiers: KeyModifiers::NONE,
        }),
        &mut false,
    );
    assert_first_sidebar_item(&draw(&mut app, 110, 30), "Icon Style");
}

#[test]
fn stale_skills_snapshot_does_not_overwrite_hooks_tab() {
    let mut app = app();
    let (requests, _receiver) = mpsc::channel();
    let (sender, replies) = mpsc::channel();
    app.skill_worker = skills::Worker { requests, replies };
    app.open_settings(settings::Tab::Skills);
    app.open_settings(settings::Tab::Hooks);
    assert_eq!(app.active_settings_tab(), Some(settings::Tab::Hooks));
    assert!(!app.skills_pending);

    sender
        .send(skills::Reply {
            result: Ok(pp_config::skills::Skills::default()),
            saved: false,
            preview: false,
            open_sources: false,
        })
        .unwrap();
    app.receive();
    assert_eq!(app.active_settings_tab(), Some(settings::Tab::Hooks));
    assert!(app.skill_panel().is_none());
}

#[test]
fn adopt_history_closes_themes_tab_and_restores_saved_appearance() {
    let _guard = ThemeGuard::reset_default();
    let mut app = app();
    let mut dirty = false;
    app.open_settings(settings::Tab::Themes);
    app.handle(key(KeyCode::Enter), &mut dirty);
    app.handle(key(KeyCode::Down), &mut dirty);
    assert_eq!(
        crate::themes::current(),
        (Theme::Default, IconMode::Unicode)
    );

    let _ = app.adopt_history(Vec::new());
    assert!(app.active_settings_tab().is_none());
    assert_eq!(crate::themes::current(), (Theme::Default, IconMode::Nerd));
}
