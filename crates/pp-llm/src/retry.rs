//! Model failure classification, error redaction and retry budget.

use anyhow::Result;
use async_openai::error::OpenAIError;
use std::error::Error as _;
use std::io::{self, ErrorKind};
use std::time::{Duration, Instant};

use pp_core::cancellation::Cancelled;
use pp_core::events::{AgentEvent, RequestRetryReason};

use super::{OpenAiClient, elapsed_duration, elapsed_millis};

/// Model-boundary errors stay apart from local transaction errors so disk writes or tool side effects are never retried.
#[derive(Debug)]
pub(super) struct ModelFailure {
    pub(super) message: String,
    pub(super) retry_reason: Option<RequestRetryReason>,
    pub(super) retry_after: Option<u64>,
    pub(super) context_overflow: bool,
    pub(super) resync: bool,
}
impl std::fmt::Display for ModelFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ModelFailure {}

pub(super) fn payload_limit(limit: usize) -> anyhow::Error {
    ModelFailure {
        message: format!(
            "Request exceeds the configured {limit} byte limit after protecting recent images"
        ),
        retry_reason: None,
        retry_after: None,
        resync: false,
        context_overflow: false,
    }
    .into()
}

pub fn model_request_failed(error: &anyhow::Error) -> bool {
    error.is::<ModelFailure>()
}

/// The provider rejected the request for exceeding the context window; a deterministic input limit that must not use exponential backoff.
pub fn is_context_overflow(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<ModelFailure>()
        .is_some_and(|failure| failure.context_overflow)
}

/// A byte limit on the HTTP body does not imply that the model ran out of tokens.
pub fn is_payload_too_large(error: &anyhow::Error) -> bool {
    error.downcast_ref::<ModelFailure>().is_some_and(|failure| {
        !failure.context_overflow
            && failure.retry_reason == Some(RequestRetryReason::HttpStatus(413))
    })
}

pub(super) fn provider_failure(error: OpenAIError, api: &str) -> anyhow::Error {
    let retry_reason = request_retry_reason(&error);
    let retry_after = retry_after_seconds(&error);
    let context_overflow = is_context_overflow_error(&error);
    let error = redacted_error(error, api);
    let message = error.to_string();
    ModelFailure {
        message,
        retry_reason,
        retry_after,
        resync: false,
        context_overflow,
    }
    .into()
}

pub(super) struct RequestAttempts {
    pub(super) attempt: u32,
    pub(super) max_attempts: u32,
    pub(super) waited: Duration,
    pub(super) budget: Duration,
    pub(super) delay: Option<Duration>,
    pub(super) started: Instant,
    pub(super) request_context: Option<pp_stats::RequestSnapshot>,
    pub(super) pending: Option<pp_stats::Observation>,
    pub(super) pending_open: bool,
    pub(super) partial: bool,
    pub(super) summary: bool,
    pub(super) accounting_id: u64,
    pub(super) accounting_rate: Option<pp_config::models::ModelCost>,
    resynced: bool,
    pub(super) prompt_tokens: Option<u64>,
}
impl RequestAttempts {
    pub(super) fn new(budget: Duration) -> Self {
        Self::with_max_attempts(budget, REQUEST_MAX_ATTEMPTS)
    }
    pub(super) fn with_max_attempts(budget: Duration, max_attempts: u32) -> Self {
        Self {
            attempt: 0,
            max_attempts: max_attempts.clamp(1, REQUEST_MAX_ATTEMPTS),
            waited: Duration::ZERO,
            budget,
            delay: None,
            started: Instant::now(),
            request_context: None,
            pending: None,
            pending_open: false,
            partial: false,
            summary: false,
            accounting_id: 0,
            accounting_rate: None,
            resynced: false,
            prompt_tokens: None,
        }
    }
    pub(super) fn finish<T>(&mut self, result: &Result<T>) {
        self.delay = result
            .as_ref()
            .err()
            .and_then(|e| e.downcast_ref::<ModelFailure>())
            .and_then(|error| {
                if error.resync
                    && !self.resynced
                    && !self.partial
                    && self.attempt < self.max_attempts
                {
                    self.resynced = true;
                    return Some(Duration::ZERO);
                }
                if error.retry_reason.is_none()
                    || error.context_overflow
                    || error.retry_reason == Some(RequestRetryReason::HttpStatus(413))
                    || self.attempt >= self.max_attempts
                    || self.waited >= self.budget
                {
                    return None;
                }
                let backoff = 1_u64 << self.attempt;
                let seconds = error.retry_after.map_or(backoff, |hint| hint.min(backoff));
                let delay = Duration::from_secs(seconds);
                Some(delay.min(self.budget - self.waited))
            });
    }

    pub(super) fn emit_retry<T>(
        &self,
        outcome: &Result<T>,
        delay: Duration,
        emit: &mut dyn FnMut(AgentEvent),
    ) {
        let failure = outcome
            .as_ref()
            .err()
            .and_then(|error| error.downcast_ref::<ModelFailure>())
            .expect("retry requires a model failure");
        let reason = failure.retry_reason.expect("retry requires a retry reason");
        let detail = match reason {
            RequestRetryReason::Connection
            | RequestRetryReason::ModelError
            | RequestRetryReason::RateLimited => Some(failure.message.clone()),
            RequestRetryReason::HttpStatus(_) | RequestRetryReason::Timeout => None,
        };
        let attempt = self.attempt;
        let wait_ms = elapsed_duration(delay);
        tracing::warn!(event = "ai_request_retry", pid = std::process::id(), attempt, wait_ms, reason = %reason);
        emit(AgentEvent::RequestRetrying {
            reason,
            detail,
            attempt,
            wait_ms,
        });
    }
}

impl OpenAiClient {
    pub(super) fn finish_backoff(
        &mut self,
        attempts: &mut RequestAttempts,
        model: &str,
        protocol: &str,
        emit: &mut dyn FnMut(AgentEvent),
    ) {
        self.finish_pending_open(attempts, model, protocol, None, emit);
    }

    pub(super) fn finish_pending_open(
        &mut self,
        attempts: &mut RequestAttempts,
        model: &str,
        protocol: &str,
        failure: Option<&anyhow::Error>,
        emit: &mut dyn FnMut(AgentEvent),
    ) {
        if !attempts.pending_open {
            return;
        }
        attempts.pending_open = false;
        self.record_model_usage();
        self.settle_task_request(attempts.accounting_id, attempts.accounting_rate, None);
        if let Some(mut observation) = attempts.pending.take() {
            observation.request_context = attempts.request_context.take();
            if let Some(context) = &self.stats_context {
                let recorded: Result<()> = match failure {
                    Some(err) if !err.chain().any(|cause| cause.is::<Cancelled>()) => {
                        Err(anyhow::anyhow!("{err:#}"))
                    }
                    _ => Err(Cancelled.into()),
                };
                self.stats_key = pp_stats::save(
                    context,
                    model,
                    protocol,
                    observation,
                    attempts.started,
                    &recorded,
                );
            }
        }
        emit(AgentEvent::ModelRequestFinished {
            elapsed_ms: elapsed_millis(attempts.started),
            usage: None,
            success: false,
        });
    }
}

pub(super) fn redacted_error(error: OpenAIError, api: &str) -> anyhow::Error {
    // Capture the raw parse context the SDK still holds, then build the redacted terminal message.
    tracing::error!(
        event = "ai_transport_error",
        pid = std::process::id(),
        api,
        detail = pp_core::logging::diagnostic_text(&format!("{error:#}")),
    );
    match error {
        OpenAIError::Reqwest(error) if error.is_timeout() => {
            anyhow::anyhow!("{api} request timed out")
        }
        OpenAIError::Reqwest(error) if error.is_connect() || error.is_request() => {
            let detail = transport_error_description(&error);
            anyhow::anyhow!("{api}: {detail}")
        }
        OpenAIError::ApiError(error) => {
            let status = error.status_code;
            if error.api_error.code.as_deref() == Some(OPENCODE_GO_REGION_CODE) {
                anyhow::anyhow!(
                    "{api} HTTP status {status}: OpenCode Go blocked this model due to workspace region restrictions. Select Global in Settings > Privacy > Regions."
                )
            } else {
                anyhow::anyhow!("{api} HTTP status {status}")
            }
        }
        OpenAIError::StreamError(_) => {
            anyhow::anyhow!("{api} response stream interrupted")
        }
        OpenAIError::JSONDeserialize(error, _) if api == "Chat Completions" => {
            let reason = match error.classify() {
                serde_json::error::Category::Eof => "incomplete JSON",
                serde_json::error::Category::Syntax => "invalid JSON syntax",
                _ => "invalid JSON structure",
            };
            anyhow::anyhow!(
                "decoding {api} response: {reason} (line {}, column {})",
                error.line(),
                error.column()
            )
        }
        OpenAIError::JSONDeserialize(error, raw) => response_decode_error(&error, &raw, api),
        _ => anyhow::anyhow!("{api} HTTP request failed"),
    }
}

fn transport_error_description(error: &reqwest::Error) -> &'static str {
    // Use fixed descriptions so URLs, proxy credentials and custom error messages stay out of the UI.
    if error.is_dns() {
        return "DNS lookup failed";
    }
    let connecting = error.is_connect();
    let mut source = error.source();
    while let Some(cause) = source {
        if let Some(io_error) = cause.downcast_ref::<io::Error>() {
            match io_error.kind() {
                ErrorKind::ConnectionRefused => return "connection refused",
                ErrorKind::ConnectionReset => return "connection reset by peer",
                ErrorKind::ConnectionAborted => return "connection aborted",
                ErrorKind::NetworkUnreachable => return "network unreachable",
                ErrorKind::HostUnreachable => return "host unreachable",
                ErrorKind::UnexpectedEof => return "connection closed unexpectedly",
                ErrorKind::InvalidData if connecting => {
                    return "invalid data during connection setup";
                }
                _ => {}
            }
        }
        source = cause.source();
    }
    if connecting {
        "could not establish a connection"
    } else {
        "HTTP request failed"
    }
}

fn response_decode_error(error: &serde_json::Error, raw: &str, api: &str) -> anyhow::Error {
    // Show only known fields and event names; error values, full chunks and provider bodies stay in diagnostic logs.
    const FIELDS: &[&str] = &[
        "type",
        "sequence_number",
        "item_id",
        "output_index",
        "content_index",
        "summary_index",
        "part",
        "delta",
        "text",
        "refusal",
        "annotations",
        "item",
        "id",
        "role",
        "status",
        "content",
        "arguments",
        "call_id",
        "name",
        "response",
        "object",
        "created_at",
        "model",
        "output",
        "usage",
        "input_tokens",
        "output_tokens",
        "total_tokens",
        "input_tokens_details",
        "cached_tokens",
    ];
    let message = error.to_string();
    let missing = message
        .strip_prefix("missing field `")
        .and_then(|rest| rest.split('`').next())
        .filter(|field| FIELDS.contains(field));
    let reason = if let Some(field) = missing {
        format!("missing field `{field}`")
    } else {
        match error.classify() {
            serde_json::error::Category::Eof => "incomplete JSON",
            serde_json::error::Category::Syntax => "invalid JSON syntax",
            _ if message.starts_with("unknown variant ") => "unsupported enum value",
            _ if message.starts_with("invalid type:") => "invalid field type",
            _ => "invalid JSON structure",
        }
        .to_owned()
    };
    let value = serde_json::from_str::<serde_json::Value>(raw).ok();
    let event = value
        .as_ref()
        .and_then(|value| value.get("type"))
        .and_then(serde_json::Value::as_str)
        .filter(|event| {
            matches!(
                *event,
                "response.created"
                    | "response.in_progress"
                    | "response.completed"
                    | "response.failed"
                    | "response.incomplete"
                    | "error"
                    | "response.output_item.added"
                    | "response.output_item.done"
                    | "response.content_part.added"
                    | "response.content_part.done"
                    | "response.output_text.delta"
                    | "response.output_text.done"
                    | "response.refusal.delta"
                    | "response.refusal.done"
                    | "response.reasoning_summary_part.added"
                    | "response.reasoning_summary_part.done"
                    | "response.reasoning_summary_text.delta"
                    | "response.reasoning_summary_text.done"
                    | "response.reasoning_text.delta"
                    | "response.reasoning_text.done"
                    | "response.function_call_arguments.delta"
                    | "response.function_call_arguments.done"
            )
        })
        .unwrap_or("unknown event");
    let location = if error.line() > 0 {
        format!("; line {}, column {}", error.line(), error.column())
    } else {
        String::new()
    };
    anyhow::anyhow!("decoding {api} response: {reason} (event: {event}{location})")
}

/// Middleware passes integer-seconds Retry-After through a self-constructed code marker; the error body goes to diagnostic logs only.
/// The terminal error never prints internal markers.
const RETRY_AFTER_CODE_PREFIX: &str = "pp-retry-after:";
/// Middleware passes the context-window-overflow classification through a self-constructed code marker; the raw response body never reaches the terminal.
pub(super) const CONTEXT_OVERFLOW_CODE: &str = "pp-context-overflow";
pub(super) const OPENCODE_GO_REGION_CODE: &str = "pp-opencode-go-region-restriction";

/// Safety valve so a provider answering `Retry-After: 0` cannot turn the
/// retry budget into a tight request loop.
const REQUEST_MAX_ATTEMPTS: u32 = 10;

pub(super) fn body_indicates_opencode_go_region_restriction(
    status: reqwest::StatusCode,
    body: &[u8],
) -> bool {
    const REGION_MESSAGE_PREFIX: &str =
        "This OpenCode Go model is hosted outside Europe and the United States. Select Global ";
    if status != reqwest::StatusCode::BAD_REQUEST {
        return false;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return false;
    };
    let error = &value["error"];
    error["type"] == "invalid_request_error"
        && error["message"]
            .as_str()
            .is_some_and(|message| message.starts_with(REGION_MESSAGE_PREFIX))
}

/// Detect context-window overflow from the HTTP status code and a bounded error body (so middleware can decide before redaction drops the body).
pub(super) fn body_indicates_context_overflow(status: reqwest::StatusCode, body: &[u8]) -> bool {
    if !matches!(status.as_u16(), 400 | 413 | 422) {
        return false;
    }
    let text = String::from_utf8_lossy(body);
    text_indicates_context_overflow(&text)
}

pub(super) fn text_indicates_context_overflow(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("context_length_exceeded")
        || lower.contains("maximum context length")
        || lower.contains("context window")
        || lower.contains("prompt is too long")
        || lower.contains("input is too long")
        || lower.contains("too many tokens")
        || lower.contains("string_above_max_length")
}

fn is_context_overflow_error(error: &OpenAIError) -> bool {
    match error {
        OpenAIError::ApiError(response) => {
            response.api_error.code.as_deref() == Some(CONTEXT_OVERFLOW_CODE)
                || response
                    .api_error
                    .code
                    .as_deref()
                    .is_some_and(text_indicates_context_overflow)
                || text_indicates_context_overflow(&response.api_error.message)
        }
        _ => false,
    }
}

pub(super) fn retry_after_code(response: &reqwest::Response) -> Option<String> {
    let seconds = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(format!("{RETRY_AFTER_CODE_PREFIX}{seconds}"))
}

fn retry_after_seconds(error: &OpenAIError) -> Option<u64> {
    let response = match error {
        OpenAIError::ApiError(response) => response,
        _ => return None,
    };
    response
        .api_error
        .code
        .as_deref()?
        .strip_prefix(RETRY_AFTER_CODE_PREFIX)?
        .parse::<u64>()
        .ok()
}

/// Classify an already redacted provider error; protocol and stream parse errors use ModelError.
fn request_retry_reason(error: &OpenAIError) -> Option<RequestRetryReason> {
    let reason = match error {
        OpenAIError::ApiError(response)
            if response.api_error.code.as_deref() == Some(OPENCODE_GO_REGION_CODE) =>
        {
            return None;
        }
        OpenAIError::ApiError(response) => match response.status_code.as_u16() {
            429 => RequestRetryReason::RateLimited,
            status => RequestRetryReason::HttpStatus(status),
        },
        OpenAIError::Reqwest(error) if error.is_timeout() => RequestRetryReason::Timeout,
        OpenAIError::Reqwest(error) if error.is_connect() || error.is_request() => {
            RequestRetryReason::Connection
        }
        _ => RequestRetryReason::ModelError,
    };
    Some(reason)
}
