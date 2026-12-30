//! Transactional context compaction shared by the manual `/compact` entry
//! point and the automatic pre-request trigger.
//!
//! The summary request reuses the ordinary client path, but the temporary
//! summary history is never journaled (`on_request_sent` only checks the
//! journal; the original session is saved beforehand) and never replaces the
//! native session unless the compacted candidate has been committed with
//! [`SessionJournal::commit_compaction`]. Every failure path restores the
//! original native history and the stashed request controls first; no
//! history or request is ever cloned, only moved.

use anyhow::Result;
use async_openai::types::{
    chat::ChatCompletionRequestMessage,
    responses::{InputItem, InputParam, Role},
};
use pp_core::cancellation;
use pp_core::cancellation::CancellationToken;
use pp_core::cancellation::Cancelled;
use pp_core::context::estimate_tokens;
use pp_core::events::AgentEvent;
use pp_core::model::ThinkLevel;
use pp_core::plan::WorkflowState;
use pp_llm::OpenAiClient;

mod boundaries;
mod protocol;

#[cfg(test)]
use boundaries::select_cutoff;
use boundaries::summary_output_limit;
pub(super) use boundaries::{
    completion_boundaries, response_boundaries, retained_suffix_budget, summary_budget,
};
use protocol::{CompactableRequest, completion_summary_text, response_summary_text};

use super::turn::{log_model_request_finished, publish_project_load};
use super::{
    Agent, Session,
    persistence::{Metadata, SessionJournal},
};

const EMPTY_SUMMARY: &str = pp_llm::EMPTY_SUMMARY;

/// Signals that context compaction cannot proceed or produced an unusable summary
/// (as opposed to a local I/O, persistence, or control error).
#[derive(Debug)]
pub(super) struct CompactionUnavailable(pub(super) &'static str);

impl std::fmt::Display for CompactionUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for CompactionUnavailable {}

pub(super) fn is_compaction_unavailable(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.is::<CompactionUnavailable>())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactionOutcome {
    Compacted {
        before_tokens: u64,
        after_tokens: u64,
    },
    Unchanged,
    Cancelled,
}

/// The fixed user instruction sent after the old prefix to request a summary.
fn summary_instruction(summary_budget: u64) -> String {
    include_str!("../prompts/compact.md")
        .trim_end()
        .replace("{summary_budget}", &summary_budget.to_string())
}

/// Collect dynamic `[pp-project-instructions]` developer text located in the retained suffix (`cutoff..`).
fn suffix_project_instructions(session: &Session, cutoff: usize) -> Option<String> {
    let mut blocks = Vec::new();
    match session {
        Session::Completion(request) => {
            for message in request.messages.get(cutoff..).unwrap_or_default() {
                if let ChatCompletionRequestMessage::Developer(dev) = message
                    && let async_openai::types::chat::ChatCompletionRequestDeveloperMessageContent::Text(
                        text,
                    ) = &dev.content
                    && text.starts_with(super::PROJECT_INSTRUCTIONS_PREFIX)
                {
                    blocks.push(text.as_str());
                }
            }
        }
        Session::Response(request) => {
            if let InputParam::Items(items) = &request.input {
                for item in items.get(cutoff..).unwrap_or_default() {
                    if let InputItem::EasyMessage(msg) = item
                        && msg.role == Role::Developer
                        && let async_openai::types::responses::EasyInputContent::Text(text) =
                            &msg.content
                        && text.starts_with(super::PROJECT_INSTRUCTIONS_PREFIX)
                    {
                        blocks.push(text.as_str());
                    }
                }
            }
        }
    }
    (!blocks.is_empty()).then(|| blocks.join("\n\n"))
}

fn wrap_summary(summary: &str) -> String {
    format!("[Context summary]\n{summary}\n[/Context summary]")
}

/// The summary request reuses the shared response validation, so a provider's
/// generic protocol diagnostics (truncated finish, stream EOF before
/// completion, malformed shape) become the fixed summary diagnostic.
/// Transport errors, journal failures, and cancellation keep their existing
/// redacted messages; nothing is broadly remapped.
fn summary_error(error: anyhow::Error) -> anyhow::Error {
    if error.is::<Cancelled>() {
        return error;
    }
    let message = format!("{error:#}");
    if message.starts_with("Chat Completions protocol: ")
        || (message.starts_with("Responses protocol: ")
            && !message.starts_with("Responses protocol: response.failed")
            && !message.starts_with("Responses protocol: error event"))
    {
        return CompactionUnavailable(EMPTY_SUMMARY).into();
    }
    error
}

/// A compacted candidate is accepted only when it is strictly smaller than
/// the original request, and — for the automatic trigger — strictly below the
/// configured threshold. The automatic trigger only runs with a known window,
/// so an unknown window there fails the check.
fn candidate_accepted(spec: &SummarySpec<'_>, after_tokens: u64) -> bool {
    after_tokens < spec.before_tokens
        && (!spec.automatic
            || spec.context_window.is_some_and(|window| {
                u128::from(after_tokens) * 100
                    < u128::from(window) * u128::from(spec.threshold_percent)
            }))
}

/// Everything the protocol-specific compaction needs; built by
/// [`Agent::compact_impl`] once per attempt.
struct SummarySpec<'a> {
    fallback: Option<(
        &'a pp_config::config::ModelCatalog,
        &'a pp_config::config::RoleModel,
    )>,
    fallback_used: &'a std::cell::Cell<bool>,
    edit_mode: pp_config::config::EditMode,
    cutoff: usize,
    instruction: &'a str,
    output_limit: u32,
    context_window: Option<u64>,
    threshold_percent: u8,
    automatic: bool,
    before_tokens: u64,
    summary_think_level: ThinkLevel,
    /// Tool-less slim system prompt used only when carrying the full `system + tools` would overflow a very narrow context window.
    fallback_system_without_tools: Option<&'a str>,
}

/// Copy the already cut summary prefix only after the main summary request fails; the retained suffix is never copied or converted.
fn summarize_fallback(
    result: Result<String>,
    make_session: impl FnOnce() -> Session,
    client: &OpenAiClient,
    journal: &mut SessionJournal,
    spec: &SummarySpec<'_>,
    cancellation: &CancellationToken,
) -> Result<String> {
    cancellation::check(cancellation)?;
    let error = match result {
        Ok(text) => return Ok(text),
        Err(error) => error,
    };
    let Some((catalog, target)) = spec
        .fallback
        .filter(|_| pp_llm::retry::model_request_failed(&error))
    else {
        return Err(summary_error(error));
    };
    let mut session = make_session();
    let (mut alternate, window) = super::fallback::create_scratch_model(
        client,
        &mut session,
        catalog,
        target,
        spec.edit_mode,
    )?;
    session.set_tools(Vec::new());
    let mut sent = || journal.check();
    let result = match &mut session {
        Session::Completion(request) => {
            request.max_completion_tokens = Some(spec.output_limit);
            ensure_summary_within_window(request, window, spec.output_limit, None)?;
            alternate
                .complete_summary(request, cancellation, &mut sent, &mut |_| {})
                .and_then(completion_summary_text)
        }
        Session::Response(request) => {
            request.max_output_tokens = Some(spec.output_limit);
            ensure_summary_within_window(request, window, spec.output_limit, None)?;
            alternate
                .respond_summary(request, cancellation, &mut sent, &mut |_| {})
                .and_then(response_summary_text)
        }
    };
    journal.track_stats(alternate.take_stats_key(), false);
    let text = result.map_err(summary_error)?;
    cancellation::check(cancellation)?;
    spec.fallback_used.set(true);
    Ok(text)
}

fn ensure_summary_within_window<R: serde::Serialize>(
    request: &R,
    context_window: Option<u64>,
    output_limit: u32,
    pre_estimated: Option<u64>,
) -> Result<()> {
    if let Some(window) = context_window {
        let estimated = match pre_estimated {
            Some(tokens) => tokens,
            None => estimate_tokens(request)?,
        };
        if u128::from(estimated) + u128::from(output_limit) > u128::from(window) {
            return Err(CompactionUnavailable(
                "cannot compact: summary request exceeds context window",
            )
            .into());
        }
    }
    Ok(())
}

fn summarize_request<R: CompactableRequest>(
    client: &mut OpenAiClient,
    request: &R,
    journal: &mut SessionJournal,
    spec: &SummarySpec<'_>,
    pre_estimated: Option<u64>,
    cancellation: &CancellationToken,
) -> Result<String> {
    ensure_summary_within_window(
        request,
        spec.context_window,
        spec.output_limit,
        pre_estimated,
    )?;
    tracing::info!(
        event = "model_request_started",
        pid = std::process::id(),
        protocol = R::LOG_LABEL
    );
    let started = std::time::Instant::now();
    let mut on_request_sent = || journal.check();
    let max_attempts = super::fallback::request_max_attempts(spec.fallback.is_some());
    let result = request.send_summary(client, cancellation, max_attempts, &mut on_request_sent);
    journal.track_stats(client.take_stats_key(), false);
    log_model_request_finished(R::LOG_LABEL, started, &result);
    summarize_fallback(
        result,
        || request.clone().wrap_session(),
        client,
        journal,
        spec,
        cancellation,
    )
}

/// Runs transactional compaction: moves the retained suffix out of the request, stashes tools,
/// `tool_choice`, reasoning, and output caps, and restores the original history and controls on
/// every failure path before propagating any error.
fn compact_request<R: CompactableRequest>(
    client: &mut OpenAiClient,
    request: &mut R,
    journal: &mut SessionJournal,
    workflow: &WorkflowState,
    metadata: &Metadata<'_>,
    spec: &SummarySpec<'_>,
    cancellation: &CancellationToken,
) -> Result<CompactionOutcome> {
    let mut suffix = request.split_off_suffix(spec.cutoff);
    let (stash, pre_estimated) = request.stash_and_configure(
        spec.summary_think_level,
        spec.output_limit,
        spec.instruction,
        spec.context_window,
        spec.fallback_system_without_tools,
    );
    let result = summarize_request(client, request, journal, spec, pre_estimated, cancellation);
    // Restore the stashed controls before judging the outcome.
    request.restore_controls(stash);
    let summary = match result {
        Ok(summary) => summary,
        Err(error) => {
            request.pop_tail_and_append(&mut suffix);
            if error.is::<Cancelled>() && !spec.automatic {
                client.cancel_pending_io();
                return Ok(CompactionOutcome::Cancelled);
            }
            return Err(error);
        }
    };
    let prefix = request.take_prefix_and_install_summary(wrap_summary(&summary));
    let mut kept = Vec::with_capacity(suffix.len());
    let mut removed = Vec::new();
    for (idx, item) in suffix.into_iter().enumerate() {
        if R::is_dynamic_rule(&item) {
            removed.push((idx, item));
        } else {
            kept.push(item);
        }
    }
    request.append_items(&mut kept);
    let restore_removed = |req: &mut R, prefix: Vec<R::Item>, removed: Vec<(usize, R::Item)>| {
        req.rollback(prefix);
        if !removed.is_empty() {
            req.restore_removed_instructions(spec.cutoff, removed);
        }
    };
    let after_tokens = match estimate_tokens(&*request) {
        Ok(tokens) => tokens,
        Err(error) => {
            restore_removed(request, prefix, removed);
            return Err(error);
        }
    };
    if !candidate_accepted(spec, after_tokens) {
        restore_removed(request, prefix, removed);
        if spec.automatic {
            return Err(CompactionUnavailable(
                "cannot compact: retained context exceeds automatic threshold",
            )
            .into());
        }
        return Ok(CompactionOutcome::Unchanged);
    }
    if let Err(error) =
        journal.commit_compaction(metadata, request.as_session_ref(), workflow, cancellation)
    {
        restore_removed(request, prefix, removed);
        if error.is::<Cancelled>() {
            return cancelled_outcome(spec.automatic);
        }
        return Err(error);
    }
    Ok(CompactionOutcome::Compacted {
        before_tokens: spec.before_tokens,
        after_tokens,
    })
}

fn cancelled_outcome(automatic: bool) -> Result<CompactionOutcome> {
    if automatic {
        Err(Cancelled.into())
    } else {
        Ok(CompactionOutcome::Cancelled)
    }
}

impl Agent {
    /// Manual `/compact` entry point. The current session is saved with
    /// [`SessionJournal::sent`] before the history is disassembled, using the
    /// refreshed skills instructions; a session with nothing to compact
    /// returns `Unchanged` without touching skills, the journal, or the
    /// network, so an empty session never creates a journal.
    pub fn compact(
        &mut self,
        focus: Option<&str>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<CompactionOutcome> {
        let Some(cutoff) = self.compaction_cutoff()? else {
            return Ok(CompactionOutcome::Unchanged);
        };
        let changed = self.refresh_instructions_changed()?;
        self.persist_pending_input(None)?;
        self.continue_task_status();
        self.compact_impl_with_cutoff(
            false,
            focus,
            (!changed).then_some(cutoff),
            cancellation,
            emit,
        )
    }

    pub(super) fn compact_impl(
        &mut self,
        automatic: bool,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<CompactionOutcome> {
        self.compact_impl_with_cutoff(automatic, None, None, cancellation, emit)
    }

    fn compact_impl_with_cutoff(
        &mut self,
        automatic: bool,
        focus: Option<&str>,
        precomputed_cutoff: Option<usize>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<CompactionOutcome> {
        let cutoff = match precomputed_cutoff {
            Some(cutoff) => Some(cutoff),
            None => self.compaction_cutoff()?,
        };
        let Some(cutoff) = cutoff else {
            if automatic {
                return Err(CompactionUnavailable(
                    "cannot compact: retained context exceeds automatic threshold",
                )
                .into());
            }
            return Ok(CompactionOutcome::Unchanged);
        };
        if cancellation.is_cancelled() {
            if !automatic {
                self.client.cancel_pending_io();
            }
            return cancelled_outcome(automatic);
        }
        self.refresh_instructions()?;
        if self.pending_instructions.is_some() {
            self.persist_pending_input(None)?;
        }
        publish_project_load(
            &mut self.pending_project_load,
            &mut self.reported_project_load,
            &mut self.journal,
            emit,
        )?;
        let before_tokens = self.context_usage()?.estimated_tokens;
        let budget = summary_budget(self.current_model.context_window);
        let mut instruction = summary_instruction(budget);
        if let Some(focus) = focus.map(str::trim).filter(|text| !text.is_empty()) {
            instruction.push_str(
                "\n\n## Additional Focus Instructions\nPrioritize preserving the following details requested by the user in the summary:\n",
            );
            instruction.push_str(focus);
        }
        // If new AGENTS.md changes were just refreshed before compaction (already appended at the end of the retained suffix), attach them to the end of
        // the summary instruction too, keeping system+old_prefix cache hits while ensuring the summary model follows the latest project rules.
        if let Some(extra_rules) = suffix_project_instructions(&self.session, cutoff) {
            instruction.push_str("\n\n");
            instruction.push_str(&extra_rules);
        }
        let summary_think_level =
            super::lowest_think_level(&self.current_model.thinking, self.think_level);
        // Only needed when a narrow window has to fall back to the tool-less slim system; a large window reuses the original system+tools prefix cache.
        let fallback_system_without_tools =
            if self.prompt_source.is_some() && self.current_model.context_window.is_some() {
                Some(self.compose_prompt(
                    &crate::subagent::catalog::workflow_instructions(
                        &self.workflow,
                        self.tools.plan_dir(),
                    ),
                    self.workflow.mode_name(),
                    &self.current_model.model,
                    Vec::new(),
                )?)
            } else {
                None
            };
        let fallback_used = std::cell::Cell::new(false);
        // The fallback summary model comes from the active role's fallback: the main session no longer arms DEFAULT routes, so `role_route` alone is not enough.
        let fallback_target = self
            .role_fallback()
            .filter(|(primary, _)| primary == &self.current_model.reference)
            .map(|(_, target)| target);
        let fallback = fallback_target
            .as_ref()
            .map(|target| (&self.catalog, target));
        let spec = SummarySpec {
            edit_mode: self.tools.edit_mode(),
            fallback,
            fallback_used: &fallback_used,
            cutoff,
            instruction: &instruction,
            output_limit: summary_output_limit(budget),
            context_window: self.current_model.context_window,
            threshold_percent: self.auto_compact_threshold_percent,
            automatic,
            before_tokens,
            summary_think_level,
            fallback_system_without_tools: fallback_system_without_tools.as_deref(),
        };
        emit(AgentEvent::CompactionStarted { automatic });
        let metadata = super::agent_metadata!(self);
        self.client.set_stats_context(self.journal.stats_context(
            &metadata,
            if automatic { "auto_compact" } else { "compact" },
            &self.request_skills,
        ));
        let outcome = match &mut self.session {
            Session::Completion(request) => compact_request(
                &mut self.client,
                &mut **request,
                &mut self.journal,
                &self.workflow,
                &metadata,
                &spec,
                cancellation,
            ),
            Session::Response(request) => compact_request(
                &mut self.client,
                &mut **request,
                &mut self.journal,
                &self.workflow,
                &metadata,
                &spec,
                cancellation,
            ),
        }?;
        let (before_tokens, after_tokens) = match outcome {
            CompactionOutcome::Compacted {
                before_tokens,
                after_tokens,
            } => (before_tokens, after_tokens),
            other => return Ok(other),
        };
        // Compaction only rewrites history and does not change session identity: cumulative session output is kept.
        self.last_request = None;
        self.transmission = Default::default();
        self.client.reset_continuation();
        self.last_request_raw_tokens = None;
        // The history prefix was rebuilt: clear the session read dedup cache so a re-read of compacted content does not hit a stale stub.
        self.tools.invalidate_read_dedup();
        // The next refresh merges all currently active AGENTS.md back into the new static prefix.
        self.static_project_prompt = None;
        self.delivered_project_docs.clear();
        self.invalidate_instruction_refresh();
        super::context_diagnosis::trim_for_retained_turns(
            &mut self.thinking_history,
            self.session.retained_thinking_turns(),
        );
        if fallback_used.get() {
            self.activate_fallback(emit)?;
        }
        emit(AgentEvent::CompactionFinished {
            before_tokens,
            after_tokens,
        });
        self.publish_context(emit)?;
        Ok(CompactionOutcome::Compacted {
            before_tokens,
            after_tokens,
        })
    }

    /// The earliest boundary cutoff whose retained suffix fits the budget,
    /// or `None` when the session has no removable complete exchange.
    pub(super) fn compaction_cutoff(&self) -> Result<Option<usize>> {
        let budget = retained_suffix_budget(self.current_model.context_window);
        match &self.session {
            Session::Completion(request) => {
                let boundaries = completion_boundaries(&request.messages)?;
                select_cutoff_reverse(&boundaries, &request.messages, budget)
            }
            Session::Response(request) => {
                let InputParam::Items(items) = &request.input else {
                    unreachable!("agent always uses an item array for Responses history");
                };
                let boundaries = response_boundaries(items)?;
                select_cutoff_reverse(&boundaries, items, budget)
            }
        }
    }
}

/// Linear reverse suffix scan: accumulates `estimate_bytes` from the tail once instead of
/// binary-searching and re-serializing overlapping suffixes O(log N) times.
fn select_cutoff_reverse<T: serde::Serialize>(
    boundaries: &[usize],
    items: &[T],
    budget: u64,
) -> Result<Option<usize>> {
    let Some(&mandatory) = boundaries
        .len()
        .checked_sub(2)
        .map(|last| &boundaries[last])
    else {
        return Ok(None);
    };
    let candidates = &boundaries[..boundaries.len() - 1];
    let mut acc = pp_core::context::MessageBytes::default();
    let mut cursor = items.len();
    let mut selected = mandatory;
    for &cutoff in candidates.iter().rev() {
        for item in &items[cutoff..cursor] {
            let entry = pp_core::context::estimate_bytes(item)?;
            acc.push(entry);
        }
        cursor = cutoff;
        // JSON array brackets `[]` add 2 bytes over the comma-separated element sum.
        let tokens = pp_core::context::estimate_tokens_from_bytes(2 + acc.total());
        if tokens <= budget {
            selected = cutoff;
        } else {
            break;
        }
    }
    Ok(Some(selected))
}

#[cfg(test)]
mod tests;
