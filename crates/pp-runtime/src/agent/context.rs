//! Transactional context compaction shared by the manual `/compact` entry
//! point and the automatic pre-request trigger.
//!
//! The summary request reuses the ordinary client path, but the temporary
//! summary history is never journaled (`on_request_sent` only checks the
//! journal; the original session is saved beforehand) and never replaces the
//! native session unless the compacted candidate has been committed with
//! [`SessionJournal::replace_history`]. Every failure path restores the
//! original native history and the stashed request controls first; no
//! history or request is ever cloned, only moved.

use anyhow::{Result, bail, ensure};
use async_openai::types::{
    chat::{
        ChatCompletionMessageToolCalls, ChatCompletionRequestAssistantMessageContent,
        ChatCompletionRequestMessage, ChatCompletionRequestUserMessage,
        ChatCompletionToolChoiceOption, CreateChatCompletionRequest, ToolChoiceOptions,
    },
    responses::{
        CreateResponse, EasyInputMessage, InputItem, InputParam, Item, MessageItem, Reasoning,
        ReasoningSummary, Role, ToolChoiceOptions as ResponseToolChoiceOptions, ToolChoiceParam,
    },
};
use pp_core::cancellation;
use pp_core::cancellation::CancellationToken;
use pp_core::cancellation::Cancelled;
use pp_core::context::estimate_tokens;
use pp_core::events::AgentEvent;
use pp_core::model::ThinkLevel;
use pp_core::plan::WorkflowState;
use pp_llm::CompletionTurn;
use pp_llm::OpenAiClient;
use pp_llm::ResponseTurn;
use std::collections::HashSet;

use super::turn::{log_model_request_finished, publish_project_load, response_input};
use super::{
    Agent, Session,
    persistence::{Metadata, SessionJournal, SessionRef},
};

const UNSUPPORTED_HISTORY: &str = "cannot compact: unsupported or incomplete history";
const EMPTY_SUMMARY: &str = pp_llm::EMPTY_SUMMARY;
const RETAINED_SUFFIX_MAX_TOKENS: u64 = 16384;
const SUMMARY_MAX_TOKENS: u64 = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactionOutcome {
    Compacted {
        before_tokens: u64,
        after_tokens: u64,
    },
    Unchanged,
    Cancelled,
}

/// Token budget for the retained native suffix: `min(16384, window / 5)`, or
/// 16384 when the current model has no explicit context window.
pub(super) fn retained_suffix_budget(context_window: Option<u64>) -> u64 {
    context_window.map_or(RETAINED_SUFFIX_MAX_TOKENS, |window| {
        RETAINED_SUFFIX_MAX_TOKENS.min(window / 5)
    })
}

/// Target length of the generated summary: `min(2048, max(1, window / 16))`,
/// or 2048 when the current model has no explicit context window.
pub(super) fn summary_budget(context_window: Option<u64>) -> u64 {
    context_window.map_or(SUMMARY_MAX_TOKENS, |window| {
        SUMMARY_MAX_TOKENS.min(window / 16).max(1)
    })
}

/// Output cap for the summary request itself.
fn summary_output_limit(summary_budget: u64) -> u32 {
    summary_budget.saturating_mul(2).min(u32::MAX as u64) as u32
}

/// Exclusive end indices of every complete native exchange in a Chat
/// Completions history. The leading system message (index 0) is allowed and
/// skipped; the rest must be user/developer messages, assistant replies, and
/// complete tool-call batches. A plain assistant reply closes its exchange; a
/// batch of function calls closes only after the tool messages for all of its
/// call ids. Missing, duplicate, or orphaned call/result relationships within
/// a batch are rejected with a fixed diagnostic, without touching the history.
pub(super) fn completion_boundaries(
    messages: &[ChatCompletionRequestMessage],
) -> Result<Vec<usize>> {
    super::tool_images::validate_chat(messages)
        .map_err(|_| anyhow::anyhow!(UNSUPPORTED_HISTORY))?;
    let mut boundaries = Vec::new();
    let mut pending: HashSet<&str> = HashSet::new();
    let mut answered: HashSet<&str> = HashSet::new();
    for (index, message) in messages.iter().enumerate() {
        match message {
            ChatCompletionRequestMessage::System(_) if index == 0 => {}
            ChatCompletionRequestMessage::Developer(_) => {
                ensure!(pending.is_empty(), UNSUPPORTED_HISTORY);
            }
            ChatCompletionRequestMessage::User(_) => {
                ensure!(pending.is_empty(), UNSUPPORTED_HISTORY);
                if super::tool_images::chat_id(message).is_some() {
                    // An image is part of the previous complete tool batch and must not land outside the retained suffix.
                    let boundary = boundaries
                        .last_mut()
                        .ok_or_else(|| anyhow::anyhow!(UNSUPPORTED_HISTORY))?;
                    *boundary = index + 1;
                }
            }
            ChatCompletionRequestMessage::Assistant(message) => {
                ensure!(pending.is_empty(), UNSUPPORTED_HISTORY);
                #[allow(deprecated)]
                let supported = message.audio.is_none() && message.function_call.is_none();
                ensure!(supported, UNSUPPORTED_HISTORY);
                let calls = message.tool_calls.as_deref().unwrap_or_default();
                if calls.is_empty() {
                    ensure!(pending.is_empty(), UNSUPPORTED_HISTORY);
                    boundaries.push(index + 1);
                    continue;
                }
                for call in calls {
                    let ChatCompletionMessageToolCalls::Function(call) = call else {
                        bail!(UNSUPPORTED_HISTORY);
                    };
                    let id = call.id.as_str();
                    ensure!(
                        !id.trim().is_empty() && !answered.contains(id) && pending.insert(id),
                        UNSUPPORTED_HISTORY
                    );
                }
            }
            ChatCompletionRequestMessage::Tool(message) => {
                let id = message.tool_call_id.as_str();
                ensure!(
                    !id.trim().is_empty() && pending.remove(id),
                    UNSUPPORTED_HISTORY
                );
                answered.insert(id);
                if pending.is_empty() {
                    answered.clear();
                    boundaries.push(index + 1);
                }
            }
            _ => bail!(UNSUPPORTED_HISTORY),
        }
    }
    ensure!(pending.is_empty(), UNSUPPORTED_HISTORY);
    Ok(boundaries)
}

/// Exclusive end indices of every complete native exchange in a Responses
/// history. A group of reasoning items, assistant output messages and
/// function calls closes only after the `function_call_output` for all of its
/// call ids, or — without calls — at the next user/developer item or the end
/// of the history. Reasoning never separates from its output, and call results
/// are never split from their calls.
pub(super) fn response_boundaries(items: &[InputItem]) -> Result<Vec<usize>> {
    let mut boundaries = Vec::new();
    let mut pending: HashSet<&str> = HashSet::new();
    let mut answered: HashSet<&str> = HashSet::new();
    let mut open = false;
    let mut has_output = false;
    for (index, item) in items.iter().enumerate() {
        match item {
            InputItem::EasyMessage(message) => match message.role {
                Role::User | Role::Developer => {
                    ensure!(pending.is_empty(), UNSUPPORTED_HISTORY);
                    if open {
                        ensure!(has_output, UNSUPPORTED_HISTORY);
                        boundaries.push(index);
                        open = false;
                        has_output = false;
                    }
                }
                Role::Assistant => {
                    open = true;
                    has_output = true;
                }
                _ => bail!(UNSUPPORTED_HISTORY),
            },
            // Native multimodal user messages and deserialized developer messages may take the full Input shape.
            InputItem::Item(Item::Message(MessageItem::Input(message)))
                if matches!(
                    message.role,
                    async_openai::types::responses::InputRole::User
                        | async_openai::types::responses::InputRole::Developer
                ) =>
            {
                ensure!(pending.is_empty(), UNSUPPORTED_HISTORY);
                if open {
                    ensure!(has_output, UNSUPPORTED_HISTORY);
                    boundaries.push(index);
                    open = false;
                    has_output = false;
                }
            }
            InputItem::Item(Item::Reasoning(_)) => open = true,
            InputItem::Item(Item::Message(MessageItem::Output(message))) => {
                ensure!(
                    message.status == async_openai::types::responses::OutputStatus::Completed,
                    UNSUPPORTED_HISTORY
                );
                open = true;
                has_output = true;
            }
            InputItem::Item(Item::FunctionCall(call)) => {
                let id = call.call_id.as_str();
                ensure!(
                    !id.trim().is_empty() && !answered.contains(id) && pending.insert(id),
                    UNSUPPORTED_HISTORY
                );
                open = true;
            }
            InputItem::Item(Item::FunctionCallOutput(output)) => {
                let Some(id) = output.call_id.as_deref().filter(|id| !id.trim().is_empty()) else {
                    bail!(UNSUPPORTED_HISTORY);
                };
                ensure!(pending.remove(id), UNSUPPORTED_HISTORY);
                answered.insert(id);
                if pending.is_empty() {
                    answered.clear();
                    boundaries.push(index + 1);
                    open = false;
                    has_output = false;
                }
            }
            _ => bail!(UNSUPPORTED_HISTORY),
        }
    }
    ensure!(pending.is_empty(), UNSUPPORTED_HISTORY);
    if open {
        ensure!(has_output, UNSUPPORTED_HISTORY);
        boundaries.push(items.len());
    }
    Ok(boundaries)
}

/// Picks the earliest boundary whose retained suffix fits the token budget,
/// always keeping at least the last complete exchange plus any trailing
/// user input. When even that mandatory suffix exceeds the budget it is kept
/// whole rather than split. Returns `None` when the history has no removable
/// complete exchange (fewer than two boundaries).
///
/// `suffix_cost` must be non-increasing over ascending boundaries: the suffix
/// of a later boundary is a sub-suffix of an earlier one, so binary search
/// finds the earliest fitting boundary without estimating every candidate.
pub(super) fn select_cutoff(
    boundaries: &[usize],
    budget: u64,
    mut suffix_cost: impl FnMut(usize) -> Result<u64>,
) -> Result<Option<usize>> {
    let Some(mandatory) = boundaries.len().checked_sub(2).map(|last| boundaries[last]) else {
        return Ok(None);
    };
    let candidates = &boundaries[..boundaries.len() - 1];
    let mut low = 0;
    let mut high = candidates.len();
    while low < high {
        let mid = (low + high) / 2;
        if suffix_cost(candidates[mid])? <= budget {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    Ok(Some(if low == candidates.len() {
        mandatory
    } else {
        candidates[low]
    }))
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
        return anyhow::anyhow!(EMPTY_SUMMARY);
    }
    error
}

fn completion_summary_text(turn: CompletionTurn) -> Result<String> {
    let calls_empty = turn
        .message
        .tool_calls
        .as_deref()
        .unwrap_or_default()
        .is_empty();
    let text = match turn.message.content {
        Some(ChatCompletionRequestAssistantMessageContent::Text(text)) if !turn.refusal => text,
        _ => String::new(),
    };
    ensure!(calls_empty && !text.trim().is_empty(), EMPTY_SUMMARY);
    Ok(text)
}

fn response_summary_text(turn: ResponseTurn) -> Result<String> {
    let has_refusal = turn.output.iter().any(|item| match item {
        async_openai::types::responses::OutputItem::Message(message) => {
            message.content.iter().any(|part| {
                matches!(
                    part,
                    async_openai::types::responses::OutputMessageContent::Refusal(_)
                )
            })
        }
        _ => false,
    });
    ensure!(
        !turn.has_calls && !turn.refusal && !has_refusal && !turn.text.trim().is_empty(),
        EMPTY_SUMMARY
    );
    Ok(turn.text)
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
            if let Some(window) = window {
                ensure!(
                    u128::from(estimate_tokens(request)?) + u128::from(spec.output_limit)
                        <= u128::from(window),
                    "cannot compact: summary request exceeds context window"
                );
            }
            alternate
                .complete_summary(request, cancellation, &mut sent, &mut |_| {})
                .and_then(completion_summary_text)
        }
        Session::Response(request) => {
            request.max_output_tokens = Some(spec.output_limit);
            if let Some(window) = window {
                ensure!(
                    u128::from(estimate_tokens(request)?) + u128::from(spec.output_limit)
                        <= u128::from(window),
                    "cannot compact: summary request exceeds context window"
                );
            }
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

fn summarize_completion_request(
    client: &mut OpenAiClient,
    request: &CreateChatCompletionRequest,
    journal: &mut SessionJournal,
    spec: &SummarySpec<'_>,
    pre_estimated: Option<u64>,
    cancellation: &CancellationToken,
) -> Result<String> {
    if let Some(window) = spec.context_window {
        let estimated = match pre_estimated {
            Some(tokens) => tokens,
            None => estimate_tokens(request)?,
        };
        ensure!(
            u128::from(estimated) + u128::from(spec.output_limit) <= u128::from(window),
            "cannot compact: summary request exceeds context window"
        );
    }
    tracing::info!(
        event = "model_request_started",
        pid = std::process::id(),
        protocol = "completion"
    );
    let started = std::time::Instant::now();
    let mut on_request_sent = || journal.check();
    let outcome = client.complete_summary(request, cancellation, &mut on_request_sent, &mut |_| {});
    journal.track_stats(client.take_stats_key(), false);
    log_model_request_finished("completion", started, &outcome);
    let result = outcome.and_then(completion_summary_text);
    summarize_fallback(
        result,
        || Session::Completion(Box::new(request.clone())),
        client,
        journal,
        spec,
        cancellation,
    )
}

fn summarize_response_request(
    client: &mut OpenAiClient,
    request: &CreateResponse,
    journal: &mut SessionJournal,
    spec: &SummarySpec<'_>,
    pre_estimated: Option<u64>,
    cancellation: &CancellationToken,
) -> Result<String> {
    if let Some(window) = spec.context_window {
        let estimated = match pre_estimated {
            Some(tokens) => tokens,
            None => estimate_tokens(request)?,
        };
        ensure!(
            u128::from(estimated) + u128::from(spec.output_limit) <= u128::from(window),
            "cannot compact: summary request exceeds context window"
        );
    }
    tracing::info!(
        event = "model_request_started",
        pid = std::process::id(),
        protocol = "response"
    );
    let started = std::time::Instant::now();
    let mut on_request_sent = || journal.check();
    let outcome = client.respond_summary(request, cancellation, &mut on_request_sent, &mut |_| {});
    journal.track_stats(client.take_stats_key(), false);
    log_model_request_finished("response", started, &outcome);
    let result = outcome.and_then(response_summary_text);
    summarize_fallback(
        result,
        || Session::Response(Box::new(request.clone())),
        client,
        journal,
        spec,
        cancellation,
    )
}

/// Restores the saved old prefix around the rejected candidate:
/// `[system, prefix..., suffix...]` without cloning any native item.
fn rollback_completion(
    request: &mut CreateChatCompletionRequest,
    prefix: Vec<ChatCompletionRequestMessage>,
) {
    // Candidate layout: [system, summary, suffix...].
    let suffix = request.messages.split_off(2);
    request.messages.pop();
    request.messages.extend(prefix);
    request.messages.extend(suffix);
}

/// Restores the saved old prefix around the rejected candidate:
/// `[prefix..., suffix...]` without cloning any native item.
fn rollback_response(request: &mut CreateResponse, prefix: Vec<InputItem>) {
    // Candidate layout: [summary, suffix...].
    let input = response_input(request);
    let suffix = input.split_off(1);
    input.clear();
    input.extend(prefix);
    input.extend(suffix);
}

/// Runs the transactional compaction for a Chat Completions session. The
/// summary request is assembled by moving the retained suffix out of the
/// request and stashing tools, tool choice and the output cap; the original
/// history and controls are restored on every failure path before the error
/// is propagated.
#[allow(deprecated)] // Preserve a restored legacy cap without sending two caps for summaries.
fn compact_completion(
    client: &mut OpenAiClient,
    request: &mut CreateChatCompletionRequest,
    journal: &mut SessionJournal,
    workflow: &WorkflowState,
    metadata: &Metadata<'_>,
    spec: &SummarySpec<'_>,
    cancellation: &CancellationToken,
) -> Result<CompactionOutcome> {
    let mut suffix = request.messages.split_off(spec.cutoff);
    // Keep the main session's system and tools definitions as is to reuse the prefix cache, forbid tool calls only via tool_choice=none,
    // and temporarily drop the reasoning level to the lowest allowed to save summary thinking output tokens.
    let tool_choice = if request.tools.is_some() {
        request
            .tool_choice
            .replace(ChatCompletionToolChoiceOption::Mode(
                ToolChoiceOptions::None,
            ))
    } else {
        request.tool_choice.take()
    };
    let reasoning_effort = request
        .reasoning_effort
        .replace(spec.summary_think_level.effort());
    let max_completion_tokens = request.max_completion_tokens.take();
    let max_tokens = request.max_tokens.take();
    request.max_completion_tokens = Some(spec.output_limit);
    request.messages.push(ChatCompletionRequestMessage::User(
        ChatCompletionRequestUserMessage {
            content: spec.instruction.into(),
            ..Default::default()
        },
    ));
    let mut dropped_tools = None;
    let mut original_system = None;
    let mut pre_estimated = None;
    if let Some(window) = spec.context_window
        && request.tools.is_some()
        && let Ok(estimated) = estimate_tokens(&*request)
    {
        if u128::from(estimated) + u128::from(spec.output_limit) > u128::from(window) {
            dropped_tools = request.tools.take();
            request.tool_choice = None;
            if let Some(system) = spec.fallback_system_without_tools
                && let Some(ChatCompletionRequestMessage::System(message)) =
                    request.messages.first_mut()
            {
                original_system = Some(std::mem::replace(&mut message.content, system.into()));
            }
        } else {
            pre_estimated = Some(estimated);
        }
    }
    let result = summarize_completion_request(
        client,
        &*request,
        journal,
        spec,
        pre_estimated,
        cancellation,
    );
    // Restore the stashed controls before judging the outcome.
    if let Some(tools) = dropped_tools {
        request.tools = Some(tools);
    }
    if let Some(content) = original_system
        && let Some(ChatCompletionRequestMessage::System(message)) = request.messages.first_mut()
    {
        message.content = content;
    }
    request.tool_choice = tool_choice;
    request.reasoning_effort = reasoning_effort;
    request.max_completion_tokens = max_completion_tokens;
    request.max_tokens = max_tokens;
    let summary = match result {
        Ok(summary) => summary,
        Err(error) => {
            request.messages.pop();
            request.messages.append(&mut suffix);
            if error.is::<Cancelled>() && !spec.automatic {
                client.cancel_pending_io();
                return Ok(CompactionOutcome::Cancelled);
            }
            return Err(error);
        }
    };
    // Candidate: original system, one wrapped summary user message, then the
    // untouched native suffix (dropping superseded dynamic AGENTS.md notices,
    // which will be consolidated into the fresh static prefix on next turn).
    request.messages.pop();
    let prefix = request.messages.split_off(1);
    let dropped_suffix_instructions: Vec<(usize, ChatCompletionRequestMessage)> = {
        let mut kept = Vec::with_capacity(suffix.len());
        let mut removed = Vec::new();
        for (idx, msg) in suffix.into_iter().enumerate() {
            let is_dynamic_rules = matches!(
                &msg,
                ChatCompletionRequestMessage::Developer(dev)
                    if matches!(
                        &dev.content,
                        async_openai::types::chat::ChatCompletionRequestDeveloperMessageContent::Text(t)
                            if t.starts_with(super::PROJECT_INSTRUCTIONS_PREFIX)
                    )
            );
            if is_dynamic_rules {
                removed.push((idx, msg));
            } else {
                kept.push(msg);
            }
        }
        suffix = kept;
        removed
    };
    request.messages.push(ChatCompletionRequestMessage::User(
        ChatCompletionRequestUserMessage {
            content: wrap_summary(&summary).into(),
            ..Default::default()
        },
    ));
    request.messages.append(&mut suffix);
    let restore_removed =
        |req: &mut CreateChatCompletionRequest,
         prefix: Vec<ChatCompletionRequestMessage>,
         removed: Vec<(usize, ChatCompletionRequestMessage)>| {
            rollback_completion(req, prefix);
            if !removed.is_empty() {
                let base = req.messages.len() - (req.messages.len() - spec.cutoff);
                let mut tail = req.messages.split_off(base);
                for (idx, msg) in removed {
                    tail.insert(idx.min(tail.len()), msg);
                }
                req.messages.append(&mut tail);
            }
        };
    let after_tokens = match estimate_tokens(&*request) {
        Ok(tokens) => tokens,
        Err(error) => {
            restore_removed(request, prefix, dropped_suffix_instructions);
            return Err(error);
        }
    };
    if !candidate_accepted(spec, after_tokens) {
        restore_removed(request, prefix, dropped_suffix_instructions);
        if spec.automatic {
            bail!("cannot compact: retained context exceeds automatic threshold");
        }
        return Ok(CompactionOutcome::Unchanged);
    }
    if let Err(error) =
        journal.replace_history(metadata, SessionRef::Completion(&*request), workflow)
    {
        restore_removed(request, prefix, dropped_suffix_instructions);
        return Err(error);
    }
    Ok(CompactionOutcome::Compacted {
        before_tokens: spec.before_tokens,
        after_tokens,
    })
}

/// Runs the transactional compaction for a Responses session; instructions
/// stay untouched and the candidate is `[summary, suffix...]` in native
/// items. Same restore-before-error guarantees as the Chat variant.
fn compact_response(
    client: &mut OpenAiClient,
    request: &mut CreateResponse,
    journal: &mut SessionJournal,
    workflow: &WorkflowState,
    metadata: &Metadata<'_>,
    spec: &SummarySpec<'_>,
    cancellation: &CancellationToken,
) -> Result<CompactionOutcome> {
    let mut suffix = response_input(request).split_off(spec.cutoff);
    // Keep the main session's instructions and tools as is to reuse the prefix cache, forbid tool calls only via tool_choice=none,
    // and temporarily drop the reasoning level to the lowest the target model allows; if carrying tools would overflow a very narrow window, remove them automatically.
    let tool_choice = if request.tools.is_some() {
        request
            .tool_choice
            .replace(ToolChoiceParam::Option(ResponseToolChoiceOptions::None))
    } else {
        request.tool_choice.take()
    };
    let reasoning = request.reasoning.replace(Reasoning {
        effort: Some(spec.summary_think_level.effort()),
        summary: (spec.summary_think_level != ThinkLevel::None)
            .then_some(ReasoningSummary::Concise),
        ..Default::default()
    });
    let max_output_tokens = request.max_output_tokens.take();
    request.max_output_tokens = Some(spec.output_limit);
    response_input(request).push(InputItem::EasyMessage(EasyInputMessage {
        role: Role::User,
        content: spec.instruction.into(),
        ..Default::default()
    }));
    let mut dropped_tools = None;
    let mut dropped_choice = None;
    let mut original_system = None;
    let mut pre_estimated = None;
    if let Some(window) = spec.context_window
        && request.tools.is_some()
        && let Ok(estimated) = estimate_tokens(&*request)
    {
        if u128::from(estimated) + u128::from(spec.output_limit) > u128::from(window) {
            dropped_tools = request.tools.take();
            dropped_choice = request.tool_choice.take();
            if let Some(system) = spec.fallback_system_without_tools {
                original_system = Some(request.instructions.replace(system.to_owned()));
            }
        } else {
            pre_estimated = Some(estimated);
        }
    }
    let result = summarize_response_request(
        client,
        &*request,
        journal,
        spec,
        pre_estimated,
        cancellation,
    );
    // Restore the stashed controls before judging the outcome.
    if let Some(tools) = dropped_tools {
        request.tools = Some(tools);
    }
    if let Some(instructions) = original_system {
        request.instructions = instructions;
    }
    let _ = dropped_choice;
    request.tool_choice = tool_choice;
    request.reasoning = reasoning;
    request.max_output_tokens = max_output_tokens;
    let summary = match result {
        Ok(summary) => summary,
        Err(error) => {
            let input = response_input(request);
            input.pop();
            input.append(&mut suffix);
            if error.is::<Cancelled>() && !spec.automatic {
                client.cancel_pending_io();
                return Ok(CompactionOutcome::Cancelled);
            }
            return Err(error);
        }
    };
    // Candidate: one wrapped summary user item, then the untouched native
    // suffix (dropping superseded dynamic AGENTS.md notices).
    let input = response_input(request);
    input.pop();
    let prefix = input.split_off(0);
    let dropped_suffix_instructions: Vec<(usize, InputItem)> = {
        let mut kept = Vec::with_capacity(suffix.len());
        let mut removed = Vec::new();
        for (idx, item) in suffix.into_iter().enumerate() {
            let is_dynamic_rules = matches!(
                &item,
                InputItem::EasyMessage(msg)
                    if msg.role == Role::Developer
                        && matches!(
                            &msg.content,
                            async_openai::types::responses::EasyInputContent::Text(t)
                                if t.starts_with(super::PROJECT_INSTRUCTIONS_PREFIX)
                        )
            );
            if is_dynamic_rules {
                removed.push((idx, item));
            } else {
                kept.push(item);
            }
        }
        suffix = kept;
        removed
    };
    input.push(InputItem::EasyMessage(EasyInputMessage {
        role: Role::User,
        content: wrap_summary(&summary).into(),
        ..Default::default()
    }));
    input.append(&mut suffix);
    let restore_removed =
        |req: &mut CreateResponse, prefix: Vec<InputItem>, removed: Vec<(usize, InputItem)>| {
            rollback_response(req, prefix);
            if !removed.is_empty() {
                let items = response_input(req);
                let mut tail = items.split_off(spec.cutoff.min(items.len()));
                for (idx, item) in removed {
                    tail.insert(idx.min(tail.len()), item);
                }
                items.append(&mut tail);
            }
        };
    let after_tokens = match estimate_tokens(&*request) {
        Ok(tokens) => tokens,
        Err(error) => {
            restore_removed(request, prefix, dropped_suffix_instructions);
            return Err(error);
        }
    };
    if !candidate_accepted(spec, after_tokens) {
        restore_removed(request, prefix, dropped_suffix_instructions);
        if spec.automatic {
            bail!("cannot compact: retained context exceeds automatic threshold");
        }
        return Ok(CompactionOutcome::Unchanged);
    }
    if let Err(error) = journal.replace_history(metadata, SessionRef::Response(&*request), workflow)
    {
        restore_removed(request, prefix, dropped_suffix_instructions);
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
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<CompactionOutcome> {
        let Some(cutoff) = self.compaction_cutoff()? else {
            return Ok(CompactionOutcome::Unchanged);
        };
        let changed = self.refresh_instructions_changed()?;
        self.persist_pending_input(None)?;
        self.continue_task_status();
        self.compact_impl_with_cutoff(false, (!changed).then_some(cutoff), cancellation, emit)
    }

    pub(super) fn compact_impl(
        &mut self,
        automatic: bool,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<CompactionOutcome> {
        self.compact_impl_with_cutoff(automatic, None, cancellation, emit)
    }

    fn compact_impl_with_cutoff(
        &mut self,
        automatic: bool,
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
                bail!("cannot compact: retained context exceeds automatic threshold");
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
        self.client.set_stats_context(self.journal.stats_context(
            &metadata,
            if automatic { "auto_compact" } else { "compact" },
            &self.request_skills,
        ));
        let outcome = match &mut self.session {
            Session::Completion(request) => compact_completion(
                &mut self.client,
                request,
                &mut self.journal,
                &self.workflow,
                &metadata,
                &spec,
                cancellation,
            ),
            Session::Response(request) => compact_response(
                &mut self.client,
                request,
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
        self.last_request_raw_tokens = None;
        // The history prefix was rebuilt: clear the session read dedup cache so a re-read of compacted content does not hit a stale stub.
        self.tools.invalidate_read_dedup();
        // The next refresh merges all currently active AGENTS.md back into the new static prefix.
        self.static_project_prompt = None;
        self.delivered_project_docs.clear();
        self.invalidate_instruction_refresh();
        let retained_turns = match &self.session {
            Session::Completion(request) => request
                .messages
                .iter()
                .filter(|m| matches!(m, ChatCompletionRequestMessage::Assistant(_)))
                .count(),
            Session::Response(request) => match &request.input {
                InputParam::Items(items) => items
                    .iter()
                    .filter(|i| matches!(i, InputItem::Item(Item::Reasoning(_))))
                    .count(),
                _ => 0,
            },
        };
        super::context_diagnosis::trim_for_retained_turns(
            &mut self.thinking_history,
            retained_turns,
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
                select_cutoff(&boundaries, budget, |cutoff| {
                    estimate_tokens(&&request.messages[cutoff..])
                })
            }
            Session::Response(request) => {
                let InputParam::Items(items) = &request.input else {
                    unreachable!("agent always uses an item array for Responses history");
                };
                let boundaries = response_boundaries(items)?;
                select_cutoff(&boundaries, budget, |cutoff| {
                    estimate_tokens(&&items[cutoff..])
                })
            }
        }
    }
}

#[cfg(test)]
mod tests;
