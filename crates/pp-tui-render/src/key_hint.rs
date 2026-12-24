use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use std::borrow::Cow;

use crate::transcript_style;

pub fn key<'a>(label: impl Into<Cow<'a, str>>) -> Span<'a> {
    Span::styled(
        label,
        Style::default()
            .fg(transcript_style::link())
            .add_modifier(Modifier::BOLD),
    )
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

/// Select the first key-hint template that fits within `width`, falling back to dropping trailing
/// ` · `-delimited segments before clipping the shortest candidate.
pub fn fit_best<'a>(candidates: &[&'a str], width: u16) -> Line<'a> {
    let limit = usize::from(width);
    for (idx, candidate) in candidates.iter().enumerate() {
        let rendered = line(candidate);
        if rendered.width() <= limit || idx + 1 == candidates.len() {
            if rendered.width() <= limit {
                return rendered;
            }
            return fit_segments(candidate, width);
        }
    }
    Line::default()
}

/// Drop trailing ` · `-delimited hint segments so keycaps are never split in half.
pub fn fit_segments<'a>(template: &'a str, width: u16) -> Line<'a> {
    let limit = usize::from(width);
    let rendered = line(template);
    if rendered.width() <= limit {
        return rendered;
    }
    let segments: Vec<&str> = template.split(" · ").collect();
    if segments.len() > 1 {
        for len in (1..segments.len()).rev() {
            let joined = segments[..len].join(" · ");
            let candidate = line(&joined);
            if candidate.width() <= limit {
                return candidate.into_owned();
            }
        }
    }
    fit(line(segments[0]), width)
}

trait LineOwned {
    fn into_owned(self) -> Line<'static>;
}

impl LineOwned for Line<'_> {
    fn into_owned(self) -> Line<'static> {
        Line {
            style: self.style,
            alignment: self.alignment,
            spans: self
                .spans
                .into_iter()
                .map(|span| Span::styled(span.content.into_owned(), span.style))
                .collect(),
        }
    }
}
