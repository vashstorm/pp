//! Shared input editor construction, screen-row measurement, and mouse scroll step.
use ratatui::{buffer::Buffer, layout::Rect, style::Style, widgets::Widget};
use ratatui_textarea::{TextArea, WrapMode};

use crate::transcript_style;

pub const MOUSE_SCROLL_LINES: usize = 3;

pub fn editor() -> TextArea<'static> {
    let mut editor = TextArea::default();
    editor.set_style(Style::default().fg(transcript_style::text()));
    editor.set_wrap_mode(WrapMode::WordOrGlyph);
    editor.set_cursor_line_style(Style::default());
    editor.set_cursor_style(Style::default());
    editor.set_max_histories(1000);
    editor
}

/// Screen rows the editor occupies at a given width; the main input box and child
/// details share the same wrap measurement.
pub fn input_rows(editor: &TextArea<'_>, width: u16, max_rows: u16) -> u16 {
    if width == 0 || max_rows == 0 {
        return max_rows;
    }
    // Refresh the widget's own wrap map in a bounded in-memory buffer, keeping words,
    // wide characters and Tab rules identical.
    let area = Rect::new(0, 0, width, max_rows);
    editor.render(area, &mut Buffer::empty(area));
    let mut previous = editor.screen_to_data(0, 0);
    for row in 1..max_rows {
        let current = editor.screen_to_data(usize::from(row), 0);
        // Screen rows past the body map to the last line; a repeated position means the
        // body has ended.
        if current == previous {
            return row;
        }
        previous = current;
    }
    max_rows
}
