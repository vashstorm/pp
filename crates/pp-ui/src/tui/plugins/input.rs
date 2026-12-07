use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use pp_config::plugins::PluginOrigin;
use unicode_segmentation::UnicodeSegmentation;

use super::{
    Action, Tab,
    state::{ConfirmKind, Modal, marketplace_plugin_key},
};

fn pop_grapheme(text: &mut String) -> bool {
    if let Some((idx, _)) = text.grapheme_indices(true).next_back() {
        text.truncate(idx);
        true
    } else {
        false
    }
}

impl super::Panel {
    pub(in crate::tui) fn allows_input(&self) -> bool {
        false
    }

    pub(in crate::tui) fn captures(&self, event: &Event) -> bool {
        if self.busy
            && let Event::Key(key) = event
            && key.code == KeyCode::Esc
            && key.modifiers.is_empty()
        {
            return false;
        }
        true
    }

    pub(in crate::tui) fn handle(&mut self, event: &Event) -> Action {
        if self.busy {
            return Action::None;
        }
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                self.handle_key(key)
            }
            Event::Paste(text) => {
                let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if normalized.is_empty() {
                    return Action::None;
                }
                if let Some(Modal::AddMarketplace { input }) = &mut self.modal {
                    input.push_str(&normalized);
                } else if self.modal.is_none() && self.searching {
                    match self.tab {
                        Tab::Discover => {
                            self.discover_query.push_str(&normalized);
                            self.discover_selected = 0;
                            self.discover_scroll = 0;
                            self.refresh_discover_matches(None);
                        }
                        Tab::Installed => {
                            self.installed_query.push_str(&normalized);
                            self.installed_selected = 0;
                            self.installed_scroll = 0;
                            self.refresh_installed_matches(None);
                        }
                        _ => {}
                    }
                }
                Action::None
            }
            Event::Mouse(mouse) if self.area.contains((mouse.column, mouse.row).into()) => {
                self.handle_mouse(mouse)
            }
            _ => Action::None,
        }
    }

    fn handle_mouse(&mut self, mouse: &crossterm::event::MouseEvent) -> Action {
        let pos = (mouse.column, mouse.row).into();
        if let Some(Modal::ConfirmInstall { scroll, .. }) = &mut self.modal {
            match mouse.kind {
                MouseEventKind::ScrollUp => *scroll = scroll.saturating_sub(2),
                MouseEventKind::ScrollDown => *scroll = scroll.saturating_add(2),
                _ => {}
            }
            return Action::None;
        }
        if self.modal.is_some() {
            return Action::None;
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.move_selection(-1);
                Action::None
            }
            MouseEventKind::ScrollDown => {
                self.move_selection(1);
                Action::None
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(&(_, tab)) = self.tab_slots.iter().find(|(rect, _)| rect.contains(pos))
                {
                    self.set_tab(tab);
                    return Action::None;
                }
                if self.search_area.contains(pos)
                    && matches!(self.tab, Tab::Discover | Tab::Installed)
                {
                    self.searching = true;
                    return Action::None;
                }
                self.searching = false;
                if self.tab == Tab::Discover
                    && let Some((_, filter_val)) = self
                        .filter_slots
                        .iter()
                        .find(|(rect, _)| rect.contains(pos))
                        .cloned()
                {
                    self.set_marketplace_filter(filter_val);
                    return Action::None;
                }
                if self.list_area.contains(pos) {
                    let row_offset = usize::from(mouse.row - self.list_area.y);
                    match self.tab {
                        Tab::Discover => {
                            let idx = self.discover_scroll + row_offset / 2;
                            if idx < self.discover_matches.len() {
                                self.discover_selected = idx;
                                if mouse.column >= self.list_area.x + 2
                                    && mouse.column <= self.list_area.x + 4
                                {
                                    self.toggle_discover_selection();
                                }
                            }
                        }
                        Tab::Installed => {
                            let idx = self.installed_scroll + row_offset / 2;
                            if idx < self.installed_matches.len() {
                                self.installed_selected = idx;
                                if mouse.column == self.list_area.x + 2
                                    && let Some(plugin) = self.current_installed_item()
                                {
                                    return Action::Toggle {
                                        name: plugin.name.clone(),
                                        enabled: !plugin.enabled,
                                    };
                                }
                            }
                        }
                        Tab::Marketplaces => {
                            let idx = if row_offset == 0 && self.marketplaces_scroll == 0 {
                                0
                            } else if self.marketplaces_scroll == 0 {
                                1 + (row_offset - 1) / 2
                            } else {
                                self.marketplaces_scroll + row_offset / 2
                            };
                            if idx <= self.marketplaces.len() {
                                self.marketplaces_selected = idx;
                                if idx == 0 {
                                    self.modal = Some(Modal::AddMarketplace {
                                        input: String::new(),
                                    });
                                }
                            }
                        }
                        Tab::Errors => {}
                    }
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    fn handle_key(&mut self, key: &KeyEvent) -> Action {
        let pressed = key.kind == KeyEventKind::Press;

        if self.modal.is_some() {
            return self.handle_modal_key(key);
        }

        if pressed
            && key.modifiers == KeyModifiers::CONTROL
            && key.code == KeyCode::Char('s')
            && self.tab == Tab::Discover
        {
            self.cycle_marketplace_filter();
            return Action::None;
        }
        if pressed && key.modifiers == KeyModifiers::CONTROL {
            match key.code {
                KeyCode::Right => {
                    self.switch_tab(1);
                    return Action::None;
                }
                KeyCode::Left => {
                    self.switch_tab(-1);
                    return Action::None;
                }
                _ => {}
            }
        }

        if self.searching && matches!(self.tab, Tab::Discover | Tab::Installed) {
            if !key.modifiers.is_empty() && key.modifiers != KeyModifiers::SHIFT {
                return Action::None;
            }
            match key.code {
                KeyCode::Char(ch) => {
                    self.push_search_char(ch);
                    return Action::None;
                }
                KeyCode::Backspace => {
                    self.pop_search_char();
                    return Action::None;
                }
                KeyCode::Esc if pressed => {
                    self.searching = false;
                    self.clear_active_query();
                    return Action::None;
                }
                KeyCode::Enter if pressed => {
                    self.searching = false;
                    return Action::None;
                }
                KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
                    self.searching = false;
                }
                KeyCode::Tab | KeyCode::BackTab if pressed => {
                    self.searching = false;
                    let delta = if key.code == KeyCode::BackTab { -1 } else { 1 };
                    self.switch_tab(delta);
                    return Action::None;
                }
                _ => return Action::None,
            }
        }

        if !key.modifiers.is_empty() && key.modifiers != KeyModifiers::SHIFT {
            return Action::None;
        }

        match key.code {
            KeyCode::Esc if pressed => {
                if self.has_active_query() {
                    self.clear_active_query();
                    Action::None
                } else {
                    Action::Close
                }
            }
            KeyCode::Tab | KeyCode::Right if pressed => {
                self.switch_tab(1);
                Action::None
            }
            KeyCode::BackTab | KeyCode::Left if pressed => {
                self.switch_tab(-1);
                Action::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.move_selection(-1);
                Action::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.move_selection(1);
                Action::None
            }
            KeyCode::PageUp => {
                self.move_selection(-5);
                Action::None
            }
            KeyCode::PageDown => {
                self.move_selection(5);
                Action::None
            }
            KeyCode::Home => {
                self.move_home();
                Action::None
            }
            KeyCode::End => {
                self.move_end();
                Action::None
            }
            KeyCode::Char('/') if pressed && matches!(self.tab, Tab::Discover | Tab::Installed) => {
                self.searching = true;
                Action::None
            }
            KeyCode::Char('r') if pressed => Action::Reload,
            _ if pressed => self.handle_tab_action(key),
            _ => Action::None,
        }
    }

    fn handle_tab_action(&mut self, key: &KeyEvent) -> Action {
        match self.tab {
            Tab::Discover => match key.code {
                KeyCode::Char(' ') => {
                    self.toggle_discover_selection();
                    Action::None
                }
                KeyCode::Char('i') => self.install_selected_discover(),
                KeyCode::Enter => {
                    if let Some(entry) = self.current_discover_item() {
                        let target = marketplace_plugin_key(entry);
                        self.error = None;
                        self.modal = Some(Modal::DiscoverDetail {
                            target,
                            action_idx: 0,
                        });
                    }
                    Action::None
                }
                KeyCode::Char('u') => {
                    if self.marketplaces.is_empty() {
                        Action::SyncOfficial { force: true }
                    } else {
                        Action::MarketplaceUpdate {
                            name: self.marketplace_filter.clone(),
                        }
                    }
                }
                _ => Action::None,
            },
            Tab::Installed => match key.code {
                KeyCode::Char(' ') => {
                    if let Some(plugin) = self.current_installed_item() {
                        Action::Toggle {
                            name: plugin.name.clone(),
                            enabled: !plugin.enabled,
                        }
                    } else {
                        Action::None
                    }
                }
                KeyCode::Enter => {
                    if let Some(name) = self.current_installed_item().map(|p| p.name.clone()) {
                        self.error = None;
                        self.modal = Some(Modal::InstalledDetail {
                            name,
                            action_idx: 0,
                        });
                    }
                    Action::None
                }
                KeyCode::Char('u') => {
                    if let Some(plugin) = self.current_installed_item() {
                        if plugin.origin == PluginOrigin::Installed {
                            Action::UpdatePlugin {
                                name: plugin.name.clone(),
                            }
                        } else {
                            self.set_error(format!(
                                "Plugin `{}` is a local directory; update it directly on disk.",
                                plugin.name
                            ));
                            Action::None
                        }
                    } else {
                        Action::None
                    }
                }
                KeyCode::Char('x') | KeyCode::Delete => {
                    if let Some(plugin) = self.current_installed_item() {
                        if plugin.origin == PluginOrigin::Installed {
                            self.modal = Some(Modal::ConfirmAction {
                                kind: ConfirmKind::UninstallPlugin,
                                target: plugin.name.clone(),
                            });
                        } else {
                            self.set_error(format!(
                                "Plugin `{}` is a local directory; remove it from disk or disable it.",
                                plugin.name
                            ));
                        }
                    }
                    Action::None
                }
                _ => Action::None,
            },
            Tab::Marketplaces => match key.code {
                KeyCode::Char('a') => {
                    self.error = None;
                    self.modal = Some(Modal::AddMarketplace {
                        input: String::new(),
                    });
                    Action::None
                }
                KeyCode::Enter => {
                    if self.marketplaces_selected == 0 {
                        self.error = None;
                        self.modal = Some(Modal::AddMarketplace {
                            input: String::new(),
                        });
                    } else if let Some(name) = self.current_marketplace().map(|m| m.name.clone()) {
                        self.error = None;
                        self.modal = Some(Modal::MarketplaceDetail {
                            name,
                            action_idx: 0,
                        });
                    }
                    Action::None
                }
                KeyCode::Char('u') => self
                    .current_marketplace()
                    .map(|mkt| Action::MarketplaceUpdate {
                        name: Some(mkt.name.clone()),
                    })
                    .unwrap_or(Action::None),
                KeyCode::Char('U') if !self.marketplaces.is_empty() => {
                    Action::MarketplaceUpdate { name: None }
                }
                KeyCode::Char('t') => self
                    .current_marketplace()
                    .map(|mkt| Action::MarketplaceAutoUpdate {
                        name: mkt.name.clone(),
                        enabled: !mkt.auto_update,
                    })
                    .unwrap_or(Action::None),
                KeyCode::Char('x') | KeyCode::Delete => {
                    if let Some(mkt) = self.current_marketplace() {
                        self.modal = Some(Modal::ConfirmAction {
                            kind: ConfirmKind::RemoveMarketplace,
                            target: mkt.name.clone(),
                        });
                    }
                    Action::None
                }
                _ => Action::None,
            },
            Tab::Errors => Action::None,
        }
    }

    fn handle_modal_key(&mut self, key: &KeyEvent) -> Action {
        let pressed = key.kind == KeyEventKind::Press;
        let Some(modal) = self.modal.take() else {
            return Action::None;
        };
        match modal {
            Modal::AddMarketplace { mut input } => {
                if !key.modifiers.is_empty() && key.modifiers != KeyModifiers::SHIFT {
                    self.modal = Some(Modal::AddMarketplace { input });
                    return Action::None;
                }
                match key.code {
                    KeyCode::Esc if pressed => Action::None,
                    KeyCode::Enter if pressed => {
                        let trimmed = input.trim().to_owned();
                        if trimmed.is_empty() {
                            self.set_error(
                                "Enter a marketplace GitHub repo, git URL, JSON URL, or directory."
                                    .to_owned(),
                            );
                            self.modal = Some(Modal::AddMarketplace { input });
                            Action::None
                        } else {
                            self.error = None;
                            Action::MarketplaceAdd { spec: trimmed }
                        }
                    }
                    KeyCode::Backspace => {
                        pop_grapheme(&mut input);
                        self.modal = Some(Modal::AddMarketplace { input });
                        Action::None
                    }
                    KeyCode::Char(ch) => {
                        input.push(ch);
                        self.modal = Some(Modal::AddMarketplace { input });
                        Action::None
                    }
                    _ => {
                        self.modal = Some(Modal::AddMarketplace { input });
                        Action::None
                    }
                }
            }
            Modal::ConfirmInstall {
                batch_id,
                items,
                failed,
                mut scroll,
            } => match key.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') if pressed => {
                    Action::CommitInstall { batch_id }
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') if pressed => {
                    Action::CancelInstall { batch_id }
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    scroll = scroll.saturating_sub(1);
                    self.modal = Some(Modal::ConfirmInstall {
                        batch_id,
                        items,
                        failed,
                        scroll,
                    });
                    Action::None
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    scroll = scroll.saturating_add(1);
                    self.modal = Some(Modal::ConfirmInstall {
                        batch_id,
                        items,
                        failed,
                        scroll,
                    });
                    Action::None
                }
                KeyCode::PageUp => {
                    scroll = scroll.saturating_sub(5);
                    self.modal = Some(Modal::ConfirmInstall {
                        batch_id,
                        items,
                        failed,
                        scroll,
                    });
                    Action::None
                }
                KeyCode::PageDown => {
                    scroll = scroll.saturating_add(5);
                    self.modal = Some(Modal::ConfirmInstall {
                        batch_id,
                        items,
                        failed,
                        scroll,
                    });
                    Action::None
                }
                KeyCode::Home => {
                    self.modal = Some(Modal::ConfirmInstall {
                        batch_id,
                        items,
                        failed,
                        scroll: 0,
                    });
                    Action::None
                }
                KeyCode::End => {
                    self.modal = Some(Modal::ConfirmInstall {
                        batch_id,
                        items,
                        failed,
                        scroll: u16::MAX,
                    });
                    Action::None
                }
                _ => {
                    self.modal = Some(Modal::ConfirmInstall {
                        batch_id,
                        items,
                        failed,
                        scroll,
                    });
                    Action::None
                }
            },
            Modal::ConfirmAction { kind, target } => match key.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') if pressed => match kind {
                    ConfirmKind::UninstallPlugin => Action::UninstallPlugin { name: target },
                    ConfirmKind::RemoveMarketplace => Action::MarketplaceRemove { name: target },
                },
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') if pressed => Action::None,
                _ => {
                    self.modal = Some(Modal::ConfirmAction { kind, target });
                    Action::None
                }
            },
            Modal::DiscoverDetail {
                target,
                mut action_idx,
            } => {
                let can_install = self
                    .marketplace_plugins
                    .iter()
                    .find(|p| marketplace_plugin_key(p) == target)
                    .is_some_and(|p| !p.installed && p.unsupported_reason.is_none());
                let action_count = if can_install { 2 } else { 1 };
                match key.code {
                    KeyCode::Esc if pressed => Action::None,
                    KeyCode::Up | KeyCode::Left | KeyCode::BackTab if pressed => {
                        action_idx = (action_idx + action_count - 1) % action_count;
                        self.modal = Some(Modal::DiscoverDetail { target, action_idx });
                        Action::None
                    }
                    KeyCode::Down | KeyCode::Right | KeyCode::Tab if pressed => {
                        action_idx = (action_idx + 1) % action_count;
                        self.modal = Some(Modal::DiscoverDetail { target, action_idx });
                        Action::None
                    }
                    KeyCode::Enter if pressed => {
                        if can_install && action_idx == 0 {
                            Action::PrepareInstall {
                                targets: vec![target],
                            }
                        } else {
                            Action::None
                        }
                    }
                    _ => {
                        self.modal = Some(Modal::DiscoverDetail { target, action_idx });
                        Action::None
                    }
                }
            }
            Modal::InstalledDetail {
                name,
                mut action_idx,
            } => {
                let Some(plugin) = self.loaded.iter().find(|p| p.name == name).cloned() else {
                    return Action::None;
                };
                let actions = self.installed_detail_actions(&plugin);
                let count = actions.len();
                action_idx = action_idx.min(count.saturating_sub(1));
                match key.code {
                    KeyCode::Esc if pressed => Action::None,
                    KeyCode::Up | KeyCode::Left | KeyCode::BackTab if pressed => {
                        action_idx = (action_idx + count - 1) % count;
                        self.modal = Some(Modal::InstalledDetail { name, action_idx });
                        Action::None
                    }
                    KeyCode::Down | KeyCode::Right | KeyCode::Tab if pressed => {
                        action_idx = (action_idx + 1) % count;
                        self.modal = Some(Modal::InstalledDetail { name, action_idx });
                        Action::None
                    }
                    KeyCode::Enter if pressed => match actions[action_idx] {
                        "Enable plugin" => Action::Toggle {
                            name,
                            enabled: true,
                        },
                        "Disable plugin" => Action::Toggle {
                            name,
                            enabled: false,
                        },
                        "Update plugin" => Action::UpdatePlugin { name },
                        "Uninstall plugin" => {
                            self.modal = Some(Modal::ConfirmAction {
                                kind: ConfirmKind::UninstallPlugin,
                                target: name,
                            });
                            Action::None
                        }
                        _ => Action::None,
                    },
                    _ => {
                        self.modal = Some(Modal::InstalledDetail { name, action_idx });
                        Action::None
                    }
                }
            }
            Modal::MarketplaceDetail {
                name,
                mut action_idx,
            } => {
                let Some(mkt) = self.marketplaces.iter().find(|m| m.name == name).cloned() else {
                    return Action::None;
                };
                let actions = self.marketplace_detail_actions(&mkt);
                let count = actions.len();
                action_idx = action_idx.min(count.saturating_sub(1));
                match key.code {
                    KeyCode::Esc if pressed => Action::None,
                    KeyCode::Up | KeyCode::Left | KeyCode::BackTab if pressed => {
                        action_idx = (action_idx + count - 1) % count;
                        self.modal = Some(Modal::MarketplaceDetail { name, action_idx });
                        Action::None
                    }
                    KeyCode::Down | KeyCode::Right | KeyCode::Tab if pressed => {
                        action_idx = (action_idx + 1) % count;
                        self.modal = Some(Modal::MarketplaceDetail { name, action_idx });
                        Action::None
                    }
                    KeyCode::Enter if pressed => match actions[action_idx] {
                        "Browse in Discover" => {
                            self.tab = Tab::Discover;
                            self.set_marketplace_filter(Some(name));
                            Action::None
                        }
                        "Update marketplace" => Action::MarketplaceUpdate { name: Some(name) },
                        "Enable auto-update" => Action::MarketplaceAutoUpdate {
                            name,
                            enabled: true,
                        },
                        "Disable auto-update" => Action::MarketplaceAutoUpdate {
                            name,
                            enabled: false,
                        },
                        "Remove marketplace" => {
                            self.modal = Some(Modal::ConfirmAction {
                                kind: ConfirmKind::RemoveMarketplace,
                                target: name,
                            });
                            Action::None
                        }
                        _ => Action::None,
                    },
                    _ => {
                        self.modal = Some(Modal::MarketplaceDetail { name, action_idx });
                        Action::None
                    }
                }
            }
        }
    }

    fn switch_tab(&mut self, delta: isize) {
        let idx = Tab::ALL
            .iter()
            .position(|&tab| tab == self.tab)
            .unwrap_or(0);
        let len = Tab::ALL.len() as isize;
        let next = (idx as isize + delta).rem_euclid(len) as usize;
        self.set_tab(Tab::ALL[next]);
    }

    fn toggle_discover_selection(&mut self) {
        let Some(entry) = self.current_discover_item().cloned() else {
            return;
        };
        if entry.installed {
            self.set_error(format!(
                "Plugin `{}` is already installed; manage it in the Installed tab.",
                entry.name
            ));
            return;
        }
        if let Some(reason) = &entry.unsupported_reason {
            self.set_error(format!("Plugin `{}`: {reason}", entry.name));
            return;
        }
        self.error = None;
        let key = marketplace_plugin_key(&entry);
        if !self.selected_discover.remove(&key) {
            self.selected_discover.insert(key);
        }
    }

    fn install_selected_discover(&mut self) -> Action {
        if !self.selected_discover.is_empty() {
            let targets: Vec<String> = self.selected_discover.iter().cloned().collect();
            self.error = None;
            return Action::PrepareInstall { targets };
        }
        let Some(entry) = self.current_discover_item().cloned() else {
            return Action::None;
        };
        if entry.installed {
            self.set_error(format!(
                "Plugin `{}` is already installed; manage it in the Installed tab.",
                entry.name
            ));
            return Action::None;
        }
        if let Some(reason) = &entry.unsupported_reason {
            self.set_error(format!("Plugin `{}`: {reason}", entry.name));
            return Action::None;
        }
        self.error = None;
        Action::PrepareInstall {
            targets: vec![marketplace_plugin_key(&entry)],
        }
    }

    fn push_search_char(&mut self, ch: char) {
        match self.tab {
            Tab::Discover => {
                self.discover_query.push(ch);
                self.discover_selected = 0;
                self.discover_scroll = 0;
                self.refresh_discover_matches(None);
            }
            Tab::Installed => {
                self.installed_query.push(ch);
                self.installed_selected = 0;
                self.installed_scroll = 0;
                self.refresh_installed_matches(None);
            }
            _ => {}
        }
    }

    fn pop_search_char(&mut self) {
        match self.tab {
            Tab::Discover if pop_grapheme(&mut self.discover_query) => {
                self.discover_selected = 0;
                self.discover_scroll = 0;
                self.refresh_discover_matches(None);
            }
            Tab::Installed if pop_grapheme(&mut self.installed_query) => {
                self.installed_selected = 0;
                self.installed_scroll = 0;
                self.refresh_installed_matches(None);
            }
            _ => {}
        }
    }

    fn has_active_query(&self) -> bool {
        match self.tab {
            Tab::Discover => !self.discover_query.is_empty(),
            Tab::Installed => !self.installed_query.is_empty(),
            _ => false,
        }
    }

    fn clear_active_query(&mut self) {
        match self.tab {
            Tab::Discover => {
                self.discover_query.clear();
                self.discover_selected = 0;
                self.discover_scroll = 0;
                self.refresh_discover_matches(None);
            }
            Tab::Installed => {
                self.installed_query.clear();
                self.installed_selected = 0;
                self.installed_scroll = 0;
                self.refresh_installed_matches(None);
            }
            _ => {}
        }
    }

    fn move_selection(&mut self, delta: isize) {
        match self.tab {
            Tab::Discover => {
                self.discover_selected =
                    move_index(self.discover_selected, self.discover_matches.len(), delta);
            }
            Tab::Installed => {
                self.installed_selected =
                    move_index(self.installed_selected, self.installed_matches.len(), delta);
            }
            Tab::Marketplaces => {
                self.marketplaces_selected = move_index(
                    self.marketplaces_selected,
                    self.marketplaces.len() + 1,
                    delta,
                );
            }
            Tab::Errors => {
                self.errors_scroll = move_index(self.errors_scroll, self.diagnostics.len(), delta);
            }
        }
    }

    fn move_home(&mut self) {
        match self.tab {
            Tab::Discover => {
                self.discover_selected = 0;
                self.discover_scroll = 0;
            }
            Tab::Installed => {
                self.installed_selected = 0;
                self.installed_scroll = 0;
            }
            Tab::Marketplaces => {
                self.marketplaces_selected = 0;
                self.marketplaces_scroll = 0;
            }
            Tab::Errors => self.errors_scroll = 0,
        }
    }

    fn move_end(&mut self) {
        match self.tab {
            Tab::Discover => {
                self.discover_selected = self.discover_matches.len().saturating_sub(1);
            }
            Tab::Installed => {
                self.installed_selected = self.installed_matches.len().saturating_sub(1);
            }
            Tab::Marketplaces => {
                self.marketplaces_selected = self.marketplaces.len();
            }
            Tab::Errors => {
                self.errors_scroll = self.diagnostics.len().saturating_sub(1);
            }
        }
    }
}

fn move_index(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    if delta < 0 {
        current.saturating_sub(delta.unsigned_abs())
    } else {
        (current + delta as usize).min(len.saturating_sub(1))
    }
}
