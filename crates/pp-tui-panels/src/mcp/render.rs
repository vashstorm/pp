use super::{Choice, Page, Panel, group};
use crate::{
    render_cache::LayoutKey,
    themes::{is_ascii, palette},
    viewport::offset_for,
};
use pp_core::text::display_text;
use pp_mcp::{EntryView, ToolView};
use pp_tui_render::{key_hint, text, transcript::wrap_block};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Clear,
};

type Rows = Vec<Line<'static>>;

fn single_line(value: &str) -> String {
    display_text(value).replace(['\n', '\t'], " ")
}

fn count(n: usize, unit: &str) -> String {
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

fn muted(value: impl Into<String>) -> Span<'static> {
    Span::styled(value.into(), Style::default().fg(palette().muted))
}

fn selection(selected: bool) -> Style {
    if selected {
        Style::default()
            .fg(palette().accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(palette().text)
    }
}

fn caret(selected: bool) -> Span<'static> {
    let marker = if !selected {
        "  "
    } else if is_ascii() {
        "> "
    } else {
        "❯ "
    };
    Span::styled(marker, selection(selected))
}

fn status(server: &EntryView) -> Span<'static> {
    let p = palette();
    let (symbol, fallback, color) = match server.status {
        "connected" => ("✓ ", "+ ", p.added),
        "disabled" => ("◌ ", "- ", p.muted),
        s if s.starts_with("failed") || s.starts_with("unsupported") => ("✗ ", "x ", p.removed),
        _ => ("○ ", "o ", p.plan_mode),
    };
    Span::styled(
        if is_ascii() { fallback } else { symbol },
        Style::default().fg(color),
    )
}

fn server_name(server: &EntryView) -> String {
    if server.source.starts_with("plugin:") {
        if server.status == "disabled" {
            return single_line(&format!("{} [{}]", server.name, server.source));
        }
        single_line(&format!("{}:{}", server.source, server.name))
    } else {
        single_line(&server.name)
    }
}

fn row(
    mut spans: Vec<Span<'static>>,
    label: &str,
    selected: bool,
    column: usize,
    note: String,
) -> Line<'static> {
    let name = Span::styled(text::clip(label, column, true), selection(selected));
    let padding = column.saturating_sub(name.width()) + 2;
    spans.push(name);
    spans.push(muted(format!("{}{note}", " ".repeat(padding))));
    Line::from(spans)
}

fn field(label: &str, value: Vec<Span<'static>>, column: usize, width: u16) -> Rows {
    let indent = if usize::from(width) > column + 10 {
        column
    } else {
        label.len() + 1
    };
    let mut spans = vec![Span::raw(format!("{label:<indent$}"))];
    spans.extend(value);
    wrap_block(Line::from(spans), width, if width > 30 { "  " } else { "" })
}

impl Panel {
    fn header(&self) -> (String, String) {
        match self.page {
            Page::Servers => {
                let n = self.view.entries.len();
                let subtitle = if self.query.is_empty() {
                    count(n, "server")
                } else {
                    format!(
                        "{} of {} · /{}",
                        self.filtered().count(),
                        count(n, "server"),
                        self.query
                    )
                };
                ("MCP servers".into(), subtitle)
            }
            Page::Help => ("MCP Server Management".into(), "Commands".into()),
            page => {
                let name = self.selected().map(server_name).unwrap_or_default();
                match page {
                    Page::Tools => (
                        format!("Tools for {name}"),
                        count(self.tools().len(), "tool"),
                    ),
                    Page::Tool => (
                        self.tools()
                            .get(self.tool)
                            .map(|t| single_line(&t.name))
                            .unwrap_or_default(),
                        name,
                    ),
                    _ => (name, "MCP server".into()),
                }
            }
        }
    }

    fn server_list(&self, width: u16) -> (Rows, Option<usize>) {
        let mut lines = Vec::new();
        let mut selected = None;
        let mut last = None;
        let entries: Vec<_> = self.filtered().map(|s| (s, server_name(s))).collect();
        let column = entries
            .iter()
            .map(|(_, name)| Span::raw(name).width())
            .max()
            .unwrap_or(0)
            .min(usize::from(width).saturating_sub(15).max(8));
        if self.view.entries.is_empty() {
            lines.extend(wrap_block(
                Line::from(muted(
                    "No MCP servers configured. Edit ~/.pp/agent/mcp.json",
                )),
                width,
                "",
            ));
        } else if entries.is_empty() {
            lines.push(Line::from(muted("No matching MCP servers")));
        }
        for (index, (server, name)) in entries.iter().enumerate() {
            let key = group(server);
            if last != Some(key) {
                if last.is_some() {
                    lines.push(Line::default());
                }
                let heading = match key.0 {
                    1 => Line::from(vec![
                        Span::raw("  Plugin MCPs"),
                        muted(" (/plugins to manage)"),
                    ]),
                    3 => Line::from("  Disabled"),
                    _ => Line::from(format!("  {} MCPs", single_line(key.1))),
                };
                lines.push(heading);
                last = Some(key);
            }
            let active = index == self.server;
            if active {
                selected = Some(lines.len());
            }
            let note = match &server.details {
                Some(details) => {
                    let tools = count(details.tools.len(), "tool");
                    if column + tools.len() + 18 <= usize::from(width) {
                        format!("{tools} · {}", server.status)
                    } else {
                        tools
                    }
                }
                None => server.status.into(),
            };
            lines.push(row(
                vec![caret(active), status(server)],
                name,
                active,
                column,
                note,
            ));
        }
        for diagnostic in &self.view.diagnostics {
            lines.extend(wrap_block(
                Line::styled(diagnostic.clone(), Style::default().fg(palette().removed)),
                width,
                "  ",
            ));
        }
        (lines, selected)
    }

    fn server_detail(&self, width: u16) -> (Rows, Option<usize>) {
        let Some(server) = self.selected() else {
            return (vec![], None);
        };
        let mut rows = field(
            "Status:",
            vec![status(server), Span::raw(server.status)],
            15,
            width,
        );
        if let Some(info) = &server.details {
            rows.extend(field(
                "Protocol:",
                vec![Span::raw(info.protocol.clone())],
                15,
                width,
            ));
        }
        if let Some(plugin) = server.source.strip_prefix("plugin:") {
            rows.extend(field(
                "Plugin:",
                vec![
                    Span::raw(single_line(plugin)),
                    muted(" (/plugins to manage)"),
                ],
                15,
                width,
            ));
        } else {
            rows.extend(field(
                "Source:",
                vec![
                    Span::raw(single_line(&server.source)),
                    muted(format!(
                        " ({})",
                        single_line(&server.path.to_string_lossy())
                    )),
                ],
                15,
                width,
            ));
        }
        if let Some(info) = &server.details {
            let mut capabilities = vec![count(info.tools.len(), "tool")];
            if info.resources {
                capabilities.push("resources".into());
            }
            if info.prompts {
                capabilities.push("prompts".into());
            }
            rows.extend(field(
                "Capabilities:",
                vec![Span::raw(capabilities.join(" · "))],
                15,
                width,
            ));
        }
        rows.push(Line::default());
        let selected = rows.len() + self.choice;
        for (index, choice) in self.choices().iter().enumerate() {
            let label = match choice {
                Choice::Tools => "View tools",
                Choice::Reconnect => "Reconnect",
                Choice::Toggle if server.status == "disabled" => "Enable globally",
                Choice::Toggle => "Disable globally",
                Choice::Back => "Back",
            };
            let active = index == self.choice;
            rows.push(Line::from(vec![
                caret(active),
                Span::styled(label, selection(active)),
            ]));
        }
        (rows, Some(selected))
    }

    fn tool_list(&self, width: u16) -> (Rows, Option<usize>) {
        let names: Vec<_> = self.tools().iter().map(|t| single_line(&t.name)).collect();
        let max = names
            .iter()
            .map(|s| Span::raw(s).width())
            .max()
            .unwrap_or(0);
        let budget = usize::from(width).saturating_sub(2);
        let column = if budget >= 38 && self.tools().iter().any(|t| !t.behavior.is_empty()) {
            max.min(budget - 16)
        } else {
            max.min(budget)
        };
        let rows = self
            .tools()
            .iter()
            .zip(names)
            .enumerate()
            .map(|(idx, (tool, name))| {
                let active = idx == self.tool;
                row(
                    vec![caret(active)],
                    &name,
                    active,
                    column,
                    tool.behavior.join(" · "),
                )
            })
            .collect();
        (rows, Some(self.tool))
    }

    fn footer(&self, width: u16) -> Line<'_> {
        if self.searching {
            return Line::styled(
                format!("/{}  (Enter keep · Esc clear)", self.query),
                selection(true),
            );
        }
        let hints: &[&str] = match self.page {
            Page::Servers if self.selected().is_some_and(EntryView::can_toggle) => &[
                "`↑/↓` move · `Enter` view · `Space` toggle globally · `c` reconnect · `r` reload · `/` filter · `Esc` close",
                "`↑/↓` navigate · `Enter` view · `/` filter · `Esc` close",
                "`Enter` view · `Esc` close",
            ],
            Page::Servers => &[
                "`↑/↓` navigate · `Enter` view · `/` filter · `c` reconnect · `r` reload · `Esc` close",
                "`↑/↓` navigate · `Enter` view · `/` filter · `Esc` close",
                "`Enter` view · `Esc` close",
            ],
            Page::Server => &[
                "`↑/↓` navigate · `Enter` select · `Esc` back",
                "`Enter` select · `Esc` back",
            ],
            Page::Tools => &[
                "`↑/↓` navigate · `Enter` view · `Esc` back",
                "`Enter` view · `Esc` back",
            ],
            Page::Tool => &["`↑/↓` or `PgUp/PgDn` scroll · `Esc` back", "`Esc` back"],
            Page::Help => &["`↑/↓` scroll · `Esc` close", "`Esc` close"],
        };
        key_hint::fit_best(hints, width)
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        if area.is_empty() {
            return;
        }
        frame.render_widget(Clear, area);
        let pad = u16::from(area.width > 12);
        let width = area.width - pad * 2;
        let line_area = |y| Rect::new(area.x + pad, y, width, 1);
        let header_height = match area.height {
            0..=3 => 0,
            4..=6 => 1,
            7..=11 => 2,
            _ => 3,
        };
        let bottom = area.bottom() - u16::from(area.height > 1);
        let visible = usize::from(bottom - area.y - header_height);
        let body;
        let (rows, selected) = match self.page {
            Page::Tool => {
                let Some(tool) = self.tools().get(self.tool).cloned() else {
                    return;
                };
                (
                    self.detail
                        .get_or_insert_with(LayoutKey::current(width), || {
                            tool_detail(&tool, width)
                        }),
                    None,
                )
            }
            page => {
                let (lines, selected) = match page {
                    Page::Servers => self.server_list(width),
                    Page::Server => self.server_detail(width),
                    Page::Tools => self.tool_list(width),
                    _ => (wrap_block(Line::from(pp_mcp::help()), width, "  "), None),
                };
                body = lines;
                (&body, selected)
            }
        };
        // Keep one blank row above the footer when space permits.
        let top = area.y + visible.saturating_sub(rows.len() + 1) as u16;
        let start = top + header_height;
        self.viewport.set_bounds(rows.len(), visible);
        if let Some(index) = selected {
            self.viewport.offset = offset_for(self.viewport.offset, index, visible, rows.len());
        }
        for (i, line) in rows
            .iter()
            .skip(self.viewport.offset)
            .take(visible)
            .enumerate()
        {
            frame.render_widget(
                line.clone()
                    .style(Style::default().fg(palette().text).patch(line.style)),
                line_area(start + i as u16),
            );
        }
        if header_height > 0 {
            let (title, subtitle) = self.header();
            frame.render_widget(
                Line::styled(
                    text::clip(&title, width.into(), true),
                    Style::default()
                        .fg(palette().text)
                        .add_modifier(Modifier::BOLD),
                ),
                line_area(top),
            );
            if header_height > 1 {
                frame.render_widget(
                    Line::from(muted(text::clip(&subtitle, width.into(), true))),
                    line_area(top + 1),
                );
            }
        }
        if area.height > 1 {
            frame.render_widget(self.footer(width), line_area(bottom));
        }
    }
}

fn tool_detail(tool: &ToolView, width: u16) -> Rows {
    let mut rows = field(
        "Full name:",
        vec![Span::raw(tool.full_name.clone())],
        12,
        width,
    );
    let behavior = if tool.behavior.is_empty() {
        muted("Not specified")
    } else {
        Span::raw(tool.behavior.join(" · "))
    };
    rows.extend(field("Behavior:", vec![behavior], 12, width));
    let heading = Style::default()
        .fg(palette().text)
        .add_modifier(Modifier::BOLD);
    rows.push(Line::default());
    rows.push(Line::styled("Description", heading));
    if tool.description.is_empty() {
        rows.push(Line::from(muted("No description provided")));
    } else {
        rows.extend(wrap_block(Line::from(tool.description.clone()), width, ""));
    }
    rows.push(Line::default());
    rows.push(Line::styled("Parameters", heading));
    if tool.parameters.is_empty() {
        rows.push(Line::from(muted("No parameters declared")));
    }
    for parameter in &tool.parameters {
        let bullet = if is_ascii() { "  * " } else { "  ● " };
        let mut spans = vec![Span::raw(bullet), Span::raw(single_line(&parameter.name))];
        if parameter.required {
            spans.push(muted(" (required)"));
        }
        spans.push(muted(format!(": {}", single_line(&parameter.kind))));
        if !parameter.description.is_empty() {
            spans.push(muted(format!(" · {}", parameter.description)));
        }
        rows.extend(wrap_block(Line::from(spans), width, "    "));
    }
    if tool.omitted_parameters > 0 {
        rows.push(Line::from(muted(format!(
            "… {} more",
            count(tool.omitted_parameters, "parameter")
        ))));
    }
    rows
}
