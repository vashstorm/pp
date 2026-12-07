//! Ephemeral `/btw` side-question execution: reuses the current session context and prompt-cache
//! prefix with `tool_choice: none`, never mutates conversation history or the session journal, and
//! restores every request control on all exit paths.

use anyhow::{Result, ensure};
use async_openai::types::{
    chat::{
        ChatCompletionRequestAssistantMessageContent,
        ChatCompletionRequestAssistantMessageContentPart, ChatCompletionRequestMessage,
        ChatCompletionRequestUserMessage, ChatCompletionToolChoiceOption, ToolChoiceOptions,
    },
    responses::{
        EasyInputMessage, InputItem, Role, ToolChoiceOptions as ResponseToolChoiceOptions,
        ToolChoiceParam,
    },
};
use pp_core::{
    cancellation::{CancellationToken, Cancelled},
    events::AgentEvent,
};

use super::{
    Agent, Session,
    persistence::Metadata,
    turn::{log_model_request_finished, response_input},
};

const BTW_PROMPT_PREFIX: &str = "\
[Side question via /btw — answer directly from the existing conversation context without calling any tools. \
This exchange will not be added to the conversation history. Be concise and direct.]\n\n";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BtwOutcome {
    Answered(String),
    Cancelled,
}

impl Agent {
    /// Answer a one-off side question against the current session context without recording it
    /// in native history or the session journal.
    pub fn ask_side_question(
        &mut self,
        question: &str,
        cancellation: &CancellationToken,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<BtwOutcome> {
        let question = question.trim();
        ensure!(!question.is_empty(), "usage: /btw <question>");
        if cancellation.is_cancelled() {
            self.client.cancel_pending_io();
            return Ok(BtwOutcome::Cancelled);
        }

        let prompt = format!("{BTW_PROMPT_PREFIX}{question}");
        let metadata = Metadata {
            role_route: self.role_route.as_ref(),
            cwd: self.tools.cwd(),
            model_reference: &self.current_model.reference,
            think_level: self.think_level,
            edit_mode: self.tools.edit_mode(),
            tool_limits: self.tools.limits,
            base_system: &self.base_system,
            prompt_source: self.prompt_source.as_ref(),
        };
        self.client
            .set_stats_context(self.journal.non_snapshot_stats_context(&metadata, "btw"));

        let mut streamed = String::new();
        let mut handle_event = |event: AgentEvent| {
            if let AgentEvent::AssistantDelta { text, refusal } = event
                && !refusal
                && !text.is_empty()
            {
                streamed.push_str(&text);
                on_delta(&text);
            }
        };

        let result = match &mut self.session {
            Session::Completion(request) => {
                let tool_choice = if request.tools.is_some() {
                    request
                        .tool_choice
                        .replace(ChatCompletionToolChoiceOption::Mode(
                            ToolChoiceOptions::None,
                        ))
                } else {
                    request.tool_choice.take()
                };
                request.messages.push(ChatCompletionRequestMessage::User(
                    ChatCompletionRequestUserMessage {
                        content: prompt.into(),
                        name: None,
                    },
                ));
                tracing::info!(
                    event = "model_request_started",
                    pid = std::process::id(),
                    protocol = "chat-completions"
                );
                let started = std::time::Instant::now();
                let mut on_sent = || Ok(());
                let outcome =
                    self.client
                        .complete(request, cancellation, &mut on_sent, &mut handle_event);
                request.messages.pop();
                request.tool_choice = tool_choice;
                self.journal
                    .track_stats(self.client.take_stats_key(), false);
                log_model_request_finished("chat-completions", started, &outcome);
                outcome.map(|turn| extract_completion_text(turn.message.content))
            }
            Session::Response(request) => {
                let tool_choice = if request.tools.is_some() {
                    request
                        .tool_choice
                        .replace(ToolChoiceParam::Option(ResponseToolChoiceOptions::None))
                } else {
                    request.tool_choice.take()
                };
                response_input(request).push(InputItem::EasyMessage(EasyInputMessage {
                    role: Role::User,
                    content: prompt.into(),
                    ..Default::default()
                }));
                tracing::info!(
                    event = "model_request_started",
                    pid = std::process::id(),
                    protocol = "responses"
                );
                let started = std::time::Instant::now();
                let mut on_sent = || Ok(());
                let outcome =
                    self.client
                        .respond(request, cancellation, &mut on_sent, &mut handle_event);
                response_input(request).pop();
                request.tool_choice = tool_choice;
                self.journal
                    .track_stats(self.client.take_stats_key(), false);
                log_model_request_finished("responses", started, &outcome);
                outcome.map(|turn| turn.text)
            }
        };

        match result {
            Ok(text) => {
                let answer = if !text.trim().is_empty() {
                    text
                } else if !streamed.trim().is_empty() {
                    streamed
                } else {
                    String::new()
                };
                ensure!(
                    !answer.trim().is_empty(),
                    "Model returned an empty side-question response."
                );
                Ok(BtwOutcome::Answered(answer))
            }
            Err(error) if error.is::<Cancelled>() => {
                self.client.cancel_pending_io();
                Ok(BtwOutcome::Cancelled)
            }
            Err(error) => Err(error),
        }
    }
}

fn extract_completion_text(
    content: Option<ChatCompletionRequestAssistantMessageContent>,
) -> String {
    match content {
        Some(ChatCompletionRequestAssistantMessageContent::Text(text)) => text,
        Some(ChatCompletionRequestAssistantMessageContent::Array(parts)) => {
            let mut out = String::new();
            for part in parts {
                if let ChatCompletionRequestAssistantMessageContentPart::Text(part) = part {
                    out.push_str(&part.text);
                }
            }
            out
        }
        None => String::new(),
    }
}
