//! Responses protocol adapter for `turn::run_turn`.

use super::super::hooks::{BatchCall, PreparedBatch};
use super::super::keepalive::WaitKeepaliveState;
use super::request::response_input;
use super::{TurnCall, TurnProtocol};
use crate::agent::*;

impl TurnProtocol for CreateResponse {
    const LOG_LABEL: &'static str = "response";
    type Output = Vec<InputItem>;

    fn as_session_ref(&self) -> SessionRef<'_> {
        SessionRef::Response(self)
    }

    fn send_request(
        &self,
        client: &mut OpenAiClient,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_sent: &mut dyn FnMut() -> Result<()>,
        progress: &mut dyn FnMut(AgentEvent),
    ) -> Result<(Self::Output, String, Option<TokenUsage>, bool)> {
        let turn = client.respond_with_max_attempts(
            self,
            cancellation,
            max_attempts,
            on_sent,
            progress,
        )?;
        let items: Vec<InputItem> = turn.output.into_iter().map(InputItem::from).collect();
        Ok((items, turn.text, turn.usage, turn.has_calls))
    }

    fn push_assistant_only(&mut self, output: Self::Output) {
        response_input(self).extend(output);
    }

    fn batch_calls(output: &Self::Output) -> Vec<BatchCall<'_>> {
        output
            .iter()
            .filter_map(|item| match item {
                InputItem::Item(Item::FunctionCall(call)) => Some(BatchCall {
                    name: call.name.as_str(),
                    call_id: call.call_id.as_str(),
                    arguments: call.arguments.as_str(),
                }),
                _ => None,
            })
            .collect()
    }

    fn apply_updated_arguments(output: &mut Self::Output, prepared: &PreparedBatch) {
        let mut updated = prepared.calls.iter();
        for item in output.iter_mut() {
            let InputItem::Item(Item::FunctionCall(call)) = item else {
                continue;
            };
            let Some(prepared) = updated.next() else {
                break;
            };
            if let Some(arguments) = &prepared.updated_arguments {
                call.arguments.clone_from(arguments);
            }
        }
    }

    fn instruction_calls(output: &Self::Output) -> Vec<(&str, &str)> {
        output
            .iter()
            .filter_map(|item| match item {
                InputItem::Item(Item::FunctionCall(call)) => {
                    Some((call.name.as_str(), call.arguments.as_str()))
                }
                _ => None,
            })
            .collect()
    }

    fn extract_calls(output: &Self::Output) -> Vec<TurnCall> {
        output
            .iter()
            .filter_map(|item| match item {
                InputItem::Item(Item::FunctionCall(call)) => Some(TurnCall {
                    call_id: call.call_id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    fn push_assistant_calls(&mut self, output: Self::Output) -> usize {
        let input = response_input(self);
        let index = input.len();
        input.extend(output);
        index
    }

    fn push_tool_output(
        &mut self,
        call_id: String,
        output: String,
        images: Vec<pp_tools::read::ToolImage>,
        _attachments: &mut Vec<(String, Vec<pp_tools::read::ToolImage>)>,
    ) {
        response_input(self).push(InputItem::Item(Item::FunctionCallOutput(
            FunctionCallOutputItemParam {
                call_id: Some(call_id),
                output: tool_images::response_output(output, images),
                id: None,
                status: None,
                name: None,
                namespace: None,
                caller: None,
            },
        )));
    }

    fn finalize_attachments(
        &mut self,
        _attachments: Vec<(String, Vec<pp_tools::read::ToolImage>)>,
    ) {
    }

    fn push_developer_message(&mut self, text: String) {
        response_input(self).push(InputItem::EasyMessage(EasyInputMessage {
            role: Role::Developer,
            content: text.into(),
            ..Default::default()
        }));
    }

    fn truncate_from(&mut self, rollback_index: usize) {
        response_input(self).truncate(rollback_index);
    }

    fn prompt_cache_retention(
        &self,
    ) -> Option<async_openai::types::responses::PromptCacheRetention> {
        #[allow(deprecated)]
        self.prompt_cache_retention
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
        state.ping_response(self, rollback_index, client, stats, token, is_settled)
    }
}
