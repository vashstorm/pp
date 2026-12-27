//! Single-request, streaming collection and retry loop for the Chat Completions protocol.

use anyhow::{Result, ensure};
use async_openai::types::chat::CreateChatCompletionRequest;
use futures_util::StreamExt;

use pp_core::cancellation::{CancellationToken, Cancelled};
use pp_core::context::TokenUsage;
use pp_core::events::AgentEvent;

use super::driver::{AttemptOutcome, ProtocolMeta};
use super::parse::into_completion_turn;
use super::retry::provider_failure;
use super::streaming::{ChatChunk, ChatEvent, ChatStream};
use super::{CompletionTurn, EMPTY_SUMMARY, OpenAiClient};
use pp_config::auth::http as auth;

impl OpenAiClient {
    pub fn complete(
        &mut self,
        request: &CreateChatCompletionRequest,
        cancellation: &CancellationToken,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<CompletionTurn> {
        self.complete_request(request, cancellation, on_request_sent, emit, false, None)
    }

    pub fn complete_with_max_attempts(
        &mut self,
        request: &CreateChatCompletionRequest,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<CompletionTurn> {
        self.complete_request(
            request,
            cancellation,
            on_request_sent,
            emit,
            false,
            max_attempts,
        )
    }

    pub fn complete_summary(
        &mut self,
        request: &CreateChatCompletionRequest,
        cancellation: &CancellationToken,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<CompletionTurn> {
        self.complete_request(request, cancellation, on_request_sent, emit, true, None)
    }

    pub fn complete_summary_with_max_attempts(
        &mut self,
        request: &CreateChatCompletionRequest,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<CompletionTurn> {
        self.complete_request(
            request,
            cancellation,
            on_request_sent,
            emit,
            true,
            max_attempts,
        )
    }

    pub fn complete_agent(
        &mut self,
        request: &CreateChatCompletionRequest,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
        layout: Option<&mut crate::transport::Layout<'_>>,
    ) -> Result<CompletionTurn> {
        self.complete_request_with(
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

    fn complete_request(
        &mut self,
        request: &CreateChatCompletionRequest,
        cancellation: &CancellationToken,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
        summary: bool,
        max_attempts: Option<u32>,
    ) -> Result<CompletionTurn> {
        self.complete_request_with(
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
    pub(crate) fn complete_request_with(
        &mut self,
        request: &CreateChatCompletionRequest,
        cancellation: &CancellationToken,
        on_request_sent: &mut dyn FnMut() -> Result<()>,
        emit: &mut dyn FnMut(AgentEvent),
        summary: bool,
        max_attempts: Option<u32>,
        precheck: &mut dyn FnMut(u32) -> Result<()>,
        layout: Option<&mut crate::transport::Layout<'_>>,
    ) -> Result<CompletionTurn> {
        self.run_request_with(
            crate::driver::RequestSpec {
                meta: ProtocolMeta {
                    api_label: "Chat Completions",
                    stats_protocol: "chat-completions",
                    #[cfg(debug_assertions)]
                    consume_mock_script: false,
                },
                request,
                model_name: &request.model,
                cancellation,
                summary,
                max_attempts,
                agent: layout.map(|layout| crate::transport::AgentInput {
                    layout,
                    items: crate::transport::Items::Chat(&request.messages),
                }),
            },
            crate::driver::RequestCallbacks {
                on_request_sent,
                emit,
                precheck,
            },
            |client_self, wire, provider| {
                inject_completion_reasoning(wire, &client_self.completion_reasoning, provider)
            },
            |ctx, once_sent, progress| {
                let mut output = ChatStream::default();
                let mut failure_context = pp_core::logging::FailureContext::default();
                let mut snapshot = serde_json::Value::Null;
                let mut attempted = false;
                let mut stream_opened = false;
                let mut local_failure = false;
                let result: Result<CompletionTurn> = ctx.runtime.block_on(async {
                    // The BYOT future borrows its resource; bind it so retries can
                    // create further futures from the same borrow.
                    let chat = ctx.client.chat();
                    // BYOT serializes a borrowed request before returning the stream.
                    let opened = cancellation
                        .run_until_cancelled(async {
                            attempted = true;
                            chat.create_stream_byot::<_, ChatEvent>(ctx.wire).await
                        })
                        .await;
                    // Persist the accepted request exactly once, before judging the
                    // opening outcome; a callback failure takes precedence.
                    if let Err(error) = once_sent() {
                        local_failure = true;
                        return Err(error);
                    }
                    let opened = match opened {
                        Some(opened) => opened,
                        None => return Err(Cancelled.into()),
                    };
                    let mut stream =
                        opened.map_err(|error| provider_failure(error, "Chat Completions"))?;
                    stream_opened = true;
                    loop {
                        match cancellation.run_until_cancelled(stream.next()).await {
                            None => return Err(Cancelled.into()),
                            Some(None) => break,
                            Some(Some(chunk)) => {
                                let chunk = chunk
                                    .map_err(|error| provider_failure(error, "Chat Completions"))?;
                                // The deserialization boundary already kept the raw wire text; hand the failure context
                                // over directly instead of serializing every chunk to JSON a second time.
                                failure_context.push(chunk.raw);
                                output.push(ChatChunk::decode(chunk.value)?, progress)?;
                            }
                        }
                    }
                    output.recover_dsml_calls();
                    if ctx.record || ctx.task_accounting {
                        snapshot = output.stats_snapshot();
                    }
                    let written = output.cache_write_tokens;
                    let reasoning_content = output.take_reasoning_content();
                    let mut turn = into_completion_turn(std::mem::take(&mut output).finish()?)?;
                    turn.reasoning_content = reasoning_content;
                    if let Some(usage) = &mut turn.usage {
                        usage.cache_write_tokens = written;
                    }
                    Ok(turn)
                });
                if snapshot.is_null() && (ctx.record || ctx.task_accounting) {
                    snapshot = output.stats_snapshot();
                }
                let stop_reason = snapshot["finish_reason"].as_str().map(str::to_owned);
                let reported_usage = {
                    let usage = &snapshot["usage"];
                    usage["prompt_tokens"].as_u64().and_then(|input_tokens| {
                        Some(TokenUsage {
                            input_tokens,
                            output_tokens: usage["completion_tokens"].as_u64()?,
                            cached_tokens: usage["prompt_tokens_details"]["cached_tokens"].as_u64(),
                            cache_write_tokens:
                                usage["prompt_tokens_details"]["cache_write_tokens"].as_u64(),
                            reasoning_tokens:
                                usage["completion_tokens_details"]["reasoning_tokens"].as_u64(),
                        })
                    })
                };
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
            |client_self, result, is_summary| {
                if let Ok(turn) = result {
                    if let Some(reasoning) = &turn.reasoning_content
                        && let Some(
                            async_openai::types::chat::ChatCompletionMessageToolCalls::Function(
                                first,
                            ),
                        ) = turn
                            .message
                            .tool_calls
                            .as_deref()
                            .and_then(|calls| calls.first())
                    {
                        client_self
                            .completion_reasoning
                            .insert(first.id.clone(), reasoning.clone());
                    }
                    if is_summary {
                        ensure!(
                            !turn.refusal
                                && turn
                                    .message
                                    .tool_calls
                                    .as_ref()
                                    .is_none_or(|calls| calls.is_empty()),
                            "{EMPTY_SUMMARY}"
                        );
                    }
                }
                Ok(())
            },
            |turn| turn.usage,
        )
    }
}

pub(super) fn inject_completion_reasoning(
    wire: &mut auth::WireRequest<'_, CreateChatCompletionRequest>,
    reasoning: &std::collections::BTreeMap<String, String>,
    provider: Option<pp_config::auth::Provider>,
) -> Result<()> {
    use async_openai::types::chat::{ChatCompletionMessageToolCalls, ChatCompletionRequestMessage};
    use pp_config::auth::Provider;

    if reasoning.is_empty()
        || !matches!(
            provider,
            Some(Provider::OpencodeZen | Provider::OpencodeGo | Provider::CommandCode)
        )
    {
        return Ok(());
    }
    if let auth::WireRequest::Original(request) = wire {
        let needs_injection = request.messages.iter().any(|message| {
            let ChatCompletionRequestMessage::Assistant(assistant) = message else {
                return false;
            };
            assistant
                .tool_calls
                .as_deref()
                .and_then(|calls| calls.first())
                .is_some_and(|call| {
                    let ChatCompletionMessageToolCalls::Function(call) = call else {
                        return false;
                    };
                    reasoning.contains_key(&call.id)
                })
        });
        if !needs_injection {
            return Ok(());
        }
        let body = serde_json::to_value(request)
            .map_err(|_| anyhow::anyhow!("failed to serialize the model request"))?;
        *wire = auth::WireRequest::Adapted(body);
    }
    let auth::WireRequest::Adapted(body) = wire else {
        return Ok(());
    };
    if let Some(messages) = body
        .get_mut("messages")
        .and_then(serde_json::Value::as_array_mut)
    {
        for message in messages {
            if message["role"] != "assistant" {
                continue;
            }
            let Some(call_id) = message["tool_calls"]
                .as_array()
                .and_then(|calls| calls.first())
                .and_then(|call| call["id"].as_str())
                .map(str::to_owned)
            else {
                continue;
            };
            if let Some(text) = reasoning.get(&call_id)
                && let Some(object) = message.as_object_mut()
            {
                object.insert(
                    "reasoning_content".into(),
                    serde_json::Value::String(text.clone()),
                );
            }
        }
    }
    Ok(())
}
