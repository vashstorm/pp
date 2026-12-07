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
    Scrolled,
    Close,
}

pub struct Panel {
    content: Content,
    scroll: usize,
    visible: usize,
    total: usize,
    cached_width: u16,
    cached_theme: Option<pp_config::config::Theme>,
    wrapped: Vec<Line<'static>>,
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
            scroll: 0,
            visible: 0,
            total: 0,
            cached_width: 0,
            cached_theme: None,
            wrapped: Vec::new(),
        }
    }

    pub fn handle(&mut self, event: &Event) -> Action {
        match event {
            Event::Key(key)
                if key.modifiers == KeyModifiers::NONE
                    && matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
            {
                let page = self.visible.max(1);
                match key.code {
                    KeyCode::Esc => return Action::Close,
                    KeyCode::F(1) if key.kind == KeyEventKind::Press => return Action::Close,
                    KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(page),
                    KeyCode::PageDown => self.scroll = self.scroll.saturating_add(page),
                    _ => return Action::Ignored,
                }
            }
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.scroll = self.scroll.saturating_sub(MOUSE_SCROLL_LINES);
                }
                MouseEventKind::ScrollDown => {
                    self.scroll = self.scroll.saturating_add(MOUSE_SCROLL_LINES);
                }
                _ => return Action::Ignored,
            },
            _ => return Action::Ignored,
        }
        self.clamp_scroll();
        Action::Scrolled
    }

    fn max_scroll(&self) -> usize {
        self.total.saturating_sub(self.visible)
    }

    fn clamp_scroll(&mut self) {
        if self.total > 0 {
            self.scroll = self.scroll.min(self.max_scroll());
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        if area.is_empty() {
            return;
        }
        let p = crate::themes::palette();
        frame.render_widget(Clear, area);
        frame.render_widget(
            Block::default().style(Style::default().bg(p.panel_bg).fg(p.text)),
            area,
        );
        if area.width < 6 || area.height < 3 {
            frame.render_widget(
                Line::styled(self.content.title(), Style::default().fg(p.accent)),
                area,
            );
            return;
        }
        let outer = Block::default()
            .borders(Borders::ALL)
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
            frame.render_widget(
                Line::styled(
                    "─".repeat(usize::from(sections[1].width)),
                    Style::default().fg(p.panel_border),
                ),
                sections[1],
            );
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

        let theme = crate::themes::current_theme();
        if self.cached_width != body.width || self.cached_theme != Some(theme) {
            self.wrapped = body_lines(body.width, &self.content)
                .into_iter()
                .flat_map(|line| pp_tui_render::transcript::wrap_block(line, body.width, ""))
                .collect();
            self.cached_width = body.width;
            self.cached_theme = Some(theme);
        }
        self.total = self.wrapped.len();
        self.visible = usize::from(body.height);
        self.scroll = self.scroll.min(self.max_scroll());

        frame.render_widget(
            Paragraph::new(
                self.wrapped
                    .iter()
                    .skip(self.scroll)
                    .take(self.visible)
                    .cloned()
                    .collect::<Vec<_>>(),
            ),
            body,
        );

        if let Some(footer_area) = footer {
            self.draw_footer(frame, footer_area, p);
        }
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect, p: &crate::themes::Palette) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let width = usize::from(area.width);
        let position = (self.total > self.visible && self.visible > 0).then(|| {
            let start = self.scroll + 1;
            let end = (self.scroll + self.visible).min(self.total);
            format!("{start}-{end}/{}", self.total)
        });
        let pos_width = position.as_ref().map_or(0, |text| text.chars().count());
        let show_position = pos_width > 0 && width >= pos_width + 12;
        let hint_budget = if show_position {
            width.saturating_sub(pos_width + 2)
        } else {
            width
        };
        let hint = [
            "`PgUp/PgDn` or wheel scroll · `Esc` close",
            "`PgUp/PgDn` scroll · `Esc` close",
        ]
        .into_iter()
        .map(pp_tui_render::key_hint::line)
        .find(|candidate| candidate.width() <= hint_budget)
        .unwrap_or_else(|| {
            pp_tui_render::key_hint::fit(
                pp_tui_render::key_hint::line("`Esc` close"),
                hint_budget as u16,
            )
        });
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
                    (format!("{} [arguments]", file.name), description)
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
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out = String::new();
    for ch in text.chars().take(max_chars.saturating_sub(1)) {
        out.push(ch);
    }
    if max_chars > 0 {
        out.push('…');
    }
    out
}

const KEYBINDING_GROUPS: &[(&str, &[(&str, &str)])] = &[
    (
        "Queue",
        &[
            ("Enter", "steer"),
            (platform_text("⌥ + Enter", "Alt + Enter"), "queue"),
            (platform_text("⌥ + Q", "Ctrl + Q"), "pending messages"),
            (platform_text("⌥ + R", "Ctrl + R"), "resume queue"),
        ],
    ),
    (
        "Models",
        &[
            (platform_text("⌥ + P", "Ctrl + P"), "choose model"),
            (platform_text("⌥ + E", "Ctrl + E"), "cycle thinking"),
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
            ("Tab", "complete"),
            ("@", "local resources"),
            ("Ctrl + V", "paste"),
            ("Ctrl + U", "undo"),
            (
                platform_text("Ctrl + A / Ctrl + E", "Ctrl + A"),
                platform_text("line start/end", "line start"),
            ),
            ("Ctrl + K", "delete to end"),
            ("↑ / ↓", "move/history/menu"),
            ("Wheel / PgUp/PgDn", "scroll"),
            ("Esc", "cancel/dismiss"),
            ("Ctrl + C", "quit"),
        ],
    ),
];

const SAFETY_NOTES: &[&str] = &[
    "write/edit only modify files inside the startup directory; bash has no directory isolation, so run in a trusted or temporary directory.",
    "Foreground bash has an execution timeout; managed background tasks survive tool calls and stop at this user task's end or controlled exit.",
    "Ctrl + C stops managed background groups, but cleanup of other foreground children is not guaranteed. No shell/file side-effect rollback; deliberately detached descendants are not covered.",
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
        for (width, description_column, symbol) in [(40, 10, "o"), (12, 4, "c"), (3, 2, "…")] {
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
        assert!(panel.total > panel.visible);

        let key_event = |code, modifiers| Event::Key(KeyEvent::new(code, modifiers));
        let page_up = key_event(KeyCode::PageUp, KeyModifiers::NONE);
        let page_down = key_event(KeyCode::PageDown, KeyModifiers::NONE);
        assert!(matches!(panel.handle(&page_down), Action::Scrolled));
        assert_eq!(panel.scroll, panel.visible);
        assert!(matches!(
            panel.handle(&Event::Mouse(crossterm::event::MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 10,
                row: 5,
                modifiers: KeyModifiers::NONE,
            })),
            Action::Scrolled
        ));
        assert!(panel.scroll < panel.visible);
        let pages = panel.total.div_ceil(panel.visible);
        for _ in 0..pages {
            panel.handle(&page_down);
        }
        let bottom = render(&mut panel, 100, 16);
        assert!(bottom.contains("Safety & Execution"), "{bottom}");
        assert!(
            bottom.contains("bash has no directory isolation"),
            "{bottom}"
        );

        for _ in 0..pages {
            panel.handle(&page_up);
        }
        assert_eq!(panel.scroll, 0);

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
        for (mode, needle) in [
            (pp_config::config::IconMode::Unicode, "⊘out / ⊘err / ⊘all"),
            (
                pp_config::config::IconMode::Ascii,
                ">/null / 2>/null / &>/null",
            ),
        ] {
            crate::themes::set_active(prev.0, mode);
            let mut mode_panel = Panel::help(&files);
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
