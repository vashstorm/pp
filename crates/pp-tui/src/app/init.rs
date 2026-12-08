use crate::{
    Agent, App, Context, EscapeTap, InputQueue, Instant, Level, Path, Result, ResumeState, State,
    ThinkLevel, Transcript, WorkerCommand, WorkerEvent, WorkflowState, commands, editor, files,
    mpsc, publish_prepared, publish_transition_failure, push_runtime_snapshot,
    push_workflow_snapshot, request_ask, skills, statusline, thread, usage_snapshot,
};
use std::collections::BTreeMap;

impl App {
    #[cfg(test)]
    pub(crate) fn new(agent: Result<Agent>) -> Result<Self> {
        let skills = pp_config::skills::Skills::default().shared();
        // Every App gets its own history.db: the real HOME is never read and temporary
        // stores are never shared.
        let dir = tempfile::tempdir()?;
        let history_path = dir.path().join("history.db");
        let mut app = Self::new_with_skills(
            agent,
            skills,
            commands::FileCommands::default(),
            Path::new("."),
            Some(history_path),
        )?;
        app.history_dir = Some(dir);
        Ok(app)
    }

    #[cfg(test)]
    pub(crate) fn new_with_skills(
        agent: Result<Agent>,
        skills: pp_config::skills::SharedSkills,
        file_commands: commands::FileCommands,
        cwd: &Path,
        history_path: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        Self::new_with_sources(
            agent,
            skills,
            pp_config::plugins::PluginRegistry::empty().shared(),
            file_commands,
            cwd,
            history_path,
        )
    }

    pub(crate) fn new_with_sources(
        agent: Result<Agent>,
        skills: pp_config::skills::SharedSkills,
        plugins: pp_config::plugins::SharedPlugins,
        file_commands: commands::FileCommands,
        cwd: &Path,
        history_path: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        let invocable_skills = skills
            .lock()
            .map(|guard| guard.invocable_skills())
            .unwrap_or_default();
        let mut app = Self {
            stream: Default::default(),
            review_stream: Default::default(),
            renderer: None,
            model_control: None,
            model_revision: 0,
            pending_model: None,
            current_source: None,
            override_selection: None,
            pending_think: None,
            auth_worker: super::super::auth::Worker::new()?,
            stats_worker: None,
            auth_panel: None,
            auth_cancellation: None,
            auth_pending: false,
            bootstrap: None,
            model_refresh_pending: false,
            native_render: false,
            normal_snapshot: None,
            todo_panel: Default::default(),
            history_browser: false,
            jump_to_bottom_area: None,
            conversation: Transcript::with_read_preview(
                agent.as_ref().is_ok_and(Agent::read_tool_result_preview),
            )
            .with_cwd(cwd),
            show_welcome: true,
            input: editor(),
            resources: Default::default(),
            image_view: crate::images::View::new()?,
            input_limits: agent
                .as_ref()
                .map_or_else(|_| Default::default(), Agent::input_limits),
            shell_mode: false,
            input_history: Vec::new(),
            history_index: None,
            history_draft: None,
            history_worker: None,
            history_cwd: cwd.to_path_buf(),
            history_oldest_id: None,
            history_has_more: false,
            history_page_pending: None,
            history_request_id: 0,
            history_waiting_up: false,
            history_failure_notified: false,
            session_generation: 0,
            #[cfg(test)]
            history_dir: None,
            state: State::Unavailable,
            permission: pp_permission::Gate::new(),
            sandbox: std::sync::Arc::new(pp_sandbox::Sandbox::disabled()),
            permission_mode: None,
            permission_worker: None,
            pending_permission_after_plan_leave: None,
            next_shell_id: 0,
            active_cancellation: None,
            input_queue: InputQueue::default(),
            queue_paused: false,
            queue_menu: false,
            queue_menu_revision: None,
            queue_snapshot: None,
            ask_panel: None,
            ask_reply: None,
            desktop_notifications: Default::default(),
            ask_id: None,
            ask_cancellation: None,
            commands: None,
            events: None,
            #[cfg(debug_assertions)]
            mock_worker: None,
            #[cfg(debug_assertions)]
            mock_saved: None,
            #[cfg(debug_assertions)]
            web_search_worker: None,
            unavailable: None,
            choices: Vec::new(),
            current_model: None,
            default_model_reference: None,
            favorite_models: Vec::new(),
            model_usage: BTreeMap::new(),
            think_level: ThinkLevel::None,
            default_think_level: ThinkLevel::default(),
            menu: None,
            menu_dismissed: false,
            model_picker_draft: None,
            model_panel: None,
            model_roles: Default::default(),
            secondary_status: None,
            shared_skills: skills.clone(),
            invocable_skills,
            skill_worker: skills::Worker::new_with_plugins(skills, Some(plugins.clone()))?,
            skills_pending: false,
            cached_skills: None,
            plugins,
            plugin_panel: None,
            pending_plugin_tab: None,
            auto_bootstrap_official: !cfg!(test),
            hook_listing: Err("Hook configuration is unavailable.".into()),
            theme: super::super::themes::current_theme(),
            icons: super::super::themes::current_icons(),
            tool_style: super::super::themes::current_tool_style(),
            external_editor: None,
            settings_path: None,
            logging: None,
            settings_worker: super::super::settings::Worker::new()?,
            cached_settings: None,
            pending_max_fps: None,
            themes_worker: super::super::themes::Worker::new()?,
            settings_view: None,
            first_setting: None,
            session_panel: None,
            tree_panel: None,
            context_panel: None,
            help_panel: None,
            context_snapshot: None,
            plan_list_panel: None,
            plan_list_pending: None,
            pending_clipboard_path: None,
            pending_external_edit: None,
            plan_dir: None,
            plan_edit_error: None,
            plan_reenter_standby: false,
            plan_leave_confirmation: None,
            escape_tap: EscapeTap::default(),
            session_id: None,
            usage: None,
            token_speed: statusline::TokenSpeed::default(),
            retry_notice: pp_tui_render::retry_notice::RetryNotice::new(true),
            mcp_tip: Vec::new(),
            mcp_tip_dismissed: false,
            task_status_view: Default::default(),
            task_status: None,
            cost_display: Default::default(),
            lsp_cleanup: None,
            mcp_view: Default::default(),
            mcp_panel: None,
            btw_panel: None,
            clipboard_copy_reply: None,
            background_cleanup: None,
            subagent_panel: None,
            subagent_autowake: false,
            subagent_status: None,
            subagent_control: Default::default(),
            hub_worker: None,
            hub_root_epoch: 0,
            hub_view_epoch: 0,
            hub_request: 0,
            hub_bound: None,
            hub_attached: false,
            hub_projection: Default::default(),
            hub_preload_error: None,
            hub_sends: BTreeMap::new(),
            child_drafts: Default::default(),
            file_commands,
            file_worker: files::Worker::new(cwd)?,
            file_paths: Vec::new(),
            file_directory: String::new(),
            file_query: None,
            files_pending: false,
            file_scan_root: String::new(),
            workflow: WorkflowState::default(),
            plan_panel: None,
            reopen_plan_after_discussion: false,
            plan_progress: (0, 0),
            resume_note: None,
            plan_retry_enter: false,
            plan_after_enter: None,
            review_transcript: None,
            plan_review_pending: None,
        };
        // Resuming history rebuilds Transcript, so startup diagnostics must be appended after
        // installation finishes.
        let history_error = app.start_history(history_path);
        pp_core::logging::perf::mark("history_started");
        match agent {
            Ok(agent) => app.install_agent(agent)?,
            Err(error) => {
                let error = format!("{error:#}");
                app.notify(
                    Level::Error,
                    format!(
                        "{error}\nConfiguration unavailable; model tasks are disabled. Use /login to authorize a subscription, or fix the config files. /quit still exits cleanly."
                    ),
                );
                app.unavailable = Some(error);
            }
        }
        if let Some(message) = history_error {
            app.notify(Level::Error, message);
        }
        Ok(app)
    }
    pub(crate) fn install_agent(&mut self, mut agent: Agent) -> Result<()> {
        let control = pp_runtime::model_control::Service::start(agent.models())?;
        agent.runtime_models = Some(pp_runtime::model_control::Binding::main(
            control.registry.clone(),
        ));
        self.model_control = Some(control);
        self.context_snapshot = Some(agent.observe_context());
        self.model_revision = 0;
        self.pending_model = None;
        self.pending_think = None;
        self.conversation
            .set_bash_timeout(agent.bash_timeout_seconds());
        self.plan_dir = Some(agent.plan_dir().to_path_buf());
        // The replay, model fields and MCP view must be read before the agent moves into the
        // worker.
        let session_id = agent.session_id().map(str::to_owned);
        let replay = agent.take_replay();
        let current_model = agent.current_model().clone();
        let think_level = agent.think_level();
        let default_think_level = agent.default_think_level();
        let model_source = agent.model_source();
        let override_selection = agent.models().override_selection();
        // The LSP cleanup handle and Registry must be obtained before the Agent moves into
        // the worker; the Registry clone only shares clients and takes no stop ownership.
        let lsp_cleanup = agent.lsp_cleanup();
        let lsp_registry = agent.lsp_registry();
        self.mcp_view = agent.mcp_view();
        self.hook_listing = Ok(agent.hook_listing());
        // Background connect failures are shown uniformly by the multi-line MCP tip on the
        // welcome page, so a race never pops a dialog over it; configuration diagnostics
        // (for example invalid entries) are still reported as startup errors.
        let mut startup_errors = self.mcp_view.diagnostics.clone();
        startup_errors.extend(agent.hook_diagnostics().iter().cloned());
        if let Ok(guard) = self.plugins.lock() {
            startup_errors.extend(guard.diagnostics().iter().cloned());
        }
        if let Some(warning) = agent.sandbox_status().warning() {
            tracing::warn!(event = "sandbox_unavailable", %warning);
            startup_errors.push(warning);
        }
        self.permission = agent.permission_gate();
        self.sandbox = agent.sandbox();
        let permission_mode = self.permission.snapshot();
        self.background_cleanup = Some(agent.background_cleanup());
        self.choices = agent.model_choices();
        self.favorite_models = agent.favorite_models();
        // The first install has no old snapshot to keep; a read failure keeps an empty cache
        // and reports separately without blocking model tasks.
        match agent.model_usage() {
            Ok(usage) => self.model_usage = usage,
            Err(error) => startup_errors.push(format!("Could not load model usage: {error:#}")),
        }
        self.model_roles = agent.model_roles();
        self.default_model_reference = Some(agent.default_model_reference());
        let (commands, receiver) = mpsc::channel();
        let (sender, events) = mpsc::sync_channel(256);
        let warm_events = sender.clone();
        self.subagent_control = agent.subagent_control.clone();
        let dialog_lock = std::sync::Arc::new(pp_core::interaction::DialogQueue::default());
        let ask_lock = dialog_lock.clone();
        let ask_events = sender.clone();
        agent.set_ask_handler(Box::new(move |request, cancellation| {
            let _guard = crate::dialog_guard(&ask_lock, cancellation)?;
            request_ask(
                &ask_events,
                crate::worker_bridge::DialogOrigin::Ask,
                request,
                cancellation,
            )
        }));
        let permission_events = sender.clone();
        agent.set_permission_handler(Box::new(move |request, token| {
            let _guard = crate::dialog_guard(&dialog_lock, token)?;
            super::permissions::request_permission(&permission_events, request, token)
        }));
        agent.ensure_subagents()?;
        let usage = agent.context_usage().ok();
        // Go through set_workflow's single entry point: a resumed plan body must seed the
        // progress cache, otherwise an unchanged body is not recomputed for /plan view and
        // the title stays at 0/0.
        self.set_workflow(agent.workflow().clone());
        let task_status_view = self.task_status_view.clone();
        let worker_plugins = self.plugins.clone();
        let worker_skills = self.shared_skills.clone();
        let worker_cwd = self.history_cwd.clone();
        let worker_agent_dir = agent
            .models()
            .catalog_snapshot()
            .mcp_path()
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .map(Path::to_path_buf);
        // Deliberately detached: quitting must not wait for HTTP or foreground tools.
        thread::Builder::new()
            .name("pp-agent".into())
            .spawn(move || {
                agent.enable_task_status(task_status_view.clone());
                agent.publish_context_snapshot();
                // While idle, poll for late diagnostics on a 50ms timeout: publish Progress
                // only, never resume the model, never turn Ready into Running and never fake a
                // tool call.
                let mut last_poll_error: Option<String> = None;
                let mut pending_plugin_installs: Option<(
                    u64,
                    Vec<(String, pp_config::plugins::StagedInstall)>,
                )> = None;
                let mut next_plugin_batch_id: u64 = 0;
                loop {
                    let command = match receiver.recv_timeout(std::time::Duration::from_millis(50))
                    {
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
                            cancellation,
                        } => {
                            let result = agent.manage_mcp(&action, &cancellation).map(|_| ());
                            WorkerEvent::McpManaged {
                                result,
                                view: agent.mcp_view(),
                                show: matches!(action, pp_mcp::Action::List),
                            }
                        }
                        WorkerCommand::Plugin {
                            command,
                            keep_panel,
                            cancellation,
                        } => {
                            let show_panel = matches!(
                                command,
                                crate::commands::PluginCommand::List
                                    | crate::commands::PluginCommand::OpenTab(_)
                            );
                            let mut invocable_skills = None;
                            let mut file_commands = None;
                            let mut mcp_view = None;
                            let mut hook_listing = None;
                            let result = (|| -> anyhow::Result<String> {
                                let mut reg = worker_plugins
                                    .lock()
                                    .map_err(|_| anyhow::anyhow!("plugin registry unavailable"))?;
                                let output = crate::plugin_cli::execute_command(
                                    &mut reg,
                                    &command,
                                    worker_agent_dir.as_deref(),
                                    |_| Ok(true),
                                    &cancellation,
                                )?;
                                if output.mutated {
                                    reload_plugin_dependents(
                                        reg,
                                        &worker_skills,
                                        worker_agent_dir.as_deref(),
                                        &worker_cwd,
                                        &mut agent,
                                        &cancellation,
                                        &mut invocable_skills,
                                        &mut file_commands,
                                        &mut mcp_view,
                                        &mut hook_listing,
                                    )?;
                                }
                                Ok(output.message)
                            })();
                            let snapshot = worker_plugins
                                .lock()
                                .map(|guard| guard.clone())
                                .unwrap_or_default();
                            WorkerEvent::PluginManaged {
                                result,
                                registry: snapshot,
                                invocable_skills,
                                file_commands,
                                mcp_view,
                                hook_listing,
                                show_panel,
                                keep_panel,
                            }
                        }
                        WorkerCommand::PluginPrepareInstall {
                            targets,
                            cancellation,
                        } => {
                            pending_plugin_installs = None;
                            let mut staged_items = Vec::new();
                            let mut prepared_items = Vec::new();
                            let mut failed = Vec::new();
                            let mut cancelled = false;
                            if let Ok(mut reg) = worker_plugins.lock() {
                                let _ = reg.reload();
                                for target in targets {
                                    if cancellation.is_cancelled() {
                                        cancelled = true;
                                        break;
                                    }
                                    match reg.prepare_install(&target, &cancellation) {
                                        Ok(staged) => {
                                            prepared_items.push(
                                                crate::worker_bridge::PreparedPluginItem {
                                                    target: target.clone(),
                                                    summary: staged.summary.clone(),
                                                },
                                            );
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
                            let snapshot = worker_plugins
                                .lock()
                                .map(|guard| guard.clone())
                                .unwrap_or_default();
                            if cancelled {
                                drop(staged_items);
                                WorkerEvent::PluginManaged {
                                    result: Err(pp_core::cancellation::Cancelled.into()),
                                    registry: snapshot,
                                    invocable_skills: None,
                                    file_commands: None,
                                    mcp_view: None,
                                    hook_listing: None,
                                    show_panel: false,
                                    keep_panel: true,
                                }
                            } else {
                                let batch_id = if staged_items.is_empty() {
                                    0
                                } else {
                                    next_plugin_batch_id =
                                        next_plugin_batch_id.wrapping_add(1).max(1);
                                    pending_plugin_installs =
                                        Some((next_plugin_batch_id, staged_items));
                                    next_plugin_batch_id
                                };
                                WorkerEvent::PluginInstallPrepared {
                                    batch_id,
                                    items: prepared_items,
                                    failed,
                                    registry: snapshot,
                                }
                            }
                        }
                        WorkerCommand::PluginCommitInstall {
                            batch_id,
                            cancellation,
                        } => {
                            let mut invocable_skills = None;
                            let mut file_commands = None;
                            let mut mcp_view = None;
                            let mut hook_listing = None;
                            let staged_batch = pending_plugin_installs
                                .take()
                                .filter(|(id, _)| *id == batch_id)
                                .map(|(_, items)| items)
                                .unwrap_or_default();
                            let result = (|| -> anyhow::Result<String> {
                                anyhow::ensure!(
                                    !staged_batch.is_empty(),
                                    "No staged plugin installation pending"
                                );
                                let mut reg = worker_plugins
                                    .lock()
                                    .map_err(|_| anyhow::anyhow!("plugin registry unavailable"))?;
                                let mut installed_names = Vec::new();
                                for (_, staged) in staged_batch {
                                    let installed = reg.commit_install(staged, &cancellation)?;
                                    if let Some(dir) = worker_agent_dir.as_deref() {
                                        crate::plugin_cli::sync_enabled_plugin_resources(
                                            &installed,
                                            dir,
                                            &cancellation,
                                        )?;
                                    }
                                    installed_names.push(installed.name);
                                }
                                reload_plugin_dependents(
                                    reg,
                                    &worker_skills,
                                    worker_agent_dir.as_deref(),
                                    &worker_cwd,
                                    &mut agent,
                                    &cancellation,
                                    &mut invocable_skills,
                                    &mut file_commands,
                                    &mut mcp_view,
                                    &mut hook_listing,
                                )?;
                                Ok(format!(
                                    "Installed and enabled plugin(s): {}",
                                    installed_names.join(", ")
                                ))
                            })();
                            let snapshot = worker_plugins
                                .lock()
                                .map(|guard| guard.clone())
                                .unwrap_or_default();
                            WorkerEvent::PluginManaged {
                                result,
                                registry: snapshot,
                                invocable_skills,
                                file_commands,
                                mcp_view,
                                hook_listing,
                                show_panel: false,
                                keep_panel: true,
                            }
                        }
                        WorkerCommand::PluginCancelInstall { batch_id } => {
                            if pending_plugin_installs
                                .as_ref()
                                .is_some_and(|(id, _)| *id == batch_id)
                            {
                                pending_plugin_installs = None;
                            }
                            continue;
                        }
                        WorkerCommand::SetHookEnabled { id, enabled } => {
                            WorkerEvent::HookSaved(agent.set_hook_enabled(&id, enabled))
                        }
                        WorkerCommand::ReloadModels => WorkerEvent::ModelsReloaded(
                            agent
                                .reload_models()
                                .and_then(|()| crate::ModelListing::from_agent(&agent)),
                        ),
                        WorkerCommand::Shell {
                            command,
                            call_id,
                            cancellation,
                        } => {
                            task_status_view.clear_title();
                            let result =
                                agent.run_shell(&command, &call_id, &cancellation, &mut emit);
                            let cleanup_failed = result.as_ref().is_err_and(|error| {
                                error
                                    .chain()
                                    .any(|cause| cause.is::<pp_core::cancellation::CleanupError>())
                            });
                            if sender.send(WorkerEvent::ShellCompleted(result)).is_err()
                                || cleanup_failed
                            {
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
                                |query, id| {
                                    agent.run_web_search(
                                        query,
                                        provider,
                                        id,
                                        &cancellation,
                                        &mut emit,
                                    )
                                },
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
                            let outcome =
                                agent.run_input(&prepared, &cancellation, Some(&input), &mut emit);
                            push_workflow_snapshot(&agent, &mut snapshots);
                            WorkerEvent::completed(started, outcome)
                        }
                        WorkerCommand::Run {
                            prompt,
                            cancellation,
                            input,
                        } => {
                            let outcome =
                                agent.run(&prompt, &cancellation, Some(&input), &mut emit);
                            // Plan tools may modify the workflow; sync a snapshot after the
                            // terminal state.
                            push_workflow_snapshot(&agent, &mut snapshots);
                            WorkerEvent::completed(started, outcome)
                        }
                        WorkerCommand::Continue {
                            cancellation,
                            input,
                        } => {
                            let outcome =
                                agent.continue_session(&cancellation, Some(&input), &mut emit);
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
                            let result =
                                agent.ask_side_question(&question, &cancellation, &mut |delta| {
                                    let _ = sender.send(WorkerEvent::BtwDelta(delta.to_owned()));
                                });
                            WorkerEvent::BtwCompleted(result)
                        }
                        WorkerCommand::Copy(mode) => {
                            let result = agent.latest_assistant_text().and_then(|text| {
                                let Some(text) = text else {
                                    anyhow::bail!("No assistant response available to copy.");
                                };
                                let (payload, blocks) =
                                    crate::commands::select_copy_payload(mode, &text)?;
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
                        WorkerCommand::UpdateCompactionPolicy {
                            auto_compact,
                            threshold_percent,
                        } => {
                            agent.set_compaction_policy(auto_compact, threshold_percent);
                            if let Some(event) = usage_snapshot(&agent)
                                && sender.send(event).is_err()
                            {
                                break;
                            }
                            agent.publish_context_snapshot();
                            continue;
                        }
                        WorkerCommand::SyncPermissions => {
                            if let Err(error) = agent.sync_permission_mode() {
                                tracing::warn!(
                                    error = %error,
                                    "failed to sync tools and instructions after permission update"
                                );
                            }
                            agent.publish_context_snapshot();
                            continue;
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
                            continue;
                        }
                        WorkerCommand::SyncWebSearchSettings(web_search) => {
                            if let Err(error) = agent.update_web_search_settings(web_search) {
                                tracing::warn!(
                                    error = %error,
                                    "failed to refresh instructions after webSearch setting update"
                                );
                            }
                            continue;
                        }
                        WorkerCommand::SyncTaskMaxConcurrency(max_concurrency) => {
                            if let Err(error) = agent.update_task_max_concurrency(max_concurrency) {
                                tracing::warn!(
                                    error = %error,
                                    "failed to refresh instructions after task.max_concurrency update"
                                );
                            }
                            continue;
                        }
                        WorkerCommand::InspectContext => {
                            WorkerEvent::ContextInspected(agent.diagnose_context())
                        }
                        WorkerCommand::Dump(mode) => WorkerEvent::Dumped(agent.dump(mode)),
                        WorkerCommand::Reset => {
                            agent.reset();
                            push_runtime_snapshot(&agent, &mut snapshots);
                            WorkerEvent::Reset
                        }
                        // The binding writes into the slot shared by agent and UI; success needs
                        // no extra event payload.
                        WorkerCommand::EnsureSubagents => {
                            WorkerEvent::SubagentsEnsured(agent.ensure_subagents())
                        }
                        WorkerCommand::SaveDefaultThinkLevel(level) => {
                            let result = agent.save_default_think_level(level).map(|()| level);
                            if result.is_ok() {
                                // The preference is committed; snapshot read failures are reported
                                // separately through ModelsReloaded rather than disguising a save
                                // as a failure.
                                snapshots.push(WorkerEvent::ModelsReloaded(
                                    crate::ModelListing::from_agent(&agent),
                                ));
                            }
                            WorkerEvent::DefaultThinkLevelSaved(result)
                        }
                        WorkerCommand::SaveDefaultModel(reference) => {
                            let result = agent.save_default_model(&reference).map(|()| reference);
                            if result.is_ok() {
                                snapshots.push(WorkerEvent::ModelsReloaded(
                                    crate::ModelListing::from_agent(&agent),
                                ));
                            }
                            WorkerEvent::DefaultModelSaved(result)
                        }
                        WorkerCommand::SaveModelRole(role, assignment) => {
                            WorkerEvent::ModelRolesSaved(
                                agent.save_model_role(role, assignment).map(|()| {
                                    (
                                        agent.model_roles().clone(),
                                        agent.default_model_reference().to_owned(),
                                        agent.default_think_level(),
                                    )
                                }),
                            )
                        }
                        WorkerCommand::ToggleFavoriteModel(reference) => {
                            WorkerEvent::FavoriteModelsSaved(
                                agent.toggle_favorite_model(&reference),
                            )
                        }
                        WorkerCommand::ApplyModelTargets => {
                            let _ = agent.apply_runtime_models();
                            WorkerEvent::model_state(&agent)
                        }
                        WorkerCommand::SwitchModel(reference, effort) => {
                            let result = agent
                                .reload_models()
                                .and_then(|()| agent.switch_model_selection(&reference, effort))
                                .map(|()| (agent.current_model().clone(), agent.think_level()));
                            if result.is_ok() {
                                push_runtime_snapshot(&agent, &mut snapshots);
                            }
                            WorkerEvent::ModelSwitched(result)
                        }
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
                                push_runtime_snapshot(&agent, &mut snapshots);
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
                                    let prepared = publish_prepared(
                                        &sender,
                                        &agent,
                                        preparation,
                                        &cancellation,
                                    );
                                    WorkerEvent::SessionResumed(match prepared {
                                        Ok(()) => Ok(ResumeState { id }),
                                        Err(error) => Err(error),
                                    })
                                }
                                Err(error) => WorkerEvent::SessionResumed(Err(error)),
                            }
                        }
                        WorkerCommand::EnterPlan { cancellation } => {
                            let result = agent.enter_plan(&cancellation);
                            snapshots.push(WorkerEvent::model_state(&agent));
                            if result.is_ok() {
                                if let Some(event) = usage_snapshot(&agent) {
                                    snapshots.push(event);
                                }
                            } else {
                                // A failed transition may still have persisted Plan; publish the
                                // real mode so a fake EXEC is never shown.
                                publish_transition_failure(&agent, &mut snapshots);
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
                                push_runtime_snapshot(&agent, &mut snapshots);
                            }
                            WorkerEvent::ListedPlanOpened(result)
                        }
                        WorkerCommand::RenameListedPlan {
                            selection,
                            file_name,
                        } => WorkerEvent::ListedPlanRenamed(
                            agent.rename_listed_plan(selection, file_name),
                        ),
                        WorkerCommand::DeleteListedPlan { selection } => {
                            let result = agent.delete_listed_plan(selection);
                            push_workflow_snapshot(&agent, &mut snapshots);
                            WorkerEvent::ListedPlanDeleted(result)
                        }
                        WorkerCommand::DeleteMissingListedPlan { id, path } => {
                            let result = agent.delete_missing_listed_plan(&id, &path);
                            push_workflow_snapshot(&agent, &mut snapshots);
                            WorkerEvent::ListedPlanDeleted(result)
                        }
                        command @ (WorkerCommand::LeavePlan { .. }
                        | WorkerCommand::SavePlanAndLeave { .. }) => {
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
                                    match publish_prepared(
                                        &sender,
                                        &agent,
                                        preparation,
                                        &cancellation,
                                    ) {
                                        Ok(()) => WorkerEvent::WorkflowChanged(Ok(agent
                                            .workflow()
                                            .clone())),
                                        Err(error) => {
                                            publish_transition_failure(&agent, &mut snapshots);
                                            WorkerEvent::WorkflowChanged(Err(error))
                                        }
                                    }
                                }
                                Err(error) => {
                                    publish_transition_failure(&agent, &mut snapshots);
                                    WorkerEvent::WorkflowChanged(Err(error))
                                }
                            }
                        }
                        WorkerCommand::ApprovePlan {
                            token,
                            context,
                            cancellation,
                            input,
                        } => {
                            match agent.approve_plan(
                                token,
                                context,
                                &input,
                                &cancellation,
                                &mut emit,
                            ) {
                                Ok(preparation) => {
                                    match publish_prepared(
                                        &sender,
                                        &agent,
                                        preparation,
                                        &cancellation,
                                    ) {
                                        // Model execution starts only after the UI acknowledges.
                                        Ok(()) => {
                                            let outcome = agent.run_approved_plan(
                                                &cancellation,
                                                &input,
                                                &mut emit,
                                            );
                                            push_workflow_snapshot(&agent, &mut snapshots);
                                            WorkerEvent::completed(started, outcome)
                                        }
                                        Err(error) => {
                                            publish_transition_failure(&agent, &mut snapshots);
                                            WorkerEvent::WorkflowChanged(Err(error))
                                        }
                                    }
                                }
                                Err(error) => {
                                    // An approval failure may already have imported new revisions
                                    // inside the worker (plan change).
                                    publish_transition_failure(&agent, &mut snapshots);
                                    WorkerEvent::WorkflowChanged(Err(error))
                                }
                            }
                        }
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
                            let result =
                                agent.review_plan(token, &input, &cancellation, &mut review_emit);
                            // On success the report is already registered by write_workflow;
                            // failure/cancellation keeps the old report. Snapshot correction of
                            // the display grants no new permission.
                            push_workflow_snapshot(&agent, &mut snapshots);
                            WorkerEvent::PlanReviewed(result)
                        }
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
            })
            .context("starting agent worker")?;
        self.commands = Some(commands);
        self.events = Some(events);
        self.state = State::Ready;
        self.permission_mode = Some(permission_mode);
        if let Some(cleanup) = lsp_cleanup {
            self.install_lsp_cleanup(cleanup);
        }
        // With lazy=false, prewarm in the background after the LSP cleanup handle and the
        // exit path are installed; the UI does not wait.
        prewarm_lsp(lsp_registry, warm_events);
        self.usage = usage;
        if let Some(id) = session_id {
            let choices = std::mem::take(&mut self.choices);
            let error = self.adopt_session(
                replay,
                choices,
                current_model,
                think_level,
                default_think_level,
            );
            self.session_id = Some(id);
            if let Some(error) = error {
                self.notify(Level::Error, error);
            }
        } else {
            self.current_model = Some(current_model);
            self.think_level = think_level;
            self.default_think_level = default_think_level;
        }
        self.current_source = Some(model_source);
        self.override_selection = override_selection;
        self.unavailable = None;
        for message in startup_errors {
            self.notify(Level::Error, message);
        }
        Ok(())
    }
}

/// Background prewarm when `lazy=false`: starts only the real language servers already
/// discovered, runs no CLI adapters or workspace checkers, and blocks neither the UI nor
/// model tasks.
fn prewarm_lsp(registry: Option<pp_lsp::Registry>, events: mpsc::SyncSender<WorkerEvent>) {
    let Some(registry) = registry else { return };
    if !registry.enabled() || registry.is_lazy() {
        return;
    }
    let _ = thread::Builder::new()
        .name("pp-lsp-warm".into())
        .spawn(move || {
            let cancellation = pp_core::cancellation::CancellationToken::new();
            for (server, error) in registry.warmup(&cancellation) {
                let _ = events.try_send(WorkerEvent::LspWarmupFailed { server, error });
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn reload_plugin_dependents(
    reg: std::sync::MutexGuard<'_, pp_config::plugins::PluginRegistry>,
    worker_skills: &pp_config::skills::SharedSkills,
    worker_agent_dir: Option<&Path>,
    worker_cwd: &Path,
    agent: &mut Agent,
    cancellation: &pp_core::cancellation::CancellationToken,
    invocable_skills: &mut Option<Vec<pp_config::skills::InvocableSkill>>,
    file_commands: &mut Option<commands::FileCommands>,
    mcp_view: &mut Option<pp_mcp::View>,
    hook_listing: &mut Option<pp_runtime::agent::HookListing>,
) -> Result<()> {
    {
        let mut skills_guard = worker_skills
            .lock()
            .map_err(|_| anyhow::anyhow!("skill registry unavailable"))?;
        skills_guard.reload_with_plugins(Some(&reg))?;
        *invocable_skills = Some(skills_guard.invocable_skills());
    }
    if let Some(agent_dir) = worker_agent_dir {
        *file_commands = Some(commands::FileCommands::from_sources(
            agent_dir,
            Some(worker_cwd),
            Some(&reg),
        ));
    }
    drop(reg);
    let reloaded = agent.reload_plugins();
    *hook_listing = Some(agent.hook_listing());
    reloaded?;
    agent.manage_mcp(&pp_mcp::Action::Reload, cancellation)?;
    *mcp_view = Some(agent.mcp_view());
    Ok(())
}
