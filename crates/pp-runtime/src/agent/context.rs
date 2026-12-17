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
        ensure!(
            u128::from(estimated) + u128::from(output_limit) <= u128::from(window),
            "cannot compact: summary request exceeds context window"
        );
    }
    Ok(())
}

trait CompactableRequest: Sized + Clone + serde::Serialize {
    const LOG_LABEL: &'static str;
    type Item;
    type Stash;

    fn as_session_ref(&self) -> SessionRef<'_>;
    fn wrap_session(self) -> Session;
    fn send_summary(
        &self,
        client: &mut OpenAiClient,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_sent: &mut dyn FnMut() -> Result<()>,
    ) -> Result<String>;
    fn split_off_suffix(&mut self, cutoff: usize) -> Vec<Self::Item>;
    fn stash_and_configure(
        &mut self,
        think_level: ThinkLevel,
        output_limit: u32,
        instruction: &str,
        window: Option<u64>,
        fallback_system: Option<&str>,
    ) -> (Self::Stash, Option<u64>);
    fn restore_controls(&mut self, stash: Self::Stash);
    fn pop_tail_and_append(&mut self, suffix: &mut Vec<Self::Item>);
    fn take_prefix_and_install_summary(&mut self, wrapped_summary: String) -> Vec<Self::Item>;
    fn is_dynamic_rule(item: &Self::Item) -> bool;
    fn append_items(&mut self, items: &mut Vec<Self::Item>);
    fn rollback(&mut self, prefix: Vec<Self::Item>);
    fn restore_removed_instructions(&mut self, cutoff: usize, removed: Vec<(usize, Self::Item)>);
}

struct CompletionStash {
    tool_choice: Option<ChatCompletionToolChoiceOption>,
    reasoning_effort: Option<async_openai::types::chat::ReasoningEffort>,
    max_completion_tokens: Option<u32>,
    max_tokens: Option<u32>,
    dropped_tools: Option<Vec<async_openai::types::chat::ChatCompletionTools>>,
    original_system: Option<async_openai::types::chat::ChatCompletionRequestSystemMessageContent>,
}

impl CompactableRequest for CreateChatCompletionRequest {
    const LOG_LABEL: &'static str = "completion";
    type Item = ChatCompletionRequestMessage;
    type Stash = CompletionStash;

    fn as_session_ref(&self) -> SessionRef<'_> {
        SessionRef::Completion(self)
    }

    fn wrap_session(self) -> Session {
        Session::Completion(Box::new(self))
    }

    fn send_summary(
        &self,
        client: &mut OpenAiClient,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_sent: &mut dyn FnMut() -> Result<()>,
    ) -> Result<String> {
        client
            .complete_summary_with_max_attempts(
                self,
                cancellation,
                max_attempts,
                on_sent,
                &mut |_| {},
            )
            .and_then(completion_summary_text)
    }

    fn split_off_suffix(&mut self, cutoff: usize) -> Vec<Self::Item> {
        self.messages.split_off(cutoff)
    }

    #[allow(deprecated)] // Preserve a restored legacy cap without sending two caps for summaries.
    fn stash_and_configure(
        &mut self,
        think_level: ThinkLevel,
        output_limit: u32,
        instruction: &str,
        window: Option<u64>,
        fallback_system: Option<&str>,
    ) -> (Self::Stash, Option<u64>) {
        // Keep the main session's system and tools definitions as is to reuse the prefix cache,
        // forbid tool calls only via tool_choice=none, and temporarily drop reasoning to the lowest allowed.
        let tool_choice = if self.tools.is_some() {
            self.tool_choice
                .replace(ChatCompletionToolChoiceOption::Mode(
                    ToolChoiceOptions::None,
                ))
        } else {
            self.tool_choice.take()
        };
        let reasoning_effort = self.reasoning_effort.replace(think_level.effort());
        let max_completion_tokens = self.max_completion_tokens.take();
        let max_tokens = self.max_tokens.take();
        self.max_completion_tokens = Some(output_limit);
        self.messages.push(ChatCompletionRequestMessage::User(
            ChatCompletionRequestUserMessage {
                content: instruction.into(),
                ..Default::default()
            },
        ));
        let mut dropped_tools = None;
        let mut original_system = None;
        let mut pre_estimated = None;
        if let Some(window) = window
            && self.tools.is_some()
            && let Ok(estimated) = estimate_tokens(&*self)
        {
            if u128::from(estimated) + u128::from(output_limit) > u128::from(window) {
                dropped_tools = self.tools.take();
                self.tool_choice = None;
                if let Some(system) = fallback_system
                    && let Some(ChatCompletionRequestMessage::System(message)) =
                        self.messages.first_mut()
                {
                    original_system = Some(std::mem::replace(&mut message.content, system.into()));
                }
            } else {
                pre_estimated = Some(estimated);
            }
        }
        (
            CompletionStash {
                tool_choice,
                reasoning_effort,
                max_completion_tokens,
                max_tokens,
                dropped_tools,
                original_system,
            },
            pre_estimated,
        )
    }

    #[allow(deprecated)]
    fn restore_controls(&mut self, stash: Self::Stash) {
        if let Some(tools) = stash.dropped_tools {
            self.tools = Some(tools);
        }
        if let Some(content) = stash.original_system
            && let Some(ChatCompletionRequestMessage::System(message)) = self.messages.first_mut()
        {
            message.content = content;
        }
        self.tool_choice = stash.tool_choice;
        self.reasoning_effort = stash.reasoning_effort;
        self.max_completion_tokens = stash.max_completion_tokens;
        self.max_tokens = stash.max_tokens;
    }

    fn pop_tail_and_append(&mut self, suffix: &mut Vec<Self::Item>) {
        self.messages.pop();
        self.messages.append(suffix);
    }

    fn take_prefix_and_install_summary(&mut self, wrapped_summary: String) -> Vec<Self::Item> {
        self.messages.pop();
        let prefix = self.messages.split_off(1);
        self.messages.push(ChatCompletionRequestMessage::User(
            ChatCompletionRequestUserMessage {
                content: wrapped_summary.into(),
                ..Default::default()
            },
        ));
        prefix
    }

    fn is_dynamic_rule(item: &Self::Item) -> bool {
        matches!(
            item,
            ChatCompletionRequestMessage::Developer(dev)
                if matches!(
                    &dev.content,
                    async_openai::types::chat::ChatCompletionRequestDeveloperMessageContent::Text(t)
                        if t.starts_with(super::PROJECT_INSTRUCTIONS_PREFIX)
                )
        )
    }

    fn append_items(&mut self, items: &mut Vec<Self::Item>) {
        self.messages.append(items);
    }

    fn rollback(&mut self, prefix: Vec<Self::Item>) {
        // Candidate layout: [system, summary, suffix...].
        let suffix = self.messages.split_off(2);
        self.messages.pop();
        self.messages.extend(prefix);
        self.messages.extend(suffix);
    }

    fn restore_removed_instructions(&mut self, cutoff: usize, removed: Vec<(usize, Self::Item)>) {
        let base = cutoff.min(self.messages.len());
        let mut tail = self.messages.split_off(base);
        for (idx, msg) in removed {
            tail.insert(idx.min(tail.len()), msg);
        }
        self.messages.append(&mut tail);
    }
}

struct ResponseStash {
    tool_choice: Option<ToolChoiceParam>,
    reasoning: Option<Reasoning>,
    max_output_tokens: Option<u32>,
    dropped_tools: Option<Vec<async_openai::types::responses::Tool>>,
    original_system: Option<Option<String>>,
}

impl CompactableRequest for CreateResponse {
    const LOG_LABEL: &'static str = "response";
    type Item = InputItem;
    type Stash = ResponseStash;

    fn as_session_ref(&self) -> SessionRef<'_> {
        SessionRef::Response(self)
    }

    fn wrap_session(self) -> Session {
        Session::Response(Box::new(self))
    }

    fn send_summary(
        &self,
        client: &mut OpenAiClient,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_sent: &mut dyn FnMut() -> Result<()>,
    ) -> Result<String> {
        client
            .respond_summary_with_max_attempts(
                self,
                cancellation,
                max_attempts,
                on_sent,
                &mut |_| {},
            )
            .and_then(response_summary_text)
    }

    fn split_off_suffix(&mut self, cutoff: usize) -> Vec<Self::Item> {
        response_input(self).split_off(cutoff)
    }

    fn stash_and_configure(
        &mut self,
        think_level: ThinkLevel,
        output_limit: u32,
        instruction: &str,
        window: Option<u64>,
        fallback_system: Option<&str>,
    ) -> (Self::Stash, Option<u64>) {
        let tool_choice = if self.tools.is_some() {
            self.tool_choice
                .replace(ToolChoiceParam::Option(ResponseToolChoiceOptions::None))
        } else {
            self.tool_choice.take()
        };
        let reasoning = self.reasoning.replace(Reasoning {
            effort: Some(think_level.effort()),
            summary: (think_level != ThinkLevel::None).then_some(ReasoningSummary::Concise),
            ..Default::default()
        });
        let max_output_tokens = self.max_output_tokens.take();
        self.max_output_tokens = Some(output_limit);
        response_input(self).push(InputItem::EasyMessage(EasyInputMessage {
            role: Role::User,
            content: instruction.into(),
            ..Default::default()
        }));
        let mut dropped_tools = None;
        let mut original_system = None;
        let mut pre_estimated = None;
        if let Some(window) = window
            && self.tools.is_some()
            && let Ok(estimated) = estimate_tokens(&*self)
        {
            if u128::from(estimated) + u128::from(output_limit) > u128::from(window) {
                dropped_tools = self.tools.take();
                self.tool_choice = None;
                if let Some(system) = fallback_system {
                    original_system = Some(self.instructions.replace(system.to_owned()));
                }
            } else {
                pre_estimated = Some(estimated);
            }
        }
        (
            ResponseStash {
                tool_choice,
                reasoning,
                max_output_tokens,
                dropped_tools,
                original_system,
            },
            pre_estimated,
        )
    }

    fn restore_controls(&mut self, stash: Self::Stash) {
        if let Some(tools) = stash.dropped_tools {
            self.tools = Some(tools);
        }
        if let Some(instructions) = stash.original_system {
            self.instructions = instructions;
        }
        self.tool_choice = stash.tool_choice;
        self.reasoning = stash.reasoning;
        self.max_output_tokens = stash.max_output_tokens;
    }

    fn pop_tail_and_append(&mut self, suffix: &mut Vec<Self::Item>) {
        let input = response_input(self);
        input.pop();
        input.append(suffix);
    }

    fn take_prefix_and_install_summary(&mut self, wrapped_summary: String) -> Vec<Self::Item> {
        let input = response_input(self);
        input.pop();
        let prefix = input.split_off(0);
        input.push(InputItem::EasyMessage(EasyInputMessage {
            role: Role::User,
            content: wrapped_summary.into(),
            ..Default::default()
        }));
        prefix
    }

    fn is_dynamic_rule(item: &Self::Item) -> bool {
        matches!(
            item,
            InputItem::EasyMessage(msg)
                if msg.role == Role::Developer
                    && matches!(
                        &msg.content,
                        async_openai::types::responses::EasyInputContent::Text(t)
                            if t.starts_with(super::PROJECT_INSTRUCTIONS_PREFIX)
                    )
        )
    }

    fn append_items(&mut self, items: &mut Vec<Self::Item>) {
        response_input(self).append(items);
    }

    fn rollback(&mut self, prefix: Vec<Self::Item>) {
        // Candidate layout: [summary, suffix...].
        let input = response_input(self);
        let suffix = input.split_off(1);
        input.clear();
        input.extend(prefix);
        input.extend(suffix);
    }

    fn restore_removed_instructions(&mut self, cutoff: usize, removed: Vec<(usize, Self::Item)>) {
        let items = response_input(self);
        let mut tail = items.split_off(cutoff.min(items.len()));
        for (idx, item) in removed {
            tail.insert(idx.min(tail.len()), item);
        }
        items.append(&mut tail);
    }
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
            bail!("cannot compact: retained context exceeds automatic threshold");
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
