use ratatui::{
    style::Style,
    text::{Line, Span},
};
use std::borrow::Cow;

use crate::transcript_style;

pub fn key<'a>(label: impl Into<Cow<'a, str>>) -> Span<'a> {
    Span::styled(label, Style::default().fg(transcript_style::link()))
}

/// Render UI-authored text with key labels marked by paired backticks.
pub fn line(text: &str) -> Line<'_> {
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

pub fn fit(line: Line<'_>, width: u16) -> Line<'_> {
    crate::text::fit_line(line, usize::from(width), true)
}

/// Select the first key-hint template that fits within `width`, falling back to clipping the
/// shortest candidate with an ellipsis.
pub fn fit_best<'a>(candidates: &[&'a str], width: u16) -> Line<'a> {
    let limit = usize::from(width);
    for (idx, candidate) in candidates.iter().enumerate() {
        let rendered = line(candidate);
        if rendered.width() <= limit || idx + 1 == candidates.len() {
            return fit(rendered, width);
        }
    }
    Line::default()
}
