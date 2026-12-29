//! Shared box borders, centered dialogs, divider rules, and prioritized footers.

use crate::themes::Palette;
use pp_tui_render::{key_hint, text};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::Line,
    widgets::{Block, Clear},
};

/// Compute a rectangle centered inside `area`, capped to `max_width x max_height`.
pub fn centered_rect(area: Rect, max_width: u16, max_height: u16) -> Rect {
    let width = area.width.min(max_width);
    let height = area.height.min(max_height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

/// Clear `area`, render `block`, and return its inner rectangle.
pub fn draw_panel_box(frame: &mut Frame, area: Rect, block: Block<'_>) -> Rect {
    if area.is_empty() {
        return Rect::default();
    }
    frame.render_widget(Clear, area);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    inner
}

/// Draw a single-row horizontal rule using `color`.
pub fn draw_border_rule(frame: &mut Frame, area: Rect, color: Color) {
    if area.is_empty() {
        return;
    }
    frame.render_widget(
        Line::styled(
            "─".repeat(usize::from(area.width)),
            Style::default().fg(color),
        ),
        Rect::new(area.x, area.y, area.width, 1),
    );
}

/// Draw a box-connected horizontal divider (`├────┤`) spanning `width` columns at `(x, y)`.
pub fn draw_box_divider(frame: &mut Frame, x: u16, y: u16, width: u16, color: Color) {
    if width < 2 {
        return;
    }
    let inner = usize::from(width.saturating_sub(2));
    frame.render_widget(
        Line::styled(
            format!("├{}┤", "─".repeat(inner)),
            Style::default().fg(color),
        ),
        Rect::new(x, y, width, 1),
    );
}

/// Draw a footer line prioritizing `error` > `status` > longest fitting key hint.
pub fn draw_footer(
    frame: &mut Frame,
    area: Rect,
    error: Option<&str>,
    status: Option<&str>,
    hints: &[&str],
    palette: &Palette,
) {
    if area.is_empty() {
        return;
    }
    let width = usize::from(area.width);
    let line = if let Some(error) = error {
        Line::styled(
            text::clip(error, width, true),
            Style::default().fg(palette.removed),
        )
    } else if let Some(status) = status {
        Line::styled(
            text::clip(status, width, true),
            Style::default().fg(palette.activity),
        )
    } else {
        key_hint::fit_best(hints, area.width)
    };
    frame.render_widget(line, Rect::new(area.x, area.y, area.width, 1));
}

/// Format an elapsed duration in seconds as a compact relative age (`just now`, `Nm ago`, `Nh ago`, `Nd ago`).
pub(crate) fn format_short_age(seconds: u64) -> String {
    match seconds {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86_400 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}
