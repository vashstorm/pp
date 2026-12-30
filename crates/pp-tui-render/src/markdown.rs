//! Assistant Markdown: semantic document + physical-line layout.
//!
//! `parse` turns assistant text into a [`MarkdownDocument`] of semantic blocks
//! (paragraph/heading lines with resolved list/quote prefixes, fenced/indented
//! code frames, rules, tables). `layout` renders those blocks into already
//! wrapped physical [`Line`]s for a given terminal width; the caller draws them
//! with a non-wrapping Paragraph and clips at the viewport. Wrapping never
//! splits a grapheme: a single grapheme wider than the available columns keeps
//! its own physical line and is clipped by the viewport.
//!
//! Streaming updates re-parse only the last top-level block when a snapshot strictly appends to the
//! previous one, so a growing answer does not pay for the settled prefix again. Non-appends, terminal
//! snapshots, partial table tails and link reference definitions fall back to a full parse.
//! Physical lines are reused in the background by semantic block and width, so unchanged blocks are not re-wrapped.

use std::sync::Arc;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

use crate::transcript_style::{
    code_block, dim, link, md_border, md_bullet, md_code, md_heading, md_strong, muted,
};
use pp_core::text::display_text;

mod highlight;

pub fn highlight_code_document(
    language: &str,
    text: &str,
) -> Option<std::sync::Arc<Vec<Arc<Vec<Span<'static>>>>>> {
    highlight::highlight(Some(language), text)
}

pub fn highlight_shell_document(
    language: &str,
    text: &str,
) -> Option<std::sync::Arc<Vec<Arc<Vec<Span<'static>>>>>> {
    highlight_code_document(language, text)
}

pub fn highlight_shell_segment(language: &str, text: &str) -> Option<Vec<Span<'static>>> {
    highlight::highlight(Some(language), text)
        .and_then(|lines| lines.first().map(|spans| (**spans).clone()))
}

pub fn prewarm_highlight() {
    highlight::prewarm();
}

pub fn release_highlight_context(id: u64) {
    highlight::release_context(id);
}

pub fn highlight_context(id: u64, epoch: u64) {
    highlight::context(id, epoch);
}

const TAB_STOP: usize = 4;
const CELL_MIN_WIDTH: usize = 3;

enum CachedBlock {
    Plain {
        width: u16,
        rows: Vec<Line<'static>>,
    },
    Code {
        width: u16,
        source_lines: Arc<Vec<Arc<Vec<Span<'static>>>>>,
        top: Line<'static>,
        lines: Vec<(Arc<Vec<Span<'static>>>, Vec<Line<'static>>)>,
        closed: bool,
        bottom: Option<Line<'static>>,
    },
}

#[derive(Clone, Default)]
pub struct TailMeta {
    /// Physical lines taken by the stable prefix (the `Arc` is shared across frames and never rewritten by the preview).
    pub stable_rows: usize,
    /// Starting byte offset of the active tail block within source.
    pub tail_source_start: usize,
    /// Whether an empty line must be inserted between the active tail block and the stable prefix when the tail is non-empty.
    pub needs_separator: bool,
    /// Continuation prefix when the last block is an unclosed code block (used to continue in O(delta) during the preview while keeping the existing highlighting).
    pub open_code_prefix: Option<Vec<Span<'static>>>,
    /// Hanging indent prefix for the last line (keeps the list/quote indent when an oversized active block falls back).
    pub fallback_prefix: Vec<Span<'static>>,
}

pub struct MarkdownDocument {
    blocks: Vec<Block>,
    /// Starting byte offset of each top-level block, one-to-one with `blocks`.
    block_top_starts: Vec<usize>,
    /// Whether the last top-level block is a list (lists are affected by the following blank line's tight→loose rule, so they are not closed early).
    last_top_is_list: bool,
    /// Whether the source text ends with a blank line (used to decide which top-level blocks are closed).
    ends_with_blank_line: bool,
    /// Position after the last newline of the source text (the closed split point keeps the trailing horizontal indent).
    trailing_line_start: usize,
    /// Whether the parsed region contains a link reference definition. A definition binds links in both
    /// directions (the tail may define a link in the settled prefix and vice versa), so such documents
    /// always take the full parse path.
    has_reference_definition: bool,
    cached: Vec<Option<CachedBlock>>,
    pub table_tail_start: Option<usize>,
}

#[derive(PartialEq)]
enum Block {
    /// Lines with resolved hanging prefixes (list markers, quote bars).
    Paragraph(Vec<WrapLine>, Option<usize>),
    Heading(Vec<WrapLine>, u8),
    Code(CodeBlock),
    Rule(Vec<Span<'static>>),
    Table(TableBlock),
}

/// One logical source line: styled spans plus the prefix shown on its first
/// physical line (`first`, e.g. `• `, `│ `) and on wrapped continuations
/// (`rest`, the hanging indent).
#[derive(PartialEq)]
struct WrapLine {
    first: Vec<Span<'static>>,
    rest: Vec<Span<'static>>,
    spans: Vec<Span<'static>>,
}

#[derive(PartialEq)]
struct CodeBlock {
    lang: Option<String>,
    /// Colored spans per line (tabs already expanded; a failed highlight falls back to a single solid span).
    lines: Arc<Vec<Arc<Vec<Span<'static>>>>>,
    closed: bool,
    first: Vec<Span<'static>>,
    rest: Vec<Span<'static>>,
}

#[derive(PartialEq)]
struct TableBlock {
    aligns: Vec<Alignment>,
    header: Vec<Cell>,
    rows: Vec<Vec<Cell>>,
    first: Vec<Span<'static>>,
    rest: Vec<Span<'static>>,
}

type Cell = Vec<Span<'static>>;

pub struct HeadingAnchor {
    pub level: u8,
    pub title: String,
    pub row: usize,
}

mod layout;
mod parse;
mod table;

use self::layout::{
    WrapMode, code_bottom_line, code_top_line, expand_tabs, fit_prefix, layout_block,
    reuse_settled_rows, spans_width, trim_cell, wrap, wrap_code_line,
};
use self::parse::parse_streaming_from;
pub use parse::{parse, parse_streaming, parse_streaming_preview};
pub use table::table_tail_line;

pub fn wrap_word_preview(
    spans: &[Span<'static>],
    first_avail: usize,
    rest_avail: usize,
) -> Vec<Vec<Span<'static>>> {
    wrap(WrapMode::Word, spans, first_avail.max(1), rest_avail.max(1))
}

pub fn wrap_char_preview(
    spans: &[Span<'static>],
    first_avail: usize,
    rest_avail: usize,
) -> Vec<Vec<Span<'static>>> {
    wrap(WrapMode::Char, spans, first_avail.max(1), rest_avail.max(1))
}

pub fn expand_tabs_preview(line: &str) -> String {
    expand_tabs(line, TAB_STOP)
}

pub fn fit_prefix_preview(prefix: &[Span<'static>], width: usize) -> Vec<Span<'static>> {
    fit_prefix(prefix, width)
}

pub fn spans_width_preview(spans: &[Span<'static>]) -> usize {
    spans_width(spans)
}

impl MarkdownDocument {
    pub fn ends_with_table(&self) -> bool {
        matches!(self.blocks.last(), Some(Block::Table(_)))
    }

    /// Apply the new source snapshot that replaced `previous`, which must be the snapshot this
    /// document was parsed from.
    ///
    /// A strict append re-parses only the last top-level block (the still-mutable tail) and keeps the
    /// settled blocks with their physical lines; every other shape falls back to the full streaming
    /// parse, which then reuses physical lines block by block.
    pub fn update(&mut self, previous: &str, source: &str, streaming: bool) {
        if let Some(next) = self.updated_tail(previous, source, streaming) {
            *self = next;
            return;
        }
        let mut next = parse_streaming(source, streaming);
        next.cached = next
            .blocks
            .iter()
            .enumerate()
            .map(|(i, block)| {
                let reuse = self
                    .blocks
                    .get(i)
                    .is_some_and(|settled| reuse_settled_rows(settled, block));
                reuse
                    .then(|| self.cached.get_mut(i).and_then(Option::take))
                    .flatten()
            })
            .collect();
        *self = next;
    }

    /// Append-only fast path. The settled prefix ends before the last top-level block, so Setext
    /// headings, list tight/loose state, unclosed code fences and growing tables all stay inside the
    /// re-parsed tail. Returns `None` when the result cannot be proven to match a full parse.
    fn updated_tail(
        &mut self,
        previous: &str,
        source: &str,
        streaming: bool,
    ) -> Option<MarkdownDocument> {
        if !streaming || self.blocks.is_empty() || self.table_tail_start.is_some() {
            return None;
        }
        // A link reference definition binds links in both directions, and the retained prefix may
        // already resolve links that appear in the appended tail, so such documents keep parsing fully.
        if self.has_reference_definition || !source.starts_with(previous) {
            return None;
        }
        let base = *self.block_top_starts.last()?;
        let split = self
            .block_top_starts
            .iter()
            .position(|&start| start == base)?;
        let tail = source.get(base..)?;
        // A reference definition in the tail can repoint links in the settled prefix; keep the full
        // parse instead of re-implementing reference resolution for the tail alone.
        if tail.contains("]:") {
            return None;
        }
        let group_base = self.blocks[..split]
            .iter()
            .filter_map(|block| match block {
                Block::Paragraph(_, group) => *group,
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let code_base = self.blocks[..split]
            .iter()
            .filter(|block| match block {
                Block::Code(cb) => highlight::could_highlight(cb.lang.as_deref(), cb.lines.len()),
                _ => false,
            })
            .count();
        highlight::context_block(code_base);
        let parsed = parse_streaming_from(source, base, streaming, group_base);
        let mut blocks = std::mem::take(&mut self.blocks);
        let mut block_top_starts = std::mem::take(&mut self.block_top_starts);
        let mut cached = std::mem::take(&mut self.cached);
        let settled = blocks.split_off(split);
        block_top_starts.truncate(split);
        block_top_starts.extend(parsed.block_top_starts);
        if cached.len() < split {
            cached.resize_with(split, || None);
        }
        let mut settled_cached = cached.split_off(split);
        cached.extend(parsed.blocks.iter().enumerate().map(
            |(index, block)| match settled.get(index) {
                Some(previous) if reuse_settled_rows(previous, block) => {
                    settled_cached.get_mut(index).and_then(Option::take)
                }
                _ => None,
            },
        ));
        blocks.extend(parsed.blocks);
        Some(MarkdownDocument {
            blocks,
            block_top_starts,
            last_top_is_list: parsed.last_top_is_list,
            ends_with_blank_line: parsed.ends_with_blank_line,
            trailing_line_start: parsed.trailing_line_start,
            has_reference_definition: parsed.has_reference_definition,
            cached,
            table_tail_start: parsed.table_tail_start,
        })
    }
    #[cfg(test)]
    pub fn layout_cached(&mut self, width: u16) -> Vec<Line<'static>> {
        self.layout_cached_with_meta(width).0
    }

    pub fn layout_cached_with_meta(&mut self, width: u16) -> (Vec<Line<'static>>, TailMeta) {
        if width == 0 {
            return (Vec::new(), TailMeta::default());
        }
        self.cached.resize_with(self.blocks.len(), || None);
        let width_usize = usize::from(width);
        let mut out = Vec::new();
        let mut previous_group = None;
        let last_top = self.block_top_starts.last().copied().unwrap_or(0);
        let split_block = self
            .block_top_starts
            .iter()
            .position(|&start| start == last_top)
            .unwrap_or(self.blocks.len());
        let mut split_rows = 0usize;
        for (i, block) in self.blocks.iter().enumerate() {
            if i == split_block {
                split_rows = out.len();
            }
            let group = match block {
                Block::Paragraph(_, group) => *group,
                _ => None,
            };
            if i > 0 && (group.is_none() || group != previous_group) {
                out.push(Line::from(""));
            }
            previous_group = group;
            match (block, &mut self.cached[i]) {
                (
                    Block::Code(cb),
                    Some(CachedBlock::Code {
                        width: cached_width,
                        source_lines,
                        top,
                        lines,
                        closed,
                        bottom,
                    }),
                ) if *cached_width == width => {
                    // O(1) short-circuit when the highlighted code block lines are unchanged.
                    if !Arc::ptr_eq(source_lines, &cb.lines) {
                        let rest = fit_prefix(&cb.rest, width_usize);
                        let body_width = width_usize.saturating_sub(spans_width(&rest)).max(1);
                        let mut old_iter = std::mem::take(lines).into_iter();
                        let mut rebuilt = Vec::with_capacity(cb.lines.len());
                        for line_spans in cb.lines.iter() {
                            let reused = old_iter.next().and_then(|(old_spans, old_rows)| {
                                (Arc::ptr_eq(&old_spans, line_spans) || *old_spans == **line_spans)
                                    .then_some(old_rows)
                            });
                            let rows = match reused {
                                Some(rows) => rows,
                                None => {
                                    let mut rows = Vec::new();
                                    wrap_code_line(
                                        line_spans,
                                        &rest,
                                        width_usize,
                                        body_width,
                                        &mut rows,
                                    );
                                    rows
                                }
                            };
                            rebuilt.push((line_spans.clone(), rows));
                        }
                        *lines = rebuilt;
                        *source_lines = cb.lines.clone();
                    }
                    if *closed != cb.closed {
                        *closed = cb.closed;
                        *bottom = cb.closed.then(|| code_bottom_line(cb, width_usize));
                    }
                    out.push(top.clone());
                    for (_, rows) in lines.iter() {
                        out.extend(rows.iter().cloned());
                    }
                    if let Some(bottom) = bottom {
                        out.push(bottom.clone());
                    }
                }
                (Block::Code(cb), slot) => {
                    let top = code_top_line(cb, width_usize);
                    let rest = fit_prefix(&cb.rest, width_usize);
                    let body_width = width_usize.saturating_sub(spans_width(&rest)).max(1);
                    let mut lines = Vec::with_capacity(cb.lines.len());
                    for line_spans in cb.lines.iter() {
                        let mut rows = Vec::new();
                        wrap_code_line(line_spans, &rest, width_usize, body_width, &mut rows);
                        lines.push((line_spans.clone(), rows));
                    }
                    let bottom = cb.closed.then(|| code_bottom_line(cb, width_usize));
                    out.push(top.clone());
                    for (_, rows) in &lines {
                        out.extend(rows.iter().cloned());
                    }
                    if let Some(bottom_line) = &bottom {
                        out.push(bottom_line.clone());
                    }
                    *slot = Some(CachedBlock::Code {
                        width,
                        source_lines: cb.lines.clone(),
                        top,
                        lines,
                        closed: cb.closed,
                        bottom,
                    });
                }
                (_, slot) => {
                    if !matches!(slot, Some(CachedBlock::Plain { width: w, .. }) if *w == width) {
                        let mut rows = Vec::new();
                        layout_block(block, width_usize, &mut rows);
                        *slot = Some(CachedBlock::Plain { width, rows });
                    }
                    if let Some(CachedBlock::Plain { rows, .. }) = slot {
                        out.extend(rows.iter().cloned());
                    }
                }
            }
        }
        let open_code_prefix = match self.blocks.last() {
            Some(Block::Code(cb)) if !cb.closed => Some(fit_prefix(&cb.rest, width_usize)),
            _ => None,
        };
        let fallback_prefix = match self.blocks.last() {
            Some(Block::Paragraph(lines, _) | Block::Heading(lines, _)) => lines
                .last()
                .map(|line| fit_prefix(&line.rest, width_usize))
                .unwrap_or_default(),
            Some(Block::Code(cb)) => fit_prefix(&cb.rest, width_usize),
            Some(Block::Table(tb)) => fit_prefix(&tb.rest, width_usize),
            Some(Block::Rule(_)) | None => Vec::new(),
        };
        let closed_by_blank = self.ends_with_blank_line
            && open_code_prefix.is_none()
            && !self.last_top_is_list
            && self.table_tail_start.is_none();
        let meta = if self.blocks.is_empty() {
            TailMeta::default()
        } else if closed_by_blank {
            TailMeta {
                stable_rows: out.len(),
                tail_source_start: self.trailing_line_start,
                needs_separator: !out.is_empty(),
                open_code_prefix,
                fallback_prefix: Vec::new(),
            }
        } else {
            TailMeta {
                stable_rows: split_rows,
                tail_source_start: last_top,
                needs_separator: split_rows > 0,
                open_code_prefix,
                fallback_prefix,
            }
        };
        (out, meta)
    }

    /// Physical lines for `width` terminal columns. `width == 0` yields no
    /// lines. Lines are already wrapped; draw without a second wrap pass.
    pub fn layout(&self, width: u16) -> Vec<Line<'static>> {
        self.layout_blocks(width, |_, _| {})
    }

    /// Table anchors and the body share one layout round; line numbers include inter-block blank lines and actual wrapping.
    pub fn layout_with_headings(&self, width: u16) -> (Vec<Line<'static>>, Vec<HeadingAnchor>) {
        let mut headings = Vec::new();
        let lines = self.layout_blocks(width, |block, row| {
            if let Block::Heading(lines, level) = block {
                let title = lines
                    .iter()
                    .map(|line| {
                        line.spans
                            .iter()
                            .map(|span| span.content.as_ref())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                headings.push(HeadingAnchor {
                    level: *level,
                    title,
                    row,
                });
            }
        });
        (lines, headings)
    }

    fn layout_blocks(
        &self,
        width: u16,
        mut on_block: impl FnMut(&Block, usize),
    ) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        if width == 0 {
            return out;
        }
        let width = width as usize;
        let mut previous_group = None;
        for (i, block) in self.blocks.iter().enumerate() {
            let group = match block {
                Block::Paragraph(_, group) => *group,
                _ => None,
            };
            if i > 0 && (group.is_none() || group != previous_group) {
                out.push(Line::from(""));
            }
            previous_group = group;
            on_block(block, out.len());
            layout_block(block, width, &mut out);
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Behavioral tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;

#[cfg(test)]
mod cache_tests {
    use super::*;
    #[test]
    fn markdown_block_cache_matches_full_semantics_after_updates_and_resize() {
        let mut document = parse("稳定段落中文🙂\n\n[link][id]\n\ntitle");
        document.layout_cached(40);
        let appended = "稳定段落中文🙂\n\n[link][id]\n\ntitle\n---\n\n[id]: https://example.com\n\n```rust\nlet x = 1;";
        document.update("稳定段落中文🙂\n\n[link][id]\n\ntitle", appended, false);
        assert!(document.cached[0].is_some());
        assert!(document.cached[1].is_none());
        let mut previous = appended;
        for source in [
            "稳定段落中文🙂\n\n[link][id]\n\ntitle\n---\n\n[id]: https://example.com\n\n```rust\nlet x = 1;",
            "- item\n\n  continuation\n\n| 表 | 值 |\n| - | - |\n| 🙂 | 中文 |",
            "替换正文\n\n> quote\n\n```rust\nlet x = 2;\n```",
        ] {
            document.update(previous, source, false);
            for width in [80, 12, 40, 0] {
                assert_eq!(document.layout_cached(width), parse(source).layout(width));
            }
            previous = source;
        }
    }

    #[test]
    fn incremental_tail_update_preserves_prior_code_block_highlight_cache() {
        let first = "```rust\nlet first = 1;\n```\n\n```rust\nlet second = 2;\n";
        let second = "```rust\nlet first = 1;\n```\n\n```rust\nlet second = 2;\nlet third = 3;\n";
        highlight_context(9001, 1);
        let mut doc = parse_streaming(first, true);
        highlight_context(9001, 1);
        doc.update(first, second, true);
        highlight_context(9001, 1);
        let reparsed = parse_streaming(second, true);
        let (
            Block::Code(first_code),
            Block::Code(second_code),
            Block::Code(reparsed_first),
            Block::Code(reparsed_second),
        ) = (
            &doc.blocks[0],
            &doc.blocks[1],
            &reparsed.blocks[0],
            &reparsed.blocks[1],
        )
        else {
            panic!("expected code blocks");
        };
        assert!(Arc::ptr_eq(&first_code.lines, &reparsed_first.lines));
        assert!(Arc::ptr_eq(&second_code.lines, &reparsed_second.lines));
        release_highlight_context(9001);
    }
}
