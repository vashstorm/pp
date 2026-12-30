//! Physical-line layout and grapheme-safe wrapping for semantic Markdown blocks.

use std::borrow::Cow;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::transcript_style::{dim, md_heading, md_strong, muted};

use super::table::layout_table;
use super::{Block, Cell, CodeBlock, WrapLine};

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

/// Whether the settled physical lines of `previous` still describe `next`: semantically equal blocks,
/// or the already settled rows of the same code block that is still growing.
pub(super) fn reuse_settled_rows(previous: &Block, next: &Block) -> bool {
    match (previous, next) {
        (previous, next) if previous == next => true,
        (Block::Code(previous), Block::Code(next)) => {
            previous.lang == next.lang && previous.first == next.first && previous.rest == next.rest
        }
        _ => false,
    }
}

pub(super) fn spans_width(spans: &[Span<'static>]) -> usize {
    spans.iter().map(Span::width).sum()
}

pub(super) fn fit_prefix(prefix: &[Span<'static>], width: usize) -> Vec<Span<'static>> {
    let available = width.saturating_sub(1);
    if spans_width(prefix) <= available {
        return prefix.to_vec();
    }
    let mut result = Vec::new();
    let mut used = 0;
    for span in prefix {
        for grapheme in span.styled_graphemes(Style::new()) {
            let columns = Span::raw(grapheme.symbol).width();
            if used + columns > available {
                return result;
            }
            result.push(Span::styled(grapheme.symbol.to_owned(), grapheme.style));
            used += columns;
        }
    }
    result
}

fn layout_paragraph(lines: &[WrapLine], width: usize, out: &mut Vec<Line<'static>>) {
    for wl in lines {
        let first = fit_prefix(&wl.first, width);
        let rest = fit_prefix(&wl.rest, width);
        let fw = spans_width(&first);
        let rw = spans_width(&rest);
        let af = width.saturating_sub(fw).max(1);
        let ar = width.saturating_sub(rw).max(1);
        let content = wrap(WrapMode::Word, &wl.spans, af, ar);
        if content.is_empty() {
            out.push(Line::from(first));
        } else {
            for (i, mut line) in content.into_iter().enumerate() {
                let pre = if i == 0 { &first } else { &rest };
                if pre.is_empty() {
                    out.push(Line::from(line));
                    continue;
                }
                let mut spans = fit_prefix(
                    pre,
                    width.saturating_sub(spans_width(&line)).saturating_add(1),
                );
                spans.append(&mut line);
                out.push(Line::from(spans));
            }
        }
    }
}

pub(super) fn code_top_line(cb: &CodeBlock, width: usize) -> Line<'static> {
    let first = fit_prefix(&cb.first, width);
    let first_width = width.saturating_sub(spans_width(&first)).max(1);
    let mut top = first;
    top.extend(frame_top(cb.lang.as_deref(), first_width).spans);
    Line::from(top)
}

pub(super) fn code_bottom_line(cb: &CodeBlock, width: usize) -> Line<'static> {
    let rest = fit_prefix(&cb.rest, width);
    let body_width = width.saturating_sub(spans_width(&rest)).max(1);
    let mut bottom = rest;
    bottom.extend(rule_line(body_width).spans);
    Line::from(bottom)
}

pub(super) fn wrap_code_line(
    line_spans: &[Span<'static>],
    rest: &[Span<'static>],
    width: usize,
    body_width: usize,
    out: &mut Vec<Line<'static>>,
) {
    let wrapped = wrap(WrapMode::Char, line_spans, body_width, body_width);
    if wrapped.is_empty() {
        out.push(Line::from(rest.to_vec()));
        return;
    }
    for line in wrapped {
        if rest.is_empty() {
            out.push(Line::from(line));
            continue;
        }
        let mut spans = fit_prefix(
            rest,
            width.saturating_sub(spans_width(&line)).saturating_add(1),
        );
        spans.extend(line);
        out.push(Line::from(spans));
    }
}

fn layout_code(cb: &CodeBlock, width: usize, out: &mut Vec<Line<'static>>) {
    let rest = fit_prefix(&cb.rest, width);
    let body_width = width.saturating_sub(spans_width(&rest)).max(1);
    out.push(code_top_line(cb, width));
    for line_spans in cb.lines.iter() {
        wrap_code_line(line_spans, &rest, width, body_width, out);
    }
    if cb.closed {
        out.push(code_bottom_line(cb, width));
    }
}

fn frame_top(lang: Option<&str>, width: usize) -> Line<'static> {
    let dash = Style::new().fg(dim());
    if let Some(lang) = lang.filter(|l| !l.is_empty()) {
        let label = format!(" {} ", lang);
        let lw = Span::raw(label.as_str()).width();
        if width > 2 + lw {
            return Line::from(vec![
                Span::styled("──", dash),
                Span::styled(label, Style::new().fg(muted())),
                Span::styled("─".repeat(width - 2 - lw), dash),
            ]);
        }
    }
    Line::from(vec![Span::styled("─".repeat(width), dash)])
}

fn rule_line(width: usize) -> Line<'static> {
    Line::from(vec![Span::styled(
        "─".repeat(width),
        Style::new().fg(dim()),
    )])
}

pub(super) fn expand_tabs(line: &str, tabstop: usize) -> String {
    if !line.contains('\t') {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let mut col = 0usize;
    for (i, part) in line.split('\t').enumerate() {
        if i > 0 {
            let n = tabstop - col % tabstop;
            out.push_str(&" ".repeat(n));
            col += n;
        }
        if part.is_empty() {
            continue;
        }
        if part.bytes().all(|b| (0x20..0x7f).contains(&b)) {
            out.push_str(part);
            col += part.len();
        } else {
            for g in Span::raw(part).styled_graphemes(Style::new()) {
                out.push_str(g.symbol);
                col += Span::raw(g.symbol).width();
            }
        }
    }
    out
}

fn push_slice(cur: &mut Vec<Span<'static>>, style: Style, slice: &str) {
    if slice.is_empty() {
        return;
    }
    match cur.last_mut() {
        Some(last) if last.style == style => last.content.to_mut().push_str(slice),
        _ => cur.push(Span::styled(slice.to_owned(), style)),
    }
}

// ---------------------------------------------------------------------------
// Grapheme-safe wrapping
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub(super) enum WrapMode {
    /// Prose: break at whitespace runs, drop the break spaces, never split a
    /// grapheme; a grapheme wider than the line keeps its own physical line.
    Word,
    /// Code/table cells: exact greedy fill, spaces preserved.
    Char,
}

pub(super) fn wrap(
    mode: WrapMode,
    spans: &[Span<'static>],
    first_avail: usize,
    rest_avail: usize,
) -> Vec<Vec<Span<'static>>> {
    let mut out: Vec<Vec<Span<'static>>> = Vec::new();
    let mut cur: Vec<Span<'static>> = Vec::new();
    let mut cur_w = 0usize;
    // (span index, byte offset) of the first space of the last whitespace run.
    let mut brk: Option<(usize, usize)> = None;
    let mut prev_space = false;

    for span in spans {
        let raw = span.content.as_ref();
        if raw.bytes().all(|b| (0x20..0x7f).contains(&b)) {
            if mode == WrapMode::Char {
                let mut pos = 0usize;
                let bytes = raw.as_bytes();
                while pos < bytes.len() {
                    let avail = if out.is_empty() {
                        first_avail
                    } else {
                        rest_avail
                    };
                    if cur_w >= avail && cur_w > 0 {
                        out.push(std::mem::take(&mut cur));
                        cur_w = 0;
                        continue;
                    }
                    let take = (avail.saturating_sub(cur_w)).min(bytes.len() - pos).max(1);
                    push_slice(&mut cur, span.style, &raw[pos..pos + take]);
                    cur_w += take;
                    pos += take;
                    prev_space = bytes[pos - 1] == b' ';
                }
                continue;
            }
            let bytes = raw.as_bytes();
            let mut run_start = 0usize;
            for (idx, &b) in bytes.iter().enumerate() {
                let is_space = b == b' ';
                let avail = if out.is_empty() {
                    first_avail
                } else {
                    rest_avail
                };
                if cur_w > 0 && cur_w + 1 > avail {
                    push_slice(&mut cur, span.style, &raw[run_start..idx]);
                    run_start = idx;
                    if is_space {
                        out.push(std::mem::take(&mut cur));
                        cur_w = 0;
                        brk = None;
                        prev_space = false;
                        run_start = idx + 1;
                        continue;
                    }
                    let mut broke = false;
                    if let Some((si, off)) = brk {
                        let mut tail = split_spans(&mut cur, si, off);
                        trim_leading_spaces(&mut tail);
                        out.push(std::mem::take(&mut cur));
                        cur = tail;
                        cur_w = spans_width(&cur);
                        broke = true;
                    }
                    if !broke {
                        out.push(std::mem::take(&mut cur));
                        cur_w = 0;
                    }
                    brk = None;
                    prev_space = false;
                }
                if is_space && cur.is_empty() && run_start == idx {
                    prev_space = true;
                    run_start = idx + 1;
                    continue;
                }
                if is_space && !prev_space {
                    push_slice(&mut cur, span.style, &raw[run_start..idx]);
                    run_start = idx;
                    brk = Some(match cur.last() {
                        Some(last) if last.style == span.style => {
                            (cur.len() - 1, last.content.len())
                        }
                        _ => (cur.len(), 0),
                    });
                }
                cur_w += 1;
                prev_space = is_space;
            }
            push_slice(&mut cur, span.style, &raw[run_start..]);
            continue;
        }
        for g in span.styled_graphemes(Style::new()) {
            let avail = if out.is_empty() {
                first_avail
            } else {
                rest_avail
            };
            let is_space = !g.symbol.is_empty() && g.symbol.chars().all(char::is_whitespace);
            let gw = Span::raw(g.symbol).width();
            if cur_w > 0 && cur_w + gw > avail {
                if mode == WrapMode::Word && is_space {
                    out.push(std::mem::take(&mut cur));
                    cur_w = 0;
                    brk = None;
                    prev_space = false;
                    continue;
                }
                let mut broke = false;
                if mode == WrapMode::Word
                    && let Some((si, off)) = brk
                {
                    let mut tail = split_spans(&mut cur, si, off);
                    trim_leading_spaces(&mut tail);
                    out.push(std::mem::take(&mut cur));
                    cur = tail;
                    cur_w = spans_width(&cur);
                    broke = true;
                }
                if !broke {
                    out.push(std::mem::take(&mut cur));
                    cur_w = 0;
                }
                brk = None;
                prev_space = false;
                let avail = if out.is_empty() {
                    first_avail
                } else {
                    rest_avail
                };
                if cur_w > 0 && cur_w + gw > avail {
                    out.push(std::mem::take(&mut cur));
                    cur_w = 0;
                }
            }
            if mode == WrapMode::Word && is_space && cur.is_empty() {
                prev_space = true;
                continue;
            }
            if mode == WrapMode::Word && is_space && !prev_space {
                brk = Some(match cur.last() {
                    Some(last) if last.style == g.style => (cur.len() - 1, last.content.len()),
                    _ => (cur.len(), 0),
                });
            }
            match cur.last_mut() {
                Some(last) if last.style == g.style => last.content.to_mut().push_str(g.symbol),
                _ => cur.push(Span::styled(g.symbol.to_string(), g.style)),
            }
            cur_w += gw;
            prev_space = is_space;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Split `spans` at grapheme index `si`/byte offset `off`; returns the tail.
/// The offset is a grapheme start recorded during wrapping, so it is always a
/// char boundary inside the span.
fn split_spans(spans: &mut Vec<Span<'static>>, si: usize, off: usize) -> Vec<Span<'static>> {
    if si >= spans.len() {
        return Vec::new();
    }
    let tail_spans = spans.split_off(si + 1);
    let s = &mut spans[si];
    let style = s.style;
    let content = std::mem::replace(&mut s.content, Cow::Borrowed(""));
    let (head, tail) = match content {
        Cow::Owned(mut owned) => {
            let tail = owned.split_off(off.min(owned.len()));
            (owned, tail)
        }
        Cow::Borrowed(b) => {
            let o = off.min(b.len());
            (b[..o].to_string(), b[o..].to_string())
        }
    };
    let head_empty = head.is_empty();
    s.content = Cow::Owned(head);
    if head_empty {
        spans.pop();
    }
    let mut tail_vec = Vec::with_capacity(tail_spans.len() + 1);
    if !tail.is_empty() {
        tail_vec.push(Span::styled(tail, style));
    }
    tail_vec.extend(tail_spans);
    tail_vec
}

fn trim_leading_spaces(spans: &mut Vec<Span<'static>>) {
    while let Some(first) = spans.first() {
        if !first.content.starts_with(char::is_whitespace) {
            break;
        }
        let trimmed: String = first
            .content
            .trim_start_matches(char::is_whitespace)
            .to_string();
        if trimmed.is_empty() {
            spans.remove(0);
        } else {
            spans[0].content = Cow::Owned(trimmed);
            break;
        }
    }
}

pub(super) fn trim_cell(cell: &mut Cell) {
    while let Some(first) = cell.first() {
        if !first.content.starts_with(char::is_whitespace) {
            break;
        }
        let trimmed: String = first
            .content
            .trim_start_matches(char::is_whitespace)
            .to_string();
        if trimmed.is_empty() {
            cell.remove(0);
        } else {
            cell[0].content = Cow::Owned(trimmed);
            break;
        }
    }
    while let Some(last) = cell.last() {
        if !last.content.ends_with(char::is_whitespace) {
            break;
        }
        let trimmed: String = last
            .content
            .trim_end_matches(char::is_whitespace)
            .to_string();
        if trimmed.is_empty() {
            cell.pop();
        } else {
            let n = cell.len();
            cell[n - 1].content = Cow::Owned(trimmed);
            break;
        }
    }
}

pub(super) fn layout_block(block: &Block, width: usize, out: &mut Vec<Line<'static>>) {
    match block {
        Block::Paragraph(lines, _) => {
            layout_paragraph(lines, width, out);
        }
        Block::Heading(lines, level) => {
            let start = out.len();
            layout_paragraph(lines, width, out);
            match level {
                1 => {
                    for line in &mut out[start..] {
                        for span in &mut line.spans {
                            span.style = span
                                .style
                                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                        }
                    }
                }
                2 => {
                    for line in &mut out[start..] {
                        for span in &mut line.spans {
                            span.style = span.style.add_modifier(Modifier::BOLD);
                        }
                    }
                }
                3 => {
                    for line in &mut out[start..] {
                        for span in &mut line.spans {
                            if span.style.fg == Some(md_heading()) {
                                span.style = span.style.fg(md_strong());
                            }
                            span.style = span.style.add_modifier(Modifier::BOLD);
                        }
                    }
                }
                _ => {
                    for line in &mut out[start..] {
                        for span in &mut line.spans {
                            if span.style.fg == Some(md_heading()) {
                                span.style = span.style.fg(muted());
                            }
                            span.style = span.style.add_modifier(Modifier::BOLD);
                        }
                    }
                }
            }
        }
        Block::Code(cb) => layout_code(cb, width, out),
        Block::Rule(prefix) => {
            let mut spans = fit_prefix(prefix, width);
            let available = width.saturating_sub(spans_width(&spans)).max(1);
            spans.extend(rule_line(available).spans);
            out.push(Line::from(spans));
        }
        Block::Table(tb) => {
            let first = fit_prefix(&tb.first, width);
            let rest = fit_prefix(&tb.rest, width);
            let available = width
                .saturating_sub(spans_width(&first).max(spans_width(&rest)))
                .max(1);
            let mut rows = Vec::new();
            layout_table(tb, available, &mut rows);
            for (index, row) in rows.into_iter().enumerate() {
                let prefix = if index == 0 { &first } else { &rest };
                let mut spans =
                    fit_prefix(prefix, width.saturating_sub(row.width()).saturating_add(1));
                spans.extend(row.spans);
                out.push(Line::from(spans));
            }
        }
    }
}
