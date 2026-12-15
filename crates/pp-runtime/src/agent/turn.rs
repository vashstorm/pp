mod batch;
mod completion;
mod log;
mod plan_progress;
mod request;
mod response;

use super::hooks::{BatchCall, HookHalt, HookScope, HookSession, PreparedBatch, prepare_batch};
use super::keepalive::WaitKeepaliveState;
use super::*;
use batch::{batch_failure, not_executed};
use plan_progress::{apply_plan_change, plan_file_touched, tracked_plan_path};
use request::{collect_thinking_event, record_thinking, record_usage};

pub(super) use log::{log_model_request_finished, log_task_finished};
pub(super) use plan_progress::{
    apply_todo_change, publish_plan_progress, publish_todo_snapshot, publish_todo_state,
    todo_snapshot,
};
pub(super) use request::{
    ReportedProjectLoads, append_developer_to, append_input_to, append_user_to,
    publish_project_load, reported_project_load, response_input,
};

pub(super) struct RequestUpdate<'a> {
    pub(super) user: Option<&'a str>,
    pub(super) instructions: Option<&'a str>,
    pub(super) debug: &'a mut Option<debug::DebugState>,
    pub(super) pending_project_load: &'a mut Vec<pp_tools::project_instructions::Document>,
    pub(super) reported_project_load: &'a mut ReportedProjectLoads,
}

impl RequestUpdate<'_> {
    fn record_prompt(&mut self, session: SessionRef<'_>, metadata: &Metadata<'_>, id: &str) {
        if let Some(debug) = self.debug
            && debug.prompt(session, metadata, id).is_err()
        {
            debug::DebugState::warn_unavailable();
            *self.debug = None;
        }
    }
}

// Both protocols share the same synchronous dependencies within one model/tool turn.
pub(super) struct TurnResources<'a> {
    pub(super) default_model_binding: Option<&'a crate::model_control::Binding>,
    pub(super) skills: &'a [pp_config::skills::SkillHeader],
    pub(super) client: &'a mut OpenAiClient,
    pub(super) max_attempts: Option<u32>,
    pub(super) last_request: &'a mut Option<TokenUsage>,
    /// Cumulative session output tokens, updated in lockstep with `last_request`.
    pub(super) session_output_tokens: &'a mut u64,
    /// Thinking/reasoning records of the already committed turns of this session.
    pub(super) thinking_history: &'a mut Vec<super::context_diagnosis::ThinkingEntry>,
    pub(super) tools: &'a Tools,
    pub(super) journal: &'a mut SessionJournal,
    pub(super) workflow: &'a mut pp_core::plan::WorkflowState,
    pub(super) input: Option<&'a InputQueue>,
    pub(super) plan_dirty: &'a mut bool,
    pub(super) reminder: &'a mut todo::TodoReminderState,
    pub(super) freshness: &'a mut todo::TodoFreshnessState,
    pub(super) hooks: HookScope,
    pub(super) cache_keepalive: pp_config::config::CacheKeepaliveSettings,
}

fn tool_policy<'a>(
    workflow: &'a pp_core::plan::WorkflowState,
    sealed: bool,
    input: Option<&'a InputQueue>,
) -> Result<pp_tools::ToolPolicy<'a>> {
    Ok(match workflow.mode {
        pp_core::plan::WorkMode::Execute => pp_tools::ToolPolicy::Execute { workflow },
        pp_core::plan::WorkMode::Plan => pp_tools::ToolPolicy::Plan {
            document: workflow
                .plan
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("No current plan."))?,
            sealed,
            input: input.map(|q| q as &dyn pp_tools::PlanSubmitGate),
        },
    })
}

pub(super) enum TurnOutcome {
    Continue,
    RestartForDefault {
        request_sent: bool,
    },
    Completed {
        awaiting_user_answer: bool,
        /// Final assistant text of this turn; the Stop hook's `last_assistant_message` uses it directly.
        text: String,
    },
    PlanSubmitted,
}

pub(in crate::agent) struct TurnCall {
    pub(in crate::agent) call_id: String,
    pub(in crate::agent) name: String,
    pub(in crate::agent) arguments: String,
}

pub(in crate::agent) trait TurnProtocol: Sized {
    const LOG_LABEL: &'static str;
    type Output;

    fn as_session_ref(&self) -> SessionRef<'_>;
    fn send_request(
        &self,
        client: &mut OpenAiClient,
        cancellation: &CancellationToken,
        max_attempts: Option<u32>,
        on_sent: &mut dyn FnMut() -> Result<()>,
        progress: &mut dyn FnMut(AgentEvent),
    ) -> Result<(Self::Output, String, Option<TokenUsage>, bool)>;
    fn push_assistant_only(&mut self, output: Self::Output);
    fn batch_calls(output: &Self::Output) -> Vec<BatchCall<'_>>;
    fn apply_updated_arguments(output: &mut Self::Output, prepared: &PreparedBatch);
    fn instruction_calls(output: &Self::Output) -> Vec<(&str, &str)>;
    fn extract_calls(output: &Self::Output) -> Vec<TurnCall>;
    fn push_assistant_calls(&mut self, output: Self::Output) -> usize;
    fn push_tool_output(
        &mut self,
        call_id: String,
        output: String,
        images: Vec<pp_tools::read::ToolImage>,
        attachments: &mut Vec<(String, Vec<pp_tools::read::ToolImage>)>,
    );
    fn finalize_attachments(&mut self, attachments: Vec<(String, Vec<pp_tools::read::ToolImage>)>);
    fn push_developer_message(&mut self, text: String);
    fn truncate_from(&mut self, rollback_index: usize);
    fn prompt_cache_retention(
        &self,
    ) -> Option<async_openai::types::responses::PromptCacheRetention>;
    fn ping_keepalive(
        &mut self,
        state: &mut WaitKeepaliveState,
        rollback_index: usize,
        client: &mut OpenAiClient,
        stats: &pp_stats::RequestContext,
        token: &CancellationToken,
        is_settled: &mut dyn FnMut() -> bool,
    ) -> pp_tools::wait::KeepaliveTick;
}

pub(in crate::agent) fn run_turn(
    resources: TurnResources<'_>,
    session: &mut Session,
    metadata: &Metadata<'_>,
    update: RequestUpdate<'_>,
    cancellation: &CancellationToken,
    emit: &mut dyn FnMut(AgentEvent),
) -> Result<TurnOutcome> {
    match session {
        Session::Completion(request) => run_protocol_turn(
            resources,
            &mut **request,
            metadata,
            update,
            cancellation,
            emit,
        ),
        Session::Response(request) => run_protocol_turn(
            resources,
            &mut **request,
            metadata,
            update,
            cancellation,
            emit,
        ),
    }
}

fn run_protocol_turn<R: TurnProtocol>(
    resources: TurnResources<'_>,
    request: &mut R,
    metadata: &Metadata<'_>,
    mut update: RequestUpdate<'_>,
    cancellation: &CancellationToken,
    emit: &mut dyn FnMut(AgentEvent),
) -> Result<TurnOutcome> {
    let TurnResources {
        default_model_binding,
        client,
        max_attempts,
        skills,
        last_request,
        session_output_tokens,
        thinking_history,
        tools,
        journal,
        workflow,
        input: queue,
        plan_dirty,
        reminder,
        freshness,
        hooks,
        cache_keepalive,
    } = resources;
    tracing::info!(
        event = "model_request_started",
        pid = std::process::id(),
        protocol = R::LOG_LABEL
    );
    let request_started = std::time::Instant::now();
    tools.project_request_sent();
    let mut turn_thinking = String::new();
    let mut turn_summary = String::new();
    let mut request_sent = false;
    let mut partial_output = false;
    let (mut output, text, usage, has_calls) = {
        let journal = RefCell::new(&mut *journal);
        let emit = RefCell::new(&mut *emit);
        let thinking_buf = RefCell::new(&mut turn_thinking);
        let summary_buf = RefCell::new(&mut turn_summary);
        let stats_purpose = if tools.subagent.as_ref().is_some_and(|b| !b.is_root()) {
            "subagent"
        } else {
            "task"
        };
        let stats_context = journal
            .borrow()
            .stats_context(metadata, stats_purpose, skills);
        client.set_stats_context(stats_context);
        let outcome = {
            let mut progress = |event| {
                match &event {
                    AgentEvent::AssistantStarted | AgentEvent::ModelAttemptFailed { .. } => {
                        partial_output = false;
                    }
                    AgentEvent::AssistantDelta { .. }
                    | AgentEvent::ThinkingDelta { .. }
                    | AgentEvent::ReasoningSummaryDelta { .. } => partial_output = true,
                    _ => {}
                }
                collect_thinking_event(
                    &event,
                    &mut thinking_buf.borrow_mut(),
                    &mut summary_buf.borrow_mut(),
                );
                journal.borrow_mut().event(&event);
                (*emit.borrow_mut())(event);
            };
            let mut sent = || {
                let mut journal = journal.borrow_mut();
                journal.sent(
                    metadata,
                    request.as_session_ref(),
                    workflow,
                    update.user,
                    update.instructions,
                )?;
                if let (Some(binding), Some(id)) = (&tools.subagent, journal.id()) {
                    binding.bind_session(journal.directory(), id);
                }
                if tools
                    .subagent
                    .as_ref()
                    .is_none_or(|binding| binding.is_root())
                    && let Some(id) = journal.id()
                {
                    let _ = tools.artifacts.bind(journal.directory(), id);
                }
                publish_project_load(
                    update.pending_project_load,
                    update.reported_project_load,
                    &mut journal,
                    &mut **emit.borrow_mut(),
                )?;
                if let Some(id) = journal.id() {
                    update.record_prompt(request.as_session_ref(), metadata, id);
                }
                journal.event(&AgentEvent::AssistantStarted);
                journal.check()?;
                request_sent = true;
                Ok(())
            };
            let guard = default_model_binding.map(|binding| {
                binding.watch_default_request(metadata.model_reference, cancellation)
            });
            let model_cancellation = guard
                .as_ref()
                .map_or(cancellation, |guard| &guard.cancellation);
            let outcome = request.send_request(
                client,
                model_cancellation,
                max_attempts,
                &mut sent,
                &mut progress,
            );
            let switched = model_cancellation.is_cancelled() && !cancellation.is_cancelled();
            drop(guard);
            let restart = switched && outcome.as_ref().is_err_and(|error| error.is::<Cancelled>());
            (outcome, restart)
        };
        let (outcome, restart) = outcome;
        journal
            .borrow_mut()
            .track_stats(client.take_stats_key(), outcome.is_ok());
        log_model_request_finished(R::LOG_LABEL, request_started, &outcome);
        if restart {
            if partial_output {
                let event = AgentEvent::ModelAttemptFailed {
                    attempt: 1,
                    model: metadata.model_reference.to_owned(),
                    error: "Default model changed.".into(),
                };
                journal.borrow_mut().event(&event);
                (*emit.borrow_mut())(event);
            }
            return Ok(TurnOutcome::RestartForDefault { request_sent });
        }
        outcome?
    };
    cancellation::check(cancellation)?;
    let last_model_activity = std::time::Instant::now();
    let awaiting_user_answer = todo::is_awaiting_user_answer(&text);
    let event = AgentEvent::AssistantFinished { text: text.clone() };
    journal.event(&event);
    emit(event);
    if !has_calls {
        request.push_assistant_only(output);
        record_usage(last_request, session_output_tokens, usage);
        record_thinking(thinking_history, turn_thinking, turn_summary);
        return Ok(TurnOutcome::Completed {
            awaiting_user_answer,
            text,
        });
    }
    // Whole-batch PreToolUse runs before the project instruction pre-check and any execution;
    // argument rewrites go back into the owned native call before appending to history so the
    // pre-check, approval, ToolStarted and committed history all see the same effective arguments.
    let mut hook_session = None;
    let mut prepared: Option<PreparedBatch> = None;
    if hooks.tool_events() {
        let session = HookSession::prepare(
            hooks.clone(),
            journal,
            metadata,
            request.as_session_ref(),
            workflow,
            tools.cwd(),
        )?;
        let batch = R::batch_calls(&output);
        prepared = Some(prepare_batch(&session, &batch, cancellation, emit)?);
        drop(batch);
        if let Some(prepared) = &prepared {
            R::apply_updated_arguments(&mut output, prepared);
        }
        hook_session = Some(session);
    }
    tools.prepare_instruction_batch(R::instruction_calls(&output), workflow.mode);
    let calls = R::extract_calls(&output);
    let retention = request.prompt_cache_retention();
    let rollback_index = request.push_assistant_calls(output);
    let mut stop_error = None;
    let mut sealed = false;
    let mut attachments = Vec::new();
    let mut hook_context: Vec<String> = Vec::new();
    let mut hook_halt = prepared.as_mut().and_then(|batch| batch.halt.take());
    let mut todo_mutated = false;
    let mut max_tool_weight = 0u8;
    let mut keepalive_state = WaitKeepaliveState::new(
        cache_keepalive,
        last_model_activity,
        usage.map(|u| u.input_tokens),
        retention,
        client.auth_provider(),
    );
    let keepalive_stats = journal.keepalive_stats_context(metadata);
    let batch_result = (|| -> Result<()> {
        for (index, call) in calls.into_iter().enumerate() {
            let TurnCall {
                call_id,
                name: call_name,
                arguments: call_arguments,
            } = call;
            if let Some(halt) = &hook_halt {
                let serialized = not_executed(
                    journal,
                    &mut *emit,
                    &call_id,
                    &call_name,
                    &call_arguments,
                    halt,
                );
                request.push_tool_output(call_id, serialized, Vec::new(), &mut attachments);
                continue;
            }
            if !sealed && tools.instruction_batch_blocked().is_none() && call_name == "todo" {
                plan_sync::sync_plan_todos(tools, journal, workflow, emit, false)?;
                *plan_dirty = false;
            }
            let content = {
                let progress_plan_path = tracked_plan_path(workflow);
                let mut progress = |event| {
                    if plan_file_touched(tools, &progress_plan_path, &event) {
                        *plan_dirty = true;
                    }
                    journal.event(&event);
                    emit(event);
                };
                let hook = hook_session.as_ref().and_then(|session| {
                    let prepared = prepared.as_ref()?.calls.get(index)?;
                    Some(crate::agent::hooks::ToolHookCall {
                        session,
                        call: prepared,
                    })
                });
                let policy = tool_policy(workflow, sealed, queue)?;
                let hook_ref = hook.as_ref().map(|h| h as &dyn pp_tools::ToolHookCall);
                if call_name == "wait" {
                    let mut no_web = |_: pp_tools::web_search::WebAction<'_>,
                                      _: &CancellationToken| {
                        anyhow::bail!("web action unavailable during wait")
                    };
                    let mut keepalive =
                        |token: &CancellationToken, is_settled: &mut dyn FnMut() -> bool| {
                            request.ping_keepalive(
                                &mut keepalive_state,
                                rollback_index,
                                client,
                                &keepalive_stats,
                                token,
                                is_settled,
                            )
                        };
                    tools.execute_with_web_and_keepalive(
                        &call_name,
                        &call_arguments,
                        &call_id,
                        policy,
                        hook_ref,
                        cancellation,
                        &mut progress,
                        &mut no_web,
                        Some(&mut keepalive),
                    )
                } else {
                    let mut web = |action: pp_tools::web_search::WebAction<'_>,
                                   token: &CancellationToken| {
                        crate::agent::tool_access::execute_web_action(client, action, token)
                    };
                    tools.execute_with_web(
                        &call_name,
                        &call_arguments,
                        &call_id,
                        policy,
                        hook_ref,
                        cancellation,
                        &mut progress,
                        &mut web,
                    )
                }
            };
            // The result character count follows the text finally fed back to the model: the post hook may have rewritten the body.
            journal.record_tool_output(&call_id, &content.output);
            reminder.awaiting_progress = false;
            // Pre-hook context already comes back with `hook_context` from the tool executor and is not appended twice.
            hook_context.extend(content.hook_context);
            if hook_halt.is_none() {
                hook_halt = content.hook_halt;
            }
            if stop_error.is_none() {
                stop_error = content.stop_error;
            }
            request.push_tool_output(call_id, content.output, content.images, &mut attachments);
            apply_plan_change(workflow, journal, &mut sealed, content.plan_change, emit)?;
            let changed_checks = content
                .todo_change
                .as_ref()
                .and_then(|change| change.plan.as_ref())
                .is_some_and(|change| change.content.is_some());
            let todo_changed = content.todo_change.is_some();
            apply_todo_change(workflow, journal, content.todo_change)?;
            if todo_changed {
                todo_mutated = true;
                publish_todo_state(workflow, emit);
            } else {
                max_tool_weight =
                    max_tool_weight.max(todo::TodoFreshnessState::tool_weight(&call_name));
            }
            if changed_checks {
                publish_plan_progress(workflow, emit);
            }
            if !sealed && *plan_dirty {
                plan_sync::sync_plan_todos(tools, journal, workflow, emit, true)?;
                *plan_dirty = false;
            }
        }
        Ok(())
    })();
    if let Err(error) = batch_result {
        request.truncate_from(rollback_index);
        return Err(error);
    }
    request.finalize_attachments(attachments);
    let is_root = tools.subagent.as_ref().is_none_or(|b| b.is_root());
    if !is_root || sealed {
        freshness.reset();
    } else if hook_halt.is_none()
        && stop_error.is_none()
        && let Some(text) = freshness.record_turn(workflow, todo_mutated, max_tool_weight)
    {
        hook_context.push(text);
    }
    if !hook_context.is_empty() {
        request.push_developer_message(hook_context.join("\n\n"));
    }
    record_usage(last_request, session_output_tokens, usage);
    record_thinking(thinking_history, turn_thinking, turn_summary);
    let hook_error = hook_halt.map(|halt| match halt {
        HookHalt::Stop(reason) => anyhow::anyhow!("{reason}"),
        HookHalt::Failure(error) => error,
    });
    if let Some(error) = batch_failure(hook_error, stop_error) {
        journal.commit(request.as_session_ref())?;
        return Err(error);
    }
    Ok(if sealed {
        TurnOutcome::PlanSubmitted
    } else {
        TurnOutcome::Continue
    })
}
