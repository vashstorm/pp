//! Text line wrapping: styling of plain blocks and access by screen line.

use super::*;

pub(in crate::tui) fn block_line(
    text: impl Into<std::borrow::Cow<'static, str>>,
    style: Style,
) -> Line<'static> {
    Line::from(Span::styled(text, style))
}

/// Wrap styled graphemes once; each output is one clipped terminal row.
pub(in crate::tui) fn wrap_block(
    line: Line<'static>,
    width: u16,
    continuation: &str,
) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    visit_wrapped_rows(line, width, continuation, |row| {
        rows.push(row);
        true
    });
    rows
}

pub(in crate::tui) fn visit_wrapped_rows(
    line: Line<'static>,
    width: u16,
    continuation: &str,
    mut visit: impl FnMut(Line<'static>) -> bool,
) {
    let width = usize::from(width.max(1));
    let continuation_width = Span::raw(continuation).width();
    let mut emitted = false;
    let mut spans = Vec::new();
    let mut used = 0;
    let mut has_content = false;
    let mut ended_newline = false;
    for span in line.spans {
        let safe = pp_core::text::display_text(&span.content);
        let style = line.style.patch(span.style);
        for part in safe.split_inclusive(['\n', '\t']) {
            let (plain, separator) = if let Some(text) = part.strip_suffix('\n') {
                (text, Some("\n"))
            } else if let Some(text) = part.strip_suffix('\t') {
                (text, Some("\t"))
            } else {
                (part, None)
            };
            let text = Span::raw(plain);
            for (symbol, style) in text
                .styled_graphemes(style)
                .map(|grapheme| (grapheme.symbol, grapheme.style))
                .chain(separator.map(|symbol| (symbol, style)))
            {
                if symbol == "\n" {
                    if !visit(Line::from(std::mem::take(&mut spans))) {
                        return;
                    }
                    emitted = true;
                    used = 0;
                    has_content = false;
                    ended_newline = true;
                    continue;
                }
                ended_newline = false;
                let repeats = if symbol == "\t" { 4 - used % 4 } else { 1 };
                let value = if symbol == "\t" { " " } else { symbol };
                let columns = Span::raw(value).width();
                for _ in 0..repeats {
                    if has_content && used + columns > width {
                        if !visit(Line::from(std::mem::take(&mut spans))) {
                            return;
                        }
                        emitted = true;
                        let (prefix, prefix_width) = if continuation_width + columns <= width {
                            (continuation, continuation_width)
                        } else {
                            ("", 0)
                        };
                        if !prefix.is_empty() {
                            spans.push(Span::styled(
                                prefix.to_owned(),
                                Style::default().fg(palette::dim()),
                            ));
                        }
                        used = prefix_width;
                    }
                    used += columns;
                    has_content = true;
                    if let Some(previous) =
                        spans.last_mut().filter(|previous| previous.style == style)
                    {
                        previous.content.to_mut().push_str(value);
                    } else {
                        spans.push(Span::styled(value.to_owned(), style));
                    }
                }
            }
        }
    }
    if !spans.is_empty() || !emitted || ended_newline {
        visit(Line::from(spans));
    }
}

/// Counts wrapped screen rows for a single plain line with empty continuation, matching
/// `visit_wrapped_rows(block_line(line, ...), width, "", ...)` without heap allocations.
pub(in crate::tui) fn count_wrapped_rows(line: &str, width: u16) -> usize {
    let width = usize::from(width.max(1));
    if line
        .bytes()
        .all(|byte| byte.is_ascii_graphic() || byte == b' ')
    {
        return 1.max(line.len().div_ceil(width));
    }
    let safe = pp_core::text::display_text(line);
    let mut rows = 0usize;
    let mut emitted = false;
    let mut used = 0usize;
    let mut has_content = false;
    let mut ended_newline = false;
    for part in safe.split_inclusive(['\n', '\t']) {
        let (plain, separator) = if let Some(text) = part.strip_suffix('\n') {
            (text, Some('\n'))
        } else if let Some(text) = part.strip_suffix('\t') {
            (text, Some('\t'))
        } else {
            (part, None)
        };
        for grapheme in Span::raw(plain).styled_graphemes(Style::default()) {
            ended_newline = false;
            let columns = Span::raw(grapheme.symbol).width();
            if has_content && used + columns > width {
                rows += 1;
                emitted = true;
                used = 0;
            }
            used += columns;
            has_content = true;
        }
        if let Some(sep) = separator {
            if sep == '\n' {
                rows += 1;
                emitted = true;
                used = 0;
                has_content = false;
                ended_newline = true;
            } else {
                ended_newline = false;
                let repeats = 4 - used % 4;
                for _ in 0..repeats {
                    if has_content && used + 1 > width {
                        rows += 1;
                        emitted = true;
                        used = 0;
                    }
                    used += 1;
                    has_content = true;
                }
            }
        }
    }
    if has_content || !emitted || ended_newline {
        rows += 1;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_wrapped_rows_matches_wrap_block_across_ascii_tabs_and_unicode() {
        for width in [1, 4, 10, 40] {
            for sample in [
                "",
                "short",
                "a".repeat(120).as_str(),
                "中文😀混排文本 testing width wrapping 0123456789",
                "\thello\t\tworld\t!",
                "line1\n\nline2\n",
                "e\u{301} combining marks \x07ctrl",
            ] {
                let expected =
                    wrap_block(block_line(sample.to_owned(), Style::default()), width, "").len();
                assert_eq!(
                    count_wrapped_rows(sample, width),
                    expected,
                    "w={width} s={sample:?}"
                );
            }
        }
    }
}
