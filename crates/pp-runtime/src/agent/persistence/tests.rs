use super::format::Message;
use super::listing::ID_TIME_FORMAT;
use super::*;
use axum::{body::Body, response::Response};
use chrono::{DateTime, Local};
use pp_config::models::Protocol;
use pp_core::session_jsonl::Reader as SessionReader;
use pp_test_support::TestServer;
use std::fs;
use std::fs::OpenOptions;
use std::io::BufReader;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::UNIX_EPOCH;

#[test]
fn journal_write_creation_corruption_and_lock_boundaries() {
    {
        use pp_core::cancellation::CancellationToken;
        use pp_tools::ToolPolicy;
        use pp_tools::Tools;
        for protocol in [Protocol::Completion, Protocol::Response] {
            let dir = tempfile::tempdir().unwrap();
            let tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
            let workflow = WorkflowState::default();
            let token = CancellationToken::new();
            let mut session = Session::new(
                "fixture".into(),
                protocol,
                "system".into(),
                EditMode::Replace,
            );
            let metadata = Metadata {
                role_route: None,
                cwd: dir.path(),
                model_reference: "fixture/primary",
                think_level: ThinkLevel::None,
                edit_mode: EditMode::Replace,
                tool_limits: ToolLimits::default(),
                base_system: "system",
                prompt_source: None,
            };
            let mut journal = SessionJournal::new(dir.path().join("sessions"));
            journal
                .sent(
                    &metadata,
                    (&session).into(),
                    &workflow,
                    Some("wait test"),
                    None,
                )
                .unwrap();
            let path = dir
                .path()
                .join("sessions")
                .join(format!("{}.zst", journal.id().unwrap()));
            let execute = |name: &str, args: &str| {
                tools.execute(
                    name,
                    args,
                    name,
                    ToolPolicy::Execute {
                        workflow: &workflow,
                    },
                    &token,
                    &mut |_| {},
                )
            };
            execute(
                "bash",
                r#"{"command":"printf 'unacknowledged-output'","mode":"background"}"#,
            );
            let result = execute("wait", r#"{"timeout_ms":5000}"#);
            let value: serde_json::Value = serde_json::from_str(&result.output).unwrap();
            assert_eq!(
                value["background_results"][0]["output"],
                "unacknowledged-output"
            );
            journal.use_read_only_file(&path);
            super::super::append_user_to(&mut session, "force a native append");
            let committed = journal
                .commit((&session).into())
                .and_then(|()| tools.commit_wait_results());
            assert!(committed.is_err());
            // The next batch releases the reservation and can still read the same completion
            // result: a failed commit never confirms consumption early.
            tools.start_wait_batch();
            let again: serde_json::Value =
                serde_json::from_str(&execute("wait", "{}").output).unwrap();
            assert_eq!(
                again["background_results"][0]["output"],
                "unacknowledged-output"
            );
        }
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("sessions");
        fs::write(&blocked, "not a directory").unwrap();
        let session = Session::new(
            "fixture".into(),
            Protocol::Response,
            "system".into(),
            EditMode::Replace,
        );
        let metadata = Metadata {
            role_route: None,
            cwd: dir.path(),
            model_reference: "fixture/primary",
            think_level: ThinkLevel::None,
            edit_mode: EditMode::Replace,
            tool_limits: ToolLimits::default(),
            base_system: "system",
            prompt_source: None,
        };
        let mut journal = SessionJournal::new(blocked.clone());
        let error = journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                Some("task"),
                None,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("persisting session"));
        assert_eq!(journal.check().unwrap_err().to_string(), error);
        assert!(journal.id().is_none());
        assert_eq!(fs::read_to_string(blocked).unwrap(), "not a directory");
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::new(
            "fixture".into(),
            Protocol::Completion,
            "system".into(),
            EditMode::Replace,
        );
        let metadata = Metadata {
            role_route: None,
            cwd: dir.path(),
            model_reference: "fixture/primary",
            think_level: ThinkLevel::None,
            edit_mode: EditMode::Replace,
            tool_limits: ToolLimits::default(),
            base_system: "system",
            prompt_source: None,
        };
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                None,
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        assert!(
            load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false)
                .err()
                .unwrap()
                .to_string()
                .contains("already in use")
        );
        drop(journal);
        let path = dir.path().join(format!("{id}.zst"));
        let next_line = read_log(&path).lines().count() + 1;
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"invalid\n")
            .unwrap();
        let error = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false)
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains(&format!("line {next_line}")));
    }
}

#[test]
fn session_id_validation_and_collision_preserves_existing_file() {
    for time in ["2026-10-17T01-02-03", "2024-02-29T23-59-59"] {
        assert!(validate_id(&format!("{time}-{}", "0123456789abcdef".repeat(2))).is_ok());
    }
    for time in [
        "1700000000000",
        "2026-02-29T01-02-03",
        "2026-04-31T01-02-03",
        "2026-13-17T01-02-03",
        "2026-10-17T24-02-03",
        "2026-10-17T01-60-03",
        "2026-10-17T01:02:03",
        "2026-10-17t01-02-03",
        "2026-1-17T01-02-03",
        "../2026-10-17T01-02-03",
    ] {
        assert!(
            validate_id(&format!("{time}-{}", "00".repeat(16))).is_err(),
            "{time}"
        );
    }
    for random in [
        "0123456789ABCDEF0123456789ABCDEF",
        "0123456789abcdef0123456789abcde",
        "0123456789abcdef0123456789abcdeg",
        "0123456789abcdef0123456789abcdef/../escape",
    ] {
        assert!(validate_id(&format!("2026-10-17T01-02-03-{random}")).is_err());
    }

    let dir = tempfile::tempdir().unwrap();
    let time = DateTime::from_timestamp_millis(42)
        .unwrap()
        .with_timezone(&Local)
        .format(ID_TIME_FORMAT)
        .to_string();
    let path = dir.path().join(format!("{time}-{}.zst", "00".repeat(16)));
    fs::write(&path, "original").unwrap();
    let _held = SessionLock::acquire(
        &dir.path().join(".locks"),
        &format!("{time}-{}", "00".repeat(16)),
    )
    .unwrap();
    let mut candidate = 0;
    let active = create(dir.path(), &dir.path().join(".locks"), 42, || {
        let bytes = [candidate; 16];
        candidate += 1;
        Ok(bytes)
    })
    .unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "original");
    assert_eq!(active.id, format!("{time}-{}", "01".repeat(16)));
}

#[test]
fn deletion_rejects_locked_sessions_symlinks_and_invalid_ids() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let stats_path = dir.path().join(".stats/stats.db");
    let stats = pp_stats::Database::new(stats_path.clone());
    let history_path = dir.path().join("history.db");
    let locks = dir.path().join(".locks");
    let id = format!("2026-10-17T01-02-03-{}", "a".repeat(32));
    let link_id = format!("2026-10-17T01-02-03-{}", "b".repeat(32));
    let path = dir.path().join(format!("{id}.zst"));
    let header = serde_json::json!({"type":"session","version":3,"id":id,"timestamp":"2026-10-17T01:02:03Z","cwd":dir.path()});
    let user =
        serde_json::json!({"type":"message","message":{"role":"user","content":"delete me"}});
    write_log(&path, &format!("{header}\n{user}\n"));
    let artifacts = dir.path().join(&id);
    fs::create_dir(&artifacts).unwrap();
    fs::write(artifacts.join("0.bash.log"), "saved output").unwrap();
    let subagents = path.with_extension("subagents");
    fs::create_dir_all(subagents.join("sessions")).unwrap();
    fs::write(subagents.join("sessions/child.zst"), "child").unwrap();
    fs::write(subagents.join("registry.json"), "{}").unwrap();
    fs::create_dir(subagents.join("a1.worktree")).unwrap();
    fs::write(subagents.join("a1.worktree/keep.txt"), "keep").unwrap();

    let mut history = crate::history::Store::open(&history_path).unwrap();
    history
        .sync_sessions(dir.path(), &pp_core::cancellation::CancellationToken::new())
        .unwrap();
    history.set_session_pinned(&id, true).unwrap();
    history.append_input("keep input", 10).unwrap();
    drop(history);

    let child_path = subagents.join("sessions/child.zst");
    for (idx, session_file) in [&path, &child_path].into_iter().enumerate() {
        pp_stats::hook(
            &stats,
            &pp_stats::HookRun {
                session_file,
                cwd: dir.path(),
                event: pp_config::config::HookEvent::Stop,
                tool: None,
                status: pp_stats::HookStatus::Ok,
                modified: false,
                timestamp: 1000,
                duration_ms: 1.0,
            },
        );
        let context = pp_stats::RequestContext {
            database: stats.clone(),
            model_reference: "fixture/primary".into(),
            cwd: dir.path().to_path_buf(),
            purpose: if idx == 0 { "task" } else { "subagent" },
            session_file: Some(session_file.to_path_buf()),
            unlinked_requests: None,
            first_request: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            skills: Vec::new(),
        };
        let mut obs = pp_stats::Observation::new();
        obs.request_context = context.capture(&serde_json::json!({"prompt": "delete me"}));
        let outcome: Result<()> = Ok(());
        assert!(
            pp_stats::save(
                &context,
                "fixture-model",
                "completion",
                obs,
                std::time::Instant::now(),
                &outcome,
            )
            .is_some()
        );
    }

    let guard = SessionLock::acquire(&locks, &id).unwrap();
    assert!(
        delete(dir.path(), &locks, &stats, &history_path, &id)
            .unwrap_err()
            .to_string()
            .contains("already in use")
    );
    assert!(path.is_file());
    assert!(artifacts.exists());
    drop(guard);

    let link = dir.path().join(format!("{link_id}.zst"));
    symlink(&path, &link).unwrap();
    assert!(delete(dir.path(), &locks, &stats, &history_path, &link_id).is_err());
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert!(delete(dir.path(), &locks, &stats, &history_path, "../escape").is_err());

    // When intermediate cleanup fails (for example an artifact contains a symlink), the main
    // journal file must survive so cleanup can be retried.
    let sentinel = dir.path().join("sentinel");
    fs::write(&sentinel, "untouched").unwrap();
    let bad_artifact = artifacts.join("1.bash.log");
    symlink(&sentinel, &bad_artifact).unwrap();
    assert!(delete(dir.path(), &locks, &stats, &history_path, &id).is_err());
    assert!(path.is_file());
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "untouched");
    fs::remove_file(bad_artifact).unwrap();

    delete(dir.path(), &locks, &stats, &history_path, &id).unwrap();
    assert!(!path.exists());
    assert!(!artifacts.exists());
    assert!(!locks.join(format!("{id}.lock")).exists());
    assert!(!subagents.join("sessions").exists());
    assert!(!subagents.join("registry.json").exists());
    assert_eq!(
        fs::read_to_string(subagents.join("a1.worktree/keep.txt")).unwrap(),
        "keep"
    );

    let history = crate::history::Store::open(&history_path).unwrap();
    assert!(
        history
            .search_sessions(None, "delete me")
            .unwrap()
            .is_empty()
    );
    assert_eq!(history.load_inputs(None, 10).unwrap().len(), 1);
    let pin_count: i64 = rusqlite::Connection::open(&history_path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM session_pins", [], |r| r.get(0))
        .unwrap();
    assert_eq!(pin_count, 0);

    let stats_conn = rusqlite::Connection::open(&stats_path).unwrap();
    let context_count: i64 = stats_conn
        .query_row("SELECT COUNT(*) FROM request_contexts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(context_count, 0);
    let request_count: i64 = stats_conn
        .query_row("SELECT COUNT(*) FROM requests", [], |r| r.get(0))
        .unwrap();
    assert_eq!(request_count, 2);
    let hook_count: i64 = stats_conn
        .query_row("SELECT COUNT(*) FROM hook_runs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(hook_count, 2);
    assert!(delete(dir.path(), &locks, &stats, &history_path, &id).is_err());
}

#[test]
fn listing_preview_sorting_headers_and_isolation_boundaries() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    {
        let dir = tempfile::tempdir().unwrap();
        let id = format!("2026-10-17T01-02-03-{}", "a".repeat(32));
        let path = dir.path().join(format!("{id}.zst"));
        let header = serde_json::json!({"type":"session", "version":3, "id":id,
                "timestamp":"2026-10-17T01:02:03Z", "cwd":"/project"});
        let mut data = format!(
            "{header}\n{}\n{}\n",
            serde_json::json!({"type":"message",
                "message":{"role":"user", "content":"  Fix\ntests "}}),
            serde_json::json!({"type":"message",
                "message":{"role":"assistant", "content":[{"type":"thinking", "thinking":"private thought"},
                {"type":"text", "text":"Already\nfixed"}], "stopReason":"stop"}})
        );
        write_log(&path, &data);
        let listing = indexed_listing(dir.path()).unwrap();
        let summary = &listing.sessions[0];
        assert_eq!(summary.summary, "Fix tests");
        assert_eq!(summary.preview, "Already fixed");
        assert_eq!(summary.bytes, fs::metadata(&path).unwrap().len());
        assert!(summary.done);
        for tail in [
            "{\"type\":\"custom\",\"customType\":\"pp.error\",\"data\":{\"message\":\"safe error\"}}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"next turn\"}}\n",
            "{\"type\":\"custom\",\"customType\":\"pp.cancelled\",\"data\":{}}\n",
            "{partial",
        ] {
            let original = data.clone();
            data.push_str(tail);
            write_log(&path, &data);
            assert!(!indexed_listing(dir.path()).unwrap().sessions[0].done);
            data = original;
        }
    }

    {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            indexed_listing(&dir.path().join("missing"))
                .unwrap()
                .sessions
                .is_empty()
        );
        let mut paths = Vec::new();
        for n in 0..5 {
            let id = format!("2026-10-17T01-02-03-{n:032x}");
            let path = dir.path().join(format!("{id}.zst"));
            let header = serde_json::json!({"type":"session", "version":3, "id":id, "timestamp":"2026-10-17T01:02:03Z", "cwd":format!("/project/{n}")});
            let user = if n == 0 {
                "中文".repeat(50)
            } else {
                "  first\n\t user\u{0001} message  ".into()
            };
            let mut data = format!("{header}\n");
            if n != 4 {
                data.push_str(&format!(
                    "{}\n",
                    serde_json::json!({"type":"custom","data":{"huge":"ignored"}})
                ));
                data.push_str(&format!(
                    "{}\n",
                    serde_json::json!({"type":"message","message":{"role":"assistant","content":[]}})
                ));
                if n == 3 {
                    data.push_str("broken before user\n");
                }
                data.push_str(&format!(
                    "{}\n",
                    serde_json::json!({"type":"message","message":{"role":"user","content":user}})
                ));
                data.push_str("broken after user\n{partial");
            }
            write_log(&path, &data);
            File::open(&path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(
                    UNIX_EPOCH + std::time::Duration::from_secs(if n == 0 { 20 } else { 10 }),
                ))
                .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
            paths.push(path);
        }
        fs::write(dir.path().join("invalid.zst"), "broken").unwrap();
        let bad = dir
            .path()
            .join(format!("2026-10-17T01-02-03-{}.zst", "f".repeat(32)));
        fs::write(&bad, "bad header\n").unwrap();
        let link = dir
            .path()
            .join(format!("2026-10-17T01-02-03-{}.zst", "e".repeat(32)));
        symlink(&paths[0], link).unwrap();
        let before: Vec<_> = paths
            .iter()
            .map(|p| {
                (
                    fs::read(p).unwrap(),
                    fs::metadata(p).unwrap().modified().unwrap(),
                )
            })
            .collect();
        let _locked = SessionLock::acquire(
            &dir.path().join(".locks"),
            &format!("2026-10-17T01-02-03-{:032x}", 0),
        )
        .unwrap();
        let listing = indexed_listing(dir.path()).unwrap();
        assert_eq!(
            listing
                .sessions
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            [0, 2, 1].map(|n| format!("2026-10-17T01-02-03-{n:032x}"))
        );
        assert_eq!(
            listing.sessions[0].summary,
            format!("{}…", "中文".repeat(40))
        );
        assert_eq!(listing.sessions[1].summary, "first user message");
        assert_eq!(listing.sessions[1].cwd, Path::new("/project/2"));
        for suffix in [
            "0".repeat(32),
            format!("{:032x}", 1),
            format!("{:032x}", 2),
            format!("{:032x}", 3),
            "f".repeat(32),
        ] {
            assert!(
                listing
                    .diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.contains(&suffix))
            );
        }
        assert!(
            listing
                .diagnostics
                .iter()
                .all(|d| !d.contains("broken before") && !d.contains("bad header"))
        );
        for (path, (bytes, modified)) in paths.iter().zip(before) {
            assert_eq!(fs::read(path).unwrap(), bytes);
            assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), modified);
        }
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let id = format!("2026-10-17T01-02-03-{}", "0".repeat(32));
        let path = dir.path().join(format!("{id}.zst"));
        let header = serde_json::json!({"type":"session", "version":3, "id":id, "timestamp":"2026-10-17T01:02:03Z", "cwd":"/project"});
        let user =
            serde_json::json!({"type":"message", "message":{"role":"user", "content":"first"}});
        for (key, value) in [
            ("type", serde_json::json!("message")),
            ("version", serde_json::json!(2)),
            ("id", serde_json::json!("mismatch")),
            ("timestamp", serde_json::json!("invalid")),
            ("cwd", serde_json::json!("relative")),
        ] {
            let mut invalid = header.clone();
            invalid[key] = value;
            write_log(&path, &format!("{invalid}\n{user}\n"));
            let listing = indexed_listing(dir.path()).unwrap();
            assert!(listing.sessions.is_empty(), "{key}");
            assert_eq!(listing.diagnostics.len(), 1, "{key}");
        }
        write_log(&path, &format!("{header}\n{user}"));
        let listing = indexed_listing(dir.path()).unwrap();
        assert!(listing.sessions.is_empty());
        assert!(listing.diagnostics.is_empty());
        write_log(&path, &format!("{header}\n{user}\n{{partial"));
        let listing = indexed_listing(dir.path()).unwrap();
        assert_eq!(listing.sessions[0].summary, "first");
        assert!(listing.diagnostics.is_empty());
        fs::write(
            &path,
            format!(
                "{header}\n{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":[]}}}}\n"
            ),
        )
        .unwrap();
        let listing = indexed_listing(dir.path()).unwrap();
        assert!(listing.sessions.is_empty());
        assert_eq!(listing.diagnostics.len(), 1);
    }
}

#[test]
fn replay_repair_incomplete_commit_and_transient_snapshots() {
    for protocol in [Protocol::Completion, Protocol::Response] {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new(
            "fixture".into(),
            protocol,
            "system".into(),
            EditMode::Replace,
        );
        session.set_think_level(ThinkLevel::None);
        let metadata = Metadata {
            role_route: None,
            cwd: dir.path(),
            model_reference: "fixture/primary",
            think_level: ThinkLevel::None,
            edit_mode: EditMode::Replace,
            tool_limits: ToolLimits::default(),
            base_system: "system",
            prompt_source: None,
        };
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                Some("user"),
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        let path = dir.path().join(format!("{id}.zst"));
        drop(journal);
        let complete = fs::read(&path).unwrap();
        let mut partial_frame = pp_core::jsonl_frame::FrameEncoder::new();
        let partial_bytes = partial_frame.encode(b"{unfinished\n").unwrap();
        let cut = partial_bytes.len() / 2;
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&partial_bytes[..cut])
            .unwrap();
        let mut restored =
            load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        assert_eq!(
            serde_json::to_value(&restored.checkpoint.session).unwrap(),
            serde_json::to_value(&session).unwrap()
        );
        assert!(matches!(restored.replay.as_slice(), [ReplayRecord::User(text)] if text == "user"));
        assert_eq!(fs::read(&path).unwrap().len(), complete.len() + cut);
        restored.journal.think(ThinkLevel::High).unwrap();
        drop(restored);
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false).unwrap();
        assert_eq!(restored.checkpoint.think_level, ThinkLevel::High);
        assert!(restored.replay.is_empty());
    }

    for protocol in [Protocol::Completion, Protocol::Response] {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new(
            "fixture".into(),
            protocol,
            "system".into(),
            EditMode::Replace,
        );
        session.set_think_level(ThinkLevel::None);
        let metadata = Metadata {
            role_route: None,
            cwd: dir.path(),
            model_reference: "fixture/primary",
            think_level: ThinkLevel::None,
            edit_mode: EditMode::Replace,
            tool_limits: ToolLimits::default(),
            base_system: "system",
            prompt_source: None,
        };
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                Some("user"),
                None,
            )
            .unwrap();
        journal
            .record(
                PayloadRef::Message {
                    message: &Message::Assistant {
                        api: "openai-completions",
                        provider: "fixture",
                        model: "fixture",
                        content: vec![format::Content::Text {
                            text: "not native committed".into(),
                        }],
                        stop_reason: "stop",
                        timestamp: 42,
                    },
                },
                false,
            )
            .unwrap();
        journal
            .record(
                PayloadRef::ModelChange {
                    model: "fixture/not-committed",
                    role: "default",
                },
                false,
            )
            .unwrap();
        let previous_tail = journal.active.as_ref().unwrap().tail.clone();
        let id = journal.id().unwrap().to_owned();
        let path = dir.path().join(format!("{id}.zst"));
        drop(journal);
        let mut partial_frame = pp_core::jsonl_frame::FrameEncoder::new();
        let partial_bytes = partial_frame
            .encode(b"{\"type\":\"custom\",\"customType\":\"pp.native_append\"}\n")
            .unwrap();
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&partial_bytes[..partial_bytes.len() / 2])
            .unwrap();
        let mut restored =
            load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        assert_eq!(restored.checkpoint.model_reference, "fixture/primary");
        assert_eq!(
            serde_json::to_value(&restored.checkpoint.session).unwrap(),
            serde_json::to_value(&session).unwrap()
        );
        assert!(matches!(restored.replay.as_slice(), [ReplayRecord::User(text)] if text == "user"));
        assert_eq!(
            restored.journal.active.as_ref().unwrap().tail,
            previous_tail
        );
        restored.journal.think(ThinkLevel::High).unwrap();
        drop(restored);
        let records: Vec<serde_json::Value> = read_log(&path)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records.last().unwrap()["parentId"], previous_tail.unwrap());
        assert_eq!(
            records
                .iter()
                .filter(|record| record["type"] == "session")
                .count(),
            1
        );
        assert_eq!(
            load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false)
                .unwrap()
                .checkpoint
                .think_level,
            ThinkLevel::High
        );
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::new(
            "fixture".into(),
            Protocol::Completion,
            "system".into(),
            EditMode::Replace,
        );
        let mut journal = SessionJournal::new(dir.path().join("sessions"));
        journal
            .sent(
                &test_metadata(dir.path()),
                (&session).into(),
                &WorkflowState::default(),
                Some("user"),
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        let path = dir.path().join("sessions").join(format!("{id}.zst"));
        let before = fs::read(&path).unwrap();
        journal.event(&AgentEvent::ToolOutputSnapshot {
            id: "call".into(),
            output: "transient tool output".into(),
        });
        journal.event(&AgentEvent::ToolArgumentsDelta {
            tool: "edit".into(),
            index: 0,
            text: "temporary edit arguments".into(),
        });
        // Transient previews do not enter the recoverable journal.
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn context_failed_history_replacement_restores_native_memory_and_disk() {
    use crate::agent::Agent;
    use pp_config::config::ModelCatalog;
    use pp_core::cancellation::CancellationToken;
    use pp_tools::Tools;
    use serde_json::json;
    for protocol in ["completion", "response"] {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(TestServer::start().unwrap());
        let models = dir.path().join("models.yml");
        fs::write(&models, json!({"providers":{"fixture": {"protocol":protocol,"api_key":"fixture-key","base_url":format!("http://{}/v1",server.addr()),"models":{"primary": {"model":"fixture-model"}}}}}).to_string()).unwrap();
        let catalog = ModelCatalog::from_files(&dir.path().join("settings.yml"), &models).unwrap();
        let mut agent = Agent::new(
            catalog,
            Tools::new(dir.path().to_owned(), EditMode::Replace).unwrap(),
            dir.path().join("sessions"),
        )
        .unwrap();
        for index in 0..3 {
            let text = format!("old-{index} {}", "retained-data ".repeat(5000));
            match &mut agent.session {
                Session::Completion(request) => {
                    request.messages.push(
                        serde_json::from_value(json!({"role":"user","content":text})).unwrap(),
                    );
                    request.messages.push(
                        serde_json::from_value(
                            json!({"role":"assistant","content":format!("answer-{index}")}),
                        )
                        .unwrap(),
                    );
                }
                Session::Response(request) => {
                    let InputParam::Items(input) = &mut request.input else {
                        panic!()
                    };
                    input.push(
                        serde_json::from_value(json!({"role":"user","content":text})).unwrap(),
                    );
                    input.push(serde_json::from_value(json!({"type":"message","id":format!("msg-{index}"),"role":"assistant","status":"completed","content":[{"type":"output_text","text":format!("answer-{index}"),"annotations":[],"logprobs":null}]})).unwrap());
                }
            }
        }
        let metadata = Metadata {
            role_route: None,
            cwd: agent.tools.cwd(),
            model_reference: &agent.current_model.reference,
            think_level: agent.think_level,
            edit_mode: agent.tools.edit_mode(),
            tool_limits: agent.tools.limits,
            base_system: &agent.base_system,
            prompt_source: agent.prompt_source.as_ref(),
        };
        agent
            .journal
            .sent(
                &metadata,
                (&agent.session).into(),
                &WorkflowState::default(),
                None,
                None,
            )
            .unwrap();
        let id = agent.session_id().unwrap().to_owned();
        let path = agent.journal.dir.join(format!("{id}.zst"));
        let before = fs::read(&path).unwrap();
        let native = serde_json::to_value(&agent.session).unwrap();
        agent.journal.active.as_mut().unwrap().file = File::open(&path).unwrap();
        let worker = Arc::clone(&server);
        let responder = std::thread::spawn(move || {
            let request = worker
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .expect("summary request");
            let body: serde_json::Value = request.json().unwrap();
            // Cache-friendly compaction keeps the main session's tools definitions and bans
            // tool calls through tool_choice="none".
            assert_eq!(body["tool_choice"], "none");
            assert!(
                !body.to_string().contains("old-2"),
                "latest exchange must not enter summary request"
            );
            let sse = if protocol == "completion" {
                format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    json!({"id":"summary","object":"chat.completion.chunk","created":1,"model":"fixture-model","choices":[{"index":0,"delta":{"role":"assistant","content":"short factual summary"},"finish_reason":"stop"}]})
                )
            } else {
                format!(
                    "data: {}\n\n",
                    json!({"type":"response.completed","sequence_number":1,"response":{"id":"summary","object":"response","created_at":1,"model":"fixture-model","status":"completed","output":[{"type":"message","id":"summary-message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"short factual summary","annotations":[],"logprobs":null}]}]}})
                )
            };
            request
                .respond(
                    Response::builder()
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap(),
                )
                .unwrap();
            assert!(
                worker
                    .recv_timeout(std::time::Duration::from_millis(100))
                    .unwrap()
                    .is_none()
            );
        });
        let mut finished = false;
        let error = agent
            .compact(None, &CancellationToken::new(), &mut |event| {
                finished |= matches!(event, AgentEvent::CompactionFinished { .. });
            })
            .unwrap_err()
            .to_string();
        responder.join().unwrap();
        assert!(error.contains("persisting session"), "{error}");
        assert!(
            !finished,
            "failed checkpoint cannot announce compaction success"
        );
        assert_eq!(serde_json::to_value(&agent.session).unwrap(), native);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(agent.journal.check().is_err());
        drop(agent);
        let restored = load_test(
            &dir.path().join("sessions"),
            &dir.path().join("sessions/.locks"),
            Some(&id),
            false,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&restored.checkpoint.session).unwrap(),
            native
        );
    }
}

#[test]
fn write_failure_preserves_settings_and_blocks_requests_until_reset() {
    use crate::agent::Agent;
    use pp_config::config::ModelCatalog;
    use pp_tools::Tools;
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models.yml");
    let server = TestServer::start().unwrap();
    fs::write(&models, serde_json::json!({"providers":{
            "a": {"protocol":"completion","api_key":"fixture", "base_url":format!("http://{}/v1", server.addr()),
             "models":{"one": {"model":"one"},"two": {"model":"two","thinking":{"defaultLevel":"max"}}}},
            "b": {"protocol":"response","api_key":"fixture", "models":{"one": {"model":"other","thinking":{"defaultLevel":"high"}},"two": {"model":"two","thinking":{"defaultLevel":"max"}}}}}}).to_string()).unwrap();
    pp_config::agent_store::initialize(
        dir.path(),
        &pp_core::cancellation::CancellationToken::new(),
    )
    .unwrap();
    for (source, target) in [
        ("a/one", "a/two"),
        ("a/one", "b/one"),
        ("b/one", "b/two"),
        ("b/one", "a/one"),
        ("a/one", "effort"),
    ] {
        fs::write(dir.path().join("settings.yml"), "{}\n").unwrap();
        pp_config::agent_store::AgentStore::open(&dir.path().join("agent.db"))
            .unwrap()
            .set_default_model(source, pp_config::models::ModelThinking::default())
            .unwrap();
        let catalog = ModelCatalog::from_files(&dir.path().join("settings.yml"), &models).unwrap();
        let mut agent = Agent::new(
            catalog,
            Tools::new(dir.path().to_owned(), EditMode::Replace).unwrap(),
            dir.path().join("sessions"),
        )
        .unwrap();
        let original_level = agent.think_level;
        if let Session::Response(request) = &mut agent.session {
            request.reasoning.as_mut().unwrap().summary =
                Some(async_openai::types::responses::ReasoningSummary::Detailed);
        }
        let metadata = Metadata {
            role_route: None,
            cwd: agent.tools.cwd(),
            model_reference: &agent.current_model.reference,
            think_level: agent.think_level,
            edit_mode: agent.tools.edit_mode(),
            tool_limits: agent.tools.limits,
            base_system: &agent.base_system,
            prompt_source: agent.prompt_source.as_ref(),
        };
        agent
            .journal
            .sent(
                &metadata,
                (&agent.session).into(),
                &WorkflowState::default(),
                None,
                None,
            )
            .unwrap();
        let path = agent
            .journal
            .dir
            .join(format!("{}.zst", agent.session_id().unwrap()));
        let before = fs::read(&path).unwrap();
        let native = serde_json::to_value(&agent.session).unwrap();
        // A read-only descriptor deterministically rejects writes even as root.
        agent.journal.active.as_mut().unwrap().file = File::open(&path).unwrap();
        let error = if target == "effort" {
            agent
                .set_think_level(ThinkLevel::High)
                .unwrap_err()
                .to_string()
        } else {
            agent.switch_model(target).unwrap_err().to_string()
        };
        assert!(error.contains("persisting session"));
        assert_eq!(agent.current_model.reference, source);
        assert_eq!(serde_json::to_value(&agent.session).unwrap(), native);
        assert_eq!(
            agent
                .set_think_level(ThinkLevel::High)
                .unwrap_err()
                .to_string(),
            error
        );
        assert_eq!(agent.think_level, original_level);
        assert_eq!(serde_json::to_value(&agent.session).unwrap(), native);
        assert_eq!(
            agent
                .continue_session(
                    &pp_core::cancellation::CancellationToken::new(),
                    None,
                    &mut |_| {},
                )
                .unwrap_err()
                .to_string(),
            error
        );
        assert!(
            server
                .recv_timeout(std::time::Duration::from_millis(30))
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        agent.reset();
        assert!(agent.session_id().is_none());
        agent.set_think_level(ThinkLevel::High).unwrap();
        assert_eq!(agent.think_level, ThinkLevel::High);
    }
}

fn plan_workflow() -> WorkflowState {
    WorkflowState {
        mode: WorkMode::Plan,
        plan: Some(pp_core::plan::PlanDocument {
            id: "0123456789abcdef0123456789abcdef".into(),
            file_name: None,
            location: pp_core::plan::PlanLocation::Drafts,
            approved_tasks: None,
            title: "Create file".into(),
            content: "- [ ] Create hello.txt; done when bytes match.\n".into(),
            status: pp_core::plan::PlanStatus::Ready,
            origin_prompt: "Create hello.txt".into(),
        }),
        ..Default::default()
    }
}

fn test_metadata(dir: &std::path::Path) -> Metadata<'_> {
    Metadata {
        role_route: None,
        cwd: dir,
        model_reference: "fixture/primary",
        think_level: ThinkLevel::None,
        edit_mode: EditMode::Replace,
        tool_limits: ToolLimits::default(),
        base_system: "system",
        prompt_source: None,
    }
}

#[test]
fn instruction_loading_and_stats_context_journal_boundaries() {
    for protocol in [Protocol::Completion, Protocol::Response] {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = SessionJournal::new(dir.path().to_owned());
        let metadata = test_metadata(dir.path());
        let session = Session::new("model".into(), protocol, "system".into(), EditMode::Replace);
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                Some("accepted input"),
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        let path = dir.path().join(format!("{id}.zst"));
        // Force a real write failure through a read-only handle; a load that never reached
        // disk must not be reported as success.
        journal.active.as_mut().unwrap().file = File::open(&path).unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "frozen project body").unwrap();
        let mut state = pp_tools::project_instructions::State::new(dir.path());
        state.activate(dir.path().to_owned()).unwrap();
        let mut pending = state.refresh().unwrap();
        let mut reported = Default::default();
        let mut events = Vec::new();
        assert!(
            super::super::turn::publish_project_load(
                &mut pending,
                &mut reported,
                &mut journal,
                &mut |event| events.push(event),
            )
            .is_err()
        );
        assert!(events.is_empty());
        assert_eq!(pending[0].content, "frozen project body");
        assert!(reported.is_empty());
        drop(journal);

        let mut restored =
            load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        assert!(!restored.replay.iter().any(|record| matches!(
            record,
            ReplayRecord::Event(AgentEvent::ProjectInstructionsLoaded { .. })
        )));
        super::super::turn::publish_project_load(
            &mut pending,
            &mut reported,
            &mut restored.journal,
            &mut |event| events.push(event),
        )
        .unwrap();
        assert!(matches!(
            events.as_slice(),
            [AgentEvent::ProjectInstructionsLoaded { content, path }]
                if content == "frozen project body"
                    && path == &dir.path().join("AGENTS.md").display().to_string()
        ));
        drop(restored);
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        assert!(matches!(
            restored.replay.as_slice(),
            [ReplayRecord::User(user), ReplayRecord::Event(
                AgentEvent::ProjectInstructionsLoaded { content, .. }
            )] if user == "accepted input" && content == "frozen project body"
        ));
    }

    for protocol in [Protocol::Completion, Protocol::Response] {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = SessionJournal::new(dir.path().to_owned());
        let metadata = test_metadata(dir.path());
        let session = Session::new("model".into(), protocol, "system".into(), EditMode::Replace);
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                Some("accepted input"),
                None,
            )
            .unwrap();
        let context = journal.stats_context(&metadata, "task", &[]);
        assert!(context.first_request.load(Ordering::Relaxed));
        let native = match &session {
            Session::Completion(request) => serde_json::to_value(request).unwrap(),
            Session::Response(request) => serde_json::to_value(request).unwrap(),
        };
        assert_eq!(context.capture(&native).unwrap().request, native);
        assert!(
            journal
                .stats_context(&metadata, "task", &[])
                .capture(&native)
                .is_none()
        );
        let id = journal.id().unwrap().to_owned();
        drop(journal);
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false).unwrap();
        assert!(
            restored
                .journal
                .stats_context(&metadata, "task", &[])
                .capture(&native)
                .is_none()
        );
        let mut journal = restored.journal;
        journal.reset();
        assert!(
            journal
                .stats_context(&metadata, "task", &[])
                .capture(&native)
                .is_some()
        );
    }
}

pub(super) fn rewrite_records(path: &Path, mutate: impl Fn(&mut serde_json::Value)) {
    let mut out = String::new();
    for line in read_log(path).lines() {
        let mut record: serde_json::Value = serde_json::from_str(line).unwrap();
        mutate(&mut record);
        if record.is_null() {
            continue;
        }
        out.push_str(&record.to_string());
        out.push('\n');
    }
    write_log(path, &out);
}

fn read_only(path: &Path, journal: &mut SessionJournal) {
    journal.use_read_only_file(path);
}

#[test]
fn workflow_state_restore_validation_and_failed_sync_rollback() {
    {
        let dir = tempfile::tempdir().unwrap();
        let metadata = test_metadata(dir.path());
        let mut session = Session::new(
            "fixture".into(),
            Protocol::Response,
            "system".into(),
            EditMode::Replace,
        );
        session.set_think_level(ThinkLevel::None);
        super::super::turn::response_input(match &mut session {
            Session::Response(request) => request,
            _ => unreachable!(),
        })
        .push(
            serde_json::from_value(serde_json::json!({"role":"user","content":"plan task"}))
                .unwrap(),
        );
        let workflow = plan_workflow();
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &workflow,
                Some("plan task"),
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        let path = dir.path().join(format!("{id}.zst"));
        let before = fs::read(&path).unwrap();
        let nodes_before = journal.tree().unwrap().nodes.len();

        // Workflow-only updates append their own record and
        // never touch native history or the logical tree.
        let mut updated = workflow.clone();
        updated.plan.as_mut().unwrap().content = "- [x] Create hello.txt\n".into();
        journal.write_workflow(&updated).unwrap();
        let text = read_log(&path);
        assert!(text.contains(r#""customType":"pp.workflow""#));
        assert!(!text.contains(r#""version""#));
        assert!(fs::read(&path).unwrap().starts_with(&before));
        assert_eq!(journal.tree().unwrap().nodes.len(), nodes_before);
        drop(journal);

        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        assert_eq!(restored.work_mode(), WorkMode::Plan);
        assert_eq!(restored.checkpoint.workflow, updated);
        assert!(
            matches!(restored.replay.as_slice(), [ReplayRecord::User(text)] if text == "plan task")
        );
        // The workflow record is not a replay action and does not move the
        // native cursor or the restore checkpoint's native history.
        assert_eq!(
            serde_json::to_value(&restored.checkpoint.session).unwrap(),
            serde_json::to_value(&session).unwrap()
        );
        assert_eq!(
            restored.journal.committed,
            SessionRef::from(&restored.checkpoint.session).len()
        );

        drop(restored);
        // A state record without a workflow field restores as Execute/None.
        rewrite_records(&path, |record| {
            if record["customType"] == "pp.session_state" {
                record["data"]
                    .as_object_mut()
                    .unwrap()
                    .remove("workflow")
                    .expect("state embeds workflow");
            }
            if record["customType"] == "pp.workflow" {
                *record = serde_json::Value::Null;
            }
        });
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false).unwrap();
        assert_eq!(restored.checkpoint.workflow, WorkflowState::default());
        assert_eq!(restored.work_mode(), WorkMode::Execute);
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let metadata = test_metadata(dir.path());
        let session = Session::new(
            "fixture".into(),
            Protocol::Completion,
            "system".into(),
            EditMode::Replace,
        );
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                None,
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        let path = dir.path().join(format!("{id}.zst"));
        drop(journal);

        let mut ready = plan_workflow();
        ready.plan.as_mut().unwrap().content = "sensitive-plan-body".into();
        let ready_json = serde_json::to_value(&ready).unwrap();
        let base = read_log(&path);
        let records = [
            (
                serde_json::json!({"type":"custom", "customType":"pp.workflow",
                        "data":{"version":2, "workflow":{"mode":"execute", "plan":null, "review":null}}}),
                ("invalid session record", None),
            ),
            (
                serde_json::json!({"type":"custom", "customType":"pp.workflow",
                        "data":{"workflow":{"mode":"plan", "plan":null, "review":null}, "extra":1}}),
                ("invalid session record", None),
            ),
            (
                serde_json::json!({"type":"custom", "customType":"pp.workflow",
                        "data":{"workflow":{"mode":"admin", "plan":null, "review":null}}}),
                ("invalid session record", None),
            ),
            (
                serde_json::json!({"type":"custom", "customType":"pp.workflow",
                        "data":{"workflow":{"mode":"execute", "plan":ready_json["plan"], "review":null}}}),
                ("Invalid saved workflow state.", Some("sensitive-plan-body")),
            ),
        ];
        for (mut record, (expected, secret)) in records {
            let entries: Vec<serde_json::Value> = base
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            record["id"] = serde_json::json!("workflow-corruption");
            record["parentId"] = entries.last().unwrap()["id"].clone();
            record["timestamp"] = entries[0]["timestamp"].clone();
            write_log(&path, &format!("{base}{record}\n"));
            let error = format!(
                "{:#}",
                load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false)
                    .err()
                    .unwrap()
            );
            assert!(error.contains(expected), "{expected}: {error}");
            if let Some(secret) = secret {
                assert!(!error.contains(secret), "leaked saved content: {error}");
            }
        }

        // Corrupted embedded workflow inside pp.session_state also fails closed.
        rewrite_records(&path, |record| {
            if record["customType"] == "pp.session_state" {
                record["data"]["workflow"] = serde_json::json!({"mode":"admin"});
            }
            if record["customType"] == "pp.workflow" {
                *record = serde_json::Value::Null;
            }
        });
        let error = format!(
            "{:#}",
            load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false)
                .err()
                .unwrap()
        );
        assert!(error.contains("invalid session record"), "{error}");
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let metadata = test_metadata(dir.path());
        let session = Session::new(
            "fixture".into(),
            Protocol::Completion,
            "system".into(),
            EditMode::Replace,
        );
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                None,
                None,
            )
            .unwrap();
        let path = dir.path().join(format!("{}.zst", journal.id().unwrap()));
        let id = journal.id().unwrap().to_owned();
        let mut updated = plan_workflow();
        updated.plan.as_mut().unwrap().content = "- [ ] synced update\n".into();
        journal.write_workflow(&updated).unwrap();
        let mut next = plan_workflow();
        next.plan.as_mut().unwrap().content = "- [ ] failed update\n".into();
        let before = fs::read(&path).unwrap();

        // A read-only descriptor deterministically rejects writes even as root;
        // the failed sync must neither grant the newer snapshot nor corrupt the
        // file, and the last successfully synced state still restores.
        read_only(&path, &mut journal);
        let error = journal.write_workflow(&next).unwrap_err().to_string();
        assert!(error.contains("persisting session"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(journal.check().is_err());
        drop(journal);
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), false).unwrap();
        assert_eq!(restored.work_mode(), WorkMode::Plan);
        assert_eq!(
            restored.checkpoint.workflow.plan.as_ref().unwrap().content,
            "- [ ] synced update\n"
        );
    }
}

#[test]
fn commit_plan_handoff_atomic_rollback_and_creation_latch() {
    for protocol in [Protocol::Completion, Protocol::Response] {
        let dir = tempfile::tempdir().unwrap();
        let metadata = test_metadata(dir.path());
        let workflow = plan_workflow();
        let mut session = Session::new(
            "fixture".into(),
            protocol,
            "system".into(),
            EditMode::Replace,
        );
        match &mut session {
            Session::Completion(request) => request.messages.push(
                serde_json::from_value(serde_json::json!(
                    {"role":"user", "content":"implement the approved plan"}
                ))
                .unwrap(),
            ),
            Session::Response(request) => {
                let input = super::super::turn::response_input(request);
                input.push(
                    serde_json::from_value(serde_json::json!(
                        {"role":"user", "content":"implement the approved plan"}
                    ))
                    .unwrap(),
                );
            }
        }
        session.set_think_level(ThinkLevel::None);
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .commit_plan_handoff(
                &metadata,
                (&session).into(),
                &workflow,
                "implement the approved plan",
                None,
            )
            .unwrap();
        let id = journal.id().unwrap().to_owned();
        assert_eq!(journal.take_notice().as_deref(), Some(id.as_str()));
        let path = dir.path().join(format!("{id}.zst"));
        let text = read_log(&path);
        let first: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(first["type"], "session");
        drop(journal);
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        assert_eq!(restored.work_mode(), WorkMode::Plan);
        assert_eq!(restored.checkpoint.workflow, workflow);
        // The user projection appears exactly once; the native history
        // already contains the same message at the sync commit point.
        assert!(
            matches!(restored.replay.as_slice(), [ReplayRecord::User(text)] if text == "implement the approved plan")
        );
        assert_eq!(
            serde_json::to_value(&restored.checkpoint.session).unwrap(),
            serde_json::to_value(&session).unwrap()
        );
        assert_eq!(
            restored.journal.committed,
            SessionRef::from(&restored.checkpoint.session).len()
        );

        // fork_empty shares only the sessions directory.
        let mut planner = SessionJournal::new(dir.path().to_owned());
        planner
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                None,
                None,
            )
            .unwrap();
        let planned_id = planner.id().unwrap().to_owned();
        let planned_path = dir.path().join(format!("{planned_id}.zst"));
        let planned_before = fs::read(&planned_path).unwrap();
        let mut forked = planner.fork_empty();
        assert!(forked.id().is_none());
        forked
            .commit_plan_handoff(
                &metadata,
                (&session).into(),
                &workflow,
                "implement the approved plan",
                None,
            )
            .unwrap();
        let forked_id = forked.id().unwrap().to_owned();
        assert_ne!(forked_id, planned_id);
        drop(forked);
        // The planning journal and its file are untouched by the fork.
        assert_eq!(fs::read(&planned_path).unwrap(), planned_before);
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let metadata = test_metadata(dir.path());
        let mut session = Session::new(
            "fixture".into(),
            Protocol::Response,
            "system".into(),
            EditMode::Replace,
        );
        let mut journal = SessionJournal::new(dir.path().to_owned());
        journal
            .sent(
                &metadata,
                (&session).into(),
                &WorkflowState::default(),
                Some("first"),
                None,
            )
            .unwrap();
        let path = dir.path().join(format!("{}.zst", journal.id().unwrap()));
        let id = journal.id().unwrap().to_owned();
        if let Session::Response(request) = &mut session {
            super::super::turn::response_input(request).push(
                serde_json::from_value(
                    serde_json::json!({"role":"user", "content":"implement the approved plan"}),
                )
                .unwrap(),
            );
        }
        let before = fs::read(&path).unwrap();
        read_only(&path, &mut journal);
        let error = journal
            .commit_plan_handoff(
                &metadata,
                (&session).into(),
                &plan_workflow(),
                "implement the approved plan",
                None,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("persisting session"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(journal.check().is_err());
        drop(journal);
        let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
        // Neither the execution projection nor the workflow grant survived.
        assert!(
            matches!(restored.replay.as_slice(), [ReplayRecord::User(text)] if text == "first")
        );
        assert_eq!(restored.work_mode(), WorkMode::Execute);
        assert!(restored.checkpoint.workflow.plan.is_none());
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("sessions");
        fs::write(&blocked, "not a directory").unwrap();
        let session = Session::new(
            "fixture".into(),
            Protocol::Response,
            "system".into(),
            EditMode::Replace,
        );
        let mut journal = SessionJournal::new(blocked.clone());
        let error = journal
            .commit_plan_handoff(
                &test_metadata(dir.path()),
                (&session).into(),
                &plan_workflow(),
                "implement the approved plan",
                None,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("persisting session"), "{error}");
        assert!(journal.id().is_none());
        assert_eq!(fs::read_to_string(blocked).unwrap(), "not a directory");
    }
}

// Tests observe logical records; physical bytes and cursor assertions still read the file
// directly.
pub(crate) fn read_log(path: &Path) -> String {
    let mut reader = SessionReader::new(BufReader::new(File::open(path).unwrap()));
    let mut line = Vec::new();
    let mut result = Vec::new();
    while reader.read_record(&mut line).unwrap() != 0 {
        result.extend_from_slice(&line);
    }
    String::from_utf8(result).unwrap()
}

pub(super) fn encode_zstd_log(text: &str) -> Vec<u8> {
    let mut storage = Storage::default();
    let mut encoder = FrameEncoder::new();
    let mut output = Vec::new();
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if !line.ends_with('\n') {
            let mut framed = line.as_bytes().to_vec();
            framed.push(b'\n');
            let frame = encoder.encode(&framed).unwrap();
            output.extend_from_slice(&frame[..frame.len() / 2]);
            continue;
        }
        let raw = match serde_json::from_str::<serde_json::Value>(line) {
            Ok(mut value) => {
                let mut bytes = if index == 0 {
                    if value["version"] == 3 {
                        value.as_object_mut().unwrap().remove("version");
                    }
                    serde_json::to_vec(&value).unwrap()
                } else {
                    storage.encode(&value).unwrap()
                };
                bytes.push(b'\n');
                bytes
            }
            Err(_) => line.as_bytes().to_vec(),
        };
        let frame = encoder.encode(&raw).unwrap();
        output.extend_from_slice(frame);
    }
    output
}

pub(crate) fn write_log(path: &Path, text: &str) {
    fs::write(path, encode_zstd_log(text)).unwrap();
}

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
        super::gc::recompress_kept_session(&sessions_dir, &lock_dir, &id, &root_path, &root_meta)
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
        super::gc::recompress_kept_session(&sessions_dir, &lock_dir, &id, &root_path, &root_meta)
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
        super::gc::recompress_kept_session(&sessions_dir, &lock_dir, &id, &root_path, &root_meta)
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
        super::gc::recompress_kept_session(&sessions_dir, &lock_dir, &id, &root_path, &trunc_meta)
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
