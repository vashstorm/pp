use super::super::*;
use super::{anatomy, glyphs, tone};

pub(super) fn paint_chrome(
    entry: &TranscriptEntry,
    line: &LayoutLine,
    _ctx: super::RowCtx,
    row: u16,
    area: Rect,
    buffer: &mut Buffer,
) {
    let p = crate::theme::palette();
    let icons = crate::theme::current_icons();
    let g = glyphs::for_style(pp_config::config::ToolStyle::Slab, icons);
    let metrics = super::styled::metrics(pp_config::config::ToolStyle::Slab, area.width);
    let failed = entry.status == EntryStatus::Failed;
    let accent = if failed {
        palette::removed()
    } else {
        anatomy::tool_accent_color(entry)
    };
    let body_bg = tone::slab_body_bg(p);
    let header_bg = tone::slab_header_bg(p, failed);
    let bar_pad = if area.width >= 10 { "  " } else { " " };

    match line.source() {
        Some(Source::Top) => {
            buffer.set_style(
                Rect::new(area.x, row, area.width, 1),
                Style::default().bg(header_bg),
            );
            let (status_glyph, status_color, _) = anatomy::status_info(entry, icons);
            let icon = anatomy::tool_glyph(entry, icons);
            let label = anatomy::tool_label(entry);
            let mcp = label == palette::MCP_LABEL;
            let (subject, meta) = anatomy::subject_and_meta(entry, icons, None);
            let mut left = vec![
                Span::styled(
                    format!("{}{bar_pad}", g.bar),
                    Style::default().fg(accent).bg(header_bg),
                ),
                Span::styled(
                    format!("{icon} "),
                    Style::default()
                        .fg(accent)
                        .bg(header_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    label,
                    Style::default()
                        .fg(accent)
                        .bg(header_bg)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            if !subject.is_empty() && !mcp {
                left.push(Span::styled("  ", Style::default().bg(header_bg)));
            }
            for span in subject {
                left.push(Span::styled(span.content, span.style.bg(header_bg)));
            }
            let frame = super::styled::RowFrame {
                row,
                area,
                buffer,
                right_gutter: metrics.right_gutter,
                bg: Some(header_bg),
            };
            super::styled::render_header_row(frame, left, &meta, status_glyph, status_color);
        }
        Some(Source::ReadItem(idx)) => {
            if let Some(item) = entry.read_group.get(idx) {
                let right = if item.meta.is_empty() {
                    Vec::new()
                } else {
                    vec![Span::styled(
                        item.meta.clone(),
                        Style::default().fg(palette::activity()).bg(body_bg),
                    )]
                };
                let frame = super::styled::RowFrame {
                    row,
                    area,
                    buffer,
                    right_gutter: metrics.right_gutter,
                    bg: Some(body_bg),
                };
                super::styled::render_read_item_row(
                    frame,
                    vec![Span::styled(
                        format!("{}{bar_pad}", g.bar),
                        Style::default().fg(accent).bg(body_bg),
                    )],
                    item.path.clone(),
                    right,
                );
            }
        }
        Some(Source::Divider) => {
            let frame = super::styled::RowFrame {
                row,
                area,
                buffer,
                right_gutter: metrics.right_gutter,
                bg: Some(body_bg),
            };
            super::styled::render_divider_row(
                frame,
                Span::styled(
                    format!("{}{bar_pad}", g.bar),
                    Style::default().fg(accent).bg(body_bg),
                ),
                g.rule,
                " Output ",
                palette::muted(),
            );
        }
        Some(Source::Bottom) => {
            let frame = super::styled::RowFrame {
                row,
                area,
                buffer,
                right_gutter: metrics.right_gutter,
                bg: Some(body_bg),
            };
            super::styled::render_footer_row(
                frame,
                Span::styled(
                    format!("{}{bar_pad}", g.bar),
                    Style::default().fg(accent).bg(body_bg),
                ),
                entry,
            );
        }
        _ => {
            Span::styled(g.bar, Style::default().fg(accent).bg(body_bg))
                .render(Rect::new(area.x, row, 1, 1), buffer);
        }
    }
}
