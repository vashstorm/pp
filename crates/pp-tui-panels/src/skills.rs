use anyhow::{Result, anyhow};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use pp_config::skills::Selection;
use pp_config::skills::SharedSkills;
use pp_config::skills::Skill;
use pp_config::skills::SkillSource;
use pp_config::skills::Skills;
use ratatui::{layout::Rect, widgets::ListState};
use std::{
    collections::BTreeMap,
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

mod render;

pub enum Request {
    Open,
    Sources,
    Reload,
    Save(Selection),
    Toggle(String, bool),
    Source(SkillSource, bool),
    Preview(Selection),
}
pub struct Reply {
    pub result: Result<Skills>,
    pub saved: bool,
    pub preview: bool,
    pub open_sources: bool,
}
pub struct Worker {
    pub requests: Sender<Request>,
    pub replies: Receiver<Reply>,
}
impl Worker {
    pub fn new_with_plugins(
        shared: SharedSkills,
        plugins: Option<pp_config::plugins::SharedPlugins>,
    ) -> Result<Self> {
        let (requests, receiver) = mpsc::channel();
        let (sender, replies) = mpsc::channel();
        thread::Builder::new()
            .name("pp-skills".into())
            .spawn(move || {
                while let Ok(request) = receiver.recv() {
                    let saved = matches!(
                        request,
                        Request::Save(_) | Request::Toggle(..) | Request::Source(..)
                    );
                    let preview = matches!(request, Request::Preview(_));
                    let open_sources = matches!(request, Request::Sources);
                    let result = (|| -> Result<Skills> {
                        let plugin_guard = plugins.as_ref().and_then(|p| p.lock().ok());
                        let plugin_ref = plugin_guard.as_deref();
                        let mut skills = shared
                            .lock()
                            .map_err(|_| anyhow!("skill registry unavailable"))?;
                        match request {
                            Request::Open | Request::Sources => {}
                            Request::Reload => skills.reload_with_plugins(plugin_ref)?,
                            Request::Save(selection) => {
                                skills.save_management_with_plugins(&selection, plugin_ref)?;
                            }
                            Request::Toggle(name, enabled) => {
                                skills.save_selection(&[(name, enabled)])?;
                                if plugin_ref.is_some() {
                                    skills.reload_with_plugins(plugin_ref)?;
                                }
                            }
                            Request::Source(source, enabled) => {
                                skills.save_source_with_plugins(source, enabled, plugin_ref)?;
                            }
                            Request::Preview(selection) => {
                                return skills.preview_with_plugins(&selection, plugin_ref);
                            }
                        }
                        Ok(skills.clone())
                    })();
                    if sender
                        .send(Reply {
                            result,
                            saved,
                            preview,
                            open_sources,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })?;
        Ok(Self { requests, replies })
    }
}

pub struct Panel {
    pub entries: Vec<Skill>,
    pub diagnostics: Vec<String>,
    selection: ListState,
    source_selection: ListState,
    sources: Vec<SkillSource>,
    sources_tab: bool,
    sidebar_focus: bool,
    choices: BTreeMap<String, bool>,
    query: String,
    searching: bool,
    matches: Vec<usize>,
    longest_description: usize,
    longest_label_width: usize,
    detail: Option<Detail>,
    detail_scroll: u16,
    list_scroll: usize,
    pub area: Rect,
    sidebar_area: Rect,
    list_area: Rect,
    search_area: Rect,
    pub busy: bool,
    pub loading: bool,
    pub saving: bool,
    error: Option<String>,
}

#[derive(Clone, Copy)]
enum Detail {
    Skill,
    Diagnostics,
}

pub enum Action {
    None,
    Cancel,
    Save(Selection),
    Preview(Selection),
    Reload,
}
impl Panel {
    pub fn new(skills: Skills) -> Self {
        let mut panel = Self {
            selection: ListState::default(),
            query: String::new(),
            searching: false,
            matches: Vec::new(),
            longest_description: 0,
            longest_label_width: 0,
            detail: None,
            detail_scroll: 0,
            list_scroll: 0,
            source_selection: ListState::default().with_selected(Some(0)),
            sources: skills.sources,
            sources_tab: false,
            sidebar_focus: false,
            choices: BTreeMap::new(),
            entries: skills.entries,
            diagnostics: skills.diagnostics,
            area: Rect::default(),
            sidebar_area: Rect::default(),
            list_area: Rect::default(),
            search_area: Rect::default(),
            busy: false,
            loading: false,
            saving: false,
            error: None,
        };
        panel.refresh_matches(0);
        panel
    }

    pub fn loading(sources_tab: bool) -> Self {
        let mut panel = Self::new(Skills::default());
        panel.sources_tab = sources_tab;
        panel.busy = true;
        panel.loading = true;
        panel
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn is_searching(&self) -> bool {
        self.searching
    }

    pub fn set_error(&mut self, message: String) {
        self.error = Some(pp_core::text::display_text(&message).into_owned());
    }

    fn draft(&self) -> Selection {
        let mut choices = self.choices.clone();
        choices.extend(
            self.entries
                .iter()
                .filter(|skill| skill.plugin_name.is_none())
                .map(|skill| (skill.name.clone(), skill.enabled)),
        );
        Selection {
            sources: self.sources.clone(),
            skills: choices.into_iter().collect(),
        }
    }

    pub fn show_sources(&mut self) {
        self.set_tab(true);
    }

    pub fn focus_sidebar(&mut self) {
        self.sidebar_focus = true;
    }

    fn set_tab(&mut self, sources_tab: bool) {
        self.sources_tab = sources_tab;
        self.searching = false;
        self.detail = None;
        self.list_scroll = 0;
    }

    fn refresh_matches(&mut self, selected: usize) {
        let query = self.query.trim().to_lowercase();
        self.matches = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, skill)| {
                (query.is_empty() || skill_label(skill).to_lowercase().contains(&query))
                    .then_some(index)
            })
            .collect();
        self.longest_description = self
            .matches
            .iter()
            .map(|&index| self.entries[index].description.len())
            .max()
            .unwrap_or(0);
        self.longest_label_width = self
            .matches
            .iter()
            .map(|&index| ratatui::text::Span::raw(skill_label(&self.entries[index])).width())
            .max()
            .unwrap_or(0);
        self.selection
            .select((!self.matches.is_empty()).then(|| selected.min(self.matches.len() - 1)));
    }

    fn selected_skill(&self) -> Option<usize> {
        self.selection
            .selected()
            .and_then(|index| self.matches.get(index).copied())
    }

    fn update_query(&mut self) {
        self.list_scroll = 0;
        self.refresh_matches(0);
    }

    fn open_detail(&mut self, detail: Detail) {
        self.searching = false;
        self.detail_scroll = 0;
        self.detail = Some(detail);
    }

    pub fn apply_snapshot(&mut self, snapshot: Skills, open_sources: bool) {
        self.error = None;
        self.entries = snapshot.entries;
        self.diagnostics = snapshot.diagnostics;
        self.sources = snapshot.sources;
        self.choices.clear();
        if open_sources {
            self.set_tab(true);
        }
        self.refresh_matches(self.selection.selected().unwrap_or(0));
        self.loading = false;
        self.busy = false;
        self.saving = false;
    }

    pub fn apply_preview(&mut self, snapshot: Skills) {
        self.error = None;
        self.choices = self.draft().skills.into_iter().collect();
        self.entries = snapshot.entries;
        self.diagnostics = snapshot.diagnostics;
        self.sources = snapshot.sources;
        self.refresh_matches(self.selection.selected().unwrap_or(0));
        self.loading = false;
        self.busy = false;
        self.saving = false;
    }

    pub fn handle(&mut self, event: Event) -> Action {
        if self.busy {
            return Action::None;
        }
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                self.key(key)
            }
            Event::Paste(text)
                if self.detail.is_none() && !self.sources_tab && !self.sidebar_focus =>
            {
                self.searching = true;
                self.query
                    .push_str(&text.split_whitespace().collect::<Vec<_>>().join(" "));
                self.update_query();
                Action::None
            }
            Event::Mouse(mouse) if self.area.contains((mouse.column, mouse.row).into()) => {
                if self.detail.is_some() {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            self.detail_scroll = self.detail_scroll.saturating_sub(3)
                        }
                        MouseEventKind::ScrollDown => {
                            self.detail_scroll = self.detail_scroll.saturating_add(3)
                        }
                        _ => {}
                    }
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
                        let pos = (mouse.column, mouse.row).into();
                        if self.sidebar_area.contains(pos) {
                            self.sidebar_focus = true;
                            self.searching = false;
                            let row = usize::from(mouse.row - self.sidebar_area.y);
                            if row < self.current_len() {
                                self.jump_selection(row);
                            }
                            return Action::None;
                        }
                        if self.search_area.contains(pos) {
                            self.sidebar_focus = false;
                            self.searching = true;
                        } else if self.list_area.contains(pos) {
                            self.sidebar_focus = false;
                            self.searching = false;
                            let row = usize::from(mouse.row - self.list_area.y) + self.list_scroll;
                            let switch_col = mouse.column == self.list_area.x + 2;
                            if self.sources_tab {
                                if row < SkillSource::ALL.len() {
                                    self.source_selection.select(Some(row));
                                    if switch_col {
                                        return self.toggle_source(row);
                                    }
                                }
                            } else if let Some(&index) = self.matches.get(row) {
                                self.selection.select(Some(row));
                                if switch_col {
                                    self.entries[index].enabled = !self.entries[index].enabled;
                                }
                            }
                        }
                        Action::None
                    }
                    _ => Action::None,
                }
            }
            _ => Action::None,
        }
    }

    pub fn key(&mut self, key: KeyEvent) -> Action {
        if self.busy {
            return Action::None;
        }
        let pressed = key.kind == KeyEventKind::Press;
        if pressed
            && key.code == KeyCode::Char('s')
            && key.modifiers == pp_cli::shortcuts::FUNCTION_MODIFIER
        {
            return Action::Save(self.draft());
        }
        if !key.modifiers.is_empty() && key.modifiers != KeyModifiers::SHIFT {
            return Action::None;
        }
        if self.detail.is_some() {
            match key.code {
                KeyCode::Esc | KeyCode::Enter if pressed => self.detail = None,
                KeyCode::Up => self.detail_scroll = self.detail_scroll.saturating_sub(1),
                KeyCode::Down => self.detail_scroll = self.detail_scroll.saturating_add(1),
                KeyCode::PageUp => self.detail_scroll = self.detail_scroll.saturating_sub(5),
                KeyCode::PageDown => self.detail_scroll = self.detail_scroll.saturating_add(5),
                KeyCode::Home => self.detail_scroll = 0,
                KeyCode::End => self.detail_scroll = u16::MAX,
                _ => {}
            }
            return Action::None;
        }
        if self.searching {
            match key.code {
                KeyCode::Char(ch) => {
                    self.query.push(ch);
                    self.update_query();
                    return Action::None;
                }
                KeyCode::Backspace => {
                    if crate::filter::pop_grapheme(&mut self.query) {
                        self.update_query();
                    }
                    return Action::None;
                }
                KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
                    self.searching = false;
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Esc
                if pressed && !self.sources_tab && (self.searching || !self.query.is_empty()) =>
            {
                self.searching = false;
                self.query.clear();
                self.update_query();
            }
            KeyCode::Esc if pressed => return Action::Cancel,
            KeyCode::Enter if pressed && self.sidebar_focus => {
                self.sidebar_focus = false;
            }
            KeyCode::Enter if pressed && self.sources_tab => return Action::Save(self.draft()),
            KeyCode::Enter if pressed && self.selected_skill().is_some() => {
                self.open_detail(Detail::Skill);
            }
            KeyCode::Tab | KeyCode::BackTab if pressed => {
                self.searching = false;
                if self.sidebar_area.width > 0 {
                    self.sidebar_focus = !self.sidebar_focus;
                } else {
                    self.set_tab(!self.sources_tab);
                }
            }
            KeyCode::Char('/') if pressed && !self.sources_tab => {
                self.sidebar_focus = false;
                self.searching = true;
            }
            KeyCode::Char('d') if pressed && !self.diagnostics.is_empty() => {
                self.open_detail(Detail::Diagnostics);
            }
            KeyCode::Char('r') if pressed => return Action::Reload,
            KeyCode::Char(' ') if pressed && !self.sidebar_focus => {
                if self.sources_tab {
                    let selected = self.source_selection.selected().unwrap_or(0);
                    return self.toggle_source(selected);
                }
                if let Some(index) = self.selected_skill() {
                    if let Some(plugin) = &self.entries[index].plugin_name {
                        // Plugin skills are started and stopped only with their plugin.
                        self.set_error(format!(
                            "Skill belongs to plugin {plugin}; manage it with /plugins"
                        ));
                    } else {
                        self.entries[index].enabled = !self.entries[index].enabled;
                    }
                }
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::PageUp => self.move_selection(-(self.list_area.height.max(1) as isize)),
            KeyCode::PageDown => self.move_selection(self.list_area.height.max(1) as isize),
            KeyCode::Home => self.jump_selection(0),
            KeyCode::End => self.jump_selection(self.current_len().saturating_sub(1)),
            _ => {}
        }
        Action::None
    }

    fn current_len(&self) -> usize {
        if self.sidebar_focus {
            2
        } else if self.sources_tab {
            SkillSource::ALL.len()
        } else {
            self.matches.len()
        }
    }

    fn move_selection(&mut self, delta: isize) {
        if self.sidebar_focus {
            self.jump_selection(usize::from(delta > 0));
            return;
        }
        let count = self.current_len();
        if count == 0 {
            return;
        }
        let selected = if self.sources_tab {
            self.source_selection.selected().unwrap_or(0)
        } else {
            self.selection.selected().unwrap_or(0)
        };
        self.jump_selection(selected.saturating_add_signed(delta));
    }

    fn jump_selection(&mut self, index: usize) {
        if self.sidebar_focus {
            self.set_tab(index == 1);
            return;
        }
        let count = self.current_len();
        let target = (count > 0).then(|| index.min(count.saturating_sub(1)));
        if self.sources_tab {
            self.source_selection.select(target);
        } else {
            self.selection.select(target);
        }
    }

    fn toggle_source(&mut self, index: usize) -> Action {
        let Some(&source) = SkillSource::ALL.get(index) else {
            return Action::None;
        };
        if self.sources.contains(&source) {
            self.sources.retain(|value| *value != source);
        } else {
            self.sources.push(source);
        }
        Action::Preview(self.draft())
    }
}

fn skill_label(skill: &Skill) -> std::borrow::Cow<'_, str> {
    match &skill.plugin_name {
        Some(plugin) => format!("{plugin}:{}", skill.name).into(),
        None => skill.name.as_str().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    #[test]
    fn panel_toggles_saves_empty_lists_and_ignores_repeat_or_pending_actions() {
        let mut snapshot = Skills::default();
        snapshot.entries.push(Skill {
            name: "rust".into(),
            description: "test".into(),
            path: "SKILL.md".into(),
            enabled: true,
            user_invocable: true,
            argument_hint: None,
            plugin_name: None,
            plugin_root: None,
        });
        let mut panel = Panel::new(snapshot);
        let press = |code| KeyEvent::new(code, KeyModifiers::NONE);
        panel.key(press(KeyCode::Char(' ')));
        assert!(!panel.entries[0].enabled);
        let save = KeyEvent::new(KeyCode::Char('s'), pp_cli::shortcuts::FUNCTION_MODIFIER);
        assert!(
            matches!(panel.key(save), Action::Save(selection) if selection.skills == [("rust".into(), false)])
        );
        let mut repeat = press(KeyCode::Char(' '));
        repeat.kind = KeyEventKind::Repeat;
        panel.key(repeat);
        assert!(!panel.entries[0].enabled);
        panel.busy = true;
        assert!(matches!(panel.key(press(KeyCode::Enter)), Action::None));
        assert!(matches!(panel.key(press(KeyCode::Esc)), Action::None));
        let mut empty = Panel::new(Skills::default());
        for code in [
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::Char(' '),
        ] {
            empty.key(press(code));
        }
        assert!(matches!(empty.key(save), Action::Save(selection) if selection.skills.is_empty()));
    }
    #[test]
    fn panel_refuses_to_toggle_plugin_skills() {
        let mut snapshot = Skills::default();
        snapshot.entries.push(Skill {
            name: "polish".into(),
            description: "test".into(),
            path: "SKILL.md".into(),
            enabled: true,
            user_invocable: true,
            argument_hint: None,
            plugin_name: Some("demo".into()),
            plugin_root: None,
        });
        let mut panel = Panel::new(snapshot);
        panel.key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert!(panel.entries[0].enabled);
        assert!(
            panel
                .error
                .as_deref()
                .is_some_and(|e| e.contains("/plugins"))
        );
        let save = KeyEvent::new(KeyCode::Char('s'), pp_cli::shortcuts::FUNCTION_MODIFIER);
        assert!(matches!(panel.key(save), Action::Save(selection) if selection.skills.is_empty()));
    }
}
