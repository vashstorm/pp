//! Command and prompt submission logic for `App`.

use crate::{
    App, Command, Level, PendingKind, PlanCommand, Result, State, WorkerCommand, commands, editor,
    help, skills,
};
use anyhow::Context;

impl App {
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
            let action = action.as_ref().unwrap_or(&pp_mcp::Action::List);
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
}
