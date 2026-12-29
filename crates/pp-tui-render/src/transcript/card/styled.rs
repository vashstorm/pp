use super::super::*;
use super::{badge, hanging, ledger, rail, slab};
use pp_config::config::ToolStyle;

#[derive(Clone, Copy)]
pub(super) struct Metrics {
    pub left_gutter: u16,
    pub right_gutter: u16,
}

impl Metrics {
    pub(super) fn padding(self) -> u16 {
        self.left_gutter + self.right_gutter
    }
}

pub(super) fn metrics(style: ToolStyle, width: u16) -> Metrics {
    match style {
        ToolStyle::Classic | ToolStyle::Classic2 => Metrics {
            left_gutter: 2,
            right_gutter: 0,
        },
        ToolStyle::Rail | ToolStyle::Slab | ToolStyle::Badge => {
            if width < 10 {
                Metrics {
                    left_gutter: 2,
                    right_gutter: 0,
                }
            } else {
                Metrics {
                    left_gutter: 3,
                    right_gutter: 1,
                }
            }
        }
        ToolStyle::Hanging => {
            if width < 10 {
                Metrics {
                    left_gutter: 2,
                    right_gutter: 0,
                }
            } else {
                Metrics {
                    left_gutter: 4,
                    right_gutter: 1,
                }
            }
        }
        ToolStyle::Ledger => {
            if width < 16 {
                Metrics {
                    left_gutter: 2,
                    right_gutter: 0,
                }
            } else {
                Metrics {
                    left_gutter: 8,
                    right_gutter: 1,
                }
            }
        }
    }
}

fn has_important_footer(entry: &TranscriptEntry) -> bool {
    if !entry.footer_warning.is_empty() {
        return true;
    }
    entry.footer.split(" · ").any(|seg| {
        let seg = seg.trim();
        seg.starts_with("Artifact:") || seg.starts_with('#') || seg == "reset"
    })
}

pub(super) fn build_layout(
    style: ToolStyle,
    entry: &mut TranscriptEntry,
    width: u16,
) -> Vec<LayoutLine> {
    let border = |source| LayoutLine {
        content: LayoutContent::Source {
            source,
            range: 0..0,
            title_end: false,
        },
        height: 1,
    };

    let mut lines = vec![border(Source::Top)];
    let (input_lines, output_lines) =
        entry.collect_non_classic_sections(width, style == ToolStyle::Hanging);

    let has_input = !input_lines.is_empty();
    let has_output = !output_lines.is_empty();
    let has_body = has_input || has_output;
    let has_footer = match style {
        ToolStyle::Hanging if entry.kind != EntryKind::Bash => has_important_footer(entry),
        _ => !entry.footer.is_empty() || !entry.footer_warning.is_empty(),
    };

    if style == ToolStyle::Ledger && (has_body || has_footer) {
        lines.push(border(Source::Divider));
    }

    if has_input {
        lines.extend(input_lines);
    }

    if has_input && has_output {
        lines.push(border(Source::Divider));
    }

    if has_output {
        lines.extend(output_lines);
    }

    if has_footer {
        lines.push(border(Source::Bottom));
    }

    lines
}

pub(super) fn paint_chrome(
    style: ToolStyle,
    entry: &TranscriptEntry,
    line: &LayoutLine,
    ctx: super::RowCtx,
    row: u16,
    area: Rect,
    buffer: &mut Buffer,
) {
    match style {
        ToolStyle::Classic | ToolStyle::Classic2 => unreachable!(),
        ToolStyle::Rail => rail::paint_chrome(entry, line, ctx, row, area, buffer),
        ToolStyle::Slab => slab::paint_chrome(entry, line, ctx, row, area, buffer),
        ToolStyle::Badge => badge::paint_chrome(entry, line, ctx, row, area, buffer),
        ToolStyle::Hanging => hanging::paint_chrome(entry, line, ctx, row, area, buffer),
        ToolStyle::Ledger => ledger::paint_chrome(entry, line, ctx, row, area, buffer),
    }
}

pub(super) fn text_target(
    style: ToolStyle,
    line: &LayoutLine,
    area_width: u16,
) -> Option<(u16, u16)> {
    if matches!(
        line.source(),
        Some(Source::Top | Source::Divider | Source::Bottom | Source::ReadItem(_))
    ) {
        return None;
    }
    let m = metrics(style, area_width);
    let pad = m.padding();
    if area_width <= pad {
        return Some((0, area_width));
    }
    Some((m.left_gutter, area_width - pad))
}

fn with_bg(style: Style, bg: Option<Color>) -> Style {
    match bg {
        Some(bg) => style.bg(bg),
        None => style,
    }
}

pub(super) struct RowFrame<'a> {
    pub row: u16,
    pub area: Rect,
    pub buffer: &'a mut Buffer,
    pub right_gutter: u16,
    pub bg: Option<Color>,
}

pub(super) fn render_header_row(
    frame: RowFrame<'_>,
    left: Vec<Span<'static>>,
    meta: &str,
    status_glyph: &'static str,
    status_color: Color,
) {
    let mut right = Vec::new();
    if !meta.is_empty() {
        right.push(Span::styled(
            format!("{meta}  "),
            with_bg(Style::default().fg(palette::muted()), frame.bg),
        ));
    }
    right.push(Span::styled(
        status_glyph,
        with_bg(
            Style::default()
                .fg(status_color)
                .add_modifier(Modifier::BOLD),
            frame.bg,
        ),
    ));
    let content_w = usize::from(frame.area.width.saturating_sub(frame.right_gutter));
    let composed = super::anatomy::compose_header(left, right, content_w, frame.bg);
    Line::from(composed).render(
        Rect::new(frame.area.x, frame.row, frame.area.width, 1),
        frame.buffer,
    );
}

pub(super) fn render_read_item_row(
    frame: RowFrame<'_>,
    lead: Vec<Span<'static>>,
    path: String,
    right: Vec<Span<'static>>,
) {
    let mut left = lead;
    left.push(Span::styled(
        path,
        with_bg(Style::default().fg(palette::accent()), frame.bg),
    ));
    let content_w = usize::from(frame.area.width.saturating_sub(frame.right_gutter));
    let composed = super::anatomy::compose_header(left, right, content_w, frame.bg);
    Line::from(composed).render(
        Rect::new(frame.area.x, frame.row, frame.area.width, 1),
        frame.buffer,
    );
}

pub(super) fn render_divider_row(
    frame: RowFrame<'_>,
    lead: Span<'static>,
    rule: &str,
    label_text: &str,
    label_color: Color,
) {
    let lead_w = lead.width();
    let avail =
        usize::from(frame.area.width.saturating_sub(frame.right_gutter)).saturating_sub(lead_w);
    let mut spans = vec![lead];
    let dim_style = with_bg(Style::default().fg(palette::dim()), frame.bg);
    if avail > 10 {
        let label = format!("{}{label_text}", rule.repeat(2));
        let rest = avail.saturating_sub(Line::raw(&label).width());
        spans.push(Span::styled(
            label,
            with_bg(Style::default().fg(label_color), frame.bg),
        ));
        spans.push(Span::styled(rule.repeat(rest), dim_style));
    } else {
        spans.push(Span::styled(rule.repeat(avail), dim_style));
    }
    Line::from(spans).render(
        Rect::new(frame.area.x, frame.row, frame.area.width, 1),
        frame.buffer,
    );
}

pub(super) fn render_footer_row(frame: RowFrame<'_>, lead: Span<'static>, entry: &TranscriptEntry) {
    let lead_w = lead.width();
    let avail =
        usize::from(frame.area.width.saturating_sub(frame.right_gutter)).saturating_sub(lead_w);
    let mut spans = vec![lead];
    spans.extend(super::anatomy::footer_spans(entry, avail, frame.bg));
    Line::from(spans).render(
        Rect::new(frame.area.x, frame.row, frame.area.width, 1),
        frame.buffer,
    );
}
