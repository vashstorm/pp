mod worker;

use crate::{
    Agent, App, Context, EscapeTap, InputQueue, Level, Path, Result, State, ThinkLevel, Transcript,
    WorkerCommand, WorkerEvent, WorkflowState, commands, editor, files, mpsc, request_ask, skills,
    statusline, thread,
};
use std::collections::BTreeMap;

/// Clones the plugin registry for a worker event; a poisoned lock yields an empty registry.
fn plugin_registry_snapshot(
    plugins: &pp_config::plugins::SharedPlugins,
) -> pp_config::plugins::PluginRegistry {
    plugins
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default()
}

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
            btw_stream: Default::default(),
            deferred_events: Default::default(),
            deferred_bytes: 0,
            receive_saturated: false,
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
            launch_cwd: cwd.to_path_buf(),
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
            doctor_panel: None,
            doctor_reply: None,
            doctor_lsp_registry: None,
            help_panel: None,
            context_snapshot: None,
            plan_list_panel: None,
            plan_list_pending: None,
            pending_clipboard_path: None,
            pending_external_edit: None,
            pending_draft_edit: false,
            plan_dir: None,
            plan_edit_error: None,
            plan_reenter_standby: false,
            plan_leave_confirmation: None,
            escape_tap: EscapeTap::default(),
            quit_tap: crate::QuitTap::default(),
            toast: None,
            session_id: None,
            usage: None,
            token_speed: statusline::TokenSpeed::default(),
            retry_notice: pp_tui_render::retry_notice::RetryNotice::new(true),
            mcp_tip: Vec::new(),
            mcp_tip_dismissed: false,
            mcp_tip_settled: false,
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
                        "{error}\nConfiguration unavailable; model tasks are disabled.\nNext steps:\n  • /login    Sign in to a subscription provider\n  • /doctor   Inspect configuration and environment health\n  • Edit ~/.pp/agent/models.yml (or run `pp init-config`) to add an API provider\n  • /quit     Exit cleanly"
                    ),
                );
                app.unavailable = Some(error);
            }
        }
        if let Some(message) = history_error {
            app.notify(Level::Warning, message);
        }
        Ok(app)
    }
    pub(crate) fn install_agent(&mut self, mut agent: Agent) -> Result<()> {
        self.install_model_control(&mut agent)?;
        let AgentSnapshots {
            session_id,
            replay,
            current_model,
            think_level,
            default_think_level,
            model_source,
            override_selection,
            lsp_cleanup,
            lsp_registry,
            startup_errors,
            permission_mode,
        } = self.take_agent_snapshots(&mut agent);
        let WorkerHandles {
            commands,
            events,
            warm_events,
            usage,
        } = self.spawn_agent_worker(agent)?;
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

    /// Starts model control and copies the agent-owned state the App needs before the Agent
    /// leaves the UI thread.
    fn install_model_control(&mut self, agent: &mut Agent) -> Result<()> {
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
        Ok(())
    }

    /// Reads every value the worker thread cannot reach once the Agent has moved into it.
    fn take_agent_snapshots(&mut self, agent: &mut Agent) -> AgentSnapshots {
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
        // Store the handle lazily so startup never triggers LSP config discovery.
        self.doctor_lsp_registry = lsp_registry.clone();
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
        AgentSnapshots {
            session_id,
            replay,
            current_model,
            think_level,
            default_think_level,
            model_source,
            override_selection,
            lsp_cleanup,
            lsp_registry,
            startup_errors,
            permission_mode,
        }
    }

    /// Installs the ask/permission handlers, starts the detached worker thread and returns the
    /// channel ends plus the first usage snapshot for the caller to adopt.
    fn spawn_agent_worker(&mut self, mut agent: Agent) -> Result<WorkerHandles> {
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
        let worker_cwd = self.launch_cwd.clone();
        let worker_agent_dir = agent
            .models()
            .catalog_snapshot()
            .mcp_path()
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .map(Path::to_path_buf);
        // Deliberately detached: quitting must not wait for HTTP or foreground tools.
        let config = AgentWorkerConfig {
            plugins: worker_plugins,
            skills: worker_skills,
            cwd: worker_cwd,
            agent_dir: worker_agent_dir,
            task_status_view,
        };
        thread::Builder::new()
            .name("pp-agent".into())
            .spawn(move || {
                worker::run_agent_worker(agent, receiver, sender, config);
            })
            .context("starting agent worker")?;
        Ok(WorkerHandles {
            commands,
            events,
            warm_events,
            usage,
        })
    }
}

/// Channel ends and the first usage snapshot the worker setup hands back to `install_agent`.
struct WorkerHandles {
    commands: mpsc::Sender<WorkerCommand>,
    events: mpsc::Receiver<WorkerEvent>,
    warm_events: mpsc::SyncSender<WorkerEvent>,
    usage: Option<pp_core::context::ContextUsage>,
}

/// Values read from the Agent before it moves into the worker thread.
struct AgentSnapshots {
    session_id: Option<String>,
    replay: Vec<pp_runtime::agent::persistence::ReplayRecord>,
    current_model: pp_config::config::ModelChoice,
    think_level: pp_core::model::ThinkLevel,
    default_think_level: pp_core::model::ThinkLevel,
    model_source: pp_core::model::ModelSource,
    override_selection: Option<pp_config::model_state::Selection>,
    lsp_cleanup: Option<pp_lsp::Cleanup>,
    lsp_registry: Option<pp_lsp::Registry>,
    startup_errors: Vec<String>,
    permission_mode: pp_config::config::PermissionMode,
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

struct AgentWorkerConfig {
    plugins: pp_config::plugins::SharedPlugins,
    skills: pp_config::skills::SharedSkills,
    cwd: std::path::PathBuf,
    agent_dir: Option<std::path::PathBuf>,
    task_status_view: pp_config::task_status::View,
}

#[derive(Default)]
struct PluginDependentsReload {
    invocable_skills: Option<Vec<pp_config::skills::InvocableSkill>>,
    file_commands: Option<commands::FileCommands>,
    mcp_view: Option<pp_mcp::View>,
    hook_listing: Option<pp_runtime::agent::HookListing>,
}

fn reload_plugin_dependents(
    reg: std::sync::MutexGuard<'_, pp_config::plugins::PluginRegistry>,
    worker_skills: &pp_config::skills::SharedSkills,
    worker_agent_dir: Option<&Path>,
    worker_cwd: &Path,
    agent: &mut Agent,
    cancellation: &pp_core::cancellation::CancellationToken,
    out: &mut PluginDependentsReload,
) -> Result<()> {
    {
        let mut skills_guard = worker_skills
            .lock()
            .map_err(|_| anyhow::anyhow!("skill registry unavailable"))?;
        skills_guard.reload_with_plugins(Some(&reg))?;
        out.invocable_skills = Some(skills_guard.invocable_skills());
    }
    if let Some(agent_dir) = worker_agent_dir {
        out.file_commands = Some(commands::FileCommands::from_sources(
            agent_dir,
            Some(worker_cwd),
            Some(&reg),
        ));
    }
    drop(reg);
    let reloaded = agent.reload_plugins();
    out.hook_listing = Some(agent.hook_listing());
    reloaded?;
    agent.manage_mcp(&pp_mcp::Action::Reload, cancellation)?;
    out.mcp_view = Some(agent.mcp_view());
    Ok(())
}
