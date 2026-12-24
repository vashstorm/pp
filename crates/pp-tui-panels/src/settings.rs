//! Unified `/setting` tabs, General panel and background configuration worker.
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
};

use anyhow::{Context, Result};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use pp_config::config::{SettingPatch, Settings, read_settings, update_general_setting};
use pp_runtime::agent::{Bootstrap, HookListing};
use ratatui::layout::Rect;

pub mod hooks;
mod items;
pub mod render;

use items::{Category, SettingItem, ValueKind};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    General,
    Roles,
    Themes,
    Skills,
    Hooks,
}

impl Tab {
    pub const ALL: [Self; 5] = [
        Self::General,
        Self::Roles,
        Self::Themes,
        Self::Skills,
        Self::Hooks,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Roles => "Roles",
            Self::Themes => "Themes",
            Self::Skills => "Skills",
            Self::Hooks => "Hooks",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Roles => "roles",
            Self::Themes => "themes",
            Self::Skills => "skills",
            Self::Hooks => "hooks",
        }
    }

    pub fn from_command_tab(tab: pp_cli::commands::SettingTab) -> Self {
        match tab {
            pp_cli::commands::SettingTab::General => Self::General,
            pp_cli::commands::SettingTab::Roles => Self::Roles,
            pp_cli::commands::SettingTab::Themes => Self::Themes,
            pp_cli::commands::SettingTab::Skills => Self::Skills,
            pp_cli::commands::SettingTab::Hooks => Self::Hooks,
        }
    }

    pub fn prev(self) -> Self {
        let index = Self::ALL
            .iter()
            .position(|candidate| *candidate == self)
            .unwrap_or(0);
        Self::ALL[(index + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    pub fn next(self) -> Self {
        let index = Self::ALL
            .iter()
            .position(|candidate| *candidate == self)
            .unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }
}

enum Request {
    Load(PathBuf),
    Save {
        path: PathBuf,
        patch: SettingPatch,
        logging: Option<pp_core::logging::LoggingGuard>,
    },
    SaveHook {
        bootstrap: Box<Bootstrap>,
        id: String,
        enabled: bool,
    },
}

pub enum Reply {
    Loaded(Result<Settings>),
    Saved(Result<Settings>),
    HookSaved(Result<HookListing>),
}

pub struct Worker {
    requests: Option<Sender<Request>>,
    replies: Receiver<Reply>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn new() -> Result<Self> {
        let (requests, worker_rx) = mpsc::channel::<Request>();
        let (sender, replies) = mpsc::channel::<Reply>();
        let thread = thread::Builder::new()
            .name("pp-settings".into())
            .spawn(move || {
                while let Ok(request) = worker_rx.recv() {
                    let reply = match request {
                        Request::Load(path) => Reply::Loaded(read_settings(&path)),
                        Request::Save {
                            path,
                            patch,
                            logging,
                        } => {
                            let apply_retention =
                                matches!(patch, SettingPatch::LogRetentionDays(_));
                            let result = update_general_setting(&path, patch);
                            if apply_retention && let (Ok(saved), Some(guard)) = (&result, logging)
                            {
                                guard.apply_retention_best_effort(saved.log_retention_days);
                            }
                            Reply::Saved(result)
                        }
                        Request::SaveHook {
                            bootstrap,
                            id,
                            enabled,
                        } => Reply::HookSaved(bootstrap.set_hook_enabled(&id, enabled)),
                    };
                    if sender.send(reply).is_err() {
                        break;
                    }
                }
            })
            .context("starting general settings worker")?;
        Ok(Self {
            requests: Some(requests),
            replies,
            thread: Some(thread),
        })
    }

    pub fn load(&self, path: &Path) -> Result<()> {
        self.requests
            .as_ref()
            .context("settings worker stopped")?
            .send(Request::Load(path.to_path_buf()))
            .map_err(|_| anyhow::anyhow!("settings worker stopped"))
    }

    pub fn save(&self, path: &Path, patch: SettingPatch) -> Result<()> {
        self.save_with_logging(path, patch, None)
    }

    pub fn save_with_logging(
        &self,
        path: &Path,
        patch: SettingPatch,
        logging: Option<pp_core::logging::LoggingGuard>,
    ) -> Result<()> {
        self.requests
            .as_ref()
            .context("settings worker stopped")?
            .send(Request::Save {
                path: path.to_path_buf(),
                patch,
                logging,
            })
            .map_err(|_| anyhow::anyhow!("settings worker stopped"))
    }

    pub fn try_recv(&self) -> Option<Reply> {
        self.replies.try_recv().ok()
    }

    pub fn save_hook(&self, bootstrap: Bootstrap, id: String, enabled: bool) -> Result<()> {
        self.requests
            .as_ref()
            .context("settings worker stopped")?
            .send(Request::SaveHook {
                bootstrap: Box::new(bootstrap),
                id,
                enabled,
            })
            .map_err(|_| anyhow::anyhow!("settings worker stopped"))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

enum SettingRow {
    Heading(Category),
    Item(&'static SettingItem),
}

fn setting_rows() -> impl Iterator<Item = SettingRow> {
    Category::ALL.into_iter().flat_map(|category| {
        std::iter::once(SettingRow::Heading(category)).chain(category.items().map(SettingRow::Item))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditInputKind {
    Int,
    Float,
    Text,
}

#[derive(Clone, Debug)]
pub struct InlineEdit {
    pub buffer: String,
    pub kind: EditInputKind,
}

impl InlineEdit {
    fn push_char(&mut self, ch: char) {
        match self.kind {
            EditInputKind::Int => {
                if ch.is_ascii_digit() {
                    self.buffer.push(ch);
                }
            }
            EditInputKind::Float => {
                if ch.is_ascii_digit() || (ch == '.' && !self.buffer.contains('.')) {
                    self.buffer.push(ch);
                }
            }
            EditInputKind::Text => {
                if !ch.is_control() {
                    self.buffer.push(ch);
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    None,
    Close,
    Reload,
    Save(SettingPatch),
}

pub struct Panel {
    pub settings: Option<Settings>,
    pub settings_display_path: String,
    selected_row: usize,
    pub sidebar_focus: bool,
    pub item_scroll: usize,
    pub editing: Option<InlineEdit>,
    pub busy: bool,
    saving: bool,
    pub status: Option<String>,
    pub error: Option<String>,
    pub area: Rect,
    pub sidebar_area: Rect,
    pub list_area: Rect,
}

impl Panel {
    pub fn loading(settings_display_path: String, cached: Option<Settings>) -> Self {
        let has_cached = cached.is_some();
        Self {
            settings: cached,
            settings_display_path,
            selected_row: 1,
            sidebar_focus: true,
            item_scroll: 0,
            editing: None,
            busy: true,
            saving: false,
            status: (!has_cached).then(|| "Loading settings.yml...".to_owned()),
            error: None,
            area: Rect::default(),
            sidebar_area: Rect::default(),
            list_area: Rect::default(),
        }
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn apply_loaded(&mut self, result: Result<Settings>) {
        self.busy = false;
        self.saving = false;
        match result {
            Ok(settings) => {
                self.settings = Some(settings);
                self.error = None;
                self.status = None;
            }
            Err(error) => {
                self.status = None;
                self.error = Some(display_error(&error));
            }
        }
    }

    pub fn apply_saved(&mut self, result: Result<Settings>) {
        self.busy = false;
        self.saving = false;
        match result {
            Ok(settings) => {
                self.settings = Some(settings);
                self.editing = None;
                self.error = None;
                self.status = Some("Saved to settings.yml".to_owned());
            }
            Err(error) => {
                self.status = None;
                self.error = Some(display_error(&error));
            }
        }
    }

    pub fn is_typing_input(&self) -> bool {
        self.editing.is_some()
    }

    pub fn set_error(&mut self, message: String) {
        self.status = None;
        self.error = Some(pp_core::text::display_text(&message).into_owned());
    }

    fn selected_category(&self) -> Category {
        self.selected_item()
            .map_or(Category::ALL[0], |item| item.category)
    }

    fn category_index(&self) -> usize {
        Category::ALL
            .iter()
            .position(|&category| category == self.selected_category())
            .unwrap_or_default()
    }

    fn selected_item(&self) -> Option<&'static SettingItem> {
        match setting_rows().nth(self.selected_row)? {
            SettingRow::Item(item) => Some(item),
            SettingRow::Heading(_) => None,
        }
    }

    pub fn handle(&mut self, event: Event) -> Action {
        if self.busy {
            if let Event::Key(key) = event
                && key.code == KeyCode::Esc
                && key.kind == KeyEventKind::Press
            {
                return Action::Close;
            }
            return Action::None;
        }
        match event {
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                self.handle_key(key)
            }
            Event::Paste(text) => {
                if let Some(edit) = self.editing.as_mut() {
                    for ch in text.chars() {
                        edit.push_char(ch);
                    }
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    fn handle_mouse(&mut self, mouse: crossterm::event::MouseEvent) -> Action {
        if !self.area.contains((mouse.column, mouse.row).into()) {
            return Action::None;
        }
        let pos = (mouse.column, mouse.row).into();
        let on_sidebar = self.sidebar_area.contains(pos);
        let on_list = self.list_area.contains(pos);
        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                if self.editing.is_none() && (on_sidebar || on_list) =>
            {
                self.sidebar_focus = on_sidebar;
                self.move_selection(mouse.kind == MouseEventKind::ScrollDown);
            }
            MouseEventKind::Down(MouseButton::Left) if on_sidebar => {
                let index = usize::from(mouse.row - self.sidebar_area.y);
                if let Some(&category) = Category::ALL.get(index) {
                    self.editing = None;
                    self.sidebar_focus = true;
                    self.select_category(category);
                }
            }
            MouseEventKind::Down(MouseButton::Left) if on_list => {
                let row = self.item_scroll + usize::from(mouse.row - self.list_area.y);
                if let Some(setting) = setting_rows().nth(row) {
                    self.editing = None;
                    self.sidebar_focus = false;
                    match setting {
                        SettingRow::Heading(category) => self.select_category(category),
                        SettingRow::Item(_) => self.selected_row = row,
                    }
                }
            }
            _ => {}
        }
        Action::None
    }

    fn handle_key(&mut self, key: crossterm::event::KeyEvent) -> Action {
        if self.editing.is_some() {
            return self.handle_editing_key(key);
        }
        if key.code == KeyCode::Esc {
            return Action::Close;
        }
        if !key.modifiers.is_empty() && key.modifiers != KeyModifiers::SHIFT {
            return Action::None;
        }
        match key.code {
            KeyCode::Char('r') if key.kind == KeyEventKind::Press => {
                self.busy = true;
                self.error = None;
                self.status = Some("Reloading settings.yml...".to_owned());
                Action::Reload
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.move_selection(false);
                Action::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.move_selection(true);
                Action::None
            }
            KeyCode::Home | KeyCode::End => {
                let end = key.code == KeyCode::End;
                if self.sidebar_focus {
                    self.select_category(
                        Category::ALL[if end { Category::ALL.len() - 1 } else { 0 }],
                    );
                } else {
                    self.selected_row = if end { setting_rows().count() - 1 } else { 1 };
                }
                Action::None
            }
            KeyCode::Tab | KeyCode::BackTab if key.kind == KeyEventKind::Press => {
                if self.sidebar_area.width > 0 {
                    self.sidebar_focus = !self.sidebar_focus;
                } else {
                    self.cycle_category(key.code == KeyCode::Tab);
                }
                Action::None
            }
            KeyCode::Char('h') => {
                if self.sidebar_focus {
                    Action::None
                } else {
                    self.adjust_selected(false)
                }
            }
            KeyCode::Char('l') => {
                if self.sidebar_focus {
                    self.sidebar_focus = false;
                    Action::None
                } else {
                    self.adjust_selected(true)
                }
            }
            KeyCode::Char('-') => {
                if self.sidebar_focus {
                    Action::None
                } else {
                    self.adjust_selected(false)
                }
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                if self.sidebar_focus {
                    Action::None
                } else {
                    self.adjust_selected(true)
                }
            }
            KeyCode::Char(' ') if key.kind == KeyEventKind::Press => {
                if self.sidebar_focus {
                    self.sidebar_focus = false;
                    Action::None
                } else {
                    self.adjust_selected(true)
                }
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                if self.sidebar_focus {
                    self.sidebar_focus = false;
                    return Action::None;
                }
                let (Some(settings), Some(item)) = (&self.settings, self.selected_item()) else {
                    return Action::None;
                };
                match item.kind {
                    ValueKind::Int { .. } | ValueKind::Float { .. } | ValueKind::OptionalText => {
                        self.error = None;
                        self.status = None;
                        self.editing = Some(InlineEdit {
                            buffer: item.raw_edit_value(settings),
                            kind: match item.kind {
                                ValueKind::Int { .. } => EditInputKind::Int,
                                ValueKind::Float { .. } => EditInputKind::Float,
                                ValueKind::OptionalText => EditInputKind::Text,
                                _ => unreachable!(),
                            },
                        });
                        Action::None
                    }
                    _ => self.adjust_selected(true),
                }
            }
            _ => Action::None,
        }
    }

    fn handle_editing_key(&mut self, key: crossterm::event::KeyEvent) -> Action {
        match key.code {
            KeyCode::Esc => {
                self.editing = None;
                self.error = None;
                Action::None
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                let (Some(edit), Some(item)) = (self.editing.as_ref(), self.selected_item()) else {
                    return Action::None;
                };
                match item.parse_input(&edit.buffer) {
                    Ok(patch) => self.begin_save(patch),
                    Err(error) => {
                        self.error = Some(display_error(&error));
                        Action::None
                    }
                }
            }
            KeyCode::Backspace => {
                if let Some(edit) = self.editing.as_mut() {
                    crate::filter::pop_grapheme(&mut edit.buffer);
                }
                Action::None
            }
            KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                if let Some(edit) = self.editing.as_mut() {
                    edit.buffer.clear();
                }
                Action::None
            }
            KeyCode::Char(ch)
                if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
            {
                if let Some(edit) = self.editing.as_mut() {
                    edit.push_char(ch);
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    fn adjust_selected(&mut self, forward: bool) -> Action {
        let (Some(settings), Some(item)) = (&self.settings, self.selected_item()) else {
            return Action::None;
        };
        if matches!(item.kind, ValueKind::OptionalText) {
            return Action::None;
        }
        match item.step_or_cycle(settings, forward) {
            Ok(patch) => self.begin_save(patch),
            Err(error) => {
                self.error = Some(display_error(&error));
                Action::None
            }
        }
    }

    fn begin_save(&mut self, patch: SettingPatch) -> Action {
        self.busy = true;
        self.saving = true;
        self.error = None;
        self.status = Some("Saving settings.yml...".to_owned());
        Action::Save(patch)
    }

    fn select_category(&mut self, category: Category) {
        if let Some(heading) = setting_rows()
            .position(|row| matches!(row, SettingRow::Heading(candidate) if candidate == category))
        {
            self.selected_row = heading + 1;
            self.item_scroll = heading;
        }
    }

    fn cycle_category(&mut self, forward: bool) {
        let len = Category::ALL.len();
        let step = if forward { 1 } else { len - 1 };
        self.select_category(Category::ALL[(self.category_index() + step) % len]);
    }

    fn move_selection(&mut self, forward: bool) {
        if self.sidebar_focus {
            self.cycle_category(forward);
            return;
        }
        let total = setting_rows().count();
        let step = if forward { 1 } else { total - 1 };
        let mut next = (self.selected_row + step) % total;
        while matches!(setting_rows().nth(next), Some(SettingRow::Heading(_))) {
            next = (next + step) % total;
        }
        self.selected_row = next;
    }
}

pub fn display_error(error: &anyhow::Error) -> String {
    pp_core::text::display_text(&format!("{error:#}")).into_owned()
}
