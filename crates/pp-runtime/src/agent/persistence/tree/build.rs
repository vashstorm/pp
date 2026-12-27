use super::super::load::apply_native;
use super::*;
use pp_core::plan::PlanStatus;
use pp_core::session_jsonl::Reader as SessionReader;
use std::collections::HashMap;
use std::io::BufReader;

fn native_user_index(session: &Session) -> Option<usize> {
    match session {
        Session::Completion(request) => {
            let mut idx = request.messages.len();
            while idx > 0
                && matches!(
                    request.messages[idx - 1],
                    async_openai::types::chat::ChatCompletionRequestMessage::Developer(_)
                )
            {
                idx -= 1;
            }
            if idx > 0
                && matches!(
                    request.messages[idx - 1],
                    async_openai::types::chat::ChatCompletionRequestMessage::User(_)
                )
            {
                return Some(idx - 1);
            }
        }
        Session::Response(request) => {
            if let async_openai::types::responses::InputParam::Items(items) = &request.input {
                let mut idx = items.len();
                while idx > 0
                    && matches!(
                        &items[idx - 1],
                        async_openai::types::responses::InputItem::EasyMessage(msg)
                            if matches!(
                                msg.role,
                                async_openai::types::responses::Role::Developer
                            )
                    )
                {
                    idx -= 1;
                }
                if idx > 0
                    && matches!(
                        &items[idx - 1],
                        async_openai::types::responses::InputItem::EasyMessage(msg)
                            if matches!(msg.role, async_openai::types::responses::Role::User)
                    )
                {
                    return Some(idx - 1);
                }
            }
        }
    }
    None
}

impl Tree {
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture(nodes: &[(Option<usize>, Kind, &str)], leaf: Option<usize>) -> Self {
        Self {
            nodes: nodes
                .iter()
                .enumerate()
                .map(|(i, (parent, kind, text))| Node {
                    id: format!("node-{i}"),
                    parent: *parent,
                    kind: *kind,
                    text: (*text).into(),
                    is_conclusion: false,
                    native: Cursor { offset: 0, len: 0 },
                    before: Cursor { offset: 0, len: 0 },
                    replay: (0, 0),
                })
                .collect(),
            leaf,
            pending: (0, 0),
        }
    }

    pub fn path(&self, mut leaf: Option<usize>) -> Vec<usize> {
        let mut path = Vec::new();
        while let Some(index) = leaf {
            path.push(index);
            leaf = self.nodes[index].parent;
        }
        path.reverse();
        path
    }

    pub(in crate::agent) fn read(file: &File) -> Result<Self> {
        let mut reader = SessionReader::new(BufReader::new(file));
        reader.rewind()?;
        let mut tree = Self::default();
        let mut checkpoint = None;
        let mut header = None;
        let mut ids = HashMap::new();
        let mut line = Vec::new();
        let mut offset = 0;
        let mut start = 0;
        let mut native = Cursor { offset: 0, len: 0 };
        let mut pending_user: Option<(usize, Option<usize>)> = None;
        let mut assistant: Option<String> = None;
        let mut protocol: Option<String> = None;
        let mut tools = Vec::new();
        loop {
            line.clear();
            let (count, entry) = match reader.read_value(&mut line)? {
                pp_core::session_jsonl::DecodedRecord::Eof
                | pp_core::session_jsonl::DecodedRecord::Incomplete(_) => break,
                pp_core::session_jsonl::DecodedRecord::Header { bytes, value }
                | pp_core::session_jsonl::DecodedRecord::Entry {
                    bytes,
                    value: Some(value),
                } => (bytes, value),
                pp_core::session_jsonl::DecodedRecord::Entry { value: None, .. } => unreachable!(),
            };
            offset += count as u64;
            let custom = entry["customType"].as_str().unwrap_or_default().to_owned();
            let data = &entry["data"];
            let mut node = None;
            match custom.as_str() {
                "pp.session_state" => {
                    if let Some(session) = data.get("session").filter(|v| !v.is_null()) {
                        protocol = Some(
                            session["protocol"]
                                .as_str()
                                .context("invalid session tree protocol")?
                                .into(),
                        );
                        let request = &session["request"];
                        native.len = request["messages"]
                            .as_array()
                            .or_else(|| request["input"].as_array())
                            .context("invalid session tree history")?
                            .len();
                    } else {
                        ensure!(protocol.is_some(), "missing pp session baseline");
                    }
                    native.offset = offset;
                    if let Some(selection) = data.get("tree").filter(|v| !v.is_null()) {
                        let selection: Selection = serde_json::from_value(selection.clone())
                            .map_err(|_| anyhow::anyhow!("invalid session tree selection"))?;
                        tree.leaf = selection
                            .leaf
                            .as_ref()
                            .map(|id| ids.get(id).copied().context("unknown session tree target"))
                            .transpose()?;
                        start = offset;
                        if let Some(replay) = selection.exploration {
                            node = Some((
                                Kind::Tools,
                                format!("rewind · {}", pp_core::text::display_text(&replay.goal)),
                            ));
                            start -= count as u64;
                        }
                        assistant = None;
                        tools.clear();
                    }
                }
                "pp.event" if data["event"].get("model_attempt_failed").is_some() => {
                    assistant = None;
                    tools.clear();
                }
                "pp.native_append" => {
                    ensure!(
                        data["protocol"].as_str() == protocol.as_deref(),
                        "session tree protocol mismatch"
                    );
                    native.len += data["messages"]
                        .as_array()
                        .or_else(|| data["items"].as_array())
                        .context("invalid session tree append")?
                        .len();
                    native.offset = offset;
                    if let Some(text) = assistant.take() {
                        let kind = if tools.is_empty() {
                            Kind::Assistant
                        } else {
                            Kind::Tools
                        };
                        let text = if kind == Kind::Tools {
                            format!(
                                "{}{}",
                                if text.is_empty() {
                                    String::new()
                                } else {
                                    format!("{text} · ")
                                },
                                tools.join(", ")
                            )
                        } else {
                            text
                        };
                        node = Some((kind, text));
                    }
                    tools.clear();
                }
                "pp.cancelled" | "pp.error" => {
                    node = Some((
                        Kind::Assistant,
                        if custom == "pp.cancelled" {
                            "(aborted)"
                        } else {
                            "(error)"
                        }
                        .into(),
                    ));
                    assistant = None;
                    tools.clear();
                }
                _ => {}
            }
            if entry["type"] == "message" {
                let message = &entry["message"];
                match message["role"].as_str() {
                    Some("user") => {
                        node = Some((
                            Kind::User,
                            message["content"]
                                .as_str()
                                .context("invalid session tree user message")?
                                .to_owned(),
                        ))
                    }
                    Some("assistant") => {
                        let content = message["content"]
                            .as_array()
                            .context("invalid session tree assistant")?;
                        let text = replay::completed_text(message).unwrap_or_else(|| {
                            content
                                .iter()
                                .filter(|v| v["type"] == "text")
                                .filter_map(|v| v["text"].as_str())
                                .collect::<Vec<_>>()
                                .join(" ")
                        });
                        match &mut assistant {
                            Some(previous) => previous.push_str(&text),
                            None => assistant = Some(text),
                        }
                        tools.extend(
                            content
                                .iter()
                                .filter(|v| v["type"] == "toolCall")
                                .filter_map(|v| v["name"].as_str())
                                .map(str::to_owned),
                        );
                    }
                    _ => {}
                }
            }
            let entry_id = node
                .as_ref()
                .and_then(|_| entry["id"].as_str().map(str::to_owned));
            let is_session = entry["type"] == "session";
            let is_state_or_append = entry["type"] != "message"
                && !matches!(custom.as_str(), "pp.event" | "pp.error" | "pp.cancelled");
            if is_session {
                header = Some(
                    serde_json::from_value::<Header>(entry)
                        .map_err(|_| anyhow::anyhow!("invalid session tree header"))?,
                );
            } else if is_state_or_append {
                let saved: Entry = serde_json::from_value(entry)
                    .map_err(|_| anyhow::anyhow!("invalid session tree record"))?;
                // Plan handoff writes the user message immediately before the native snapshot;
                // ordinary input is ordered the other way around.
                // A same-session handoff switches from Plan to Execute, while opening a plan or
                // handing over a new context has no snapshot yet.
                if let Some((index, before_len)) = &mut pending_user
                    && let Payload::Custom {
                        custom: Custom::State(state),
                    } = &saved.payload
                    && let Some(session) = &state.session
                    && state.tree.is_none()
                    && checkpoint.as_ref().is_none_or(|previous: &Checkpoint| {
                        previous.workflow.mode == WorkMode::Plan
                            && state.workflow.mode == WorkMode::Execute
                            && state
                                .workflow
                                .plan
                                .as_ref()
                                .is_some_and(|plan| plan.status == PlanStatus::Executed)
                    })
                {
                    tree.nodes[*index].native = native;
                    *before_len = native_user_index(session);
                }
                apply_native(
                    &mut checkpoint,
                    header.as_ref().context("missing session tree header")?,
                    saved.payload,
                )?;
            }
            if let Some((index, before_len)) = pending_user.take() {
                let user = &mut tree.nodes[index];
                user.before = Cursor {
                    len: before_len.context("missing native user message")?,
                    ..user.native
                };
            }
            if let Some((kind, text)) = node {
                let id = entry_id.context("missing session tree ID")?;
                ensure!(!ids.contains_key(&id), "duplicate session tree ID");
                if kind == Kind::User {
                    let before_len = checkpoint
                        .as_ref()
                        .and_then(|saved| native_user_index(&saved.session))
                        .or_else(|| native.len.checked_sub(1));
                    pending_user = Some((tree.nodes.len(), before_len));
                }
                ids.insert(id.clone(), tree.nodes.len());
                tree.nodes.push(Node {
                    id,
                    parent: tree.leaf,
                    kind,
                    is_conclusion: kind == Kind::Assistant
                        && custom == "pp.native_append"
                        && !text.trim().is_empty(),
                    text,
                    native,
                    before: native,
                    replay: (start, offset),
                });
                tree.leaf = Some(tree.nodes.len() - 1);
                start = offset;
            }
        }
        if let Some((index, before_len)) = pending_user {
            tree.nodes[index].before.len = before_len.context("missing native user message")?;
        }
        tree.pending = (start, offset);
        tree.retain_active_path();
        Ok(tree)
    }

    fn retain_active_path(&mut self) {
        let path = self.path(self.leaf);
        // Parents precede children in the log, so moving a retained node forward
        // cannot displace another node that has yet to be retained.
        for (index, &old) in path.iter().enumerate() {
            self.nodes.swap(index, old);
            self.nodes[index].parent = index.checked_sub(1);
        }
        self.nodes.truncate(path.len());
        self.leaf = self.nodes.len().checked_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::*;
    use super::*;
    use pp_config::models::Protocol;

    fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    /// Data payload of the last appended `pp.session_state` record.
    fn last_tree_state(bytes: &[u8]) -> serde_json::Value {
        let mut state = None;
        let mut reader = SessionReader::new(BufReader::new(bytes));
        let mut line = Vec::new();
        while reader.read_record(&mut line).unwrap() != 0 {
            let entry: serde_json::Value = serde_json::from_slice(&line).unwrap();
            if entry["customType"] == "pp.session_state" {
                state = Some(entry["data"].clone());
            }
        }
        state.expect("appended pp.session_state record")
    }

    fn native_messages(state: &serde_json::Value) -> String {
        let request = &state["session"]["request"];
        let messages = request["messages"]
            .as_array()
            .or_else(|| request["input"].as_array())
            .expect("native session history");
        serde_json::to_string(messages).unwrap()
    }

    fn tree_rewind_invalidates_discarded_nodes_case() {
        for protocol in [Protocol::Completion, Protocol::Response] {
            let dir = tempfile::tempdir().unwrap();
            let metadata = metadata(dir.path());
            let mut journal = SessionJournal::new(dir.path().into());
            let mut session =
                Session::new("model".into(), protocol, "system".into(), EditMode::Replace);
            turn(
                &mut journal,
                &mut session,
                &metadata,
                "question-a",
                "answer-a",
                false,
            );
            turn(
                &mut journal,
                &mut session,
                &metadata,
                "question-b",
                "answer-b",
                false,
            );
            let tree = journal.tree().unwrap();
            assert_eq!(tree.path(tree.leaf), vec![0, 1, 2, 3]);
            let answer_a = tree.nodes[1].id.clone();
            let user_b = tree.nodes[2].id.clone();
            let answer_b = tree.nodes[3].id.clone();
            let path = dir.path().join(format!("{}.zst", journal.id().unwrap()));
            let before = std::fs::read(&path).unwrap();

            // Rewinding to before B's user message is a durable append-only
            // commit: the old records stay on disk as a byte prefix, and the
            // appended full state carries only the effective history.
            let Prepared {
                session: candidate,
                replay,
                selection,
                draft,
                ..
            } = journal.prepare_tree(&user_b).unwrap();
            assert_eq!(draft.as_deref(), Some("question-b"));
            assert!(!text(&candidate).contains("question-b"));
            assert!(text(&candidate).contains("answer-a"));
            assert_eq!(users(&replay), ["question-a"]);
            journal
                .write_tree_state(
                    &metadata,
                    (&candidate).into(),
                    &WorkflowState::default(),
                    Some(&selection),
                )
                .unwrap();
            let after = std::fs::read(&path).unwrap();
            assert!(after.starts_with(&before));
            assert!(
                super::super::tests::read_log(&path).contains("question-b")
                    && bytes_contain(&after, pp_core::jsonl_frame::ZSTD_MAGIC.as_slice())
            );
            let state = last_tree_state(&after);
            assert_eq!(state["tree"]["leaf"], serde_json::Value::String(answer_a));
            let native = native_messages(&state);
            assert!(!native.contains("question-b"));
            assert!(!native.contains("answer-b"));

            // Tree and resume keep only the valid A path; the listing summary always uses the
            // initial message.
            let tree = journal.tree().unwrap();
            assert_eq!(tree.nodes.len(), 2);
            assert_eq!(tree.nodes[1].parent, Some(0));
            let view = journal.tree_view().unwrap();
            assert_eq!(view.records.len(), 2);
            assert_eq!(users(&view.records[0]), ["question-a"]);
            assert_eq!(answers(&view.records[1]), ["answer-a"]);
            let before_reject = std::fs::read(&path).unwrap();
            for id in [&user_b, &answer_b] {
                assert_unknown_target(&mut journal, id);
            }
            assert_eq!(std::fs::read(&path).unwrap(), before_reject);

            // Resuming immediately after the commit must not resurrect B.
            let id = journal.id().unwrap().to_owned();
            drop(journal);
            let mut restored =
                load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
            let checkpoint = text(&restored.checkpoint.session);
            assert!(!checkpoint.contains("question-b"));
            assert!(!checkpoint.contains("answer-b"));
            assert!(checkpoint.contains("answer-a"));
            assert_eq!(users(&restored.replay), ["question-a"]);
            for id in [&user_b, &answer_b] {
                assert_unknown_target(&mut restored.journal, id);
            }
            let listing = indexed_listing(dir.path()).unwrap();
            assert_eq!(listing.sessions[0].summary, "question-a");
            assert_eq!(listing.sessions[0].preview, "answer-a");

            // A later C turn is discarded the same way, while a same-text
            // retry of B gets fresh IDs on the effective path.
            let mut journal = restored.journal;
            let mut session = restored.checkpoint.session;
            turn(
                &mut journal,
                &mut session,
                &metadata,
                "question-c",
                "answer-c",
                false,
            );
            let tree = journal.tree().unwrap();
            let user_c = tree.nodes[2].id.clone();
            let answer_c = tree.nodes[3].id.clone();
            let Prepared {
                session: candidate,
                selection,
                ..
            } = journal.prepare_tree(&user_c).unwrap();
            journal
                .write_tree_state(
                    &metadata,
                    (&candidate).into(),
                    &WorkflowState::default(),
                    Some(&selection),
                )
                .unwrap();
            session = candidate;
            turn(
                &mut journal,
                &mut session,
                &metadata,
                "question-b",
                "answer-b",
                false,
            );
            let tree = journal.tree().unwrap();
            assert_eq!(tree.nodes.len(), 4);
            assert_eq!(tree.nodes[2].text, "question-b");
            assert_ne!(tree.nodes[2].id, user_b);
            assert_ne!(tree.nodes[3].id, answer_b);
            assert_eq!(tree.nodes[2].parent, Some(1));
            assert_eq!(tree.nodes[3].parent, Some(2));
            assert_eq!(tree.path(tree.leaf), vec![0, 1, 2, 3]);
            for id in [&user_b, &answer_b, &user_c, &answer_c] {
                assert_unknown_target(&mut journal, id);
            }
            let Prepared {
                session: candidate,
                replay,
                draft,
                ..
            } = journal.prepare_tree(&tree.nodes[2].id).unwrap();
            assert_eq!(draft.as_deref(), Some("question-b"));
            assert!(!text(&candidate).contains("question-b"));
            assert!(!text(&candidate).contains("answer-c"));
            assert_eq!(users(&replay), ["question-a"]);
            let Prepared {
                session: candidate, ..
            } = journal.prepare_tree(&tree.nodes[3].id).unwrap();
            let native = text(&candidate);
            assert!(native.contains("question-b"));
            assert!(native.contains("answer-b"));
            assert!(!native.contains("question-c"));
            assert!(!native.contains("answer-c"));
            let view = journal.tree_view().unwrap();
            assert_eq!(view.records.len(), 4);
            assert_eq!(users(&view.records[2]), ["question-b"]);
            assert_eq!(answers(&view.records[3]), ["answer-b"]);
            for records in &view.records {
                assert!(!users(records).contains(&"question-c"));
                assert!(!answers(records).contains(&"answer-c"));
            }
        }
    }

    fn tree_legacy_reselection_log_resolves_final_path_case() {
        for protocol in [Protocol::Completion, Protocol::Response] {
            let dir = tempfile::tempdir().unwrap();
            let metadata = metadata(dir.path());
            let mut journal = SessionJournal::new(dir.path().into());
            let mut session =
                Session::new("model".into(), protocol, "system".into(), EditMode::Replace);
            turn(
                &mut journal,
                &mut session,
                &metadata,
                "question-a",
                "answer-a",
                false,
            );
            turn(
                &mut journal,
                &mut session,
                &metadata,
                "question-b",
                "answer-b",
                false,
            );
            let tree = journal.tree().unwrap();
            let a_answer = tree.nodes[1].id.clone();
            let b_answer = tree.nodes[3].id.clone();

            // Simulate an old client: it caches its prepared selection of the
            // B answer node before rewinding, rewinds to A, appends a C
            // branch, then writes the cached B selection back as a full state.
            let cached = journal.prepare_tree(&b_answer).unwrap();
            let Prepared {
                session: candidate,
                selection,
                ..
            } = journal.prepare_tree(&a_answer).unwrap();
            assert!(text(&candidate).contains("answer-a"));
            assert!(!text(&candidate).contains("question-b"));
            journal
                .write_tree_state(
                    &metadata,
                    (&candidate).into(),
                    &WorkflowState::default(),
                    Some(&selection),
                )
                .unwrap();
            session = candidate;
            turn(
                &mut journal,
                &mut session,
                &metadata,
                "question-c",
                "answer-c",
                false,
            );
            let tree = journal.tree().unwrap();
            assert_eq!(tree.nodes.len(), 4);
            let user_c = tree.nodes[2].id.clone();
            let answer_c = tree.nodes[3].id.clone();
            journal
                .write_tree_state(
                    &metadata,
                    (&cached.session).into(),
                    &WorkflowState::default(),
                    Some(&cached.selection),
                )
                .unwrap();

            // The new reader resolves the whole log to the final committed
            // path A→B and rejects C instead of failing midway with unknown
            // targets. Reading must not modify the file.
            let path = dir.path().join(format!("{}.zst", journal.id().unwrap()));
            let before_bytes = std::fs::read(&path).unwrap();
            let before_mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
            let tree = journal.tree().unwrap();
            assert_eq!(tree.nodes.len(), 4);
            assert_eq!(tree.nodes[0].text, "question-a");
            assert_eq!(tree.nodes[1].text, "answer-a");
            assert_eq!(tree.nodes[2].text, "question-b");
            assert_eq!(tree.nodes[3].text, "answer-b");
            assert_eq!(tree.nodes[3].parent, Some(2));
            assert_eq!(tree.path(tree.leaf), vec![0, 1, 2, 3]);
            for id in [&user_c, &answer_c] {
                assert_unknown_target(&mut journal, id);
            }
            let view = journal.tree_view().unwrap();
            assert_eq!(view.records.len(), 4);
            for records in &view.records {
                assert!(!users(records).contains(&"question-c"));
                assert!(!answers(records).contains(&"answer-c"));
            }
            let listing = indexed_listing(dir.path()).unwrap();
            assert_eq!(listing.sessions[0].summary, "question-a");
            assert_eq!(listing.sessions[0].preview, "answer-a");
            assert!(listing.sessions[0].done);
            assert_eq!(std::fs::read(&path).unwrap(), before_bytes);
            assert_eq!(
                std::fs::metadata(&path).unwrap().modified().unwrap(),
                before_mtime
            );

            let id = journal.id().unwrap().to_owned();
            drop(journal);
            let restored =
                load_test(dir.path(), &dir.path().join(".locks"), Some(&id), true).unwrap();
            assert_eq!(text(&restored.checkpoint.session), text(&cached.session));
            assert!(!text(&restored.checkpoint.session).contains("question-c"));
            assert_eq!(users(&restored.replay), ["question-a", "question-b"]);
        }
    }

    fn tree_rewind_to_user_with_developer_hook_context_case() {
        use crate::agent::turn::{append_developer_to, response_input};
        use serde_json::json;
        for protocol in [Protocol::Completion, Protocol::Response] {
            let dir = tempfile::tempdir().unwrap();
            let metadata = metadata(dir.path());
            let mut journal = SessionJournal::new(dir.path().into());
            let mut session =
                Session::new("model".into(), protocol, "system".into(), EditMode::Replace);

            // First turn: normal question and answer
            turn(
                &mut journal,
                &mut session,
                &metadata,
                "first-q",
                "first-a",
                false,
            );

            // Second turn simulates a UserPromptSubmit hook appending additionalContext
            // (User + Developer)
            match &mut session {
                Session::Completion(request) => request.messages.push(
                    serde_json::from_value(json!({"role":"user","content":"hooked-user"})).unwrap(),
                ),
                Session::Response(request) => response_input(request).push(
                    serde_json::from_value(json!({"role":"user","content":"hooked-user"})).unwrap(),
                ),
            }
            append_developer_to(&mut session, "hook-extra-context".into());
            journal
                .sent(
                    &metadata,
                    (&session).into(),
                    &WorkflowState::default(),
                    Some("hooked-user"),
                    None,
                )
                .unwrap();
            journal.event(&AgentEvent::AssistantStarted);
            journal.event(&AgentEvent::AssistantFinished {
                text: "hooked-answer".into(),
            });
            match &mut session {
                Session::Completion(request) => request.messages.push(
                    serde_json::from_value(json!({"role":"assistant","content":"hooked-answer"}))
                        .unwrap(),
                ),
                Session::Response(request) => response_input(request).push(
                    serde_json::from_value(
                        json!({"type":"message","id":"message-a","role":"assistant","status":"completed","content":[{"type":"output_text","text":"hooked-answer","annotations":[]}]}),
                    )
                    .unwrap(),
                ),
            }
            journal.commit((&session).into()).unwrap();

            let tree = journal.tree().unwrap();
            let hooked_user_id = tree.nodes[2].id.clone();
            let prepared = journal.prepare_tree(&hooked_user_id).unwrap();
            let native_text = text(&prepared.session);
            assert!(!native_text.contains("hooked-user"), "{native_text}");
            assert!(!native_text.contains("hook-extra-context"), "{native_text}");
            assert!(native_text.contains("first-q"), "{native_text}");
            assert_eq!(prepared.draft.as_deref(), Some("hooked-user"));
        }
    }

    #[test]
    fn tree_rewind_durability_and_legacy_paths() {
        tree_rewind_invalidates_discarded_nodes_case();
        tree_legacy_reselection_log_resolves_final_path_case();
        tree_rewind_to_user_with_developer_hook_context_case();
    }
}
