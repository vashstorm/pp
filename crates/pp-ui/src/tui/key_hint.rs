use ratatui::{
    style::Style,
    text::{Line, Span},
};
use std::borrow::Cow;

use super::{tool_display::clip, transcript_style};

pub(super) fn key<'a>(label: impl Into<Cow<'a, str>>) -> Span<'a> {
    Span::styled(label, Style::default().fg(transcript_style::link()))
}

/// Render UI-authored text with key labels marked by paired backticks.
pub(super) fn line(text: &str) -> Line<'_> {
    let mut spans = Vec::new();
    let mut rest = text;
    while let Some((before, marked)) = rest.split_once('`')
        && let Some((label, after)) = marked.split_once('`')
    {
        if !before.is_empty() {
            spans.push(Span::raw(before));
        }
        spans.push(key(label));
        rest = after;
    }
    if !rest.is_empty() {
        spans.push(Span::raw(rest));
    }
    Line::from(spans).style(Style::default().fg(transcript_style::muted()))
}

pub(super) fn fit(mut line: Line<'_>, width: u16) -> Line<'_> {
    let width = usize::from(width);
    if line.width() <= width {
        return line;
    }
    let mut available = width.saturating_sub(1);
    let mut spans = Vec::new();
    for span in line.spans {
        if available == 0 {
            break;
        }
        let span_width = span.width();
        if span_width > available {
            spans.push(Span::styled(
                clip(&span.content, available, false),
                span.style,
            ));
            break;
        }
        available -= span_width;
        spans.push(span);
    }
    if width > 0 {
        spans.push(Span::raw("…"));
    }
    line.spans = spans;
    line
}
