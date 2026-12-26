//! Snapshot-only MCP browser. Management actions are dispatched by the TUI worker.
mod render;
#[cfg(test)]
mod tests;

use crate::render_cache::{LayoutKey, RenderCache};
use crate::viewport::ScrollViewport;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind};
use pp_mcp::{EntryView, ToolView, View};
use pp_tui_render::input::MOUSE_SCROLL_LINES;
use ratatui::text::Line;
use std::sync::Arc;

pub enum Action {
    None,
    Close,
    Toggle { name: String, enabled: bool },
    Reconnect { name: String },
    Reload,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Servers,
    Server,
    Tools,
    Tool,
    Help,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Tools,
    Reconnect,
    Toggle,
    Back,
}

fn group(server: &EntryView) -> (u8, &str) {
    if server.status == "disabled" {
        (3, "Disabled")
    } else if server.source == "pp" {
        (0, "pp")
    } else if server.source.starts_with("plugin:") {
        (1, "Plugin")
    } else {
        (2, &server.source)
    }
}

pub struct Panel {
    view: View,
    page: Page,
    server: usize,
    choice: usize,
    tool: usize,
    searching: bool,
    query: String,
    viewport: ScrollViewport,
    detail: RenderCache<LayoutKey, Vec<Line<'static>>>,
}

impl Panel {
    pub fn list(view: &View) -> Self {
        let mut view = view.clone();
        view.entries.sort_by(|a, b| {
            group(a)
                .cmp(&group(b))
                .then_with(|| a.source.cmp(&b.source))
                .then_with(|| a.name.cmp(&b.name))
        });
        Self {
            view,
            page: Page::Servers,
            server: 0,
            choice: 0,
            tool: 0,
            searching: false,
            query: String::new(),
            viewport: ScrollViewport::default(),
            detail: RenderCache::default(),
        }
    }

    pub fn help() -> Self {
        Self {
            page: Page::Help,
            ..Self::list(&View::default())
        }
    }

    fn filtered(&self) -> impl Iterator<Item = &EntryView> {
        let needle = self.query.to_ascii_lowercase();
        self.view.entries.iter().filter(move |entry| {
            needle.is_empty()
                || [&entry.name, &entry.source, entry.status]
                    .iter()
                    .any(|text| text.to_ascii_lowercase().contains(&needle))
        })
    }

    fn selected(&self) -> Option<&EntryView> {
        self.filtered().nth(self.server)
    }

    fn tools(&self) -> &[Arc<ToolView>] {
        self.selected()
            .and_then(|s| s.details.as_ref())
            .map_or(&[], |details| details.tools.as_slice())
    }

    fn choices(&self) -> Vec<Choice> {
        let mut choices = Vec::new();
        if let Some(server) = self.selected() {
            if !self.tools().is_empty() {
                choices.push(Choice::Tools);
            }
            if server.can_reconnect() {
                choices.push(Choice::Reconnect);
            }
            if server.can_toggle() {
                choices.push(Choice::Toggle);
            }
        }
        choices.push(Choice::Back);
        choices
    }

    pub fn update_view(&mut self, view: &View) {
        if self.page == Page::Help {
            return;
        }
        let server = self.selected().map(|s| (s.name.clone(), s.source.clone()));
        let choice = self.choices().get(self.choice).copied();
        let tool = self.tools().get(self.tool).cloned();
        self.view = Self::list(view).view;
        self.detail.clear();
        let position = self.filtered().position(|s| {
            server
                .as_ref()
                .is_some_and(|(name, source)| *name == s.name && *source == s.source)
        });
        let Some(index) = position else {
            self.server = self.server.min(self.filtered().count().saturating_sub(1));
            self.open(Page::Servers);
            return;
        };
        self.server = index;
        let choices = self.choices();
        self.choice = choices.iter().position(|&c| Some(c) == choice).unwrap_or(0);
        if matches!(self.page, Page::Tools | Page::Tool) {
            if self.tools().is_empty() {
                self.open(Page::Server);
            } else if let Some(index) = self.tools().iter().position(|t| {
                tool.as_ref()
                    .is_some_and(|old| old.full_name == t.full_name)
            }) {
                self.tool = index;
            } else {
                self.tool = 0;
                self.open(Page::Tools);
            }
        }
    }

    pub fn allows_input(&self) -> bool {
        self.page == Page::Servers && !self.searching
    }

    pub fn captures(&self, event: &Event) -> bool {
        if !self.allows_input() {
            return true;
        }
        match event {
            Event::Key(key) => {
                (key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('f'))
                    || (key.modifiers.is_empty()
                        && matches!(
                            key.code,
                            KeyCode::Esc
                                | KeyCode::Enter
                                | KeyCode::Up
                                | KeyCode::Down
                                | KeyCode::Home
                                | KeyCode::End
                                | KeyCode::PageUp
                                | KeyCode::PageDown
                                | KeyCode::Char('j' | 'k' | ' ' | 'c' | 'r' | '/')
                        ))
            }
            Event::Mouse(mouse) => matches!(
                mouse.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            ),
            _ => false,
        }
    }

    fn open(&mut self, page: Page) {
        self.page = page;
        self.viewport.reset();
        self.detail.clear();
    }

    fn back(&mut self) -> Action {
        match self.page {
            Page::Tool => self.open(Page::Tools),
            Page::Tools => self.open(Page::Server),
            Page::Server => self.open(Page::Servers),
            Page::Servers if !self.query.is_empty() => {
                self.query.clear();
                self.server = 0;
            }
            Page::Servers | Page::Help => return Action::Close,
        }
        Action::None
    }

    fn activate(&mut self, choice: Choice) -> Action {
        let Some(server) = self.selected() else {
            return Action::None;
        };
        match choice {
            Choice::Tools => {
                self.tool = 0;
                self.open(Page::Tools);
                Action::None
            }
            Choice::Reconnect if server.can_reconnect() => Action::Reconnect {
                name: server.name.clone(),
            },
            Choice::Toggle if server.can_toggle() => Action::Toggle {
                name: server.name.clone(),
                enabled: server.status == "disabled",
            },
            Choice::Back => self.back(),
            _ => Action::None,
        }
    }

    fn enter(&mut self) -> Action {
        match self.page {
            Page::Servers if self.selected().is_some() => {
                self.choice = 0;
                self.open(Page::Server);
            }
            Page::Server => return self.activate(self.choices()[self.choice]),
            Page::Tools => self.open(Page::Tool),
            _ => {}
        }
        Action::None
    }

    fn filter_key(&mut self, key: &KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.searching = false;
                self.query.clear();
            }
            KeyCode::Enter => {
                self.searching = false;
                return;
            }
            KeyCode::Char('w') if control => {
                crate::filter::pop_word(&mut self.query);
            }
            KeyCode::Backspace if key.modifiers.contains(KeyModifiers::ALT) => {
                crate::filter::pop_word(&mut self.query);
            }
            KeyCode::Backspace => {
                crate::filter::pop_grapheme(&mut self.query);
            }
            KeyCode::Char('u') if control => self.query.clear(),
            KeyCode::Char(c) if !control && !key.modifiers.contains(KeyModifiers::ALT) => {
                self.query.push(c)
            }
            _ => return,
        }
        self.server = 0;
    }

    fn navigate(&mut self, key: KeyCode, step: usize) {
        let page = self.viewport.visible.max(1);
        let (index, count) = match self.page {
            Page::Servers => (self.server, self.filtered().count()),
            Page::Server => (self.choice, self.choices().len()),
            Page::Tools => (self.tool, self.tools().len()),
            Page::Tool | Page::Help => (self.viewport.offset, self.viewport.max_offset() + 1),
        };
        let last = count.saturating_sub(1);
        let next = match key {
            KeyCode::Up | KeyCode::Char('k') => index.saturating_sub(step),
            KeyCode::Down | KeyCode::Char('j') => (index + step).min(last),
            KeyCode::PageUp => index.saturating_sub(page),
            KeyCode::PageDown => (index + page).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            _ => return,
        };
        match self.page {
            Page::Servers => self.server = next,
            Page::Server => self.choice = next,
            Page::Tools => self.tool = next,
            Page::Tool | Page::Help => self.viewport.offset = next,
        }
    }

    pub fn handle(&mut self, event: &Event) -> Action {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                let press = key.kind == KeyEventKind::Press;
                if self.searching {
                    self.filter_key(key);
                } else if key.modifiers == KeyModifiers::CONTROL
                    && key.code == KeyCode::Char('f')
                    && self.page == Page::Servers
                    && press
                {
                    self.searching = true;
                } else if key.modifiers.is_empty() {
                    let manage = press && matches!(self.page, Page::Servers | Page::Server);
                    match key.code {
                        KeyCode::Esc if press => return self.back(),
                        KeyCode::Enter if press => return self.enter(),
                        KeyCode::Char('/') if self.page == Page::Servers && press => {
                            self.searching = true
                        }
                        KeyCode::Char(' ') if manage => return self.activate(Choice::Toggle),
                        KeyCode::Char('c') if manage => return self.activate(Choice::Reconnect),
                        KeyCode::Char('r') if manage => return Action::Reload,
                        code => self.navigate(code, 1),
                    }
                }
            }
            Event::Paste(text) if self.searching => {
                crate::filter::push_sanitized_paste(&mut self.query, text);
                self.server = 0;
            }
            Event::Mouse(mouse) => {
                let step = if matches!(self.page, Page::Tool | Page::Help) {
                    MOUSE_SCROLL_LINES
                } else {
                    1
                };
                match mouse.kind {
                    MouseEventKind::ScrollUp => self.navigate(KeyCode::Up, step),
                    MouseEventKind::ScrollDown => self.navigate(KeyCode::Down, step),
                    _ => {}
                }
            }
            _ => {}
        }
        Action::None
    }
}
