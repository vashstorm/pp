//! Unified Setting TUI coordination layer: tab switching, general settings panel
//! interaction, preview rollback and command/completion wiring.
use crate::{
    App, Event, KeyCode, KeyEventKind, KeyModifiers, Level, PendingKind, State, WorkerCommand,
    commands::hooks, editor, roles, settings, skills, themes,
};
use crossterm::event::{MouseButton, MouseEventKind};
use pp_config::config::Settings;
use ratatui::layout::Rect;

pub(crate) enum SettingsView {
    General(Box<settings::Panel>),
    Roles(roles::Panel),
    Themes(Box<themes::Panel>),
    Skills(skills::Panel),
    Hooks(settings::hooks::Panel),
}

impl SettingsView {
    pub(crate) fn tab(&self) -> settings::Tab {
        match self {
            Self::General(_) => settings::Tab::General,
            Self::Roles(_) => settings::Tab::Roles,
            Self::Themes(_) => settings::Tab::Themes,
            Self::Skills(_) => settings::Tab::Skills,
            Self::Hooks(_) => settings::Tab::Hooks,
        }
    }

    fn is_saving(&self) -> bool {
        match self {
            Self::General(panel) => panel.is_saving(),
            Self::Roles(panel) => panel.busy,
            Self::Themes(panel) => panel.busy,
            Self::Skills(panel) => panel.is_saving(),
            Self::Hooks(panel) => panel.saving,
        }
    }

    #[cfg(test)]
    fn general(&self) -> Option<&settings::Panel> {
        match self {
            Self::General(panel) => Some(panel),
            _ => None,
        }
    }

    fn general_mut(&mut self) -> Option<&mut settings::Panel> {
        match self {
            Self::General(panel) => Some(panel),
            _ => None,
        }
    }

    fn roles(&self) -> Option<&roles::Panel> {
        match self {
            Self::Roles(panel) => Some(panel),
            _ => None,
        }
    }

    fn roles_mut(&mut self) -> Option<&mut roles::Panel> {
        match self {
            Self::Roles(panel) => Some(panel),
            _ => None,
        }
    }

    fn themes(&self) -> Option<&themes::Panel> {
        match self {
            Self::Themes(panel) => Some(panel),
            _ => None,
        }
    }

    fn themes_mut(&mut self) -> Option<&mut themes::Panel> {
        match self {
            Self::Themes(panel) => Some(panel),
            _ => None,
        }
    }

    fn skills(&self) -> Option<&skills::Panel> {
        match self {
            Self::Skills(panel) => Some(panel),
            _ => None,
        }
    }

    fn skills_mut(&mut self) -> Option<&mut skills::Panel> {
        match self {
            Self::Skills(panel) => Some(panel),
            _ => None,
        }
    }

    fn hooks_mut(&mut self) -> Option<&mut settings::hooks::Panel> {
        match self {
            Self::Hooks(panel) => Some(panel),
            _ => None,
        }
    }
}

impl App {
    #[cfg(test)]
    pub(crate) fn settings_panel(&self) -> Option<&settings::Panel> {
        self.settings_view.as_ref().and_then(SettingsView::general)
    }

    pub(crate) fn settings_panel_mut(&mut self) -> Option<&mut settings::Panel> {
        self.settings_view
            .as_mut()
            .and_then(SettingsView::general_mut)
    }

    pub(crate) fn roles_panel(&self) -> Option<&roles::Panel> {
        self.settings_view.as_ref().and_then(SettingsView::roles)
    }

    pub(crate) fn roles_panel_mut(&mut self) -> Option<&mut roles::Panel> {
        self.settings_view
            .as_mut()
            .and_then(SettingsView::roles_mut)
    }

    pub(crate) fn themes_panel(&self) -> Option<&themes::Panel> {
        self.settings_view.as_ref().and_then(SettingsView::themes)
    }

    pub(crate) fn themes_panel_mut(&mut self) -> Option<&mut themes::Panel> {
        self.settings_view
            .as_mut()
            .and_then(SettingsView::themes_mut)
    }

    pub(crate) fn skill_panel(&self) -> Option<&skills::Panel> {
        self.settings_view.as_ref().and_then(SettingsView::skills)
    }

    pub(crate) fn skill_panel_mut(&mut self) -> Option<&mut skills::Panel> {
        self.settings_view
            .as_mut()
            .and_then(SettingsView::skills_mut)
    }

    pub(crate) fn hooks_panel_mut(&mut self) -> Option<&mut settings::hooks::Panel> {
        self.settings_view
            .as_mut()
            .and_then(SettingsView::hooks_mut)
    }

    pub(crate) fn active_settings_tab(&self) -> Option<settings::Tab> {
        self.settings_view.as_ref().map(SettingsView::tab)
    }

    fn settings_tab_busy(&self) -> bool {
        self.settings_view
            .as_ref()
            .is_some_and(SettingsView::is_saving)
    }

    fn roles_picker_open(&self) -> bool {
        self.roles_panel().is_some_and(roles::Panel::is_picking)
    }

    fn settings_typing_input(&self) -> bool {
        match &self.settings_view {
            Some(SettingsView::General(panel)) => panel.is_typing_input(),
            Some(SettingsView::Roles(panel)) => panel.is_typing_input(),
            Some(SettingsView::Skills(panel)) => panel.is_searching(),
            _ => false,
        }
    }

    fn active_settings_bar(&self) -> Option<(settings::Tab, Rect)> {
        match &self.settings_view {
            Some(SettingsView::General(panel)) => Some((settings::Tab::General, panel.area)),
            Some(SettingsView::Roles(panel)) => Some((settings::Tab::Roles, panel.area)),
            Some(SettingsView::Themes(panel)) => Some((settings::Tab::Themes, panel.area)),
            Some(SettingsView::Hooks(panel)) => Some((settings::Tab::Hooks, panel.area)),
            Some(SettingsView::Skills(panel)) => Some((settings::Tab::Skills, panel.area)),
            None => None,
        }
    }

    pub(crate) fn replace_settings_view(&mut self, next: Option<SettingsView>) {
        let next_tab = next.as_ref().map(SettingsView::tab);
        if let Some(SettingsView::Themes(panel)) = self.settings_view.take()
            && next_tab != Some(settings::Tab::Themes)
        {
            // Leaving Themes without saving restores the appearance persisted before entry, so
            // hover previews never leak out.
            self.apply_appearance(panel.saved_appearance());
        }
        if next_tab != Some(settings::Tab::Skills) {
            self.skills_pending = false;
        }
        self.settings_view = next;
    }

    pub(crate) fn clear_themes_saved(&mut self) {
        if matches!(self.settings_view, Some(SettingsView::Themes(_))) {
            self.settings_view = None;
        }
    }

    pub(crate) fn open_settings(&mut self, tab: settings::Tab) {
        match tab {
            settings::Tab::General => {
                self.dismiss_completion();
                if let Some(path) = self.settings_path.clone() {
                    let mut panel = settings::Panel::loading(
                        path.display().to_string(),
                        self.cached_settings.clone(),
                    );
                    if let Err(error) = self.settings_worker.load(&path) {
                        panel.apply_loaded(Err(error));
                    }
                    self.replace_settings_view(Some(SettingsView::General(Box::new(panel))));
                } else {
                    let mut panel = settings::Panel::loading(
                        "(memory only)".to_owned(),
                        self.cached_settings.clone(),
                    );
                    panel.apply_loaded(Ok(Settings::default()));
                    self.replace_settings_view(Some(SettingsView::General(Box::new(panel))));
                }
            }
            settings::Tab::Roles => self.open_roles(),
            settings::Tab::Themes => {
                self.open_themes();
                if let Some(panel) = self.themes_panel_mut() {
                    panel.focus_sidebar();
                }
            }
            settings::Tab::Skills => {
                self.request_skills(skills::Request::Open);
                if let Some(panel) = self.skill_panel_mut() {
                    panel.focus_sidebar();
                }
            }
            settings::Tab::Hooks => {
                self.dismiss_completion();
                self.replace_settings_view(Some(SettingsView::Hooks(
                    settings::hooks::Panel::default(),
                )));
            }
        }
    }

    pub(crate) fn submit_setting_command(&mut self, tab: crate::commands::SettingTab) {
        let target = settings::Tab::from_command_tab(tab);
        self.remember_input();
        self.clear_input();
        self.open_settings(target);
    }

    pub(crate) fn submit_hooks_command(&mut self, action: hooks::Action) {
        self.submit_setting_command(crate::commands::SettingTab::Hooks);
        if let hooks::Action::Set { number, enabled } = action {
            let id = self
                .hook_listing
                .as_ref()
                .map_err(|message| anyhow::anyhow!("{message}"))
                .and_then(|listing| hooks::native_id(listing, number))
                .map(str::to_owned);
            match id {
                Ok(id) => self.request_hook_change(id, enabled),
                Err(error) => self.finish_hook_change(Err(error)),
            }
        }
    }

    fn request_hook_change(&mut self, id: String, enabled: bool) {
        if !matches!(self.state, State::Ready | State::Unavailable)
            || self.active_cancellation.is_some()
        {
            self.finish_hook_change(Err(anyhow::anyhow!(
                "Finish or cancel the current task before changing hooks."
            )));
            return;
        }
        let result = if let Some(commands) = &self.commands {
            commands
                .send(WorkerCommand::SetHookEnabled { id, enabled })
                .map_err(|_| anyhow::anyhow!("Agent worker stopped."))
        } else if let Some(bootstrap) = self.bootstrap.clone() {
            self.settings_worker.save_hook(bootstrap, id, enabled)
        } else {
            Err(anyhow::anyhow!("Hook configuration is unavailable."))
        };
        match result {
            Ok(()) => {
                if let Some(panel) = self.hooks_panel_mut() {
                    panel.begin_save();
                }
            }
            Err(error) => self.finish_hook_change(Err(error)),
        }
    }

    pub(crate) fn finish_hook_change(
        &mut self,
        result: anyhow::Result<pp_runtime::agent::HookListing>,
    ) {
        let result = result.map(|listing| self.hook_listing = Ok(listing));
        if let Some(panel) = self.hooks_panel_mut() {
            panel.finish_save(result);
        } else if let Err(error) = result {
            self.notify(Level::Error, hooks::single_line(&format!("{error:#}")));
        }
    }

    pub(crate) fn complete_setting_tab(&mut self, tab: settings::Tab, confirm: bool) -> bool {
        let command = self
            .input
            .lines()
            .first()
            .and_then(|line| line.split_whitespace().next())
            .filter(|name| matches!(*name, "/setting" | "/settings" | "/config"))
            .unwrap_or("/setting")
            .to_owned();
        self.input = editor();
        self.input.insert_str(format!("{command} {}", tab.slug()));
        self.refresh_candidates(true);
        confirm && self.submit(PendingKind::Steering)
    }

    pub(crate) fn handle_settings_event(&mut self, event: Event, dirty: &mut bool) -> bool {
        self.escape_tap.reset();
        if let Some(quit) = super::handle::filter_fullscreen_modal_event(&event) {
            return quit;
        }
        if let Some(target) = self.handle_settings_tab_shortcut(&event) {
            if Some(target) != self.active_settings_tab() {
                self.open_settings(target);
            }
            *dirty = true;
            return false;
        }
        match self.settings_view.as_mut() {
            Some(SettingsView::General(panel)) => {
                let action = panel.handle(event);
                self.apply_settings_action(action);
            }
            Some(SettingsView::Roles(panel)) => {
                let action = panel.handle(event);
                self.apply_roles_action(action);
            }
            Some(SettingsView::Themes(panel)) => {
                let action = panel.handle(event);
                self.apply_themes_action(action);
            }
            Some(SettingsView::Hooks(panel)) => {
                match panel.handle(event, self.hook_listing.as_ref().ok()) {
                    settings::hooks::Action::None => {}
                    settings::hooks::Action::Close => {
                        self.replace_settings_view(None);
                        self.dismiss_completion();
                    }
                    settings::hooks::Action::Toggle { id, enabled } => {
                        self.request_hook_change(id, enabled)
                    }
                }
            }
            Some(SettingsView::Skills(panel)) => {
                self.escape_tap.reset();
                match panel.handle(event) {
                    skills::Action::None => {}
                    skills::Action::Cancel => {
                        self.replace_settings_view(None);
                        self.dismiss_completion();
                    }
                    skills::Action::Save(selection) => {
                        self.request_skills(skills::Request::Save(selection))
                    }
                    skills::Action::Reload => self.request_skills(skills::Request::Reload),
                    skills::Action::Preview(selection) => {
                        self.request_skills(skills::Request::Preview(selection))
                    }
                }
            }
            None => {}
        }
        *dirty = true;
        false
    }

    fn handle_settings_tab_shortcut(&self, event: &Event) -> Option<settings::Tab> {
        if self.settings_tab_busy() {
            return None;
        }
        match event {
            Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
                let (active, area) = self.active_settings_bar()?;
                settings::render::tab_at_column(active, area, mouse.column, mouse.row)
            }
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                let active = self.active_settings_tab()?;
                if self.settings_typing_input() {
                    return None;
                }
                if !key.modifiers.is_empty() && key.modifiers != KeyModifiers::CONTROL {
                    return None;
                }
                // While the Roles-page model/effort picker is open, unmodified ←/→ scroll
                // selections and must not switch the outer tab; Ctrl + ←/→ is still the explicit
                // tab-switch gesture.
                if key.modifiers.is_empty() && self.roles_picker_open() {
                    return None;
                }
                match key.code {
                    KeyCode::Left => Some(active.prev()),
                    KeyCode::Right => Some(active.next()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn apply_settings_action(&mut self, action: settings::Action) {
        match action {
            settings::Action::None => {}
            settings::Action::Close => {
                self.replace_settings_view(None);
                self.dismiss_completion();
            }
            settings::Action::Reload => {
                if let Some(path) = self.settings_path.clone() {
                    if let Err(error) = self.settings_worker.load(&path)
                        && let Some(panel) = self.settings_panel_mut()
                    {
                        panel.apply_loaded(Err(error));
                    }
                } else if let Some(panel) = self.settings_panel_mut() {
                    panel.apply_loaded(Ok(Settings::default()));
                }
            }
            settings::Action::Save(patch) => {
                if let Some(path) = self.settings_path.clone() {
                    if let Err(error) =
                        self.settings_worker
                            .save_with_logging(&path, patch, self.logging.clone())
                        && let Some(panel) = self.settings_panel_mut()
                    {
                        panel.apply_saved(Err(error));
                    }
                } else if let Some(panel) = self.settings_panel_mut() {
                    panel.apply_saved(Err(anyhow::anyhow!("settings.yml path is unavailable")));
                }
            }
        }
    }

    pub(crate) fn receive_settings(&mut self) -> bool {
        let mut changed = false;
        while let Some(reply) = self.settings_worker.try_recv() {
            match reply {
                settings::Reply::HookSaved(result) => self.finish_hook_change(result),
                settings::Reply::Loaded(result) => {
                    if let Ok(settings) = &result {
                        self.cached_settings = Some(settings.clone());
                        self.external_editor = settings.tui.editor.clone();
                    }
                    if let Some(panel) = self.settings_panel_mut() {
                        panel.apply_loaded(result);
                    }
                }
                settings::Reply::Saved(result) => match result {
                    Ok(saved) => {
                        self.cached_settings = Some(saved.clone());
                        self.external_editor = saved.tui.editor.clone();
                        self.cost_display = saved.cost.clone();
                        self.conversation
                            .set_bash_timeout(saved.bash_timeout_seconds);
                        self.pending_max_fps = Some(saved.tui.max_fps);
                        self.permission.set_config(saved.tools.clone());
                        self.permission_mode = Some(self.permission.snapshot());
                        if let Some(usage) = &mut self.usage {
                            usage.auto_compact = saved.auto_compact;
                            usage.threshold_percent = saved.auto_compact_threshold_percent;
                        }
                        if let Some(panel) = &mut self.context_panel {
                            panel.update_compaction_policy(
                                saved.auto_compact,
                                saved.auto_compact_threshold_percent,
                            );
                        }
                        if let Some(commands) = &self.commands
                            && (commands
                                .send(crate::WorkerCommand::UpdateCompactionPolicy {
                                    auto_compact: saved.auto_compact,
                                    threshold_percent: saved.auto_compact_threshold_percent,
                                })
                                .is_err()
                                || commands
                                    .send(crate::WorkerCommand::SyncPermissions)
                                    .is_err()
                                || commands
                                    .send(crate::WorkerCommand::SyncSandboxSettings(
                                        saved.tools.sandbox.mode,
                                    ))
                                    .is_err()
                                || commands
                                    .send(crate::WorkerCommand::SyncWebSearchSettings(
                                        saved.web_search.clone(),
                                    ))
                                    .is_err()
                                || commands
                                    .send(crate::WorkerCommand::SyncTaskMaxConcurrency(
                                        saved.task.max_concurrency,
                                    ))
                                    .is_err())
                        {
                            self.fail_worker();
                        }
                        if let Some(panel) = self.settings_panel_mut() {
                            panel.apply_saved(Ok(saved));
                        }
                    }
                    Err(error) => {
                        let message = settings::display_error(&error);
                        if let Some(panel) = self.settings_panel_mut() {
                            panel.apply_saved(Err(error));
                        } else {
                            self.notify(Level::Error, message);
                        }
                    }
                },
            }
            changed = true;
        }
        changed
    }
}
