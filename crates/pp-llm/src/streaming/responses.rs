use super::{cache_write_tokens, preview_tool};
use crate::{
    ResponseTurn,
    parse::{into_response_turn, response_token_usage},
};
use anyhow::{Result, bail, ensure};
use async_openai::types::responses::{
    OutputContent, OutputItem, OutputMessageContent, ReasoningItem, ReasoningItemContent,
    ResponseErrorCode, ResponseStreamEvent, SummaryPart,
};
use pp_core::{context::TokenUsage, events::AgentEvent};
use serde::{Deserialize, Deserializer, de::Error};
use serde_json::Value;
use std::collections::BTreeMap;

// Normal chunks go straight to the SDK. Only compatibility handling needs a JSON tree.
pub(crate) struct ResponseEvent(
    pub(crate) ResponseStreamEvent,
    pub(crate) Option<TokenUsage>,
    pub(crate) String,
);

#[derive(Deserialize)]
struct ResponseUsage<'a> {
    #[serde(borrow)]
    response: Option<RawUsage<'a>>,
}
#[derive(Deserialize)]
struct RawUsage<'a> {
    #[serde(borrow)]
    usage: Option<&'a serde_json::value::RawValue>,
}

impl<'de> Deserialize<'de> for ResponseEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = <&serde_json::value::RawValue>::deserialize(deserializer)?;
        let event = decode_response_event(raw.get()).map_err(D::Error::custom)?;
        let response = match &event {
            ResponseStreamEvent::ResponseCompleted(event) => Some(&event.response),
            ResponseStreamEvent::ResponseFailed(event) => Some(&event.response),
            ResponseStreamEvent::ResponseIncomplete(event) => Some(&event.response),
            _ => None,
        };
        let usage = response.and_then(|response| {
            let mut usage = response_token_usage(response)?;
            // Read wire-only usage fields once, and only for a terminal event that reported usage.
            let raw_usage = serde_json::from_str::<ResponseUsage<'_>>(raw.get())
                .ok()
                .and_then(|event| event.response?.usage)
                .and_then(|usage| serde_json::from_str::<Value>(usage.get()).ok());
            if let Some(raw_usage) = raw_usage {
                usage.cache_write_tokens = cache_write_tokens(&raw_usage, "input_tokens_details");
                if raw_usage.get("output_tokens_details").is_none() {
                    usage.reasoning_tokens = None;
                }
            }
            Some(usage)
        });
        Ok(Self(event, usage, raw.get().to_owned()))
    }
}

fn decode_response_event(raw: &str) -> serde_json::Result<ResponseStreamEvent> {
    let error = match serde_json::from_str(raw) {
        Ok(event) => return Ok(event),
        Err(error) if error.is_data() => error,
        Err(error) => return Err(error),
    };
    let Ok(mut value) = serde_json::from_str::<Value>(raw) else {
        return Err(error);
    };
    // Command Code uses shorter reasoning tags. Keep the SDK's required fields and types.
    match value["type"].as_str() {
        Some("response.reasoning.delta") => {
            return serde_json::from_value(value)
                .map(ResponseStreamEvent::ResponseReasoningTextDelta);
        }
        Some("response.reasoning.done") => {
            return serde_json::from_value(value)
                .map(ResponseStreamEvent::ResponseReasoningTextDone);
        }
        _ => {}
    }
    let message = error.to_string();
    if ![
        "missing field `annotations`",
        "missing field `content_index`",
        "missing field `arguments`",
        "missing field `output_tokens_details`",
        "invalid type: null, expected a string",
    ]
    .iter()
    .any(|prefix| message.starts_with(prefix))
    {
        return Err(error);
    }
    normalize_content_index(&mut value);
    if let Some(usage) = value
        .pointer_mut("/response/usage")
        .and_then(Value::as_object_mut)
    {
        // Some providers omit the breakdown. Satisfy the SDK while retaining the raw absence for accounting.
        usage
            .entry("output_tokens_details")
            .or_insert_with(|| serde_json::json!({"reasoning_tokens": 0}));
    }
    if value.get("type").and_then(serde_json::Value::as_str) == Some("response.output_item.added")
        && let Some(item) = value.get_mut("item")
        && item.get("type").and_then(serde_json::Value::as_str) == Some("function_call")
        && let Some(object) = item.as_object_mut()
    {
        // Missing or null starting arguments both mean nothing was transmitted yet; normalize only the starting placeholder,
        // never patch the argument body: done/completed must still carry the complete string arguments.
        let arguments = object
            .entry("arguments")
            .or_insert_with(|| serde_json::Value::String(String::new()));
        if arguments.is_null() {
            *arguments = serde_json::Value::String(String::new());
        }
    }
    if let Some(part) = value.get_mut("part") {
        default_output_text_annotations(part);
    }
    if let Some(item) = value.get_mut("item") {
        default_message_annotations(item);
    }
    if let Some(output) = value
        .pointer_mut("/response/output")
        .and_then(serde_json::Value::as_array_mut)
    {
        for item in output {
            default_message_annotations(item);
        }
    }
    serde_json::from_value(value)
}

fn normalize_content_index(value: &mut serde_json::Value) {
    // Command Code's DeepSeek stream writes the content index as summary_index.
    // Accept only a valid index alias for content events; never override the standard field or guess a missing index.
    if !matches!(
        value.get("type").and_then(serde_json::Value::as_str),
        Some(
            "response.content_part.added"
                | "response.content_part.done"
                | "response.output_text.delta"
                | "response.output_text.done"
                | "response.refusal.delta"
                | "response.refusal.done"
        )
    ) || value.get("content_index").is_some()
    {
        return;
    }
    if let Some(index) = value
        .get("summary_index")
        .and_then(serde_json::Value::as_u64)
        .and_then(|index| u32::try_from(index).ok())
    {
        value["content_index"] = index.into();
    }
}

fn default_message_annotations(item: &mut serde_json::Value) {
    if item.get("type").and_then(serde_json::Value::as_str) != Some("message") {
        return;
    }
    if let Some(content) = item
        .get_mut("content")
        .and_then(serde_json::Value::as_array_mut)
    {
        for part in content {
            default_output_text_annotations(part);
        }
    }
}

fn default_output_text_annotations(part: &mut serde_json::Value) {
    if part.get("type").and_then(serde_json::Value::as_str) != Some("output_text") {
        return;
    }
    if let Some(object) = part.as_object_mut() {
        object
            .entry("annotations")
            .or_insert_with(|| serde_json::Value::Array(Vec::new()));
    }
}

// Only static allowlisted descriptions cross the provider-to-user trust boundary.
// Never format provider messages, parameters, or unrecognized codes.
pub(crate) fn response_error_description(code: &str) -> &'static str {
    match code {
        "invalid_request" => {
            "invalid_request: check the model's reasoning.effort (try /effort low) and other request options"
        }
        "invalid_request_error" => {
            "invalid_request_error: check the model's reasoning.effort (try /effort low) and other request options"
        }
        "server_error" => "server_error: provider could not complete the response",
        "rate_limit_exceeded" => "rate_limit_exceeded: provider rate limit reached",
        "invalid_prompt" => "invalid_prompt: provider rejected the prompt",
        "context_length_exceeded" => {
            "context_length_exceeded: request exceeds the model context window"
        }
        _ => "unrecognized error code",
    }
}

pub(crate) fn response_failure_description(code: &ResponseErrorCode) -> &'static str {
    match code {
        ResponseErrorCode::ServerError => response_error_description("server_error"),
        ResponseErrorCode::RateLimitExceeded => response_error_description("rate_limit_exceeded"),
        ResponseErrorCode::InvalidPrompt => response_error_description("invalid_prompt"),
        ResponseErrorCode::Other(code) => response_error_description(code),
        _ => "unrecognized error code",
    }
}

#[derive(Default)]
struct Part {
    text: String,
    refusal: Option<bool>,
    emitted: usize,
    // Lifecycle payloads only decide when the next part may be displayed. They
    // never supply display text or history; completed remains authoritative.
    done: Option<(String, bool)>,
}

#[derive(Default)]
struct Item {
    parts: BTreeMap<usize, Part>,
    done_parts: Option<usize>,
}

#[derive(Default)]
pub(crate) struct ResponsesStream {
    items: BTreeMap<usize, Item>,
    preview_items: BTreeMap<u32, (String, &'static str)>,
    // Some providers deliver argument fragments before the item's name.
    pending_previews: BTreeMap<u32, (String, String)>,
    output_index: usize,
    content_index: usize,
    content: String,
    refusal: String,
    thinking: BTreeMap<(u32, bool, u32), String>,
    last_thinking: Option<(u32, bool, u32)>,
    output_bytes: u64,
}

impl ResponsesStream {
    pub(crate) fn push(
        &mut self,
        event: ResponseStreamEvent,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<Option<ResponseTurn>> {
        // Deltas are the only credited bytes; done/completed copies repeat text
        // and would double count. The sum is emitted after validation passes.
        let mut bytes: u64 = 0;
        match event {
            ResponseStreamEvent::ResponseCompleted(event) => {
                let turn = into_response_turn(event.response)?;
                for (index, item) in turn.output.iter().enumerate() {
                    if let OutputItem::Reasoning(reasoning) = item {
                        self.reasoning_done(index as u32, reasoning, emit);
                    }
                }
                let refusal = !turn.output.iter().any(|item| match item {
                    OutputItem::Message(message) => message.content.iter().any(|part| {
                        matches!(part, OutputMessageContent::OutputText(text) if !text.text.trim().is_empty())
                    }),
                    _ => false,
                });
                ensure!(
                    self.content.trim().is_empty()
                        || (!refusal && turn.text.starts_with(&self.content)),
                    "Responses protocol: completed text conflicts with streamed content"
                );
                let sent = if refusal {
                    &self.refusal
                } else {
                    &self.content
                };
                if let Some(tail) = turn.text.strip_prefix(sent.as_str()) {
                    if !tail.is_empty() {
                        emit(AgentEvent::AssistantDelta {
                            text: tail.to_owned(),
                            refusal,
                        });
                    }
                } else if !refusal && self.content.trim().is_empty() && !turn.text.is_empty() {
                    emit(AgentEvent::AssistantDelta {
                        text: turn.text.clone(),
                        refusal: false,
                    });
                }
                return Ok(Some(turn));
            }
            ResponseStreamEvent::ResponseFailed(event) => {
                let detail = event
                    .response
                    .error
                    .as_ref()
                    .map(|error| response_failure_description(&error.code))
                    .unwrap_or("no error details");
                bail!("Responses protocol: response.failed ({detail})");
            }
            ResponseStreamEvent::ResponseIncomplete(event) => {
                let detail = match event.response.incomplete_details.as_ref() {
                    Some(details) => match details.reason.as_str() {
                        "max_output_tokens" => "max_output_tokens: output token limit reached",
                        "content_filter" => "content_filter: output blocked by content filtering",
                        _ => "unrecognized incomplete reason",
                    },
                    None => "no incomplete details",
                };
                bail!("Responses protocol: response.incomplete ({detail})");
            }
            ResponseStreamEvent::ResponseError(event) => {
                let detail = event
                    .code
                    .as_deref()
                    .map(response_error_description)
                    .unwrap_or("no error code");
                bail!("Responses protocol: error event ({detail})");
            }
            ResponseStreamEvent::ResponseOutputTextDelta(event) => {
                let len = event.delta.len() as u64;
                self.delta(
                    event.output_index,
                    event.content_index,
                    event.delta,
                    false,
                    emit,
                )?;
                bytes = bytes.saturating_add(len);
            }
            ResponseStreamEvent::ResponseRefusalDelta(event) => {
                let len = event.delta.len() as u64;
                self.delta(
                    event.output_index,
                    event.content_index,
                    event.delta,
                    true,
                    emit,
                )?;
                bytes = bytes.saturating_add(len);
            }
            ResponseStreamEvent::ResponseReasoningSummaryTextDelta(event) => {
                let len = event.delta.len() as u64;
                self.thinking_text(
                    (event.output_index, true, event.summary_index),
                    &event.delta,
                    false,
                    emit,
                );
                bytes = bytes.saturating_add(len);
            }
            ResponseStreamEvent::ResponseReasoningSummaryTextDone(event) => {
                self.thinking_text(
                    (event.output_index, true, event.summary_index),
                    &event.text,
                    true,
                    emit,
                );
            }
            ResponseStreamEvent::ResponseReasoningSummaryPartDone(event) => {
                let SummaryPart::SummaryText(part) = event.part;
                self.thinking_text(
                    (event.output_index, true, event.summary_index),
                    &part.text,
                    true,
                    emit,
                );
            }
            ResponseStreamEvent::ResponseReasoningTextDelta(event) => {
                let len = event.delta.len() as u64;
                self.thinking_text(
                    (event.output_index, false, event.content_index),
                    &event.delta,
                    false,
                    emit,
                );
                bytes = bytes.saturating_add(len);
            }
            ResponseStreamEvent::ResponseReasoningTextDone(event) => {
                self.thinking_text(
                    (event.output_index, false, event.content_index),
                    &event.text,
                    true,
                    emit,
                );
            }
            ResponseStreamEvent::ResponseContentPartDone(event) => {
                let done = match event.part {
                    OutputContent::OutputText(text) => Some((text.text, false)),
                    OutputContent::Refusal(refusal) => Some((refusal.refusal, true)),
                    OutputContent::ReasoningText(_) => None,
                };
                if let Some(done) = done {
                    self.part_done(event.output_index, event.content_index, done);
                }
            }
            ResponseStreamEvent::ResponseOutputTextDone(event) => {
                self.part_done(event.output_index, event.content_index, (event.text, false));
            }
            ResponseStreamEvent::ResponseRefusalDone(event) => {
                self.part_done(
                    event.output_index,
                    event.content_index,
                    (event.refusal, true),
                );
            }
            ResponseStreamEvent::ResponseOutputItemDone(event) => {
                if let OutputItem::Reasoning(reasoning) = &event.item {
                    self.reasoning_done(event.output_index, reasoning, emit);
                }
                let index = event.output_index as usize;
                if index >= self.output_index {
                    let item = self.items.entry(index).or_default();
                    item.done_parts = Some(match event.item {
                        OutputItem::Message(message) => {
                            let count = message.content.len();
                            for (index, content) in message.content.into_iter().enumerate() {
                                // Earlier parts were already emitted and removed.
                                if event.output_index as usize == self.output_index
                                    && index < self.content_index
                                {
                                    continue;
                                }
                                let done = match content {
                                    OutputMessageContent::OutputText(text) => (text.text, false),
                                    OutputMessageContent::Refusal(refusal) => {
                                        (refusal.refusal, true)
                                    }
                                };
                                item.parts.entry(index).or_default().done = Some(done);
                            }
                            count
                        }
                        _ => 0,
                    });
                }
            }
            ResponseStreamEvent::ResponseOutputItemAdded(event) => {
                if let OutputItem::FunctionCall(call) = event.item
                    && let Some(tool) = preview_tool(&call.name)
                    && !self.preview_items.contains_key(&event.output_index)
                {
                    let id = call.id.unwrap_or_default();
                    let mut text = call.arguments;
                    if let Some((pending_id, pending)) =
                        self.pending_previews.remove(&event.output_index)
                        && pending_id == id
                        && !id.is_empty()
                    {
                        if pending.starts_with(&text) {
                            text = pending;
                        } else if !text.starts_with(&pending) {
                            text.push_str(&pending);
                        }
                    }
                    if !text.is_empty() {
                        emit(AgentEvent::ToolArgumentsDelta {
                            tool: tool.to_owned(),
                            index: event.output_index,
                            text,
                        });
                    }
                    self.preview_items.insert(event.output_index, (id, tool));
                }
            }
            ResponseStreamEvent::ResponseFunctionCallArgumentsDelta(event) => {
                bytes = bytes.saturating_add(event.delta.len() as u64);
                if let Some((id, tool)) = self.preview_items.get(&event.output_index) {
                    if !id.is_empty() && *id == event.item_id && !event.delta.is_empty() {
                        emit(AgentEvent::ToolArgumentsDelta {
                            tool: (*tool).to_owned(),
                            index: event.output_index,
                            text: event.delta,
                        });
                    }
                } else if !event.item_id.is_empty()
                    && !event.delta.is_empty()
                    && (self.pending_previews.len() < 32
                        || self.pending_previews.contains_key(&event.output_index))
                {
                    let (id, pending) = self
                        .pending_previews
                        .entry(event.output_index)
                        .or_insert_with(|| (event.item_id.clone(), String::new()));
                    if *id == event.item_id
                        && pending.len().saturating_add(event.delta.len()) <= 64 * 1024
                    {
                        pending.push_str(&event.delta);
                    } else {
                        // Do not stitch a later suffix onto a conflicting or incomplete prefix.
                        id.clear();
                        pending.clear();
                    }
                }
            }
            // Added items and annotations cannot trigger tool execution and do not count toward output bytes.
            _ => {}
        }
        if bytes > 0 {
            self.output_bytes = self.output_bytes.saturating_add(bytes);
            emit(AgentEvent::ModelOutputProgress {
                output_bytes: self.output_bytes,
            });
        }
        self.flush(emit);
        Ok(None)
    }

    fn reasoning_done(
        &mut self,
        output: u32,
        item: &ReasoningItem,
        emit: &mut dyn FnMut(AgentEvent),
    ) {
        for (index, part) in item.summary.iter().enumerate() {
            let SummaryPart::SummaryText(part) = part;
            self.thinking_text((output, true, index as u32), &part.text, true, emit);
        }
        for (index, part) in item.content.iter().flatten().enumerate() {
            let ReasoningItemContent::ReasoningText(part) = part;
            self.thinking_text((output, false, index as u32), &part.text, true, emit);
        }
    }

    fn thinking_text(
        &mut self,
        key: (u32, bool, u32),
        text: &str,
        done: bool,
        emit: &mut dyn FnMut(AgentEvent),
    ) {
        let sent = self.thinking.entry(key).or_default();
        // done and completed may repeat the same segment; show only the suffix that has not been emitted yet.
        let tail = if done {
            text.strip_prefix(sent.as_str()).unwrap_or_default()
        } else {
            text
        };
        if tail.is_empty() {
            return;
        }
        let separator = if self.last_thinking.is_some_and(|last| last != key) {
            "\n\n"
        } else {
            ""
        };
        let text = format!("{separator}{tail}");
        emit(if key.1 {
            AgentEvent::ReasoningSummaryDelta { text }
        } else {
            AgentEvent::ThinkingDelta { text }
        });
        sent.push_str(tail);
        self.last_thinking = Some(key);
    }

    fn delta(
        &mut self,
        output: u32,
        content: u32,
        text: String,
        refusal: bool,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<()> {
        let key = (output as usize, content as usize);
        ensure!(
            key >= (self.output_index, self.content_index),
            "Responses protocol: text continued after completed part"
        );
        let part = self
            .items
            .entry(key.0)
            .or_default()
            .parts
            .entry(key.1)
            .or_default();
        ensure!(
            part.refusal.is_none_or(|previous| previous == refusal),
            "Responses protocol: conflicting content part type"
        );
        part.refusal = Some(refusal);
        part.text.push_str(&text);
        if key == (self.output_index, self.content_index) && !text.is_empty() {
            // Move the SDK's owned delta directly to the display callback on
            // the common ordered path, instead of allocating a replacement.
            if refusal {
                self.refusal.push_str(&text);
            } else {
                self.content.push_str(&text);
            }
            part.emitted = part.text.len();
            emit(AgentEvent::AssistantDelta { text, refusal });
        }
        Ok(())
    }

    fn part_done(&mut self, output: u32, content: u32, done: (String, bool)) {
        let key = (output as usize, content as usize);
        if key >= (self.output_index, self.content_index) {
            self.items
                .entry(key.0)
                .or_default()
                .parts
                .entry(key.1)
                .or_default()
                .done = Some(done);
        }
    }

    fn flush(&mut self, emit: &mut dyn FnMut(AgentEvent)) {
        while let Some(item) = self.items.get_mut(&self.output_index) {
            if let Some(part) = item.parts.get_mut(&self.content_index) {
                let refusal = part.refusal.unwrap_or(false);
                if part.emitted < part.text.len() {
                    let text = &part.text[part.emitted..];
                    if refusal {
                        self.refusal.push_str(text);
                    } else {
                        self.content.push_str(text);
                    }
                    emit(AgentEvent::AssistantDelta {
                        text: text.to_owned(),
                        refusal,
                    });
                    part.emitted = part.text.len();
                }
                if part.done.as_ref().is_some_and(|(text, kind)| {
                    *text == part.text && (text.is_empty() || *kind == refusal)
                }) {
                    item.parts.remove(&self.content_index);
                    self.content_index += 1;
                    continue;
                }
            }
            if item.done_parts == Some(self.content_index) {
                self.items.remove(&self.output_index);
                self.output_index += 1;
                self.content_index = 0;
                continue;
            }
            break;
        }
    }
}
