use super::super::*;
use super::{read_log, test_metadata, write_log};
use pp_config::models::Protocol;
use std::fs::{self, OpenOptions};

#[test]
fn whole_recompressed_sessions_and_subagents_resume_truncate_and_skip_locks() {
    use pp_core::jsonl_frame::{FrameEncoder, FrameLayout, inspect_frame_layout};
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, UNIX_EPOCH};

    let dir = tempfile::tempdir().unwrap();
    let sessions_dir = dir.path().join("sessions");
    let lock_dir = dir.path().join("locks");
    fs::create_dir_all(&sessions_dir).unwrap();
    fs::create_dir_all(&lock_dir).unwrap();
    let stats_db = dir.path().join("stats.db");
    let metadata = test_metadata(dir.path());

    // 1. Create a root session with two turns plus subagent session & events logs.
    let mut session = Session::new(
        "fixture".into(),
        Protocol::Completion,
        "system".into(),
        EditMode::Replace,
    );
    let mut journal = SessionJournal::with_locks(
        sessions_dir.clone(),
        lock_dir.clone(),
        pp_stats::Database::new(stats_db.clone()),
    );
    if let Session::Completion(request) = &mut session {
        request.messages.push(
            serde_json::from_value(serde_json::json!({"role":"user","content":"first question"}))
                .unwrap(),
        );
    }
    journal
        .sent(
            &metadata,
            (&session).into(),
            &WorkflowState::default(),
            Some("first question"),
            None,
        )
        .unwrap();
    journal.event(&AgentEvent::AssistantStarted);
    journal.event(&AgentEvent::AssistantFinished {
        text: "first answer".into(),
    });
    if let Session::Completion(request) = &mut session {
        request.messages.push(
            serde_json::from_value(
                serde_json::json!({"role":"assistant","content":"first answer"}),
            )
            .unwrap(),
        );
    }
    journal.commit((&session).into()).unwrap();
    let id = journal.id().unwrap().to_owned();
    let root_path = session_file_path(&sessions_dir, &id);
    let expected_root_text = read_log(&root_path);
    drop(journal);

    let subagents_dir = root_path.with_extension("subagents");
    let sub_sessions_dir = subagents_dir.join("sessions");
    fs::create_dir_all(&sub_sessions_dir).unwrap();
    let sub_id = "2026-10-17T01-02-03-00000000000000000000000000000099";
    let sub_path = session_file_path(&sub_sessions_dir, sub_id);
    write_log(
        &sub_path,
        &format!(
            "{}\n{}\n",
            serde_json::json!({"type":"session","id":sub_id,"timestamp":"2026-10-17T01:02:03Z","cwd":dir.path()}),
            serde_json::json!({"type":"message","id":"m1","parentId":null,"timestamp":"2026-10-17T01:02:03Z","message":{"role":"user","content":"sub task"}})
        ),
    );
    let events_path = subagents_dir.join("a1.events.zst");
    {
        let mut encoder = FrameEncoder::new();
        let mut f = File::create(&events_path).unwrap();
        for seq in 1..=3 {
            let line = format!(
                "{{\"generation\":1,\"sequence\":{seq},\"event\":{{\"assistant_started\":null}}}}\n"
            );
            f.write_all(encoder.encode(line.as_bytes()).unwrap())
                .unwrap();
        }
    }

    let root_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_111);
    let sub_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_222);
    let events_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_333);
    File::open(&root_path)
        .unwrap()
        .set_modified(root_mtime)
        .unwrap();
    File::open(&sub_path)
        .unwrap()
        .set_modified(sub_mtime)
        .unwrap();
    File::open(&events_path)
        .unwrap()
        .set_modified(events_mtime)
        .unwrap();

    // 2. While locked, recompression must skip both root and child logs.
    let active_lock = locks::SessionLock::acquire(&lock_dir, &id).unwrap();
    let root_meta = fs::symlink_metadata(&root_path).unwrap();
    assert_eq!(
        super::super::gc::recompress_kept_session(
            &sessions_dir,
            &lock_dir,
            &id,
            &root_path,
            &root_meta
        )
        .unwrap(),
        0
    );
    assert_eq!(
        inspect_frame_layout(&mut File::open(&root_path).unwrap()).unwrap(),
        FrameLayout::MultiFrame
    );
    drop(active_lock);
    // Delete the lock file so we also verify ephemeral locking leaves no stale lock behind.
    fs::remove_file(lock_dir.join(format!("{id}.lock"))).unwrap();

    // 3. Recompress root + subagent session + events log and preserve mtimes & 0600 permissions.
    let root_meta = fs::symlink_metadata(&root_path).unwrap();
    assert_eq!(
        super::super::gc::recompress_kept_session(
            &sessions_dir,
            &lock_dir,
            &id,
            &root_path,
            &root_meta
        )
        .unwrap(),
        3
    );
    assert!(!lock_dir.join(format!("{id}.lock")).exists());
    for (p, expected_mtime) in [
        (&root_path, root_mtime),
        (&sub_path, sub_mtime),
        (&events_path, events_mtime),
    ] {
        assert_eq!(
            inspect_frame_layout(&mut File::open(p).unwrap()).unwrap(),
            FrameLayout::SingleFrame
        );
        assert_eq!(fs::metadata(p).unwrap().modified().unwrap(), expected_mtime);
        assert_eq!(fs::metadata(p).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert_eq!(read_log(&root_path), expected_root_text);

    // Idempotent on second run.
    let root_meta = fs::symlink_metadata(&root_path).unwrap();
    assert_eq!(
        super::super::gc::recompress_kept_session(
            &sessions_dir,
            &lock_dir,
            &id,
            &root_path,
            &root_meta
        )
        .unwrap(),
        0
    );

    // 4. Resume the whole-frame session, append a new turn (mixed layout), then simulate a crash
    //    with a truncated trailing appended frame and verify clean recovery & tree view.
    let mut restored = load(&sessions_dir, &lock_dir, Some(&id), true, &stats_db).unwrap();
    let mut resumed_session = restored.checkpoint.session;
    if let Session::Completion(request) = &mut resumed_session {
        request.messages.push(
            serde_json::from_value(serde_json::json!({"role":"user","content":"second question"}))
                .unwrap(),
        );
    }
    restored
        .journal
        .sent(
            &metadata,
            (&resumed_session).into(),
            &WorkflowState::default(),
            Some("second question"),
            None,
        )
        .unwrap();
    restored.journal.event(&AgentEvent::AssistantStarted);
    restored.journal.event(&AgentEvent::AssistantFinished {
        text: "second answer".into(),
    });
    if let Session::Completion(request) = &mut resumed_session {
        request.messages.push(
            serde_json::from_value(
                serde_json::json!({"role":"assistant","content":"second answer"}),
            )
            .unwrap(),
        );
    }
    restored.journal.commit((&resumed_session).into()).unwrap();
    let tree = restored.journal.tree_view().unwrap();
    assert_eq!(tree.tree.nodes.len(), 4);
    drop(restored.journal);

    assert_eq!(
        inspect_frame_layout(&mut File::open(&root_path).unwrap()).unwrap(),
        FrameLayout::MultiFrame
    );

    // Append a truncated trailing frame onto the mixed file and verify load+append heals it cleanly.
    let valid_len = fs::metadata(&root_path).unwrap().len();
    {
        let mut encoder = FrameEncoder::new();
        let partial = encoder.encode(b"{\"partial\":true}\n").unwrap();
        let mut f = OpenOptions::new().append(true).open(&root_path).unwrap();
        f.write_all(&partial[..partial.len() / 2]).unwrap();
    }
    // Truncated kept file is left untouched by recompress_kept_session.
    let trunc_bytes = fs::read(&root_path).unwrap();
    let trunc_meta = fs::symlink_metadata(&root_path).unwrap();
    assert_eq!(
        super::super::gc::recompress_kept_session(
            &sessions_dir,
            &lock_dir,
            &id,
            &root_path,
            &trunc_meta
        )
        .unwrap(),
        0
    );
    assert_eq!(fs::read(&root_path).unwrap(), trunc_bytes);

    let mut healed = load(&sessions_dir, &lock_dir, Some(&id), true, &stats_db).unwrap();
    healed.journal.think(ThinkLevel::High).unwrap();
    assert!(fs::metadata(&root_path).unwrap().len() > valid_len);
    drop(healed.journal);
    let final_log = read_log(&root_path);
    assert!(final_log.contains("first question"));
    assert!(final_log.contains("second answer"));
    assert!(final_log.contains("thinking_level_change"));
}
