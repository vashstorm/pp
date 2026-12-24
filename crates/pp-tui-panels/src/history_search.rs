//! Overlay panel for searching cross-project input history (`Ctrl + R` / `/history`).
//! Pure UI state machine: queries are executed asynchronously by `pp-history`.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use pp_runtime::history::InputEntry;
use pp_tui_render::key_hint;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};

pub enum Action {
    None,
    Close,
    QueryChanged(String),
    Select {
        text: String,
        images: Vec<pp_runtime::user_input::Image>,
    },
}

pub struct Panel {
    query: String,
    entries: Vec<InputEntry>,
    selected: usize,
    offset: usize,
    page_size: usize,
    loading: bool,
    error: Option<String>,
    dirty: bool,
}

impl Default for Panel {
    fn default() -> Self {
        Self::new()
    }
}

impl Panel {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            entries: Vec::new(),
            selected: 0,
            offset: 0,
            page_size: 8,
            loading: true,
            error: None,
            dirty: true,
        }
    }

    pub fn take_query(&mut self) -> Option<String> {
        if self.dirty {
            self.dirty = false;
            self.loading = true;
            Some(self.query.clone())
        } else {
            None
        }
    }

    pub fn set_results(&mut self, entries: Vec<InputEntry>) {
        self.loading = false;
        self.error = None;
        self.entries = entries;
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
        self.offset = 0;
    }

    pub fn set_error(&mut self, message: String) {
        self.loading = false;
        self.error = Some(pp_core::text::display_text(&message).into_owned());
    }

    pub fn key(&mut self, key: KeyEvent) -> Action {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return Action::None;
        }
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.dirty = true;
                    self.selected = 0;
                    return Action::QueryChanged(String::new());
                }
                return Action::Close;
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                if let Some(entry) = self.entries.get(self.selected) {
                    return Action::Select {
                        text: entry.text.clone(),
                        images: entry.images.clone(),
                    };
                }
                return Action::Close;
            }
            KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.entries.len().saturating_sub(1));
            }
            KeyCode::PageUp => {
                self.selected = self.selected.saturating_sub(self.page_size.max(1));
            }
            KeyCode::PageDown => {
                self.selected = (self.selected + self.page_size.max(1))
                    .min(self.entries.len().saturating_sub(1));
            }
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = self.entries.len().saturating_sub(1),
            KeyCode::Backspace => {
                crate::filter::pop_grapheme(&mut self.query);
                self.dirty = true;
                self.selected = 0;
                return Action::QueryChanged(self.query.clone());
            }
            KeyCode::Char('u') if control => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.dirty = true;
                    self.selected = 0;
                    return Action::QueryChanged(String::new());
                }
            }
            KeyCode::Char(c) if !control && !key.modifiers.contains(KeyModifiers::ALT) => {
                self.query.push(c);
                self.dirty = true;
                self.selected = 0;
                return Action::QueryChanged(self.query.clone());
            }
            _ => {}
        }
        Action::None
    }

    pub fn wheel(&mut self, up: bool) {
        if up {
            self.selected = self.selected.saturating_sub(1);
        } else {
            self.selected = (self.selected + 1).min(self.entries.len().saturating_sub(1));
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        frame.render_widget(Clear, area);
        if area.is_empty() {
            return;
        }
        let p = crate::themes::palette();
        frame.render_widget(
            Block::default()
                .borders(Borders::TOP)
                .border_style(Style::default().fg(p.panel_border))
                .style(Style::default().bg(p.panel_bg).fg(p.text))
                .title(Line::styled(
                    " Search input history ",
                    Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                )),
            area,
        );
        if area.height < 3 {
            return;
        }
        let query_width = usize::from(area.width.saturating_sub(3));
        let (tail, shown_width) = pp_tui_render::text::clip_tail(&self.query, query_width);
        frame.render_widget(
            Line::from(format!("> {tail}")),
            Rect::new(area.x, area.y + 1, area.width, 1),
        );
        if area.width > 2 {
            frame.set_cursor_position((area.x + 2 + shown_width as u16, area.y + 1));
        }

        let footer_y = area.bottom() - 1;
        let hint = key_hint::fit_best(
            &[
                "`↑/↓` select · `Enter` insert · `Ctrl+U` clear · `Esc` close",
                "`Enter` insert · `Esc` close",
            ],
            area.width,
        );
        frame.render_widget(hint, Rect::new(area.x, footer_y, area.width, 1));

        let top = area.y + 2;
        let list_h = footer_y.saturating_sub(top);
        if list_h == 0 {
            return;
        }
        let list_area = Rect::new(area.x, top, area.width, list_h);
        if let Some(err) = &self.error {
            frame.render_widget(
                Paragraph::new(err.as_str()).style(Style::default().fg(p.error_border)),
                list_area,
            );
            return;
        }
        if self.loading && self.entries.is_empty() {
            frame.render_widget(
                Paragraph::new("Searching history…").style(Style::default().fg(p.muted)),
                list_area,
            );
            return;
        }
        if self.entries.is_empty() {
            let msg = if self.query.is_empty() {
                "No saved input history yet."
            } else {
                "No matching prompts."
            };
            frame.render_widget(
                Paragraph::new(msg).style(Style::default().fg(p.muted)),
                list_area,
            );
            return;
        }
        self.page_size = usize::from(list_h);
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
        self.offset = crate::viewport::offset_for(
            self.offset,
            self.selected,
            self.page_size,
            self.entries.len(),
        );
        let caret = if crate::themes::is_ascii() {
            ">"
        } else {
            "❯"
        };
        for (row, entry) in self
            .entries
            .iter()
            .enumerate()
            .skip(self.offset)
            .take(self.page_size)
        {
            let y = top + (row - self.offset) as u16;
            let active = row == self.selected;
            let line_count = entry.text.lines().count();
            let first_line = entry.text.lines().next().unwrap_or("");
            let sanitized = pp_core::text::display_text(first_line);
            let mut badge = String::new();
            if line_count > 1 {
                badge.push_str(&format!(" [{line_count}L]"));
            }
            if !entry.images.is_empty() {
                badge.push_str(&format!(" [{}img]", entry.images.len()));
            }
            let avail = usize::from(area.width).saturating_sub(2 + badge.len());
            let shown = pp_tui_render::text::clip(&sanitized, avail, true);
            let fg = if active { p.accent } else { p.text };
            let mut spans = vec![
                Span::styled(
                    if active {
                        format!("{caret} ")
                    } else {
                        "  ".into()
                    },
                    Style::default().fg(p.accent),
                ),
                Span::styled(
                    shown,
                    Style::default().fg(fg).add_modifier(if active {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
            ];
            if !badge.is_empty() {
                spans.push(Span::styled(badge, Style::default().fg(p.muted)));
            }
            frame.render_widget(Line::from(spans), Rect::new(area.x, y, area.width, 1));
        }
    }
}
