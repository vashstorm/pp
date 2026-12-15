use super::fixtures::*;
use super::*;
use pp_config::models::Protocol;
use pp_core::cancellation::CancellationToken;
use std::fs;
use std::io::BufReader;
use std::os::unix::fs::PermissionsExt;

fn baseline(protocol: Protocol, summary: &str) -> Session {
    let mut session = Session::new("model".into(), protocol, "system".into(), EditMode::Replace);
    crate::agent::turn::append_user_to(&mut session, summary);
    session
}

fn compact(journal: &mut SessionJournal, session: &Session, meta: &Metadata<'_>) -> Result<()> {
    journal.commit_compaction(
        meta,
        session.into(),
        &WorkflowState::default(),
        &CancellationToken::new(),
    )
}

#[test]
fn compaction_rewrite_preserves_tree_tools_title_and_append_after_gc() {
    for protocol in [Protocol::Completion, Protocol::Response] {
        let dir = tempfile::tempdir().unwrap();
        let meta = metadata(dir.path());
        let mut journal = SessionJournal::new(dir.path().into());
        let mut session =
            Session::new("model".into(), protocol, "system".into(), EditMode::Replace);
        turn(
            &mut journal,
            &mut session,
            &meta,
            "old question",
            "old reply",
            false,
        );
        journal.rename("Keep this title").unwrap();
        let old = journal.tree().unwrap().nodes[0].id.clone();
        // Ordinary history replacements (pruning) must not advance the compaction boundary.
        journal
            .replace_history(&meta, (&session).into(), &WorkflowState::default())
            .unwrap();
        let mut first = baseline(protocol, "first summary");
        compact(&mut journal, &first, &meta).unwrap();
        assert_eq!(
            journal.prepare_tree(&old).unwrap().draft.as_deref(),
            Some("old question")
        );
        let path = journal.active_session_path().unwrap();
        let id = journal.id().unwrap().to_owned();
        drop(journal);

        // Exercise a whole-file frame followed by per-record appends.
        let mut bytes = Vec::new();
        pp_core::jsonl_frame::recompress_to_single_frame(
            BufReader::new(File::open(&path).unwrap()),
            &mut bytes,
        )
        .unwrap();
        fs::write(&path, bytes).unwrap();
        let locks = dir.path().join(".locks");
        let mut journal = load_test(dir.path(), &locks, Some(&id), false)
            .unwrap()
            .journal;
        turn(
            &mut journal,
            &mut first,
            &meta,
            "retained question",
            "tool reply",
            true,
        );
        let retained = journal.tree().unwrap().nodes[2].id.clone();
        let mut second = baseline(protocol, "second summary");
        compact(&mut journal, &second, &meta).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(SessionLock::try_open(&locks, &id).unwrap().is_none());
        assert_unknown_target(&mut journal, &old);
        let prepared = journal.prepare_tree(&retained).unwrap();
        assert!(text(&prepared.session).contains("first summary"));
        assert!(!text(&prepared.session).contains("retained question"));
        assert_eq!(journal.tree().unwrap().nodes[1].kind, Kind::Tools);
        turn(
            &mut journal,
            &mut second,
            &meta,
            "next question",
            "next reply",
            false,
        );
        drop(journal);
        let restored = load_test(dir.path(), &locks, Some(&id), true).unwrap();
        assert_eq!(
            restored.checkpoint.custom_title.as_deref(),
            Some("Keep this title")
        );
        assert_eq!(
            users(&restored.replay),
            ["retained question", "next question"]
        );
        let tools: Vec<_> = restored
            .replay
            .iter()
            .filter_map(|record| match record {
                ReplayRecord::Event(AgentEvent::ToolFinished { id, .. }) => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(tools, ["call-a", "call-b"]);
        let native = text(&restored.checkpoint.session);
        assert!(native.contains("second summary") && native.contains("next reply"));
        assert!(!native.contains("first summary") && !native.contains("old question"));
    }
}

#[test]
fn compaction_rewrite_rebases_removed_tree_target_and_keeps_session_listed() {
    let dir = tempfile::tempdir().unwrap();
    let meta = metadata(dir.path());
    let mut journal = SessionJournal::new(dir.path().into());
    let protocol = Protocol::Completion;
    let mut history = Session::new("model".into(), protocol, "system".into(), EditMode::Replace);
    turn(
        &mut journal,
        &mut history,
        &meta,
        "old user",
        "old answer",
        false,
    );
    let old = journal.tree().unwrap().nodes[1].id.clone();
    let mut first = baseline(protocol, "first summary");
    compact(&mut journal, &first, &meta).unwrap();
    turn(
        &mut journal,
        &mut first,
        &meta,
        "discarded",
        "abandoned",
        false,
    );
    let target = journal.prepare_tree(&old).unwrap();
    journal
        .write_tree_state(
            &meta,
            (&target.session).into(),
            &WorkflowState::default(),
            Some(&target.selection),
        )
        .unwrap();
    let mut branch = target.session;
    turn(
        &mut journal,
        &mut branch,
        &meta,
        "new branch",
        "new answer",
        false,
    );
    compact(&mut journal, &baseline(protocol, "second summary"), &meta).unwrap();
    let id = journal.id().unwrap().to_owned();
    drop(journal);
    let restored = load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
    assert_eq!(users(&restored.replay), ["new branch"]);
    assert_eq!(answers(&restored.replay), ["new answer"]);
    // Multiple auto-compactions within one task can leave no new user records.
    let mut journal = restored.journal;
    compact(&mut journal, &baseline(protocol, "third summary"), &meta).unwrap();
    let list = indexed_listing(dir.path()).unwrap();
    assert_eq!(list.sessions.len(), 1);
    assert_eq!(list.sessions[0].id, id);
    assert!(!list.sessions[0].summary.contains("old user"));
}

#[test]
fn compaction_rewrite_cancel_and_path_replacement_never_publish_partial_history() {
    let dir = tempfile::tempdir().unwrap();
    let meta = metadata(dir.path());
    let mut journal = SessionJournal::new(dir.path().into());
    let protocol = Protocol::Completion;
    let mut session = Session::new("model".into(), protocol, "system".into(), EditMode::Replace);
    turn(
        &mut journal,
        &mut session,
        &meta,
        "original",
        "answer",
        false,
    );
    compact(&mut journal, &baseline(protocol, "first summary"), &meta).unwrap();
    let path = journal.active_session_path().unwrap();
    let original = fs::read(&path).unwrap();
    let second = baseline(protocol, "second summary");
    let token = CancellationToken::new();
    token.cancel();
    let error = journal
        .commit_compaction(&meta, (&second).into(), &WorkflowState::default(), &token)
        .unwrap_err();
    assert!(error.is::<pp_core::cancellation::Cancelled>());
    assert_eq!(fs::read(&path).unwrap(), original);
    journal.check().unwrap();

    let moved = dir.path().join("original");
    fs::rename(&path, &moved).unwrap();
    fs::write(&path, b"replacement").unwrap();
    let error = compact(&mut journal, &second, &meta).unwrap_err();
    assert!(error.to_string().contains("session changed"));
    assert!(journal.check().is_err());
    assert_eq!(fs::read(&moved).unwrap(), original);
    assert_eq!(fs::read(&path).unwrap(), b"replacement");
    assert!(!fs::read_dir(dir.path()).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".zst.tmp")
    }));
}
