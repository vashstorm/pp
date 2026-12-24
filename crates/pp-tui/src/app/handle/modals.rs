//! Overlay chain of `App::handle_inner`: each panel stage either consumes the event and
//! returns `Some(quit)`, or returns `None` so the next stage sees it. Stages run in the
//! original order, so panel stacking keeps its precedence.

use super::{filter_fullscreen_modal_event, is_ignored_modal_event};
use crate::{App, Event, KeyCode, KeyEventKind, KeyModifiers, State};

impl App {
    /// First-run `/setup` wizard: owns every event while it is open.
    pub(super) fn handle_first_setting_event(
        &mut self,
        event: &Event,
        dirty: &mut bool,
    ) -> Option<bool> {
        if let Some(wizard) = &mut self.first_setting {
            if is_ignored_modal_event(event) {
                return Some(false);
            }
            if matches!(event, Event::Key(key) if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) && key.kind == KeyEventKind::Press)
            {
                return Some(self.handle_ctrl_c(dirty));
            }
            let action = wizard.handle(event.clone());
            self.apply_first_setting_action(action);
            *dirty = true;
            return Some(false);
        }
        None
    }

    /// `/history` / `Ctrl + R` cross-project input history search overlay.
    pub(super) fn handle_history_search_event(
        &mut self,
        event: &Event,
        dirty: &mut bool,
    ) -> Option<bool> {
        self.history_search_panel.as_ref()?;
        if is_ignored_modal_event(event) {
            return Some(false);
        }
        if matches!(event, Event::Key(key) if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) && key.kind == KeyEventKind::Press)
        {
            return Some(self.handle_ctrl_c(dirty));
        }
        let action = match event {
            Event::Key(key) => {
                if let Some(panel) = &mut self.history_search_panel {
                    panel.key(*key)
                } else {
                    crate::history_search::Action::None
                }
            }
            Event::Paste(text) => {
                if let Some(panel) = &mut self.history_search_panel {
                    panel.paste(text)
                } else {
                    crate::history_search::Action::None
                }
            }
            Event::Mouse(mouse) => {
                if let Some(panel) = &mut self.history_search_panel {
                    match mouse.kind {
                        crossterm::event::MouseEventKind::ScrollUp => panel.wheel(true),
                        crossterm::event::MouseEventKind::ScrollDown => panel.wheel(false),
                        _ => {}
                    }
                }
                crate::history_search::Action::None
            }
            _ => crate::history_search::Action::None,
        };
        match action {
            crate::history_search::Action::None => {}
            crate::history_search::Action::Close => {
                self.history_search_panel = None;
                self.menu_dismissed = true;
            }
            crate::history_search::Action::QueryChanged(query) => {
                self.request_history_search(query);
            }
            crate::history_search::Action::Select { text, images } => {
                self.history_search_panel = None;
                self.clear_input();
                self.shell_mode = false;
                let restored = self.resources.restore_input(images, text);
                self.insert_input(restored);
                self.menu_dismissed = true;
                self.refresh_candidates(false);
            }
        }
        *dirty = true;
        Some(false)
    }

    /// `/doctor` diagnostic overlay.
    pub(super) fn handle_doctor_event(&mut self, event: &Event, dirty: &mut bool) -> Option<bool> {
        self.doctor_panel.as_ref()?;
        if is_ignored_modal_event(event) {
            return Some(false);
        }
        if matches!(event, Event::Key(key) if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) && key.kind == KeyEventKind::Press)
        {
            return Some(self.handle_ctrl_c(dirty));
        }
        let action = match &mut self.doctor_panel {
            Some(panel) => panel.handle(event),
            None => crate::doctor::Action::None,
        };
        match action {
            crate::doctor::Action::None => {}
            crate::doctor::Action::Close => self.close_doctor(),
            crate::doctor::Action::Refresh => self.start_doctor_probe(),
            crate::doctor::Action::Copy => self.copy_doctor_report(),
        }
        *dirty = true;
        Some(false)
    }

    /// `/help` overlay while the completion input has focus; `Ignored` keys fall through.
    pub(super) fn handle_help_event(
        &mut self,
        event: &Event,
        input_focused: bool,
        dirty: &mut bool,
    ) -> Option<bool> {
        if input_focused && let Some(panel) = &mut self.help_panel {
            match panel.handle(event) {
                crate::help::Action::Ignored => {}
                crate::help::Action::Consumed => {
                    self.escape_tap.reset();
                    return Some(false);
                }
                action => {
                    self.escape_tap.reset();
                    if matches!(action, crate::help::Action::Close) {
                        self.help_panel = None;
                    }
                    *dirty = true;
                    return Some(false);
                }
            }
        }
        None
    }

    /// `/plugins` manager: captures input for its panels and two-stage install dialogs.
    pub(super) fn handle_plugin_event(
        &mut self,
        event: &Event,
        input_focused: bool,
        dirty: &mut bool,
    ) -> Option<bool> {
        if let Some(panel) = &mut self.plugin_panel
            && (input_focused || !panel.allows_input())
            && panel.captures(event)
        {
            if is_ignored_modal_event(event) {
                return Some(false);
            }
            if matches!(event, Event::Key(key) if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) && key.kind == KeyEventKind::Press)
            {
                return Some(self.handle_ctrl_c(dirty));
            }
            match panel.handle(event) {
                crate::plugins::Action::None => {}
                crate::plugins::Action::Close => {
                    self.close_plugin_panel();
                    self.menu_dismissed = true;
                    self.refresh_candidates(false);
                }
                crate::plugins::Action::Toggle { name, enabled } => {
                    let cmd = if enabled {
                        crate::commands::PluginCommand::Enable(name)
                    } else {
                        crate::commands::PluginCommand::Disable(name)
                    };
                    self.submit_plugin_panel_command(cmd);
                }
                crate::plugins::Action::PrepareInstall { targets } => {
                    self.submit_plugin_prepare_install(targets);
                }
                crate::plugins::Action::CommitInstall { batch_id } => {
                    self.submit_plugin_commit_install(batch_id);
                }
                crate::plugins::Action::CancelInstall { batch_id } => {
                    self.submit_plugin_cancel_install(batch_id);
                }
                crate::plugins::Action::UpdatePlugin { name } => {
                    self.submit_plugin_panel_command(crate::commands::PluginCommand::Update(Some(
                        name,
                    )));
                }
                crate::plugins::Action::UninstallPlugin { name } => {
                    self.submit_plugin_panel_command(crate::commands::PluginCommand::Uninstall(
                        name,
                    ));
                }
                crate::plugins::Action::MarketplaceAdd { spec } => {
                    self.submit_plugin_panel_command(
                        crate::commands::PluginCommand::MarketplaceAdd(spec),
                    );
                }
                crate::plugins::Action::MarketplaceUpdate { name } => {
                    self.submit_plugin_panel_command(
                        crate::commands::PluginCommand::MarketplaceUpdate(name),
                    );
                }
                crate::plugins::Action::MarketplaceAutoUpdate { name, enabled } => {
                    self.submit_plugin_panel_command(
                        crate::commands::PluginCommand::MarketplaceAutoUpdate { name, enabled },
                    );
                }
                crate::plugins::Action::MarketplaceRemove { name } => {
                    self.submit_plugin_panel_command(
                        crate::commands::PluginCommand::MarketplaceRemove(name),
                    );
                }
                crate::plugins::Action::SyncOfficial { force } => {
                    self.submit_plugin_panel_command(
                        crate::commands::PluginCommand::SyncOfficial { force },
                    );
                }
                crate::plugins::Action::Reload => {
                    self.submit_plugin_panel_command(crate::commands::PluginCommand::Reload);
                }
            }
            *dirty = true;
            return Some(false);
        }
        None
    }

    /// Side-question (`/btw`) panel: copy, close and cancel-while-loading.
    pub(super) fn handle_btw_event(&mut self, event: &Event, dirty: &mut bool) -> Option<bool> {
        if let Some(panel) = &mut self.btw_panel {
            if is_ignored_modal_event(event) {
                return Some(false);
            }
            if matches!(event, Event::Key(key) if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) && key.kind == KeyEventKind::Press)
            {
                return Some(self.handle_ctrl_c(dirty));
            }
            match panel.handle(event) {
                crate::btw::Action::None => {}
                crate::btw::Action::Close => {
                    if panel.is_loading() && matches!(self.state, State::AskingBtw) {
                        if let Some(cancellation) = &self.active_cancellation {
                            cancellation.cancel();
                            self.secondary_status = Some("Cancelling side question...".into());
                            self.state = State::Cancelling;
                        }
                    } else {
                        self.btw_panel = None;
                        self.menu_dismissed = true;
                        self.refresh_candidates(false);
                    }
                }
                crate::btw::Action::Copy => {
                    let answer = panel.answer().to_owned();
                    let chars = answer.chars().count();
                    let summary =
                        format!("Copied side-question answer to clipboard ({chars} chars).");
                    self.start_clipboard_copy(answer, summary);
                }
            }
            *dirty = true;
            return Some(false);
        }
        None
    }

    /// `/mcp` panel: consumes input while it captures the event.
    pub(super) fn handle_mcp_event(
        &mut self,
        event: &Event,
        input_focused: bool,
        dirty: &mut bool,
    ) -> Option<bool> {
        if let Some(panel) = &mut self.mcp_panel
            && (input_focused || !panel.allows_input())
            && panel.captures(event)
        {
            if is_ignored_modal_event(event) {
                return Some(false);
            }
            if matches!(event, Event::Key(key) if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) && key.kind == KeyEventKind::Press)
            {
                return Some(self.handle_ctrl_c(dirty));
            }
            match panel.handle(event) {
                crate::mcp::Action::None => {}
                crate::mcp::Action::Close => {
                    self.mcp_panel = None;
                    self.menu_dismissed = true;
                    self.refresh_candidates(false);
                }
                crate::mcp::Action::Toggle { name, enabled } => {
                    let action = if enabled {
                        pp_mcp::Action::Enable(name)
                    } else {
                        pp_mcp::Action::Disable(name)
                    };
                    self.dispatch_mcp_panel_action(action);
                }
                crate::mcp::Action::Reconnect { name } => {
                    self.dispatch_mcp_panel_action(pp_mcp::Action::Reconnect(name));
                }
                crate::mcp::Action::Reload => {
                    self.dispatch_mcp_panel_action(pp_mcp::Action::Reload);
                }
            }
            *dirty = true;
            return Some(false);
        }
        None
    }

    /// Agent Hub: owns input while no ask panel is open.
    pub(super) fn handle_hub_event(&mut self, event: &Event, dirty: &mut bool) -> Option<bool> {
        if self.ask_panel.is_none() && self.subagent_panel.is_some() {
            if let Some(quit) = filter_fullscreen_modal_event(event) {
                return Some(quit);
            }
            if crate::app::hub::is_hub_toggle(event) {
                self.close_hub();
                *dirty = true;
                return Some(false);
            }
            let (close, commands) = self.hub_handle(event.clone());
            self.apply_hub_commands(commands);
            if close {
                self.close_hub();
            }
            *dirty = true;
            return Some(false);
        }
        None
    }

    /// `/login` panel: mouse moves are dropped and Ctrl + C cancels the pending flow.
    pub(super) fn handle_auth_event(&mut self, event: &Event, dirty: &mut bool) -> Option<bool> {
        if let Some(panel) = &mut self.auth_panel {
            if is_ignored_modal_event(event) {
                return Some(false);
            }
            if matches!(event, Event::Key(key) if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
            {
                return Some(
                    matches!(event, Event::Key(key) if key.kind == KeyEventKind::Press)
                        && self.handle_ctrl_c(dirty),
                );
            }
            let action = panel.handle(event.clone());
            self.apply_auth_action(action);
            *dirty = true;
            return Some(false);
        }
        None
    }

    /// `/setting` tabbed panel: delegates the whole event to the settings state machine.
    pub(super) fn handle_settings_panel_event(
        &mut self,
        event: &Event,
        dirty: &mut bool,
    ) -> Option<bool> {
        if self.active_settings_tab().is_some() {
            return Some(self.handle_settings_event(event.clone(), dirty));
        }
        None
    }

    /// `/context` panel: full-screen modal with its own action mapping.
    pub(super) fn handle_context_event(&mut self, event: &Event, dirty: &mut bool) -> Option<bool> {
        if let Some(panel) = &mut self.context_panel {
            if let Some(quit) = filter_fullscreen_modal_event(event) {
                return Some(quit);
            }
            self.escape_tap.reset();
            let action = panel.handle(event.clone());
            self.apply_context_action(action);
            *dirty = true;
            return Some(false);
        }
        None
    }

    /// Plan-abandon confirmation: the only input it accepts is a key for the dialog.
    pub(super) fn handle_plan_leave_event(
        &mut self,
        event: &Event,
        dirty: &mut bool,
    ) -> Option<bool> {
        // The abandon confirmation owns the input; paste, mouse and global shortcuts cannot
        // bypass it.
        if let Some(panel) = &mut self.plan_leave_confirmation {
            if let Some(quit) = filter_fullscreen_modal_event(event) {
                return Some(quit);
            }
            if let Event::Key(key) = event.clone() {
                let action = panel.key(key);
                self.apply_plan_leave_action(action);
            }
            *dirty = true;
            return Some(false);
        }
        None
    }
}
