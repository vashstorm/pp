use super::*;
use std::fs;

fn gc_counts(output: &Output) -> Vec<Vec<u64>> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            line.split(|character: char| !character.is_ascii_digit())
                .filter(|field| !field.is_empty())
                .map(|field| field.parse().unwrap())
                .collect()
        })
        .collect()
}

#[test]
fn gc_reports_progress_before_log_cleanup_finishes() {
    use crate::streaming::{LiveCli, Pipe};
    use rustix::fs::{FlockOperation, flock};

    let home = tempfile::tempdir().unwrap();
    let logs = home.path().join(".pp/logs");
    fs::create_dir_all(&logs).unwrap();
    let expired = logs.join("pp.2000-01-01.1.log");
    fs::write(&expired, "expired log").unwrap();
    let lock = fs::File::create(logs.join(".lock")).unwrap();
    flock(&lock, FlockOperation::LockExclusive).unwrap();

    let mut cli = LiveCli::new(Cli::spawn(home.path(), &["gc"], &[]));
    cli.wait_for(Pipe::Stderr, "[6/6] Cleaning logs");
    let progress = cli.text(Pipe::Stderr);
    let mut lines = progress.lines();
    for stage in 1..=5 {
        for percent in ["0%", "100%"] {
            let line = lines.next().unwrap();
            assert!(line.starts_with(&format!("[{stage}/6]")), "{progress}");
            assert_eq!(line.split_whitespace().last(), Some(percent), "{progress}");
        }
    }
    assert!(!lines.any(|line| line.contains("100%")), "{progress}");
    assert!(expired.is_file());

    drop(lock);
    let output = cli.finish();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!expired.exists());
    let progress = String::from_utf8_lossy(&output.stderr);
    assert!(!progress.contains(['\r', '\x1b']));
    assert!(progress.trim_end().ends_with("100%  1/1"), "{progress}");
    assert_eq!(gc_counts(&output)[0], [1, 1, 0]);
}

#[test]
fn gc_reports_orphan_progress_and_stops_at_a_failed_stage() {
    let home = tempfile::tempdir().unwrap();
    let sessions = home.path().join(".pp/agent/sessions");
    for index in 1..=2 {
        fs::create_dir_all(sessions.join(format!("2026-10-17T01-02-03-{index:032x}"))).unwrap();
    }
    let target = home.path().join("other-logs");
    fs::create_dir(&target).unwrap();
    std::os::unix::fs::symlink(target, home.path().join(".pp/logs")).unwrap();

    let output = Cli::spawn(home.path(), &["gc"], &[]).finish();
    assert!(!output.status.success());
    let progress = String::from_utf8_lossy(&output.stderr);
    let orphans = progress
        .lines()
        .filter(|line| line.starts_with("[3/6]"))
        .collect::<Vec<_>>();
    assert_eq!(orphans.len(), 3, "{progress}");
    assert!(orphans[1].ends_with("50%  1/2"), "{progress}");
    assert!(orphans[2].ends_with("100%  2/2"), "{progress}");
    let logs = progress
        .lines()
        .filter(|line| line.starts_with("[6/6]"))
        .collect::<Vec<_>>();
    assert_eq!(logs.len(), 1, "{progress}");
    assert_eq!(logs[0].split_whitespace().last(), Some("0%"));
}

#[test]
fn gc_removes_expired_sessions_and_owned_data_but_preserves_live_and_recent_sessions() {
    use pp_config::config::HookEvent;
    use pp_core::cancellation::CancellationToken;
    use pp_runtime::history::Store;
    use rustix::fs::{FlockOperation, flock};
    use std::{
        os::unix::fs::symlink,
        time::{Duration, SystemTime},
    };

    let home = tempfile::tempdir().unwrap();
    let agent = home.path().join(".pp/agent");
    let sessions = agent.join("sessions");
    let locks = home.path().join(".pp/run/sessions");
    let logs = home.path().join(".pp/logs");
    for dir in [&sessions, &locks, &logs] {
        fs::create_dir_all(dir).unwrap();
    }
    let day = chrono::Local::now().format("%Y-%m-%d");
    let expired = format!("{day}T12-00-00-{:032x}", 1);
    let live = format!("{day}T12-00-00-{:032x}", 2);
    let recent = format!("{day}T12-00-00-{:032x}", 3);
    let old = SystemTime::now() - Duration::from_secs(10 * 24 * 60 * 60);
    for (id, text) in [
        (&expired, "expiredneedle"),
        (&live, "liveneedle"),
        (&recent, "recentneedle"),
    ] {
        let path = sessions.join(format!("{id}.zst"));
        let header =
            json!({"type":"session","id":id,"timestamp":"2026-10-17T01:02:03Z","cwd":home.path()});
        let message = json!({"type":"message","message":{"role":"user","content":text}});
        write_session_text(&path, &format!("{header}\n{message}\n"));
        if id != &recent {
            fs::File::open(&path).unwrap().set_modified(old).unwrap();
        }
        let artifact = sessions.join(id);
        fs::create_dir(&artifact).unwrap();
        fs::write(artifact.join("1.bash.log"), text).unwrap();
        fs::write(logs.join(format!("prompt-debug.{id}")), text).unwrap();
    }
    let journal = sessions.join(format!("{expired}.zst"));
    let live_journal = sessions.join(format!("{live}.zst"));
    let expired_lock = locks.join(format!("{expired}.lock"));
    fs::File::create(&expired_lock).unwrap();
    let live_lock = fs::File::create(locks.join(format!("{live}.lock"))).unwrap();
    live_lock.set_modified(old).unwrap();
    flock(&live_lock, FlockOperation::NonBlockingLockExclusive).unwrap();
    let symlink_path = sessions.join(format!("{day}T12-00-00-{:032x}.zst", 4));
    symlink(&live_journal, &symlink_path).unwrap();

    let subagents = journal.with_extension("subagents");
    let child = subagents.join("sessions/child.zst");
    fs::create_dir_all(child.parent().unwrap()).unwrap();
    fs::write(&child, "child journal").unwrap();
    for name in [
        "registry.json",
        "a1.session.json",
        "a1.events.zst",
        "r1.result.json",
    ] {
        fs::write(subagents.join(name), "child state").unwrap();
    }
    let recovery = subagents.join("a1.worktree");
    fs::create_dir(&recovery).unwrap();
    fs::write(recovery.join("unsaved.txt"), "recover me").unwrap();
    fs::write(subagents.join("a1.patch"), "keep this patch").unwrap();
    let adjacent = subagents.join("sessions-other/adjacent.zst");

    let history_path = agent.join("history.db");
    let mut history = Store::open(&history_path).unwrap();
    history
        .sync_sessions(&sessions, &CancellationToken::new())
        .unwrap();
    history.set_session_pinned(&expired, true).unwrap();
    history
        .append_input_images("independent input", &[], 10)
        .unwrap();
    assert_eq!(
        history.search_sessions(None, "expiredneedle").unwrap()[0].id,
        expired
    );

    let now = chrono::Utc::now().timestamp_millis();
    let old_ms = now - 10 * 24 * 60 * 60 * 1000;
    let stats = pp_stats::Database::new(home.path().join(".pp/stats/stats.db"));
    for (session_file, timestamp) in [
        (&journal, now),
        (&child, now),
        (&live_journal, now),
        (&adjacent, now),
        (&journal, old_ms),
    ] {
        pp_stats::hook(
            &stats,
            &pp_stats::HookRun {
                session_file,
                cwd: home.path(),
                event: HookEvent::Stop,
                tool: None,
                status: pp_stats::HookStatus::Ok,
                modified: false,
                timestamp,
                duration_ms: 1.0,
            },
        );
    }
    let db = database(home.path());
    for (id, file, timestamp) in [
        (1, &journal, now),
        (2, &child, now),
        (3, &live_journal, now),
        (4, &adjacent, now),
        (5, &journal, old_ms),
    ] {
        db.execute(
            "INSERT INTO requests(id,request_key,timestamp,model,provider,model_reference,api,project,cwd,purpose,duration_ms,status,session_file)
             VALUES (?1,?1,?2,'m','p','p/m','completion','project','/project','task',1,'ok',?3)",
            rusqlite::params![id, timestamp, file.to_str().unwrap()],
        ).unwrap();
        db.execute(
            "INSERT INTO request_contexts(request_id,request_json) VALUES (?1,'{}')",
            [id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO request_tools(request_id,tool,args_chars) VALUES (?1,'read',12)",
            [id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO tool_calls(id,request_key,session_file,call_id,tool,timestamp,status,duration_ms)
             VALUES (?1,?1,?2,?3,'read',?4,'ok',1)",
            rusqlite::params![id, file.to_str().unwrap(), format!("call-{id}"), timestamp],
        ).unwrap();
    }

    let recent_journal = sessions.join(format!("{recent}.zst"));
    let recent_before_records = records(&recent_journal);
    let recent_mtime = fs::metadata(&recent_journal).unwrap().modified().unwrap();
    let live_before_bytes = fs::read(&live_journal).unwrap();

    let output = Cli::spawn(home.path(), &["gc", "7"], &[]).finish();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let progress = String::from_utf8_lossy(&output.stderr);
    for (stage, expected) in [
        (2, &[0, 33, 66, 100][..]),
        (4, &[0, 50, 100][..]),
        (5, &[0, 16, 33, 50, 66, 83, 100][..]),
        (6, &[0, 50, 100][..]),
    ] {
        let percentages = progress
            .lines()
            .filter(|line| line.starts_with(&format!("[{stage}/6]")))
            .map(|line| {
                line.split_whitespace()
                    .find_map(|word| word.strip_suffix('%'))
                    .unwrap()
                    .parse::<u8>()
                    .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(percentages, expected, "{progress}");
    }
    assert!(
        progress.contains("100%  3/3  removed=1 recompressed=1"),
        "{progress}"
    );
    assert_eq!(
        gc_counts(&output),
        [
            vec![3, 1, 2],
            vec![5, 1, 4],
            vec![2, 1, 1],
            vec![3, 1, 2],
            vec![1, 1]
        ]
    );
    assert_eq!(
        pp_core::jsonl_frame::inspect_frame_layout(&mut fs::File::open(&recent_journal).unwrap())
            .unwrap(),
        pp_core::jsonl_frame::FrameLayout::SingleFrame
    );
    assert_eq!(records(&recent_journal), recent_before_records);
    assert_eq!(
        fs::metadata(&recent_journal).unwrap().modified().unwrap(),
        recent_mtime
    );
    assert_eq!(fs::read(&live_journal).unwrap(), live_before_bytes);
    let second_gc = Cli::spawn(home.path(), &["gc", "7"], &[]).finish();
    assert!(second_gc.status.success());
    let second_stdout = String::from_utf8_lossy(&second_gc.stdout);
    assert!(!second_stdout.contains("Recompressed:"));
    assert!(!second_stdout.contains("Orphans:"));
    assert!(!journal.exists());
    assert!(!expired_lock.exists());
    assert!(!sessions.join(&expired).exists());
    assert!(!subagents.join("sessions").exists());
    for name in [
        "registry.json",
        "a1.session.json",
        "a1.events.zst",
        "r1.result.json",
    ] {
        assert!(!subagents.join(name).exists(), "{name}");
    }
    assert_eq!(
        fs::read_to_string(recovery.join("unsaved.txt")).unwrap(),
        "recover me"
    );
    assert_eq!(
        fs::read_to_string(subagents.join("a1.patch")).unwrap(),
        "keep this patch"
    );
    assert!(symlink_path.symlink_metadata().unwrap().is_symlink());
    for id in [&live, &recent] {
        assert!(sessions.join(format!("{id}.zst")).is_file());
        assert!(sessions.join(id).join("1.bash.log").is_file());
        assert!(logs.join(format!("prompt-debug.{id}")).is_file());
    }
    assert!(!logs.join(format!("prompt-debug.{expired}")).exists());
    assert!(
        history
            .search_sessions(None, "expiredneedle")
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        history.search_sessions(None, "liveneedle").unwrap()[0].id,
        live
    );
    assert_eq!(
        history.load_inputs(None, 10).unwrap()[0].text,
        "independent input"
    );
    let history_db = Connection::open(history_path).unwrap();
    let pending_pins: i64 = history_db
        .query_row("SELECT COUNT(*) FROM session_pins", [], |r| r.get(0))
        .unwrap();
    assert_eq!(pending_pins, 0);
    // Session cleanup deletes only `request_contexts` for the expired session while preserving
    // non-expired metrics rows; time-based GC deletes the expired row (`id=5`) across all tables.
    let context_ids: Vec<i64> = db
        .prepare("SELECT request_id FROM request_contexts ORDER BY request_id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(context_ids, [3, 4], "request_contexts");
    for (table, column) in [
        ("requests", "id"),
        ("request_tools", "request_id"),
        ("tool_calls", "id"),
        ("hook_runs", "id"),
    ] {
        let ids: Vec<i64> = db
            .prepare(&format!("SELECT {column} FROM {table} ORDER BY {column}"))
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(ids, [1, 2, 3, 4], "{table}");
    }
}

#[test]
fn gc_recompresses_sessions_and_resuming_appends_cleanly_for_both_protocols() {
    use pp_core::jsonl_frame::{FrameLayout, inspect_frame_layout};

    for is_response in [false, true] {
        let server = server();
        let home = tempfile::tempdir().unwrap();
        let models = if is_response {
            response_models(&server, Some("response"))
        } else {
            fixture_models(&server)
        };
        let path_target = if is_response {
            "/v1/responses"
        } else {
            "/v1/chat/completions"
        };
        let reply = |req: CapturedRequest, text: &str| {
            if is_response {
                response_final(req, text);
            } else {
                final_reply(req, text);
            }
        };

        // 1. First turn: creates a multi-frame per-record `.zst` session.
        let cli = Cli::start_with(
            home.path(),
            Some("first prompt"),
            fixture_settings(),
            &models,
        );
        let (req1, _) = receive_at(&server, path_target);
        reply(req1, "first answer");
        let out1 = cli.finish();
        assert!(
            out1.status.success(),
            "{}",
            String::from_utf8_lossy(&out1.stderr)
        );
        assert_eq!(out1.stdout, b"first answer\n");

        let sessions_dir = home.path().join(".pp/agent/sessions");
        let session_file = fs::read_dir(&sessions_dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.extension().and_then(|e| e.to_str()) == Some("zst"))
            .expect("saved session file");
        let id = session_file
            .file_stem()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            inspect_frame_layout(&mut fs::File::open(&session_file).unwrap()).unwrap(),
            FrameLayout::MultiFrame
        );
        let before_text = session_text(&session_file);
        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();

        // 2. `pp gc` recompresses the kept session to a single frame while preserving mtime & content.
        let gc1 = Cli::spawn(home.path(), &["gc"], &[]).finish();
        assert!(
            gc1.status.success(),
            "{}",
            String::from_utf8_lossy(&gc1.stderr)
        );
        assert!(
            String::from_utf8_lossy(&gc1.stdout).contains("Recompressed:    sessions=1, files=1"),
            "{}",
            String::from_utf8_lossy(&gc1.stdout)
        );
        assert_eq!(
            inspect_frame_layout(&mut fs::File::open(&session_file).unwrap()).unwrap(),
            FrameLayout::SingleFrame
        );
        assert_eq!(session_text(&session_file), before_text);
        assert_eq!(
            fs::metadata(&session_file).unwrap().modified().unwrap(),
            mtime
        );

        // 3. Resume and continue writing -> appends single-record frames onto the archived frame.
        let cli2 = Cli::start_env(
            home.path(),
            home.path(),
            &["-r", &id, "-p", "second prompt"],
            &[],
        );
        let (req2, body2) = receive_at(&server, path_target);
        let serialized_body2 = body2.to_string();
        assert!(serialized_body2.contains("first prompt"));
        assert!(serialized_body2.contains("first answer"));
        assert!(serialized_body2.contains("second prompt"));
        reply(req2, "second answer");
        let out2 = cli2.finish();
        assert!(
            out2.status.success(),
            "{}",
            String::from_utf8_lossy(&out2.stderr)
        );
        assert_eq!(out2.stdout, b"second answer\n");
        assert_eq!(
            inspect_frame_layout(&mut fs::File::open(&session_file).unwrap()).unwrap(),
            FrameLayout::MultiFrame
        );

        // 4. Second `pp gc` re-packs the mixed frames back into a single frame, then resume again.
        let gc2 = Cli::spawn(home.path(), &["gc"], &[]).finish();
        assert!(
            gc2.status.success(),
            "{}",
            String::from_utf8_lossy(&gc2.stderr)
        );
        assert!(
            String::from_utf8_lossy(&gc2.stdout).contains("Recompressed:    sessions=1, files=1"),
            "{}",
            String::from_utf8_lossy(&gc2.stdout)
        );
        assert_eq!(
            inspect_frame_layout(&mut fs::File::open(&session_file).unwrap()).unwrap(),
            FrameLayout::SingleFrame
        );

        let cli3 = Cli::start_env(
            home.path(),
            home.path(),
            &["-r", &id, "-p", "third prompt"],
            &[],
        );
        let (req3, body3) = receive_at(&server, path_target);
        let serialized_body3 = body3.to_string();
        assert!(serialized_body3.contains("first answer"));
        assert!(serialized_body3.contains("second answer"));
        assert!(serialized_body3.contains("third prompt"));
        reply(req3, "third answer");
        let out3 = cli3.finish();
        assert!(
            out3.status.success(),
            "{}",
            String::from_utf8_lossy(&out3.stderr)
        );
        assert_eq!(out3.stdout, b"third answer\n");
        no_more(&server);
    }
}
