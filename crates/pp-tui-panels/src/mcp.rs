use crate::viewport::ScrollViewport;
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseEventKind};
use pp_mcp::View;
use pp_mcp::help;
use pp_tui_render::input::MOUSE_SCROLL_LINES;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

fn gold() -> Color {
    crate::themes::palette().menu_file_selected
}

fn muted() -> Color {
    crate::themes::palette().muted
}

fn border() -> Color {
    crate::themes::palette().panel_border
}

pub struct Panel {
    lines: Vec<Line<'static>>,
    title: &'static str,
    viewport: ScrollViewport,
    allows_input: bool,
}
impl Panel {
    pub fn list(view: &View) -> Self {
        let mut lines = Vec::new();
        let mut sources: Vec<String> = vec!["pp".into()];
        let mut plugin_sources: Vec<String> = view
            .entries
            .iter()
            .filter(|entry| entry.status != "disabled" && entry.source.starts_with("plugin:"))
            .map(|entry| entry.source.clone())
            .collect();
        plugin_sources.sort();
        plugin_sources.dedup();
        sources.extend(plugin_sources);
        sources.extend(["Claude Code".into(), "Codex".into(), "Disabled".into()]);
        for source in sources {
            let mut path = None;
            let mut entries: Vec<_> = view.entries.iter().collect();
            entries.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.name.cmp(&b.name)));
            for entry in entries {
                if (source == "Disabled") != (entry.status == "disabled") {
                    continue;
                }
                if source != "Disabled" && source != entry.source {
                    continue;
                }
                if path.is_none() || source != "Disabled" && path.as_ref() != Some(&entry.path) {
                    lines.push(Line::default());
                    lines.push(Line::from(vec![
                        Span::styled(format!(" {source}"), Style::default().fg(gold())),
                        Span::styled(
                            if source == "Disabled" {
                                " (configured servers):".into()
                            } else {
                                format!(" ({}):", entry.path.display())
                            },
                            Style::default().fg(muted()),
                        ),
                    ]));
                    path = Some(entry.path.clone());
                }
                let (icon, color) = match entry.status {
                    "connected" => ("●", Color::Green),
                    "disabled" => ("◌", Color::Yellow),
                    status if status.starts_with("failed") || status.starts_with("unsupported") => {
                        ("○", Color::Red)
                    }
                    _ => ("○", muted()),
                };
                let mut row_spans = vec![
                    Span::styled(
                        format!("   {} ", pp_core::text::display_text(&entry.name)),
                        Style::default().fg(gold()),
                    ),
                    Span::styled(
                        format!("{icon} {}", entry.status),
                        Style::default().fg(color),
                    ),
                ];
                if source == "Disabled" && entry.source.starts_with("plugin:") {
                    row_spans.push(Span::styled(
                        format!(" [{}]", pp_core::text::display_text(&entry.source)),
                        Style::default().fg(muted()),
                    ));
                }
                lines.push(Line::from(row_spans));
            }
        }
        if lines.is_empty() {
            lines.push(Line::from(
                " No MCP servers configured; edit ~/.pp/agent/mcp.json",
            ));
        }
        for diagnostic in &view.diagnostics {
            lines.push(Line::styled(
                diagnostic.clone(),
                Style::default().fg(Color::Red),
            ));
        }
        Self {
            lines,
            title: " Configured MCP Servers ",
            viewport: ScrollViewport::default(),
            allows_input: true,
        }
    }
    pub fn help() -> Self {
        Self {
            lines: help()
                .lines()
                .map(|line| Line::from(format!(" {line}")))
                .collect(),
            title: " MCP Server Management ",
            viewport: ScrollViewport::default(),
            allows_input: false,
        }
    }
    pub fn allows_input(&self) -> bool {
        self.allows_input
    }

    pub fn captures(&self, event: &Event) -> bool {
        !self.allows_input
            || match event {
                Event::Key(key) => {
                    matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat)
                        && key.modifiers.is_empty()
                        && matches!(key.code, KeyCode::Esc | KeyCode::PageUp | KeyCode::PageDown)
                }
                Event::Mouse(mouse) => matches!(
                    mouse.kind,
                    MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                ),
                _ => false,
            }
    }
    pub fn handle(&mut self, event: &Event) -> bool {
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                match key.code {
                    KeyCode::Esc => return true,
                    KeyCode::Up => self.viewport.scroll_up(1),
                    KeyCode::Down => self.viewport.scroll_down(1),
                    KeyCode::PageUp => self.viewport.scroll_page_up(),
                    KeyCode::PageDown => self.viewport.scroll_page_down(),
                    KeyCode::Home => self.viewport.offset = 0,
                    KeyCode::End => self.viewport.scroll_to_end(),
                    _ => {}
                }
            }
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => self.viewport.scroll_up(MOUSE_SCROLL_LINES),
                MouseEventKind::ScrollDown => self.viewport.scroll_down(MOUSE_SCROLL_LINES),
                _ => {}
            },
            _ => {}
        }
        self.viewport
            .set_bounds(self.lines.len(), self.viewport.visible);
        false
    }
    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border()))
            .title(Line::styled(self.title, Style::default().fg(gold())));
        let inner = crate::chrome::draw_panel_box(frame, area, block);
        self.viewport.set_bounds(
            self.lines.len(),
            usize::from(inner.height.saturating_sub(2)),
        );
        let body = Rect::new(inner.x, inner.y, inner.width, self.viewport.visible as u16);
        frame.render_widget(
            Paragraph::new(
                self.lines
                    .iter()
                    .skip(self.viewport.offset)
                    .take(self.viewport.visible)
                    .cloned()
                    .collect::<Vec<_>>(),
            ),
            body,
        );
        if inner.height > 0 {
            let footer_area = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);
            let hints: &[&str] = if self.allows_input {
                &[
                    " `Esc` to close · `PgUp/PgDn` or wheel to scroll",
                    "`Esc` close · `PgUp/PgDn` scroll",
                ]
            } else {
                &[
                    " `Esc` to close · `↑↓` / `PgUp/PgDn` scroll",
                    "`Esc` close · `↑↓/Pg` scroll",
                ]
            };
            frame.render_widget(
                pp_tui_render::key_hint::fit_best(hints, footer_area.width),
                footer_area,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mcp_panel_groups_status_colors_scrolls_and_closes() {
        let view = View {
            entries: (0..24)
                .map(|i| pp_mcp::EntryView {
                    name: format!("server{i:02}"),
                    source: "Claude Code".into(),
                    path: "/fixture/.claude.json".into(),
                    status: if i == 23 { "disabled" } else { "connected" },
                })
                .collect(),
            diagnostics: vec![],
        };
        let mut panel = Panel::list(&view);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 12)).unwrap();
        terminal
            .draw(|frame| panel.draw(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert!(buffer.content.iter().any(|c| c.fg == border()));
        assert!(buffer.content.iter().any(|c| c.fg == Color::Green));
        let page_down = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::PageDown,
            crossterm::event::KeyModifiers::NONE,
        ));
        assert!(panel.captures(&page_down));
        for _ in 0..3 {
            assert!(!panel.handle(&page_down));
        }
        assert!(panel.viewport.offset > 0);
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
        assert!(text.contains("Disabled"));
        assert!(text.contains("disabled"));
        assert!(panel.handle(&Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE
        ))));
    }
}
