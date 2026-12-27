use crate::{
    App, COMMANDS, Level, MenuAction, ModelPickerDraft, PendingKind, Result, State, ThinkLevel,
    WorkerCommand, editor, files, help, model, skills,
};

impl App {
    pub(crate) fn show_help(&mut self) {
        self.open_help_panel(help::Panel::help(&self.file_commands));
    }

    pub(crate) fn open_help_panel(&mut self, panel: help::Panel) {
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
