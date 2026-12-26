use super::super::*;
use pp_config::config::{IconMode, ToolStyle};

const CLASSIC2_INSET: u16 = 3;
const SHELL_STATUS_GUTTER: u16 = 2;

pub(in crate::transcript) fn title_icon(icon: &str) -> String {
    let columns: usize = match crate::theme::current_icons() {
        IconMode::Nerd | IconMode::Unicode => 2,
        IconMode::Ascii => 1,
    };
    let padding = columns.saturating_sub(Span::raw(icon).width());
    format!("{icon}{}", " ".repeat(padding))
}

pub fn title_spans(
    name: &str,
    label: impl Into<std::borrow::Cow<'static, str>>,
    style: Style,
) -> [Span<'static>; 2] {
    let theme = palette::classic_tool_theme(name);
    [
        Span::styled(title_icon(palette::tool_icon(name)), style.fg(theme.icon)),
        Span::styled(label, style.fg(theme.title)),
    ]
}

fn classic2_inset(width: u16) -> u16 {
    CLASSIC2_INSET.min(width.saturating_sub(1) / 2)
}

fn classic2_text_columns(entry: &TranscriptEntry, width: u16) -> (u16, u16) {
    let inset = classic2_inset(width);
    // Read summaries already include two columns of indentation in their rows.
    let left = if entry.is_file_read() {
        inset.saturating_sub(2)
    } else {
        inset
    };
    (left, width - left - inset)
}

pub(super) fn padding(entry: &TranscriptEntry, style: ToolStyle, width: u16) -> u16 {
    if style == ToolStyle::Classic2 && super::is_tool_card(entry) {
        return width - classic2_text_columns(entry, width).1;
    }
    if entry.is_file_read() || matches!(entry.kind, EntryKind::Error | EntryKind::Notice) {
        0
    } else if matches!(entry.kind, EntryKind::Bash | EntryKind::Eval) || entry.is_search() {
        4
    } else {
        2
    }
}

pub(in crate::transcript) fn entry_tool_name(entry: &TranscriptEntry) -> &str {
    if let Some(tool) = entry.appearance_tool() {
        tool
    } else if entry.kind == EntryKind::Lsp {
        "lsp"
    } else if entry.kind == EntryKind::Eval {
        "eval"
    } else if entry.kind == EntryKind::Bash {
        "bash"
    } else {
        ""
    }
}

pub(super) fn background(entry: &TranscriptEntry) -> Option<Color> {
    let name = entry_tool_name(entry);
    if palette::is_mcp_tool(name) {
        None
    } else if !name.is_empty() {
        Some(palette::classic_tool_theme(name).bg)
    } else if matches!(entry.kind, EntryKind::Diff | EntryKind::Ask) {
        Some(match entry.status {
            EntryStatus::Running => palette::tool_pending_bg(),
            EntryStatus::Complete => palette::tool_success_bg(),
            EntryStatus::Failed => palette::tool_error_bg(),
        })
    } else {
        entry.kind.conversation_background()
    }
}

pub(super) fn text_target(
    entry: &TranscriptEntry,
    line: &LayoutLine,
    inset: u16,
    area_width: u16,
    before_divider: bool,
    style: ToolStyle,
) -> Option<(u16, u16)> {
    if matches!(
        line.source(),
        Some(Source::Top | Source::Divider | Source::Bottom)
    ) {
        return None;
    }
    // Wait rows already include their frame. Shift it together with the contents.
    let wait_shift = u16::from(entry.is_wait_card());
    if style == ToolStyle::Classic2 && super::is_tool_card(entry) {
        let (left, width) = classic2_text_columns(entry, area_width);
        if area_width < 3 && !entry.is_file_read() {
            return None;
        }
        let left = if entry.kind == EntryKind::Bash && before_divider {
            left.saturating_sub(SHELL_STATUS_GUTTER).max(1)
        } else {
            left
        };
        return Some((left.saturating_sub(wait_shift), width));
    }

    let bash = entry.kind == EntryKind::Bash;
    let eval = entry.kind == EntryKind::Eval;
    let edit = entry.is_edit();
    let file_read = entry.is_file_read();
    let framed = matches!(entry.kind, EntryKind::Error | EntryKind::Notice);
    let search = entry.is_search();

    let padding = if file_read || framed {
        0
    } else if bash || eval || search || (edit && matches!(line.source(), Some(Source::Title))) {
        4
    } else {
        inset
    };
    if area_width <= padding {
        return None;
    }
    let x_offset = if file_read || framed {
        0
    } else if edit && !matches!(line.source(), Some(Source::Title)) {
        1
    } else {
        inset.saturating_sub(wait_shift)
    };
    Some((x_offset, area_width - padding))
}

pub(super) fn paint_chrome(
    entry: &TranscriptEntry,
    line: &LayoutLine,
    row: u16,
    area: Rect,
    buffer: &mut Buffer,
    tool_style: ToolStyle,
) {
    let bash = entry.kind == EntryKind::Bash;
    let eval = entry.kind == EntryKind::Eval;
    let edit = entry.is_edit();
    let file_read = entry.is_file_read();
    let framed = matches!(entry.kind, EntryKind::Error | EntryKind::Notice);
    let search = entry.is_search();
    let think = entry.kind == EntryKind::Think;
    let tool_name = entry_tool_name(entry);

    if bash || eval || search {
        let theme = palette::classic_tool_theme(tool_name);
        let (left, right, label) = match line.source() {
            Some(Source::Top) => ("╭", "╮", ""),
            Some(Source::Divider) => ("├", "┤", " Output "),
            Some(Source::Bottom) => ("╰", "╯", ""),
            _ => ("│", "│", ""),
        };
        let card_bg = theme.bg;
        let border_color = if entry.status == EntryStatus::Failed {
            palette::removed()
        } else {
            theme.border
        };
        let style = Style::default().fg(border_color).bg(card_bg);
        let horizontal = matches!(
            line.source(),
            Some(Source::Top | Source::Divider | Source::Bottom)
        );
        if horizontal {
            Span::styled("─".repeat(usize::from(area.width)), style)
                .render(Rect::new(area.x, row, area.width, 1), buffer);
        }
        Span::styled(left, style).render(Rect::new(area.x, row, 1, 1), buffer);
        if area.width > 1 {
            Span::styled(right, style).render(Rect::new(area.right() - 1, row, 1, 1), buffer);
        }
        if !label.is_empty() && area.width > 4 {
            let label_color = if bash || eval {
                palette::text()
            } else {
                palette::muted()
            };
            Span::styled(label, Style::default().fg(label_color).bg(card_bg))
                .render(Rect::new(area.x + 2, row, area.width - 4, 1), buffer);
        }
        if (bash || eval) && matches!(line.source(), Some(Source::Bottom)) && area.width > 4 {
            let available = usize::from(area.width.saturating_sub(6));
            let warning_needed = !entry.footer_warning.is_empty();
            let warning_width = ratatui::text::Line::raw(entry.footer_warning.as_str()).width();
            let footer_budget = if warning_needed {
                available
                    .saturating_sub(warning_width + if entry.footer.is_empty() { 0 } else { 3 })
            } else {
                available
            };
            let footer = tool_display::clip(&entry.footer, footer_budget, warning_needed);
            let footer_width = ratatui::text::Line::raw(footer.as_str()).width();
            let separator = if footer.is_empty() { "" } else { " · " };
            let remaining = available
                .saturating_sub(footer_width + ratatui::text::Line::raw(separator).width());
            let warning = if warning_needed {
                tool_display::clip(&entry.footer_warning, remaining, false)
            } else {
                String::new()
            };
            let mut spans = vec![Span::styled(
                format!(" {footer}"),
                Style::default().fg(palette::muted()).bg(card_bg),
            )];
            if !warning.is_empty() {
                if !separator.is_empty() {
                    spans.push(Span::styled(
                        separator.to_owned(),
                        Style::default().fg(palette::muted()).bg(card_bg),
                    ));
                }
                spans.push(Span::styled(
                    format!("{warning} "),
                    Style::default().fg(palette::accent()).bg(card_bg),
                ));
            } else if !footer.is_empty() {
                spans.push(Span::styled(
                    " ",
                    Style::default().fg(palette::muted()).bg(card_bg),
                ));
            }
            ratatui::text::Line::from(spans)
                .render(Rect::new(area.x + 2, row, area.width - 4, 1), buffer);
        }
        if (bash || eval) && matches!(line.source(), Some(Source::Top)) && area.width > 4 {
            let base_style = Style::default().bg(card_bg);
            let icons = crate::theme::current_icons();
            let eval_lang;
            let (icon, title, icon_style, title_style) = if eval {
                eval_lang =
                    tool_display::EvalLang::from_entry(&entry.arguments, entry.result.as_ref());
                let style = base_style.add_modifier(Modifier::BOLD);
                let (title, icon) = if eval_lang == tool_display::EvalLang::JavaScript {
                    palette::classic_title_colors(
                        Color::Rgb(231, 211, 110),
                        Color::Rgb(166, 160, 255),
                    )
                } else {
                    (theme.title, theme.icon)
                };
                (
                    eval_lang.icon(icons),
                    eval_lang.label(),
                    style.fg(icon),
                    style.fg(title),
                )
            } else {
                let title = match tool_name {
                    "bash_task" => "Bash task",
                    palette::USER_SHELL_TOOL => "User shell",
                    _ => "Bash",
                };
                let icon = match (tool_name, icons) {
                    ("bash", IconMode::Nerd) => "\u{ebca}",
                    _ => palette::tool_icon_for(tool_name, icons),
                };
                (
                    icon,
                    title,
                    base_style.fg(theme.icon),
                    base_style.fg(theme.title),
                )
            };
            let mut header = Line::from(vec![
                Span::styled(format!(" {}", title_icon(icon)), icon_style),
                Span::styled(format!("{title} "), title_style),
            ]);
            let width = area.width - 4;
            let separator = "· ";
            let budget = usize::from(width)
                .saturating_sub(header.width() + Span::raw(separator).width() + 1);
            if eval
                && budget > 0
                && let Some(description) = super::anatomy::eval_description(entry)
            {
                let description = tool_display::clip(&description, budget, true);
                header.spans.push(Span::styled(
                    format!("{separator}{description} "),
                    title_style.fg(palette::eval_title()),
                ));
            }
            if bash
                && budget > 0
                && let Some(status) = entry.result.as_ref().and_then(background_status)
            {
                let status = tool_display::clip(&status, budget, true);
                header.spans.push(Span::styled(
                    format!("{separator}{status} "),
                    base_style.fg(palette::muted()),
                ));
            }
            header.render(Rect::new(area.x + 2, row, width, 1), buffer);
        }
    } else if edit {
        let theme = palette::classic_tool_theme(tool_name);
        let (left, right, horizontal, label) = match line.source() {
            Some(Source::Title) => ("╭", "╮", true, ""),
            Some(Source::Divider) => ("├", "┤", true, " Output "),
            Some(Source::Bottom) => ("╰", "╯", true, ""),
            _ => ("│", "│", false, ""),
        };
        let border_color = if entry.status == EntryStatus::Failed {
            palette::removed()
        } else {
            theme.border
        };
        let style = Style::default().fg(border_color).bg(theme.bg);
        if horizontal {
            Span::styled("─".repeat(usize::from(area.width)), style)
                .render(Rect::new(area.x, row, area.width, 1), buffer);
        }
        Span::styled(left, style).render(Rect::new(area.x, row, 1, 1), buffer);
        if area.width > 1 {
            Span::styled(right, style).render(Rect::new(area.right() - 1, row, 1, 1), buffer);
        }
        let title_inset = classic2_inset(area.width);
        if tool_style == ToolStyle::Classic2
            && matches!(line.source(), Some(Source::Title))
            && title_inset > 1
        {
            Span::styled(" ", style).render(Rect::new(area.x + title_inset - 1, row, 1, 1), buffer);
        }
        if !label.is_empty() && area.width > 4 {
            Span::styled(label, style.fg(palette::read_text()))
                .render(Rect::new(area.x + 2, row, area.width - 4, 1), buffer);
        }
    } else if !think
        && !palette::is_mcp_tool(tool_name)
        && !file_read
        && !framed
        && entry.kind != EntryKind::Activity
        && !matches!(
            entry.kind,
            EntryKind::User | EntryKind::Assistant | EntryKind::Diff | EntryKind::Ask
        )
        && !entry.is_wait_card()
    {
        let (rail, color) = if entry.tool.as_deref() == Some("task") {
            let glyphs = super::glyphs::for_style(
                pp_config::config::ToolStyle::Classic,
                crate::theme::current_icons(),
            );
            (glyphs.rail, entry.tool_accent())
        } else if entry.tool.is_some() || entry.kind == EntryKind::Lsp {
            ("│", palette::classic_tool_theme(tool_name).border)
        } else {
            ("│", entry.kind.color())
        };
        Span::styled(rail, Style::default().fg(color)).render(Rect::new(area.x, row, 1, 1), buffer);
    }
}
