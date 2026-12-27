//! Shared retry loop, auth/wire preparation, accounting, and stats/event ordering for
//! `Chat Completions` and `Responses` requests.

use anyhow::Result;
use async_openai::{Client, config::OpenAIConfig};
use pp_config::auth::{Provider, http as auth};
use pp_core::cancellation::{CancellationToken, Cancelled};
use pp_core::context::TokenUsage;
use pp_core::events::AgentEvent;
use serde::Serialize;
use std::time::Instant;
use tokio::runtime::Runtime;

use super::retry::{ModelFailure, RequestAttempts, model_request_failed};
use super::{OpenAiClient, elapsed_millis};

pub(super) struct ProtocolMeta {
    pub(super) api_label: &'static str,
    pub(super) stats_protocol: &'static str,
    #[cfg(debug_assertions)]
    pub(super) consume_mock_script: bool,
}

pub(super) struct AttemptContext<'a, 'w, Req> {
    pub(super) client: &'a Client<OpenAIConfig>,
    pub(super) runtime: &'a Runtime,
    pub(super) wire: &'a auth::WireRequest<'w, Req>,
    pub(super) record: bool,
    pub(super) task_accounting: bool,
    pub(super) socket: Option<crate::websocket::Attempt<'a>>,
    #[cfg(debug_assertions)]
    pub(super) mock_script: Option<std::sync::Arc<serde_json::Value>>,
}

pub(super) struct AttemptOutcome<Turn> {
    pub(super) result: Result<Turn>,
    pub(super) attempted: bool,
    pub(super) stream_opened: bool,
    pub(super) local_failure: bool,
    pub(super) snapshot: serde_json::Value,
    pub(super) stop_reason: Option<String>,
    pub(super) reported_usage: Option<TokenUsage>,
    pub(super) failure_context: pp_core::logging::FailureContext,
}

pub(super) struct RequestSpec<'a, 'l, 'r, Req> {
    pub(super) meta: ProtocolMeta,
    pub(super) request: &'a Req,
    pub(super) model_name: &'a str,
    pub(super) cancellation: &'a CancellationToken,
    pub(super) summary: bool,
    pub(super) max_attempts: Option<u32>,
    pub(super) agent: Option<crate::transport::AgentInput<'l, 'r>>,
}

pub(super) struct RequestCallbacks<'a> {
    pub(super) on_request_sent: &'a mut dyn FnMut() -> Result<()>,
    pub(super) emit: &'a mut dyn FnMut(AgentEvent),
    pub(super) precheck: &'a mut dyn FnMut(u32) -> Result<()>,
}

struct ProtocolDriver<Prepare, Stream, Finalize, Usage> {
    prepare_wire: Prepare,
    run_stream: Stream,
    finalize_turn: Finalize,
    turn_usage: Usage,
}

struct AttemptSpec<'a, Req> {
    meta: &'a ProtocolMeta,
    request: &'a Req,
    model_name: &'a str,
    cancellation: &'a CancellationToken,
}

struct AttemptIO<'a> {
    on_request_sent: &'a mut dyn FnMut() -> Result<()>,
    emit: &'a mut dyn FnMut(AgentEvent),
}

impl OpenAiClient {
    pub(super) fn run_request_with<Req, Turn>(
        &mut self,
        spec: RequestSpec<'_, '_, '_, Req>,
        callbacks: RequestCallbacks<'_>,
        prepare_wire: impl FnMut(&Self, &mut auth::WireRequest<'_, Req>, Option<Provider>) -> Result<()>,
        run_stream: impl FnMut(
            AttemptContext<'_, '_, Req>,
            &mut dyn FnMut() -> Result<()>,
            &mut dyn FnMut(AgentEvent),
        ) -> AttemptOutcome<Turn>,
        finalize_turn: impl FnMut(&mut Self, &Result<Turn>, bool) -> Result<()>,
        turn_usage: impl Fn(&Turn) -> Option<TokenUsage>,
    ) -> Result<Turn>
    where
        Req: Serialize,
    {
        let RequestCallbacks {
            on_request_sent,
            emit,
            precheck,
        } = callbacks;
        let mut driver = ProtocolDriver {
            prepare_wire,
            run_stream,
            finalize_turn,
            turn_usage,
        };
        let RequestSpec {
            meta,
            request,
            model_name,
            cancellation,
            summary,
            max_attempts,
            mut agent,
        } = spec;
        let mut attempts = match max_attempts {
            Some(limit) => RequestAttempts::with_max_attempts(self.rate_limit_retry_budget, limit),
            None => RequestAttempts::new(self.rate_limit_retry_budget),
        };
        attempts.summary = summary;
        let mut sent = false;
        let mut once_sent = || {
            if sent {
                return Ok(());
            }
            (on_request_sent)()?;
            sent = true;
            Ok(())
        };
        let mut prepared_wire: Option<(auth::WireRequest<'_, Req>, &'static str, bool)> = None;
        loop {
            if cancellation.is_cancelled() && attempts.attempt > 0 {
                self.finish_backoff(&mut attempts, model_name, meta.stats_protocol, emit);
                return Err(Cancelled.into());
            }
            attempts.attempt += 1;
            if attempts.attempt > 1 && !attempts.pending_open {
                emit(AgentEvent::AssistantStarted);
            }
            let attempt_spec = AttemptSpec {
                meta: &meta,
                request,
                model_name,
                cancellation,
            };
            let outcome = match precheck(attempts.attempt) {
                Ok(()) => self.run_attempt(
                    &attempt_spec,
                    &mut prepared_wire,
                    agent.as_mut(),
                    AttemptIO {
                        on_request_sent: &mut once_sent,
                        emit,
                    },
                    &mut attempts,
                    &mut driver,
                ),
                Err(error) => Err(error),
            };
            if agent.is_some() && outcome.is_err() {
                self.socket.reset("request_failed");
                prepared_wire = None;
                attempts.prompt_tokens = None;
            }
            if let Err(error) = &outcome
                && model_request_failed(error)
                && attempts.partial
            {
                emit(AgentEvent::ModelAttemptFailed {
                    attempt: attempts.attempt,
                    model: model_name.to_owned(),
                    error: error.to_string(),
                });
            }
            let Some(delay) = attempts.delay.take() else {
                if attempts.pending_open {
                    self.finish_pending_open(
                        &mut attempts,
                        model_name,
                        meta.stats_protocol,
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
            attempts.emit_retry(&outcome, delay, emit);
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
                self.finish_backoff(&mut attempts, model_name, meta.stats_protocol, emit);
                return Err(Cancelled.into());
            }
        }
    }

    fn run_attempt<'a, Req, Turn, Prepare, Stream, Finalize, Usage>(
        &mut self,
        spec: &AttemptSpec<'a, Req>,
        prepared_wire: &mut Option<(auth::WireRequest<'a, Req>, &'static str, bool)>,
        agent: Option<&mut crate::transport::AgentInput<'_, '_>>,
        io: AttemptIO<'_>,
        attempts: &mut RequestAttempts,
        driver: &mut ProtocolDriver<Prepare, Stream, Finalize, Usage>,
    ) -> Result<Turn>
    where
        Req: Serialize,
        Prepare: FnMut(&Self, &mut auth::WireRequest<'_, Req>, Option<Provider>) -> Result<()>,
        Stream: FnMut(
            AttemptContext<'_, '_, Req>,
            &mut dyn FnMut() -> Result<()>,
            &mut dyn FnMut(AgentEvent),
        ) -> AttemptOutcome<Turn>,
        Finalize: FnMut(&mut Self, &Result<Turn>, bool) -> Result<()>,
        Usage: Fn(&Turn) -> Option<TokenUsage>,
    {
        let AttemptIO {
            on_request_sent,
            emit,
        } = io;
        let &AttemptSpec {
            meta,
            request,
            model_name,
            cancellation,
        } = spec;
        self.ensure_ready()?;
        let provider = self.auth.as_ref().map(|auth| auth.provider);
        #[cfg(debug_assertions)]
        let mock_script = if meta.consume_mock_script {
            self.take_mock_script()?
        } else {
            None
        };
        let mut socket = None;
        let mut incremental = false;
        if let Some(input) = agent {
            let websocket = self.transport.websocket
                && self.socket.enabled()
                && matches!(input.items, crate::transport::Items::Responses(_));
            let limit = self.transport.max_request_bytes.map(|n| n.get());
            let mut start = if websocket {
                self.socket.start(input.layout)?
            } else {
                0
            };
            let mut build = |client: &Self, start, cutoff| -> Result<auth::WireRequest<'a, Req>> {
                let mut wire = auth::WireRequest::Adapted(input.body(start, provider, cutoff)?);
                (driver.prepare_wire)(client, &mut wire, provider)?;
                if websocket && let auth::WireRequest::Adapted(body) = &mut wire {
                    client.socket.envelope(body, start);
                }
                Ok(wire)
            };
            let (wire, initiator, images) = loop {
                let old = *input.layout.omitted_through;
                let measure = start == 0
                    && limit.is_some()
                    && input
                        .layout
                        .images
                        .iter()
                        .any(|g| g.exchange > old && g.exchange <= input.layout.removable);
                let mut wire = build(
                    self,
                    start,
                    if measure { input.layout.removable } else { old },
                )?;
                let mut cutoff = old;
                if measure
                    && let Some(limit) = limit
                    && let auth::WireRequest::Adapted(body) = &wire
                {
                    match input.select_cutoff(body, limit) {
                        Ok(selected) => cutoff = selected,
                        Err(error) => {
                            on_request_sent()?;
                            return Err(error);
                        }
                    }
                    if input
                        .layout
                        .images
                        .iter()
                        .any(|g| g.exchange > cutoff && g.exchange <= input.layout.removable)
                    {
                        wire = build(self, start, cutoff)?;
                    }
                }
                let (initiator, images) = auth::request_metadata(&wire);
                self.prepare_auth(cancellation, initiator, images)?;
                // Rotation and request-specific headers can retire an active connection.
                if start != 0 && self.socket.start(input.layout)? == 0 {
                    start = 0;
                    continue;
                }
                let auth::WireRequest::Adapted(body) = &wire else {
                    unreachable!()
                };
                let bytes = crate::transport::size(body)?;
                if let Some(limit) = limit
                    && bytes > limit
                {
                    on_request_sent()?;
                    return Err(crate::retry::payload_limit(limit));
                }
                *input.layout.omitted_through = cutoff;
                input.report(body, start, websocket, bytes);
                break (wire, initiator, images);
            };
            if websocket {
                incremental = start != 0;
                socket = Some(self.socket.attempt(
                    input.layout,
                    &self.sdk_config,
                    self.request_timeout,
                )?);
            }
            *prepared_wire = Some((wire, initiator, images));
        } else {
            if prepared_wire.is_none() {
                let mut wire = auth::wire_request(request, provider)?;
                (driver.prepare_wire)(self, &mut wire, provider)?;
                let (initiator, has_images) = auth::request_metadata(&wire);
                *prepared_wire = Some((wire, initiator, has_images));
            }
            let (_, initiator, has_images) = prepared_wire.as_ref().expect("just inserted");
            self.prepare_auth(cancellation, initiator, *has_images)?;
        }
        let (wire, _, _) = prepared_wire.as_ref().expect("prepared request");
        let new_request = attempts.attempt == 1 || !attempts.pending_open;
        let had_pending = attempts.pending_open;
        if new_request {
            attempts.started = Instant::now();
            attempts.accounting_id = pp_config::task_status::request_id();
            attempts.accounting_rate = self
                .task_accounting
                .as_ref()
                .and_then(|ledger| ledger.rate(&self.model_reference, model_name));
        }
        let started_at = attempts.started;
        let record = !cancellation.is_cancelled() && self.stats_context.is_some();
        let mut observation = pp_stats::Observation::new();
        let mut partial = false;
        if new_request {
            emit(AgentEvent::ModelRequestStarted);
        }
        // Live cost during generation: request body ÷3 estimates input, received output bytes ÷3 estimate output.
        // Settled amounts still follow server usage; the estimate exists only before settling.
        let accounting = self.task_accounting.clone();
        let accounting_id = attempts.accounting_id;
        let accounting_rate = attempts.accounting_rate;
        let prompt_tokens = if accounting_rate.is_some() {
            if attempts.prompt_tokens.is_none() {
                attempts.prompt_tokens = if incremental {
                    pp_core::context::estimate_tokens(request).ok()
                } else {
                    pp_core::context::estimate_tokens(&wire).ok()
                };
            }
            attempts.prompt_tokens
        } else {
            None
        };
        let mut progress = |event: AgentEvent| {
            if matches!(
                &event,
                AgentEvent::AssistantDelta { text, .. }
                    | AgentEvent::ThinkingDelta { text }
                    | AgentEvent::ReasoningSummaryDelta { text }
                    if !text.is_empty()
            ) {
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
        let outcome = (driver.run_stream)(
            AttemptContext {
                client,
                runtime,
                wire,
                record,
                task_accounting: self.task_accounting.is_some(),
                socket,
                #[cfg(debug_assertions)]
                mock_script,
            },
            on_request_sent,
            &mut progress,
        );
        let AttemptOutcome {
            result,
            attempted,
            stream_opened,
            local_failure,
            snapshot,
            stop_reason,
            reported_usage,
            failure_context,
        } = outcome;

        let check = (driver.finalize_turn)(self, &result, attempts.summary);
        let result = result.and_then(|turn| check.map(|()| turn));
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
                tracing::error!(
                    event = "model_response_error",
                    pid = std::process::id(),
                    detail = %pp_core::logging::diagnostic_text(&format!("{error:#}"))
                );
                ModelFailure {
                    message,
                    retry_reason: Some(pp_core::events::RequestRetryReason::ModelError),
                    retry_after: None,
                    context_overflow,
                    resync: false,
                }
                .into()
            }
        });
        attempts.partial = partial;
        attempts.finish(&result);
        let elapsed_ms = elapsed_millis(started_at);
        failure_context.log(meta.api_label, &self.model_reference, &result, elapsed_ms);
        if had_pending && !attempted && attempts.delay.is_none() {
            self.finish_pending_open(
                attempts,
                model_name,
                meta.stats_protocol,
                result.as_ref().err(),
                emit,
            );
            return result;
        }
        let save_attempt = stream_opened || attempts.delay.is_none();
        attempts.pending_open = (attempted || had_pending) && !save_attempt;
        // Pure connect failures merge into one group; failures after the stream opened count separately.
        // Cancellation before sending is not counted. The count is written before stats.
        if attempted && save_attempt {
            self.record_model_usage();
        }
        let accounting_usage = result
            .as_ref()
            .ok()
            .and_then(&driver.turn_usage)
            .or(reported_usage);
        if attempted && save_attempt {
            self.settle_task_request(attempts.accounting_id, accounting_rate, accounting_usage);
        }
        if record {
            if attempted
                && attempts.request_context.is_none()
                && let Some(context) = &self.stats_context
            {
                attempts.request_context = if incremental {
                    context.capture(request)
                } else {
                    context.capture(&wire)
                };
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
                        model_name,
                        meta.stats_protocol,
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
        // Every outcome, including cancellation and callback failures, closes the
        // request exactly once with the authoritative usage when there is one.
        if save_attempt {
            emit(AgentEvent::ModelRequestFinished {
                elapsed_ms,
                usage: result.as_ref().ok().and_then(&driver.turn_usage),
                success: result.is_ok(),
            });
        }
        result
    }
}
