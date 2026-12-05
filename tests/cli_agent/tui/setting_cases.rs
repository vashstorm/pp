use super::*;
use pp_config::config::{EditMode, IconMode, Theme, ToolStyle, read_settings};

fn setup_escape(pty: &mut Pty, expected_step: &str) {
    // Kitty's unambiguous Esc encoding cannot merge with the next key into an Alt sequence.
    pty.input("\x1b[27u");
    pty.text(expected_step);
}

#[test]
fn tui_first_setting_previews_then_saves_and_can_be_reopened() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let settings_path = config_path(root, "settings.yml");
    let mut pty = Pty::start_with_args_in_alt_screen(root, root, &[]);
    pty.wait_for("the first-run wizard", |screen| {
        screen.alternate_screen() && screen.contents().contains("1/3  Icon Style")
    });
    let before = read_settings(&settings_path).unwrap();
    pty.input("\x1b[B");
    pty.text("Live Preview · Default (Unicode)");
    pty.input("\r");
    pty.text("2/3  Color Theme");
    pty.input("\x1b[B");
    pty.text("Live Preview · Tokyo Night (Unicode)");
    pty.input("\r");
    pty.text("3/3  Tools");
    pty.input("\x1b[B");
    pty.text("Live Preview · Classic2 (Unicode)");
    pty.input("\r");
    pty.text("Review Appearance");
    pty.input("\x1b[D");
    pty.text("Live Preview · Classic2 (Unicode)");
    pty.input("\r");
    pty.text("Review Appearance");
    assert_eq!(read_settings(&settings_path).unwrap(), before);

    pty.input("\r");
    pty.ready();
    let saved = read_settings(&settings_path).unwrap();
    assert_eq!(saved.tui.icons, IconMode::Unicode);
    assert_eq!(saved.tui.theme, Theme::TokyoNight);
    assert_eq!(saved.tui.tool_style, ToolStyle::Classic2);
    pty.input("\x03");
    pty.finish();

    let mut restarted = Pty::start_with_existing_files(root);
    restarted.ready();
    restarted.input("/setup\r");
    restarted.text("Live Preview · Tokyo Night (Unicode)");
    restarted.input("\x1b[B");
    restarted.text("Live Preview · Tokyo Night (ASCII)");
    setup_escape(&mut restarted, "1/3  Icon Style");
    restarted.input("\r");
    restarted.text("2/3  Color Theme");
    setup_escape(&mut restarted, "2/3  Color Theme");
    restarted.input("\r");
    restarted.text("3/3  Tools");
    setup_escape(&mut restarted, "3/3  Tools");
    restarted.input("\r");
    restarted.text("Review Appearance");
    setup_escape(&mut restarted, "Review Appearance");
    restarted.input("\x1b[D");
    restarted.text("3/3  Tools");
    assert_eq!(read_settings(&settings_path).unwrap(), saved);
    restarted.input("\x03");
    restarted.finish();
}

#[test]
fn tui_first_setting_skip_is_remembered_after_init_config() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let init = std::process::Command::new(env!("CARGO_BIN_EXE_pp"))
        .env("HOME", root)
        .current_dir(root)
        .arg("init-config")
        .output()
        .unwrap();
    assert!(init.status.success(), "{init:?}");

    let mut first = Pty::start_with_args_in_alt_screen(root, root, &[]);
    first.text("Esc skip");
    first.input("\x1b[B");
    first.text("Live Preview · Default (Unicode)");
    first.input("\x1b");
    first.ready();
    assert_eq!(
        read_settings(&config_path(root, "settings.yml"))
            .unwrap()
            .tui
            .icons,
        IconMode::Nerd
    );
    first.input("\x03");
    first.finish();

    let mut restarted = Pty::start_with_existing_files(root);
    restarted.ready();
    restarted.input("\x03");
    restarted.finish();

    let mut explicit = Pty::start_with_args_in_alt_screen(root, root, &["/setup"]);
    explicit.text("1/3  Icon Style");
    explicit.input("\x03");
    explicit.finish();
}

#[test]
fn tui_setting_tabs_persist_general_and_revert_unsaved_theme() {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    let mut pty = Pty::start(&server, home.path());
    pty.ready();
    let settings_path = config_path(home.path(), "settings.yml");

    // 1. `/setting` opens General, switches `edit: replace -> hashline` and persists it to settings.yml.
    pty.input("/setting\r");
    pty.text("❯ Editing & Tools");
    pty.text("Edit mode");
    pty.input("\t");
    pty.text("❯ Edit mode");
    pty.input(" ");
    pty.wait_for("edit switches to hashline and is written to disk", |_| {
        read_settings(&settings_path).is_ok_and(|settings| settings.edit == EditMode::Hashline)
    });

    // 2. Press `→` to move through Roles and Themes and preview Unicode & ASCII (unsaved); after `←` returns to General the theme preview rolls back.
    pty.input("\x1b[C");
    pty.text("Override");
    pty.input("\x1b[C");
    pty.text("Live Preview · Default (Nerd Font)");
    pty.input("\t");
    pty.text("↑↓ preview");
    pty.input("\x1b[B");
    pty.text("Live Preview · Default (Unicode)");
    pty.input("\x1b[B");
    pty.text("Live Preview · Default (ASCII)");
    pty.input("\x1b[D");
    pty.text("Override");
    pty.input("\x1b[D");
    pty.text("❯ Editing & Tools");
    let saved = read_settings(&settings_path).unwrap();
    assert_eq!(
        (saved.tui.theme, saved.tui.icons),
        (Theme::Default, IconMode::Nerd)
    );

    // 3. Press `←` through Hooks to Skills, close Settings with Esc, and verify the saved config via `/config` after restarting.
    pty.input("\x1b[D");
    pty.text("No lifecycle hooks are configured.");
    pty.input("\x1b[D");
    pty.text("Inherit user skills");
    pty.input("\x1b");
    pty.ready();
    pty.input("\x03");
    pty.finish();

    let mut restarted = Pty::start_with_existing_files(home.path());
    restarted.ready();
    restarted.input("/config\r");
    restarted.text("❯ Editing & Tools");
    restarted.text("hashline");
    restarted.input("\x1b");
    restarted.ready();
    restarted.input("\x03");
    restarted.finish();
    no_more(&server);
}
