use super::super::*;
use super::{anatomy, glyphs};

fn format_tag(label: &str) -> String {
    let chars: Vec<char> = label.chars().collect();
    if chars.len() <= 6 {
        format!("{label:<7}")
    } else {
        let mut s: String = chars[..5].iter().collect();
        s.push('…');
        s.push(' ');
        s
    }
}

pub(super) fn paint_chrome(
    entry: &TranscriptEntry,
    line: &LayoutLine,
    ctx: super::RowCtx,
    row: u16,
    area: Rect,
    buffer: &mut Buffer,
) {
    let icons = crate::theme::current_icons();
    let g = glyphs::for_style(pp_config::config::ToolStyle::Ledger, icons);
    let metrics = super::styled::metrics(pp_config::config::ToolStyle::Ledger, area.width);
    let accent = if entry.status == EntryStatus::Failed {
        palette::removed()
    } else {
        anatomy::tool_accent_color(entry)
    };
    let indent = " ".repeat(usize::from(metrics.left_gutter));
    let wide = area.width >= 16;

    match line.source() {
        Some(Source::Top) => {
            let (status_glyph, status_color, _) = anatomy::status_info(entry, icons);
            let label = anatomy::tool_label(entry);
            let (subject, meta) = anatomy::subject_and_meta(entry, icons, None);
            let mut left = Vec::new();
            if wide {
                left.push(Span::raw(" "));
            }
            let tag = if label == palette::MCP_LABEL {
                label
            } else if wide {
                format_tag(&label)
            } else {
                format!("{label} ")
            };
            left.push(Span::styled(
                tag,
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            ));
            left.extend(subject);
            let frame = super::styled::RowFrame {
                row,
                area,
                buffer,
                right_gutter: metrics.right_gutter,
                bg: None,
            };
            super::styled::render_header_row(frame, left, &meta, status_glyph, status_color);
        }
        Some(Source::ReadItem(idx)) => {
            if let Some(item) = entry.read_group.get(idx) {
                let (status_glyph, status_color) = match item.status {
                    EntryStatus::Running => (item.clock, palette::accent()),
                    EntryStatus::Complete => (palette::done_icon(icons), palette::added()),
                    EntryStatus::Failed => (palette::fail_icon(icons), palette::removed()),
                };
                let mut right = Vec::new();
                if !item.meta.is_empty() {
                    let meta_color = match item.status {
                        EntryStatus::Running => palette::accent(),
                        EntryStatus::Failed => palette::removed(),
                        EntryStatus::Complete => palette::activity(),
                    };
                    right.push(Span::styled(
                        format!("{}  ", item.meta),
                        Style::default().fg(meta_color),
                    ));
                }
                right.push(Span::styled(
                    status_glyph,
                    Style::default()
                        .fg(status_color)
                        .add_modifier(Modifier::BOLD),
                ));
                let frame = super::styled::RowFrame {
                    row,
                    area,
                    buffer,
                    right_gutter: metrics.right_gutter,
                    bg: None,
                };
                super::styled::render_read_item_row(
                    frame,
                    vec![Span::raw(indent)],
                    item.path.clone(),
                    right,
                );
            }
        }
        Some(Source::Divider) => {
            if ctx.index == 1 {
                let lead = if wide { " " } else { "" };
                let avail = usize::from(area.width.saturating_sub(metrics.right_gutter))
                    .saturating_sub(lead.len());
                let spans = vec![
                    Span::raw(lead),
                    Span::styled(
                        g.rule.repeat(avail),
                        Style::default().fg(crate::theme::palette().panel_border),
                    ),
                ];
                Line::from(spans).render(Rect::new(area.x, row, area.width, 1), buffer);
            } else {
                let frame = super::styled::RowFrame {
                    row,
                    area,
                    buffer,
                    right_gutter: metrics.right_gutter,
                    bg: None,
                };
                super::styled::render_divider_row(
                    frame,
                    Span::raw(indent),
                    g.rule,
                    " output ",
                    palette::muted(),
                );
            }
        }
        Some(Source::Bottom) => {
            let frame = super::styled::RowFrame {
                row,
                area,
                buffer,
                right_gutter: metrics.right_gutter,
                bg: None,
            };
            super::styled::render_footer_row(frame, Span::raw(indent), entry);
        }
        _ => {}
    }
}
