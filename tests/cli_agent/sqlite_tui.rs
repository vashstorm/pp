#[test]
fn sqlite_input_history_survives_restart_with_original_text_and_pages() {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    std::fs::write(config_path(home.path(), "settings.yml"), fixture_settings()).unwrap();
    std::fs::write(config_path(home.path(), "models.yml"), fixture_models(&server)).unwrap();
    let original = "sqlite multiline original\nsecond line retained";
    let mut first = Pty::start_with_args(a.path(), home.path(), &["--yolo"]);
    first.ready_model("fixture/primary");
    first.input(&format!("\x1b[200~{original}\x1b[201~\r"));
    let (request, body) = first.request(&server);
    assert_eq!(body["messages"].as_array().unwrap().last().unwrap()["content"], original);
    final_reply(request, "sqlite-input-accepted");
    first.text("sqlite-input-accepted");
    first.ready();
    first.input("/help\r");
    first.text("Session & History");
    first.input("\x1b");
    first.text("sqlite-input-accepted");
    first.input("!printf sqlite-shell\r");
    bang_shell_wait_footer(&mut first, "SQLite shell finished normally");
    bang_shell_wait_done(&mut first);
    first.input("\x03\x03");
    first.finish();

    let mut second = Pty::start_with_args(b.path(), home.path(), &[]);
    second.ready_model("fixture/primary");
    second.input("sqlite draft retained");
    second.draft("sqlite draft retained");
    second.input("\x1b[A");
    second.draft("printf sqlite-shell");
    second.input("\x1b[A");
    second.draft("/help");
    second.input("\x1b[A");
    second.wait_for("the original multiline input is restored after restart", |screen| {
        let rows: Vec<_> = screen.rows(0, screen.size().1.get()).collect();
        rows.iter().rposition(|line| line.starts_with('❯')).is_some_and(|index| {
            rows[index].trim_start_matches('❯').trim() == "sqlite multiline original"
                && rows.get(index + 1).is_some_and(|line| line.trim() == "second line retained")
        })
    });
    second.input("\x1b[B\x1b[B\x1b[B\x1b[B");
    second.draft("sqlite draft retained");
    second.input("\x03\x03");
    second.finish();

    let path = config_path(home.path(), "history.db");
    let mut database = rusqlite::Connection::open(&path).unwrap();
    for text in [original, "/help", "!printf sqlite-shell"] {
        let events: i64 = database.query_row(
            "SELECT COUNT(*) FROM input_history WHERE text=?1",
            [text], |row| row.get(0),
        ).unwrap();
        assert_eq!(events, 1, "an accepted input must be saved exactly once");
    }
    {
        let transaction = database.transaction().unwrap();
        for index in 0..197 {
            transaction.execute(
                "INSERT INTO input_history(text,created_at_ms) VALUES (?1,?2)",
                rusqlite::params![format!("sqlite-page-{index}"), index],
            ).unwrap();
        }
        transaction.commit().unwrap();
    }
    drop(database);
    let mut paged = Pty::start_with_args(a.path(), home.path(), &[]);
    paged.ready_model("fixture/primary");
    paged.input("sqlite draft retained");
    paged.draft("sqlite draft retained");
    paged.input("\x1b[A");
    paged.draft("sqlite-page-196");
    paged.input(&"\x1b[A".repeat(99));
    paged.draft("sqlite-page-97");
    paged.input("\x1b[A");
    paged.draft("sqlite-page-96");
    paged.input(&"\x1b[B".repeat(101));
    paged.draft("sqlite draft retained");
    paged.input("\x01\x0b/help\r");
    paged.text("Session & History");
    paged.input("\x1b");
    paged.text("Paper Plane");
    paged.input("\x03\x03");
    paged.finish();

    let mut shared = Pty::start_with_args(b.path(), home.path(), &[]);
    shared.ready_model("fixture/primary");
    shared.input("\x1b[A");
    shared.draft("/help");
    shared.input("\x1b[A");
    shared.draft("sqlite-page-196");
    shared.input("\x03\x03");
    shared.finish();
    let database = rusqlite::Connection::open(&path).unwrap();
    let (total, oldest): (i64, String) = database.query_row(
        "SELECT COUNT(*), (SELECT text FROM input_history ORDER BY id LIMIT 1) FROM input_history",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(total, 200);
    assert_eq!(oldest, "/help");
    no_more(&server);
}
