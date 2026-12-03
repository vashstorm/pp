//! Model/tool turn for the Responses protocol.
use super::super::hooks::{BatchCall, HookHalt, HookSession, PreparedBatch, prepare_batch};
use super::super::keepalive::WaitKeepaliveState;
use super::batch::{batch_failure, not_executed};
use super::plan_progress::{apply_plan_change, plan_file_touched, tracked_plan_path};
use super::request::{collect_thinking_event, record_thinking, record_usage};
use super::*;

pub(in crate::agent) fn response_turn(
    resources: TurnResources<'_>,
    request: &mut CreateResponse,
    metadata: &Metadata<'_>,
    mut update: RequestUpdate<'_>,
    cancellation: &CancellationToken,
    emit: &mut dyn FnMut(AgentEvent),
) -> Result<TurnOutcome> {
    let TurnResources {
        client,
        skills,
        last_request,
        session_output_tokens,
        thinking_history,
        task_title,
        tools,
        journal,
        workflow,
        input: queue,
        plan_dirty,
        reminder,
        hooks,
        cache_keepalive,
    } = resources;
    tracing::info!(
        event = "model_request_started",
        pid = std::process::id(),
        protocol = "response"
    );
    let request_started = std::time::Instant::now();
    tools.project_request_sent();
    let mut turn_thinking = String::new();
    let mut turn_summary = String::new();
    let turn = {
        let journal = RefCell::new(&mut *journal);
        let emit = RefCell::new(&mut *emit);
        let thinking_buf = RefCell::new(&mut turn_thinking);
        let summary_buf = RefCell::new(&mut turn_summary);
        let mut sent = || {
            let mut journal = journal.borrow_mut();
            journal.sent(
                metadata,
                SessionRef::Response(request),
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
                update.record_prompt(SessionRef::Response(request), metadata, id);
            }
            journal.event(&AgentEvent::AssistantStarted);
            journal.check()
        };
        let mut progress = |event| {
            collect_thinking_event(
                &event,
                &mut thinking_buf.borrow_mut(),
                &mut summary_buf.borrow_mut(),
            );
            journal.borrow_mut().event(&event);
            (*emit.borrow_mut())(event);
        };
        client.set_stats_context(journal.borrow().stats_context(
            metadata,
            if tools.subagent.as_ref().is_some_and(|b| !b.is_root()) {
                "subagent"
            } else {
                "task"
            },
            skills,
        ));
        let outcome = client.respond(request, cancellation, &mut sent, &mut progress);
        journal
            .borrow_mut()
            .track_stats(client.take_stats_key(), outcome.is_ok());
        log_model_request_finished("response", request_started, &outcome);
        outcome?
    };
    cancellation::check(cancellation)?;
    if let Some(ledger) = task_title {
        task_status::record_summary_title(ledger, &turn.output);
    }
    let last_model_activity = std::time::Instant::now();
    let awaiting_user_answer = todo::is_awaiting_user_answer(&turn.text);
    let text = turn.text;
    let event = AgentEvent::AssistantFinished { text: text.clone() };
    journal.event(&event);
    emit(event);
    // Append this turn's output under a short borrow first, then take the long borrow to execute after arguments are rewritten.
    let start = response_input(request).len();
    let appended: Vec<InputItem> = turn.output.into_iter().map(InputItem::from).collect();
    response_input(request).extend(appended);
    if !turn.has_calls {
        record_usage(last_request, session_output_tokens, turn.usage);
        record_thinking(thinking_history, turn_thinking, turn_summary);
        return Ok(TurnOutcome::Completed {
            awaiting_user_answer,
            text,
        });
    }
    let end = response_input(request).len();
    // Responses prepares arguments after this turn's call segment is fixed and before execution; the rewritten result goes back into the native call object.
    // Any preparation failure (including cancellation) must return to `start`: a leftover function_call without a matching result
    // would make the vendor reject the native history of the next task.
    let hook_prep = (|| -> Result<(Option<HookSession>, Option<PreparedBatch>)> {
        let mut hook_session = None;
        let mut prepared = None;
        if hooks.tool_events() {
            let session = HookSession::prepare(
                hooks.clone(),
                journal,
                metadata,
                SessionRef::Response(request),
                workflow,
                tools.cwd(),
            )?;
            let batch: Vec<BatchCall<'_>> = response_input(request)[start..end]
                .iter()
                .filter_map(|item| match item {
                    InputItem::Item(Item::FunctionCall(call)) => Some(BatchCall {
                        name: call.name.as_str(),
                        call_id: call.call_id.as_str(),
                        arguments: call.arguments.as_str(),
                    }),
                    _ => None,
                })
                .collect();
            prepared = Some(prepare_batch(&session, &batch, cancellation, emit)?);
            drop(batch);
            if let Some(prepared) = &prepared {
                let mut updated = prepared.calls.iter();
                for item in response_input(request)[start..end].iter_mut() {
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
            hook_session = Some(session);
        }
        Ok((hook_session, prepared))
    })();
    let (hook_session, mut prepared) = match hook_prep {
        Ok(prepared) => prepared,
        Err(error) => {
            response_input(request).truncate(start);
            return Err(error);
        }
    };
    tools.prepare_instruction_batch(
        response_input(request)[start..end]
            .iter()
            .filter_map(|item| match item {
                InputItem::Item(Item::FunctionCall(call)) => {
                    Some((call.name.as_str(), call.arguments.as_str()))
                }
                _ => None,
            }),
        workflow.mode,
    );
    let mut stop_error = None;
    let mut sealed = false;
    let mut hook_context: Vec<String> = Vec::new();
    let mut hook_halt = prepared.as_mut().and_then(|batch| batch.halt.take());
    #[allow(deprecated)]
    let mut keepalive_state = WaitKeepaliveState::new(
        cache_keepalive,
        last_model_activity,
        turn.usage.map(|u| u.input_tokens),
        request.prompt_cache_retention,
        client.auth_provider(),
    );
    let keepalive_stats = journal.keepalive_stats_context(metadata);
    let mut call_index = 0usize;
    let batch_result = (|| -> Result<()> {
        for index in start..end {
            let Some((call_id, call_name, call_arguments)) = (match &response_input(request)[index]
            {
                InputItem::Item(Item::FunctionCall(call)) => Some((
                    call.call_id.clone(),
                    call.name.clone(),
                    call.arguments.clone(),
                )),
                _ => None,
            }) else {
                continue;
            };
            let position = call_index;
            call_index += 1;
            if let Some(halt) = &hook_halt {
                let serialized = not_executed(
                    journal,
                    &mut *emit,
                    &call_id,
                    &call_name,
                    &call_arguments,
                    halt,
                );
                response_input(request).push(InputItem::Item(Item::FunctionCallOutput(
                    FunctionCallOutputItemParam {
                        call_id: Some(call_id),
                        output: serialized.into(),
                        id: None,
                        status: None,
                        name: None,
                        namespace: None,
                        caller: None,
                    },
                )));
                continue;
            }
            if !sealed && tools.instruction_batch_blocked().is_none() && call_name == "todo" {
                plan_sync::sync_plan_todos(tools, journal, workflow, emit, false)?;
                *plan_dirty = false;
            }
            let output = {
                let progress_plan_path = tracked_plan_path(workflow);
                let mut progress = |event| {
                    if plan_file_touched(tools, &progress_plan_path, &event) {
                        *plan_dirty = true;
                    }
                    journal.event(&event);
                    emit(event);
                };
                let hook = hook_session.as_ref().and_then(|session| {
                    let prepared = prepared.as_ref()?.calls.get(position)?;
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
                            keepalive_state.ping_response(
                                request,
                                start,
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
            journal.record_tool_output(&call_id, &output.output);
            reminder.awaiting_progress = false;
            // Pre-hook context already comes back with `hook_context` from the tool executor and is not appended twice.
            hook_context.extend(output.hook_context);
            if hook_halt.is_none() {
                hook_halt = output.hook_halt;
            }
            if stop_error.is_none() {
                stop_error = output.stop_error;
            }
            response_input(request).push(InputItem::Item(Item::FunctionCallOutput(
                FunctionCallOutputItemParam {
                    call_id: Some(call_id),
                    output: tool_images::response_output(output.output, output.images),
                    id: None,
                    status: None,
                    name: None,
                    namespace: None,
                    caller: None,
                },
            )));
            apply_plan_change(workflow, journal, &mut sealed, output.plan_change, emit)?;
            let changed_checks = output
                .todo_change
                .as_ref()
                .and_then(|change| change.plan.as_ref())
                .is_some_and(|change| change.content.is_some());
            let todo_changed = output.todo_change.is_some();
            apply_todo_change(workflow, journal, output.todo_change)?;
            if todo_changed {
                publish_todo_state(workflow, emit);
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
        response_input(request).truncate(start);
        return Err(error);
    }
    if !hook_context.is_empty() {
        response_input(request).push(InputItem::EasyMessage(EasyInputMessage {
            role: Role::Developer,
            content: hook_context.join("\n\n").into(),
            ..Default::default()
        }));
    }
    record_usage(last_request, session_output_tokens, turn.usage);
    record_thinking(thinking_history, turn_thinking, turn_summary);
    let hook_error = hook_halt.map(|halt| match halt {
        HookHalt::Stop(reason) => anyhow::anyhow!("{reason}"),
        HookHalt::Failure(error) => error,
    });
    if let Some(error) = batch_failure(hook_error, stop_error) {
        journal.commit(SessionRef::Response(request))?;
        return Err(error);
    }
    Ok(if sealed {
        TurnOutcome::PlanSubmitted
    } else {
        TurnOutcome::Continue
    })
}
