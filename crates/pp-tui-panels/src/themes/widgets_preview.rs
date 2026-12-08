use super::preview::paint_row_buf;
use super::*;
use pp_core::{
    model::ThinkLevel,
    todo::{TodoItem, TodoPhase, TodoStatus},
};
use pp_tui_render::{statusline, tool_display, transcript_style};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Widget},
};

pub(super) fn height(width: u16) -> usize {
    if width < 14 {
        return 0;
    }
    let inset = u16::from(width >= 20) * 2;
    let inner_w = width.saturating_sub(inset * 2);
    if inner_w >= 16 {
        // 1 gap + TODO (6) + 1 gap + Ask (6) + 1 gap + Retry (3) + 1 gap + Welcome (4) + 1 gap + Reference (6) + 1 bottom pad
        31
    } else {
        // 1 gap + TODO (6) + 1 gap + Reference (6) + 1 bottom pad
        15
    }
}

pub(super) fn draw(buf: &mut Buffer, area: Rect, p: &Palette, appearance: Appearance) {
    if area.width < 14 || area.height == 0 {
        return;
    }
    let icons = appearance.icons;
    let ascii = icons == IconMode::Ascii;
    let inset = u16::from(area.width >= 20) * 2;
    let inner_x = area.x + inset;
    let inner_w = area.width.saturating_sub(inset * 2);
    let mut y = area.y;
    let end = area.bottom();

    let push_section_title = |buf: &mut Buffer, y: &mut u16, label: &str| {
        if *y >= end {
            return;
        }
        let prefix = format!("── {label} ");
        let fill = usize::from(inner_w).saturating_sub(Line::raw(&prefix).width());
        paint_row_buf(
            buf,
            Rect::new(inner_x, *y, inner_w, 1),
            p.md_bg,
            vec![
                Span::styled("── ", Style::default().fg(p.panel_border)),
                Span::styled(
                    label.to_owned(),
                    Style::default().fg(p.muted).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" {}", "─".repeat(fill)),
                    Style::default().fg(p.panel_border),
                ),
            ],
        );
        *y += 1;
    };

    // Blank gap after Transcript
    y = y.saturating_add(1);

    // 1. Fixed TODO Checklist (6 rows)
    push_section_title(buf, &mut y, "TODO Checklist");
    let phase = TodoPhase {
        name: "Theme Preview".into(),
        tasks: vec![
            TodoItem {
                content: "Palette & syntax highlight".into(),
                status: TodoStatus::Completed,
                blocker: None,
            },
            TodoItem {
                content: "Scrollable live preview".into(),
                status: TodoStatus::InProgress,
                blocker: None,
            },
            TodoItem {
                content: "Verify ASCII fallback".into(),
                status: TodoStatus::Pending,
                blocker: None,
            },
            TodoItem {
                content: "Pending approval".into(),
                status: TodoStatus::Blocked,
                blocker: Some("Awaiting confirmation".into()),
            },
        ],
    };
    if y < end {
        let mut phase_line = tool_display::todo_phase_line(&phase, 0);
        phase_line.spans.insert(
            0,
            Span::styled(
                format!("{} ", transcript_style::tool_icon_for("todo", icons)),
                Style::default().fg(p.todo_title),
            ),
        );
        paint_row_buf(
            buf,
            Rect::new(inner_x, y, inner_w, 1),
            p.md_bg,
            phase_line.spans,
        );
        y += 1;
    }
    for (idx, task) in phase.tasks.iter().enumerate() {
        if y >= end {
            break;
        }
        let branch = if idx + 1 == phase.tasks.len() {
            "  └─ "
        } else {
            "  ├─ "
        };
        let (symbol, marker_style, text_style) = tool_display::todo_task_styles(task.status);
        paint_row_buf(
            buf,
            Rect::new(inner_x, y, inner_w, 1),
            p.md_bg,
            vec![
                Span::styled(branch, Style::default().fg(p.dim)),
                Span::styled(symbol, marker_style),
                Span::raw(" "),
                Span::styled(task.content.clone(), text_style),
            ],
        );
        y += 1;
    }

    // 2. Ask / Approval Dialog Card (6 rows)
    if inner_w >= 16 && y + 6 <= end {
        y = y.saturating_add(1);
        let ask_rect = Rect::new(inner_x, y, inner_w, 6);
        buf.set_style(ask_rect, Style::default().bg(p.ask_bg).fg(p.text));
        let ask_icon = transcript_style::tool_icon_for("ask", icons);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(p.ask_border).bg(p.ask_bg))
            .title(Line::from(vec![
                Span::styled(
                    format!(" {ask_icon} "),
                    Style::default()
                        .fg(p.accent)
                        .bg(p.ask_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "Ask ",
                    Style::default()
                        .fg(p.ask_title)
                        .bg(p.ask_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled("· Confirmation ", Style::default().fg(p.muted).bg(p.ask_bg)),
            ]));
        let box_inner = block.inner(ask_rect);
        block.render(ask_rect, buf);
        if box_inner.height >= 4 && box_inner.width >= 8 {
            paint_row_buf(
                buf,
                Rect::new(box_inner.x, box_inner.y, box_inner.width, 1),
                p.ask_bg,
                vec![
                    Span::styled(
                        " 1/2 Style ",
                        Style::default()
                            .fg(p.accent)
                            .bg(p.ask_tab_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("  2/2 Confirm ", Style::default().fg(p.muted).bg(p.ask_bg)),
                ],
            );
            paint_row_buf(
                buf,
                Rect::new(box_inner.x, box_inner.y + 1, box_inner.width, 1),
                p.ask_bg,
                vec![Span::styled(
                    " Apply theme across all TUI surfaces?",
                    Style::default().fg(p.text).bg(p.ask_bg),
                )],
            );
            paint_row_buf(
                buf,
                Rect::new(box_inner.x, box_inner.y + 2, box_inner.width, 1),
                p.panel_selected_bg,
                vec![
                    Span::styled(
                        if ascii { " * " } else { " ● " },
                        Style::default()
                            .fg(p.panel_selected_fg)
                            .bg(p.panel_selected_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        "Yes, save to settings.yml",
                        Style::default()
                            .fg(p.panel_selected_fg)
                            .bg(p.panel_selected_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                ],
            );
            paint_row_buf(
                buf,
                Rect::new(box_inner.x, box_inner.y + 3, box_inner.width, 1),
                p.ask_bg,
                vec![
                    Span::styled(
                        if ascii { " o " } else { " ○ " },
                        Style::default().fg(p.muted).bg(p.ask_bg),
                    ),
                    Span::styled(
                        "Keep preview only",
                        Style::default().fg(p.text).bg(p.ask_bg),
                    ),
                ],
            );
        }
        y += 6;
    }

    // 3. Retry Notice Box (3 rows, matching the shared retry notice)
    if inner_w >= 16 && y + 4 <= end {
        y = y.saturating_add(1);
        let retry_rect = Rect::new(inner_x, y, inner_w, 3);
        buf.set_style(retry_rect, Style::default().bg(p.md_bg).fg(p.text));
        let accent = Style::default().fg(p.accent).bg(p.md_bg);
        let block = Block::bordered()
            .border_style(accent)
            .title(Line::styled(" Retrying ", accent));
        let inner = block.inner(retry_rect);
        block.render(retry_rect, buf);
        if inner.height >= 1 && inner.width >= 4 {
            paint_row_buf(
                buf,
                inner,
                p.md_bg,
                vec![Span::styled(
                    " attempt 2 failed: rate limit; retrying in 4s · Esc cancels",
                    Style::default().fg(p.text).bg(p.md_bg),
                )],
            );
        }
        y += 3;
    }

    // 4. Welcome Card Preview (4 rows)
    if inner_w >= 16 && y + 5 <= end {
        y = y.saturating_add(1);
        let card_rect = Rect::new(inner_x, y, inner_w, 4);
        buf.set_style(
            card_rect,
            Style::default().bg(p.welcome_card_bg).fg(p.welcome_muted),
        );
        let brand_icon = statusline::app_icon(icons);
        paint_row_buf(
            buf,
            Rect::new(card_rect.x, card_rect.y, card_rect.width, 1),
            p.welcome_card_bg,
            vec![
                Span::styled(
                    format!("  {brand_icon} "),
                    Style::default()
                        .fg(p.welcome_first)
                        .bg(p.welcome_card_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "PP ",
                    Style::default()
                        .fg(p.welcome_wordmark)
                        .bg(p.welcome_card_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "Paper Plane",
                    Style::default().fg(p.welcome_second).bg(p.welcome_card_bg),
                ),
                Span::styled(
                    " · Welcome Card",
                    Style::default().fg(p.welcome_muted).bg(p.welcome_card_bg),
                ),
            ],
        );
        paint_row_buf(
            buf,
            Rect::new(card_rect.x, card_rect.y + 1, card_rect.width, 1),
            p.welcome_card_bg,
            vec![Span::styled(
                format!(
                    "  {}",
                    "─".repeat(usize::from(card_rect.width).saturating_sub(4))
                ),
                Style::default()
                    .fg(p.welcome_separator)
                    .bg(p.welcome_card_bg),
            )],
        );
        paint_row_buf(
            buf,
            Rect::new(card_rect.x, card_rect.y + 2, card_rect.width, 1),
            p.welcome_card_bg,
            vec![
                Span::styled(
                    "  /setting ",
                    Style::default().fg(p.accent).bg(p.welcome_card_bg),
                ),
                Span::styled(
                    "Configure  │  ",
                    Style::default().fg(p.welcome_muted).bg(p.welcome_card_bg),
                ),
                Span::styled(
                    "/plan ",
                    Style::default().fg(p.plan_mode).bg(p.welcome_card_bg),
                ),
                Span::styled(
                    "Plan mode  │  ",
                    Style::default().fg(p.welcome_muted).bg(p.welcome_card_bg),
                ),
                Span::styled(
                    "Ctrl+O ",
                    Style::default().fg(p.added).bg(p.welcome_card_bg),
                ),
                Span::styled(
                    "Toggle tools",
                    Style::default().fg(p.welcome_muted).bg(p.welcome_card_bg),
                ),
            ],
        );
        paint_row_buf(
            buf,
            Rect::new(card_rect.x, card_rect.y + 3, card_rect.width, 1),
            p.welcome_card_bg,
            vec![
                Span::styled(
                    "  MCP: memory connected (42ms) ",
                    Style::default().fg(p.welcome_muted).bg(p.welcome_card_bg),
                ),
                Span::styled(
                    if ascii { "+" } else { "✓" },
                    Style::default().fg(p.added).bg(p.welcome_card_bg),
                ),
                Span::styled(
                    "  ·  offline ",
                    Style::default().fg(p.welcome_muted).bg(p.welcome_card_bg),
                ),
                Span::styled(
                    if ascii { "x" } else { "✗" },
                    Style::default().fg(p.removed).bg(p.welcome_card_bg),
                ),
            ],
        );
        y += 4;
    }

    y = y.saturating_add(1);

    // 5. Icons, Effort, Modes, Picker & Palette Reference (6 rows)
    push_section_title(buf, &mut y, "Icons, Modes & Palette");
    if y < end {
        let mut tool_spans = vec![Span::styled("Tools   ", Style::default().fg(p.muted))];
        for (idx, (tool, color)) in [
            ("read", p.read_title),
            ("rg", p.search_title),
            ("glob", p.glob_title),
            ("edit", p.edit_title),
            ("write", p.write_title),
            ("bash", p.shell_title),
            ("eval", p.eval_py_title),
            ("mcp__srv__run", p.mcp_title),
        ]
        .into_iter()
        .enumerate()
        {
            if idx > 0 {
                tool_spans.push(Span::raw(" "));
            }
            let label = if tool.starts_with("mcp__") {
                "MCP".into()
            } else {
                transcript_style::tool_label(tool)
            };
            tool_spans.push(Span::styled(
                format!("{} ", transcript_style::tool_icon_for(tool, icons)),
                Style::default().fg(color),
            ));
            tool_spans.push(Span::styled(label, Style::default().fg(p.activity)));
        }
        paint_row_buf(buf, Rect::new(inner_x, y, inner_w, 1), p.md_bg, tool_spans);
        y += 1;
    }
    if y < end {
        let mut effort_spans = vec![Span::styled("Effort  ", Style::default().fg(p.muted))];
        for (idx, level) in ThinkLevel::ALL.into_iter().enumerate() {
            if idx > 0 {
                effort_spans.push(Span::raw("  "));
            }
            let active = level == ThinkLevel::High;
            let icon_style = if active {
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(p.status_model)
            };
            let text_style = if active {
                Style::default().fg(p.text).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(p.muted)
            };
            effort_spans.push(Span::styled(
                format!("{} ", transcript_style::think_icon_for(level, icons)),
                icon_style,
            ));
            effort_spans.push(Span::styled(level.as_str(), text_style));
        }
        paint_row_buf(
            buf,
            Rect::new(inner_x, y, inner_w, 1),
            p.md_bg,
            effort_spans,
        );
        y += 1;
    }
    if y < end {
        let plan_icon = statusline::plan_icon(icons);
        let perm_icon = statusline::permission_icon(icons);
        paint_row_buf(
            buf,
            Rect::new(inner_x, y, inner_w, 1),
            p.md_bg,
            vec![
                Span::styled("Modes   ", Style::default().fg(p.muted)),
                Span::styled(
                    format!("{plan_icon} Plan"),
                    Style::default()
                        .fg(p.plan_mode)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" · ", Style::default().fg(p.dim)),
                Span::styled(
                    "! Shell",
                    Style::default()
                        .fg(p.shell_mode)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" · ", Style::default().fg(p.dim)),
                Span::styled(
                    format!("{perm_icon} Ask"),
                    Style::default()
                        .fg(p.status_input)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" · ", Style::default().fg(p.dim)),
                Span::styled(
                    format!("{perm_icon} Approve"),
                    Style::default()
                        .fg(p.plan_mode)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" · ", Style::default().fg(p.dim)),
                Span::styled(
                    format!("{perm_icon} Full"),
                    Style::default()
                        .fg(p.error_border)
                        .add_modifier(Modifier::BOLD),
                ),
            ],
        );
        y += 1;
    }
    if y < end {
        let star = match icons {
            IconMode::Nerd => "\u{f005}",
            IconMode::Unicode => "★",
            IconMode::Ascii => "*",
        };
        paint_row_buf(
            buf,
            Rect::new(inner_x, y, inner_w, 1),
            p.md_bg,
            vec![
                Span::styled("Picker  ", Style::default().fg(p.muted)),
                Span::styled(
                    format!("{star} Favorite"),
                    Style::default().fg(p.menu_favorite),
                ),
                Span::styled(" · ", Style::default().fg(p.dim)),
                Span::styled("Current", Style::default().fg(p.menu_current_model)),
                Span::styled(" · ", Style::default().fg(p.dim)),
                Span::styled("Default", Style::default().fg(p.menu_default_model)),
                Span::styled(" · ", Style::default().fg(p.dim)),
                Span::styled("Selected", Style::default().fg(p.menu_selected)),
                Span::styled(" · ", Style::default().fg(p.dim)),
                Span::styled("@file", Style::default().fg(p.menu_file_selected)),
            ],
        );
        y += 1;
    }
    if y < end {
        paint_row_buf(
            buf,
            Rect::new(inner_x, y, inner_w, 1),
            p.md_bg,
            vec![
                Span::styled("Tokens  ", Style::default().fg(p.muted)),
                Span::styled("██ ", Style::default().fg(p.accent)),
                Span::styled("accent ", Style::default().fg(p.muted)),
                Span::styled("██ ", Style::default().fg(p.added)),
                Span::styled("added ", Style::default().fg(p.muted)),
                Span::styled("██ ", Style::default().fg(p.removed)),
                Span::styled("removed ", Style::default().fg(p.muted)),
                Span::styled("██ ", Style::default().fg(p.link)),
                Span::styled("link ", Style::default().fg(p.muted)),
                Span::styled("██ ", Style::default().fg(p.md_code)),
                Span::styled("code ", Style::default().fg(p.muted)),
                Span::styled("██ ", Style::default().fg(p.md_strong)),
                Span::styled("strong", Style::default().fg(p.muted)),
            ],
        );
    }
}
