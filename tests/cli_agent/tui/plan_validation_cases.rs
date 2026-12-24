use super::*;

// Every external file fault is a separate session: it neither restores a snapshot nor executes the plan.
fn plan_tui_external_file_error_case(fault: &str) {
    let protocol = "response";
    let fixture = server();
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut pty = plan_start(&fixture, home.path(), project.path(), protocol);
    plan_enter(&mut pty, &fixture);
    plan_drive_ready(
        &mut pty,
        &fixture,
        home.path(),
        project.path(),
        protocol,
        "Plan before external file error",
        PLAN_TUI_BODY,
    );
    let path = plan_path(home.path(), project.path());
    match fault {
        "missing" => std::fs::remove_file(&path).unwrap(),
        "symlink" => {
            std::fs::write(project.path().join("outside-plan"), PLAN_TUI_BODY).unwrap();
            std::fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(project.path().join("outside-plan"), &path).unwrap();
        }
        "directory" => {
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
        }
        "invalid_utf8" => std::fs::write(&path, b"\xff\xfe").unwrap(),
        "oversized" => std::fs::write(&path, vec![b'x'; 262_145]).unwrap(),
        _ => unreachable!(),
    }
    plan_choose(&mut pty, 1);
    pty.wait_for("file validation failure keeps planning", |screen| {
        let text = cancel_normalize(screen);
        text.contains("Plan")
            && (text.contains("UTF-8")
                || (text.contains("regular") && text.contains("file"))
                || text.contains("Nosuchfile")
                || text.contains("toolarge")
                || text.contains("exceeds"))
    });
    no_more(&fixture);
    assert!(!project.path().join("canary.txt").exists());
    match fault {
        "missing" => assert!(!path.exists()),
        "symlink" => assert!(
            std::fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        ),
        "directory" => assert!(path.is_dir()),
        "invalid_utf8" => assert_eq!(std::fs::read(&path).unwrap(), b"\xff\xfe"),
        "oversized" => assert_eq!(std::fs::metadata(&path).unwrap().len(), 262_145),
        _ => unreachable!(),
    }
    pty.input("\x03\x03");
    pty.finish();
}

#[test]
fn plan_tui_external_file_missing_keeps_plan_and_never_executes() {
    plan_tui_external_file_error_case("missing");
}
