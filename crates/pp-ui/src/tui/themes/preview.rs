use super::{tools_preview::AppearanceGuard, *};
use crate::tui::{statusline, transcript::Transcript, transcript_style};
use pp_core::{events::AgentEvent, model::ThinkLevel};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Scrollbar, ScrollbarOrientation, ScrollbarState, Widget},
};
use std::time::Duration;

#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    p: &Palette,
    appearance: Appearance,
    ascii: bool,
    category: Category,
    scroll: &mut PreviewScroll,
    cache: &mut Option<PreviewCache>,
) {
    if area.width < 12 || area.height < 4 {
        scroll.total = 0;
        scroll.visible = 0;
        return;
    }

    let margin = u16::from(area.width >= 24);
    let viewport = Rect::new(
        area.x + margin,
        area.y + 1,
        area.width.saturating_sub(margin * 2),
        area.height.saturating_sub(1),
    );
    if viewport.width < 8 || viewport.height < 2 {
        scroll.total = 0;
        scroll.visible = 0;
        return;
    }
    frame
        .buffer_mut()
        .set_style(viewport, Style::default().bg(p.md_bg).fg(p.md_text));

    let total_h = viewport.height;
    let bottom_h = if total_h >= 15 {
        3
    } else if total_h >= 11 {
        2
    } else if total_h >= 3 {
        1
    } else {
        0
    };
    let body_h = total_h.saturating_sub(bottom_h);
    match bottom_h {
        3 => {
            draw_input_metrics_bar(
                frame,
                Rect::new(viewport.x, viewport.bottom() - 3, viewport.width, 1),
                p,
                appearance.icons,
            );
            draw_input_prompt_bar(
                frame,
                Rect::new(viewport.x, viewport.bottom() - 2, viewport.width, 1),
                p,
                ascii,
            );
            draw_status_bar(
                frame,
                Rect::new(viewport.x, viewport.bottom() - 1, viewport.width, 1),
                p,
                appearance.icons,
            );
        }
        2 => {
            draw_input_metrics_bar(
                frame,
                Rect::new(viewport.x, viewport.bottom() - 2, viewport.width, 1),
                p,
                appearance.icons,
            );
            draw_status_bar(
                frame,
                Rect::new(viewport.x, viewport.bottom() - 1, viewport.width, 1),
                p,
                appearance.icons,
            );
        }
        1 => {
            draw_status_bar(
                frame,
                Rect::new(viewport.x, viewport.bottom() - 1, viewport.width, 1),
                p,
                appearance.icons,
            );
        }
        _ => {}
    }

    let body = Rect::new(viewport.x, viewport.y, viewport.width, body_h);
    if !body.is_empty() {
        let needs_rebuild = !cache.as_ref().is_some_and(|c| {
            c.category == category && c.appearance == appearance && c.width == body.width
        });
        if needs_rebuild {
            let buffer = build_theme_preview_buffer(body.width, p, appearance);
            *cache = Some(PreviewCache {
                category,
                appearance,
                width: body.width,
                buffer,
            });
        }
        let scrollbar_area =
            (margin > 0).then(|| Rect::new(area.right() - 1, body.y, 1, body.height));
        if let Some(cached) = cache.as_ref() {
            blit_scrolled_buffer(frame, body, scrollbar_area, &cached.buffer, p, scroll);
        }
    } else {
        scroll.total = 0;
        scroll.visible = 0;
    }

    draw_header_bar(
        frame,
        Rect::new(area.x, area.y, area.width, 1),
        p,
        appearance.theme.label(),
        appearance.icons.label(),
        ascii,
        Some(scroll),
    );
}

pub(super) fn blit_scrolled_buffer(
    frame: &mut Frame,
    body_area: Rect,
    scrollbar_area: Option<Rect>,
    source: &Buffer,
    p: &Palette,
    scroll: &mut PreviewScroll,
) {
    scroll.total = usize::from(source.area.height);
    scroll.visible = usize::from(body_area.height);
    scroll.clamp();

    let dst = frame.buffer_mut();
    let copy_w = body_area.width.min(source.area.width);
    for row in 0..body_area.height {
        let src_y = scroll.offset + usize::from(row);
        if src_y >= usize::from(source.area.height) {
            break;
        }
        let dst_y = body_area.y + row;
        for col in 0..copy_w {
            dst[(body_area.x + col, dst_y)] = source[(col, src_y as u16)].clone();
        }
    }

    if scroll.total > scroll.visible
        && let Some(sb_area) = scrollbar_area
    {
        let mut state = ScrollbarState::new(scroll.max_offset() + 1).position(scroll.offset);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_style(Style::default().fg(p.dim).bg(p.panel_bg))
                .thumb_style(Style::default().fg(p.panel_border).bg(p.panel_bg)),
            sb_area,
            &mut state,
        );
    }
}

fn clip_spans(spans: Vec<Span<'static>>, max_width: usize) -> Vec<Span<'static>> {
    let mut out = Vec::with_capacity(spans.len());
    let mut used = 0usize;
    for span in spans {
        let span_width = span.width();
        if used + span_width <= max_width {
            used += span_width;
            out.push(span);
            continue;
        }
        let mut clipped = String::new();
        for grapheme in span.styled_graphemes(Style::default()) {
            let gw = Span::raw(grapheme.symbol).width();
            if used + gw > max_width {
                break;
            }
            clipped.push_str(grapheme.symbol);
            used += gw;
        }
        if !clipped.is_empty() {
            out.push(Span::styled(clipped, span.style));
        }
        break;
    }
    out
}

fn paint_row(frame: &mut Frame, rect: Rect, bg: Color, spans: Vec<Span<'static>>) {
    paint_row_buf(frame.buffer_mut(), rect, bg, spans);
}

pub(super) fn paint_row_buf(buf: &mut Buffer, rect: Rect, bg: Color, spans: Vec<Span<'static>>) {
    if rect.is_empty() {
        return;
    }
    buf.set_style(rect, Style::default().bg(bg));
    if !spans.is_empty() {
        let clipped = clip_spans(spans, usize::from(rect.width));
        Line::from(clipped).render(rect, buf);
    }
}

pub(super) fn draw_header_bar(
    frame: &mut Frame,
    area: Rect,
    p: &Palette,
    primary_label: &str,
    secondary_label: &str,
    ascii: bool,
    scroll: Option<&PreviewScroll>,
) {
    let width = usize::from(area.width);
    if width < 4 {
        return;
    }
    let title_icon = if ascii { "*" } else { "\u{f09a9}" };
    let mut left = vec![
        Span::styled("─ ", Style::default().fg(p.panel_border)),
        Span::styled(
            format!("{title_icon} Live Preview"),
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", Style::default().fg(p.muted)),
        Span::styled(
            primary_label.to_owned(),
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" ({secondary_label}) "),
            Style::default().fg(p.muted),
        ),
    ];
    let left_w: usize = left.iter().map(Span::width).sum();

    let scroll_tag = scroll.and_then(|s| {
        (s.total > s.visible && s.visible > 0).then(|| {
            let first = s.offset + 1;
            let last = (s.offset + s.visible).min(s.total);
            format!(" {first}-{last}/{} ", s.total)
        })
    });

    let mut swatch = vec![Span::raw(" ")];
    for (idx, color) in p.swatch().into_iter().enumerate() {
        if idx > 0 {
            swatch.push(Span::raw(" "));
        }
        swatch.push(Span::styled("●", Style::default().fg(color)));
    }
    swatch.push(Span::styled(" ─", Style::default().fg(p.panel_border)));
    let swatch_w: usize = swatch.iter().map(Span::width).sum();

    let scroll_spans = scroll_tag.map(|tag| {
        vec![
            Span::styled(tag, Style::default().fg(p.muted)),
            Span::styled("─", Style::default().fg(p.panel_border)),
        ]
    });
    let scroll_w: usize = scroll_spans
        .as_ref()
        .map_or(0, |s| s.iter().map(Span::width).sum());

    let mut spans = if let Some(s_spans) = scroll_spans
        && left_w + scroll_w + swatch_w + 2 <= width
    {
        let fill = width - left_w - scroll_w - swatch_w;
        left.push(Span::styled(
            "─".repeat(fill),
            Style::default().fg(p.panel_border),
        ));
        left.extend(s_spans);
        left.extend(swatch);
        left
    } else if left_w + swatch_w + 2 <= width {
        let fill = width - left_w - swatch_w;
        left.push(Span::styled(
            "─".repeat(fill),
            Style::default().fg(p.panel_border),
        ));
        left.extend(swatch);
        left
    } else if left_w <= width {
        left.push(Span::styled(
            "─".repeat(width - left_w),
            Style::default().fg(p.panel_border),
        ));
        left
    } else {
        vec![
            Span::styled("─ ", Style::default().fg(p.panel_border)),
            Span::styled(
                format!("{title_icon} Live Preview "),
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
            ),
        ]
    };
    let used: usize = spans.iter().map(Span::width).sum();
    if used < width {
        spans.push(Span::styled(
            "─".repeat(width - used),
            Style::default().fg(p.panel_border),
        ));
    }
    paint_row(frame, area, p.panel_bg, spans);
}

fn build_theme_preview_buffer(width: u16, p: &Palette, appearance: Appearance) -> Buffer {
    let _guard = AppearanceGuard::push(appearance);
    let mut transcript = build_preview_transcript(appearance.theme);
    let transcript_h = transcript.measure_height_sync(width);
    let extra_h = super::widgets_preview::height(width);
    let total_h = (transcript_h + extra_h).max(1).min(usize::from(u16::MAX)) as u16;

    let buf_area = Rect::new(0, 0, width, total_h);
    let mut buffer = Buffer::empty(buf_area);
    buffer.set_style(buf_area, Style::default().bg(p.md_bg).fg(p.md_text));

    let transcript_rows = transcript_h.min(usize::from(total_h)) as u16;
    if transcript_rows > 0 {
        transcript.render_to_buffer_sync(&mut buffer, Rect::new(0, 0, width, transcript_rows), 0);
    }

    let widgets_y = transcript_rows;
    let widgets_h = total_h.saturating_sub(widgets_y);
    if widgets_h > 0 {
        super::widgets_preview::draw(
            &mut buffer,
            Rect::new(0, widgets_y, width, widgets_h),
            p,
            appearance,
        );
    }
    buffer
}

fn build_preview_transcript(theme: Theme) -> Transcript {
    let mut t = Transcript::new();

    // 1. User message bar + Edit card (both fit cleanly at scroll = 0 even on 80x24)
    t.append(
        "You",
        &format!("Apply {} & inspect src/tui/themes.rs", theme.as_str()),
    );
    super::tools_preview::add_edit_sample(&mut t, theme);

    // 2. Full Markdown showcase: heading, inline styles, blockquote, syntax-highlighted Rust code, grid table
    let md_showcase = format!(
        "# Live Theme Preview\n\
         \n\
         - **Bold**, inline `tui.theme` · https://pp.dev\n\
         \n\
         > Scroll with mouse wheel, `J`/`K`, or `Ctrl+U`/`Ctrl+D` to inspect all TUI elements.\n\
         \n\
         ```rust\n\
         fn apply_theme(mode: IconMode) -> &'static str {{\n\
             let fps = 60; // live preview\n\
             \"{}\"\n\
         }}\n\
         ```\n\
         \n\
         | Surface | Palette Key | Status |\n\
         | --- | --- | --- |\n\
         | Markdown | `md_text` | Active |\n\
         | Diff | `edit_added` | Ready |\n\
         | Eval | `eval_py_title` | Ready |",
        theme.as_str()
    );
    t.progress(AgentEvent::AssistantFinished { text: md_showcase });

    // 3. Thinking block
    t.progress(AgentEvent::ThinkingDelta {
        text:
            "Checking contrast across `md_bg`, tool card borders, diff hunks, and status metrics."
                .into(),
    });
    t.finish_markdown_streams();

    // 4. Tool cards across every major category
    super::tools_preview::add_read_group_sample(&mut t);
    super::tools_preview::add_rg_sample(&mut t);
    super::tools_preview::add_glob_sample(&mut t);
    super::tools_preview::add_bash_sample(&mut t);
    super::tools_preview::add_eval_python_sample(&mut t);
    super::tools_preview::add_eval_js_sample(&mut t, theme);
    super::tools_preview::add_write_sample(&mut t, theme);
    super::tools_preview::add_mcp_sample(&mut t);

    // 5. Runtime Notice, Error & Completion activity line
    t.append_notice(
        "Fallback",
        "Primary model failed.\nUsing fallback: openai/gpt-5 (effort high)",
    );
    t.append_error("Tool execution timed out after 30s (exit code 124).");
    t.finish_run_with_timing("Completed", Some(Duration::from_secs(4)), None);

    t
}

fn draw_input_metrics_bar(frame: &mut Frame, area: Rect, p: &Palette, selected_icons: IconMode) {
    let w = usize::from(area.width);
    if w < 8 {
        return;
    }
    let bg = p.input_status_bg;
    let sep = || Span::styled(" · ", Style::default().fg(p.dim).bg(bg));
    let speed = vec![
        Span::styled(
            format!(" {} ", statusline::speed_fast_icon(selected_icons)),
            Style::default().fg(p.status_speed).bg(bg),
        ),
        Span::styled("84.2 tok/s", Style::default().fg(p.status_speed).bg(bg)),
    ];
    let subagents = vec![Span::styled(
        format!(
            "{} 2",
            if selected_icons == IconMode::Ascii {
                "&"
            } else {
                "\u{f000e}"
            }
        ),
        Style::default().fg(p.status_subagents).bg(bg),
    )];
    let ctx = vec![
        Span::styled(
            format!("{} ", statusline::context_icon(selected_icons)),
            Style::default().fg(p.status_context).bg(bg),
        ),
        Span::styled("32%/128K", Style::default().fg(p.status_context).bg(bg)),
    ];
    let io = vec![
        Span::styled(
            format!("{} ", statusline::io_icon(selected_icons)),
            Style::default().fg(p.status_input).bg(bg),
        ),
        Span::styled("12K", Style::default().fg(p.status_input).bg(bg)),
        Span::styled("/", Style::default().fg(p.dim).bg(bg)),
        Span::styled("4K", Style::default().fg(p.status_output).bg(bg)),
    ];
    let cache = vec![Span::styled(
        format!(
            "{} 8K",
            if selected_icons == IconMode::Ascii {
                "R"
            } else {
                "\u{f0c7}"
            }
        ),
        Style::default().fg(p.status_cache_read).bg(bg),
    )];
    let cost = vec![
        Span::styled(
            format!("{} ", statusline::cost_icon(selected_icons)),
            Style::default().fg(p.status_cost).bg(bg),
        ),
        Span::styled("0.14 ", Style::default().fg(p.status_cost).bg(bg)),
    ];

    // Keep at least 4 border characters; degrade group by group when the width is short.
    let candidates: [Vec<Span<'static>>; 4] = [
        [
            speed.clone(),
            vec![sep()],
            subagents,
            vec![sep()],
            ctx.clone(),
            vec![sep()],
            io.clone(),
            vec![sep()],
            cache,
            vec![sep()],
            cost.clone(),
        ]
        .concat(),
        [
            speed.clone(),
            vec![sep()],
            ctx.clone(),
            vec![sep()],
            io,
            vec![sep()],
            cost.clone(),
        ]
        .concat(),
        [speed, vec![sep()], ctx.clone(), vec![sep()], cost].concat(),
        [vec![Span::raw(" ")], ctx, vec![Span::raw(" ")]].concat(),
    ];
    let border = Style::default().fg(p.status_accent);
    for metrics in candidates {
        let mw: usize = metrics.iter().map(Span::width).sum();
        if mw + 5 <= w {
            let mut spans = vec![Span::styled("─".repeat(w - mw - 1), border)];
            spans.extend(metrics);
            spans.push(Span::styled("─", border));
            paint_row(frame, area, p.md_bg, spans);
            return;
        }
    }
    paint_row(
        frame,
        area,
        p.md_bg,
        vec![Span::styled("─".repeat(w), border)],
    );
}

fn draw_input_prompt_bar(frame: &mut Frame, area: Rect, p: &Palette, ascii: bool) {
    if area.is_empty() {
        return;
    }
    // Use `›` (or `>` in ASCII) rather than `❯` so the embedded preview prompt stays distinct from the active settings-pane focus cursor.
    let prompt = if ascii { " > " } else { " › " };
    paint_row(
        frame,
        area,
        p.md_bg,
        vec![
            Span::styled(
                prompt,
                Style::default()
                    .fg(p.status_accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("Refine preview ", Style::default().fg(p.text)),
            Span::styled(
                "@src/tui/themes.rs",
                Style::default()
                    .fg(p.attachment_color)
                    .add_modifier(Modifier::BOLD),
            ),
        ],
    );
}

fn draw_status_bar(frame: &mut Frame, area: Rect, p: &Palette, selected_icons: IconMode) {
    let w = usize::from(area.width);
    if w == 0 {
        return;
    }
    let bg = p.input_status_bg;
    let sep = || Span::styled(" · ", Style::default().fg(p.dim).bg(bg));
    let ascii = selected_icons == IconMode::Ascii;
    let app_icon = statusline::app_icon(selected_icons);
    let model_icon = statusline::model_icon(selected_icons);
    let dir_icon = statusline::directory_icon(selected_icons);
    let git_icon = statusline::git_icon(selected_icons);
    let perm_icon = if ascii { "!" } else { "\u{ed25}" };
    let plan_icon = if ascii { "P" } else { "\u{f0132}" };
    let think_high = transcript_style::think_icon_for(ThinkLevel::High, selected_icons);

    let head = vec![
        Span::styled(
            format!(" {app_icon}"),
            Style::default()
                .fg(p.status_accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        sep(),
        Span::styled(
            format!("{model_icon} gpt-5"),
            Style::default()
                .fg(p.status_model)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        sep(),
        Span::styled(
            format!("{think_high} high"),
            Style::default()
                .fg(p.status_model)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    let perm = vec![
        sep(),
        Span::styled(
            format!("{perm_icon} Ask for approval"),
            Style::default()
                .fg(p.status_input)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    let plan = vec![
        sep(),
        Span::styled(
            format!("{plan_icon} Plan"),
            Style::default()
                .fg(p.plan_mode)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    let dir = vec![
        sep(),
        Span::styled(
            format!("{dir_icon} ~/pp"),
            Style::default().fg(p.status_directory).bg(bg),
        ),
    ];
    let git = vec![
        sep(),
        Span::styled(
            format!("{git_icon} main* "),
            Style::default().fg(p.status_git).bg(bg),
        ),
    ];

    let sum_w = |parts: &[&Vec<Span<'static>>]| -> usize {
        parts
            .iter()
            .flat_map(|v| v.iter())
            .map(Span::width)
            .sum::<usize>()
    };
    let spans = if sum_w(&[&head, &perm, &plan, &dir, &git]) <= w {
        head.into_iter()
            .chain(perm)
            .chain(plan)
            .chain(dir)
            .chain(git)
            .collect()
    } else if sum_w(&[&head, &perm, &dir, &git]) <= w {
        head.into_iter().chain(perm).chain(dir).chain(git).collect()
    } else if sum_w(&[&head, &dir, &git]) <= w {
        head.into_iter().chain(dir).chain(git).collect()
    } else if sum_w(&[&head, &dir]) <= w {
        head.into_iter().chain(dir).collect()
    } else {
        head
    };
    paint_row(frame, area, bg, spans);
}
