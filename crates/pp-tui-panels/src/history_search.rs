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
            KeyCode::Char('r') if control && key.kind == KeyEventKind::Press => {
                if !self.entries.is_empty() {
                    self.selected = (self.selected + 1) % self.entries.len();
                }
            }
            KeyCode::Char('w') if control => {
                if crate::filter::pop_word(&mut self.query) {
                    self.dirty = true;
                    self.selected = 0;
                    return Action::QueryChanged(self.query.clone());
                }
            }
            KeyCode::Backspace if key.modifiers.contains(KeyModifiers::ALT) => {
                if crate::filter::pop_word(&mut self.query) {
                    self.dirty = true;
                    self.selected = 0;
                    return Action::QueryChanged(self.query.clone());
                }
            }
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

    pub fn paste(&mut self, text: &str) -> Action {
        let before = self.query.len();
        crate::filter::push_sanitized_paste(&mut self.query, text);
        if self.query.len() == before {
            return Action::None;
        }
        self.dirty = true;
        self.selected = 0;
        Action::QueryChanged(self.query.clone())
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
        let title = if !self.loading && self.error.is_none() && !self.entries.is_empty() {
            format!(" Search input history ({}) ", self.entries.len())
        } else {
            " Search input history ".to_owned()
        };
        frame.render_widget(
            Block::default()
                .borders(Borders::TOP)
                .border_style(Style::default().fg(p.panel_border))
                .style(Style::default().bg(p.panel_bg).fg(p.text))
                .title(Line::styled(
                    title,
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
                "`↑/↓` or `Ctrl+R` cycle · `Enter` insert · `Ctrl+W`/`Ctrl+U` clear · `Esc` close",
                "`↑/↓` select · `Enter` insert · `Ctrl+U` clear · `Esc` close",
                "`Enter` insert · `Esc` close",
            ],
            area.width,
        );
        frame.render_widget(hint, Rect::new(area.x, footer_y, area.width, 1));

        let top = area.y + 2;
        let content_h = footer_y.saturating_sub(top);
        if content_h == 0 {
            return;
        }
        let content_area = Rect::new(area.x, top, area.width, content_h);
        if let Some(err) = &self.error {
            frame.render_widget(
                Paragraph::new(err.as_str()).style(Style::default().fg(p.error_border)),
                content_area,
            );
            return;
        }
        if self.loading && self.entries.is_empty() {
            frame.render_widget(
                Paragraph::new("Searching history…").style(Style::default().fg(p.muted)),
                content_area,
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
                content_area,
            );
            return;
        }

        // Reserve a compact multi-line preview pane when tall enough so long prompts are readable.
        let preview_rows: u16 = if area.height >= 12 {
            3
        } else if area.height >= 10 {
            2
        } else {
            0
        };
        let preview_chrome = if preview_rows > 0 {
            preview_rows + 1
        } else {
            0
        };
        let list_h = content_h.saturating_sub(preview_chrome);
        if list_h == 0 {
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
        let now_ms = chrono::Utc::now().timestamp_millis();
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
            let age = format_relative_age(entry.created_at_ms, now_ms);
            let age_width = if age.is_empty() { 0 } else { age.len() + 2 };
            let avail = usize::from(area.width).saturating_sub(2 + badge.len() + age_width);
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
            if !age.is_empty() && area.width as usize > age.len() + 4 {
                let age_w = age.len() as u16;
                frame.render_widget(
                    Line::styled(age, Style::default().fg(p.muted)),
                    Rect::new(area.right() - age_w - 1, y, age_w, 1),
                );
            }
        }

        if preview_rows > 0
            && let Some(selected) = self.entries.get(self.selected)
        {
            let sep_y = top + list_h;
            crate::chrome::draw_border_rule(
                frame,
                Rect::new(area.x, sep_y, area.width, 1),
                p.panel_border,
            );
            let all_lines: Vec<&str> = selected.text.lines().collect();
            let max_preview = usize::from(preview_rows);
            let truncated = all_lines.len() > max_preview;
            let show_count = if truncated {
                max_preview.saturating_sub(1)
            } else {
                all_lines.len().min(max_preview)
            };
            for (idx, line) in all_lines.iter().take(show_count).enumerate() {
                let clean = pp_core::text::display_text(line);
                let clipped = pp_tui_render::text::clip(
                    &clean,
                    usize::from(area.width).saturating_sub(2),
                    true,
                );
                frame.render_widget(
                    Line::styled(format!("  {clipped}"), Style::default().fg(p.muted)),
                    Rect::new(area.x, sep_y + 1 + idx as u16, area.width, 1),
                );
            }
            if truncated && max_preview > 0 {
                let remaining = all_lines.len() - show_count;
                let extra = format!("  … (+{remaining} more lines)");
                frame.render_widget(
                    Line::styled(extra, Style::default().fg(p.muted)),
                    Rect::new(area.x, sep_y + 1 + show_count as u16, area.width, 1),
                );
            }
        }
    }
}

fn format_relative_age(created_at_ms: i64, now_ms: i64) -> String {
    if created_at_ms <= 0 {
        return String::new();
    }
    let delta_secs = now_ms.saturating_sub(created_at_ms) / 1000;
    if delta_secs < 60 {
        return "just now".to_owned();
    }
    let mins = delta_secs / 60;
    if mins < 60 {
        return format!("{mins}m ago");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    let days = hours / 24;
    if days < 14 {
        return format!("{days}d ago");
    }
    chrono::DateTime::from_timestamp_millis(created_at_ms)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%b %-d")
                .to_string()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entries(now_ms: i64) -> Vec<InputEntry> {
        vec![
            InputEntry {
                id: 3,
                text: "first line\nsecond line\nthird line\nfourth line".into(),
                images: Vec::new(),
                created_at_ms: now_ms - 120_000,
            },
            InputEntry {
                id: 2,
                text: "cargo test --locked".into(),
                images: Vec::new(),
                created_at_ms: now_ms - 7_200_000,
            },
        ]
    }

    #[test]
    fn history_search_cycles_deletes_word_pastes_and_renders_preview_and_age() {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut panel = Panel::new();
        panel.set_results(sample_entries(now_ms));

        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 14)).unwrap();
        terminal
            .draw(|frame| panel.draw(frame, frame.area()))
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("Search input history (2)"), "{text}");
        assert!(text.contains("2m ago"), "{text}");
        assert!(text.contains("2h ago"), "{text}");
        assert!(text.contains("second line"), "{text}");
        assert!(text.contains("(+2 more lines)"), "{text}");

        // Ctrl+R cycles forward and wraps around.
        assert!(matches!(
            panel.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)),
            Action::None
        ));
        assert_eq!(panel.selected, 1);
        panel.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
        assert_eq!(panel.selected, 0);

        // Paste sanitizes control chars and triggers QueryChanged.
        assert!(matches!(
            panel.paste("cargo\ntest"),
            Action::QueryChanged(q) if q == "cargo test"
        ));
        // Ctrl+W deletes the previous word.
        assert!(matches!(
            panel.key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL)),
            Action::QueryChanged(q) if q == "cargo "
        ));
    }
}
