//! Quiet single-attempt KV-cache keep-alive requests for Chat Completions and Responses.

use anyhow::{Result, bail};
use async_openai::{
    error::OpenAIError,
    types::{
        chat::{CreateChatCompletionRequest, FinishReason},
        responses::{CreateResponse, ResponseStreamEvent},
    },
};
use futures_util::StreamExt;
use std::future::Future;
use std::time::{Duration, Instant};

use pp_config::auth::{Provider, http as auth};
use pp_core::cancellation::{CancellationToken, Cancelled};
use pp_core::context::TokenUsage;

use super::parse::{completion_token_usage, response_token_usage};
use super::retry::redacted_error;
use super::streaming::{
    ChatChunk, ChatEvent, ChatTermination, ResponseEvent, response_error_description,
    response_failure_description,
};
use super::{OpenAiClient, elapsed_millis};

pub const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(30);
const SETTLE_POLL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepaliveOutcome {
    Refreshed {
        usage: Option<TokenUsage>,
        early_stopped: bool,
    },
    TransientFailure,
    FatalFailure,
    Aborted,
}

enum Guarded<T> {
    Ready(T),
    Aborted,
    Timeout,
}

enum StreamState {
    Completed {
        usage: Option<TokenUsage>,
        stop_reason: Option<String>,
        early_stopped: bool,
        ttft_ms: Option<u64>,
    },
    Aborted {
        ttft_ms: Option<u64>,
    },
    TimedOut {
        ttft_ms: Option<u64>,
    },
    Failed {
        outcome: KeepaliveOutcome,
        error: String,
        usage: Option<TokenUsage>,
        stop_reason: Option<String>,
        ttft_ms: Option<u64>,
    },
}

struct KeepaliveMeta<'a> {
    protocol: &'static str,
    model: &'a str,
    started_at: Instant,
    stats_context: Option<&'a pp_stats::RequestContext>,
    attempted: bool,
}

async fn await_guarded<F: Future>(
    future: F,
    deadline: tokio::time::Instant,
    cancellation: &CancellationToken,
    is_settled: &mut dyn FnMut() -> bool,
) -> Guarded<F::Output> {
    let mut future = std::pin::pin!(future);
    let mut next_check = tokio::time::Instant::now() + SETTLE_POLL;
    loop {
        if cancellation.is_cancelled() || is_settled() {
            return Guarded::Aborted;
        }
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Guarded::Aborted,
            _ = tokio::time::sleep_until(deadline) => return Guarded::Timeout,
            _ = tokio::time::sleep_until(next_check) => {
                next_check = tokio::time::Instant::now() + SETTLE_POLL;
            }
            output = &mut future => return Guarded::Ready(output),
        }
    }
}

fn classify_provider_error(error: &OpenAIError) -> KeepaliveOutcome {
    match error {
        OpenAIError::ApiError(response)
            if response.status_code.is_client_error()
                && !matches!(response.status_code.as_u16(), 408 | 429) =>
        {
            KeepaliveOutcome::FatalFailure
        }
        _ => KeepaliveOutcome::TransientFailure,
    }
}

fn finish_reason_label(reason: FinishReason) -> &'static str {
    match reason {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::ContentFilter => "content_filter",
        FinishReason::FunctionCall => "function_call",
    }
}

impl OpenAiClient {
    /// Send a single silent Chat Completions keep-alive request using an already-closed prefix.
    ///
    /// Never retries, never emits `AgentEvent`, and never modifies `stats_key` or model usage counters.
    pub fn keepalive_completion(
        &mut self,
        request: &CreateChatCompletionRequest,
        stats_context: Option<&pp_stats::RequestContext>,
        cancellation: &CancellationToken,
        is_settled: &mut dyn FnMut() -> bool,
    ) -> KeepaliveOutcome {
        #[cfg(debug_assertions)]
        if self.mock_scripts.is_some() {
            return KeepaliveOutcome::Aborted;
        }
        if cancellation.is_cancelled() || is_settled() {
            return KeepaliveOutcome::Aborted;
        }
        if self.ensure_ready().is_err() {
            return KeepaliveOutcome::TransientFailure;
        }
        let provider = self.auth_provider();
        let Ok(mut wire) = auth::wire_request(request, provider) else {
            return KeepaliveOutcome::FatalFailure;
        };
        if super::chat::inject_completion_reasoning(&mut wire, &self.completion_reasoning, provider)
            .is_err()
        {
            return KeepaliveOutcome::FatalFailure;
        }
        let (_, has_images) = auth::request_metadata(&wire);
        if let Err(error) = self.prepare_auth(cancellation, "agent", has_images) {
            return if error.is::<Cancelled>() || cancellation.is_cancelled() {
                KeepaliveOutcome::Aborted
            } else {
                KeepaliveOutcome::TransientFailure
            };
        }
        let started_at = Instant::now();
        let mut attempted = false;
        let state = {
            let client = self
                .client
                .as_ref()
                .expect("ensure_ready initializes client");
            let runtime = self
                .runtime
                .as_ref()
                .expect("ensure_ready initializes runtime");
            runtime.block_on(async {
                let deadline = tokio::time::Instant::now() + KEEPALIVE_TIMEOUT;
                if cancellation.is_cancelled() || is_settled() {
                    return StreamState::Aborted { ttft_ms: None };
                }
                attempted = true;
                let chat = client.chat();
                let opened = match await_guarded(
                    chat.create_stream_byot::<_, ChatEvent>(wire),
                    deadline,
                    cancellation,
                    is_settled,
                )
                .await
                {
                    Guarded::Ready(opened) => opened,
                    Guarded::Aborted => return StreamState::Aborted { ttft_ms: None },
                    Guarded::Timeout => return StreamState::TimedOut { ttft_ms: None },
                };
                let mut stream = match opened {
                    Ok(stream) => stream,
                    Err(error) => {
                        let outcome = classify_provider_error(&error);
                        let message = redacted_error(error, "Chat Completions").to_string();
                        return StreamState::Failed {
                            outcome,
                            error: message,
                            usage: None,
                            stop_reason: None,
                            ttft_ms: None,
                        };
                    }
                };
                let mut ttft_ms = None;
                let mut usage = None;
                let mut finish_reason = None;
                loop {
                    match await_guarded(stream.next(), deadline, cancellation, is_settled).await {
                        Guarded::Aborted => return StreamState::Aborted { ttft_ms },
                        Guarded::Timeout => return StreamState::TimedOut { ttft_ms },
                        Guarded::Ready(None) => {
                            if finish_reason.is_some() || usage.is_some() {
                                return StreamState::Completed {
                                    usage,
                                    stop_reason: finish_reason
                                        .map(|r| finish_reason_label(r).to_owned()),
                                    early_stopped: false,
                                    ttft_ms,
                                };
                            }
                            return StreamState::Failed {
                                outcome: KeepaliveOutcome::TransientFailure,
                                error: "Chat Completions keepalive stream ended prematurely".into(),
                                usage,
                                stop_reason: None,
                                ttft_ms,
                            };
                        }
                        Guarded::Ready(Some(Err(error))) => {
                            let outcome = classify_provider_error(&error);
                            let message = redacted_error(error, "Chat Completions").to_string();
                            return StreamState::Failed {
                                outcome,
                                error: message,
                                usage,
                                stop_reason: finish_reason
                                    .map(|r| finish_reason_label(r).to_owned()),
                                ttft_ms,
                            };
                        }
                        Guarded::Ready(Some(Ok(event))) => {
                            let chunk = match ChatChunk::decode(event.value) {
                                Ok(chunk) => chunk,
                                Err(error) => {
                                    return StreamState::Failed {
                                        outcome: KeepaliveOutcome::TransientFailure,
                                        error: error.to_string(),
                                        usage,
                                        stop_reason: finish_reason
                                            .map(|r| finish_reason_label(r).to_owned()),
                                        ttft_ms,
                                    };
                                }
                            };
                            if chunk.termination == Some(ChatTermination::Error) {
                                return StreamState::Failed {
                                    outcome: KeepaliveOutcome::TransientFailure,
                                    error: "Chat Completions keepalive stream returned finish_reason=error".into(),
                                    usage,
                                    stop_reason: Some("error".into()),
                                    ttft_ms,
                                };
                            }
                            if let Some(chunk_usage) = &chunk.native.usage {
                                usage = Some(completion_token_usage(
                                    chunk_usage,
                                    chunk.cache_write_tokens,
                                ));
                            }
                            for choice in chunk.native.choices.into_iter().filter(|c| c.index == 0)
                            {
                                if ttft_ms.is_none()
                                    && (choice.delta.content.is_some()
                                        || choice.delta.refusal.is_some()
                                        || choice.delta.tool_calls.is_some())
                                {
                                    ttft_ms = Some(elapsed_millis(started_at));
                                }
                                if let Some(reason) = choice.finish_reason {
                                    finish_reason = Some(reason);
                                }
                            }
                        }
                    }
                }
            })
        };
        self.finalize_keepalive(
            KeepaliveMeta {
                protocol: "chat-completions",
                model: &request.model,
                started_at,
                stats_context,
                attempted,
            },
            state,
        )
    }

    /// Send a single silent Responses keep-alive request using an already-closed prefix.
    ///
    /// Standard endpoints use `max_output_tokens`; `Provider::OpenaiCodex` strips that field in
    /// wire adaptation, so keep-alive stops early as soon as the first output/reasoning event arrives.
    pub fn keepalive_response(
        &mut self,
        request: &CreateResponse,
        stats_context: Option<&pp_stats::RequestContext>,
        cancellation: &CancellationToken,
        is_settled: &mut dyn FnMut() -> bool,
    ) -> KeepaliveOutcome {
        #[cfg(debug_assertions)]
        if self.mock_scripts.is_some() {
            return KeepaliveOutcome::Aborted;
        }
        if cancellation.is_cancelled() || is_settled() {
            return KeepaliveOutcome::Aborted;
        }
        if self.ensure_ready().is_err() {
            return KeepaliveOutcome::TransientFailure;
        }
        let provider = self.auth_provider();
        let codex_early_stop = provider == Some(Provider::OpenaiCodex);
        let Ok(wire) = auth::wire_request(request, provider) else {
            return KeepaliveOutcome::FatalFailure;
        };
        let (_, has_images) = auth::request_metadata(&wire);
        if let Err(error) = self.prepare_auth(cancellation, "agent", has_images) {
            return if error.is::<Cancelled>() || cancellation.is_cancelled() {
                KeepaliveOutcome::Aborted
            } else {
                KeepaliveOutcome::TransientFailure
            };
        }
        self.keepalive_response_wire(
            &wire,
            request.model.as_deref().unwrap_or_default(),
            codex_early_stop,
            stats_context,
            cancellation,
            is_settled,
        )
    }

    fn keepalive_response_wire(
        &mut self,
        wire: &auth::WireRequest<'_, CreateResponse>,
        model: &str,
        codex_early_stop: bool,
        stats_context: Option<&pp_stats::RequestContext>,
        cancellation: &CancellationToken,
        is_settled: &mut dyn FnMut() -> bool,
    ) -> KeepaliveOutcome {
        let started_at = Instant::now();
        let mut attempted = false;
        let state = {
            let client = self
                .client
                .as_ref()
                .expect("ensure_ready initializes client");
            let runtime = self
                .runtime
                .as_ref()
                .expect("ensure_ready initializes runtime");
            runtime.block_on(async {
                let deadline = tokio::time::Instant::now() + KEEPALIVE_TIMEOUT;
                if cancellation.is_cancelled() || is_settled() {
                    return StreamState::Aborted { ttft_ms: None };
                }
                attempted = true;
                let responses = client.responses();
                let opened = match await_guarded(
                    responses.create_stream_byot::<_, ResponseEvent>(wire),
                    deadline,
                    cancellation,
                    is_settled,
                )
                .await
                {
                    Guarded::Ready(opened) => opened,
                    Guarded::Aborted => return StreamState::Aborted { ttft_ms: None },
                    Guarded::Timeout => return StreamState::TimedOut { ttft_ms: None },
                };
                let mut stream = match opened {
                    Ok(stream) => stream,
                    Err(error) => {
                        let outcome = classify_provider_error(&error);
                        let message = redacted_error(error, "Responses").to_string();
                        return StreamState::Failed {
                            outcome,
                            error: message,
                            usage: None,
                            stop_reason: None,
                            ttft_ms: None,
                        };
                    }
                };
                let mut ttft_ms = None;
                loop {
                    match await_guarded(stream.next(), deadline, cancellation, is_settled).await {
                        Guarded::Aborted => return StreamState::Aborted { ttft_ms },
                        Guarded::Timeout => return StreamState::TimedOut { ttft_ms },
                        Guarded::Ready(None) => {
                            return StreamState::Failed {
                                outcome: KeepaliveOutcome::TransientFailure,
                                error: "Responses keepalive stream ended before completion".into(),
                                usage: None,
                                stop_reason: None,
                                ttft_ms,
                            };
                        }
                        Guarded::Ready(Some(Err(error))) => {
                            let outcome = classify_provider_error(&error);
                            let message = redacted_error(error, "Responses").to_string();
                            return StreamState::Failed {
                                outcome,
                                error: message,
                                usage: None,
                                stop_reason: None,
                                ttft_ms,
                            };
                        }
                        Guarded::Ready(Some(Ok(ResponseEvent(event, written, _)))) => {
                            match parse_response_keepalive_event(
                                &event,
                                written,
                                codex_early_stop,
                                started_at,
                                &mut ttft_ms,
                            ) {
                                Ok(Some(done)) => {
                                    return StreamState::Completed {
                                        usage: done.usage,
                                        stop_reason: done.stop_reason,
                                        early_stopped: done.early_stopped,
                                        ttft_ms,
                                    };
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    return StreamState::Failed {
                                        outcome: KeepaliveOutcome::TransientFailure,
                                        error: err.to_string(),
                                        usage: None,
                                        stop_reason: Some("failed".into()),
                                        ttft_ms,
                                    };
                                }
                            }
                        }
                    }
                }
            })
        };
        self.finalize_keepalive(
            KeepaliveMeta {
                protocol: "responses",
                model,
                started_at,
                stats_context,
                attempted,
            },
            state,
        )
    }

    fn finalize_keepalive(
        &mut self,
        meta: KeepaliveMeta<'_>,
        state: StreamState,
    ) -> KeepaliveOutcome {
        let elapsed_ms = elapsed_millis(meta.started_at);
        let (outcome, save_result, usage, stop_reason, ttft_ms) = match state {
            StreamState::Completed {
                usage,
                stop_reason,
                early_stopped,
                ttft_ms,
            } => {
                tracing::info!(
                    event = "cache_keepalive_refreshed",
                    pid = std::process::id(),
                    protocol = meta.protocol,
                    elapsed_ms,
                    early_stopped,
                    input_tokens = usage.map(|u| u.input_tokens),
                    cached_tokens = usage.and_then(|u| u.cached_tokens),
                    output_tokens = usage.map(|u| u.output_tokens),
                );
                (
                    KeepaliveOutcome::Refreshed {
                        usage,
                        early_stopped,
                    },
                    Ok(()),
                    usage,
                    stop_reason,
                    ttft_ms,
                )
            }
            StreamState::Aborted { ttft_ms } => (
                KeepaliveOutcome::Aborted,
                Err(anyhow::Error::new(Cancelled)),
                None,
                None,
                ttft_ms,
            ),
            StreamState::TimedOut { ttft_ms } => {
                let message = format!("{} keepalive request timed out", meta.protocol);
                tracing::warn!(
                    event = "cache_keepalive_failed",
                    pid = std::process::id(),
                    protocol = meta.protocol,
                    elapsed_ms,
                    fatal = false,
                    error = %message,
                );
                (
                    KeepaliveOutcome::TransientFailure,
                    Err(anyhow::anyhow!(message)),
                    None,
                    None,
                    ttft_ms,
                )
            }
            StreamState::Failed {
                outcome,
                error,
                usage,
                stop_reason,
                ttft_ms,
            } => {
                tracing::warn!(
                    event = "cache_keepalive_failed",
                    pid = std::process::id(),
                    protocol = meta.protocol,
                    elapsed_ms,
                    fatal = (outcome == KeepaliveOutcome::FatalFailure),
                    error = %pp_core::logging::diagnostic_text(&error),
                );
                (
                    outcome,
                    Err(anyhow::anyhow!(error)),
                    usage,
                    stop_reason,
                    ttft_ms,
                )
            }
        };

        if meta.attempted {
            if let Some(usage) = usage {
                let rate = self
                    .task_accounting
                    .as_ref()
                    .and_then(|ledger| ledger.rate(&self.model_reference, meta.model));
                self.settle_task_request(pp_config::task_status::request_id(), rate, Some(usage));
            }
            if let Some(context) = meta.stats_context {
                let mut observation = pp_stats::Observation::new();
                observation.ttft_ms = ttft_ms;
                observation.usage = usage;
                observation.stop_reason = stop_reason;
                let _ = pp_stats::save(
                    context,
                    meta.model,
                    meta.protocol,
                    observation,
                    meta.started_at,
                    &save_result,
                );
            }
        }
        outcome
    }
}

struct ResponseKeepaliveDone {
    usage: Option<TokenUsage>,
    stop_reason: Option<String>,
    early_stopped: bool,
}

fn parse_response_keepalive_event(
    event: &ResponseStreamEvent,
    written: Option<u64>,
    codex_early_stop: bool,
    started_at: Instant,
    ttft_ms: &mut Option<u64>,
) -> Result<Option<ResponseKeepaliveDone>> {
    match event {
        ResponseStreamEvent::ResponseCompleted(done) => {
            let usage = response_token_usage(&done.response, written);
            Ok(Some(ResponseKeepaliveDone {
                usage,
                stop_reason: Some("completed".into()),
                early_stopped: false,
            }))
        }
        ResponseStreamEvent::ResponseIncomplete(incomplete) => {
            let usage = response_token_usage(&incomplete.response, written);
            let reason = incomplete
                .response
                .incomplete_details
                .as_ref()
                .map_or("incomplete", |d| d.reason.as_str())
                .to_owned();
            Ok(Some(ResponseKeepaliveDone {
                usage,
                stop_reason: Some(reason),
                early_stopped: false,
            }))
        }
        ResponseStreamEvent::ResponseFailed(failed) => {
            let detail = failed
                .response
                .error
                .as_ref()
                .map(|error| response_failure_description(&error.code))
                .unwrap_or("no error details");
            bail!("Responses keepalive failed ({detail})");
        }
        ResponseStreamEvent::ResponseError(error) => {
            let detail = error
                .code
                .as_deref()
                .map(response_error_description)
                .unwrap_or("no error code");
            bail!("Responses keepalive error ({detail})");
        }
        ResponseStreamEvent::ResponseOutputItemAdded(_)
        | ResponseStreamEvent::ResponseContentPartAdded(_)
        | ResponseStreamEvent::ResponseOutputTextDelta(_)
        | ResponseStreamEvent::ResponseReasoningSummaryPartAdded(_)
        | ResponseStreamEvent::ResponseReasoningSummaryTextDelta(_)
        | ResponseStreamEvent::ResponseReasoningTextDelta(_)
        | ResponseStreamEvent::ResponseFunctionCallArgumentsDelta(_) => {
            ttft_ms.get_or_insert_with(|| elapsed_millis(started_at));
            if codex_early_stop {
                Ok(Some(ResponseKeepaliveDone {
                    usage: None,
                    stop_reason: Some("early_stopped".into()),
                    early_stopped: true,
                }))
            } else {
                Ok(None)
            }
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod integration {
    use super::*;
    use crate::tests::test_client_at;
    use async_openai::types::chat::{
        ChatCompletionRequestMessage, ChatCompletionRequestUserMessage,
    };
    use async_openai::types::responses::{EasyInputMessage, InputItem, InputParam, Role};
    use axum::{body::Body, http::StatusCode, response::Response};
    use pp_test_support::TestServer;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn keepalive_stats_context(db_path: &std::path::Path) -> pp_stats::RequestContext {
        pp_stats::RequestContext {
            model_reference: "fixture/primary".into(),
            database: pp_stats::Database::new(db_path.to_path_buf()),
            cwd: db_path.parent().unwrap().to_path_buf(),
            purpose: "cache_keepalive",
            session_file: Some(db_path.with_file_name("session.zst")),
            unlinked_requests: None,
            first_request: std::sync::Arc::new(AtomicBool::new(false)),
            skills: Vec::new(),
        }
    }

    #[test]
    fn keepalive_completion_and_responses_protocols_and_early_stop() {
        let server = TestServer::start().unwrap();
        let base_url = format!("http://{}", server.addr());

        // 1. Chat Completions: max_completion_tokens=1, accepts finish_reason=length and records stats without touching stats_key.
        {
            let dir = tempfile::tempdir().unwrap();
            let stats_db = dir.path().join("stats.db");
            let ctx = keepalive_stats_context(&stats_db);
            let mut client = test_client_at(&base_url, 10, "fixture/primary");
            let request = CreateChatCompletionRequest {
                model: "fixture".into(),
                messages: vec![ChatCompletionRequestMessage::User(
                    ChatCompletionRequestUserMessage {
                        content: "hello".into(),
                        ..Default::default()
                    },
                )],
                max_completion_tokens: Some(1),
                prompt_cache_key: Some("pp-ka-chat".into()),
                stream: Some(true),
                ..Default::default()
            };
            let outcome = std::thread::scope(|scope| {
                let handle = scope.spawn(|| {
                    let req = server.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
                    assert_eq!(req.target(), "/chat/completions");
                    let body: serde_json::Value = req.json().unwrap();
                    assert_eq!(body["max_completion_tokens"], 1);
                    assert_eq!(body["prompt_cache_key"], "pp-ka-chat");
                    let mut sse = req.start_sse().unwrap();
                    sse.frame(
                        &json!({
                            "id": "cmpl-ka",
                            "object": "chat.completion.chunk",
                            "created": 0,
                            "model": "fixture",
                            "choices": [{"index": 0, "delta": {"role": "assistant", "content": "."}, "finish_reason": "length"}],
                            "usage": {
                                "prompt_tokens": 5000,
                                "completion_tokens": 1,
                                "total_tokens": 5001,
                                "prompt_tokens_details": {"cached_tokens": 4800}
                            }
                        })
                        .to_string(),
                    )
                    .unwrap();
                    sse.finish();
                });
                let outcome = client.keepalive_completion(
                    &request,
                    Some(&ctx),
                    &CancellationToken::new(),
                    &mut || false,
                );
                handle.join().unwrap();
                outcome
            });
            assert_eq!(
                outcome,
                KeepaliveOutcome::Refreshed {
                    usage: Some(TokenUsage {
                        input_tokens: 5000,
                        output_tokens: 1,
                        cached_tokens: Some(4800),
                        cache_write_tokens: None,
                        reasoning_tokens: None,
                    }),
                    early_stopped: false,
                }
            );
            assert!(client.take_stats_key().is_none());
            assert!(stats_db.is_file());
            let usage =
                pp_stats::session_usage(&stats_db, &dir.path().join("session.zst")).unwrap();
            assert_eq!(usage.last_request, None);
            assert_eq!(usage.session_output_tokens, 0);
        }

        // 2. Responses (standard): max_output_tokens=16, accepts response.incomplete(max_output_tokens).
        {
            let mut client = test_client_at(&base_url, 10, "fixture/primary");
            let request = CreateResponse {
                model: Some("fixture".into()),
                input: InputParam::Items(vec![InputItem::EasyMessage(EasyInputMessage {
                    role: Role::User,
                    content: "hello".into(),
                    ..Default::default()
                })]),
                max_output_tokens: Some(16),
                prompt_cache_key: Some("pp-ka-resp".into()),
                stream: Some(true),
                ..Default::default()
            };
            let outcome = std::thread::scope(|scope| {
                let handle = scope.spawn(|| {
                    let req = server
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap()
                        .unwrap();
                    assert_eq!(req.target(), "/responses");
                    let body: serde_json::Value = req.json().unwrap();
                    assert_eq!(body["max_output_tokens"], 16);
                    let mut sse = req.start_sse().unwrap();
                    sse.frame(
                        &json!({
                            "type": "response.incomplete",
                            "sequence_number": 1,
                            "response": {
                                "id": "resp-ka",
                                "object": "response",
                                "created_at": 0,
                                "model": "fixture",
                                "status": "incomplete",
                                "incomplete_details": {"reason": "max_output_tokens"},
                                "output": [],
                                "usage": {
                                    "input_tokens": 6000,
                                    "output_tokens": 16,
                                    "total_tokens": 6016,
                                    "input_tokens_details": {"cached_tokens": 5888},
                                    "output_tokens_details": {"reasoning_tokens": 0}
                                }
                            }
                        })
                        .to_string(),
                    )
                    .unwrap();
                    sse.finish();
                });
                let outcome = client.keepalive_response(
                    &request,
                    None,
                    &CancellationToken::new(),
                    &mut || false,
                );
                handle.join().unwrap();
                outcome
            });
            assert_eq!(
                outcome,
                KeepaliveOutcome::Refreshed {
                    usage: Some(TokenUsage {
                        input_tokens: 6000,
                        output_tokens: 16,
                        cached_tokens: Some(5888),
                        cache_write_tokens: None,
                        reasoning_tokens: Some(0),
                    }),
                    early_stopped: false,
                }
            );
        }

        // 3. Responses (Codex early-stop) & Codex ledger cleanliness.
        {
            let dir = tempfile::tempdir().unwrap();
            let mut client = test_client_at(&base_url, 10, "openai-codex/gpt-5");
            let view = pp_config::task_status::View::default();
            let models_path = dir.path().join("models.yml");
            std::fs::write(
                &models_path,
                format!(
                    "providers:\n  openai-codex:\n    api_key: k\n    base_url: {base_url}\n    models:\n      gpt-5:\n        model: gpt-5\n"
                ),
            )
            .unwrap();
            let catalog = pp_config::config::ModelCatalog::from_files(
                &dir.path().join("settings.yml"),
                &models_path,
            )
            .unwrap();
            client.set_task_accounting(Some(view.accounting(&catalog)));
            client.ensure_ready().unwrap();
            let request = CreateResponse {
                model: Some("gpt-5".into()),
                input: InputParam::Items(vec![InputItem::EasyMessage(EasyInputMessage {
                    role: Role::User,
                    content: "hello".into(),
                    ..Default::default()
                })]),
                max_output_tokens: Some(16),
                stream: Some(true),
                ..Default::default()
            };
            let wire = auth::wire_request(&request, Some(Provider::OpenaiCodex)).unwrap();
            let outcome = std::thread::scope(|scope| {
                let handle = scope.spawn(|| {
                    let req = server.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
                    let body: serde_json::Value = req.json().unwrap();
                    assert!(body.get("max_output_tokens").is_none());
                    let mut sse = req.start_sse().unwrap();
                    sse.frame(
                        &json!({
                            "type": "response.output_item.added",
                            "sequence_number": 1,
                            "output_index": 0,
                            "item": {"type": "message", "id": "msg_1", "role": "assistant", "status": "in_progress", "content": []}
                        })
                        .to_string(),
                    )
                    .unwrap();
                    std::thread::sleep(Duration::from_millis(20));
                    sse.finish();
                });
                let outcome = client.keepalive_response_wire(
                    &wire,
                    "gpt-5",
                    true,
                    None,
                    &CancellationToken::new(),
                    &mut || false,
                );
                handle.join().unwrap();
                outcome
            });
            assert_eq!(
                outcome,
                KeepaliveOutcome::Refreshed {
                    usage: None,
                    early_stopped: true,
                }
            );
            assert!(
                !view.snapshot().unwrap().incomplete,
                "early-stopped keepalive without usage must not mark task cost incomplete"
            );
        }

        // 4. Error classification: 400 -> FatalFailure, 429 -> TransientFailure, settled -> Aborted.
        {
            let mut client = test_client_at(&base_url, 10, "fixture/primary");
            let request = CreateChatCompletionRequest {
                model: "fixture".into(),
                messages: vec![],
                stream: Some(true),
                ..Default::default()
            };
            for (status, expected) in [
                (StatusCode::BAD_REQUEST, KeepaliveOutcome::FatalFailure),
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    KeepaliveOutcome::TransientFailure,
                ),
            ] {
                let outcome = std::thread::scope(|scope| {
                    let handle = scope.spawn(|| {
                        let req = server
                            .recv_timeout(Duration::from_secs(5))
                            .unwrap()
                            .unwrap();
                        req.respond(
                            Response::builder()
                                .status(status)
                                .body(Body::from(r#"{"error":{"message":"bad"}}"#))
                                .unwrap(),
                        )
                        .unwrap();
                    });
                    let outcome = client.keepalive_completion(
                        &request,
                        None,
                        &CancellationToken::new(),
                        &mut || false,
                    );
                    handle.join().unwrap();
                    outcome
                });
                assert_eq!(outcome, expected);
            }

            let settled = AtomicBool::new(true);
            let outcome =
                client.keepalive_completion(&request, None, &CancellationToken::new(), &mut || {
                    settled.load(Ordering::Relaxed)
                });
            assert_eq!(outcome, KeepaliveOutcome::Aborted);
        }

        // 5. Copilot: prepare_auth with initiator="agent" sets x-initiator: agent even for user-ended prefix.
        {
            use async_openai::config::Config as _;
            let dir = tempfile::tempdir().unwrap();
            let store_path = dir.path().join("agent.db");
            let mut store = pp_config::auth::Store::default();
            let mut cred = pp_config::auth::Credential::api_key("ghu-token".into());
            cred.api_endpoint = Some("https://api.business.githubcopilot.com".into());
            store.credentials.insert(Provider::GithubCopilot, cred);
            store.save(&store_path).unwrap();

            let mut client = test_client_at(&base_url, 10, "github-copilot/gpt-5");
            client.auth = Some(pp_config::auth::Config {
                provider: Provider::GithubCopilot,
                path: store_path,
                generation: String::new(),
            });
            let request = CreateChatCompletionRequest {
                model: "gpt-5".into(),
                messages: vec![ChatCompletionRequestMessage::User(
                    ChatCompletionRequestUserMessage {
                        content: "user message".into(),
                        ..Default::default()
                    },
                )],
                max_completion_tokens: Some(1),
                stream: Some(true),
                ..Default::default()
            };
            let wire = auth::wire_request(&request, Some(Provider::GithubCopilot)).unwrap();
            let (raw_initiator, has_images) = auth::request_metadata(&wire);
            assert_eq!(raw_initiator, "user");
            client.ensure_ready().unwrap();
            client
                .prepare_auth(&CancellationToken::new(), "agent", has_images)
                .unwrap();
            assert_eq!(client.sdk_config.headers()["x-initiator"], "agent");
            assert_eq!(
                client.sdk_config.headers()["x-interaction-type"],
                "conversation-agent"
            );
        }
    }
}
