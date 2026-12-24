use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use pp_runtime::agent::persistence::SessionListing;
use pp_runtime::agent::persistence::SessionSummary;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};
use std::{path::PathBuf, time::SystemTime};

fn accent() -> Color {
    crate::themes::palette().accent
}

fn border() -> Color {
    crate::themes::palette().panel_border
}

fn muted() -> Color {
    crate::themes::palette().muted
}

fn success() -> Color {
    crate::themes::palette().added
}

fn row_bg() -> Color {
    if crate::themes::current_theme() == pp_config::config::Theme::Default {
        Color::Rgb(38, 40, 51)
    } else {
        crate::themes::palette().panel_bg
    }
}

fn stripe_bg() -> Color {
    if crate::themes::current_theme() == pp_config::config::Theme::Default {
        Color::Rgb(48, 50, 62)
    } else {
        crate::themes::palette().panel_alt_bg
    }
}

fn selected_bg() -> Color {
    crate::themes::palette().panel_selected_bg
}

fn selected_fg() -> Color {
    if crate::themes::current_theme() == pp_config::config::Theme::Default {
        Color::Rgb(38, 40, 51)
    } else {
        crate::themes::palette().panel_selected_fg
    }
}

fn time_fg() -> Color {
    crate::themes::palette().welcome_muted
}

const TITLE_COLORS: [Color; 8] = [
    Color::Rgb(139, 180, 250),
    Color::Rgb(244, 174, 185),
    Color::Rgb(242, 213, 153),
    Color::Rgb(137, 216, 231),
    Color::Rgb(182, 184, 250),
    Color::Rgb(161, 218, 153),
    Color::Rgb(205, 173, 238),
    Color::Rgb(239, 193, 218),
];

pub enum Phase {
    Loading,
    Ready,
    Restoring,
    ConfirmDelete(usize),
    Deleting(Option<String>),
    Pinning { id: String, pinned: bool },
}

pub enum Action {
    None,
    Cancel,
    Resume(usize),
    Delete(usize),
    Pin(usize),
}

/// Full-screen session picker. Directory scanning and searching belong to the dedicated history worker; the panel only installs
/// results matching the current generation and latest request, and never reads the database while drawing or handling keys.
pub struct Panel {
    phase: Phase,
    sessions: Vec<SessionSummary>,
    current_id: Option<String>,
    cwd: PathBuf,
    all_projects: bool,
    query: String,
    selected: usize,
    offset: usize,
    page_size: usize,
    generation: u64,
    request_id: u64,
    // Set after the first listing arrives so later searches keep existing rows visible while pending.
    loaded: bool,
    // The latest request has not answered yet: existing rows stay visible when already loaded, but are not actionable.
    pending: bool,
    // Installing results after a query/scope change resets the selection; a post-delete sync keeps and clamps it.
    reset_selection: bool,
    selected_id: Option<String>,
    dirty: bool,
    error: Option<String>,
    feedback: Option<String>,
}

impl Panel {
    pub fn new(generation: u64, current_id: Option<String>, cwd: PathBuf) -> Self {
        Self {
            phase: Phase::Loading,
            sessions: Vec::new(),
            current_id,
            cwd,
            all_projects: false,
            query: String::new(),
            selected: 0,
            offset: 0,
            page_size: 1,
            generation,
            request_id: 0,
            loaded: false,
            pending: false,
            reset_selection: true,
            selected_id: None,
            dirty: false,
            error: None,
            feedback: None,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn scope(&self) -> Option<PathBuf> {
        (!self.all_projects).then(|| self.cwd.clone())
    }

    fn issue(&mut self) -> (u64, Option<PathBuf>, String) {
        self.request_id = self.request_id.wrapping_add(1);
        self.pending = true;
        self.error = None;
        self.feedback = None;
        (self.request_id, self.scope(), self.query.clone())
    }

    /// Sync when the panel opens and after a successful delete: rescan the session directory and search by the empty/current query.
    pub fn sync_request(&mut self) -> (u64, Option<PathBuf>, String) {
        self.dirty = false;
        self.issue()
    }

    /// Refresh after a successful delete keeps the current selection; old rows are not actionable until results return.
    pub fn refresh_request(&mut self) -> (u64, Option<PathBuf>, String) {
        self.reset_selection = false;
        self.dirty = false;
        self.issue()
    }

    /// Pending Search request after a query or scope change; returns None when nothing changed.
    pub fn take_search(&mut self) -> Option<(u64, Option<PathBuf>, String)> {
        if !self.dirty {
            return None;
        }
        self.reset_selection = true;
        self.dirty = false;
        Some(self.issue())
    }

    /// Installs only results matching the latest request; stale requests and old panel generations are discarded by the caller.
    pub fn install(&mut self, request_id: u64, listing: SessionListing) -> bool {
        if request_id != self.request_id {
            return false;
        }
        self.sessions = listing.sessions;
        self.loaded = true;
        self.pending = false;
        self.error = None;
        if matches!(self.phase, Phase::Loading | Phase::Ready) {
            self.phase = Phase::Ready;
        }
        if self.reset_selection {
            self.selected = 0;
            self.offset = 0;
        } else {
            self.selected = self
                .selected_id
                .take()
                .and_then(|id| self.sessions.iter().position(|session| session.id == id))
                .unwrap_or(self.selected)
                .min(self.sessions.len().saturating_sub(1));
            self.offset = self.offset.min(self.sessions.len().saturating_sub(1));
        }
        self.selected_id = None;
        true
    }

    /// Search failure: clear old rows so resume/delete cannot act on stale results, keeping the query and Esc.
    pub fn fail(&mut self, request_id: u64, message: String) -> bool {
        if request_id != self.request_id {
            return false;
        }
        self.sessions.clear();
        self.selected = 0;
        self.offset = 0;
        self.pending = false;
        self.error = Some(message);
        if matches!(self.phase, Phase::Loading) {
            self.phase = Phase::Ready;
        }
        true
    }

    pub fn set_feedback(&mut self, message: String) {
        self.feedback = Some(pp_core::text::display_text(&message).into_owned());
    }

    pub fn restore_started(&mut self) {
        self.feedback = None;
        self.phase = Phase::Restoring;
    }
    pub fn restore_failed(&mut self) {
        self.phase = Phase::Ready;
    }

    /// Delete finished: on success remove the deleted row in place without wiping or rescanning the list;
    /// on failure keep the current rows and selection.
    pub fn delete_finished(&mut self, succeeded: bool) {
        let previous = std::mem::replace(&mut self.phase, Phase::Ready);
        if succeeded {
            self.request_id = self.request_id.wrapping_add(1);
            if let Phase::Deleting(Some(id)) = previous {
                self.sessions.retain(|session| session.id != id);
            }
            self.selected = self.selected.min(self.sessions.len().saturating_sub(1));
            self.offset = self.offset.min(self.sessions.len().saturating_sub(1));
            self.pending = false;
            self.error = None;
        }
    }

    pub fn id(&self, index: usize) -> Option<&str> {
        self.sessions.get(index).map(|session| session.id.as_str())
    }

    pub fn pin_request(&mut self, index: usize) -> Option<(u64, String, bool)> {
        let session = self.sessions.get(index)?;
        let id = session.id.clone();
        let pinned = !session.pinned;
        self.request_id = self.request_id.wrapping_add(1);
        self.error = None;
        self.feedback = None;
        self.phase = Phase::Pinning {
            id: id.clone(),
            pinned,
        };
        Some((self.request_id, id, pinned))
    }

    /// Applies a completed pin update in place and re-sorts to match Store::search_sessions;
    /// on failure keeps the original rows and selection.
    pub fn pin_finished(&mut self, request_id: u64, succeeded: bool) -> bool {
        if request_id != self.request_id || !matches!(self.phase, Phase::Pinning { .. }) {
            return false;
        }
        let previous = std::mem::replace(&mut self.phase, Phase::Ready);
        self.pending = false;
        if succeeded
            && let Phase::Pinning { id, pinned } = previous
            && let Some(session) = self.sessions.iter_mut().find(|session| session.id == id)
        {
            session.pinned = pinned;
            self.sessions.sort_by(|left, right| {
                right
                    .pinned
                    .cmp(&left.pinned)
                    .then_with(|| right.updated_at.cmp(&left.updated_at))
                    .then_with(|| right.id.cmp(&left.id))
            });
            if let Some(position) = self.sessions.iter().position(|session| session.id == id) {
                self.selected = position;
            }
            self.offset = self.offset.min(self.sessions.len().saturating_sub(1));
        }
        true
    }

    pub fn paste(&mut self, text: &str) {
        if matches!(self.phase, Phase::Loading | Phase::Ready) {
            crate::filter::push_sanitized_paste(&mut self.query, text);
            self.dirty = true;
        }
    }

    fn actionable(&self) -> bool {
        !self.pending && self.error.is_none()
    }

    fn confirm_delete(&mut self) {
        if !self.actionable() {
            return;
        }
        if let Some(session) = self.sessions.get(self.selected) {
            if Some(session.id.as_str()) == self.current_id.as_deref() {
                self.feedback = Some("Cannot delete the active session.".into());
            } else {
                self.feedback = None;
                self.phase = Phase::ConfirmDelete(self.selected);
            }
        }
    }

    pub fn key(&mut self, key: KeyEvent) -> Action {
        match self.phase {
            Phase::Restoring | Phase::Deleting(_) | Phase::Pinning { .. } => return Action::None,
            Phase::ConfirmDelete(index) => {
                return match key.code {
                    KeyCode::Enter | KeyCode::Char('y' | 'Y') => {
                        let id = self.sessions.get(index).map(|session| session.id.clone());
                        self.phase = Phase::Deleting(id);
                        Action::Delete(index)
                    }
                    KeyCode::Esc | KeyCode::Char('n' | 'N') => {
                        self.phase = Phase::Ready;
                        Action::None
                    }
                    _ => Action::None,
                };
            }
            Phase::Loading | Phase::Ready => {}
        }
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.dirty = true;
                    return Action::None;
                }
                return Action::Cancel;
            }
            KeyCode::Char('p') if control && self.actionable() => {
                if let Some(session) = self.sessions.get(self.selected) {
                    self.phase = Phase::Pinning {
                        id: session.id.clone(),
                        pinned: !session.pinned,
                    };
                    return Action::Pin(self.selected);
                }
            }
            KeyCode::Enter => {
                if self.actionable() && self.sessions.get(self.selected).is_some() {
                    return Action::Resume(self.selected);
                }
            }
            KeyCode::Right | KeyCode::Left | KeyCode::Tab => {
                self.all_projects = !self.all_projects;
                self.dirty = true;
            }
            KeyCode::Up if self.actionable() => self.move_selection(true, 1),
            KeyCode::Down if self.actionable() => self.move_selection(false, 1),
            KeyCode::PageUp if self.actionable() => self.move_selection(true, self.page_size),
            KeyCode::PageDown if self.actionable() => self.move_selection(false, self.page_size),
            KeyCode::Home if self.actionable() => self.selected = 0,
            KeyCode::End if self.actionable() => {
                self.selected = self.sessions.len().saturating_sub(1);
            }
            KeyCode::Delete => self.confirm_delete(),
            KeyCode::Backspace if control => self.confirm_delete(),
            KeyCode::Char('w') if control => {
                if crate::filter::pop_word(&mut self.query) {
                    self.dirty = true;
                }
            }
            KeyCode::Backspace if key.modifiers.contains(KeyModifiers::ALT) => {
                if crate::filter::pop_word(&mut self.query) {
                    self.dirty = true;
                }
            }
            KeyCode::Backspace => {
                crate::filter::pop_grapheme(&mut self.query);
                self.dirty = true;
            }
            KeyCode::Char('u') if control => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.dirty = true;
                }
            }
            KeyCode::Char(c) if !control && !key.modifiers.contains(KeyModifiers::ALT) => {
                self.query.push(c);
                self.dirty = true;
            }
            _ => {}
        }
        Action::None
    }

    fn move_selection(&mut self, up: bool, count: usize) {
        self.selected = if up {
            self.selected.saturating_sub(count)
        } else {
            self.selected
                .saturating_add(count)
                .min(self.sessions.len().saturating_sub(1))
        };
    }

    pub fn wheel(&mut self, up: bool) {
        if matches!(self.phase, Phase::Ready) && self.actionable() {
            self.move_selection(up, 1);
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        frame.render_widget(Clear, area);
        if area.is_empty() {
            return;
        }
        let scope = if self.all_projects {
            "all projects"
        } else {
            "current folder"
        };
        frame.render_widget(
            Block::default()
                .borders(Borders::TOP)
                .border_style(Style::default().fg(border()))
                .title(Line::styled(
                    format!(" Resume session ({scope}) "),
                    Style::default().fg(accent()),
                )),
            area,
        );
        if area.height < 3 {
            return;
        }
        // A long query keeps its tail so the cursor stays in the visible input area, and clipping by grapheme avoids splitting UTF-8 or clusters.
        let query_width = usize::from(area.width.saturating_sub(3));
        let (query, shown_width) = pp_tui_render::text::clip_tail(&self.query, query_width);
        frame.render_widget(
            Line::from(format!("> {query}")),
            Rect::new(area.x, area.y + 2, area.width, 1),
        );
        if matches!(self.phase, Phase::Loading | Phase::Ready) && area.width > 2 {
            frame.set_cursor_position((area.x + 2 + shown_width as u16, area.y + 2));
        }
        let footer_y = area.bottom() - 1;
        let hint = match self.phase {
            Phase::ConfirmDelete(_) => {
                "Delete selected session?  `Enter/y` delete · `Esc/n` cancel"
            }
            Phase::Deleting(_) => "Deleting session…",
            Phase::Restoring => "Restoring session…",
            Phase::Pinning { .. } => "Saving session pin…",
            _ if self.pending => "Searching sessions… · `Esc` cancel",
            _ if self.error.is_some() => "[type to retry · `Esc` cancel]",
            _ if self.all_projects => {
                "[`Ctrl+P` pin/unpin · `Delete` delete · `↵` select · `←` current folder · `Esc` cancel]"
            }
            _ => {
                "[`Ctrl+P` pin/unpin · `Delete` delete · `↵` select · `→` all projects · `Esc` cancel]"
            }
        };
        frame.render_widget(
            self.feedback.as_deref().map_or_else(
                || {
                    if matches!(
                        self.phase,
                        Phase::ConfirmDelete(_)
                            | Phase::Deleting(_)
                            | Phase::Restoring
                            | Phase::Pinning { .. }
                    ) || self.pending
                        || self.error.is_some()
                    {
                        pp_tui_render::key_hint::fit_best(&[hint, "`Esc` cancel"], area.width)
                    } else if self.all_projects {
                        pp_tui_render::key_hint::fit_best(
                            &[
                                "`Ctrl+P` pin · `Del` delete · `↵` select · `←` folder · `Esc` cancel",
                                "`Del` delete · `↵` select · `←` folder · `Esc` cancel",
                                "`↵` select · `Esc` cancel",
                            ],
                            area.width,
                        )
                    } else {
                        pp_tui_render::key_hint::fit_best(
                            &[
                                "`Ctrl+P` pin · `Del` delete · `↵` select · `→` all · `Esc` cancel",
                                "`Del` delete · `↵` select · `→` all · `Esc` cancel",
                                "`↵` select · `Esc` cancel",
                            ],
                            area.width,
                        )
                    }
                },
                |feedback| {
                    Line::styled(
                        feedback,
                        Style::default().fg(pp_tui_render::transcript_style::error_border()),
                    )
                },
            ),
            Rect::new(area.x, footer_y, area.width, 1),
        );
        let top = area.y.saturating_add(4);
        let details_y = footer_y.saturating_sub(1);
        let height = details_y.saturating_sub(top);
        if height == 0 {
            return;
        }
        let list_area = Rect::new(area.x, top, area.width, height);
        let message = if let Some(error) = &self.error {
            Some(error.clone())
        } else if self.pending && (!self.loaded || self.sessions.is_empty()) {
            Some("Searching sessions…".to_owned())
        } else if self.sessions.is_empty() {
            let text = if !self.query.is_empty() {
                "No matching sessions."
            } else if self.all_projects {
                "No saved sessions found."
            } else {
                "No sessions in current folder. Press → for all projects."
            };
            Some(text.to_owned())
        } else {
            None
        };
        if let Some(message) = message {
            frame.render_widget(
                Paragraph::new(message).style(Style::default().fg(muted())),
                list_area,
            );
            return;
        }
        self.page_size = usize::from(height);
        self.selected = self.selected.min(self.sessions.len().saturating_sub(1));
        self.offset = crate::viewport::offset_for(
            self.offset,
            self.selected,
            self.page_size,
            self.sessions.len(),
        );
        let now = SystemTime::now();
        let time_width = self
            .sessions
            .iter()
            .map(|session| format_age_len(session.updated_at, now))
            .max()
            .unwrap_or(0)
            .max(8);
        let (pin_icon, pinned_badge, done_badge) = match crate::themes::current_icons() {
            pp_config::config::IconMode::Nerd => (" ", " pinned · ", "\u{f00c} done"),
            pp_config::config::IconMode::Unicode => ("⚑ ", "⚑ pinned · ", "✓ done"),
            pp_config::config::IconMode::Ascii => ("* ", "* pinned · ", "+ done"),
        };
        for (row, session) in self
            .sessions
            .iter()
            .enumerate()
            .skip(self.offset)
            .take(self.page_size)
        {
            let title = if session.summary.is_empty() {
                "Untitled session"
            } else {
                &session.summary
            };
            let selected = row == self.selected;
            let background = if selected {
                selected_bg()
            } else if row % 2 == 0 {
                stripe_bg()
            } else {
                row_bg()
            };
            let foreground = if selected {
                selected_fg()
            } else {
                title_color(&session.id)
            };
            let lines = Line::from(vec![
                Span::raw(if selected { "› " } else { "  " }),
                Span::styled(
                    format!("{:<time_width$}  ", format_age(session.updated_at, now)),
                    Style::default().fg(if selected { selected_fg() } else { time_fg() }),
                ),
                Span::styled(
                    if session.pinned { pin_icon } else { "  " },
                    Style::default().fg(if selected { selected_fg() } else { accent() }),
                ),
                Span::raw(pp_core::text::display_text(title).into_owned()),
            ]);
            let row_area = Rect::new(area.x, top + (row - self.offset) as u16, area.width, 1);
            frame.render_widget(
                Paragraph::new(lines).style(Style::default().fg(foreground).bg(background)),
                row_area,
            );
            // Continuation cells of wide characters get reset by text rendering, so the whole row background is filled in last.
            frame
                .buffer_mut()
                .set_style(row_area, Style::default().bg(background));
        }
        if let Some(session) = self.sessions.get(self.selected) {
            let mut metadata = Vec::new();
            if session.pinned {
                metadata.push(Span::styled(pinned_badge, Style::default().fg(accent())));
            }
            if Some(session.id.as_str()) == self.current_id.as_deref() {
                metadata.push(Span::styled("current · ", Style::default().fg(accent())));
            }
            metadata.push(Span::styled(
                if session.done {
                    done_badge
                } else {
                    "■ aborted"
                },
                Style::default().fg(if session.done { success() } else { muted() }),
            ));
            metadata.push(Span::raw(format!(
                " · {} · {} · {} · {}",
                format_size(session.bytes),
                pp_core::text::display_text(&session.preview),
                pp_core::text::display_text(&session.cwd.to_string_lossy()),
                session.id
            )));
            frame.render_widget(
                Paragraph::new(Line::from(metadata)).style(Style::default().fg(muted())),
                Rect::new(area.x, details_y, area.width, 1),
            );
        }
    }
}

fn decimal_digits(mut value: u64) -> usize {
    let mut digits = 1;
    while value >= 10 {
        value /= 10;
        digits += 1;
    }
    digits
}

fn format_age_len(time: SystemTime, now: SystemTime) -> usize {
    let seconds = now.duration_since(time).unwrap_or_default().as_secs();
    match seconds {
        0..60 => "just now".len(),
        60..3600 => decimal_digits(seconds / 60) + "m ago".len(),
        3600..86400 => decimal_digits(seconds / 3600) + "h ago".len(),
        86400..604800 => decimal_digits(seconds / 86400) + "d ago".len(),
        604800..2592000 => decimal_digits(seconds / 604800) + "w ago".len(),
        2592000..31536000 => decimal_digits(seconds / 2592000) + "mo ago".len(),
        _ => decimal_digits(seconds / 31536000) + "y ago".len(),
    }
}

fn format_age(time: SystemTime, now: SystemTime) -> String {
    let seconds = now.duration_since(time).unwrap_or_default().as_secs();
    let (value, unit) = match seconds {
        0..60 => return "just now".into(),
        60..3600 => (seconds / 60, "m"),
        3600..86400 => (seconds / 3600, "h"),
        86400..604800 => (seconds / 86400, "d"),
        604800..2592000 => (seconds / 604800, "w"),
        2592000..31536000 => (seconds / 2592000, "mo"),
        _ => (seconds / 31536000, "y"),
    };
    format!("{value}{unit} ago")
}

fn title_color(id: &str) -> Color {
    let hash = id.bytes().fold(0u64, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(u64::from(byte))
    });
    TITLE_COLORS[hash as usize % TITLE_COLORS.len()]
}

fn format_size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes}B"),
        1024..1048576 => format!("{:.1}KB", bytes as f64 / 1024.0),
        1048576..1073741824 => format!("{:.1}MB", bytes as f64 / 1048576.0),
        _ => format!("{:.1}GB", bytes as f64 / 1073741824.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use std::time::Duration;

    fn summary(id: &str, cwd: &str, text: &str) -> SessionSummary {
        SessionSummary {
            id: id.into(),
            cwd: cwd.into(),
            summary: text.into(),
            preview: format!("answer for {text}"),
            bytes: 1536,
            updated_at: SystemTime::now() - Duration::from_secs(120),
            done: true,
            pinned: false,
        }
    }

    fn listing(sessions: Vec<SessionSummary>) -> SessionListing {
        SessionListing {
            sessions,
            diagnostics: vec![],
        }
    }

    fn project_listing() -> SessionListing {
        listing(vec![
            summary("current", "/project", "当前会话"),
            summary("alpha", "/project", "修复 Rust 测试"),
        ])
    }

    fn all_listing() -> SessionListing {
        listing(vec![
            summary("current", "/project", "当前会话"),
            summary("beta", "/other", "其他目录"),
            summary("alpha", "/project", "修复 Rust 测试"),
        ])
    }

    /// Open the panel and install the first result the worker returns (the caller performs the search).
    fn panel() -> Panel {
        let mut panel = Panel::new(1, Some("current".into()), "/project".into());
        let (request_id, cwd, query) = panel.sync_request();
        assert_eq!(cwd, Some(PathBuf::from("/project")));
        assert!(query.is_empty());
        assert!(panel.install(request_id, project_listing()));
        panel
    }

    fn search(panel: &mut Panel) -> (u64, Option<PathBuf>, String) {
        panel.take_search().expect("query or scope changed")
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn render(panel: &mut Panel, width: u16, height: u16) -> (String, Terminal<TestBackend>) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| panel.draw(frame, frame.area()))
            .unwrap();
        let text = (0..height)
            .map(|y| {
                let mut line = String::new();
                let mut x = 0;
                while x < width {
                    let symbol = terminal.backend().buffer()[(x, y)].symbol();
                    line.push_str(symbol);
                    x += Line::from(symbol).width().max(1) as u16;
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n");
        (text, terminal)
    }

    #[test]
    fn resume_panel_layout_searches_scopes_and_formats_metadata() {
        {
            let mut panel = panel();
            let (screen, terminal) = render(&mut panel, 100, 30);
            let lines: Vec<_> = screen.lines().collect();
            assert!(lines[0].contains("Resume session (current folder)"));
            assert!(lines[2].starts_with("> "));
            assert!(lines[4].starts_with("› 2m ago"));
            assert!(lines[4].contains("当前会话"));
            assert!(lines[5].contains("修复 Rust 测试"));
            assert!(!lines[4..6].iter().any(|line| line.contains("answer for")));
            assert!(lines[28].contains("current · \u{f00c} done · 1.5KB"));
            assert_eq!(terminal.backend().buffer()[(0, 4)].fg, selected_fg());
            assert_eq!(terminal.backend().buffer()[(99, 4)].bg, selected_bg());
            assert_eq!(terminal.backend().buffer()[(2, 5)].fg, time_fg());
            assert_eq!(terminal.backend().buffer()[(99, 5)].bg, row_bg());
            assert_eq!(
                terminal.backend().buffer()[(14, 5)].fg,
                title_color("alpha")
            );
            assert_eq!(terminal.backend().cursor_position(), (2, 2).into());

            // A scope switch sends a new search; while waiting, already loaded rows stay visible so the panel does not flash blank,
            // while footer feedback indicates the search and stale rows remain non-actionable.
            panel.key(key(KeyCode::Right));
            let (scope_request, cwd, query) = search(&mut panel);
            assert_eq!(cwd, None);
            assert!(query.is_empty());
            let screen = render(&mut panel, 100, 30).0;
            assert!(screen.contains("Searching sessions…"));
            assert!(screen.contains("当前会话"));
            assert!(!screen.contains("其他目录"));
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::None));
            panel.key(key(KeyCode::Delete));
            assert!(matches!(panel.phase, Phase::Ready));
            assert!(panel.install(scope_request, all_listing()));
            assert!(render(&mut panel, 100, 30).0.contains("其他目录"));

            // The worker already filtered: paste turns newlines into spaces, the term is sent down and results are installed directly.
            panel.paste("其他\n目录");
            let (paste_request, cwd, query) = search(&mut panel);
            assert_eq!(cwd, None);
            assert_eq!(query, "其他 目录");
            assert!(panel.install(
                paste_request,
                listing(vec![summary("beta", "/other", "其他目录")])
            ));
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::Resume(0)));

            panel.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
            let (_, cwd, _) = search(&mut panel);
            assert_eq!(cwd, None);
            panel.key(key(KeyCode::Left));
            let (_, cwd, _) = search(&mut panel);
            assert_eq!(cwd, Some(PathBuf::from("/project")));
            panel.paste("RUST 测试");
            let (typed_request, _, query) = search(&mut panel);
            assert_eq!(query, "RUST 测试");
            assert!(panel.install(
                typed_request,
                listing(vec![summary("alpha", "/project", "修复 Rust 测试")])
            ));
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::Resume(0)));
            panel.key(key(KeyCode::Backspace));
            panel.key(key(KeyCode::Char('错')));
            let (narrowed_request, _, query) = search(&mut panel);
            assert_eq!(query, "RUST 测错");
            assert!(panel.install(narrowed_request, listing(vec![])));
            assert!(
                render(&mut panel, 100, 30)
                    .0
                    .contains("No matching sessions.")
            );
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::None));
            // First Esc clears the active query; second Esc closes the panel.
            assert!(matches!(panel.key(key(KeyCode::Esc)), Action::None));
            assert!(panel.query.is_empty());
            assert!(matches!(panel.key(key(KeyCode::Esc)), Action::Cancel));
        }

        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(40_000_000);
        assert_eq!(format_age(now + Duration::from_secs(60), now), "just now");
        for (seconds, expected) in [
            (59, "just now"),
            (60, "1m ago"),
            (3600, "1h ago"),
            (86400, "1d ago"),
            (604800, "1w ago"),
            (2592000, "1mo ago"),
            (31536000, "1y ago"),
        ] {
            assert_eq!(
                format_age(now - Duration::from_secs(seconds), now),
                expected
            );
        }
        assert_eq!(format_size(1023), "1023B");
        assert_eq!(format_size(1024), "1.0KB");
        assert_eq!(format_size(1_048_576), "1.0MB");
    }

    #[test]
    fn resume_pin_rows_stripes_unicode_and_stale_requests() {
        {
            let mut panel = panel();
            panel.key(key(KeyCode::Down));
            let pin = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
            assert!(matches!(panel.key(pin), Action::Pin(1)));
            let (request_id, id, pinned) = panel.pin_request(1).unwrap();
            assert_eq!(id, "alpha");
            assert!(pinned);
            assert!(
                !panel.sessions[1].pinned,
                "state is not updated before the write"
            );
            let pinning_screen = render(&mut panel, 100, 20).0;
            assert!(pinning_screen.contains("Saving session pin…"));
            assert!(pinning_screen.contains("当前会话"));
            assert!(!pinning_screen.contains("Searching sessions…"));
            assert!(matches!(panel.key(pin), Action::None));
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::None));
            panel.paste("ignored");
            assert!(panel.query.is_empty());
            assert!(!panel.pin_finished(request_id - 1, true));
            assert!(panel.pin_finished(request_id, true));
            assert_eq!(panel.selected, 0);
            let (screen, terminal) = render(&mut panel, 100, 20);
            assert!(screen.lines().nth(4).unwrap().contains(" 修复 Rust 测试"));
            assert_eq!(terminal.backend().buffer()[(12, 4)].symbol(), "");
            assert_eq!(terminal.backend().buffer()[(14, 4)].symbol(), "修");
            assert!(screen.contains(" pinned"));
            assert_eq!(terminal.backend().buffer()[(99, 4)].bg, selected_bg());
            assert!(matches!(panel.key(pin), Action::Pin(0)));
            let (request_id, id, pinned) = panel.pin_request(0).unwrap();
            assert_eq!(id, "alpha");
            assert!(!pinned);
            assert!(panel.pin_finished(request_id, false));
            panel.set_feedback("Could not save session pin; please retry.".into());
            assert!(
                panel.sessions[0].pinned,
                "a failed write keeps the previous state and selection"
            );
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::Resume(0)));

            panel.paste("search");
            search(&mut panel);
            assert!(
                matches!(panel.key(pin), Action::None),
                "pinning stale rows is rejected while a query is pending"
            );
        }

        {
            let mut panel = panel();
            let (request_id, _, _) = panel.sync_request();
            assert!(panel.install(
                request_id,
                listing(vec![
                    summary("one", "/project", &"长标题👩‍💻".repeat(40)),
                    summary("two", "/project", "第二行"),
                    summary("three", "/project", "第三行"),
                ])
            ));
            // The TUI emits full frames; TestBackend's diffed snapshot resets wide-character continuation cells and cannot stand in for a real frame.
            let mut terminal = Terminal::new(TestBackend::new(40, 12)).unwrap();
            let completed = terminal
                .draw(|frame| panel.draw(frame, frame.area()))
                .unwrap();
            let buffer = completed.buffer;
            assert_eq!(buffer[(14, 4)].symbol(), "长");
            assert_eq!(buffer[(14, 5)].symbol(), "第");
            assert_eq!(buffer[(39, 5)].bg, row_bg());
            assert_eq!(buffer[(39, 6)].bg, stripe_bg());
            assert_eq!(buffer[(14, 6)].fg, title_color("three"));
            panel.key(key(KeyCode::Down));
            let completed = terminal
                .draw(|frame| panel.draw(frame, frame.area()))
                .unwrap();
            assert_eq!(completed.buffer[(39, 4)].bg, stripe_bg());
            assert_eq!(completed.buffer[(39, 5)].bg, selected_bg());
        }

        {
            let mut panel = panel();
            panel.key(key(KeyCode::Char('a')));
            let (first, _, _) = search(&mut panel);
            panel.key(key(KeyCode::Char('b')));
            let (second, _, query) = search(&mut panel);
            assert_eq!(query, "ab");
            assert!(second > first);
            // Late results from an old request are discarded, including failure replies.
            assert!(!panel.install(first, all_listing()));
            assert!(!panel.fail(first, "stale".into()));
            assert!(panel.error.is_none());
            assert!(panel.install(second, project_listing()));
            assert!(!panel.pending);
        }
    }

    #[test]
    fn resume_panel_deletion_paging_resizing_and_small_screens() {
        {
            let mut panel = panel();
            panel.key(key(KeyCode::Delete));
            assert!(
                matches!(panel.phase, Phase::Ready),
                "the current session cannot be deleted"
            );
            panel.key(key(KeyCode::Down));
            panel.set_feedback("Previous restore failed".into());
            assert!(
                render(&mut panel, 100, 20)
                    .0
                    .contains("Previous restore failed")
            );
            panel.key(key(KeyCode::Delete));
            assert!(
                render(&mut panel, 100, 20)
                    .0
                    .contains("Delete selected session?")
            );
            panel.key(key(KeyCode::Esc));
            assert!(matches!(panel.phase, Phase::Ready));
            // Plain Backspace on an empty query no longer triggers deletion.
            panel.key(key(KeyCode::Backspace));
            assert!(matches!(panel.phase, Phase::Ready));
            panel.key(key(KeyCode::Delete));
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::Delete(1)));
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::None));
            assert!(matches!(panel.key(key(KeyCode::Esc)), Action::None));
            panel.delete_finished(false);
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::Resume(1)));

            // Successful delete removes the deleted row in place without flashing "Searching sessions…".
            panel.key(key(KeyCode::Delete));
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::Delete(1)));
            let deleting_screen = render(&mut panel, 100, 20).0;
            assert!(deleting_screen.contains("Deleting session…"));
            assert!(deleting_screen.contains("当前会话"));
            panel.delete_finished(true);
            let after_delete = render(&mut panel, 100, 20).0;
            assert!(after_delete.contains("当前会话"));
            assert!(!after_delete.contains("修复 Rust 测试"));
            assert!(!after_delete.contains("Searching sessions…"));
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::Resume(0)));

            // Explicit refresh keeps loaded rows visible while pending, blocks stale actions, and clears on failure.
            let (request_id, _, _) = panel.refresh_request();
            let refreshing = render(&mut panel, 100, 20).0;
            assert!(refreshing.contains("Searching sessions…"));
            assert!(refreshing.contains("当前会话"));
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::None));
            assert!(!panel.install(request_id - 1, project_listing()));
            assert!(!panel.fail(request_id - 1, "stale".into()));
            assert!(panel.fail(request_id, "index unavailable".into()));
            assert!(render(&mut panel, 100, 20).0.contains("index unavailable"));
            panel.paste("Rust");
            let (_, _, query) = panel.take_search().expect("paste edits query");
            assert_eq!(query, "Rust");
        }

        {
            let mut panel = panel();
            let (request_id, _, _) = panel.sync_request();
            assert!(
                panel.install(
                    request_id,
                    listing(
                        (0..20)
                            .map(|i| summary(
                                &format!("id-{i}"),
                                "/project",
                                &format!("session-{i}")
                            ))
                            .collect()
                    )
                )
            );
            render(&mut panel, 100, 14);
            panel.key(key(KeyCode::PageDown));
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::Resume(8)));
            panel.key(key(KeyCode::End));
            let screen = render(&mut panel, 100, 10).0;
            assert!(
                screen
                    .lines()
                    .any(|line| line.starts_with('›') && line.contains("session-19"))
            );
            render(&mut panel, 100, 40);
            panel.wheel(true);
            assert!(matches!(panel.key(key(KeyCode::Enter)), Action::Resume(18)));
            panel.restore_started();
            assert!(matches!(panel.key(key(KeyCode::Esc)), Action::None));
            panel.restore_failed();
            panel.paste(&"中文👩‍💻".repeat(20));
            for (width, height) in [(0, 0), (1, 1), (2, 3), (8, 8), (20, 5)] {
                let (_, terminal) = render(&mut panel, width, height);
                if width > 2 && height >= 3 {
                    let cursor = terminal.backend().cursor_position();
                    assert!(cursor.x < width && cursor.y < height);
                }
            }
        }
    }
}
