use super::*;

#[test]
fn tui_skills_sources_preview_cancel_save_and_individual_disable() {
    const ENABLED: &str = "\u{f0765}";
    const DISABLED: &str = "\u{f0766}";
    const SAVE: &str = if cfg!(target_os = "macos") {
        "\x1bs"
    } else {
        "\x13"
    };
    fn selected_tab(screen: &vt100::Screen, label: &str) -> bool {
        let contents = screen.contents();
        contents
            .lines()
            .filter_map(|row| row.split('│').nth(2))
            .any(|row| match label {
                "Sources" => row.split_whitespace().any(|word| word == "claude"),
                "All Skills" => row.contains("Search skills"),
                _ => false,
            })
    }
    let server = server();
    let home = tempfile::tempdir().unwrap();
    super::super::skills::install(home.path(), "native", "native");
    super::super::skills::install_source(home.path(), ".claude/skills", "claude-skill");
    super::super::skills::install_source(home.path(), ".agents/skills", "codex-skill");
    let mut pty = Pty::start(&server, home.path());
    pty.ready();
    let settings_path = config_path(home.path(), "settings.yml");
    let original = std::fs::read_to_string(&settings_path).unwrap();
    pty.input("/skills\r");
    pty.wait_for("All Skills is first and selected by default", |screen| {
        let text = screen.contents();
        selected_tab(screen, "All Skills")
            && text
                .find("All Skills")
                .zip(text.find("Sources"))
                .is_some_and(|(all_skills, sources)| all_skills < sources)
    });
    pty.text("✓ native");
    pty.input(" \t\x1b[B\t");
    pty.wait_for("switching to Sources", |screen| {
        selected_tab(screen, "Sources")
    });
    pty.input(" ");
    pty.wait_for("the sources preview finishes: claude enabled", |screen| {
        let text = screen.contents();
        selected_tab(screen, "Sources") && text.contains(&format!("{ENABLED} claude"))
    });
    pty.input("\x1b[B ");
    pty.wait_for("the sources preview finishes: codex enabled", |screen| {
        let text = screen.contents();
        selected_tab(screen, "Sources") && text.contains(&format!("{ENABLED} codex"))
    });
    pty.input("\t\x1b[A\t");
    pty.text("✓ claude-skill");
    pty.text("○ native");
    pty.input("/native");
    let native_list = |screen: &vt100::Screen| {
        let text = screen.contents();
        text.contains("1 of 3 skills")
            && text.contains("○ native")
            && !text.contains("claude-skill")
            && !text.contains("Rust testing guidance")
    };
    pty.wait_for(
        "search filters the list and keeps descriptions collapsed",
        native_list,
    );
    pty.input("\r");
    pty.text("Rust testing guidance");
    pty.input("\x1b");
    pty.wait_for("closing details restores the filter", native_list);
    pty.input("\x1b");
    pty.text("✓ codex-skill");
    pty.input("\x1b");
    pty.ready();
    assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), original);
    // After the preview is cancelled the model still uses the original directories and per-item selections.
    pty.input(&"\x7f".repeat("/skills".len()));
    pty.input("check cancelled preview\r");
    let (request, body) = pty.request(&server);
    let system = body["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("native"));
    assert!(!system.contains("claude-skill"));
    assert!(!system.contains("codex-skill"));
    final_reply(request, "preview-cancelled");
    pty.text("preview-cancelled");
    pty.ready();
    pty.input("/skills sources\r");
    pty.wait_for("the Sources tab is selected", |screen| {
        selected_tab(screen, "Sources")
    });
    pty.input(" ");
    pty.wait_for("the sources preview finishes: claude enabled", |screen| {
        let text = screen.contents();
        selected_tab(screen, "Sources") && text.contains(&format!("{ENABLED} claude"))
    });
    pty.input("\x1b[B ");
    pty.wait_for("the sources preview finishes: codex enabled", |screen| {
        let text = screen.contents();
        selected_tab(screen, "Sources") && text.contains(&format!("{ENABLED} codex"))
    });
    pty.input("\t\x1b[A\t\x1b[B ");
    pty.text("○ claude-skill");
    // Closing and reopening sources still keeps the unsaved single-skill selection.
    pty.input("\t\x1b[B\t\x1b[A ");
    pty.wait_for("the sources preview finishes: claude disabled", |screen| {
        let text = screen.contents();
        selected_tab(screen, "Sources") && text.contains(&format!("{DISABLED} claude"))
    });
    pty.input(" ");
    pty.wait_for("the sources preview finishes: claude enabled", |screen| {
        let text = screen.contents();
        selected_tab(screen, "Sources") && text.contains(&format!("{ENABLED} claude"))
    });
    pty.input("\t\x1b[A\t");
    pty.text("○ claude-skill");
    std::fs::write(&settings_path, "invalid yaml").unwrap();
    pty.input(SAVE);
    pty.text("invalid YAML");
    pty.text("○ claude-skill");
    std::fs::write(&settings_path, &original).unwrap();
    pty.input(SAVE);
    pty.ready();
    pty.input(&"\x7f".repeat("/skills sources".len()));
    pty.input("check saved selection\r");
    let (request, body) = pty.request(&server);
    let system = body["messages"][0]["content"].as_str().unwrap();
    assert!(!system.contains("claude-skill"));
    assert!(system.contains("codex-skill"));
    final_reply(request, "selection-saved");
    pty.text("selection-saved");
    pty.ready();
    pty.input("\x03\x03");
    pty.finish();
    let mut pty = Pty::start_with_existing_files(home.path());
    pty.ready();
    pty.input("/skills\r");
    pty.wait_for("reopening shows All Skills by default", |screen| {
        selected_tab(screen, "All Skills")
    });
    pty.text("○ claude-skill");
    pty.text("✓ codex-skill");
    pty.resize(4, 20);
    pty.wait_for("the narrow window shows compact categories", |screen| {
        screen.contents().contains("All Skills")
    });
    pty.resize(30, 100);
    pty.wait_for("the full tabs are back", |screen| {
        selected_tab(screen, "All Skills")
    });
    pty.text("Skills");
    pty.input("\x03\x03");
    pty.finish();
    no_more(&server);
}
