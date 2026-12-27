use super::{
    ResponseTurn,
    parse::{into_response_turn, response_token_usage},
};
use anyhow::{Result, bail, ensure};
use async_openai::types::{
    chat::{
        ChatChoice, ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls,
        ChatCompletionResponseMessage, CompletionUsage, CreateChatCompletionResponse,
        CreateChatCompletionStreamResponse, FinishReason, Role,
    },
    responses::{
        OutputContent, OutputItem, OutputMessageContent, ReasoningItem, ReasoningItemContent,
        ResponseErrorCode, ResponseStreamEvent, SummaryPart,
    },
};
use pp_core::{context::TokenUsage, events::AgentEvent};
use serde::{Deserialize, Deserializer, de::Error};
use serde_json::Value;
use std::collections::BTreeMap;

// Normal chunks go straight to the SDK. Only compatibility handling needs a JSON tree.
pub(super) struct ResponseEvent(
    pub(super) ResponseStreamEvent,
    pub(super) Option<TokenUsage>,
    pub(super) String,
);

// Capture the cache-write amount before the SDK drops unknown extensions; never infer it from the input remainder.
fn cache_write_tokens(usage: &serde_json::Value, details: &str) -> Option<u64> {
    usage[details]["cache_write_tokens"]
        .as_u64()
        .or_else(|| usage["cache_write_tokens"].as_u64())
        .or_else(|| usage["cache_creation_input_tokens"].as_u64())
}

// DeepSeek-style providers report the cache split as top-level `prompt_cache_hit_tokens` /
// `prompt_cache_miss_tokens`, which the SDK drops. When the details field is absent, fold the
// reported hit count into it; `prompt_tokens` equals hit + miss, so a lone miss count still
// yields the hit count exactly. Anything unreported stays unknown.
fn fold_cache_hit_tokens(chunk: &mut serde_json::Value) {
    let Some(usage) = chunk
        .get_mut("usage")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    if usage
        .get("prompt_tokens_details")
        .and_then(|details| details.get("cached_tokens"))
        .is_some_and(|cached| !cached.is_null())
    {
        return;
    }
    let hit = usage
        .get("prompt_cache_hit_tokens")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            let miss = usage
                .get("prompt_cache_miss_tokens")
                .and_then(serde_json::Value::as_u64)?;
            usage
                .get("prompt_tokens")
                .and_then(serde_json::Value::as_u64)?
                .checked_sub(miss)
        });
    let Some(hit) = hit else { return };
    if let Some(details) = usage
        .entry("prompt_tokens_details")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
    {
        details.insert("cached_tokens".into(), hit.into());
    }
}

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

// Chat Completions BYOT events: the deserialization boundary keeps both the raw wire text and the parsed value,
// so the failure context needs no second JSON serialization per chunk.
pub(super) struct ChatEvent {
    pub(super) value: serde_json::Value,
    pub(super) raw: String,
}

impl<'de> Deserialize<'de> for ChatEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = <&serde_json::value::RawValue>::deserialize(deserializer)?;
        // RawValue validates syntax only; Syntax/Eof classifications survive the BYOT boundary unchanged,
        // and inputs RawValue accepts but Value rejects (extreme numbers) become Data through a custom conversion.
        let value = serde_json::from_str(raw.get()).map_err(D::Error::custom)?;
        Ok(Self {
            value,
            raw: raw.get().to_owned(),
        })
    }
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

// Keep the SDK's core field validation and detect compatible providers' termination states and thinking extensions before conversion.
pub(super) struct ChatChunk {
    pub(super) native: CreateChatCompletionStreamResponse,
    thinking: String,
    reasoning_content: Option<String>,
    pub(super) cache_write_tokens: Option<u64>,
    pub(super) termination: Option<ChatTermination>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ChatTermination {
    Error,
    Refusal,
}

impl ChatChunk {
    pub(super) fn decode(mut value: serde_json::Value) -> Result<Self> {
        if value.get("error").is_some_and(|error| !error.is_null()) {
            bail!(
                "Chat Completions stream error: {}",
                response_error_description(value["error"]["code"].as_str().unwrap_or(""))
            );
        }
        let mut reasoning_content: Option<String> = None;
        let thinking = value["choices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|choice| choice["index"] == 0)
            .filter_map(|choice| {
                if let Some(rc) = choice["delta"]["reasoning_content"].as_str() {
                    reasoning_content
                        .get_or_insert_with(String::new)
                        .push_str(rc);
                    Some(rc)
                } else {
                    choice["delta"]["reasoning"]
                        .as_str()
                        .or_else(|| choice["delta"]["reasoning_text"].as_str())
                }
            })
            .collect::<String>();
        let cache_write_tokens = cache_write_tokens(&value["usage"], "prompt_tokens_details");
        fold_cache_hit_tokens(&mut value);
        let mut termination = None;
        if let Some(choices) = value
            .get_mut("choices")
            .and_then(serde_json::Value::as_array_mut)
        {
            for choice in choices {
                let special = match choice["finish_reason"].as_str() {
                    Some("error") => ChatTermination::Error,
                    Some("refusal") => ChatTermination::Refusal,
                    _ => continue,
                };
                if choice["index"] == 0 {
                    termination = Some(special);
                }
                // The SDK does not define these two states yet; keep their original meaning and validate them separately during aggregation.
                choice["finish_reason"] = "stop".into();
            }
        }
        // Copilot's real chunks may omit object; fill in fixed transport metadata only,
        // never override existing values and never infer text, tool arguments, end state or usage.
        if let Some(object) = value.as_object_mut() {
            object
                .entry("object")
                .or_insert_with(|| "chat.completion.chunk".into());
        }
        let native = serde_path_to_error::deserialize(value).map_err(chat_decode_error)?;
        Ok(Self {
            native,
            thinking,
            reasoning_content,
            cache_write_tokens,
            termination,
        })
    }
}

// Paths and missing field names are provider input too; emit only static names known to the protocol.
fn chat_decode_error(error: serde_path_to_error::Error<serde_json::Error>) -> anyhow::Error {
    tracing::error!(
        event = "ai_decode_error",
        pid = std::process::id(),
        api = "Chat Completions",
        detail = pp_core::logging::diagnostic_text(&error.to_string()),
    );
    const FIELDS: &[&str] = &[
        "id",
        "object",
        "created",
        "model",
        "choices",
        "index",
        "delta",
        "role",
        "content",
        "refusal",
        "tool_calls",
        "type",
        "function",
        "function_call",
        "name",
        "arguments",
        "finish_reason",
        "logprobs",
        "usage",
        "prompt_tokens",
        "completion_tokens",
        "total_tokens",
        "prompt_tokens_details",
        "completion_tokens_details",
        "cached_tokens",
        "reasoning_tokens",
        "service_tier",
        "system_fingerprint",
        "moderation",
        "obfuscation",
    ];
    let mut path = String::new();
    for segment in error.path().iter().take(16) {
        match segment {
            serde_path_to_error::Segment::Seq { index } => {
                use std::fmt::Write;
                let _ = write!(path, "[{index}]");
            }
            segment => {
                if !path.is_empty() {
                    path.push('.');
                }
                path.push_str(match segment {
                    serde_path_to_error::Segment::Map { key } if FIELDS.contains(&key.as_str()) => {
                        key
                    }
                    _ => "<field>",
                });
            }
        }
    }
    let message = error.inner().to_string();
    let reason = if let Some(field) = message
        .strip_prefix("missing field `")
        .and_then(|field| field.strip_suffix('`'))
        .filter(|field| FIELDS.contains(field))
    {
        if !path.is_empty() {
            path.push('.');
        }
        path.push_str(field);
        "missing field"
    } else if message.starts_with("unknown variant ") {
        "unsupported enum value"
    } else if message.starts_with("invalid type:") {
        "invalid field type"
    } else {
        "invalid response structure"
    };
    if path.is_empty() {
        path.push_str("<root>");
    }
    anyhow::anyhow!("decoding Chat Completions response: {reason} at {path}")
}

/// Preview allowlist: accept literal tool names only and never carry the model's raw string into events or the UI.
fn preview_tool(name: &str) -> Option<&'static str> {
    match name {
        "edit" => Some("edit"),
        "write" => Some("write"),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct ChatStream {
    role: Option<Role>,
    content: String,
    refusal: String,
    thinking: String,
    reasoning_content: String,
    has_reasoning_content: bool,
    calls: BTreeMap<u32, ChatCompletionMessageToolCall>,
    preview_emitted: BTreeMap<u32, usize>,
    finish_reason: Option<FinishReason>,
    termination: Option<ChatTermination>,
    usage: Option<CompletionUsage>,
    pub(super) cache_write_tokens: Option<u64>,
    output_bytes: u64,
}

impl ChatStream {
    pub(super) fn take_reasoning_content(&mut self) -> Option<String> {
        if self.has_reasoning_content {
            self.has_reasoning_content = false;
            Some(std::mem::take(&mut self.reasoning_content))
        } else {
            None
        }
    }
    pub(super) fn stats_snapshot(&self) -> serde_json::Value {
        let mut value = serde_json::json!({"role":self.role,"content":self.content,"refusal":self.refusal,"tool_calls":self.calls.values().collect::<Vec<_>>(),"finish_reason":self.finish_reason,"usage":self.usage});
        match self.termination {
            Some(ChatTermination::Error) => value["finish_reason"] = "error".into(),
            Some(ChatTermination::Refusal) => value["finish_reason"] = "refusal".into(),
            None => {}
        }
        if let Some(written) = self.cache_write_tokens {
            value["usage"]["prompt_tokens_details"]["cache_write_tokens"] = written.into();
        }
        value
    }

    #[allow(deprecated)] // Reject legacy function_call rather than silently dropping it.
    pub(super) fn push(
        &mut self,
        chunk: ChatChunk,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<()> {
        // Only borrowed lengths feed the heuristic speed, and the cumulative
        // value is released once this chunk passed the protocol validation.
        let mut bytes: u64 = 0;
        // Keep the last non-empty usage even when the chunk carries no choices:
        // streams with include_usage end with a usage-only chunk.
        if chunk.native.usage.is_some() {
            self.usage = chunk.native.usage;
            self.cache_write_tokens = chunk.cache_write_tokens;
        }
        if let Some(termination) = chunk.termination {
            ensure!(
                self.finish_reason.is_none(),
                "Chat Completions protocol: choice continued after finish_reason"
            );
            self.termination = Some(termination);
            ensure!(
                termination != ChatTermination::Error,
                "Chat Completions stream error: finish_reason=error (provider could not complete the response)"
            );
        }
        if let Some(rc) = chunk.reasoning_content {
            ensure!(
                self.finish_reason.is_none(),
                "Chat Completions protocol: choice continued after finish_reason"
            );
            self.has_reasoning_content = true;
            self.reasoning_content.push_str(&rc);
        }
        if !chunk.thinking.is_empty() {
            ensure!(
                self.finish_reason.is_none(),
                "Chat Completions protocol: choice continued after finish_reason"
            );
            bytes = bytes.saturating_add(chunk.thinking.len() as u64);
            self.thinking.push_str(&chunk.thinking);
            emit(AgentEvent::ThinkingDelta {
                text: chunk.thinking,
            });
        }
        for choice in chunk
            .native
            .choices
            .into_iter()
            .filter(|choice| choice.index == 0)
        {
            ensure!(
                self.finish_reason.is_none(),
                "Chat Completions protocol: choice continued after finish_reason"
            );
            let delta = choice.delta;
            ensure!(
                delta.function_call.is_none(),
                "Chat Completions protocol: legacy function_call is unsupported"
            );
            if let Some(role) = delta.role {
                ensure!(
                    self.role.as_ref().is_none_or(|previous| *previous == role),
                    "Chat Completions protocol: conflicting role"
                );
                self.role = Some(role);
            }
            if let Some(text) = delta.content.filter(|text| !text.is_empty()) {
                bytes = bytes.saturating_add(text.len() as u64);
                self.content.push_str(&text);
                emit(AgentEvent::AssistantDelta {
                    text,
                    refusal: false,
                });
            }
            if let Some(text) = delta.refusal.filter(|text| !text.is_empty()) {
                bytes = bytes.saturating_add(text.len() as u64);
                self.refusal.push_str(&text);
                emit(AgentEvent::AssistantDelta {
                    text,
                    refusal: true,
                });
            }
            for delta in delta.tool_calls.unwrap_or_default() {
                // The SDK's FunctionType enum rejects non-function chunks at decoding.
                let call = self.calls.entry(delta.index).or_default();
                if let Some(id) = delta.id {
                    call.id.push_str(&id);
                }
                if let Some(function) = delta.function {
                    if let Some(name) = function.name {
                        call.function.name.push_str(&name);
                    }
                    if let Some(arguments) = function.arguments {
                        bytes = bytes.saturating_add(arguments.len() as u64);
                        call.function.arguments.push_str(&arguments);
                    }
                }
                // No preview until the tool name is complete; the emitted byte offset guarantees each chunk is appended once.
                if let Some(tool) = preview_tool(&call.function.name) {
                    let sent = self.preview_emitted.entry(delta.index).or_default();
                    let tail = &call.function.arguments[*sent..];
                    if !tail.is_empty() {
                        emit(AgentEvent::ToolArgumentsDelta {
                            tool: tool.to_owned(),
                            index: delta.index,
                            text: tail.to_owned(),
                        });
                        *sent = call.function.arguments.len();
                    }
                }
            }
            self.finish_reason = choice.finish_reason;
        }
        if bytes > 0 {
            self.output_bytes = self.output_bytes.saturating_add(bytes);
            emit(AgentEvent::ModelOutputProgress {
                output_bytes: self.output_bytes,
            });
        }
        Ok(())
    }

    /// Recovers structured tool calls when a model leaks a complete trailing DSML block into
    /// reasoning and leaves both content and native `tool_calls` empty.
    pub(super) fn recover_dsml_calls(&mut self) {
        if self.termination.is_some()
            || !self.content.trim().is_empty()
            || !self.refusal.trim().is_empty()
            || !self.calls.is_empty()
            || !matches!(
                self.finish_reason,
                Some(FinishReason::Stop | FinishReason::ToolCalls)
            )
        {
            return;
        }
        let Some((cleaned, recovered)) = super::dsml::extract_trailing(&self.thinking) else {
            return;
        };
        tracing::warn!(
            event = "dsml_tool_calls_recovered",
            pid = std::process::id(),
            api = "Chat Completions",
            count = recovered.len(),
        );
        self.thinking = cleaned;
        if self.has_reasoning_content
            && let Some((cleaned_rc, _)) = super::dsml::extract_trailing(&self.reasoning_content)
        {
            self.reasoning_content = cleaned_rc;
        }
        for (index, item) in recovered.into_iter().enumerate() {
            let call = ChatCompletionMessageToolCall {
                id: item.id,
                function: async_openai::types::chat::FunctionCall {
                    name: item.name,
                    arguments: item.arguments,
                },
            };
            self.calls.insert(index as u32, call);
        }
        self.finish_reason = Some(FinishReason::ToolCalls);
    }

    #[allow(deprecated)] // SDK response construction requires deprecated nullable fields.
    pub(super) fn finish(mut self) -> Result<CreateChatCompletionResponse> {
        self.recover_dsml_calls();
        ensure!(
            self.termination != Some(ChatTermination::Error),
            "Chat Completions stream error: provider could not complete the response"
        );
        if self.termination == Some(ChatTermination::Refusal) {
            ensure!(
                self.calls.is_empty(),
                "Chat Completions protocol: refusal cannot authorize tool calls"
            );
            // Copilot may put the refusal text in content; convert it to the existing refusal-answer semantics.
            let content = std::mem::take(&mut self.content);
            if !content.trim().is_empty() {
                self.refusal = content;
            }
        }
        ensure!(
            self.finish_reason.is_some(),
            "Chat Completions protocol: stream ended before finish_reason"
        );
        // Chat Completions responses belong to the assistant by default; some providers omit role for a whole turn.
        // Fill the default only when aggregation ends, keeping later validation of explicit and conflicting roles.
        let role = self.role.unwrap_or(Role::Assistant);
        // Feed the reconstructed batch through the existing complete-response validator.
        Ok(CreateChatCompletionResponse {
            id: String::new(),
            object: "chat.completion".into(),
            created: 0,
            model: String::new(),
            choices: vec![ChatChoice {
                index: 0,
                message: ChatCompletionResponseMessage {
                    content: Some(self.content),
                    refusal: Some(self.refusal),
                    role,
                    tool_calls: Some(
                        self.calls
                            .into_values()
                            .map(ChatCompletionMessageToolCalls::Function)
                            .collect(),
                    ),
                    annotations: None,
                    function_call: None,
                    audio: None,
                },
                finish_reason: self.finish_reason,
                logprobs: None,
            }],
            service_tier: None,
            system_fingerprint: None,
            usage: self.usage,
            metadata: None,
            moderation: None,
        })
    }
}

// Only static allowlisted descriptions cross the provider-to-user trust boundary.
// Never format provider messages, parameters, or unrecognized codes.
pub(super) fn response_error_description(code: &str) -> &'static str {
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

pub(super) fn response_failure_description(code: &ResponseErrorCode) -> &'static str {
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
pub(super) struct ResponsesStream {
    items: BTreeMap<usize, Item>,
    preview_items: BTreeMap<u32, (String, &'static str)>,
    output_index: usize,
    content_index: usize,
    content: String,
    refusal: String,
    thinking: BTreeMap<(u32, bool, u32), String>,
    last_thinking: Option<(u32, bool, u32)>,
    output_bytes: u64,
}

impl ResponsesStream {
    pub(super) fn push(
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
                    if !call.arguments.is_empty() {
                        emit(AgentEvent::ToolArgumentsDelta {
                            tool: tool.to_owned(),
                            index: event.output_index,
                            text: call.arguments,
                        });
                    }
                    self.preview_items
                        .insert(event.output_index, (call.id.unwrap_or_default(), tool));
                }
            }
            ResponseStreamEvent::ResponseFunctionCallArgumentsDelta(event) => {
                bytes = bytes.saturating_add(event.delta.len() as u64);
                if let Some((id, tool)) = self.preview_items.get(&event.output_index)
                    && *id == event.item_id
                    && !event.delta.is_empty()
                {
                    emit(AgentEvent::ToolArgumentsDelta {
                        tool: (*tool).to_owned(),
                        index: event.output_index,
                        text: event.delta,
                    });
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

#[cfg(test)]
mod raw_cases;
#[cfg(test)]
mod tests;
