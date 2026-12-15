//! Chat Completions protocol adapter for `turn::run_turn`.

use super::super::hooks::{BatchCall, PreparedBatch};
use super::super::keepalive::WaitKeepaliveState;
use super::request::push_developer;
use super::{TurnCall, TurnProtocol};
use crate::agent::*;

impl TurnProtocol for CreateChatCompletionRequest {
    const LOG_LABEL: &'static str = "completion";
    type Output = async_openai::types::chat::ChatCompletionRequestAssistantMessage;

    fn as_session_ref(&self) -> SessionRef<'_> {
        SessionRef::Completion(self)
    }

    fn send_request(
        &self,
        client: &mut OpenAiClient,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_sent: &mut dyn FnMut() -> Result<()>,
        progress: &mut dyn FnMut(AgentEvent),
    ) -> Result<(Self::Output, String, Option<TokenUsage>, bool)> {
        let turn = client.complete_with_max_attempts(
            self,
            cancellation,
            max_attempts,
            on_sent,
            progress,
        )?;
        let usage = turn.usage;
        let message = turn.message;
        let text = match &message.content {
            Some(ChatCompletionRequestAssistantMessageContent::Text(text)) => text.clone(),
            _ => String::new(),
        };
        let has_calls = !message.tool_calls.as_deref().unwrap_or_default().is_empty();
        Ok((message, text, usage, has_calls))
    }

    fn push_assistant_only(&mut self, output: Self::Output) {
        self.messages
            .push(ChatCompletionRequestMessage::Assistant(output));
    }

    fn batch_calls(output: &Self::Output) -> Vec<BatchCall<'_>> {
        output
            .tool_calls
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter_map(|call| match call {
                ChatCompletionMessageToolCalls::Function(call) => Some(BatchCall {
                    name: call.function.name.as_str(),
                    call_id: call.id.as_str(),
                    arguments: call.function.arguments.as_str(),
                }),
                _ => None,
            })
            .collect()
    }

    fn apply_updated_arguments(output: &mut Self::Output, prepared: &PreparedBatch) {
        if let Some(calls) = output.tool_calls.as_mut() {
            for (call, prepared) in calls.iter_mut().zip(&prepared.calls) {
                if let ChatCompletionMessageToolCalls::Function(call) = call
                    && let Some(arguments) = &prepared.updated_arguments
                {
                    call.function.arguments.clone_from(arguments);
                }
            }
        }
    }

    fn instruction_calls(output: &Self::Output) -> Vec<(&str, &str)> {
        output
            .tool_calls
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter_map(|call| match call {
                ChatCompletionMessageToolCalls::Function(call) => Some((
                    call.function.name.as_str(),
                    call.function.arguments.as_str(),
                )),
                _ => None,
            })
            .collect()
    }

    fn extract_calls(output: &Self::Output) -> Vec<TurnCall> {
        output
            .tool_calls
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter_map(|call| match call {
                ChatCompletionMessageToolCalls::Function(call) => Some(TurnCall {
                    call_id: call.id.clone(),
                    name: call.function.name.clone(),
                    arguments: call.function.arguments.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    fn push_assistant_calls(&mut self, output: Self::Output) -> usize {
        let index = self.messages.len();
        self.messages
            .push(ChatCompletionRequestMessage::Assistant(output));
        index
    }

    fn push_tool_output(
        &mut self,
        call_id: String,
        output: String,
        images: Vec<pp_tools::read::ToolImage>,
        attachments: &mut Vec<(String, Vec<pp_tools::read::ToolImage>)>,
    ) {
        if !images.is_empty() {
            attachments.push((call_id.clone(), images));
        }
        self.messages.push(ChatCompletionRequestMessage::Tool(
            ChatCompletionRequestToolMessage {
                tool_call_id: call_id,
                content: output.into(),
            },
        ));
    }

    fn finalize_attachments(&mut self, attachments: Vec<(String, Vec<pp_tools::read::ToolImage>)>) {
        tool_images::append_chat(&mut self.messages, attachments);
    }

    fn push_developer_message(&mut self, text: String) {
        push_developer(self, text);
    }

    fn truncate_from(&mut self, rollback_index: usize) {
        self.messages.truncate(rollback_index);
    }

    fn prompt_cache_retention(
        &self,
    ) -> Option<async_openai::types::responses::PromptCacheRetention> {
        None
    }

    fn ping_keepalive(
        &mut self,
        state: &mut WaitKeepaliveState,
        rollback_index: usize,
        client: &mut OpenAiClient,
        stats: &pp_stats::RequestContext,
        token: &CancellationToken,
        is_settled: &mut dyn FnMut() -> bool,
    ) -> pp_tools::wait::KeepaliveTick {
        state.ping_completion(self, rollback_index, client, stats, token, is_settled)
    }
}
