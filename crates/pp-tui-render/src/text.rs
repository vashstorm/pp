//! Display-width-aware text, tail-window, and styled-span clipping utilities.

use ratatui::{
    style::Style,
    text::{Line, Span},
};
use unicode_segmentation::UnicodeSegmentation;

/// Clip `text` to at most `width` terminal columns, sanitizing control characters and expanding
/// tab stops. Appends `'…'` when truncated and `ellipsis && width > 0`.
pub fn clip(text: &str, width: usize, ellipsis: bool) -> String {
    let safe = pp_core::text::display_text(text);
    // Column math must use the same tab stops as actual drawing so truncated text never wraps.
    let expanded_tabs;
    let safe = if safe.contains('\t') {
        let mut columns = 0;
        let mut expanded = String::with_capacity(safe.len());
        for grapheme in Span::raw(safe.as_ref()).styled_graphemes(Style::default()) {
            if grapheme.symbol == "\t" {
                let spaces = 4 - columns % 4;
                for _ in 0..spaces {
                    expanded.push(' ');
                }
                columns += spaces;
            } else {
                expanded.push_str(grapheme.symbol);
                columns += Span::raw(grapheme.symbol).width();
            }
        }
        expanded_tabs = expanded;
        std::borrow::Cow::Borrowed(expanded_tabs.as_str())
    } else {
        safe
    };
    if Span::raw(safe.as_ref()).width() <= width {
        return safe.into_owned();
    }
    let budget = width.saturating_sub(usize::from(ellipsis));
    let mut output = String::with_capacity(safe.len().min(width));
    let mut columns = 0;
    for grapheme in Span::raw(safe.as_ref()).styled_graphemes(Style::default()) {
        let size = Span::raw(grapheme.symbol).width();
        if columns + size > budget {
            break;
        }
        output.push_str(grapheme.symbol);
        columns += size;
    }
    if ellipsis && width > 0 {
        output.push('…');
    }
    output
}

/// Return the longest suffix of `text` whose display width fits in `max_width` columns without
/// splitting grapheme clusters, along with its display width.
pub fn clip_tail(text: &str, max_width: usize) -> (&str, usize) {
    if max_width == 0 || text.is_empty() {
        return ("", 0);
    }
    let mut width = 0usize;
    let mut start = text.len();
    for (idx, grapheme) in text.grapheme_indices(true).rev() {
        let gw = Span::raw(grapheme).width();
        if width + gw > max_width {
            break;
        }
        width += gw;
        start = idx;
    }
    (&text[start..], width)
}

/// Clip styled `spans` to `max_width` columns, inheriting the truncated span's style for `'…'`.
pub fn clip_spans<'a>(spans: Vec<Span<'a>>, max_width: usize, ellipsis: bool) -> Vec<Span<'a>> {
    clip_spans_inner(spans, max_width, ellipsis, true)
}

/// Clip a styled [`Line`] to `max_width` columns, preserving the line's base style for `'…'`.
pub fn fit_line<'a>(mut line: Line<'a>, max_width: usize, ellipsis: bool) -> Line<'a> {
    line.spans = clip_spans_inner(line.spans, max_width, ellipsis, false);
    line
}

fn clip_spans_inner<'a>(
    spans: Vec<Span<'a>>,
    max_width: usize,
    ellipsis: bool,
    inherit_last_style: bool,
) -> Vec<Span<'a>> {
    let total: usize = spans.iter().map(Span::width).sum();
    if total <= max_width {
        return spans;
    }
    let budget = if ellipsis && max_width > 0 {
        max_width - 1
    } else {
        max_width
    };
    let mut out = Vec::with_capacity(spans.len());
    let mut used = 0usize;
    let mut last_style = Style::default();
    for span in spans {
        if used >= budget {
            break;
        }
        let sw = span.width();
        last_style = span.style;
        if used + sw <= budget {
            used += sw;
            out.push(span);
            continue;
        }
        let mut clipped = String::new();
        for grapheme in span.styled_graphemes(Style::default()) {
            let gw = Span::raw(grapheme.symbol).width();
            if used + gw > budget {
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
    if ellipsis && max_width > 0 {
        if inherit_last_style {
            out.push(Span::styled("…", last_style));
        } else {
            out.push(Span::raw("…"));
        }
    }
    out
}

/// Clip `text` to `target_width` columns and right-pad with spaces up to `target_width`.
pub fn pad_right(text: &str, target_width: usize) -> String {
    let clipped = clip(text, target_width, true);
    let current = Span::raw(clipped.as_str()).width();
    if current >= target_width {
        clipped
    } else {
        format!("{clipped}{}", " ".repeat(target_width - current))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_and_clip_tail_respect_cjk_display_width_and_zero_budget() {
        // CJK wide chars take 2 columns each.
        assert_eq!(clip("中文测试标题", 0, true), "");
        assert_eq!(clip("中文测试标题", 1, true), "…");
        assert_eq!(clip("中文测试标题", 5, true), "中文…");
        assert_eq!(clip("中文测试标题", 6, true), "中文…");

        // Tail clipping preserves full graphemes including wide CJK chars and combining marks.
        assert_eq!(clip_tail("abcdef", 0), ("", 0));
        assert_eq!(clip_tail("abcdef", 3), ("def", 3));
        assert_eq!(clip_tail("ab中文c", 4), ("文c", 3));
        assert_eq!(clip_tail("e\u{0301}x", 2), ("e\u{0301}x", 2));
    }
}
