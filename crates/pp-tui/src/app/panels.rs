use crate::{
    App, COMMANDS, Command, Level, MenuAction, ModelPickerDraft, PendingKind, PlanCommand, Result,
    State, ThinkLevel, WorkerCommand, commands, editor, files, help, model, skills,
};
use anyhow::Context;

impl App {
    pub(crate) fn show_help(&mut self) {
        self.open_help_panel(help::Panel::help(&self.file_commands));
    }

    fn open_help_panel(&mut self, panel: help::Panel) {
        self.escape_tap.reset();
        self.menu = None;
        self.file_query = None;
        self.menu_dismissed = true;
        self.help_panel = Some(panel);
    }

    pub(crate) fn shortcut_ready(&mut self) -> bool {
        if self.skills_pending
            || self.active_settings_tab().is_some()
            || self.plan_list_panel.is_some()
            || self.help_panel.is_some()
        {
            return false;
        }
        match self.state {
            State::Ready => true,
            State::Unavailable => {
                if let Some(error) = self.unavailable.clone() {
                    self.notify(Level::Error, error);
                }
                false
            }
            _ => false,
        }
    }

    pub(crate) fn open_model_picker(&mut self) {
        if self.model_selection_ready() {
            self.open_model_panel("", true);
        }
    }

    pub(crate) fn open_model_panel(&mut self, query: &str, preserve_draft: bool) {
        if !self.completion_input_focused() {
            return;
        }
        if preserve_draft {
            let resources = self.resources.snapshot_draft();
            self.resources.set_images(Vec::new());
            self.model_picker_draft = Some(ModelPickerDraft {
                input: std::mem::replace(&mut self.input, editor()),
                resources,
                shell_mode: std::mem::take(&mut self.shell_mode),
                history_index: self.history_index.take(),
                history_draft: self.history_draft.take(),
                menu: self.menu.take(),
                menu_dismissed: self.menu_dismissed,
            });
        } else {
            self.resources.set_images(Vec::new());
            self.input = editor();
            self.shell_mode = false;
            self.history_index = None;
            self.history_draft = None;
        }
        self.menu = None;
        self.file_query = None;
        self.menu_dismissed = true;
        self.model_panel = Some(model::Panel::new(query, self.choices.len()));
        self.refresh_candidates(true);
        if self.bootstrap.is_some() && matches!(self.state, State::Ready) {
            self.reload_model_catalog();
        }
    }

    pub(crate) fn close_model_panel(&mut self) {
        if self.model_panel.take().is_none() {
            return;
        }
        self.menu = None;
        self.menu_dismissed = true;
        self.restore_model_picker_draft();
    }

    fn commit_model_selection(&mut self, reference: String, effort: ThinkLevel) {
        let same_model = self
            .current_model
            .as_ref()
            .is_some_and(|choice| choice.reference == reference);
        let same_effort = self.think_level == effort;
        if !same_model
            || !same_effort
            || self.pending_model.is_some()
            || self.pending_think.is_some()
        {
            self.request_model_switch_with_effort(reference, Some(effort));
        }
        self.close_model_panel();
    }

    pub(crate) fn apply_model_action(&mut self, action: model::Action) {
        match action {
            model::Action::Cancel => self.close_model_panel(),
            model::Action::SelectModel(index)
                if matches!(
                    self.state,
                    State::Ready | State::Running | State::Cancelling | State::ReviewingPlan
                ) =>
            {
                let Some(choice) = self.choices.get(index).cloned() else {
                    return;
                };
                let levels: Vec<_> = choice.thinking.levels().collect();
                if levels.len() <= 1 {
                    let effort = levels.first().copied().unwrap_or(ThinkLevel::None);
                    self.commit_model_selection(choice.reference, effort);
                } else if let Some(panel) = &mut self.model_panel {
                    let is_current = self
                        .current_model
                        .as_ref()
                        .is_some_and(|current| current.reference == choice.reference);
                    let current_effort = self
                        .pending_think
                        .map_or(self.think_level, |(_, level)| level);
                    panel.open_effort(
                        &choice,
                        is_current,
                        current_effort,
                        self.default_think_level,
                    );
                }
            }
            model::Action::SelectEffort { reference, effort }
                if matches!(
                    self.state,
                    State::Ready | State::Running | State::Cancelling | State::ReviewingPlan
                ) =>
            {
                self.commit_model_selection(reference, effort);
            }
            model::Action::Favorite(index) if matches!(self.state, State::Ready) => {
                self.send(
                    WorkerCommand::ToggleFavoriteModel(self.choices[index].reference.clone()),
                    State::SavingModelSettings,
                );
            }
            model::Action::Default(index)
                if matches!(
                    self.state,
                    State::Ready | State::Running | State::ReviewingPlan
                ) =>
            {
                self.request_save_default(self.choices[index].reference.clone());
            }
            _ => {}
        }
    }

    pub(crate) fn restore_model_picker_draft(&mut self) {
        if let Some(draft) = self.model_picker_draft.take() {
            self.input = draft.input;
            self.resources.restore_draft(draft.resources);
            self.shell_mode = draft.shell_mode;
            self.history_index = draft.history_index;
            self.history_draft = draft.history_draft;
            self.menu = draft.menu;
            self.menu_dismissed = draft.menu_dismissed;
            self.refresh_candidates(false);
        }
    }

    pub(crate) fn switch_model(&mut self, reference: String) {
        if self.request_model_switch(reference) {
            self.clear_input();
        }
    }

    // Built-in expanding commands (/init, /simplify) echo the user command itself; other
    // expanding commands echo the expanded body.
    pub(crate) fn echoes_source(prompt: &str) -> bool {
        commands::echoes_source(prompt)
    }

    pub(crate) fn submit(&mut self, kind: PendingKind) -> bool {
        // Permission commands are independent of the task, queue and loading guard, so they
        // are parsed and run before the other panel/resource blocking branches.
        if self.try_submit_permission_command() {
            return false;
        }
        if self.resources.job.is_some() {
            return false;
        }
        if self.skills_pending
            || self.skill_panel().is_some()
            || self.context_panel.is_some()
            || self.doctor_panel.is_some()
            || self.model_panel.is_some()
        {
            return false;
        }
        let prompt = self.input.lines().join("\n");
        if prompt.trim().is_empty() {
            return false;
        }
        let command = if self.shell_mode {
            Some(Command::Shell(prompt.as_str()))
        } else if prompt.trim_start().starts_with('/') {
            match commands::parse_with_skills(&prompt, &self.file_commands, &self.invocable_skills)
            {
                Ok(command) => command,
                Err(error) => {
                    self.notify(Level::Error, format!("{error:#}"));
                    return false;
                }
            }
        } else {
            None
        };
        if matches!(command, Some(Command::Unknown)) {
            let suggestion =
                commands::suggest_command(&prompt, &self.file_commands, &self.invocable_skills);
            let msg = match suggestion {
                Some(hint) => {
                    let cmd = prompt.split_whitespace().next().unwrap_or(&prompt);
                    format!("Unknown command '{cmd}'. Did you mean {hint}? (Use /help)")
                }
                None => {
                    let cmd = prompt.split_whitespace().next().unwrap_or(&prompt);
                    format!("Unknown command '{cmd}'. Use /help for available commands.")
                }
            };
            self.show_toast(Level::Warning, msg);
            return false;
        }
        // Submitting restores the conversation area so command results and later output are
        // visible.
        self.mcp_panel = None;
        self.btw_panel = None;
        self.close_plugin_panel();
        self.help_panel = None;
        self.close_doctor();
        #[cfg(debug_assertions)]
        if matches!(command, Some(Command::TestPermission)) {
            self.open_permission_preview();
            return false;
        }
        if matches!(command, Some(Command::Context))
            && matches!(
                self.state,
                State::Ready | State::Running | State::Cancelling
            )
        {
            self.remember_input();
            self.clear_input();
            self.open_context();
            return false;
        }
        if matches!(
            self.state,
            State::Running | State::Cancelling | State::ReviewingPlan
        ) {
            match command {
                Some(Command::Model(Some(reference))) => {
                    self.switch_model(reference.to_owned());
                    return false;
                }
                Some(Command::Model(None)) => {
                    self.remember_input();
                    self.clear_input();
                    self.open_model_picker();
                    return false;
                }
                Some(Command::Agents) => {
                    self.remember_input();
                    self.clear_input();
                    self.open_roles();
                    return false;
                }
                Some(Command::Setting(tab)) => {
                    self.submit_setting_command(tab);
                    return false;
                }
                _ => {}
            }
        }
        #[cfg(debug_assertions)]
        if let Some(Command::TestWebSearch(test)) = &command {
            return self.submit_test_web_search(test.clone());
        }
        // `/test-*` are isolated scenarios of dev builds: they run even when configuration is
        // unavailable and never enter a model request.
        #[cfg(debug_assertions)]
        if let Some(Command::MockTest(test)) = &command {
            let test = *test;
            let name = test.name();
            let pending = self.has_pending() || self.resources.ready.is_some();
            if self.workflow.mode != pp_core::plan::WorkMode::Execute {
                self.notify(Level::Error, format!("Exit Plan mode before using {name}."));
            } else if matches!(self.state, State::Ready | State::Unavailable) {
                if pending {
                    self.notify(
                        Level::Error,
                        format!("Resolve pending input before using {name}."),
                    );
                } else if self.active_cancellation.is_some() {
                    self.notify(
                        Level::Error,
                        format!("Finish or cancel the current task before using {name}."),
                    );
                } else {
                    self.start_mock_test(test);
                }
            } else {
                self.notify(
                    Level::Error,
                    format!("Finish or cancel the current task before using {name}."),
                );
            }
            return false;
        }
        let model_text = match &command {
            None => Some(prompt.as_str()),
            Some(Command::Prompt(expanded)) => Some(expanded.as_str()),
            Some(Command::Plan(PlanCommand::Prompt(text))) => Some(*text),
            _ => None,
        };
        if self.resource_input_available()
            && let Some(text) = model_text
            && self.prepare_resource_input(&prompt, text, kind)
        {
            return false;
        }
        if matches!(command, Some(Command::Tasks)) {
            self.remember_input();
            self.clear_input();
            self.open_hub();
            return false;
        }
        if let Some(Command::Setting(tab)) = command {
            self.submit_setting_command(tab);
            return false;
        }
        if let Some(Command::Hooks(action)) = command {
            self.submit_hooks_command(action);
            return false;
        }
        if matches!(command, Some(Command::FirstSetting)) {
            self.remember_input();
            self.clear_input();
            self.open_first_setting(false);
            return false;
        }
        if let Some(Command::Themes(themes_command)) = command {
            self.submit_themes_command(themes_command);
            return false;
        }
        if matches!(command, Some(Command::Login | Command::Logout)) {
            if self.open_auth(matches!(command, Some(Command::Logout))) {
                self.remember_input();
                self.clear_input();
            }
            return false;
        }
        if matches!(command, Some(Command::Model(_))) && matches!(self.state, State::Unavailable) {
            self.reload_model_catalog();
            return false;
        }
        if matches!(command, Some(Command::PlanList)) && !matches!(self.state, State::Ready) {
            self.notify(
                Level::Error,
                "Cancel the current task before changing Plan mode.".into(),
            );
            return false;
        }
        if matches!(self.state, State::ReviewingPlan) {
            match command {
                // Local reference panels do not go through the worker; every other submission
                // (including steering/followup) is rejected and the draft is kept as-is.
                Some(
                    Command::Quit
                    | Command::Doctor
                    | Command::Help
                    | Command::HelpTopic(_)
                    | Command::History
                    | Command::Tips,
                ) => {}
                _ => {
                    self.notify(
                        Level::Error,
                        "Plan review is running; press Esc to cancel it.".into(),
                    );
                    return false;
                }
            }
        }
        // Effort switching is not a worker command: it can be submitted while running,
        // cancelling or in any transition state without blocking, queueing a command or moving
        // the draft and cursor.
        if let Some(Command::Think(Some(level))) = &command {
            let level = *level;
            if self.submit_think_level(level) {
                self.remember_input();
                self.clear_input();
            }
            return false;
        }
        if let Some(Command::Sandbox(mode)) = &command {
            if self.submit_sandbox_command(WorkerCommand::Sandbox(*mode), true) {
                self.remember_input();
                self.clear_input();
            }
            return false;
        }
        if let Some(Command::Dump(mode)) = &command {
            if !matches!(self.state, State::Ready) || self.has_pending() {
                let message = if matches!(self.state, State::Unavailable) {
                    self.unavailable
                        .clone()
                        .unwrap_or_else(|| "Session dump unavailable.".into())
                } else {
                    "Finish or cancel the current task before dumping the session.".into()
                };
                self.notify(Level::Error, message);
            } else if let Some(commands) = &self.commands {
                if commands.send(WorkerCommand::Dump(*mode)).is_err() {
                    self.fail_worker();
                } else {
                    self.remember_input();
                    self.clear_input();
                }
            }
            return false;
        }
        if let Some(Command::Copy(mode)) = &command {
            if !matches!(self.state, State::Ready) || self.has_pending() {
                let message = if matches!(self.state, State::Unavailable) {
                    self.unavailable
                        .clone()
                        .unwrap_or_else(|| "Copy unavailable.".into())
                } else {
                    "Finish or cancel the current task before copying the response.".into()
                };
                self.notify(Level::Error, message);
            } else if let Some(commands) = &self.commands {
                if commands.send(WorkerCommand::Copy(*mode)).is_err() {
                    self.fail_worker();
                } else {
                    self.remember_input();
                    self.clear_input();
                }
            }
            return false;
        }
        if let Some(Command::Rename(name)) = &command {
            if !matches!(self.state, State::Ready) || self.has_pending() {
                let message = if matches!(self.state, State::Unavailable) {
                    self.unavailable
                        .clone()
                        .unwrap_or_else(|| "Session rename unavailable.".into())
                } else {
                    "Finish or cancel the current task before renaming the session.".into()
                };
                self.notify(Level::Error, message);
            } else if let Some(commands) = &self.commands {
                if commands
                    .send(WorkerCommand::Rename(name.map(str::to_owned)))
                    .is_err()
                {
                    self.fail_worker();
                } else {
                    self.remember_input();
                    self.clear_input();
                }
            }
            return false;
        }
        if let Some(Command::Mcp(action)) = &command {
            if !matches!(self.state, State::Ready) || self.has_pending() {
                self.notify(
                    Level::Error,
                    "Finish or cancel the current task before managing MCP".into(),
                );
            } else if matches!(action, pp_mcp::Action::Help) {
                self.remember_input();
                self.clear_input();
                self.mcp_panel = Some(crate::mcp::Panel::help());
                self.menu = None;
            } else {
                let cancellation = pp_core::cancellation::CancellationToken::new();
                if self.send_submission(
                    WorkerCommand::Mcp {
                        action: action.clone(),
                        keep_panel: false,
                        cancellation: cancellation.clone(),
                    },
                    State::ManagingMcp,
                ) {
                    self.active_cancellation = Some(cancellation);
                    self.clear_input();
                    self.secondary_status = Some("Managing MCP servers…".into());
                    // The startup overall status describes that connect round only; stale
                    // results are not shown after a change.
                    self.dismiss_mcp_tip();
                }
            }
            return false;
        }
        if let Some(Command::Plugin(plugin_cmd)) = &command {
            let open_tab = match plugin_cmd {
                crate::commands::PluginCommand::List => Some(crate::plugins::Tab::Discover),
                crate::commands::PluginCommand::OpenTab(tab) => Some((*tab).into()),
                _ => None,
            };
            if let Some(tab) = open_tab {
                if matches!(self.state, State::Ready) && !self.has_pending() {
                    self.pending_plugin_tab = Some(tab);
                    let cancellation = pp_core::cancellation::CancellationToken::new();
                    if self.send_submission(
                        WorkerCommand::Plugin {
                            command: plugin_cmd.clone(),
                            keep_panel: false,
                            cancellation: cancellation.clone(),
                        },
                        State::ManagingPlugins,
                    ) {
                        self.active_cancellation = Some(cancellation);
                        self.clear_input();
                        self.secondary_status = Some("Loading plugins…".into());
                    }
                } else {
                    self.remember_input();
                    self.clear_input();
                    let guard = self
                        .plugins
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let mut panel = crate::plugins::Panel::list(&guard);
                    panel.set_tab(tab);
                    self.plugin_panel = Some(panel);
                    self.menu = None;
                }
            } else if !matches!(self.state, State::Ready) || self.has_pending() {
                self.notify(
                    Level::Error,
                    "Finish or cancel the current task before managing plugins".into(),
                );
            } else {
                let cancellation = pp_core::cancellation::CancellationToken::new();
                if self.send_submission(
                    WorkerCommand::Plugin {
                        command: plugin_cmd.clone(),
                        keep_panel: false,
                        cancellation: cancellation.clone(),
                    },
                    State::ManagingPlugins,
                ) {
                    self.active_cancellation = Some(cancellation);
                    self.clear_input();
                    self.secondary_status = Some("Managing plugins…".into());
                }
            }
            return false;
        }
        match command {
            Some(Command::Quit) => return true,
            Some(Command::Plan(sub)) => {
                let consumed = matches!(self.state, State::Ready) && !self.has_pending()
                    || sub == PlanCommand::View
                        && matches!(self.state, State::Running | State::Cancelling);
                self.apply_plan_command(sub);
                if consumed {
                    self.remember_input();
                    self.clear_input();
                }
                return false;
            }
            Some(Command::PlanList) => {
                if self.plan_list_entry_ready() {
                    self.remember_input();
                    self.clear_input();
                    self.open_plan_list();
                }
                return false;
            }
            Some(Command::Doctor) => {
                self.remember_input();
                self.clear_input();
                self.open_doctor();
                return false;
            }
            Some(command @ (Command::Help | Command::Tips)) => {
                if matches!(command, Command::Tips) {
                    self.open_help_panel(help::Panel::tips());
                } else {
                    self.show_help();
                }
                self.remember_input();
                self.clear_input();
                return false;
            }
            Some(Command::HelpTopic(topic)) => {
                match commands::help_for(topic, &self.file_commands) {
                    Some(text) => self.append("Help", &text),
                    None => self.show_toast(
                        Level::Warning,
                        commands::help_topic_missing_message(
                            topic,
                            &self.file_commands,
                            &self.invocable_skills,
                        ),
                    ),
                }
                self.remember_input();
                self.clear_input();
                return false;
            }
            Some(Command::History) => {
                self.remember_input();
                self.clear_input();
                self.open_history_search();
                return false;
            }
            Some(Command::Stats(arguments)) => {
                let result = (|| -> Result<()> {
                    if self.stats_worker.is_none() {
                        self.stats_worker = Some(crate::stats::Worker::new()?);
                    }
                    self.stats_worker
                        .as_ref()
                        .context("statistics launcher unavailable")?
                        .open(arguments)
                })();
                match result {
                    Ok(()) => {
                        self.remember_input();
                        self.clear_input();
                    }
                    Err(error) => self.notify(Level::Error, format!("{error:#}")),
                }
                return false;
            }
            _ => {}
        }
        if let Some(Command::Shell(command)) = &command {
            if matches!(self.state, State::Unavailable) {
                if let Some(error) = self.unavailable.clone() {
                    self.notify(Level::Error, error);
                }
            } else if self.workflow.mode != pp_core::plan::WorkMode::Execute {
                self.notify(
                    Level::Error,
                    "Shell commands are unavailable in Plan mode.".into(),
                );
            } else if !matches!(self.state, State::Ready) {
                self.notify(
                    Level::Error,
                    "Finish or cancel the current task before running a shell command.".into(),
                );
            } else if self.has_pending() {
                self.notify(
                    Level::Error,
                    "Resolve pending messages before running a shell command.".into(),
                );
            } else {
                self.send_shell((*command).to_owned());
            }
            return false;
        }
        if let Some(Command::Skills(selection)) = command {
            if !matches!(self.state, State::Ready | State::Unavailable) {
                return false;
            }
            let request = match selection {
                commands::SkillCommand::List => skills::Request::Open,
                commands::SkillCommand::Sources => skills::Request::Sources,
                commands::SkillCommand::Toggle(name, enabled) => {
                    skills::Request::Toggle(name.to_owned(), enabled)
                }
                commands::SkillCommand::Source(source, enabled) => {
                    skills::Request::Source(source, enabled)
                }
            };
            self.request_skills(request);
            return false;
        }
        if matches!(
            &command,
            Some(Command::New | Command::Resume | Command::Tree)
        ) && self.pending_blocks_session_change()
        {
            return false;
        }
        let pending = self.has_pending();
        let model_message = matches!(&command, None | Some(Command::Prompt(_)));
        if model_message
            && (matches!(self.state, State::Running)
                || (matches!(self.state, State::Ready) && pending))
        {
            let expansion = match command {
                Some(Command::Prompt(expanded)) => Some(expanded),
                _ => None,
            };
            let echo_source = Self::echoes_source(&prompt);
            let queued = if let Some(prepared) = self.resources.ready.take() {
                self.input_queue
                    .enqueue_prepared(kind, prompt, expansion, echo_source, prepared)
            } else {
                self.input_queue
                    .enqueue(kind, prompt, expansion, echo_source)
            };
            match queued {
                Ok(_) => {
                    self.remember_input();
                    self.clear_input();
                    self.dispatch_next(true);
                }
                Err(error) => self.notify(Level::Error, error.to_string()),
            }
            return false;
        }
        match self.state {
            State::ManagingMcp
            | State::ManagingPlugins
            | State::Running
            | State::RunningShell
            | State::RunningTools
            | State::RunningWebSearch
            | State::Cancelling
            | State::Compacting
            | State::AskingBtw
            | State::InspectingContext
            | State::Resetting
            | State::SwitchingModel
            | State::SavingModelSettings
            | State::SavingThinkDefault
            | State::Resuming
            | State::ReadingTree
            | State::NavigatingTree
            | State::ListingPlans
            | State::ReadingListedPlan
            | State::OpeningListedPlan
            | State::RenamingPlan
            | State::DeletingPlan
            | State::ChangingPlan
            | State::ReadingPlan
            | State::PreparingExecution
            | State::ReviewingPlan => {
                let message = match self.state {
                    State::Cancelling => "Waiting for cancellation to finish…",
                    State::Compacting => "Compacting context; wait before submitting.",
                    State::RunningShell => "Shell command is running; press Esc to cancel.",
                    State::ManagingMcp => "Updating MCP servers; wait a moment.",
                    State::ManagingPlugins => "Updating plugins; wait a moment.",
                    _ => "Busy — wait for the current operation to finish.",
                };
                self.show_toast(Level::Normal, message);
            }
            State::Unavailable => {
                if let Some(error) = self.unavailable.take() {
                    self.notify(Level::Error, error.clone());
                    self.unavailable = Some(error);
                }
            }
            State::Ready => match command {
                Some(Command::Agents) => {
                    self.remember_input();
                    self.clear_input();
                    self.open_roles();
                }
                Some(Command::Tasks | Command::Setting(_) | Command::FirstSetting) => {
                    unreachable!("handled above")
                }
                Some(Command::Shell(_)) => unreachable!("handled before the state match"),
                #[cfg(debug_assertions)]
                Some(
                    Command::MockTest(_) | Command::TestWebSearch(_) | Command::TestPermission,
                ) => {
                    unreachable!("debug commands handled before the state match")
                }
                Some(Command::Think(Some(_))) => {
                    unreachable!("effort handled before the state match")
                }
                Some(Command::Think(None)) => {
                    self.input = editor();
                    self.input.insert_str("/effort ");
                    self.refresh_candidates(true);
                }
                Some(Command::New) => {
                    self.send_submission(WorkerCommand::Reset, State::Resetting);
                }
                Some(Command::Compact(focus)) => {
                    self.send_compaction(focus);
                }
                Some(Command::Btw(question)) => self.send_btw(question.to_owned()),
                Some(Command::Context) => unreachable!("handled before the state match"),
                Some(Command::Tree) => {
                    self.remember_input();
                    self.clear_input();
                    self.open_tree();
                }
                Some(Command::Resume) => {
                    if self.skill_panel().is_some() || self.skills_pending {
                        return false;
                    }
                    // Recorded in the input history and cleared from the input; the current
                    // Transcript and welcome-page state are kept.
                    self.remember_input();
                    self.clear_input();
                    self.file_directory.clear();
                    self.file_paths.clear();
                    self.file_query = None;
                    self.menu = None;
                    self.open_session_panel();
                }
                Some(Command::Model(Some(reference))) => self.switch_model(reference.to_owned()),
                Some(Command::Model(None)) => self.open_model_panel("", false),
                None => {
                    self.queue_paused = false;
                    let display = self
                        .resources
                        .ready
                        .as_ref()
                        .map_or_else(|| prompt.clone(), |input| input.display.clone());
                    if self.send_task(Some(prompt.clone())) {
                        self.remember_input();
                        self.append("You", &display);
                        self.clear_input();
                    }
                }
                Some(Command::Prompt(expanded)) => {
                    self.queue_paused = false;
                    // Built-in expanding commands (/init, /simplify) echo the user command; file
                    // commands keep echoing the expanded body, and the input history always keeps
                    // the original text.
                    let display = self
                        .resources
                        .ready
                        .as_ref()
                        .map(|input| input.display.clone());
                    if self.send_task(Some(expanded.clone())) {
                        self.remember_input();
                        self.append(
                            "You",
                            display.as_deref().unwrap_or_else(|| {
                                if Self::echoes_source(&prompt) {
                                    &prompt
                                } else {
                                    &expanded
                                }
                            }),
                        );
                        self.clear_input();
                    }
                }
                Some(
                    Command::Doctor
                    | Command::Help
                    | Command::HelpTopic(_)
                    | Command::History
                    | Command::Tips
                    | Command::Hooks(_)
                    | Command::Stats(_)
                    | Command::Quit
                    | Command::Themes(_)
                    | Command::Skills(_)
                    | Command::Mcp(_)
                    | Command::Plugin(_)
                    | Command::Sandbox(_)
                    | Command::Dump(_)
                    | Command::Copy(_)
                    | Command::Rename(_)
                    | Command::Permissions(_)
                    | Command::Login
                    | Command::Logout,
                ) => {
                    unreachable!()
                }
                Some(Command::Unknown) => unreachable!("ignored before the state match"),
                // Plan subcommands are already handled before the state checks.
                Some(Command::Plan(_)) => unreachable!("handled before the state match"),
                Some(Command::PlanList) => unreachable!("handled before the state match"),
            },
        }
        false
    }

    /// Startup command: same path as pressing Enter to submit; an unknown command or a parse
    /// error only notifies and keeps the draft.
    ///
    /// Returning `true` means the command asked to quit (`/quit`), and the TUI main loop runs
    /// the existing shutdown cleanup.
    pub(crate) fn submit_initial_command(&mut self, command: &str) -> bool {
        self.input = editor();
        self.shell_mode = false;
        // Reuse the input entry point: a `!` startup command consumes the mode prefix exactly
        // like typed input, while slash commands are kept as-is.
        self.insert_input(command.to_owned());
        self.refresh_candidates(true);
        match commands::parse_with_skills(command, &self.file_commands, &self.invocable_skills) {
            Ok(Some(Command::Unknown)) => {
                let message = match commands::suggest_command(
                    command,
                    &self.file_commands,
                    &self.invocable_skills,
                ) {
                    Some(hint) => {
                        format!("unknown command: {command}; did you mean {hint}? (use /help)")
                    }
                    None => format!("unknown command: {command}; use /help"),
                };
                self.notify(Level::Error, message);
                false
            }
            Err(error) => {
                self.notify(Level::Error, format!("{error:#}"));
                false
            }
            _ => self.submit(PendingKind::Steering),
        }
    }

    pub(crate) fn dispatch_mcp_panel_action(&mut self, action: pp_mcp::Action) {
        if !matches!(self.state, State::Ready) || self.has_pending() {
            self.notify(
                Level::Warning,
                "Finish or cancel the current task before managing MCP.".into(),
            );
            return;
        }
        let cancellation = pp_core::cancellation::CancellationToken::new();
        if self.send_submission(
            WorkerCommand::Mcp {
                action,
                keep_panel: true,
                cancellation: cancellation.clone(),
            },
            State::ManagingMcp,
        ) {
            self.active_cancellation = Some(cancellation);
            self.secondary_status = Some("Managing MCP servers…".into());
            self.dismiss_mcp_tip();
        }
    }

    pub(crate) fn request_skills(&mut self, request: skills::Request) {
        let open_request = matches!(request, skills::Request::Open | skills::Request::Sources);
        let open_sources = matches!(request, skills::Request::Sources);
        let save_request = matches!(request, skills::Request::Save(_));
        if open_request && self.skill_panel().is_none() {
            let mut panel = match &self.cached_skills {
                Some(cached) => {
                    let mut panel = skills::Panel::new(cached.clone());
                    if open_sources {
                        panel.show_sources();
                    }
                    panel
                }
                None => skills::Panel::loading(open_sources),
            };
            panel.busy = true;
            self.replace_settings_view(Some(super::settings::SettingsView::Skills(panel)));
        }
        match self.skill_worker.requests.send(request) {
            Ok(()) => {
                self.skills_pending = true;
                self.file_query = None;
                self.menu = None;
                if let Some(panel) = self.skill_panel_mut() {
                    panel.busy = true;
                    panel.saving = save_request;
                }
            }
            Err(_) => {
                if let Some(panel) = self.skill_panel_mut() {
                    panel.busy = false;
                    panel.loading = false;
                    panel.saving = false;
                }
                self.notify(Level::Error, "Skill management worker unavailable.".into());
            }
        }
    }

    pub(crate) fn close_plugin_panel(&mut self) {
        if let Some(panel) = self.plugin_panel.take()
            && let Some(batch_id) = panel.pending_install_batch_id()
        {
            self.submit_plugin_cancel_install(batch_id);
        }
    }

    fn check_plugin_panel_ready(&mut self) -> bool {
        if !matches!(self.state, State::Ready) || self.has_pending() {
            let message = if matches!(self.state, State::Unavailable) {
                self.unavailable
                    .clone()
                    .unwrap_or_else(|| "Model configuration unavailable.".into())
            } else {
                "Finish or cancel the current task before managing plugins.".into()
            };
            if let Some(panel) = &mut self.plugin_panel {
                panel.set_error(message);
            }
            return false;
        }
        true
    }

    pub(crate) fn submit_plugin_panel_command(&mut self, command: crate::commands::PluginCommand) {
        if !self.check_plugin_panel_ready() {
            return;
        }
        let status = match &command {
            crate::commands::PluginCommand::SyncOfficial { .. } => {
                "Syncing official plugins marketplace…"
            }
            crate::commands::PluginCommand::MarketplaceAdd(_) => "Adding marketplace…",
            crate::commands::PluginCommand::MarketplaceUpdate(_) => "Updating marketplace(s)…",
            _ => "Managing plugins…",
        };
        let cancellation = pp_core::cancellation::CancellationToken::new();
        if self.send(
            WorkerCommand::Plugin {
                command,
                keep_panel: true,
                cancellation: cancellation.clone(),
            },
            State::ManagingPlugins,
        ) {
            self.active_cancellation = Some(cancellation);
            self.secondary_status = Some(status.into());
            if let Some(panel) = &mut self.plugin_panel {
                panel.busy = true;
            }
        }
    }

    pub(crate) fn submit_plugin_prepare_install(&mut self, targets: Vec<String>) {
        if targets.is_empty() || !self.check_plugin_panel_ready() {
            return;
        }
        let cancellation = pp_core::cancellation::CancellationToken::new();
        if self.send(
            WorkerCommand::PluginPrepareInstall {
                targets,
                cancellation: cancellation.clone(),
            },
            State::ManagingPlugins,
        ) {
            self.active_cancellation = Some(cancellation);
            self.secondary_status = Some("Preparing plugin installation…".into());
            if let Some(panel) = &mut self.plugin_panel {
                panel.busy = true;
            }
        }
    }

    pub(crate) fn submit_plugin_commit_install(&mut self, batch_id: u64) {
        if !self.check_plugin_panel_ready() {
            return;
        }
        let cancellation = pp_core::cancellation::CancellationToken::new();
        if self.send(
            WorkerCommand::PluginCommitInstall {
                batch_id,
                cancellation: cancellation.clone(),
            },
            State::ManagingPlugins,
        ) {
            self.active_cancellation = Some(cancellation);
            self.secondary_status = Some("Installing plugin(s)…".into());
            if let Some(panel) = &mut self.plugin_panel {
                panel.busy = true;
            }
        }
    }

    pub(crate) fn submit_plugin_cancel_install(&mut self, batch_id: u64) {
        if let Some(sender) = &self.commands {
            let _ = sender.send(WorkerCommand::PluginCancelInstall { batch_id });
        }
    }

    pub(crate) fn apply_menu_action(&mut self, action: MenuAction, confirm: bool) -> bool {
        if confirm && matches!(action, MenuAction::Model(_)) && !matches!(self.state, State::Ready)
        {
            return false;
        }
        if matches!(
            action,
            MenuAction::File(_) | MenuAction::FileDirectory(_) | MenuAction::FileParent
        ) && (self.file_query.is_none() || files::query(&self.input) != self.file_query)
        {
            self.refresh_candidates(false);
            return false;
        }
        match action {
            MenuAction::PendingInput(id) => {
                if confirm {
                    self.recall_pending(id);
                }
            }
            MenuAction::FileDirectory(index) => {
                if let Some(path) = self.file_paths.get(index)
                    && let Some((directory, true)) = files::child(path, &self.file_directory)
                {
                    self.file_directory = directory.to_owned();
                }
                self.complete_file_directory();
            }
            MenuAction::FileParent => {
                self.file_directory = files::parent_directory(&self.file_directory);
                self.complete_file_directory();
            }
            MenuAction::File(index) => {
                let Some(path) = self.file_paths.get(index) else {
                    self.refresh_file_menu(true);
                    return false;
                };
                files::insert(
                    &mut self.input,
                    self.file_query.as_ref().expect("checked current query"),
                    path,
                );
                self.menu = None;
                self.file_query = None;
                self.menu_dismissed = true;
                self.load_image_references(false, PendingKind::Steering);
            }
            MenuAction::McpSubcommand(index) => {
                let (name, _, argument) = pp_mcp::SUBCOMMANDS[index];
                self.input = editor();
                self.input
                    .insert_str(format!("/mcp {name}{}", if argument { " " } else { "" }));
                self.refresh_candidates(true);
                return confirm && !argument && self.submit(PendingKind::Steering);
            }
            MenuAction::McpServer(index) => {
                if let Some(entry) = self.mcp_view.entries.get(index) {
                    let action = self.input.lines()[0]
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("")
                        .to_owned();
                    let name = entry.name.clone();
                    self.input = editor();
                    self.input.insert_str(format!("/mcp {action} {name}"));
                    self.menu = None;
                    self.menu_dismissed = true;
                    return confirm && self.submit(PendingKind::Steering);
                }
            }
            MenuAction::PluginSubcommand(index) => {
                let (name, _, argument) = crate::commands::PLUGIN_SUBCOMMANDS[index];
                self.input = editor();
                self.input.insert_str(format!(
                    "/plugins {name}{}",
                    if argument { " " } else { "" }
                ));
                self.refresh_candidates(true);
                return confirm && !argument && self.submit(PendingKind::Steering);
            }
            MenuAction::PluginName(index) => {
                let name =
                    self.plugins.lock().ok().and_then(|guard| {
                        guard.entries().get(index).map(|entry| entry.name.clone())
                    });
                if let Some(name) = name {
                    let action = self.input.lines()[0]
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("")
                        .to_owned();
                    self.input = editor();
                    self.input.insert_str(format!("/plugins {action} {name}"));
                    self.menu = None;
                    self.menu_dismissed = true;
                    return confirm && self.submit(PendingKind::Steering);
                }
            }
            MenuAction::PluginInstallTarget(index) => {
                let target = self.plugins.lock().ok().and_then(|guard| {
                    guard
                        .marketplace_plugins()
                        .get(index)
                        .map(|entry| format!("{}@{}", entry.name, entry.marketplace))
                });
                if let Some(target) = target {
                    self.input = editor();
                    self.input.insert_str(format!("/plugins install {target}"));
                    self.menu = None;
                    self.menu_dismissed = true;
                    return confirm && self.submit(PendingKind::Steering);
                }
            }
            MenuAction::Command(index) => {
                let spec = &COMMANDS[index];
                self.input = editor();
                if confirm && spec.requires_argument() {
                    self.input.insert_str(format!("{} ", spec.name));
                    self.refresh_candidates(true);
                    return false;
                }
                self.input.insert_str(spec.name);
                self.refresh_candidates(true);
                return confirm && self.submit(PendingKind::Steering);
            }
            MenuAction::FileCommand(index) => {
                self.input = editor();
                self.input
                    .insert_str(self.file_commands.entries[index].name.as_str());
                self.refresh_candidates(true);
                return confirm && self.submit(PendingKind::Steering);
            }
            MenuAction::SkillCommand(index) => {
                self.input = editor();
                self.input.insert_str("/");
                self.input
                    .insert_str(self.invocable_skills[index].name.as_str());
                self.refresh_candidates(true);
                return confirm && self.submit(PendingKind::Steering);
            }
            MenuAction::Model(index) if confirm => {
                self.apply_model_action(model::Action::SelectModel(index))
            }
            MenuAction::Model(index) => {
                let reference = self.choices[index].reference.clone();
                self.open_model_panel(&reference, false);
            }
            MenuAction::Effort(level) => {
                self.input = editor();
                self.input.insert_str(format!("/effort {}", level.as_str()));
                self.refresh_candidates(true);
                return confirm && self.submit(PendingKind::Steering);
            }
            MenuAction::PermissionMode(mode) => {
                return self.complete_permission_mode(mode, confirm);
            }
            MenuAction::SandboxMode(mode) => {
                self.input = editor();
                self.input.insert_str(format!("/sandbox {}", mode.as_str()));
                self.refresh_candidates(true);
                return confirm && self.submit(PendingKind::Steering);
            }
            MenuAction::DumpMode(mode) => {
                self.input = editor();
                self.input.insert_str(format!("/dump {}", mode.as_str()));
                self.refresh_candidates(true);
                return confirm && self.submit(PendingKind::Steering);
            }
            MenuAction::CopyMode(mode) => {
                self.input = editor();
                self.input.insert_str(format!("/copy {}", mode.as_str()));
                self.refresh_candidates(true);
                return confirm && self.submit(PendingKind::Steering);
            }
            MenuAction::SettingTab(tab) => return self.complete_setting_tab(tab, confirm),
            MenuAction::ThemeIcon(mode) => {
                return self.complete_theme_argument(mode.as_str(), confirm);
            }
            MenuAction::ThemeColor(theme) => {
                return self.complete_theme_argument(theme.as_str(), confirm);
            }
            MenuAction::ThemeTool(style) => {
                return self.complete_theme_argument(style.as_str(), confirm);
            }
            other => {
                if let Some(exit) = self.apply_slash_arg_menu_action(other, confirm) {
                    return exit;
                }
            }
        }
        false
    }

    pub(crate) fn shutdown_background_tasks(&mut self) -> Result<()> {
        // The isolated test worker is cancelled by its owner; the normal Agent cleanup path
        // stays unchanged.
        #[cfg(debug_assertions)]
        if let Some(worker) = self.mock_worker.as_ref() {
            worker.cancel();
        }
        self.plan_list_panel = None;
        self.plan_list_pending = None;
        self.plan_reenter_standby = false;
        if let Some(token) = &self.active_cancellation {
            token.cancel();
        }
        self.close_ask_on_exit();
        let binding = self
            .subagent_control
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // Every chain is attempted; the first error keeps its CleanupError type and is returned
        // for the exit code.
        let mut failure: Option<anyhow::Error> = None;
        if let Some(binding) = binding
            && let Err(error) = binding.shutdown()
        {
            failure.get_or_insert(error);
        }
        #[cfg(debug_assertions)]
        if let Some(saved) = &self.mock_saved
            && let Some(binding) = saved.subagent_binding()
            && let Err(error) = binding.shutdown()
        {
            failure.get_or_insert(error);
        }
        if let Some(cleanup) = &self.background_cleanup
            && let Err(error) = cleanup.shutdown()
        {
            failure.get_or_insert(error);
        }
        if let Some(mut cleanup) = self.lsp_cleanup.take()
            && let Err(error) = cleanup.stop()
        {
            failure.get_or_insert(error);
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub(crate) fn close_ask_on_exit(&mut self) {
        if self.ask_panel.is_some() || self.ask_reply.is_some() {
            self.desktop_notifications.dialog_closed();
            let child = self
                .ask_id
                .as_ref()
                .is_some_and(|id| id.starts_with("subagent-"));
            if let Some(token) = self.ask_cancellation.take() {
                token.cancel();
            }
            self.ask_id = None;
            if !child
                && self.ask_reply.is_some()
                && let Some(token) = &self.active_cancellation
            {
                token.cancel();
            }
            self.ask_reply = None;
            self.ask_panel = None;
        }
    }
}
