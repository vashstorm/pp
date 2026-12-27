//! Agent worker command loop: runs `Agent` commands off the UI thread and publishes every
//! result through the `WorkerEvent` channel. Idle time only polls late LSP diagnostics.

use crate::{
    Agent, Instant, PathBuf, ResumeState, WorkerCommand, WorkerEvent, mpsc, publish_prepared,
    publish_transition_failure, push_runtime_snapshot, push_workflow_snapshot, usage_snapshot,
};

/// Body of the detached `"pp-agent"` thread.
pub(super) fn run_agent_worker(
    mut agent: Agent,
    receiver: mpsc::Receiver<WorkerCommand>,
    sender: mpsc::SyncSender<WorkerEvent>,
    config: super::AgentWorkerConfig,
) {
    let super::AgentWorkerConfig {
        plugins: worker_plugins,
        skills: worker_skills,
        cwd: worker_cwd,
        agent_dir: worker_agent_dir,
        task_status_view,
    } = config;
    agent.enable_task_status(task_status_view.clone());
    agent.publish_context_snapshot();
    // While idle, poll for late diagnostics on a 50ms timeout: publish Progress
    // only, never resume the model, never turn Ready into Running and never fake a
    // tool call.
    let mut last_poll_error: Option<String> = None;
    let mut plugin_state = PluginInstallState {
        pending: None,
        next_batch_id: 0,
        plugins: &worker_plugins,
        skills: &worker_skills,
        cwd: &worker_cwd,
        agent_dir: worker_agent_dir.as_deref(),
    };
    loop {
        let command = match receiver.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(command) => command,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let mut emit = |event| {
                    let _ = sender.send(WorkerEvent::Progress(event));
                };
                match agent.poll_lsp_diagnostics(&mut emit) {
                    Ok(()) => last_poll_error = None,
                    Err(error) => {
                        let message = format!("{error:#}");
                        if last_poll_error.as_deref() != Some(message.as_str()) {
                            last_poll_error = Some(message.clone());
                            let _ = sender.send(WorkerEvent::LspPollFailed(message));
                        }
                    }
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let started = Instant::now();
        let mut emit = |event| {
            let _ = sender.send(WorkerEvent::Progress(event));
        };
        // A successful state switch is followed by a fresh usage snapshot to keep
        // FIFO order with the action.
        let mut snapshots: Vec<WorkerEvent> = Vec::new();
        let event = match command {
            WorkerCommand::Mcp {
                action,
                keep_panel,
                cancellation,
            } => {
                let result = agent.manage_mcp(&action, &cancellation).map(|_| ());
                WorkerEvent::McpManaged {
                    result,
                    view: agent.mcp_view(),
                    show: matches!(action, pp_mcp::Action::List),
                    keep_panel,
                }
            }
            command @ (WorkerCommand::Plugin { .. }
            | WorkerCommand::PluginPrepareInstall { .. }
            | WorkerCommand::PluginCommitInstall { .. }
            | WorkerCommand::PluginCancelInstall { .. }) => {
                match handle_plugin_command(&mut agent, &mut plugin_state, command) {
                    Some(event) => event,
                    None => continue,
                }
            }
            WorkerCommand::Shell {
                command,
                call_id,
                cancellation,
            } => {
                task_status_view.clear_title();
                let result = agent.run_shell(&command, &call_id, &cancellation, &mut emit);
                let cleanup_failed = result.as_ref().is_err_and(|error| {
                    error
                        .chain()
                        .any(|cause| cause.is::<pp_core::cancellation::CleanupError>())
                });
                if sender.send(WorkerEvent::ShellCompleted(result)).is_err() || cleanup_failed {
                    break;
                }
                continue;
            }
            #[cfg(debug_assertions)]
            WorkerCommand::TestWebSearch {
                queries,
                provider,
                call_id,
                cancellation,
            } => {
                let result = crate::web_search_test::run_queries(
                    &queries,
                    &call_id,
                    &cancellation,
                    |query, id| agent.run_web_search(query, provider, id, &cancellation, &mut emit),
                );
                let cleanup_failed = result.as_ref().is_err_and(|error| {
                    error
                        .chain()
                        .any(|cause| cause.is::<pp_core::cancellation::CleanupError>())
                });
                if sender
                    .send(WorkerEvent::WebSearchCompleted(result))
                    .is_err()
                    || cleanup_failed
                {
                    break;
                }
                continue;
            }
            WorkerCommand::RunInput {
                prepared,
                cancellation,
                input,
            } => {
                let outcome = agent.run_input(&prepared, &cancellation, Some(&input), &mut emit);
                push_workflow_snapshot(&agent, &mut snapshots);
                WorkerEvent::completed(started, outcome)
            }
            WorkerCommand::Run {
                prompt,
                cancellation,
                input,
            } => {
                let outcome = agent.run(&prompt, &cancellation, Some(&input), &mut emit);
                // Plan tools may modify the workflow; sync a snapshot after the
                // terminal state.
                push_workflow_snapshot(&agent, &mut snapshots);
                WorkerEvent::completed(started, outcome)
            }
            WorkerCommand::Continue {
                cancellation,
                input,
            } => {
                let outcome = agent.continue_session(&cancellation, Some(&input), &mut emit);
                push_workflow_snapshot(&agent, &mut snapshots);
                WorkerEvent::completed(started, outcome)
            }
            WorkerCommand::Compact {
                focus,
                cancellation,
            } => {
                let result = agent.compact(focus.as_deref(), &cancellation, &mut emit);
                // Publish the final usage snapshot before the terminal event;
                // success, failure, cancellation and no-change all refresh the
                // status line.
                push_runtime_snapshot(&agent, &mut snapshots);
                WorkerEvent::Compacted(result)
            }
            WorkerCommand::Btw {
                question,
                cancellation,
            } => {
                let result = agent.ask_side_question(&question, &cancellation, &mut |delta| {
                    let _ = sender.send(WorkerEvent::BtwDelta(delta.to_owned()));
                });
                WorkerEvent::BtwCompleted(result)
            }
            command @ (WorkerCommand::SetHookEnabled { .. }
            | WorkerCommand::ReloadModels
            | WorkerCommand::UpdateCompactionPolicy { .. }
            | WorkerCommand::SyncPermissions
            | WorkerCommand::Sandbox(_)
            | WorkerCommand::SyncSandboxSettings(_)
            | WorkerCommand::SyncWebSearchSettings(_)
            | WorkerCommand::SyncTaskMaxConcurrency(_)
            | WorkerCommand::SaveDefaultThinkLevel(_)
            | WorkerCommand::SaveDefaultModel(_)
            | WorkerCommand::SaveModelRole(_, _)
            | WorkerCommand::ToggleFavoriteModel(_)
            | WorkerCommand::ApplyModelTargets
            | WorkerCommand::SwitchModel(_, _)) => {
                let mut should_break = false;
                match handle_model_and_settings_command(
                    &mut agent,
                    &sender,
                    &mut snapshots,
                    &mut should_break,
                    command,
                ) {
                    Some(event) => event,
                    None if should_break => break,
                    None => continue,
                }
            }
            command @ (WorkerCommand::Copy(_)
            | WorkerCommand::Rename(_)
            | WorkerCommand::InspectContext
            | WorkerCommand::Dump(_)
            | WorkerCommand::Reset
            | WorkerCommand::EnsureSubagents
            | WorkerCommand::ReadTree
            | WorkerCommand::NavigateTree(_)
            | WorkerCommand::DeleteSession(_)
            | WorkerCommand::Resume { .. }) => {
                handle_session_command(&mut agent, &sender, &mut snapshots, command)
            }
            command @ (WorkerCommand::EnterPlan { .. }
            | WorkerCommand::ReadPlan
            | WorkerCommand::ListPlans
            | WorkerCommand::ReadListedPlan { .. }
            | WorkerCommand::OpenListedPlan { .. }
            | WorkerCommand::RenameListedPlan { .. }
            | WorkerCommand::DeleteListedPlan { .. }
            | WorkerCommand::DeleteMissingListedPlan { .. }
            | WorkerCommand::LeavePlan { .. }
            | WorkerCommand::SavePlanAndLeave { .. }
            | WorkerCommand::ApprovePlan { .. }
            | WorkerCommand::ReviewPlan { .. }) => handle_plan_command(
                &mut agent,
                &sender,
                &mut snapshots,
                started,
                &mut emit,
                command,
            ),
        };
        snapshots.push(WorkerEvent::McpSnapshot(agent.mcp_view()));
        // Report new IDs even on task failure, before Completed.
        if let Some(id) = agent.take_session_notice()
            && sender.send(WorkerEvent::SessionStarted(id)).is_err()
        {
            break;
        }
        if sender.send(event).is_err() {
            break;
        }
        for event in snapshots {
            if sender.send(event).is_err() {
                break;
            }
        }
        agent.publish_context_snapshot();
    }
}

struct PluginInstallState<'a> {
    pending: Option<(u64, Vec<(String, pp_config::plugins::StagedInstall)>)>,
    next_batch_id: u64,
    plugins: &'a pp_config::plugins::SharedPlugins,
    skills: &'a pp_config::skills::SharedSkills,
    cwd: &'a PathBuf,
    agent_dir: Option<&'a std::path::Path>,
}

fn handle_plugin_command(
    agent: &mut Agent,
    state: &mut PluginInstallState<'_>,
    command: WorkerCommand,
) -> Option<WorkerEvent> {
    match command {
        WorkerCommand::Plugin {
            command,
            keep_panel,
            cancellation,
        } => {
            let show_panel = matches!(
                command,
                crate::commands::PluginCommand::List | crate::commands::PluginCommand::OpenTab(_)
            );
            let mut reloaded = super::PluginDependentsReload::default();
            let result = (|| -> anyhow::Result<String> {
                let mut reg = state
                    .plugins
                    .lock()
                    .map_err(|_| anyhow::anyhow!("plugin registry unavailable"))?;
                let output = crate::plugin_cli::execute_command(
                    &mut reg,
                    &command,
                    state.agent_dir,
                    |_| Ok(true),
                    &cancellation,
                )?;
                if output.mutated {
                    super::reload_plugin_dependents(
                        reg,
                        state.skills,
                        state.agent_dir,
                        state.cwd,
                        agent,
                        &cancellation,
                        &mut reloaded,
                    )?;
                }
                Ok(output.message)
            })();
            let snapshot = super::plugin_registry_snapshot(state.plugins);
            Some(WorkerEvent::PluginManaged {
                result,
                registry: snapshot,
                invocable_skills: reloaded.invocable_skills,
                file_commands: reloaded.file_commands,
                mcp_view: reloaded.mcp_view,
                hook_listing: reloaded.hook_listing,
                show_panel,
                keep_panel,
            })
        }
        WorkerCommand::PluginPrepareInstall {
            targets,
            cancellation,
        } => {
            state.pending = None;
            let mut staged_items = Vec::new();
            let mut prepared_items = Vec::new();
            let mut failed = Vec::new();
            let mut cancelled = false;
            if let Ok(mut reg) = state.plugins.lock() {
                let _ = reg.reload();
                for target in targets {
                    if cancellation.is_cancelled() {
                        cancelled = true;
                        break;
                    }
                    match reg.prepare_install(&target, &cancellation) {
                        Ok(staged) => {
                            prepared_items.push(crate::worker_bridge::PreparedPluginItem {
                                target: target.clone(),
                                summary: staged.summary.clone(),
                            });
                            staged_items.push((target, staged));
                        }
                        Err(error) => {
                            if error.is::<pp_core::cancellation::Cancelled>() {
                                cancelled = true;
                                break;
                            }
                            failed.push((target, format!("{error:#}")));
                        }
                    }
                }
            } else {
                failed.push((
                    "registry".to_owned(),
                    "plugin registry unavailable".to_owned(),
                ));
            }
            let snapshot = super::plugin_registry_snapshot(state.plugins);
            if cancelled {
                drop(staged_items);
                Some(WorkerEvent::PluginManaged {
                    result: Err(pp_core::cancellation::Cancelled.into()),
                    registry: snapshot,
                    invocable_skills: None,
                    file_commands: None,
                    mcp_view: None,
                    hook_listing: None,
                    show_panel: false,
                    keep_panel: true,
                })
            } else {
                let batch_id = if staged_items.is_empty() {
                    0
                } else {
                    state.next_batch_id = state.next_batch_id.wrapping_add(1).max(1);
                    state.pending = Some((state.next_batch_id, staged_items));
                    state.next_batch_id
                };
                Some(WorkerEvent::PluginInstallPrepared {
                    batch_id,
                    items: prepared_items,
                    failed,
                    registry: snapshot,
                })
            }
        }
        WorkerCommand::PluginCommitInstall {
            batch_id,
            cancellation,
        } => {
            let mut reloaded = super::PluginDependentsReload::default();
            let staged_batch = state
                .pending
                .take()
                .filter(|(id, _)| *id == batch_id)
                .map(|(_, items)| items)
                .unwrap_or_default();
            let result = (|| -> anyhow::Result<String> {
                anyhow::ensure!(
                    !staged_batch.is_empty(),
                    "No staged plugin installation pending"
                );
                let mut reg = state
                    .plugins
                    .lock()
                    .map_err(|_| anyhow::anyhow!("plugin registry unavailable"))?;
                let mut installed_names = Vec::new();
                for (_, staged) in staged_batch {
                    let installed = reg.commit_install(staged, &cancellation)?;
                    if let Some(dir) = state.agent_dir {
                        crate::plugin_cli::sync_enabled_plugin_resources(
                            &installed,
                            dir,
                            &cancellation,
                        )?;
                    }
                    installed_names.push(installed.name);
                }
                super::reload_plugin_dependents(
                    reg,
                    state.skills,
                    state.agent_dir,
                    state.cwd,
                    agent,
                    &cancellation,
                    &mut reloaded,
                )?;
                Ok(format!(
                    "Installed and enabled plugin(s): {}",
                    installed_names.join(", ")
                ))
            })();
            let snapshot = super::plugin_registry_snapshot(state.plugins);
            Some(WorkerEvent::PluginManaged {
                result,
                registry: snapshot,
                invocable_skills: reloaded.invocable_skills,
                file_commands: reloaded.file_commands,
                mcp_view: reloaded.mcp_view,
                hook_listing: reloaded.hook_listing,
                show_panel: false,
                keep_panel: true,
            })
        }
        WorkerCommand::PluginCancelInstall { batch_id } => {
            if state
                .pending
                .as_ref()
                .is_some_and(|(id, _)| *id == batch_id)
            {
                state.pending = None;
            }
            None
        }
        _ => unreachable!("non-plugin command passed to handle_plugin_command"),
    }
}

fn handle_model_and_settings_command(
    agent: &mut Agent,
    sender: &mpsc::SyncSender<WorkerEvent>,
    snapshots: &mut Vec<WorkerEvent>,
    should_break: &mut bool,
    command: WorkerCommand,
) -> Option<WorkerEvent> {
    let event = match command {
        WorkerCommand::SetHookEnabled { id, enabled } => {
            WorkerEvent::HookSaved(agent.set_hook_enabled(&id, enabled))
        }
        WorkerCommand::ReloadModels => WorkerEvent::ModelsReloaded(
            agent
                .reload_models()
                .and_then(|()| crate::ModelListing::from_agent(agent)),
        ),
        WorkerCommand::UpdateCompactionPolicy {
            auto_compact,
            threshold_percent,
        } => {
            agent.set_compaction_policy(auto_compact, threshold_percent);
            if let Some(event) = usage_snapshot(agent)
                && sender.send(event).is_err()
            {
                *should_break = true;
                return None;
            }
            agent.publish_context_snapshot();
            return None;
        }
        WorkerCommand::SyncPermissions => {
            if let Err(error) = agent.sync_permission_mode() {
                tracing::warn!(
                    error = %error,
                    "failed to sync tools and instructions after permission update"
                );
            }
            agent.publish_context_snapshot();
            return None;
        }
        WorkerCommand::Sandbox(mode) => {
            let result = match mode {
                Some(target) => agent
                    .set_sandbox_override(Some(target))
                    .map(|()| (agent.sandbox_status(), true)),
                None => Ok((agent.sandbox_status(), false)),
            };
            WorkerEvent::SandboxStatus(result)
        }
        WorkerCommand::SyncSandboxSettings(mode) => {
            if let Err(error) = agent.update_sandbox_mode_from_settings(mode) {
                tracing::warn!(
                    error = %error,
                    "failed to refresh instructions after sandbox setting update"
                );
            }
            return None;
        }
        WorkerCommand::SyncWebSearchSettings(web_search) => {
            if let Err(error) = agent.update_web_search_settings(web_search) {
                tracing::warn!(
                    error = %error,
                    "failed to refresh instructions after webSearch setting update"
                );
            }
            return None;
        }
        WorkerCommand::SyncTaskMaxConcurrency(max_concurrency) => {
            if let Err(error) = agent.update_task_max_concurrency(max_concurrency) {
                tracing::warn!(
                    error = %error,
                    "failed to refresh instructions after task.max_concurrency update"
                );
            }
            return None;
        }
        WorkerCommand::SaveDefaultThinkLevel(level) => {
            let result = agent.save_default_think_level(level).map(|()| level);
            if result.is_ok() {
                // The preference is committed; snapshot read failures are reported
                // separately through ModelsReloaded rather than disguising a save
                // as a failure.
                snapshots.push(WorkerEvent::ModelsReloaded(
                    crate::ModelListing::from_agent(agent),
                ));
            }
            WorkerEvent::DefaultThinkLevelSaved(result)
        }
        WorkerCommand::SaveDefaultModel(reference) => {
            let result = agent.save_default_model(&reference).map(|()| reference);
            if result.is_ok() {
                let event = follow_default_model(agent, snapshots);
                snapshots.insert(0, event);
                snapshots.push(WorkerEvent::ModelsReloaded(
                    crate::ModelListing::from_agent(agent),
                ));
            }
            WorkerEvent::DefaultModelSaved(result)
        }
        WorkerCommand::SaveModelRole(role, assignment) => {
            let result = agent.save_model_role(role, assignment).map(|()| {
                (
                    agent.model_roles().clone(),
                    agent.default_model_reference().to_owned(),
                    agent.default_think_level(),
                )
            });
            if result.is_ok() && role == pp_config::config::ModelRole::Default {
                let event = follow_default_model(agent, snapshots);
                snapshots.insert(0, event);
            }
            WorkerEvent::ModelRolesSaved(result)
        }
        WorkerCommand::ToggleFavoriteModel(reference) => {
            WorkerEvent::FavoriteModelsSaved(agent.toggle_favorite_model(&reference))
        }
        WorkerCommand::ApplyModelTargets => {
            let _ = agent.apply_runtime_models();
            WorkerEvent::model_state(agent)
        }
        WorkerCommand::SwitchModel(reference, effort) => {
            let result = agent
                .reload_models()
                .and_then(|()| agent.switch_model_selection(&reference, effort))
                .map(|()| (agent.current_model().clone(), agent.think_level()));
            if result.is_ok() {
                push_runtime_snapshot(agent, snapshots);
            }
            WorkerEvent::ModelSwitched(result)
        }
        _ => unreachable!("non-model/settings command passed to handle_model_and_settings_command"),
    };
    Some(event)
}

fn handle_session_command(
    agent: &mut Agent,
    sender: &mpsc::SyncSender<WorkerEvent>,
    snapshots: &mut Vec<WorkerEvent>,
    command: WorkerCommand,
) -> WorkerEvent {
    match command {
        WorkerCommand::Copy(mode) => {
            let result = agent.latest_assistant_text().and_then(|text| {
                let Some(text) = text else {
                    anyhow::bail!("No assistant response available to copy.");
                };
                let (payload, blocks) = crate::commands::select_copy_payload(mode, &text)?;
                Ok((mode, payload, blocks))
            });
            WorkerEvent::CopiedText(result)
        }
        WorkerCommand::Rename(Some(name)) => WorkerEvent::SessionRenamed {
            requested: true,
            result: agent.rename_session(&name).map(Some),
        },
        WorkerCommand::Rename(None) => WorkerEvent::SessionRenamed {
            requested: false,
            result: Ok(agent.session_title().map(str::to_owned)),
        },
        WorkerCommand::InspectContext => WorkerEvent::ContextInspected(agent.diagnose_context()),
        WorkerCommand::Dump(mode) => WorkerEvent::Dumped(agent.dump(mode)),
        WorkerCommand::Reset => {
            agent.reset();
            push_runtime_snapshot(agent, snapshots);
            WorkerEvent::Reset
        }
        // The binding writes into the slot shared by agent and UI; success needs
        // no extra event payload.
        WorkerCommand::EnsureSubagents => WorkerEvent::SubagentsEnsured(agent.ensure_subagents()),
        WorkerCommand::ReadTree => WorkerEvent::TreeRead(agent.session_tree()),
        WorkerCommand::NavigateTree(id) => {
            let result = agent.navigate_tree(&id);
            if result.is_ok() {
                if let Err(error) = agent.ensure_subagents() {
                    tracing::warn!(
                        error = %error,
                        "failed to preload subagent root after tree navigation"
                    );
                }
                push_runtime_snapshot(agent, snapshots);
            }
            WorkerEvent::TreeNavigated(result)
        }
        WorkerCommand::DeleteSession(id) => {
            WorkerEvent::SessionDeleted(agent.delete_saved_session(&id))
        }
        WorkerCommand::Resume { id, cancellation } => {
            let result = agent.resume(&id, &cancellation);
            match result {
                Ok(preparation) => {
                    if let Err(error) = agent.ensure_subagents() {
                        tracing::warn!(
                            error = %error,
                            "failed to preload subagent root after resume"
                        );
                    }
                    let prepared = publish_prepared(sender, agent, preparation, &cancellation);
                    WorkerEvent::SessionResumed(match prepared {
                        Ok(()) => Ok(ResumeState { id }),
                        Err(error) => Err(error),
                    })
                }
                Err(error) => WorkerEvent::SessionResumed(Err(error)),
            }
        }
        _ => unreachable!("non-session command passed to handle_session_command"),
    }
}

fn handle_plan_command(
    agent: &mut Agent,
    sender: &mpsc::SyncSender<WorkerEvent>,
    snapshots: &mut Vec<WorkerEvent>,
    started: Instant,
    emit: &mut dyn FnMut(pp_core::events::AgentEvent),
    command: WorkerCommand,
) -> WorkerEvent {
    match command {
        WorkerCommand::EnterPlan { cancellation } => {
            let result = agent.enter_plan(&cancellation);
            snapshots.push(WorkerEvent::model_state(agent));
            if result.is_ok() {
                if let Some(event) = usage_snapshot(agent) {
                    snapshots.push(event);
                }
            } else {
                // A failed transition may still have persisted Plan; publish the
                // real mode so a fake EXEC is never shown.
                publish_transition_failure(agent, snapshots);
            }
            WorkerEvent::WorkflowChanged(result)
        }
        WorkerCommand::ReadPlan => WorkerEvent::PlanRead(agent.read_plan()),
        WorkerCommand::ListPlans => WorkerEvent::PlansListed(agent.list_plans()),
        WorkerCommand::ReadListedPlan { id } => {
            WorkerEvent::ListedPlanRead(agent.read_listed_plan(&id))
        }
        WorkerCommand::OpenListedPlan {
            selection,
            intent,
            cancellation,
        } => {
            let result = agent.open_listed_plan(&selection, intent, &cancellation);
            if result.is_ok() {
                push_runtime_snapshot(agent, snapshots);
            }
            WorkerEvent::ListedPlanOpened(result)
        }
        WorkerCommand::RenameListedPlan {
            selection,
            file_name,
        } => WorkerEvent::ListedPlanRenamed(agent.rename_listed_plan(selection, file_name)),
        WorkerCommand::DeleteListedPlan { selection } => {
            let result = agent.delete_listed_plan(selection);
            push_workflow_snapshot(agent, snapshots);
            WorkerEvent::ListedPlanDeleted(result)
        }
        WorkerCommand::DeleteMissingListedPlan { id, path } => {
            let result = agent.delete_missing_listed_plan(&id, &path);
            push_workflow_snapshot(agent, snapshots);
            WorkerEvent::ListedPlanDeleted(result)
        }
        command @ (WorkerCommand::LeavePlan { .. } | WorkerCommand::SavePlanAndLeave { .. }) => {
            let (result, cancellation) = match command {
                WorkerCommand::LeavePlan {
                    cancellation,
                    discard_plan_id,
                    target_permission,
                } => (
                    agent.leave_plan_to_permission(
                        &cancellation,
                        discard_plan_id.as_deref(),
                        target_permission,
                    ),
                    cancellation,
                ),
                WorkerCommand::SavePlanAndLeave {
                    token,
                    cancellation,
                    input,
                } => (
                    agent.save_plan_and_leave(token, &input, &cancellation),
                    cancellation,
                ),
                _ => unreachable!(),
            };
            match result {
                Ok(preparation) => {
                    match publish_prepared(sender, agent, preparation, &cancellation) {
                        Ok(()) => WorkerEvent::WorkflowChanged(Ok(agent.workflow().clone())),
                        Err(error) => {
                            publish_transition_failure(agent, snapshots);
                            WorkerEvent::WorkflowChanged(Err(error))
                        }
                    }
                }
                Err(error) => {
                    publish_transition_failure(agent, snapshots);
                    WorkerEvent::WorkflowChanged(Err(error))
                }
            }
        }
        WorkerCommand::ApprovePlan {
            token,
            context,
            cancellation,
            input,
        } => match agent.approve_plan(token, context, &input, &cancellation, emit) {
            Ok(preparation) => match publish_prepared(sender, agent, preparation, &cancellation) {
                // Model execution starts only after the UI acknowledges.
                Ok(()) => {
                    let outcome = agent.run_approved_plan(&cancellation, &input, emit);
                    push_workflow_snapshot(agent, snapshots);
                    WorkerEvent::completed(started, outcome)
                }
                Err(error) => {
                    publish_transition_failure(agent, snapshots);
                    WorkerEvent::WorkflowChanged(Err(error))
                }
            },
            Err(error) => {
                // An approval failure may already have imported new revisions
                // inside the worker (plan change).
                publish_transition_failure(agent, snapshots);
                WorkerEvent::WorkflowChanged(Err(error))
            }
        },
        WorkerCommand::ReviewPlan {
            token,
            cancellation,
            input,
        } => {
            // Review progress uses its own event stream; no regular Progress or
            // usage snapshot is published.
            let mut review_emit = |event| {
                let _ = sender.send(WorkerEvent::ReviewProgress(event));
            };
            let result = agent.review_plan(token, &input, &cancellation, &mut review_emit);
            // On success the report is already registered by write_workflow;
            // failure/cancellation keeps the old report. Snapshot correction of
            // the display grants no new permission.
            push_workflow_snapshot(agent, snapshots);
            WorkerEvent::PlanReviewed(result)
        }
        _ => unreachable!("non-plan command passed to handle_plan_command"),
    }
}

fn follow_default_model(agent: &mut Agent, snapshots: &mut Vec<WorkerEvent>) -> WorkerEvent {
    match agent.follow_default_model() {
        Ok(changed) => {
            if changed && let Some(usage) = usage_snapshot(agent) {
                snapshots.push(usage);
            }
            WorkerEvent::model_state(agent)
        }
        Err(error) => WorkerEvent::DefaultModelApplyFailed(error),
    }
}
