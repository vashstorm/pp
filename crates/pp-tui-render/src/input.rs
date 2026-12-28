//! Shared input editor construction, screen-row measurement, and mouse scroll step.
use ratatui::{buffer::Buffer, layout::Rect, style::Style, widgets::Widget};
use ratatui_textarea::{TextArea, WrapMode};
use std::cell::RefCell;

use crate::transcript_style;

pub const MOUSE_SCROLL_LINES: usize = 3;

thread_local! {
    static MEASURE_BUFFER: RefCell<Buffer> = RefCell::new(Buffer::empty(Rect::ZERO));
}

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
    let lines = editor.lines();
    if lines.len() == 1 {
        let line = &lines[0];
        // Every non-control UTF-8 character has display width <= its UTF-8 byte length, so a
        // single line whose byte length is strictly below `width` (and free of control/tab bytes)
        // always fits in one screen row without invoking the offscreen wrap measurement.
        if line.is_empty()
            || (line.len() < usize::from(width) && line.bytes().all(|b| b >= 0x20 && b != 0x7f))
        {
            return 1;
        }
    }
    // Refresh the widget's own wrap map in a bounded in-memory buffer, keeping words,
    // wide characters and Tab rules identical.
    let area = Rect::new(0, 0, width, max_rows);
    MEASURE_BUFFER.with(|slot| {
        let mut buffer = slot.borrow_mut();
        buffer.resize(area);
        buffer.reset();
        editor.render(area, &mut buffer);
    });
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

/// Logical line position for overflow cues when a draft exceeds the visible input rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputScrollMetrics {
    pub cursor_line: usize,
    pub total_lines: usize,
    pub overflowing: bool,
}

pub fn input_scroll_metrics(
    editor: &TextArea<'_>,
    width: u16,
    max_rows: u16,
) -> InputScrollMetrics {
    let total_lines = editor.lines().len().max(1);
    let cursor_line = editor.cursor().0.saturating_add(1).min(total_lines);
    let overflowing = if width == 0 || max_rows == 0 {
        false
    } else if total_lines > usize::from(max_rows) {
        true
    } else {
        input_rows(editor, width, max_rows.saturating_add(1)) > max_rows
    };
    InputScrollMetrics {
        cursor_line,
        total_lines,
        overflowing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widget_measure_oracle(editor: &TextArea<'_>, width: u16, max_rows: u16) -> u16 {
        if width == 0 || max_rows == 0 {
            return max_rows;
        }
        let area = Rect::new(0, 0, width, max_rows);
        let mut buffer = Buffer::empty(area);
        editor.render(area, &mut buffer);
        let mut previous = editor.screen_to_data(0, 0);
        for row in 1..max_rows {
            let current = editor.screen_to_data(usize::from(row), 0);
            if current == previous {
                return row;
            }
            previous = current;
        }
        max_rows
    }

    #[test]
    fn input_rows_fast_path_matches_widget_measure_oracle() {
        // Unicode payloads below intentionally exercise wide CJK/emoji width handling.
        let cases = [
            ("", 20, 6),
            ("hello", 20, 6),
            ("1234567890123456789", 20, 6),
            ("12345678901234567890", 20, 6),
            ("123456789012345678901", 20, 6),
            ("a\tb", 20, 6),
            ("中文宽字符测试", 8, 6),
            ("中文宽字符测试", 22, 6),
            ("中文", 8, 6),
            ("🚀✨", 4, 6),
            ("🚀✨", 9, 6),
            ("first\nsecond\nthird", 20, 6),
            ("x", 1, 4),
            ("x", 10, 0),
        ];
        for (text, width, max_rows) in cases {
            let mut ta = editor();
            ta.insert_str(text);
            assert_eq!(
                input_rows(&ta, width, max_rows),
                widget_measure_oracle(&ta, width, max_rows),
                "mismatch for text={text:?} width={width} max_rows={max_rows}"
            );
        }
    }
}
