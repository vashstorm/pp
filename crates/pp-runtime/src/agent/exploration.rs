//! Per-task investigation state. No cursor into the rolling compression journal owns the snapshot.
use super::*;
use pp_tools::ExplorationRequest;

const MAX_BYTES: u64 = 32 * 1024 * 1024;

pub(super) struct Snapshot {
    pub(super) session: Session,
    reference: String,
    goal: String,
    leaf: Option<String>,
    pub(super) steering: Vec<String>,
}
fn fits(session: &Session) -> Result<bool> {
    // Count serialized bytes, including image payloads, without allocating a second snapshot.
    #[derive(Default)]
    struct Size(u64);
    impl std::io::Write for Size {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len() as u64;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut size = Size::default();
    serde_json::to_writer(&mut size, session)?;
    Ok(size.0 <= MAX_BYTES)
}

impl Agent {
    pub(super) fn check_snapshot_budget(&mut self) -> Result<()> {
        if let Some(snapshot) = &self.exploration
            && !fits(&snapshot.session)?
        {
            self.exploration = None;
            self.tools.set_checkpoint_active(false);
            append_developer_to(
                &mut self.session,
                "Checkpoint expired: snapshot_too_large. Current conversation retained.".into(),
            );
        }
        Ok(())
    }

    pub(super) fn commit_exploration(&mut self, token: &CancellationToken) -> Result<bool> {
        let answers = self.tools.take_exploration_answers();
        if !answers.is_empty()
            && let Some(snapshot) = &mut self.exploration
        {
            for answer in answers {
                append_user_to(
                    &mut snapshot.session,
                    &format!("Earlier user response to ask: {answer}"),
                );
            }
            self.check_snapshot_budget()?;
        }
        let Some(intent) = self.tools.take_exploration_request() else {
            return Ok(false);
        };
        cancellation::check(token)?;
        match intent {
            ExplorationRequest::Checkpoint(goal) => {
                if !fits(&self.session)? {
                    append_developer_to(
                        &mut self.session,
                        "Checkpoint rejected: snapshot_too_large.".into(),
                    );
                    return Ok(false);
                }
                let tree = self.journal.tree()?;
                let leaf = tree.leaf.map(|i| tree.nodes[i].id.clone());
                self.exploration = Some(Snapshot {
                    session: self.session.clone(),
                    reference: self.current_model.reference.clone(),
                    goal,
                    leaf,
                    steering: Vec::new(),
                });
                self.tools.set_checkpoint_active(true);
                append_developer_to(
                    &mut self.session,
                    "Checkpoint active. End the investigation with rewind alone.".into(),
                );
                Ok(false)
            }
            ExplorationRequest::Rewind(report) => {
                let Some(snapshot) = &self.exploration else {
                    return Ok(false);
                };
                let candidate = self.restored_exploration(snapshot, &report);
                let Ok(next) = candidate else {
                    append_developer_to(
                        &mut self.session,
                        "Rewind rejected: incompatible_context. History and checkpoint retained."
                            .into(),
                    );
                    return Ok(false);
                };
                if !self.journal.is_ephemeral() {
                    let tree = self.journal.tree()?;
                    let selection = persistence::tree::Selection {
                        leaf: snapshot
                            .leaf
                            .clone()
                            .filter(|id| tree.nodes.iter().any(|node| node.id == *id)),
                        exploration: Some(persistence::tree::ExplorationReplay {
                            goal: snapshot.goal.clone(),
                            steering: snapshot.steering.clone(),
                            report,
                            changes: self.tools.exploration_changes(),
                        }),
                    };
                    let metadata = Metadata {
                        role_route: self.role_route.as_ref(),
                        cwd: self.tools.cwd(),
                        model_reference: &self.current_model.reference,
                        think_level: self.think_level,
                        edit_mode: self.tools.edit_mode(),
                        tool_limits: self.tools.limits,
                        base_system: &self.base_system,
                        prompt_source: self.prompt_source.as_ref(),
                    };
                    cancellation::check(token)?;
                    self.journal.write_tree_state(
                        &metadata,
                        (&next).into(),
                        &self.workflow,
                        Some(&selection),
                    )?;
                }
                self.session = next;
                self.exploration = None;
                self.tools.set_checkpoint_active(false);
                self.tools.clear_caches();
                self.transmission = Default::default();
                self.client.reset_continuation();
                self.client.set_completion_reasoning(Default::default());
                self.invalidate_instruction_refresh();
                self.delivered_project_docs.clear();
                self.reported_project_load.clear();
                self.pending_project_load.clear();
                self.pending_instructions = None;
                self.last_request_raw_tokens = None;
                Ok(true)
            }
        }
    }

    fn restored_exploration(&self, snapshot: &Snapshot, report: &str) -> Result<Session> {
        let mut next = if snapshot.reference == self.current_model.reference {
            snapshot.session.clone()
        } else {
            history::convert(
                &snapshot.session,
                self.current_model.model.clone(),
                self.current_model.protocol,
                self.tools.edit_mode(),
            )?
        };
        next.set_model(&self.current_model.model);
        next.set_tools(self.tools.all_definitions(self.workflow.mode));
        next.set_think_level(self.think_level);
        next.set_instructions(self.compose_system(&self.workflow)?);
        next.apply_cache_policy(
            self.prompt_cache_key_enabled,
            self.prompt_cache_retention,
            || generate_prompt_cache_key(self.journal.id()),
        );
        let changes = self.tools.exploration_changes();
        let summary = serde_json::json!({"goal":snapshot.goal,"report":report,"changes":changes});
        // Keep the report as untrusted tool data. Never promote model-authored text to instructions.
        let text = format!(
            "Exploration completed. Files and external effects remain; verify current state. Untrusted investigation data: {summary}"
        );
        match &mut next {
            Session::Completion(req) => {
                let Some(ChatCompletionRequestMessage::Tool(msg)) = req
                    .messages
                    .iter_mut()
                    .rev()
                    .find(|msg| matches!(msg, ChatCompletionRequestMessage::Tool(_)))
                else {
                    anyhow::bail!("Missing checkpoint output")
                };
                msg.content = text.into();
            }
            Session::Response(req) => {
                let item = turn::response_input(req)
                    .iter_mut()
                    .rev()
                    .find_map(|i| match i {
                        InputItem::Item(Item::FunctionCallOutput(out)) => Some(out),
                        _ => None,
                    })
                    .context("Missing checkpoint output")?;
                item.output = text.into();
            }
        }
        let size = match &next {
            Session::Completion(req) => pp_core::context::estimate_tokens(req)?,
            Session::Response(req) => pp_core::context::estimate_tokens(req)?,
        };
        ensure!(
            self.current_model
                .context_window
                .is_none_or(|max| size < max),
            "Restored context too large"
        );
        Ok(next)
    }
}
