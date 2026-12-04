//! Read-only scrollable `/plugin` overview panel for installed plugins and marketplaces.

use crossterm::event::{Event, KeyCode, KeyEventKind, MouseEventKind};
use pp_config::plugins::PluginRegistry;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};

fn gold() -> Color {
    super::themes::palette().menu_file_selected
}

fn muted() -> Color {
    super::themes::palette().muted
}

fn border() -> Color {
    super::themes::palette().panel_border
}

pub(super) struct Panel {
    lines: Vec<Line<'static>>,
    title: &'static str,
    scroll: usize,
    visible: usize,
    allows_input: bool,
}

impl Panel {
    pub fn list(registry: &PluginRegistry) -> Self {
        let mut lines = Vec::new();
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            " Installed Plugins:",
            Style::default().fg(gold()),
        )));
        if registry.entries().is_empty() {
            lines.push(Line::from(Span::styled(
                "   (none; use /plugin install <owner/repo|plugin@marketplace|path>)",
                Style::default().fg(muted()),
            )));
        } else {
            for plugin in registry.entries() {
                let (icon, color, state) = if plugin.enabled {
                    ("●", Color::Green, "enabled")
                } else {
                    ("◌", Color::Yellow, "disabled")
                };
                let version = plugin.version.as_deref().unwrap_or("-");
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("   {} ", pp_core::text::display_text(&plugin.name)),
                        Style::default().fg(gold()),
                    ),
                    Span::styled(format!("{icon} {state}"), Style::default().fg(color)),
                    Span::styled(format!(" ({version})"), Style::default().fg(muted())),
                ]));
                if let Some(desc) = &plugin.description {
                    lines.push(Line::from(Span::styled(
                        format!("     {}", pp_core::text::display_text(desc)),
                        Style::default().fg(muted()),
                    )));
                }
            }
        }
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            " Registered Marketplaces:",
            Style::default().fg(gold()),
        )));
        if registry.marketplaces().is_empty() {
            lines.push(Line::from(Span::styled(
                "   (none; use /plugin marketplace add <owner/repo|path>)",
                Style::default().fg(muted()),
            )));
        } else {
            for (name, record) in registry.marketplaces() {
                lines.push(Line::from(vec![
                    Span::styled(format!("   {name} "), Style::default().fg(gold())),
                    Span::styled(record.source.clone(), Style::default().fg(muted())),
                ]));
            }
        }
        for diagnostic in registry.diagnostics() {
            lines.push(Line::styled(
                format!(" {diagnostic}"),
                Style::default().fg(Color::Red),
            ));
        }
        Self {
            lines,
            title: " Installed Plugins ",
            scroll: 0,
            visible: 0,
            allows_input: true,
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
                    KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
                    KeyCode::Down => self.scroll = self.scroll.saturating_add(1),
                    KeyCode::PageUp => {
                        self.scroll = self.scroll.saturating_sub(self.visible.max(1))
                    }
                    KeyCode::PageDown => {
                        self.scroll = self.scroll.saturating_add(self.visible.max(1))
                    }
                    KeyCode::Home => self.scroll = 0,
                    KeyCode::End => self.scroll = self.lines.len(),
                    _ => {}
                }
            }
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => self.scroll = self.scroll.saturating_sub(3),
                MouseEventKind::ScrollDown => self.scroll = self.scroll.saturating_add(3),
                _ => {}
            },
            _ => {}
        }
        false
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        if area.width < 3 || area.height < 3 {
            return;
        }
        frame.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(self.title)
            .border_style(Style::default().fg(border()));
        let inner = block.inner(area);
        self.visible = inner.height as usize;
        let max_scroll = self.lines.len().saturating_sub(self.visible);
        if self.scroll > max_scroll {
            self.scroll = max_scroll;
        }
        let end = (self.scroll + self.visible).min(self.lines.len());
        let visible_lines = self.lines[self.scroll..end].to_vec();
        frame.render_widget(block, area);
        frame.render_widget(Paragraph::new(visible_lines), inner);
    }
}
