use crate::viewport::ScrollViewport;
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use pp_mcp::View;
use pp_mcp::help;
use pp_tui_render::input::MOUSE_SCROLL_LINES;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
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

fn ok_color() -> Color {
    crate::themes::palette().added
}

fn warn_color() -> Color {
    crate::themes::palette().plan_mode
}

fn err_color() -> Color {
    crate::themes::palette().removed
}

pub enum Action {
    None,
    Close,
    Toggle { name: String, enabled: bool },
    Reconnect { name: String },
    Reload,
}

#[derive(Clone)]
struct ServerRow {
    name: String,
    source: String,
    path: String,
    status: String,
    enabled: bool,
}

pub struct Panel {
    servers: Vec<ServerRow>,
    diagnostics: Vec<String>,
    selected: usize,
    searching: bool,
    query: String,
    help_lines: Vec<Line<'static>>,
    title: &'static str,
    viewport: ScrollViewport,
    allows_input: bool,
}

impl Panel {
    pub fn list(view: &View) -> Self {
        let mut servers: Vec<ServerRow> = view
            .entries
            .iter()
            .map(|entry| ServerRow {
                name: entry.name.clone(),
                source: entry.source.clone(),
                path: entry.path.display().to_string(),
                status: entry.status.to_string(),
                enabled: entry.status != "disabled",
            })
            .collect();
        servers.sort_by(|a, b| {
            let group_rank = |s: &ServerRow| {
                if !s.enabled {
                    3
                } else if s.source == "pp" {
                    0
                } else if s.source.starts_with("plugin:") {
                    1
                } else {
                    2
                }
            };
            group_rank(a)
                .cmp(&group_rank(b))
                .then_with(|| a.source.cmp(&b.source))
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.name.cmp(&b.name))
        });
        Self {
            servers,
            diagnostics: view.diagnostics.clone(),
            selected: 0,
            searching: false,
            query: String::new(),
            help_lines: Vec::new(),
            title: " Configured MCP Servers ",
            viewport: ScrollViewport::default(),
            allows_input: true,
        }
    }

    pub fn update_view(&mut self, view: &View) {
        let prev_name = self.selected_server().map(|s| s.name.clone());
        let updated = Self::list(view);
        self.servers = updated.servers;
        self.diagnostics = updated.diagnostics;
        if let Some(name) = prev_name
            && let Some(pos) = self
                .filtered_indices()
                .into_iter()
                .position(|idx| self.servers[idx].name == name)
        {
            self.selected = pos;
        } else {
            self.selected = self
                .selected
                .min(self.filtered_indices().len().saturating_sub(1));
        }
    }

    pub fn help() -> Self {
        Self {
            servers: Vec::new(),
            diagnostics: Vec::new(),
            selected: 0,
            searching: false,
            query: String::new(),
            help_lines: help()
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

    fn filtered_indices(&self) -> Vec<usize> {
        if self.query.is_empty() {
            return (0..self.servers.len()).collect();
        }
        let needle = self.query.to_ascii_lowercase();
        self.servers
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.name.to_ascii_lowercase().contains(&needle)
                    || s.source.to_ascii_lowercase().contains(&needle)
                    || s.status.to_ascii_lowercase().contains(&needle)
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn selected_server(&self) -> Option<&ServerRow> {
        let indices = self.filtered_indices();
        indices
            .get(self.selected)
            .and_then(|&idx| self.servers.get(idx))
    }

    pub fn captures(&self, event: &Event) -> bool {
        if !self.allows_input {
            return true;
        }
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                if self.searching {
                    return true;
                }
                if key.modifiers == KeyModifiers::CONTROL
                    && key.code == KeyCode::Char('f')
                    && key.kind == KeyEventKind::Press
                {
                    return true;
                }
                if key.modifiers.is_empty() {
                    matches!(
                        key.code,
                        KeyCode::Esc
                            | KeyCode::Up
                            | KeyCode::Down
                            | KeyCode::Home
                            | KeyCode::End
                            | KeyCode::PageUp
                            | KeyCode::PageDown
                            | KeyCode::Char('j' | 'k' | ' ' | 'c' | 'r' | '/')
                    )
                } else {
                    false
                }
            }
            Event::Paste(_) => self.searching,
            Event::Mouse(mouse) => matches!(
                mouse.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            ),
            _ => false,
        }
    }

    pub fn handle(&mut self, event: &Event) -> Action {
        if !self.allows_input {
            match event {
                Event::Key(key)
                    if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
                {
                    match key.code {
                        KeyCode::Esc => return Action::Close,
                        KeyCode::Up | KeyCode::Char('k') => self.viewport.scroll_up(1),
                        KeyCode::Down | KeyCode::Char('j') => self.viewport.scroll_down(1),
                        KeyCode::PageUp => self.viewport.scroll_page_up(),
                        KeyCode::PageDown => self.viewport.scroll_page_down(),
                        KeyCode::Home => self.viewport.offset = 0,
                        KeyCode::End => self.viewport.scroll_to_end(),
                        _ => {}
                    }
                }
                Event::Paste(text) if self.searching => {
                    crate::filter::push_sanitized_paste(&mut self.query, text);
                    self.selected = 0;
                }
                Event::Mouse(mouse) => match mouse.kind {
                    MouseEventKind::ScrollUp => self.viewport.scroll_up(MOUSE_SCROLL_LINES),
                    MouseEventKind::ScrollDown => self.viewport.scroll_down(MOUSE_SCROLL_LINES),
                    _ => {}
                },
                _ => {}
            }
            self.viewport
                .set_bounds(self.help_lines.len(), self.viewport.visible);
            return Action::None;
        }

        let filtered_len = self.filtered_indices().len();
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                if self.searching {
                    let control = key.modifiers.contains(KeyModifiers::CONTROL);
                    match key.code {
                        KeyCode::Esc => {
                            self.searching = false;
                            if !self.query.is_empty() {
                                self.query.clear();
                                self.selected = 0;
                            }
                        }
                        KeyCode::Enter => {
                            self.searching = false;
                        }
                        KeyCode::Char('w') if control => {
                            if crate::filter::pop_word(&mut self.query) {
                                self.selected = 0;
                            }
                        }
                        KeyCode::Backspace if key.modifiers.contains(KeyModifiers::ALT) => {
                            if crate::filter::pop_word(&mut self.query) {
                                self.selected = 0;
                            }
                        }
                        KeyCode::Backspace => {
                            crate::filter::pop_grapheme(&mut self.query);
                            self.selected = 0;
                        }
                        KeyCode::Char('u') if control => {
                            self.query.clear();
                            self.selected = 0;
                        }
                        KeyCode::Char(c)
                            if !control && !key.modifiers.contains(KeyModifiers::ALT) =>
                        {
                            self.query.push(c);
                            self.selected = 0;
                        }
                        _ => {}
                    }
                    return Action::None;
                }
                match key.code {
                    KeyCode::Esc => {
                        if !self.query.is_empty() {
                            self.query.clear();
                            self.selected = 0;
                            return Action::None;
                        }
                        return Action::Close;
                    }
                    KeyCode::Char('f')
                        if key.modifiers == KeyModifiers::CONTROL
                            && key.kind == KeyEventKind::Press =>
                    {
                        self.searching = true;
                    }
                    KeyCode::Char('/') if key.kind == KeyEventKind::Press => {
                        self.searching = true;
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.selected = self.selected.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        self.selected = (self.selected + 1).min(filtered_len.saturating_sub(1));
                    }
                    KeyCode::Home => self.selected = 0,
                    KeyCode::End => self.selected = filtered_len.saturating_sub(1),
                    KeyCode::PageUp => {
                        self.selected = self.selected.saturating_sub(self.viewport.visible.max(1));
                    }
                    KeyCode::PageDown => {
                        self.selected = (self.selected + self.viewport.visible.max(1))
                            .min(filtered_len.saturating_sub(1));
                    }
                    KeyCode::Char(' ') if key.kind == KeyEventKind::Press => {
                        if let Some(server) = self.selected_server() {
                            return Action::Toggle {
                                name: server.name.clone(),
                                enabled: !server.enabled,
                            };
                        }
                    }
                    KeyCode::Char('c') if key.kind == KeyEventKind::Press => {
                        if let Some(server) = self.selected_server() {
                            return Action::Reconnect {
                                name: server.name.clone(),
                            };
                        }
                    }
                    KeyCode::Char('r') if key.kind == KeyEventKind::Press => {
                        return Action::Reload;
                    }
                    _ => {}
                }
            }
            Event::Paste(text) if self.searching => {
                crate::filter::push_sanitized_paste(&mut self.query, text);
                self.selected = 0;
            }
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => self.selected = self.selected.saturating_sub(1),
                MouseEventKind::ScrollDown => {
                    self.selected = (self.selected + 1).min(filtered_len.saturating_sub(1));
                }
                _ => {}
            },
            _ => {}
        }
        Action::None
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border()))
            .title(Line::styled(self.title, Style::default().fg(gold())));
        let inner = crate::chrome::draw_panel_box(frame, area, block);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        if !self.allows_input {
            let body_height = usize::from(inner.height.saturating_sub(2));
            self.viewport.set_bounds(self.help_lines.len(), body_height);
            let body = Rect::new(inner.x, inner.y, inner.width, self.viewport.visible as u16);
            frame.render_widget(
                Paragraph::new(
                    self.help_lines
                        .iter()
                        .skip(self.viewport.offset)
                        .take(self.viewport.visible)
                        .cloned()
                        .collect::<Vec<_>>(),
                )
                .wrap(Wrap { trim: false }),
                body,
            );
            let footer_area = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);
            frame.render_widget(
                pp_tui_render::key_hint::fit_best(
                    &[
                        "`↑/↓/j/k` or `PgUp/PgDn` scroll · `Esc` close",
                        "`Esc` close",
                    ],
                    footer_area.width,
                ),
                footer_area,
            );
            return;
        }

        let filtered = self.filtered_indices();
        self.selected = self.selected.min(filtered.len().saturating_sub(1));
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut selected_line = 0usize;
        if self.servers.is_empty() {
            lines.push(Line::styled(
                " No MCP servers configured; edit ~/.pp/agent/mcp.json",
                Style::default().fg(muted()),
            ));
        } else if filtered.is_empty() {
            lines.push(Line::styled(
                format!(" No MCP servers match \"{}\"", self.query),
                Style::default().fg(muted()),
            ));
        } else {
            let caret = if crate::themes::is_ascii() {
                ">"
            } else {
                "❯"
            };
            let mut last_group: Option<(String, String)> = None;
            for (pos, &idx) in filtered.iter().enumerate() {
                let entry = &self.servers[idx];
                let group_label = if entry.enabled {
                    entry.source.clone()
                } else {
                    "Disabled".to_owned()
                };
                let key = (group_label.clone(), entry.path.clone());
                if last_group.as_ref() != Some(&key) {
                    if !lines.is_empty() {
                        lines.push(Line::default());
                    }
                    let path_note = if !entry.enabled {
                        " (configured servers):".to_owned()
                    } else {
                        format!(" ({}):", entry.path)
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!(" {group_label}"), Style::default().fg(gold())),
                        Span::styled(path_note, Style::default().fg(muted())),
                    ]));
                    last_group = Some(key);
                }
                if pos == self.selected {
                    selected_line = lines.len();
                }
                let (icon, color) = match entry.status.as_str() {
                    "connected" => ("●", ok_color()),
                    "disabled" => ("◌", warn_color()),
                    status if status.starts_with("failed") || status.starts_with("unsupported") => {
                        ("○", err_color())
                    }
                    _ => ("○", muted()),
                };
                let is_sel = pos == self.selected;
                let mut row_spans = vec![
                    Span::styled(
                        format!(" {} ", if is_sel { caret } else { " " }),
                        Style::default().fg(gold()),
                    ),
                    Span::styled(
                        format!("{} ", pp_core::text::display_text(&entry.name)),
                        Style::default().fg(gold()).add_modifier(if is_sel {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                    ),
                    Span::styled(
                        format!("{icon} {}", pp_core::text::display_text(&entry.status)),
                        Style::default().fg(color),
                    ),
                ];
                if !entry.enabled && entry.source.starts_with("plugin:") {
                    row_spans.push(Span::styled(
                        format!(" [{}]", pp_core::text::display_text(&entry.source)),
                        Style::default().fg(muted()),
                    ));
                }
                lines.push(Line::from(row_spans));
            }
        }
        for diagnostic in &self.diagnostics {
            lines.push(Line::styled(
                format!(" {}", pp_core::text::display_text(diagnostic)),
                Style::default().fg(err_color()),
            ));
        }

        let body_height = usize::from(inner.height.saturating_sub(2));
        self.viewport.set_bounds(lines.len(), body_height);
        if body_height > 0 {
            if selected_line < self.viewport.offset {
                self.viewport.offset = selected_line;
            } else if selected_line >= self.viewport.offset + body_height {
                self.viewport.offset = selected_line + 1 - body_height;
            }
            self.viewport.clamp();
        }
        let body = Rect::new(inner.x, inner.y, inner.width, body_height as u16);
        frame.render_widget(
            Paragraph::new(
                lines
                    .into_iter()
                    .skip(self.viewport.offset)
                    .take(body_height)
                    .collect::<Vec<_>>(),
            )
            .wrap(Wrap { trim: false }),
            body,
        );
        let footer_area = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);
        let footer = if self.searching {
            Line::styled(
                format!(" /{}  (Enter keep · Esc clear)", self.query),
                Style::default().fg(gold()),
            )
        } else {
            pp_tui_render::key_hint::fit_best(
                &[
                    "`↑/↓/j/k` move · `Space` toggle · `c` reconnect · `r` reload · `/` filter · `Esc` close",
                    "`Space` toggle · `c` reconnect · `r` reload · `/` filter · `Esc` close",
                    "`Space` toggle · `Esc` close",
                ],
                footer_area.width,
            )
        };
        frame.render_widget(footer, footer_area);
    }
}
