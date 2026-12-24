use crate::render_cache::{LayoutKey, RenderCache};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use pp_cli::{
    commands::{
        BASH_DISPLAY_INTRO, BASH_DISPLAY_ROWS, BASH_DISPLAY_TITLE, CommandCategory, FileCommands,
        HELP_USAGE_COLUMN, SHELL_COMMAND_DESCRIPTION, SHELL_COMMAND_USAGE, category_specs,
    },
    shortcuts::platform_text,
    tips,
};
use pp_tui_render::{input::MOUSE_SCROLL_LINES, statusline::accent};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};

pub enum Action {
    Ignored,
    Consumed,
    Scrolled,
    Close,
}

pub struct Panel {
    content: Content,
    viewport: crate::viewport::ScrollViewport,
    wrapped: RenderCache<LayoutKey, Vec<Line<'static>>>,
    searching: bool,
    query: String,
}

enum Content {
    Help(HelpBlock),
    Tips,
}

impl Content {
    fn title(&self) -> &'static str {
        match self {
            Self::Help(_) => "Help",
            Self::Tips => "Tips",
        }
    }

    fn subtitle(&self) -> &'static str {
        match self {
            Self::Help(_) => "Commands, keybindings & safety notes · /tips for a quick reference",
            Self::Tips => "Commands & shortcuts · /help for full usage",
        }
    }
}

impl Panel {
    pub fn help(files: &FileCommands) -> Self {
        Self::new(Content::Help(HelpBlock::new(files)))
    }

    pub fn tips() -> Self {
        Self::new(Content::Tips)
    }

    fn new(content: Content) -> Self {
        Self {
            content,
            viewport: crate::viewport::ScrollViewport::default(),
            wrapped: RenderCache::default(),
            searching: false,
            query: String::new(),
        }
    }

    pub fn handle(&mut self, event: &Event) -> Action {
        let before = self.viewport.offset;
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                if self.searching {
                    let control = key.modifiers.contains(KeyModifiers::CONTROL);
                    match key.code {
                        KeyCode::Esc => {
                            self.searching = false;
                            if !self.query.is_empty() {
                                self.query.clear();
                                self.viewport.offset = 0;
                                return Action::Scrolled;
                            }
                            return Action::Consumed;
                        }
                        KeyCode::Enter => {
                            self.searching = false;
                            return Action::Consumed;
                        }
                        KeyCode::Char('w') if control => {
                            if crate::filter::pop_word(&mut self.query) {
                                self.viewport.offset = 0;
                                return Action::Scrolled;
                            }
                            return Action::Consumed;
                        }
                        KeyCode::Backspace if key.modifiers.contains(KeyModifiers::ALT) => {
                            if crate::filter::pop_word(&mut self.query) {
                                self.viewport.offset = 0;
                                return Action::Scrolled;
                            }
                            return Action::Consumed;
                        }
                        KeyCode::Backspace => {
                            crate::filter::pop_grapheme(&mut self.query);
                            self.viewport.offset = 0;
                            return Action::Scrolled;
                        }
                        KeyCode::Char('u') if control => {
                            self.query.clear();
                            self.viewport.offset = 0;
                            return Action::Scrolled;
                        }
                        KeyCode::Char(c)
                            if !control && !key.modifiers.contains(KeyModifiers::ALT) =>
                        {
                            self.query.push(c);
                            self.viewport.offset = 0;
                            return Action::Scrolled;
                        }
                        KeyCode::Up => self.viewport.scroll_up(1),
                        KeyCode::Down => self.viewport.scroll_down(1),
                        KeyCode::PageUp => self.viewport.scroll_page_up(),
                        KeyCode::PageDown => self.viewport.scroll_page_down(),
                        _ => return Action::Consumed,
                    }
                } else if key.modifiers == KeyModifiers::CONTROL
                    && key.code == KeyCode::Char('f')
                    && key.kind == KeyEventKind::Press
                {
                    self.searching = true;
                    return Action::Consumed;
                } else if key.modifiers == KeyModifiers::NONE {
                    match key.code {
                        KeyCode::Esc => {
                            if !self.query.is_empty() {
                                self.query.clear();
                                self.viewport.offset = 0;
                                return Action::Scrolled;
                            }
                            return Action::Close;
                        }
                        KeyCode::F(1) if key.kind == KeyEventKind::Press => return Action::Close,
                        KeyCode::Up => self.viewport.scroll_up(1),
                        KeyCode::Down => self.viewport.scroll_down(1),
                        KeyCode::Home => self.viewport.offset = 0,
                        KeyCode::End => self.viewport.scroll_to_end(),
                        KeyCode::PageUp => self.viewport.scroll_page_up(),
                        KeyCode::PageDown => self.viewport.scroll_page_down(),
                        _ => return Action::Ignored,
                    }
                } else {
                    return Action::Ignored;
                }
            }
            Event::Paste(text) if self.searching => {
                crate::filter::push_sanitized_paste(&mut self.query, text);
                self.viewport.offset = 0;
                return Action::Scrolled;
            }
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => self.viewport.scroll_up(MOUSE_SCROLL_LINES),
                MouseEventKind::ScrollDown => self.viewport.scroll_down(MOUSE_SCROLL_LINES),
                _ => return Action::Ignored,
            },
            _ => return Action::Ignored,
        }
        self.viewport.clamp();
        if self.viewport.offset == before {
            Action::Consumed
        } else {
            Action::Scrolled
        }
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
            frame.render_widget(
                Line::styled(self.content.title(), Style::default().fg(p.accent)),
                area,
            );
            return;
        }
        let outer = Block::default()
            .borders(Borders::ALL)
            .style(Style::default().bg(p.panel_bg).fg(p.text))
            .border_style(Style::default().fg(p.panel_border))
            .title(Line::styled(
                format!(" {} ", self.content.title()),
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
            let subtitle = truncate_chars(self.content.subtitle(), usize::from(sections[0].width));
            frame.render_widget(
                Line::styled(subtitle, Style::default().fg(p.muted)),
                sections[0],
            );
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

        let all_lines = self
            .wrapped
            .get_or_insert_with(LayoutKey::current(body.width), || {
                body_lines(body.width, &self.content)
                    .into_iter()
                    .flat_map(|line| pp_tui_render::transcript::wrap_block(line, body.width, ""))
                    .collect()
            });
        let filtered: Vec<&Line<'static>> = if self.query.is_empty() {
            all_lines.iter().collect()
        } else {
            let needle = self.query.to_ascii_lowercase();
            all_lines
                .iter()
                .filter(|line| line.to_string().to_ascii_lowercase().contains(&needle))
                .collect()
        };
        self.viewport
            .set_bounds(filtered.len(), usize::from(body.height));

        let shown: Vec<Line<'static>> = if filtered.is_empty() && !self.query.is_empty() {
            vec![Line::styled(
                format!("No help lines match \"{}\"", self.query),
                Style::default().fg(p.muted),
            )]
        } else {
            filtered
                .into_iter()
                .skip(self.viewport.offset)
                .take(self.viewport.visible)
                .cloned()
                .collect()
        };
        frame.render_widget(Paragraph::new(shown), body);

        if let Some(footer_area) = footer {
            self.draw_footer(frame, footer_area, p);
        }
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect, p: &crate::themes::Palette) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let width = usize::from(area.width);
        let position = (self.viewport.total > self.viewport.visible && self.viewport.visible > 0)
            .then(|| {
                let start = self.viewport.offset + 1;
                let end = (self.viewport.offset + self.viewport.visible).min(self.viewport.total);
                format!("{start}-{end}/{}", self.viewport.total)
            });
        let pos_width = position.as_ref().map_or(0, |text| text.chars().count());
        let show_position = pos_width > 0 && width >= pos_width + 12;
        let hint_budget = if show_position {
            width.saturating_sub(pos_width + 2)
        } else {
            width
        };
        let hint = if self.searching {
            let label = format!(
                " /{}  ({} lines · Enter keep · Esc clear) ",
                self.query, self.viewport.total
            );
            Line::styled(label, Style::default().fg(p.accent))
        } else if !self.query.is_empty() {
            pp_tui_render::key_hint::fit_best(
                &[
                    "`Ctrl+F` search · `↑/↓` scroll · `Esc` clear filter",
                    "`Ctrl+F` search · `Esc` clear",
                ],
                hint_budget as u16,
            )
        } else {
            pp_tui_render::key_hint::fit_best(
                &[
                    "`↑/↓` or `PgUp/PgDn` scroll · `Ctrl+F` search · `Esc` close",
                    "`↑/↓` scroll · `Ctrl+F` search · `Esc` close",
                    "`Esc` close",
                ],
                hint_budget as u16,
            )
        };
        frame.render_widget(hint, Rect::new(area.x, area.y, hint_budget as u16, 1));
        if show_position && let Some(pos) = position {
            let pos_u16 = pos_width as u16;
            frame.render_widget(
                Line::styled(pos, Style::default().fg(p.muted)),
                Rect::new(area.right() - pos_u16, area.y, pos_u16, 1),
            );
        }
    }
}

struct HelpBlock {
    entries: Vec<(String, String)>,
    diagnostics: Vec<String>,
}

impl HelpBlock {
    fn new(files: &FileCommands) -> Self {
        Self {
            entries: files
                .entries
                .iter()
                .map(|file| {
                    let description = match &file.plugin_name {
                        Some(plugin) => format!("{} [plugin:{plugin}]", file.description),
                        None => file.description.clone(),
                    };
                    let usage = format!(
                        "{} {}",
                        file.name,
                        file.argument_hint.as_deref().unwrap_or("[arguments]")
                    );
                    (usage, description)
                })
                .collect(),
            diagnostics: files.diagnostics.clone(),
        }
    }
}

fn first() -> Color {
    crate::themes::palette().welcome_first
}

fn second() -> Color {
    crate::themes::palette().welcome_second
}

fn separator() -> Color {
    crate::themes::palette().welcome_separator
}

fn muted() -> Color {
    crate::themes::palette().welcome_muted
}

fn body_color() -> Color {
    crate::themes::palette().text
}

fn error_color() -> Color {
    crate::themes::palette().removed
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    pp_tui_render::text::clip(text, max_chars, true)
}

const KEYBINDING_GROUPS: &[(&str, &[(&str, &str)])] = &[
    (
        "Queue",
        &[
            ("Enter", "steer"),
            (platform_text("⌥ + Enter", "Alt + Enter"), "queue"),
            (platform_text("⌥ + Q", "Ctrl + Q"), "pending messages"),
            (platform_text("⌥ + R", "Ctrl + R"), "resume paused queue"),
        ],
    ),
    (
        "Models",
        &[
            (platform_text("⌥ + P", "Ctrl + P"), "choose model"),
            ("F2", "cycle thinking"),
            ("Shift + Tab", "cycle permissions"),
            ("Ctrl + F", "favorite model"),
            ("Ctrl + S", "save model default"),
            (platform_text("⌥ + S", "Ctrl + S"), "save effort default"),
        ],
    ),
    (
        "Panels",
        &[
            ("F1", "help"),
            ("Esc Esc", "session tree"),
            ("Ctrl + O", "tool output"),
            (platform_text("⌥ + A", "Alt + A"), "Agent Hub"),
            (platform_text("⌥ + T", "Ctrl + T"), "TODO"),
            (
                platform_text("⌥ + PgUp/PgDn", "Ctrl + PgUp/PgDn"),
                "scroll TODO",
            ),
        ],
    ),
    (
        "Editing",
        &[
            ("Shift + Enter / Ctrl + J", "newline"),
            ("Tab", "cycle or complete"),
            ("Space / Enter", "accept Tab selection"),
            ("@", "local resources"),
            ("Ctrl + V", "paste"),
            ("Ctrl + G", "external editor"),
            ("Ctrl + R", "search history"),
            ("Ctrl + U", "undo"),
            ("Ctrl + A / Ctrl + E", "line start/end"),
            ("Ctrl + K", "delete to end"),
            ("Ctrl + W", "delete word"),
            ("↑ / ↓", "move/history/menu"),
            ("Wheel / PgUp/PgDn", "scroll"),
            ("Esc", "cancel/dismiss"),
            ("Ctrl + C / Ctrl + D", "cancel/clear/quit"),
        ],
    ),
];

const SAFETY_NOTES: &[&str] = &[
    "write/edit only modify files inside the startup directory; bash uses the configured sandbox (--sandbox / tools.sandbox.mode).",
    "Foreground bash has an execution timeout; managed background tasks survive tool calls and stop at this user task's end or controlled exit.",
    "Ctrl + C progressively closes overlays, cancels active runs, clears drafts, or quits on double press (idle & empty). No shell/file side-effect rollback.",
];

fn push_section_header(
    lines: &mut Vec<Line<'static>>,
    title: &'static str,
    color: Color,
    width: u16,
) {
    if !lines.is_empty() {
        lines.push(Line::default());
    }
    lines.push(Line::styled(
        title,
        Style::default().fg(color).add_modifier(Modifier::BOLD),
    ));
    lines.push(Line::styled(
        "─".repeat(usize::from(width)),
        Style::default().fg(separator()),
    ));
}

fn usage_spans(usage: &str) -> Vec<Span<'static>> {
    let key_style = Style::default().fg(accent()).add_modifier(Modifier::BOLD);
    let arg_style = Style::default().fg(second());
    match usage.split_once(' ') {
        Some((name, args)) => vec![
            Span::styled(name.to_owned(), key_style),
            Span::styled(format!(" {args}"), arg_style),
        ],
        None => vec![Span::styled(usage.to_owned(), key_style)],
    }
}

fn description_spans(description: &str) -> Vec<Span<'static>> {
    let body_style = Style::default().fg(body_color());
    if let Some(prefix) = description.strip_suffix(" (TUI)") {
        vec![
            Span::styled(prefix.to_owned(), body_style),
            Span::styled(" (TUI)", Style::default().fg(muted())),
        ]
    } else {
        vec![Span::styled(description.to_owned(), body_style)]
    }
}

fn push_command_row(lines: &mut Vec<Line<'static>>, usage: &str, description: &str, width: u16) {
    push_reference_row(
        lines,
        usage_spans(usage),
        description_spans(description),
        width,
    );
}

fn push_reference_row(
    lines: &mut Vec<Line<'static>>,
    mut spans: Vec<Span<'static>>,
    description: Vec<Span<'static>>,
    width: u16,
) {
    let label_width = spans.iter().map(Span::width).sum::<usize>();
    let desc_width = description.iter().map(Span::width).sum::<usize>();
    if width >= 56 && label_width < HELP_USAGE_COLUMN {
        spans.push(Span::raw(" ".repeat(HELP_USAGE_COLUMN - label_width)));
        spans.extend(description);
        lines.push(Line::from(spans));
    } else if width < 56 || label_width + 3 + desc_width <= usize::from(width) {
        spans.push(Span::styled(" — ", Style::default().fg(separator())));
        spans.extend(description);
        lines.push(Line::from(spans));
    } else {
        lines.push(Line::from(spans));
        let mut indented = vec![Span::raw("    ")];
        indented.extend(description);
        lines.push(Line::from(indented));
    }
}

fn push_keybinding_group(
    lines: &mut Vec<Line<'static>>,
    group: &'static str,
    bindings: &'static [(&'static str, &'static str)],
    width: u16,
) {
    const LABEL_WIDTH: usize = 10;
    let label_style = Style::default().fg(first()).add_modifier(Modifier::BOLD);
    let desc_style = Style::default().fg(pp_tui_render::transcript_style::muted());
    let sep_style = Style::default().fg(separator());
    let budget = usize::from(width).max(LABEL_WIDTH + 16);

    let mut current = vec![Span::styled(format!("{group:<LABEL_WIDTH$}"), label_style)];
    let mut current_width = LABEL_WIDTH;
    let mut first_in_row = true;

    for &(key, action) in bindings {
        let item_width = key.chars().count() + 1 + action.chars().count();
        let sep_width = if first_in_row { 0 } else { 3 };
        if !first_in_row && width >= 48 && current_width + sep_width + item_width > budget {
            lines.push(Line::from(current));
            current = vec![Span::raw(" ".repeat(LABEL_WIDTH))];
            current_width = LABEL_WIDTH;
            first_in_row = true;
        }
        if !first_in_row {
            current.push(Span::styled(" · ", sep_style));
            current_width += 3;
        }
        current.push(pp_tui_render::key_hint::key(key));
        current.push(Span::styled(format!(" {action}"), desc_style));
        current_width += item_width;
        first_in_row = false;
    }
    lines.push(Line::from(current));
}

fn push_help_lines(lines: &mut Vec<Line<'static>>, width: u16, block: &HelpBlock) {
    for &category in CommandCategory::ALL {
        let specs = category_specs(category);
        if specs.is_empty() {
            continue;
        }
        push_section_header(lines, category.title(), first(), width);
        for spec in specs {
            push_command_row(lines, spec.usage, spec.description, width);
        }
        if category == CommandCategory::Workflow {
            push_command_row(lines, SHELL_COMMAND_USAGE, SHELL_COMMAND_DESCRIPTION, width);
        }
    }

    push_section_header(lines, BASH_DISPLAY_TITLE, first(), width);
    lines.push(Line::styled(
        BASH_DISPLAY_INTRO,
        Style::default().fg(muted()),
    ));
    for &(display, meaning) in BASH_DISPLAY_ROWS {
        let display = pp_cli::commands::bash_display_label(display, crate::themes::current_icons());
        push_command_row(lines, display, meaning, width);
    }

    if !block.entries.is_empty() {
        push_section_header(lines, "Custom Commands", first(), width);
        for (usage, description) in &block.entries {
            push_command_row(lines, usage, description, width);
        }
    }

    if !block.diagnostics.is_empty() {
        push_section_header(lines, "Command load issues:", error_color(), width);
        for diagnostic in &block.diagnostics {
            lines.push(Line::from(vec![
                Span::styled("• ", Style::default().fg(error_color())),
                Span::styled(diagnostic.clone(), Style::default().fg(body_color())),
            ]));
        }
    }

    push_section_header(lines, "Keybindings", first(), width);
    for &(group, bindings) in KEYBINDING_GROUPS {
        push_keybinding_group(lines, group, bindings, width);
    }

    push_section_header(lines, "Safety & Execution", first(), width);
    for &note in SAFETY_NOTES {
        lines.push(Line::from(vec![
            Span::styled("• ", Style::default().fg(first())),
            Span::styled(note, Style::default().fg(body_color())),
        ]));
    }
}

fn body_lines(width: u16, content: &Content) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    match content {
        Content::Help(block) => push_help_lines(&mut lines, width, block),
        Content::Tips => {
            for section in tips::SECTIONS {
                push_section_header(&mut lines, section.title, first(), width);
                for tip in tips::sorted(section) {
                    if tip.label.starts_with('/') {
                        push_command_row(&mut lines, tip.label, tip.description, width);
                    } else {
                        push_reference_row(
                            &mut lines,
                            vec![pp_tui_render::key_hint::key(tip.label)],
                            vec![Span::styled(
                                tip.description,
                                Style::default().fg(pp_tui_render::transcript_style::muted()),
                            )],
                            width,
                        );
                    }
                }
            }
        }
    }
    lines
}

#[cfg(test)]
fn lines(width: u16, content: &Content) -> Vec<Line<'static>> {
    let title = format!("{}:", content.title());
    let header = if width >= 56 {
        Line::from(vec![
            Span::styled(title, Style::default().fg(accent())),
            Span::styled(
                format!("  {}", content.subtitle()),
                Style::default().fg(muted()),
            ),
        ])
    } else {
        Line::styled(title, Style::default().fg(accent()))
    };
    let mut lines = vec![header];
    lines.extend(body_lines(width, content));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;
    use pp_cli::commands::FileCommand;

    #[test]
    fn help_lines_group_commands_keybindings_and_diagnostics() {
        let files = FileCommands {
            entries: vec![FileCommand {
                name: "/review".into(),
                description: "Review source".into(),
                argument_hint: None,
                content: "Review $1".into(),
                plugin_name: Some("demo".into()),
                plugin_root: None,
            }],
            diagnostics: vec!["commands/broken.md: Invalid command metadata".into()],
        };
        let content = Content::Help(HelpBlock::new(&files));
        let wide = lines(100, &content);
        let wide_text: Vec<String> = wide
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        assert!(wide_text[0].starts_with("Help:  Commands, keybindings & safety notes"));
        for section in [
            "Session & History",
            "Models & Thinking",
            "Workflow & Execution",
            "Settings & Extensions",
            "Bash Command Display",
            "Custom Commands",
            "Command load issues:",
            "Keybindings",
            "Safety & Execution",
        ] {
            assert!(
                wide_text.iter().any(|line| line == section),
                "missing section {section}"
            );
        }
        // Short commands align to a fixed column; long ones fold into an indented description row at 100 columns.
        assert!(wide_text.iter().any(|line| {
            line.starts_with("/model [provider/model]")
                && line.contains("Select a model at the next safe boundary")
        }));
        let mcp_row = wide_text
            .iter()
            .position(|line| line.starts_with("/mcp [list|"))
            .expect("mcp usage line");
        assert_eq!(
            wide_text[mcp_row + 1],
            "    Manage MCP servers and connection state"
        );
        assert!(
            wide_text
                .iter()
                .any(|line| line.starts_with("/review [arguments]")
                    && line.contains("Review source [plugin:demo]"))
        );
        assert!(
            wide_text
                .iter()
                .any(|line| line == "• commands/broken.md: Invalid command metadata")
        );

        // Narrow screens drop the top-bar subtitle and let the single-line connector wrap naturally.
        let narrow = lines(40, &content);
        let narrow_text: Vec<String> = narrow
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        assert_eq!(narrow_text[0], "Help:");
        assert!(
            narrow_text
                .iter()
                .any(|line| line.starts_with("/new — Reset the session"))
        );
        assert!(
            narrow_text
                .iter()
                .any(|line| line.starts_with("⇡ first 10 — | head -n 10 "))
        );
    }

    #[test]
    fn footer_highlights_only_keys_at_full_and_compact_widths() {
        let panel = Panel::help(&FileCommands::default());
        let palette = crate::themes::palette();
        for (width, description_column, symbol) in [(40, 12, " "), (12, 4, "c"), (3, 2, "…")] {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 1)).unwrap();
            terminal
                .draw(|frame| panel.draw_footer(frame, frame.area(), palette))
                .unwrap();
            let row = terminal.backend().buffer();
            assert_eq!(row[(0, 0)].fg, palette.link);
            assert_eq!(row[(description_column, 0)].symbol(), symbol);
            assert_eq!(row[(description_column, 0)].fg, palette.muted);
        }
    }

    #[test]
    fn help_panel_scrolls_wraps_and_closes_on_esc_and_f1() {
        let files = FileCommands {
            entries: vec![FileCommand {
                name: "/review".into(),
                description: "Review source".into(),
                argument_hint: None,
                content: "Review $1".into(),
                plugin_name: None,
                plugin_root: None,
            }],
            diagnostics: vec!["commands/broken.md: Invalid command metadata".into()],
        };
        let mut panel = Panel::help(&files);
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

        // Tiny sizes never panic.
        let _ = render(&mut panel, 0, 0);
        let _ = render(&mut panel, 5, 3);
        let _ = render(&mut panel, 12, 5);

        let top = render(&mut panel, 100, 16);
        assert!(top.contains("Help"));
        assert!(top.contains("Session & History"));
        assert!(top.contains("Esc close"));
        assert!(panel.viewport.total > panel.viewport.visible);

        let key_event = |code, modifiers| Event::Key(KeyEvent::new(code, modifiers));
        let page_up = key_event(KeyCode::PageUp, KeyModifiers::NONE);
        let page_down = key_event(KeyCode::PageDown, KeyModifiers::NONE);
        assert!(matches!(panel.handle(&page_down), Action::Scrolled));
        assert_eq!(panel.viewport.offset, panel.viewport.visible);
        assert!(matches!(
            panel.handle(&Event::Mouse(crossterm::event::MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 10,
                row: 5,
                modifiers: KeyModifiers::NONE,
            })),
            Action::Scrolled
        ));
        assert!(panel.viewport.offset < panel.viewport.visible);
        let pages = panel.viewport.total.div_ceil(panel.viewport.visible);
        for _ in 0..pages {
            panel.handle(&page_down);
        }
        let bottom = render(&mut panel, 100, 16);
        assert!(bottom.contains("Safety & Execution"), "{bottom}");
        assert!(
            bottom.contains("bash uses the configured sandbox"),
            "{bottom}"
        );

        for _ in 0..pages {
            panel.handle(&page_up);
        }
        assert_eq!(panel.viewport.offset, 0);
        assert!(matches!(panel.handle(&page_up), Action::Consumed));

        // Repeat F1 is ignored; Press F1 and Esc close the panel.
        let mut repeat_f1 = KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE);
        repeat_f1.kind = KeyEventKind::Repeat;
        assert!(matches!(
            panel.handle(&Event::Key(repeat_f1)),
            Action::Ignored
        ));
        assert!(matches!(
            panel.handle(&key_event(KeyCode::F(1), KeyModifiers::NONE)),
            Action::Close
        ));
        assert!(matches!(
            panel.handle(&key_event(KeyCode::Esc, KeyModifiers::NONE)),
            Action::Close
        ));

        let prev = crate::themes::current();
        let mut mode_panel = Panel::help(&files);
        for (mode, needle) in [
            (pp_config::config::IconMode::Unicode, "⊘out / ⊘err / ⊘all"),
            (
                pp_config::config::IconMode::Ascii,
                ">/null / 2>/null / &>/null",
            ),
        ] {
            crate::themes::set_active(prev.0, mode);
            let full = render(&mut mode_panel, 100, 120);
            assert!(full.contains(needle), "{mode:?}:\n{full}");
            assert!(
                !full
                    .chars()
                    .any(|ch| ('\u{e000}'..='\u{f8ff}').contains(&ch)
                        || ('\u{f0000}'..='\u{10fffd}').contains(&ch)),
                "{mode:?} help leaked PUA glyph:\n{full}"
            );
        }
        crate::themes::set_active(prev.0, prev.1);
    }
}
