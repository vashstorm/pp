//! Read-only overlay panel for `/btw` side questions: streams Markdown answers without touching
//! the main transcript or session history, supports scrolling, and lets the user copy or dismiss.

use crate::viewport::ScrollViewport;
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use pp_core::text::display_text;
use pp_tui_render::{input::MOUSE_SCROLL_LINES, markdown};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Close,
    Copy,
}

pub struct Panel {
    question: String,
    answer: String,
    loading: bool,
    error: Option<String>,
    viewport: ScrollViewport,
    follow: bool,
    cached_width: u16,
    cached_version: u64,
    version: u64,
    cached_lines: Vec<Line<'static>>,
}

impl Panel {
    pub fn loading(question: String) -> Self {
        Self {
            question,
            answer: String::new(),
            loading: true,
            error: None,
            viewport: ScrollViewport::default(),
            follow: true,
            cached_width: 0,
            cached_version: u64::MAX,
            version: 0,
            cached_lines: Vec::new(),
        }
    }

    pub fn push_delta(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.answer.push_str(text);
        self.version = self.version.wrapping_add(1);
    }

    pub fn finish(&mut self, answer: String) {
        self.loading = false;
        self.error = None;
        if !answer.is_empty() {
            self.answer = answer;
        }
        self.version = self.version.wrapping_add(1);
    }

    pub fn fail(&mut self, error: String) {
        self.loading = false;
        self.error = Some(error);
        self.version = self.version.wrapping_add(1);
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn answer(&self) -> &str {
        &self.answer
    }

    pub fn handle(&mut self, event: &Event) -> Action {
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                let no_mods = key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT;
                match key.code {
                    KeyCode::Esc => return Action::Close,
                    KeyCode::Enter if !self.loading && key.modifiers.is_empty() => {
                        return Action::Close;
                    }
                    KeyCode::Char('q') if !self.loading && no_mods => return Action::Close,
                    KeyCode::Char('c')
                        if !self.loading
                            && self.error.is_none()
                            && !self.answer.trim().is_empty()
                            && no_mods =>
                    {
                        return Action::Copy;
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.follow = false;
                        self.viewport.scroll_up(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        self.viewport.scroll_down(1);
                        self.update_follow();
                    }
                    KeyCode::PageUp => {
                        self.follow = false;
                        self.viewport.scroll_page_up();
                    }
                    KeyCode::PageDown => {
                        self.viewport.scroll_page_down();
                        self.update_follow();
                    }
                    KeyCode::Home => {
                        self.follow = false;
                        self.viewport.offset = 0;
                    }
                    KeyCode::End => {
                        self.viewport.scroll_to_end();
                        self.follow = true;
                    }
                    _ => {}
                }
            }
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.follow = false;
                    self.viewport.scroll_up(MOUSE_SCROLL_LINES);
                }
                MouseEventKind::ScrollDown => {
                    self.viewport.scroll_down(MOUSE_SCROLL_LINES);
                    self.update_follow();
                }
                _ => {}
            },
            _ => {}
        }
        self.viewport
            .set_bounds(self.cached_lines.len(), self.viewport.visible);
        Action::None
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let palette = crate::themes::palette();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(palette.panel_border))
            .title(Line::styled(
                " BTW · Side Question (not saved to history) ",
                Style::default().fg(palette.menu_file_selected),
            ));
        let inner = crate::chrome::draw_panel_box(frame, area, block);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let body_width = inner.width.saturating_sub(2).max(1);
        self.ensure_layout(body_width);
        let visible = usize::from(inner.height.saturating_sub(2));
        self.viewport.set_bounds(self.cached_lines.len(), visible);
        if self.follow {
            self.viewport.scroll_to_end();
        }
        let body = Rect::new(inner.x + 1, inner.y, body_width, visible as u16);
        frame.render_widget(
            Paragraph::new(
                self.cached_lines
                    .iter()
                    .skip(self.viewport.offset)
                    .take(self.viewport.visible)
                    .cloned()
                    .collect::<Vec<_>>(),
            ),
            body,
        );
        let footer_area = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);
        let hints: &[&str] = if self.loading {
            &[
                " `Esc` cancel · `↑↓` / `PgUp/PgDn` scroll",
                "`Esc` cancel · `↑↓/Pg` scroll",
            ]
        } else if self.error.is_none() && !self.answer.trim().is_empty() {
            &[
                " `Esc`/`Enter` close · `c` copy · `↑↓` / `PgUp/PgDn` scroll",
                "`Esc` close · `c` copy · `↑↓/Pg` scroll",
            ]
        } else {
            &[
                " `Esc`/`Enter` close · `↑↓` / `PgUp/PgDn` scroll",
                "`Esc` close · `↑↓/Pg` scroll",
            ]
        };
        frame.render_widget(
            pp_tui_render::key_hint::fit_best(hints, footer_area.width),
            footer_area,
        );
    }

    fn update_follow(&mut self) {
        let max_offset = self
            .cached_lines
            .len()
            .saturating_sub(self.viewport.visible);
        self.follow = self.viewport.offset >= max_offset;
    }

    fn ensure_layout(&mut self, width: u16) {
        if self.cached_width == width && self.cached_version == self.version {
            return;
        }
        let palette = crate::themes::palette();
        let mut lines = Vec::new();
        for (idx, part) in self.question.lines().enumerate() {
            let prefix = if idx == 0 { "Q: " } else { "   " };
            let clean = display_text(part);
            lines.push(Line::from(vec![
                Span::styled(
                    prefix,
                    Style::default()
                        .fg(palette.menu_file_selected)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    clean.into_owned(),
                    Style::default().fg(palette.menu_file_selected),
                ),
            ]));
        }
        lines.push(Line::default());

        if let Some(error) = &self.error {
            for part in display_text(error).lines() {
                lines.push(Line::styled(
                    part.to_owned(),
                    Style::default().fg(Color::Red),
                ));
            }
        } else if self.loading && self.answer.is_empty() {
            lines.push(Line::styled(
                "Thinking...",
                Style::default().fg(palette.muted),
            ));
        } else {
            lines.extend(markdown::parse(&self.answer).layout(width));
            if self.loading {
                lines.push(Line::styled("▍", Style::default().fg(palette.muted)));
            }
        }

        self.cached_lines = lines;
        self.cached_width = width;
        self.cached_version = self.version;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;

    #[test]
    fn btw_panel_streams_renders_scrolls_copies_and_closes() {
        let mut panel = Panel::loading("What port is configured?".into());
        assert!(panel.is_loading());
        // While loading, Enter does not close and c does not copy; Esc cancels/closes.
        assert_eq!(
            panel.handle(&Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE
            ))),
            Action::None
        );
        assert_eq!(
            panel.handle(&Event::Key(KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::NONE
            ))),
            Action::None
        );

        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 12)).unwrap();
        terminal
            .draw(|frame| panel.draw(frame, frame.area()))
            .unwrap();
        let initial: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(initial.contains("Thinking..."));
        assert!(initial.contains("What port is configured?"));

        let long_answer = (0..25)
            .map(|i| format!("- line {i:02} detail"))
            .collect::<Vec<_>>()
            .join("\n");
        panel.push_delta(&long_answer);
        panel.finish(long_answer.clone());
        assert!(!panel.is_loading());
        assert_eq!(panel.answer(), long_answer);

        terminal
            .draw(|frame| panel.draw(frame, frame.area()))
            .unwrap();
        assert!(panel.viewport.offset > 0);

        assert_eq!(
            panel.handle(&Event::Key(KeyEvent::new(
                KeyCode::Home,
                KeyModifiers::NONE
            ))),
            Action::None
        );
        assert_eq!(panel.viewport.offset, 0);
        assert_eq!(
            panel.handle(&Event::Key(KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::NONE
            ))),
            Action::Copy
        );
        assert_eq!(
            panel.handle(&Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE
            ))),
            Action::Close
        );
    }
}
