use anyhow::{Result, bail, ensure};
use async_openai::types::{
    chat::{ChatCompletionMessageToolCalls, ChatCompletionRequestMessage},
    responses::{InputItem, Item, MessageItem, Role},
};
use std::collections::HashSet;

const UNSUPPORTED_HISTORY: &str = "cannot compact: unsupported or incomplete history";
const RETAINED_SUFFIX_MAX_TOKENS: u64 = 16384;
const SUMMARY_MAX_TOKENS: u64 = 2048;

/// Token budget for the retained native suffix: `min(16384, window / 5)`, or
/// 16384 when the current model has no explicit context window.
pub(in crate::agent) fn retained_suffix_budget(context_window: Option<u64>) -> u64 {
    context_window.map_or(RETAINED_SUFFIX_MAX_TOKENS, |window| {
        RETAINED_SUFFIX_MAX_TOKENS.min(window / 5)
    })
}

/// Target length of the generated summary: `min(2048, max(1, window / 16))`,
/// or 2048 when the current model has no explicit context window.
pub(in crate::agent) fn summary_budget(context_window: Option<u64>) -> u64 {
    context_window.map_or(SUMMARY_MAX_TOKENS, |window| {
        SUMMARY_MAX_TOKENS.min(window / 16).max(1)
    })
}

/// Output cap for the summary request itself.
pub(super) fn summary_output_limit(summary_budget: u64) -> u32 {
    summary_budget.saturating_mul(2).min(u32::MAX as u64) as u32
}

/// Exclusive end indices of every complete native exchange in a Chat
/// Completions history. The leading system message (index 0) is allowed and
/// skipped; the rest must be user/developer messages, assistant replies, and
/// complete tool-call batches. A plain assistant reply closes its exchange; a
/// batch of function calls closes only after the tool messages for all of its
/// call ids. Missing, duplicate, or orphaned call/result relationships within
/// a batch are rejected with a fixed diagnostic, without touching the history.
pub(in crate::agent) fn completion_boundaries(
    messages: &[ChatCompletionRequestMessage],
) -> Result<Vec<usize>> {
    super::super::tool_images::validate_chat(messages)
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
                if super::super::tool_images::chat_id(message).is_some() {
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
pub(in crate::agent) fn response_boundaries(items: &[InputItem]) -> Result<Vec<usize>> {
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
pub(in crate::agent) fn select_cutoff(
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
