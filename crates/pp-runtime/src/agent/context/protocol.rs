use anyhow::{Result, ensure};
use async_openai::types::{
    chat::{
        ChatCompletionRequestAssistantMessageContent, ChatCompletionRequestMessage,
        ChatCompletionRequestUserMessage, ChatCompletionToolChoiceOption,
        CreateChatCompletionRequest, ToolChoiceOptions,
    },
    responses::{
        CreateResponse, EasyInputMessage, InputItem, Reasoning, ReasoningSummary, Role,
        ToolChoiceOptions as ResponseToolChoiceOptions, ToolChoiceParam,
    },
};
use pp_core::cancellation::CancellationToken;
use pp_core::context::estimate_tokens;
use pp_core::model::ThinkLevel;
use pp_llm::{CompletionTurn, OpenAiClient, ResponseTurn};

use super::super::turn::response_input;
use super::super::{Session, persistence::SessionRef};
use super::EMPTY_SUMMARY;

pub(super) fn completion_summary_text(turn: CompletionTurn) -> Result<String> {
    let calls_empty = turn
        .message
        .tool_calls
        .as_deref()
        .unwrap_or_default()
        .is_empty();
    let text = match turn.message.content {
        Some(ChatCompletionRequestAssistantMessageContent::Text(text)) if !turn.refusal => text,
        _ => String::new(),
    };
    ensure!(calls_empty && !text.trim().is_empty(), EMPTY_SUMMARY);
    Ok(text)
}

pub(super) fn response_summary_text(turn: ResponseTurn) -> Result<String> {
    let has_refusal = turn.output.iter().any(|item| match item {
        async_openai::types::responses::OutputItem::Message(message) => {
            message.content.iter().any(|part| {
                matches!(
                    part,
                    async_openai::types::responses::OutputMessageContent::Refusal(_)
                )
            })
        }
        _ => false,
    });
    ensure!(
        !turn.has_calls && !turn.refusal && !has_refusal && !turn.text.trim().is_empty(),
        EMPTY_SUMMARY
    );
    Ok(turn.text)
}

pub(super) trait CompactableRequest: Sized + Clone + serde::Serialize {
    const LOG_LABEL: &'static str;
    type Item;
    type Stash;

    fn as_session_ref(&self) -> SessionRef<'_>;
    fn wrap_session(self) -> Session;
    fn send_summary(
        &self,
        client: &mut OpenAiClient,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_sent: &mut dyn FnMut() -> Result<()>,
    ) -> Result<String>;
    fn split_off_suffix(&mut self, cutoff: usize) -> Vec<Self::Item>;
    fn stash_and_configure(
        &mut self,
        think_level: ThinkLevel,
        output_limit: u32,
        instruction: &str,
        window: Option<u64>,
        fallback_system: Option<&str>,
    ) -> (Self::Stash, Option<u64>);
    fn restore_controls(&mut self, stash: Self::Stash);
    fn pop_tail_and_append(&mut self, suffix: &mut Vec<Self::Item>);
    fn take_prefix_and_install_summary(&mut self, wrapped_summary: String) -> Vec<Self::Item>;
    fn is_dynamic_rule(item: &Self::Item) -> bool;
    fn append_items(&mut self, items: &mut Vec<Self::Item>);
    fn rollback(&mut self, prefix: Vec<Self::Item>);
    fn restore_removed_instructions(&mut self, cutoff: usize, removed: Vec<(usize, Self::Item)>);
}

pub(super) struct CompletionStash {
    tool_choice: Option<ChatCompletionToolChoiceOption>,
    reasoning_effort: Option<async_openai::types::chat::ReasoningEffort>,
    max_completion_tokens: Option<u32>,
    max_tokens: Option<u32>,
    dropped_tools: Option<Vec<async_openai::types::chat::ChatCompletionTools>>,
    original_system: Option<async_openai::types::chat::ChatCompletionRequestSystemMessageContent>,
}

impl CompactableRequest for CreateChatCompletionRequest {
    const LOG_LABEL: &'static str = "completion";
    type Item = ChatCompletionRequestMessage;
    type Stash = CompletionStash;

    fn as_session_ref(&self) -> SessionRef<'_> {
        SessionRef::Completion(self)
    }

    fn wrap_session(self) -> Session {
        Session::Completion(Box::new(self))
    }

    fn send_summary(
        &self,
        client: &mut OpenAiClient,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_sent: &mut dyn FnMut() -> Result<()>,
    ) -> Result<String> {
        client
            .complete_summary_with_max_attempts(
                self,
                cancellation,
                max_attempts,
                on_sent,
                &mut |_| {},
            )
            .and_then(completion_summary_text)
    }

    fn split_off_suffix(&mut self, cutoff: usize) -> Vec<Self::Item> {
        self.messages.split_off(cutoff)
    }

    #[allow(deprecated)] // Preserve a restored legacy cap without sending two caps for summaries.
    fn stash_and_configure(
        &mut self,
        think_level: ThinkLevel,
        output_limit: u32,
        instruction: &str,
        window: Option<u64>,
        fallback_system: Option<&str>,
    ) -> (Self::Stash, Option<u64>) {
        // Keep the main session's system and tools definitions as is to reuse the prefix cache,
        // forbid tool calls only via tool_choice=none, and temporarily drop reasoning to the lowest allowed.
        let tool_choice = if self.tools.is_some() {
            self.tool_choice
                .replace(ChatCompletionToolChoiceOption::Mode(
                    ToolChoiceOptions::None,
                ))
        } else {
            self.tool_choice.take()
        };
        let reasoning_effort = self.reasoning_effort.replace(think_level.effort());
        let max_completion_tokens = self.max_completion_tokens.take();
        let max_tokens = self.max_tokens.take();
        self.max_completion_tokens = Some(output_limit);
        self.messages.push(ChatCompletionRequestMessage::User(
            ChatCompletionRequestUserMessage {
                content: instruction.into(),
                ..Default::default()
            },
        ));
        let mut dropped_tools = None;
        let mut original_system = None;
        let mut pre_estimated = None;
        if let Some(window) = window
            && self.tools.is_some()
            && let Ok(estimated) = estimate_tokens(&*self)
        {
            if u128::from(estimated) + u128::from(output_limit) > u128::from(window) {
                dropped_tools = self.tools.take();
                self.tool_choice = None;
                if let Some(system) = fallback_system
                    && let Some(ChatCompletionRequestMessage::System(message)) =
                        self.messages.first_mut()
                {
                    original_system = Some(std::mem::replace(&mut message.content, system.into()));
                }
            } else {
                pre_estimated = Some(estimated);
            }
        }
        (
            CompletionStash {
                tool_choice,
                reasoning_effort,
                max_completion_tokens,
                max_tokens,
                dropped_tools,
                original_system,
            },
            pre_estimated,
        )
    }

    #[allow(deprecated)]
    fn restore_controls(&mut self, stash: Self::Stash) {
        if let Some(tools) = stash.dropped_tools {
            self.tools = Some(tools);
        }
        if let Some(content) = stash.original_system
            && let Some(ChatCompletionRequestMessage::System(message)) = self.messages.first_mut()
        {
            message.content = content;
        }
        self.tool_choice = stash.tool_choice;
        self.reasoning_effort = stash.reasoning_effort;
        self.max_completion_tokens = stash.max_completion_tokens;
        self.max_tokens = stash.max_tokens;
    }

    fn pop_tail_and_append(&mut self, suffix: &mut Vec<Self::Item>) {
        self.messages.pop();
        self.messages.append(suffix);
    }

    fn take_prefix_and_install_summary(&mut self, wrapped_summary: String) -> Vec<Self::Item> {
        self.messages.pop();
        let prefix = self.messages.split_off(1);
        self.messages.push(ChatCompletionRequestMessage::User(
            ChatCompletionRequestUserMessage {
                content: wrapped_summary.into(),
                ..Default::default()
            },
        ));
        prefix
    }

    fn is_dynamic_rule(item: &Self::Item) -> bool {
        matches!(
            item,
            ChatCompletionRequestMessage::Developer(dev)
                if matches!(
                    &dev.content,
                    async_openai::types::chat::ChatCompletionRequestDeveloperMessageContent::Text(t)
                        if t.starts_with(super::super::PROJECT_INSTRUCTIONS_PREFIX)
                )
        )
    }

    fn append_items(&mut self, items: &mut Vec<Self::Item>) {
        self.messages.append(items);
    }

    fn rollback(&mut self, prefix: Vec<Self::Item>) {
        // Candidate layout: [system, summary, suffix...].
        let suffix = self.messages.split_off(2);
        self.messages.pop();
        self.messages.extend(prefix);
        self.messages.extend(suffix);
    }

    fn restore_removed_instructions(&mut self, cutoff: usize, removed: Vec<(usize, Self::Item)>) {
        let base = cutoff.min(self.messages.len());
        let mut tail = self.messages.split_off(base);
        for (idx, msg) in removed {
            tail.insert(idx.min(tail.len()), msg);
        }
        self.messages.append(&mut tail);
    }
}

pub(super) struct ResponseStash {
    tool_choice: Option<ToolChoiceParam>,
    reasoning: Option<Reasoning>,
    max_output_tokens: Option<u32>,
    dropped_tools: Option<Vec<async_openai::types::responses::Tool>>,
    original_system: Option<Option<String>>,
}

impl CompactableRequest for CreateResponse {
    const LOG_LABEL: &'static str = "response";
    type Item = InputItem;
    type Stash = ResponseStash;

    fn as_session_ref(&self) -> SessionRef<'_> {
        SessionRef::Response(self)
    }

    fn wrap_session(self) -> Session {
        Session::Response(Box::new(self))
    }

    fn send_summary(
        &self,
        client: &mut OpenAiClient,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_sent: &mut dyn FnMut() -> Result<()>,
    ) -> Result<String> {
        client
            .respond_summary_with_max_attempts(
                self,
                cancellation,
                max_attempts,
                on_sent,
                &mut |_| {},
            )
            .and_then(response_summary_text)
    }

    fn split_off_suffix(&mut self, cutoff: usize) -> Vec<Self::Item> {
        response_input(self).split_off(cutoff)
    }

    fn stash_and_configure(
        &mut self,
        think_level: ThinkLevel,
        output_limit: u32,
        instruction: &str,
        window: Option<u64>,
        fallback_system: Option<&str>,
    ) -> (Self::Stash, Option<u64>) {
        let tool_choice = if self.tools.is_some() {
            self.tool_choice
                .replace(ToolChoiceParam::Option(ResponseToolChoiceOptions::None))
        } else {
            self.tool_choice.take()
        };
        let reasoning = self.reasoning.replace(Reasoning {
            effort: Some(think_level.effort()),
            summary: (think_level != ThinkLevel::None).then_some(ReasoningSummary::Concise),
            ..Default::default()
        });
        let max_output_tokens = self.max_output_tokens.take();
        self.max_output_tokens = Some(output_limit);
        response_input(self).push(InputItem::EasyMessage(EasyInputMessage {
            role: Role::User,
            content: instruction.into(),
            ..Default::default()
        }));
        let mut dropped_tools = None;
        let mut original_system = None;
        let mut pre_estimated = None;
        if let Some(window) = window
            && self.tools.is_some()
            && let Ok(estimated) = estimate_tokens(&*self)
        {
            if u128::from(estimated) + u128::from(output_limit) > u128::from(window) {
                dropped_tools = self.tools.take();
                self.tool_choice = None;
                if let Some(system) = fallback_system {
                    original_system = Some(self.instructions.replace(system.to_owned()));
                }
            } else {
                pre_estimated = Some(estimated);
            }
        }
        (
            ResponseStash {
                tool_choice,
                reasoning,
                max_output_tokens,
                dropped_tools,
                original_system,
            },
            pre_estimated,
        )
    }

    fn restore_controls(&mut self, stash: Self::Stash) {
        if let Some(tools) = stash.dropped_tools {
            self.tools = Some(tools);
        }
        if let Some(instructions) = stash.original_system {
            self.instructions = instructions;
        }
        self.tool_choice = stash.tool_choice;
        self.reasoning = stash.reasoning;
        self.max_output_tokens = stash.max_output_tokens;
    }

    fn pop_tail_and_append(&mut self, suffix: &mut Vec<Self::Item>) {
        let input = response_input(self);
        input.pop();
        input.append(suffix);
    }

    fn take_prefix_and_install_summary(&mut self, wrapped_summary: String) -> Vec<Self::Item> {
        let input = response_input(self);
        input.pop();
        let prefix = input.split_off(0);
        input.push(InputItem::EasyMessage(EasyInputMessage {
            role: Role::User,
            content: wrapped_summary.into(),
            ..Default::default()
        }));
        prefix
    }

    fn is_dynamic_rule(item: &Self::Item) -> bool {
        matches!(
            item,
            InputItem::EasyMessage(msg)
                if msg.role == Role::Developer
                    && matches!(
                        &msg.content,
                        async_openai::types::responses::EasyInputContent::Text(t)
                            if t.starts_with(super::super::PROJECT_INSTRUCTIONS_PREFIX)
                    )
        )
    }

    fn append_items(&mut self, items: &mut Vec<Self::Item>) {
        response_input(self).append(items);
    }

    fn rollback(&mut self, prefix: Vec<Self::Item>) {
        // Candidate layout: [summary, suffix...].
        let input = response_input(self);
        let suffix = input.split_off(1);
        input.clear();
        input.extend(prefix);
        input.extend(suffix);
    }

    fn restore_removed_instructions(&mut self, cutoff: usize, removed: Vec<(usize, Self::Item)>) {
        let items = response_input(self);
        let mut tail = items.split_off(cutoff.min(items.len()));
        for (idx, item) in removed {
            tail.insert(idx.min(tail.len()), item);
        }
        items.append(&mut tail);
    }
}
