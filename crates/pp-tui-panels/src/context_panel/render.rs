//! Rendering of the standalone `/context` TUI panel:
//! a three-row summary on top, a 25x16 share grid on the left and a compact 12-row list on the right (values follow the text) plus in-place expanded children.

use super::*;
use crate::themes::{self, Palette, palette};
use pp_runtime::agent::context_diagnosis::{CategoryKey, CategorySummary};
use pp_tui_render::{statusline::abbreviate_tokens, transcript_style::tool_label};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};

const GRID_COLS: usize = 25;
const GRID_ROWS: usize = 16;
const GRID_CELLS: usize = GRID_COLS * GRID_ROWS;
const GRID_COLUMN_WIDTH: u16 = (GRID_COLS as u16) * 2 + 1;

const NOTE_TEXT: &str =
    "Category totals split Used by estimated share; the entries inside may not add up to them.";

#[derive(Clone, Copy)]
enum GridCell {
    Category(usize),
    Free,
    Buffer,
}

impl Panel {
    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.area = area;
        self.list_area = Rect::default();
        if area.is_empty() {
            return;
        }
        let p = palette();
        frame.render_widget(Clear, area);
        if area.width < 12 || area.height < 8 {
            frame.render_widget(
                Block::default().style(Style::default().bg(p.panel_bg).fg(p.text)),
                area,
            );
            return;
        }

        let outer = Block::default()
            .borders(Borders::ALL)
            .style(Style::default().bg(p.panel_bg).fg(p.text))
            .border_style(Style::default().fg(p.panel_border));
        let box_inner = outer.inner(area);
        frame.render_widget(outer, area);
        if box_inner.width < 8 || box_inner.height < 6 {
            return;
        }

        // One column of padding on each side keeps the layout airy.
        let inner = if box_inner.width >= 16 {
            Rect::new(
                box_inner.x + 1,
                box_inner.y,
                box_inner.width - 2,
                box_inner.height,
            )
        } else {
            box_inner
        };

        let sections = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(3),
                Constraint::Length(1),
            ])
            .split(inner);

        self.draw_header(frame, sections[0], p);
        self.draw_body(frame, sections[1], p);
        self.draw_footer(frame, sections[2], p);
    }

    fn draw_header(&self, frame: &mut Frame, area: Rect, p: &Palette) {
        let Some(report) = &self.report else {
            let msg = if self.loading {
                "Inspecting current session context..."
            } else {
                "Context diagnostics unavailable."
            };
            frame.render_widget(
                Line::styled(
                    "Context",
                    Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                ),
                Rect::new(area.x, area.y, area.width, 1),
            );
            frame.render_widget(
                Line::styled(msg, Style::default().fg(p.muted)),
                Rect::new(area.x, area.y + 1, area.width, 1),
            );
            return;
        };

        let width = usize::from(area.width);
        let title_line = Line::from(vec![
            Span::styled(
                "Context",
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" · ", Style::default().fg(p.muted)),
            Span::styled(
                truncate_chars(
                    &format!(
                        "{} ({})",
                        display_text(&report.model_reference),
                        report.think_level.label()
                    ),
                    width.saturating_sub(10),
                ),
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
            ),
        ]);
        frame.render_widget(title_line, Rect::new(area.x, area.y, area.width, 1));

        let used_str = abbreviate_tokens(report.active_tokens);
        let line2_text = match report.context_window {
            Some(window) if window > 0 => {
                let pct = report.active_tokens as f64 * 100.0 / window as f64;
                let pct_label = if report.active_tokens == 0 {
                    "0%".to_owned()
                } else if pct < 0.5 {
                    "<1%".to_owned()
                } else {
                    format!("{pct:.0}%")
                };
                format!(
                    "Used {used_str} of {} tokens · {pct_label}",
                    abbreviate_tokens(window)
                )
            }
            _ => format!("Used {used_str} tokens · context_window unconfigured"),
        };
        frame.render_widget(
            Line::styled(
                truncate_chars(&line2_text, width),
                Style::default().fg(p.muted),
            ),
            Rect::new(area.x, area.y + 1, area.width, 1),
        );

        let mut line3_text = match report.context_window {
            Some(window) if window > 0 && report.auto_compact => {
                let threshold_tokens = window * u64::from(report.threshold_percent) / 100;
                if report.active_tokens <= threshold_tokens {
                    let left = threshold_tokens - report.active_tokens;
                    format!(
                        "{} left before auto-compaction at {}%",
                        abbreviate_tokens(left),
                        report.threshold_percent
                    )
                } else {
                    format!(
                        "Auto-compaction threshold reached ({}%)",
                        report.threshold_percent
                    )
                }
            }
            Some(window) if window > 0 => {
                let free = window.saturating_sub(report.active_tokens);
                format!(
                    "Auto-compaction disabled · {} free",
                    abbreviate_tokens(free)
                )
            }
            _ => "Auto-compaction inactive (context_window unconfigured)".to_owned(),
        };
        if let Some(usage) = report.last_request {
            if let Some(cached) = usage.cached_tokens
                && usage.input_tokens > 0
            {
                let rate = (cached as f64 * 100.0 / usage.input_tokens as f64).clamp(0.0, 100.0);
                line3_text.push_str(&format!(" · Cache {rate:.0}%"));
            }
            if let Some(reasoning) = usage.reasoning_tokens
                && reasoning > 0
            {
                line3_text.push_str(&format!(" · Reasoning {}", abbreviate_tokens(reasoning)));
            }
        }
        frame.render_widget(
            Line::styled(
                truncate_chars(&line3_text, width),
                Style::default().fg(p.muted),
            ),
            Rect::new(area.x, area.y + 2, area.width, 1),
        );
    }

    fn draw_body(&mut self, frame: &mut Frame, area: Rect, p: &Palette) {
        if self.report.is_none() {
            return;
        }
        let rows = self.visible_rows();
        let report = self.report.as_ref().expect("report checked above");

        let right_area = if area.width >= GRID_COLUMN_WIDTH + 32 && area.height >= GRID_ROWS as u16
        {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(GRID_COLUMN_WIDTH), Constraint::Min(24)])
                .split(area);
            draw_grid(
                frame,
                cols[0],
                report,
                self.report_rev,
                &mut self.cached_grid,
                p,
            );
            cols[1]
        } else {
            area
        };

        let note_para = Paragraph::new(Line::styled(NOTE_TEXT, Style::default().fg(p.muted)))
            .wrap(Wrap { trim: true });
        let note_height = if right_area.width >= 20 && right_area.height >= 14 {
            (note_para.line_count(right_area.width) as u16).min(3)
        } else {
            0
        };

        let max_list_height = right_area.height.saturating_sub(note_height);
        let list_height = (rows.len() as u16).min(max_list_height).max(1);
        let list_rect = Rect::new(right_area.x, right_area.y, right_area.width, list_height);
        self.list_area = list_rect;
        draw_list_rows(
            frame,
            list_rect,
            report,
            &rows,
            &self.expanded,
            &mut self.cursor,
            &mut self.scroll,
            &mut self.visible_height,
            p,
        );

        if note_height > 0 {
            let note_y = list_rect.bottom();
            let avail = right_area.bottom().saturating_sub(note_y);
            if avail > 0 {
                frame.render_widget(
                    note_para,
                    Rect::new(
                        right_area.x,
                        note_y,
                        right_area.width,
                        avail.min(note_height),
                    ),
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_list_rows(
    frame: &mut Frame,
    area: Rect,
    report: &ContextReport,
    rows: &[RowKind],
    expanded: &[bool],
    cursor: &mut usize,
    scroll: &mut usize,
    visible_height: &mut usize,
    p: &Palette,
) {
    let visible = usize::from(area.height).max(1);
    *visible_height = visible;
    let total = rows.len();
    if total == 0 {
        return;
    }
    if *cursor >= total {
        *cursor = total - 1;
    }
    let max_scroll = total.saturating_sub(visible);
    if *scroll > max_scroll {
        *scroll = max_scroll;
    }
    if *cursor < *scroll {
        *scroll = *cursor;
    } else if *cursor >= *scroll + visible {
        *scroll = *cursor + 1 - visible;
    }

    let ascii = themes::is_ascii();
    let filled_glyph = if ascii { "#" } else { "⛁" };
    let free_glyph = if ascii { "." } else { "⛶" };
    let buffer_glyph = if ascii { "x" } else { "⛝" };
    let expanded_mark = if ascii { " v" } else { " ▾" };

    let denom = report
        .context_window
        .filter(|&w| w > 0)
        .unwrap_or_else(|| report.active_tokens.max(1));
    let buffer_tokens = capacity_buffer_tokens(report);
    let free_tokens = capacity_free_tokens(report, buffer_tokens);

    let width = usize::from(area.width);
    let mut lines = Vec::with_capacity(visible);

    for (idx, kind) in rows.iter().enumerate().skip(*scroll).take(visible) {
        let selected = idx == *cursor;
        let cursor_str = if selected { "> " } else { "  " };
        let cursor_style = if selected {
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.muted)
        };

        let line = match *kind {
            RowKind::Category(cat_idx) => {
                let cat = &report.categories[cat_idx];
                let color = category_color(cat.key, p);
                let tok_str = abbreviate_tokens(cat.tokens);
                let pct_str = format_pct(cat.tokens, denom, cat.in_context);
                let suffix = if expanded.get(cat_idx).copied().unwrap_or(false) {
                    expanded_mark
                } else {
                    ""
                };
                let metrics = format!("  {tok_str}  {pct_str}");
                let prefix_width = 4; // cursor (2) + icon (1) + space (1)
                let name_budget = width
                    .saturating_sub(prefix_width + metrics.chars().count())
                    .max(4);
                let raw_name = format!("{}{suffix}", cat.name);
                let name_text = truncate_chars(&raw_name, name_budget);

                let name_style = if selected {
                    Style::default().fg(p.text).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(p.text)
                };
                let tok_style = if cat.tokens > 0 {
                    Style::default().fg(p.text)
                } else {
                    Style::default().fg(p.muted)
                };

                Line::from(vec![
                    Span::styled(cursor_str, cursor_style),
                    Span::styled(format!("{filled_glyph} "), Style::default().fg(color)),
                    Span::styled(name_text, name_style),
                    Span::styled(format!("  {tok_str}"), tok_style),
                    Span::styled(format!("  {pct_str}"), Style::default().fg(p.muted)),
                ])
            }
            RowKind::Child(cat_idx, item_idx) => {
                let cat = &report.categories[cat_idx];
                let item = &cat.items[item_idx];
                let tok_str = abbreviate_tokens(item.tokens);
                let pct_str = format_pct(item.tokens, denom, cat.in_context);
                let metrics = format!("  {tok_str}  {pct_str}");
                let child_prefix = if selected { ">   " } else { "    " };
                let name_budget = width.saturating_sub(4 + metrics.chars().count()).max(4);

                let clean_title = if cat.key == CategoryKey::BuiltInTools {
                    tool_label(&item.title)
                } else {
                    display_text(&item.title)
                };
                let label =
                    if !item.subtitle.is_empty() && name_budget > clean_title.chars().count() + 8 {
                        format!("{clean_title} · {}", display_text(&item.subtitle))
                    } else {
                        clean_title.into_owned()
                    };
                let label_text = truncate_chars(&label, name_budget);

                let title_style = if selected {
                    Style::default().fg(p.text).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(p.activity)
                };
                let tok_style = if item.tokens > 0 {
                    Style::default().fg(p.activity)
                } else {
                    Style::default().fg(p.muted)
                };

                Line::from(vec![
                    Span::styled(child_prefix, cursor_style),
                    Span::styled(label_text, title_style),
                    Span::styled(format!("  {tok_str}"), tok_style),
                    Span::styled(format!("  {pct_str}"), Style::default().fg(p.muted)),
                ])
            }
            RowKind::AutoCompactBuffer => {
                let (tok_str, pct_str) = match buffer_tokens {
                    Some(tokens) => (abbreviate_tokens(tokens), format_pct(tokens, denom, true)),
                    None => ("0".to_owned(), "0.0%".to_owned()),
                };
                let metrics = format!("  {tok_str}  {pct_str}");
                let name_budget = width.saturating_sub(4 + metrics.chars().count()).max(4);
                let name_text = truncate_chars("Auto-Compact Buffer", name_budget);
                let name_style = if selected {
                    Style::default().fg(p.text).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(p.text)
                };
                Line::from(vec![
                    Span::styled(cursor_str, cursor_style),
                    Span::styled(format!("{buffer_glyph} "), Style::default().fg(p.accent)),
                    Span::styled(name_text, name_style),
                    Span::styled(format!("  {tok_str}"), Style::default().fg(p.muted)),
                    Span::styled(format!("  {pct_str}"), Style::default().fg(p.muted)),
                ])
            }
            RowKind::FreeSpace => {
                let (tok_str, pct_str) = match free_tokens {
                    Some(tokens) => (abbreviate_tokens(tokens), format_pct(tokens, denom, true)),
                    None => ("—".to_owned(), "—".to_owned()),
                };
                let metrics = format!("  {tok_str}  {pct_str}");
                let name_budget = width.saturating_sub(4 + metrics.chars().count()).max(4);
                let name_text = truncate_chars("Free Space", name_budget);
                let name_style = if selected {
                    Style::default().fg(p.text).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(p.text)
                };
                Line::from(vec![
                    Span::styled(cursor_str, cursor_style),
                    Span::styled(format!("{free_glyph} "), Style::default().fg(p.dim)),
                    Span::styled(name_text, name_style),
                    Span::styled(format!("  {tok_str}"), Style::default().fg(p.muted)),
                    Span::styled(format!("  {pct_str}"), Style::default().fg(p.muted)),
                ])
            }
        };
        lines.push(line);
    }

    frame.render_widget(Paragraph::new(lines), area);
}

impl Panel {
    fn draw_footer(&self, frame: &mut Frame, area: Rect, p: &Palette) {
        let line = if let Some(error) = &self.error {
            Line::styled(error.as_str(), Style::default().fg(p.removed))
        } else {
            pp_tui_render::key_hint::fit(
                pp_tui_render::key_hint::line(
                    "`↑↓` move · `Enter/→` expand · `←/Backspace` collapse · `r` refresh · `Esc` close",
                ),
                area.width,
            )
        };
        frame.render_widget(line, area);
    }
}

type CachedGrid = (
    u64,
    pp_config::config::Theme,
    pp_config::config::IconMode,
    Vec<Line<'static>>,
);

fn draw_grid(
    frame: &mut Frame,
    area: Rect,
    report: &ContextReport,
    report_rev: u64,
    cache: &mut Option<CachedGrid>,
    p: &Palette,
) {
    let (theme, icons) = themes::current();
    let valid = cache
        .as_ref()
        .is_some_and(|(rev, t, i, _)| *rev == report_rev && *t == theme && *i == icons);
    if !valid {
        let cells = build_grid_cells(report);
        let ascii = themes::is_ascii();
        let filled_glyph = if ascii { "#" } else { "⛁" };
        let free_glyph = if ascii { "." } else { "⛶" };
        let buffer_glyph = if ascii { "x" } else { "⛝" };

        let mut lines = Vec::with_capacity(GRID_ROWS);
        for row in 0..GRID_ROWS {
            let mut spans = Vec::with_capacity(GRID_COLS * 2 - 1);
            for col in 0..GRID_COLS {
                if col > 0 {
                    spans.push(Span::raw(" "));
                }
                let cell = cells[row * GRID_COLS + col];
                let (glyph, color) = match cell {
                    GridCell::Category(cat_idx) => (
                        filled_glyph,
                        category_color(report.categories[cat_idx].key, p),
                    ),
                    GridCell::Free => (free_glyph, p.dim),
                    GridCell::Buffer => (buffer_glyph, p.accent),
                };
                spans.push(Span::styled(glyph, Style::default().fg(color)));
            }
            lines.push(Line::from(spans));
        }
        *cache = Some((report_rev, theme, icons, lines));
    }
    let lines = cache.as_ref().expect("cached context grid").3.clone();
    frame.render_widget(Paragraph::new(lines), area);
}

fn build_grid_cells(report: &ContextReport) -> [GridCell; GRID_CELLS] {
    let mut cells = [GridCell::Free; GRID_CELLS];
    let buffer_cells = if report.context_window.is_some_and(|w| w > 0) && report.auto_compact {
        let pct = usize::from(100u8.saturating_sub(report.threshold_percent.min(100)));
        (pct * GRID_CELLS + 50) / 100
    } else {
        0
    };
    let usable_cells = GRID_CELLS.saturating_sub(buffer_cells);

    let used_cells = match report.context_window {
        Some(window) if window > 0 => {
            if report.active_tokens == 0 {
                0
            } else {
                let raw = ((report.active_tokens as f64 / window as f64) * GRID_CELLS as f64)
                    .round() as usize;
                raw.clamp(1, GRID_CELLS)
            }
        }
        _ => {
            if report.active_tokens == 0 {
                0
            } else {
                GRID_CELLS
            }
        }
    };

    let cat_counts = allocate_category_cells(&report.categories, used_cells);
    let mut cursor = 0usize;
    for (cat_idx, count) in cat_counts.into_iter().enumerate() {
        for _ in 0..count {
            if cursor >= GRID_CELLS {
                break;
            }
            cells[cursor] = GridCell::Category(cat_idx);
            cursor += 1;
        }
    }

    // Cells beyond `usable_cells` render as Auto-Compact Buffer (`⛝`) whenever actual usage does not cover them.
    for cell in cells.iter_mut().skip(usable_cells.max(cursor)) {
        *cell = GridCell::Buffer;
    }

    cells
}

fn allocate_category_cells(categories: &[CategorySummary], target_cells: usize) -> Vec<usize> {
    let mut counts = vec![0usize; categories.len()];
    if target_cells == 0 {
        return counts;
    }

    let in_ctx: Vec<(usize, u64)> = categories
        .iter()
        .enumerate()
        .filter(|(_, cat)| cat.in_context && cat.tokens > 0)
        .map(|(idx, cat)| (idx, cat.tokens))
        .collect();
    if in_ctx.is_empty() {
        return counts;
    }

    let total: u128 = in_ctx.iter().map(|&(_, t)| u128::from(t)).sum();
    let target_u128 = u128::from(target_cells as u64);
    let mut assigned = 0usize;
    let mut remainders = Vec::with_capacity(in_ctx.len());

    for &(idx, tokens) in &in_ctx {
        let exact = target_u128 * u128::from(tokens);
        let share = (exact / total) as usize;
        let rem = exact % total;
        counts[idx] = share;
        assigned += share;
        remainders.push((idx, rem, tokens));
    }

    remainders.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    for (idx, _, _) in remainders
        .into_iter()
        .take(target_cells.saturating_sub(assigned))
    {
        counts[idx] += 1;
    }

    // Keep at least one visual cell for tiny but non-zero categories (e.g. Instruction Files at 53 tokens)
    // by moving one cell from the largest category until every non-zero category has a cell or nothing can move.
    for &(idx, _) in &in_ctx {
        if counts[idx] > 0 {
            continue;
        }
        if let Some((donor_idx, _)) = counts
            .iter()
            .enumerate()
            .filter(|(_, c)| **c > 1)
            .max_by_key(|(_, c)| **c)
        {
            counts[donor_idx] -= 1;
            counts[idx] = 1;
        }
    }

    counts
}

fn capacity_buffer_tokens(report: &ContextReport) -> Option<u64> {
    let window = report.context_window.filter(|&w| w > 0)?;
    if !report.auto_compact {
        return Some(0);
    }
    let threshold = window * u64::from(report.threshold_percent.min(100)) / 100;
    Some(window.saturating_sub(threshold))
}

fn capacity_free_tokens(report: &ContextReport, buffer_tokens: Option<u64>) -> Option<u64> {
    let window = report.context_window.filter(|&w| w > 0)?;
    let buffer = buffer_tokens.unwrap_or(0);
    Some(
        window
            .saturating_sub(report.active_tokens)
            .saturating_sub(buffer),
    )
}

fn format_pct(tokens: u64, denom: u64, in_context: bool) -> String {
    if !in_context {
        return "gen".to_owned();
    }
    if tokens == 0 || denom == 0 {
        return "0.0%".to_owned();
    }
    let pct = tokens as f64 * 100.0 / denom as f64;
    if pct < 0.05 {
        "<0.1%".to_owned()
    } else {
        format!("{pct:.1}%")
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    pp_tui_render::text::clip(text, max_chars, true)
}

/// Fixed, widely separated hues per category so every segment of the grid stays distinguishable
/// regardless of how close the active theme's own accent colors are. Dark and light variants are
/// chosen from the theme background luminance to keep contrast on both.
pub(super) fn category_color(key: CategoryKey, p: &Palette) -> Color {
    let table = if is_light_background(p) {
        &LIGHT_CATEGORY_COLORS
    } else {
        &DARK_CATEGORY_COLORS
    };
    let [r, g, b] = table[category_slot(key)];
    Color::Rgb(r, g, b)
}

fn category_slot(key: CategoryKey) -> usize {
    match key {
        CategoryKey::System => 0,
        CategoryKey::InstructionFiles => 1,
        CategoryKey::Skills => 2,
        CategoryKey::BuiltInTools => 3,
        CategoryKey::CustomTools => 4,
        CategoryKey::UserMessages => 5,
        CategoryKey::AssistantMessages => 6,
        CategoryKey::Thinking => 7,
        CategoryKey::ToolCalls => 8,
        CategoryKey::ToolOutput => 9,
    }
}

fn is_light_background(p: &Palette) -> bool {
    match p.md_bg {
        Color::Rgb(r, g, b) => {
            (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000 > 140
        }
        _ => false,
    }
}

// Indexed by `category_slot`.
const DARK_CATEGORY_COLORS: [[u8; 3]; 10] = [
    [255, 214, 10],  // yellow
    [66, 120, 255],  // royal blue
    [60, 220, 70],   // green
    [100, 215, 255], // sky blue
    [255, 105, 180], // pink
    [255, 140, 0],   // orange
    [245, 245, 245], // white
    [180, 130, 255], // purple
    [255, 70, 60],   // red
    [0, 195, 170],   // teal
];

const LIGHT_CATEGORY_COLORS: [[u8; 3]; 10] = [
    [170, 120, 0],
    [30, 70, 220],
    [20, 140, 40],
    [0, 130, 175],
    [200, 40, 130],
    [210, 90, 0],
    [60, 60, 70],
    [120, 60, 220],
    [200, 30, 30],
    [0, 140, 125],
];
