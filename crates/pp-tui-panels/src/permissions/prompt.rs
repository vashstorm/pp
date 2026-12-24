//! Tool permission approval card: shows the request reason and the available grant scopes.

use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use pp_core::{
    interaction::{AskAnswer, AskArgs, AskOption, AskQuestion},
    text::display_text,
};
use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Padding},
};

use crate::{
    dialog::Action,
    render_cache::{LayoutKey, RenderCache},
    themes,
};
use pp_tui_render::{transcript::wrap_block, transcript_style::tool_label};

const TITLE: &str = "Permission required";
const MIN_BORDER_WIDTH: u16 = 28;
const CARD_PADDING: u16 = 1;
// Two border rows, one separator row, one shortcut row.
const CARD_CHROME: u16 = 4;
// Gap between the option label and the description column.
const DESCRIPTION_GAP: usize = 3;

pub struct Prompt {
    args: Arc<AskArgs>,
    focused: usize,
    details_offset: usize,
    details_limit: usize,
    area: Rect,
    details_area: Rect,
    cached_details: RenderCache<LayoutKey, Vec<Line<'static>>>,
}

impl Prompt {
    pub fn new(args: Arc<AskArgs>) -> Self {
        Self {
            args,
            focused: 0,
            details_offset: 0,
            details_limit: 0,
            area: Rect::default(),
            details_area: Rect::default(),
            cached_details: RenderCache::default(),
        }
    }

    fn question(&self) -> Option<&AskQuestion> {
        self.args.questions.first()
    }

    fn options(&self) -> &[AskOption] {
        self.question().map_or(&[], |question| &question.options)
    }

    pub fn key(&mut self, key: KeyEvent) -> Action {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return Action::None;
        }
        let Some(question) = self.question() else {
            return Action::Cancel;
        };
        let last = question.options.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc => return Action::Cancel,
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                return question
                    .options
                    .get(self.focused)
                    .map_or(Action::Cancel, |option| {
                        Action::Submit(vec![AskAnswer {
                            id: question.id.clone(),
                            selected_options: vec![option.label.clone()],
                            custom_input: None,
                        }])
                    });
            }
            KeyCode::Up | KeyCode::Char('k') if key.modifiers != KeyModifiers::CONTROL => {
                self.move_focus(true)
            }
            KeyCode::Down | KeyCode::Char('j') if key.modifiers != KeyModifiers::CONTROL => {
                self.move_focus(false)
            }
            KeyCode::Char(d @ '1'..='9')
                if key.modifiers.is_empty() && key.kind == KeyEventKind::Press =>
            {
                let idx = (d as u8 - b'1') as usize;
                let answer = question.options.get(idx).map(|option| AskAnswer {
                    id: question.id.clone(),
                    selected_options: vec![option.label.clone()],
                    custom_input: None,
                });
                if let Some(answer) = answer {
                    self.focused = idx;
                    return Action::Submit(vec![answer]);
                }
            }
            KeyCode::Home => self.focused = 0,
            KeyCode::End => self.focused = last,
            KeyCode::PageUp => self.scroll_details_by(true, self.page_step()),
            KeyCode::PageDown => self.scroll_details_by(false, self.page_step()),
            _ => {}
        }
        Action::None
    }

    fn move_focus(&mut self, up: bool) {
        if up {
            self.focused = self.focused.saturating_sub(1);
        } else {
            self.focused = (self.focused + 1).min(self.options().len().saturating_sub(1));
        }
    }

    fn page_step(&self) -> usize {
        usize::from(self.details_area.height)
            .saturating_sub(1)
            .max(1)
    }

    fn scroll_details_by(&mut self, up: bool, step: usize) {
        if up {
            self.details_offset = self.details_offset.saturating_sub(step);
        } else {
            self.details_offset = (self.details_offset + step).min(self.details_limit);
        }
    }

    fn scroll_details(&mut self, up: bool) {
        self.scroll_details_by(up, 1);
    }

    pub fn wheel(&mut self, up: bool, column: u16, row: u16) -> bool {
        let position = Position::new(column, row);
        if !self.area.contains(position) {
            return false;
        }
        if self.details_area.contains(position) {
            self.scroll_details(up);
        } else {
            self.move_focus(up);
        }
        true
    }

    fn detail_lines(&mut self, width: u16) -> &[Line<'static>] {
        self.cached_details
            .get_or_insert_with(LayoutKey::current(width), || {
                let palette = themes::palette();
                let mut lines = Vec::new();
                if let Some(question) = self.args.questions.first() {
                    if let Some(tool) = question.header.as_ref().filter(|tool| !tool.is_empty()) {
                        // The tool name is highlighted as a badge; over-wide names fall back to the generic wrapping logic.
                        let chip = Style::new()
                            .fg(palette.panel_bg)
                            .bg(palette.plan_mode)
                            .bold();
                        lines.extend(wrap_block(
                            Line::from(Span::styled(format!(" {} ", tool_label(tool)), chip)),
                            width,
                            "",
                        ));
                    }
                    lines.extend(super::reason::render(&question.question, width));
                }
                lines
            })
    }

    /// The gap between detail and options is kept only when the detail fits fully; a compact height gives priority to content.
    fn gap(details: usize, budget: usize) -> usize {
        usize::from(details > 0 && details < budget)
    }

    pub fn height(&mut self, available: Rect, screen_height: u16) -> u16 {
        if available.is_empty() {
            return 0;
        }
        let bordered = available.width >= MIN_BORDER_WIDTH;
        let width = available.width - u16::from(bordered) * (2 + 2 * CARD_PADDING);
        let details = self.detail_lines(width).len();
        let chrome = if bordered { CARD_CHROME } else { 2 };
        let gap = usize::from(details > 0);
        let needed = details + gap + self.options().len().max(1) + usize::from(chrome);
        let cap = (u32::from(screen_height) * 7 / 10).max(1) as u16;
        needed.min(usize::from(cap.min(available.height))) as u16
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.area = area;
        self.details_area = Rect::default();
        if area.is_empty() {
            return;
        }
        let palette = themes::palette();
        let title = Style::new().fg(palette.plan_mode).bold();
        let heading = format!(
            "{} {TITLE}",
            pp_tui_render::statusline::permission_icon(themes::current_icons())
        );
        let background = Style::new().bg(palette.panel_bg);
        let count = self.options().len();
        let bordered = area.width >= MIN_BORDER_WIDTH
            && usize::from(area.height) > count.max(1) + usize::from(CARD_CHROME);
        frame.render_widget(Clear, area);

        let (inner, footer) = if bordered {
            let block = Block::new()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(palette.plan_mode))
                .padding(Padding::horizontal(CARD_PADDING))
                .style(background)
                .title(Line::styled(format!(" {heading} "), title));
            let inner = block.inner(area);
            frame.render_widget(block, area);
            (inner, 2)
        } else {
            let header = u16::from(area.height > 1);
            frame.render_widget(Block::new().style(background), area);
            if header > 0 {
                frame.render_widget(Line::styled(heading, title), Rect { height: 1, ..area });
            }
            let inner = Rect::new(area.x, area.y + header, area.width, area.height - header);
            let footer = u16::from(usize::from(inner.height) >= count.max(1) + 2);
            (inner, footer)
        };

        let label_width = self
            .options()
            .iter()
            .map(|option| Span::raw(display_text(&option.label)).width())
            .max()
            .unwrap_or(0);
        // The description column shows or hides as a whole card: if any description does not fit, all are omitted, avoiding ragged or half-cut lines.
        let description_width = self
            .options()
            .iter()
            .filter_map(|option| option.description.as_deref())
            .map(|text| Span::raw(display_text(text)).width())
            .max()
            .unwrap_or(0);
        let label_width = (description_width > 0
            && 2 + label_width + DESCRIPTION_GAP + description_width <= usize::from(inner.width))
        .then_some(label_width);
        let show_focused_desc = label_width.is_none()
            && self
                .options()
                .get(self.focused)
                .and_then(|o| o.description.as_deref())
                .is_some();
        let detail_count = self.detail_lines(inner.width).len();
        let body = usize::from(inner.height - footer);
        let extra_desc = usize::from(show_focused_desc && body >= count.max(1) + 2);
        let detail_budget = body.saturating_sub(count.max(1) + extra_desc);
        let gap = Self::gap(detail_count, detail_budget);
        let detail_rows = detail_count.min(detail_budget);
        self.details_area = Rect {
            height: detail_rows as u16,
            ..inner
        };
        self.details_limit = if detail_rows == 0 {
            0
        } else {
            detail_count - detail_rows
        };
        self.details_offset = self.details_offset.min(self.details_limit);
        let details_offset = self.details_offset;
        for (row, line) in self
            .detail_lines(inner.width)
            .iter()
            .skip(details_offset)
            .take(detail_rows)
            .enumerate()
        {
            frame.render_widget(
                line,
                Rect::new(inner.x, inner.y + row as u16, inner.width, 1),
            );
        }
        if self.details_limit > 0 && detail_rows > 0 {
            let start = details_offset + 1;
            let end = (details_offset + detail_rows).min(detail_count);
            let badge = format!(" [{start}-{end}/{detail_count}] ");
            let bw = badge.len() as u16;
            if inner.width > bw + 2 {
                frame.render_widget(
                    Line::styled(badge, Style::new().fg(palette.accent)),
                    Rect::new(inner.right() - bw, inner.y + detail_rows as u16 - 1, bw, 1),
                );
            }
        }
        let visible = (body - detail_rows - gap - extra_desc).min(count);
        let first = (self.focused + 1).saturating_sub(visible);
        for (y, (index, option)) in (self.details_area.bottom() + gap as u16..)
            .zip(self.options().iter().enumerate().skip(first).take(visible))
        {
            self.draw_option(
                frame,
                Rect::new(inner.x, y, inner.width, 1),
                option,
                index == self.focused,
                label_width,
            );
        }
        if extra_desc > 0
            && let Some(desc) = self
                .options()
                .get(self.focused)
                .and_then(|o| o.description.as_deref())
        {
            let desc_y = self.details_area.bottom() + gap as u16 + visible as u16;
            frame.render_widget(
                Line::styled(
                    pp_tui_render::text::clip(&display_text(desc), usize::from(inner.width), true),
                    Style::new().fg(palette.muted),
                ),
                Rect::new(inner.x, desc_y, inner.width, 1),
            );
        }
        if footer > 0 {
            let y = inner.bottom() - 1;
            if bordered {
                frame.render_widget(
                    Line::styled(
                        "─".repeat(usize::from(inner.width)),
                        Style::new().fg(palette.dim),
                    ),
                    Rect::new(inner.x, y - 1, inner.width, 1),
                );
            }
            frame.render_widget(
                self.hint(inner.width),
                Rect::new(inner.x, y, inner.width, 1),
            );
        }
    }

    fn hint(&self, width: u16) -> Line<'static> {
        const WIDE: &str = "   ";
        const NARROW: &str = " · ";
        let (keys, separator): (&[(&str, &str)], &str) = match (width, self.details_limit > 0) {
            (61.., true) => (
                &[
                    ("↑/↓", "choose"),
                    ("Enter", "confirm"),
                    ("Esc", "cancel"),
                    ("PgUp/PgDn", "details"),
                ],
                WIDE,
            ),
            (36.., true) => (
                &[("↑/↓", ""), ("Enter", ""), ("Esc", ""), ("PgUp/PgDn", "")],
                WIDE,
            ),
            (_, true) => (&[("Enter", ""), ("Esc", ""), ("PgUp/PgDn", "")], NARROW),
            (40.., false) => (
                &[("↑/↓", "choose"), ("Enter", "confirm"), ("Esc", "cancel")],
                WIDE,
            ),
            _ => (&[("↑/↓", ""), ("Enter", ""), ("Esc", "")], NARROW),
        };
        let palette = themes::palette();
        let label_style = Style::new().fg(palette.muted);
        let separator_style = Style::new().fg(palette.dim);
        let mut spans = Vec::new();
        for (index, (key, label)) in keys.iter().enumerate() {
            if index > 0 {
                spans.push(Span::styled(separator, separator_style));
            }
            spans.push(pp_tui_render::key_hint::key(*key));
            if !label.is_empty() {
                spans.push(Span::styled(format!(" {label}"), label_style));
            }
        }
        Line::from(spans)
    }

    fn draw_option(
        &self,
        frame: &mut Frame,
        row: Rect,
        option: &AskOption,
        focused: bool,
        label_width: Option<usize>,
    ) {
        let palette = themes::palette();
        let color = if option.label == "Deny" {
            palette.removed
        } else if focused {
            palette.accent
        } else {
            palette.text
        };
        let mut style = Style::new().fg(color);
        if focused {
            style = style.bold();
            frame.render_widget(
                Block::new().style(Style::new().bg(palette.panel_alt_bg)),
                row,
            );
        }
        let marker = match (focused, themes::is_ascii()) {
            (true, true) => "> ",
            (true, false) => "❯ ",
            (false, _) => "  ",
        };
        let marker = if row.width > 2 { marker } else { "" };
        let label = display_text(&option.label);
        let mut spans = vec![
            Span::styled(marker, Style::new().fg(palette.accent).bold()),
            Span::styled(label.to_string(), style),
        ];
        // The description column aligns to the longest label; `None` means this card is too narrow to show descriptions.
        if let (Some(label_width), Some(description)) = (
            label_width,
            option
                .description
                .as_deref()
                .filter(|text| !text.is_empty()),
        ) {
            let label_used = Span::raw(label.as_ref()).width();
            spans.push(Span::raw(
                " ".repeat(label_width.saturating_sub(label_used) + DESCRIPTION_GAP),
            ));
            spans.push(Span::styled(
                display_text(description).into_owned(),
                Style::new().fg(palette.muted),
            ));
        }
        frame.render_widget(Line::from(spans), row);
    }
}
