//! Single-request, streaming collection and retry loop for the Responses protocol.

use anyhow::{Result, bail, ensure};
use async_openai::types::responses::{CreateResponse, OutputItem, Status};
use futures_util::StreamExt;
use std::time::Instant;

use pp_core::cancellation::CancellationToken;
use pp_core::cancellation::Cancelled;
use pp_core::context::TokenUsage;
use pp_core::events::AgentEvent;

use super::retry::{ModelFailure, RequestAttempts, model_request_failed, provider_failure};
use super::streaming::{ResponseEvent, ResponsesStream};
use super::{EMPTY_SUMMARY, OpenAiClient, ResponseTurn, elapsed_duration, elapsed_millis};
use pp_config::auth::http as auth;

/// Borrow the raw wire request into the initial mock script instead of copying a second JSON tree.
#[cfg(debug_assertions)]
#[derive(serde::Serialize)]
struct MockWire<'a, W> {
    #[serde(flatten)]
    wire: &'a W,
    mock_script: &'a serde_json::Value,
}

impl OpenAiClient {
    pub fn respond(
        &mut self,
        request: &CreateResponse,
        cancellation: &CancellationToken,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<ResponseTurn> {
        self.respond_request(request, cancellation, on_request_sent, emit, false)
    }

    pub fn respond_summary(
        &mut self,
        request: &CreateResponse,
        cancellation: &CancellationToken,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<ResponseTurn> {
        self.respond_request(request, cancellation, on_request_sent, emit, true)
    }

    fn respond_request(
        &mut self,
        request: &CreateResponse,
        cancellation: &CancellationToken,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
        summary: bool,
    ) -> Result<ResponseTurn> {
        self.respond_request_with(
            request,
            cancellation,
            on_request_sent,
            emit,
            summary,
            &mut |_| Ok(()),
        )
    }

    pub(crate) fn respond_request_with(
        &mut self,
        request: &CreateResponse,
        cancellation: &CancellationToken,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
        summary: bool,
        precheck: &mut dyn FnMut(u32) -> Result<()>,
    ) -> Result<ResponseTurn> {
        let mut attempts = RequestAttempts::new(self.rate_limit_retry_budget);
        attempts.summary = summary;
        let mut sent = false;
        let mut once_sent = || {
            if sent {
                return Ok(());
            }
            on_request_sent()?;
            sent = true;
            Ok(())
        };
        let mut prepared_wire: Option<(auth::WireRequest<'_, CreateResponse>, &'static str, bool)> =
            None;
        loop {
            if cancellation.is_cancelled() && attempts.attempt > 0 {
                self.finish_backoff(
                    &mut attempts,
                    request.model.as_deref().unwrap_or_default(),
                    "responses",
                    emit,
                );
                return Err(Cancelled.into());
            }
            attempts.attempt += 1;
            if attempts.attempt > 1 && !attempts.pending_open {
                emit(AgentEvent::AssistantStarted);
            }
            let outcome = match precheck(attempts.attempt) {
                Ok(()) => self.respond_attempt(
                    request,
                    &mut prepared_wire,
                    cancellation,
                    &mut once_sent,
                    emit,
                    &mut attempts,
                ),
                Err(error) => Err(error),
            };
            if let Err(error) = &outcome
                && model_request_failed(error)
                && attempts.partial
            {
                emit(AgentEvent::ModelAttemptFailed {
                    attempt: attempts.attempt,
                    model: request.model.clone().unwrap_or_default(),
                    error: error.to_string(),
                });
            }
            let Some(delay) = attempts.delay.take() else {
                if attempts.pending_open {
                    self.finish_pending_open(
                        &mut attempts,
                        request.model.as_deref().unwrap_or_default(),
                        "responses",
                        outcome.as_ref().err(),
                        emit,
                    );
                }
                return outcome.map_err(|mut error| {
                    if attempts.attempt > 1
                        && let Some(failure) = error.downcast_mut::<ModelFailure>()
                    {
                        failure.message = format!(
                            "{} (gave up after {} retries and {}s of backoff)",
                            failure.message,
                            attempts.attempt - 1,
                            attempts.waited.as_secs()
                        );
                    }
                    error
                });
            };
            let reason = outcome
                .as_ref()
                .err()
                .and_then(|e| e.downcast_ref::<ModelFailure>())
                .and_then(|failure| failure.retry_reason)
                .expect("retry requires a retry reason");
            tracing::warn!(event = "ai_request_retry", pid = std::process::id(), attempt = attempts.attempt, wait_ms = elapsed_duration(delay), reason = %reason);
            emit(AgentEvent::RequestRetrying {
                reason,
                attempt: attempts.attempt,
                wait_ms: elapsed_duration(delay),
            });
            attempts.waited += delay;
            let waited = self
                .runtime
                .as_ref()
                .expect("request initialized the runtime")
                .block_on(async {
                    cancellation
                        .run_until_cancelled(tokio::time::sleep(delay))
                        .await
                        .ok_or(Cancelled)
                });
            if waited.is_err() {
                self.finish_backoff(
                    &mut attempts,
                    request.model.as_deref().unwrap_or_default(),
                    "responses",
                    emit,
                );
                return Err(Cancelled.into());
            }
        }
    }

    fn respond_attempt<'a>(
        &mut self,
        request: &'a CreateResponse,
        prepared_wire: &mut Option<(auth::WireRequest<'a, CreateResponse>, &'static str, bool)>,
        cancellation: &CancellationToken,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
        attempts: &mut RequestAttempts,
    ) -> Result<ResponseTurn> {
        self.ensure_ready()?;
        if prepared_wire.is_none() {
            let wire = auth::wire_request(request, self.auth.as_ref().map(|auth| auth.provider))?;
            let (initiator, has_images) = auth::request_metadata(&wire);
            *prepared_wire = Some((wire, initiator, has_images));
        }
        let (wire, initiator, has_images) = {
            let (wire, initiator, has_images) = prepared_wire.as_ref().expect("just inserted");
            (wire, *initiator, *has_images)
        };
        self.prepare_auth(cancellation, initiator, has_images)?;
        // pending is consumed once; the first request carries the script and later native-tool continuation turns and retries attach none.
        #[cfg(debug_assertions)]
        let mock_script = self.take_mock_script()?;
        let new_request = attempts.attempt == 1 || !attempts.pending_open;
        let had_pending = attempts.pending_open;
        if new_request {
            attempts.started = Instant::now();
            attempts.accounting_id = pp_config::task_status::request_id();
            attempts.accounting_rate = self.task_accounting.as_ref().and_then(|ledger| {
                ledger.rate(
                    &self.model_reference,
                    request.model.as_deref().unwrap_or_default(),
                )
            });
        }
        let started_at = attempts.started;
        let record = !cancellation.is_cancelled() && self.stats_context.is_some();
        let mut observation = pp_stats::Observation::new();
        let mut partial = false;
        if new_request {
            emit(AgentEvent::ModelRequestStarted);
        }
        // Same as Chat Completions: the estimate only drives the live cost display during generation.
        let accounting = self.task_accounting.clone();
        let accounting_id = attempts.accounting_id;
        let accounting_rate = attempts.accounting_rate;
        let prompt_tokens = if accounting_rate.is_some() {
            if attempts.prompt_tokens.is_none() {
                attempts.prompt_tokens = pp_core::context::estimate_tokens(&wire).ok();
            }
            attempts.prompt_tokens
        } else {
            None
        };
        let mut progress = |event: AgentEvent| {
            if matches!(&event, AgentEvent::AssistantDelta { text, .. } | AgentEvent::ThinkingDelta { text } | AgentEvent::ReasoningSummaryDelta { text } if !text.is_empty())
            {
                partial = true;
            }
            if let (Some(ledger), Some(prompt_tokens)) = (&accounting, prompt_tokens)
                && let AgentEvent::ModelOutputProgress { output_bytes } = &event
            {
                ledger.progress(
                    accounting_id,
                    accounting_rate,
                    prompt_tokens,
                    output_bytes.div_ceil(3),
                );
            }
            if record {
                observation.event(&event, started_at);
            }
            emit(event);
        };
        let client = self
            .client
            .as_ref()
            .expect("ensure_ready initializes client");
        let runtime = self
            .runtime
            .as_ref()
            .expect("ensure_ready leaves a runtime in place");
        let mut snapshot = serde_json::Value::Null;
        let mut stop_reason = None;
        let mut reported_usage = None;
        let mut failure_context = pp_core::logging::FailureContext::default();
        let mut attempted = false;
        let mut stream_opened = false;
        let mut local_failure = false;
        let result: Result<ResponseTurn> = runtime.block_on(async {
            let responses = client.responses();
            let opened = cancellation
                .run_until_cancelled(async {
                    attempted = true;
                    #[cfg(debug_assertions)]
                    if let Some(script) = &mock_script {
                        let body = MockWire {
                            wire,
                            mock_script: script.as_ref(),
                        };
                        return responses.create_stream_byot::<_, ResponseEvent>(body).await;
                    }
                    responses.create_stream_byot::<_, ResponseEvent>(wire).await
                })
                .await;
            if let Err(error) = on_request_sent() {
                local_failure = true;
                return Err(error);
            }
            let opened = match opened {
                Some(opened) => opened,
                None => return Err(Cancelled.into()),
            };
            let mut stream = opened.map_err(|error| provider_failure(error, "Responses"))?;
            stream_opened = true;
            let mut output = ResponsesStream::default();
            loop {
                match cancellation.run_until_cancelled(stream.next()).await {
                    None => return Err(Cancelled.into()),
                    Some(None) => {
                        bail!("Responses protocol: stream ended before response.completed")
                    }
                    Some(Some(event)) => {
                        let ResponseEvent(event, written, raw) =
                            event.map_err(|error| provider_failure(error, "Responses"))?;
                        // Wire text ownership goes straight to the failure context with no extra clone.
                        failure_context.push(raw);
                        if record || self.task_accounting.is_some() {
                            use async_openai::types::responses::ResponseStreamEvent;
                            let response = match &event {
                                ResponseStreamEvent::ResponseCompleted(done) => {
                                    Some(&done.response)
                                }
                                ResponseStreamEvent::ResponseFailed(failed) => {
                                    Some(&failed.response)
                                }
                                ResponseStreamEvent::ResponseIncomplete(incomplete) => {
                                    Some(&incomplete.response)
                                }
                                _ => None,
                            };
                            if let Some(response) = response {
                                reported_usage = response.usage.as_ref().map(|usage| TokenUsage {
                                    input_tokens: u64::from(usage.input_tokens),
                                    output_tokens: u64::from(usage.output_tokens),
                                    cache_write_tokens: written,
                                    cached_tokens: Some(u64::from(
                                        usage.input_tokens_details.cached_tokens,
                                    )),
                                    reasoning_tokens: Some(u64::from(
                                        usage.output_tokens_details.reasoning_tokens,
                                    )),
                                });
                                if record {
                                    snapshot =
                                        serde_json::to_value(&response.output).unwrap_or_default();
                                    stop_reason =
                                        Some(
                                            if response.status != Status::Completed {
                                                response
                                                    .incomplete_details
                                                    .as_ref()
                                                    .map_or("failed", |d| d.reason.as_str())
                                            } else if response.output.iter().any(|item| {
                                                matches!(item, OutputItem::FunctionCall(_))
                                            }) {
                                                "tool_calls"
                                            } else {
                                                "stop"
                                            }
                                            .to_owned(),
                                        );
                                }
                            }
                        }
                        if let Some(mut turn) = output.push(event, &mut progress)? {
                            if let Some(usage) = &mut turn.usage {
                                usage.cache_write_tokens = written;
                            }
                            // response.completed is authoritative; do not wait for HTTP EOF.
                            return Ok(turn);
                        }
                    }
                }
            }
        });
        let result = result.and_then(|turn| {
            if attempts.summary {
                ensure!(
                    !turn.refusal && !turn.has_calls && !turn.text.trim().is_empty(),
                    "{EMPTY_SUMMARY}"
                );
            }
            Ok(turn)
        });
        let result = result.map_err(|error| {
            if local_failure
                || error.is::<Cancelled>()
                || model_request_failed(&error)
                || !attempted
            {
                error
            } else {
                let message = error.to_string();
                let context_overflow = crate::retry::text_indicates_context_overflow(&message);
                tracing::error!(event = "model_response_error", pid = std::process::id(), detail = %pp_core::logging::diagnostic_text(&format!("{error:#}")));
                ModelFailure { message, retry_reason: Some(pp_core::events::RequestRetryReason::ModelError), retry_after: None, context_overflow }.into()
            }
        });
        attempts.partial = partial;
        attempts.finish(&result);
        let elapsed_ms = elapsed_millis(started_at);
        failure_context.log("Responses", &self.model_reference, &result, elapsed_ms);
        if had_pending && !attempted && attempts.delay.is_none() {
            self.finish_pending_open(
                attempts,
                request.model.as_deref().unwrap_or_default(),
                "responses",
                result.as_ref().err(),
                emit,
            );
            return result;
        }
        let save_attempt = stream_opened || attempts.delay.is_none();
        attempts.pending_open = (attempted || had_pending) && !save_attempt;
        // Same logical-request-level count boundary as complete; it must run before stats persistence.
        if attempted && save_attempt {
            self.record_model_usage();
        }
        let accounting_usage = result
            .as_ref()
            .ok()
            .and_then(|turn| turn.usage)
            .or(reported_usage);
        if attempted && save_attempt {
            self.settle_task_request(attempts.accounting_id, accounting_rate, accounting_usage);
        }
        if record {
            if attempted
                && attempts.request_context.is_none()
                && let Some(context) = &self.stats_context
            {
                attempts.request_context = context.capture(&wire);
            }
            observation.usage = accounting_usage;
            observation.stop_reason = stop_reason;
            observation.output = snapshot;
            if let Some(context) = &self.stats_context {
                if attempted {
                    observation.request_context = attempts.request_context.take();
                }
                if save_attempt {
                    attempts.pending = None;
                    self.stats_key = pp_stats::save(
                        context,
                        request.model.as_deref().unwrap_or_default(),
                        "responses",
                        observation,
                        started_at,
                        &result,
                    );
                } else {
                    attempts.request_context = observation.request_context.take();
                    attempts.pending = Some(observation);
                }
            }
        }
        // The stream may still be open on the wire (or already cancelled); the
        // finish event reports this request, not HTTP EOF.
        if save_attempt {
            emit(AgentEvent::ModelRequestFinished {
                elapsed_ms,
                usage: result.as_ref().ok().and_then(|turn| turn.usage),
                success: result.is_ok(),
            });
        }
        result
    }
}
