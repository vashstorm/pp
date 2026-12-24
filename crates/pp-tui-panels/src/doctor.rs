//! Interactive read-only overlay panel for `/doctor` environment diagnostics.
//! Pure UI state machine: probes run on a background OS thread owned by `pp-tui`.

use crate::render_cache::{LayoutKey, RenderCache};
use crate::viewport::ScrollViewport;
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use pp_runtime::doctor::{CheckStatus, Report};
use pp_tui_render::{input::MOUSE_SCROLL_LINES, key_hint};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Close,
    Refresh,
    Copy,
}

pub struct Panel {
    report: Option<Report>,
    viewport: ScrollViewport,
    wrapped: RenderCache<LayoutKey, Vec<Line<'static>>>,
    version: u64,
    cached_version: u64,
}

impl Default for Panel {
    fn default() -> Self {
        Self::loading()
    }
}

impl Panel {
    pub fn loading() -> Self {
        Self {
            report: None,
            viewport: ScrollViewport::default(),
            wrapped: RenderCache::default(),
            version: 0,
            cached_version: u64::MAX,
        }
    }

    pub fn set_loading(&mut self) {
        self.report = None;
        self.viewport.offset = 0;
        self.version = self.version.wrapping_add(1);
    }

    pub fn set_report(&mut self, report: Report) {
        self.report = Some(report);
        self.viewport.offset = 0;
        self.version = self.version.wrapping_add(1);
    }

    pub fn report(&self) -> Option<&Report> {
        self.report.as_ref()
    }

    pub fn handle(&mut self, event: &Event) -> Action {
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                if !key.modifiers.is_empty() && key.modifiers != KeyModifiers::SHIFT {
                    return Action::None;
                }
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => return Action::Close,
                    KeyCode::Char('r') if key.kind == KeyEventKind::Press => {
                        return Action::Refresh;
                    }
                    KeyCode::Char('c')
                        if key.kind == KeyEventKind::Press && self.report.is_some() =>
                    {
                        return Action::Copy;
                    }
                    KeyCode::Up | KeyCode::Char('k') => self.viewport.scroll_up(1),
                    KeyCode::Down | KeyCode::Char('j') => self.viewport.scroll_down(1),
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
        self.viewport.clamp();
        Action::None
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        if area.is_empty() {
            return;
        }
        let p = crate::themes::palette();
        frame.render_widget(Clear, area);
        if area.width < 6 || area.height < 3 {
            frame.render_widget(
                Block::default().style(Style::default().bg(p.panel_bg).fg(p.text)),
                area,
            );
            frame.render_widget(Line::styled("Doctor", Style::default().fg(p.accent)), area);
            return;
        }
        let outer = Block::default()
            .borders(Borders::ALL)
            .style(Style::default().bg(p.panel_bg).fg(p.text))
            .border_style(Style::default().fg(p.panel_border))
            .title(Line::styled(
                " Doctor · Environment & Config Diagnostics ",
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
            ));
        let box_inner = outer.inner(area);
        frame.render_widget(outer, area);
        if box_inner.width == 0 || box_inner.height == 0 {
            return;
        }
        let inner = if box_inner.width >= 16 {
            Rect::new(
                box_inner.x + 1,
                box_inner.y,
                box_inner.width - 2,
                box_inner.height,
            )
        } else {
            box_inner
        };

        let (body, footer) = if inner.height >= 4 {
            let sections = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Min(1),
                    Constraint::Length(1),
                ])
                .split(inner);
            let header = self.summary_line(p, usize::from(sections[0].width));
            frame.render_widget(header, sections[0]);
            crate::chrome::draw_border_rule(frame, sections[1], p.panel_border);
            (sections[2], Some(sections[3]))
        } else if inner.height >= 2 {
            let sections = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(1), Constraint::Length(1)])
                .split(inner);
            (sections[0], Some(sections[1]))
        } else {
            (inner, None)
        };

        if let Some(report) = &self.report {
            if self.cached_version != self.version {
                self.wrapped.clear();
                self.cached_version = self.version;
            }
            let ascii = crate::themes::is_ascii();
            let all_lines = self
                .wrapped
                .get_or_insert_with(LayoutKey::current(body.width), || {
                    render_report_lines(report, body.width, ascii, p)
                });
            self.viewport
                .set_bounds(all_lines.len(), usize::from(body.height));
            let shown: Vec<Line<'static>> = all_lines
                .iter()
                .skip(self.viewport.offset)
                .take(self.viewport.visible)
                .cloned()
                .collect();
            frame.render_widget(Paragraph::new(shown), body);
        } else {
            self.viewport.set_bounds(1, usize::from(body.height));
            frame.render_widget(
                Paragraph::new("Running environment diagnostics…")
                    .style(Style::default().fg(p.muted)),
                body,
            );
        }

        if let Some(footer_area) = footer {
            let width = usize::from(footer_area.width);
            let position = (self.viewport.total > self.viewport.visible
                && self.viewport.visible > 0)
                .then(|| {
                    let start = self.viewport.offset + 1;
                    let end =
                        (self.viewport.offset + self.viewport.visible).min(self.viewport.total);
                    format!("{start}-{end}/{}", self.viewport.total)
                });
            let pos_width = position.as_ref().map_or(0, |t| t.chars().count());
            let show_pos = pos_width > 0 && width >= pos_width + 12;
            let hint_budget = if show_pos {
                width.saturating_sub(pos_width + 2)
            } else {
                width
            };
            let hints: &[&str] = if self.report.is_some() {
                &[
                    "`↑/↓` or `j/k` scroll · `r` refresh · `c` copy · `Esc` close",
                    "`r` refresh · `c` copy · `Esc` close",
                    "`Esc` close",
                ]
            } else {
                &["`r` refresh · `Esc` close", "`Esc` close"]
            };
            frame.render_widget(
                key_hint::fit_best(hints, hint_budget as u16),
                Rect::new(footer_area.x, footer_area.y, hint_budget as u16, 1),
            );
            if show_pos && let Some(pos) = position {
                let pos_u16 = pos_width as u16;
                frame.render_widget(
                    Line::styled(pos, Style::default().fg(p.muted)),
                    Rect::new(footer_area.right() - pos_u16, footer_area.y, pos_u16, 1),
                );
            }
        }
    }

    fn summary_line(&self, p: &crate::themes::Palette, width: usize) -> Line<'static> {
        let Some(report) = &self.report else {
            return Line::styled("Probing local environment…", Style::default().fg(p.muted));
        };
        let (ok, warn, err) = report.counts();
        let mut spans = vec![
            Span::styled(
                format!("{ok} ok"),
                Style::default().fg(p.added).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" · ", Style::default().fg(p.muted)),
            Span::styled(
                format!("{warn} warning{}", if warn == 1 { "" } else { "s" }),
                Style::default()
                    .fg(if warn > 0 { p.plan_mode } else { p.muted })
                    .add_modifier(if warn > 0 {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            Span::styled(" · ", Style::default().fg(p.muted)),
            Span::styled(
                format!("{err} error{}", if err == 1 { "" } else { "s" }),
                Style::default()
                    .fg(if err > 0 { p.removed } else { p.muted })
                    .add_modifier(if err > 0 {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
        ];
        let used: usize = spans.iter().map(Span::width).sum();
        if width > used + 6 {
            let cwd_budget = width.saturating_sub(used + 3);
            let cwd = pp_tui_render::text::clip(&report.cwd, cwd_budget, true);
            spans.push(Span::styled(" · ", Style::default().fg(p.muted)));
            spans.push(Span::styled(cwd, Style::default().fg(p.muted)));
        }
        Line::from(spans)
    }
}

fn render_report_lines(
    report: &Report,
    width: u16,
    ascii: bool,
    p: &crate::themes::Palette,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let rule_width = usize::from(width);
    let arrow = if ascii { "->" } else { "↳" };
    for section in &report.sections {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.push(Line::styled(
            section.title.clone(),
            Style::default()
                .fg(p.welcome_first)
                .add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::styled(
            "─".repeat(rule_width),
            Style::default().fg(p.welcome_separator),
        ));
        for item in &section.items {
            let (marker, color) = match (item.status, ascii) {
                (CheckStatus::Ok, false) => ("✓", p.added),
                (CheckStatus::Ok, true) => ("OK", p.added),
                (CheckStatus::Warn, false) => ("!", p.plan_mode),
                (CheckStatus::Warn, true) => ("WARN", p.plan_mode),
                (CheckStatus::Error, false) => ("✗", p.removed),
                (CheckStatus::Error, true) => ("ERR", p.removed),
                (CheckStatus::Info, false) => ("·", p.muted),
                (CheckStatus::Info, true) => ("INFO", p.muted),
            };
            let row = Line::from(vec![
                Span::styled(format!("  {marker} "), Style::default().fg(color)),
                Span::styled(
                    format!("{}: ", item.name),
                    Style::default().fg(p.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(item.summary.clone(), Style::default().fg(p.text)),
            ]);
            lines.extend(pp_tui_render::transcript::wrap_block(row, width, "    "));
            if let Some(hint) = &item.hint {
                let hint_line = Line::from(vec![
                    Span::styled(format!("      {arrow} "), Style::default().fg(color)),
                    Span::styled(hint.clone(), Style::default().fg(p.muted)),
                ]);
                lines.extend(pp_tui_render::transcript::wrap_block(
                    hint_line, width, "        ",
                ));
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use pp_runtime::doctor::{CheckItem, Section};

    fn sample_report() -> Report {
        Report {
            cwd: "/tmp/project".into(),
            config_dir: Some("/tmp/.pp/agent".into()),
            sections: vec![Section {
                title: "Configuration & Storage".into(),
                items: vec![
                    CheckItem {
                        name: "settings.yml".into(),
                        status: CheckStatus::Ok,
                        summary: "Valid".into(),
                        hint: None,
                    },
                    CheckItem {
                        name: "Models".into(),
                        status: CheckStatus::Warn,
                        summary: "No models configured yet.".into(),
                        hint: Some("Run `/login` in TUI.".into()),
                    },
                ],
            }],
        }
    }

    #[test]
    fn doctor_panel_renders_loading_report_actions_and_tiny_sizes() {
        let mut panel = Panel::loading();
        let render = |panel: &mut Panel, width: u16, height: u16| {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| panel.draw(frame, frame.area()))
                .unwrap();
            let buf = terminal.backend().buffer();
            (0..height)
                .map(|y| (0..width).map(|x| buf[(x, y)].symbol()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        };

        assert!(render(&mut panel, 80, 16).contains("Running environment diagnostics"));
        assert_eq!(
            panel.handle(&Event::Key(crossterm::event::KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::NONE
            ))),
            Action::None
        );

        panel.set_report(sample_report());
        let text = render(&mut panel, 80, 16);
        assert!(text.contains("1 ok"), "{text}");
        assert!(text.contains("1 warning"), "{text}");
        assert!(text.contains("Configuration & Storage"), "{text}");
        assert!(text.contains("Run `/login` in TUI."), "{text}");

        assert_eq!(
            panel.handle(&Event::Key(crossterm::event::KeyEvent::new(
                KeyCode::Char('r'),
                KeyModifiers::NONE
            ))),
            Action::Refresh
        );
        assert_eq!(
            panel.handle(&Event::Key(crossterm::event::KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::NONE
            ))),
            Action::Copy
        );
        assert_eq!(
            panel.handle(&Event::Key(crossterm::event::KeyEvent::new(
                KeyCode::Esc,
                KeyModifiers::NONE
            ))),
            Action::Close
        );

        for (w, h) in [(0, 0), (4, 2), (10, 4), (40, 8)] {
            let _ = render(&mut panel, w, h);
        }
    }
}
