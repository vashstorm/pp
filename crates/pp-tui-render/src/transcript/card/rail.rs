use super::super::*;
use super::{anatomy, glyphs};

pub(super) fn paint_chrome(
    entry: &TranscriptEntry,
    line: &LayoutLine,
    ctx: super::RowCtx,
    row: u16,
    area: Rect,
    buffer: &mut Buffer,
) {
    let icons = crate::theme::current_icons();
    let g = glyphs::for_style(pp_config::config::ToolStyle::Rail, icons);
    let metrics = super::styled::metrics(pp_config::config::ToolStyle::Rail, area.width);
    let rail_color = match entry.status {
        EntryStatus::Failed => palette::removed(),
        EntryStatus::Running => palette::accent(),
        EntryStatus::Complete => palette::tool_border(),
    };
    let rail_style = Style::default().fg(rail_color);
    let mut left_pad = " ".repeat(usize::from(area.width >= 10));

    match line.source() {
        Some(Source::Top) => {
            let (status_glyph, status_color, _) = anatomy::status_info(entry, icons);
            let node = if entry.is_file_read() {
                g.read_group
            } else {
                g.dot
            };
            let node_color = if entry.status == EntryStatus::Complete {
                anatomy::tool_accent_color(entry)
            } else {
                status_color
            };
            let label = anatomy::tool_label(entry);
            let mcp = label == palette::MCP_LABEL;
            let (subject, meta) = anatomy::subject_and_meta(entry, icons, None);
            let mut left = Vec::new();
            if !left_pad.is_empty() {
                left.push(Span::raw(std::mem::take(&mut left_pad)));
            }
            left.extend([
                Span::styled(
                    format!("{node} "),
                    Style::default().fg(node_color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    label,
                    Style::default()
                        .fg(anatomy::tool_accent_color(entry))
                        .add_modifier(Modifier::BOLD),
                ),
            ]);
            if !subject.is_empty() && !mcp {
                left.push(Span::raw("  "));
            }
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
                let is_last = idx + 1 == entry.read_group.len() && ctx.index + 1 == ctx.total;
                let marker = if is_last { g.last } else { g.rail };
                let mut lead = Vec::new();
                if area.width >= 10 {
                    lead.push(Span::raw(" "));
                }
                lead.push(Span::styled(format!("{marker:<2}"), rail_style));
                let right = if item.meta.is_empty() {
                    Vec::new()
                } else {
                    vec![Span::styled(
                        item.meta.clone(),
                        Style::default().fg(palette::activity()),
                    )]
                };
                let frame = super::styled::RowFrame {
                    row,
                    area,
                    buffer,
                    right_gutter: metrics.right_gutter,
                    bg: None,
                };
                super::styled::render_read_item_row(frame, lead, item.path.clone(), right);
            }
        }
        Some(Source::Divider) => {
            let lead = if area.width >= 10 {
                format!(" {} ", g.rail)
            } else {
                format!("{} ", g.rail)
            };
            let frame = super::styled::RowFrame {
                row,
                area,
                buffer,
                right_gutter: metrics.right_gutter,
                bg: None,
            };
            super::styled::render_divider_row(
                frame,
                Span::styled(lead, rail_style),
                g.rule,
                " Output ",
                palette::muted(),
            );
        }
        Some(Source::Bottom) => {
            let lead = if area.width >= 10 {
                format!(" {} ", g.rail_end)
            } else {
                format!("{} ", g.rail_end)
            };
            let frame = super::styled::RowFrame {
                row,
                area,
                buffer,
                right_gutter: metrics.right_gutter,
                bg: None,
            };
            super::styled::render_footer_row(frame, Span::styled(lead, rail_style), entry);
        }
        _ => {
            let is_last = ctx.index + 1 == ctx.total;
            let glyph = if is_last { g.last.trim_end() } else { g.rail };
            let prefix = if area.width >= 10 {
                format!(" {glyph}")
            } else {
                glyph.to_owned()
            };
            Span::styled(prefix, rail_style).render(
                Rect::new(area.x, row, metrics.left_gutter.min(area.width), 1),
                buffer,
            );
        }
    }
}
