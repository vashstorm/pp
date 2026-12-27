//! Single-request, streaming collection and retry loop for the Responses protocol.

use anyhow::{Result, bail, ensure};
use async_openai::types::responses::{CreateResponse, OutputItem, Status};
use futures_util::StreamExt;

use pp_core::cancellation::{CancellationToken, Cancelled};
use pp_core::events::AgentEvent;

use super::driver::{AttemptOutcome, ProtocolMeta};
use super::retry::provider_failure;
use super::streaming::{ResponseEvent, ResponsesStream};
use super::{EMPTY_SUMMARY, OpenAiClient, ResponseTurn};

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
        self.respond_request(request, cancellation, on_request_sent, emit, false, None)
    }

    pub fn respond_with_max_attempts(
        &mut self,
        request: &CreateResponse,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<ResponseTurn> {
        self.respond_request(
            request,
            cancellation,
            on_request_sent,
            emit,
            false,
            max_attempts,
        )
    }

    pub fn respond_summary(
        &mut self,
        request: &CreateResponse,
        cancellation: &CancellationToken,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<ResponseTurn> {
        self.respond_request(request, cancellation, on_request_sent, emit, true, None)
    }

    pub fn respond_summary_with_max_attempts(
        &mut self,
        request: &CreateResponse,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<ResponseTurn> {
        self.respond_request(
            request,
            cancellation,
            on_request_sent,
            emit,
            true,
            max_attempts,
        )
    }

    pub fn respond_agent(
        &mut self,
        request: &CreateResponse,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
        layout: Option<&mut crate::transport::Layout<'_>>,
    ) -> Result<ResponseTurn> {
        self.respond_request_with(
            request,
            cancellation,
            on_request_sent,
            emit,
            false,
            max_attempts,
            &mut |_| Ok(()),
            layout,
        )
    }

    fn respond_request(
        &mut self,
        request: &CreateResponse,
        cancellation: &CancellationToken,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
        summary: bool,
        max_attempts: Option<u32>,
    ) -> Result<ResponseTurn> {
        self.respond_request_with(
            request,
            cancellation,
            on_request_sent,
            emit,
            summary,
            max_attempts,
            &mut |_| Ok(()),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn respond_request_with(
        &mut self,
        request: &CreateResponse,
        cancellation: &CancellationToken,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
        summary: bool,
        max_attempts: Option<u32>,
        precheck: &mut dyn FnMut(u32) -> Result<()>,
        layout: Option<&mut crate::transport::Layout<'_>>,
    ) -> Result<ResponseTurn> {
        let model_name = request.model.as_deref().unwrap_or_default();
        self.run_request_with(
            crate::driver::RequestSpec {
                meta: ProtocolMeta {
                    api_label: "Responses",
                    stats_protocol: "responses",
                    #[cfg(debug_assertions)]
                    consume_mock_script: true,
                },
                request,
                model_name,
                cancellation,
                summary,
                max_attempts,
                agent: layout.and_then(|layout| match &request.input {
                    async_openai::types::responses::InputParam::Items(items) => {
                        Some(crate::transport::AgentInput {
                            layout,
                            items: crate::transport::Items::Responses(items),
                        })
                    }
                    _ => None,
                }),
            },
            crate::driver::RequestCallbacks {
                on_request_sent,
                emit,
                precheck,
            },
            |_, _, _| Ok(()),
            |mut ctx, once_sent, progress| {
                let mut snapshot = serde_json::Value::Null;
                let mut stop_reason = None;
                let mut reported_usage = None;
                let mut failure_context = pp_core::logging::FailureContext::default();
                let mut attempted = false;
                let mut stream_opened = false;
                let mut local_failure = false;
                let result: Result<ResponseTurn> = ctx.runtime.block_on(async {
                    let mut stream = if let Some(socket) = ctx.socket.as_mut() {
                        attempted = true;
                        let opened = cancellation
                            .run_until_cancelled(socket.send(ctx.wire))
                            .await;
                        if let Err(error) = once_sent() {
                            local_failure = true;
                            return Err(error);
                        }
                        opened.ok_or(Cancelled)??;
                        None
                    } else {
                        let responses = ctx.client.responses();
                        let opened = cancellation
                            .run_until_cancelled(async {
                                attempted = true;
                                #[cfg(debug_assertions)]
                                if let Some(script) = &ctx.mock_script {
                                    let body = MockWire {
                                        wire: ctx.wire,
                                        mock_script: script.as_ref(),
                                    };
                                    return responses
                                        .create_stream_byot::<_, ResponseEvent>(body)
                                        .await;
                                }
                                responses
                                    .create_stream_byot::<_, ResponseEvent>(ctx.wire)
                                    .await
                            })
                            .await;
                        if let Err(error) = once_sent() {
                            local_failure = true;
                            return Err(error);
                        }
                        let opened = match opened {
                            Some(opened) => opened,
                            None => return Err(Cancelled.into()),
                        };
                        Some(opened.map_err(|error| provider_failure(error, "Responses"))?)
                    };
                    stream_opened = true;
                    let mut output = ResponsesStream::default();
                    loop {
                        let next = async {
                            if let Some(socket) = ctx.socket.as_mut() {
                                Some(socket.next().await)
                            } else {
                                stream
                                    .as_mut()
                                    .expect("HTTP stream")
                                    .next()
                                    .await
                                    .map(|event| {
                                        event.map_err(|error| provider_failure(error, "Responses"))
                                    })
                            }
                        };
                        match cancellation.run_until_cancelled(next).await {
                            None => return Err(Cancelled.into()),
                            Some(None) => {
                                bail!("Responses protocol: stream ended before response.completed")
                            }
                            Some(Some(event)) => {
                                let ResponseEvent(event, usage, raw) = event?;
                                // Wire text ownership goes straight to the failure context with no extra clone.
                                failure_context.push(raw);
                                if ctx.record || ctx.task_accounting {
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
                                        reported_usage = usage;
                                        if ctx.record {
                                            snapshot = serde_json::to_value(&response.output)
                                                .unwrap_or_default();
                                            stop_reason = Some(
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
                                if let Some(mut turn) = output.push(event, progress)? {
                                    if ctx.record
                                        && turn.has_calls
                                        && stop_reason.as_deref() != Some("tool_calls")
                                    {
                                        snapshot =
                                            serde_json::to_value(&turn.output).unwrap_or_default();
                                        stop_reason = Some("tool_calls".to_owned());
                                    }
                                    turn.usage = usage;
                                    // response.completed is authoritative; do not wait for HTTP EOF.
                                    return Ok(turn);
                                }
                            }
                        }
                    }
                });
                AttemptOutcome {
                    result,
                    attempted,
                    stream_opened,
                    local_failure,
                    snapshot,
                    stop_reason,
                    reported_usage,
                    failure_context,
                }
            },
            |_, result, is_summary| {
                if let Ok(turn) = result
                    && is_summary
                {
                    ensure!(
                        !turn.refusal && !turn.has_calls && !turn.text.trim().is_empty(),
                        "{EMPTY_SUMMARY}"
                    );
                }
                Ok(())
            },
            |turn| turn.usage,
        )
    }
}
