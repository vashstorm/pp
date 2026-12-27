use super::super::listing::ID_TIME_FORMAT;
use super::super::*;
use super::{read_log, write_log};
use chrono::{DateTime, Local};
use pp_config::models::Protocol;
use std::fs::{self, OpenOptions};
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
            crate::agent::append_user_to(&mut session, "force a native append");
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
