//! Shared settings frame and tab hit testing, plus the grouped General page.
use super::*;
use crate::themes::{Palette, palette};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};

struct TabSlot {
    tab: Tab,
    text: String,
    start_col: u16,
    end_col: u16,
}

fn sidebar_width(width: u16) -> u16 {
    if width >= 54 {
        (width / 4).clamp(20, 36)
    } else {
        0
    }
}

fn tab_label(tab: Tab) -> String {
    let icon = match (crate::themes::current_icons(), tab) {
        (pp_config::config::IconMode::Nerd, Tab::General) => "\u{f013}",
        (pp_config::config::IconMode::Nerd, Tab::Roles) => "\u{f0c0}",
        (pp_config::config::IconMode::Nerd, Tab::Themes) => "\u{f1fc}",
        (pp_config::config::IconMode::Nerd, Tab::Skills) => "\u{f0e7}",
        (pp_config::config::IconMode::Nerd, Tab::Hooks) => "\u{f0c1}",
        (pp_config::config::IconMode::Unicode, Tab::General) => "≡",
        (pp_config::config::IconMode::Unicode, Tab::Roles) => "◈",
        (pp_config::config::IconMode::Unicode, Tab::Themes) => "✦",
        (pp_config::config::IconMode::Unicode, Tab::Skills) => "❖",
        (pp_config::config::IconMode::Unicode, Tab::Hooks) => "↪",
        (pp_config::config::IconMode::Ascii, Tab::General) => "*",
        (pp_config::config::IconMode::Ascii, Tab::Roles) => "@",
        (pp_config::config::IconMode::Ascii, Tab::Themes) => "~",
        (pp_config::config::IconMode::Ascii, Tab::Skills) => "+",
        (pp_config::config::IconMode::Ascii, Tab::Hooks) => ">",
    };
    format!("{icon} {}", tab.label())
}

fn tab_slots(active: Tab, area: Rect) -> Vec<TabSlot> {
    let labels = Tab::ALL.map(tab_label);
    let widths: u16 = labels
        .iter()
        .map(|text| Line::from(text.as_str()).width() as u16)
        .sum();
    let avail = area.width.saturating_sub(2);
    let gaps = Tab::ALL.len() as u16 - 1;
    let (tabs, gap) = if widths + gaps <= avail {
        (
            Tab::ALL.into_iter().zip(labels).collect::<Vec<_>>(),
            ((avail - widths) / gaps).clamp(1, 5),
        )
    } else if Tab::ALL
        .iter()
        .map(|tab| tab.label().len() as u16)
        .sum::<u16>()
        + gaps
        <= avail
    {
        (
            Tab::ALL
                .into_iter()
                .map(|tab| (tab, tab.label().to_owned()))
                .collect(),
            1,
        )
    } else {
        (vec![(active, tab_label(active))], 1)
    };

    let mut cursor = area.x + 1;
    tabs.into_iter()
        .map(|(tab, text)| {
            let start_col = cursor;
            let end_col = start_col
                .saturating_add(Line::from(text.as_str()).width() as u16)
                .min(area.right());
            cursor = end_col.saturating_add(gap);
            TabSlot {
                tab,
                text,
                start_col,
                end_col,
            }
        })
        .collect()
}

pub fn draw_frame(frame: &mut Frame, area: Rect, active: Tab, p: &Palette) -> Rect {
    if area.is_empty() {
        return area;
    }
    frame.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(p.panel_bg).fg(p.text))
        .border_style(Style::default().fg(p.panel_border))
        .title(Line::styled(" Settings ", Style::default().fg(p.accent)).left_aligned());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.is_empty() {
        return inner;
    }
    for slot in tab_slots(active, inner) {
        let style = if slot.tab == active {
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.activity)
        };
        frame.render_widget(
            Line::styled(slot.text, style),
            Rect::new(slot.start_col, inner.y, slot.end_col - slot.start_col, 1),
        );
    }
    let header_height = if inner.height >= 3 { 2 } else { 1 };
    if header_height == 2 {
        let rule = Line::from(vec![
            Span::raw("├"),
            Span::raw("─".repeat(usize::from(inner.width))),
            Span::raw("┤"),
        ])
        .style(Style::default().fg(p.panel_border));
        frame.render_widget(rule, Rect::new(area.x, inner.y + 1, area.width, 1));
    }
    Rect::new(
        inner.x,
        inner.y + header_height,
        inner.width,
        inner.height - header_height,
    )
}

pub fn tab_at_column(active: Tab, area: Rect, column: u16, row: u16) -> Option<Tab> {
    let inner = area.inner(ratatui::layout::Margin::new(1, 1));
    if row != inner.y || !inner.contains((column, row).into()) {
        return None;
    }
    tab_slots(active, inner)
        .into_iter()
        .find(|slot| column >= slot.start_col && column < slot.end_col)
        .map(|slot| slot.tab)
}

fn section_heading(label: impl Into<String>, p: &Palette) -> Line<'static> {
    Line::from(vec![
        Span::raw("  "),
        Span::styled(
            label.into(),
            Style::default()
                .fg(p.activity)
                .add_modifier(Modifier::UNDERLINED),
        ),
    ])
}

pub struct SidebarEntry<'a> {
    pub active: bool,
    pub icon: Option<(&'a str, ratatui::style::Color)>,
    pub label: &'a str,
    pub count: Option<&'a str>,
}

pub fn sidebar_row(
    focused: bool,
    entry: &SidebarEntry<'_>,
    width: u16,
    inactive_label: ratatui::style::Color,
    p: &Palette,
) -> Line<'static> {
    let prefix = if entry.active && focused {
        "❯ "
    } else {
        "  "
    };
    let label_style = if entry.active {
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(inactive_label)
    };
    let mut spans = vec![Span::styled(prefix, label_style)];
    let mut used = Line::from(prefix).width();
    if let Some((icon, color)) = entry.icon {
        let icon_text = format!("{icon} ");
        used += Line::from(icon_text.as_str()).width();
        spans.push(Span::styled(
            icon_text,
            if entry.active {
                label_style
            } else {
                Style::default().fg(color)
            },
        ));
    }
    used += Line::from(entry.label).width();
    spans.push(Span::styled(entry.label.to_owned(), label_style));
    if let Some(count) = entry.count {
        used += Line::from(count).width();
        let gap = usize::from(width.saturating_sub(1))
            .saturating_sub(used)
            .max(1);
        spans.push(Span::styled(
            format!("{}{count}", " ".repeat(gap)),
            Style::default().fg(p.muted),
        ));
    }
    Line::from(spans)
}

pub fn draw_sidebar(
    frame: &mut Frame,
    area: Rect,
    focused: bool,
    entries: &[SidebarEntry<'_>],
    p: &Palette,
) {
    if area.is_empty() {
        return;
    }
    let lines: Vec<Line<'static>> = entries
        .iter()
        .map(|entry| sidebar_row(focused, entry, area.width, p.activity, p))
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

pub fn split_body(frame: &mut Frame, body: Rect, p: &Palette) -> (Rect, Rect) {
    let width = sidebar_width(body.width);
    if body.is_empty() || width == 0 {
        return (Rect::default(), body);
    }
    let sidebar = Rect::new(body.x, body.y, width, body.height);
    let divider = Rect::new(sidebar.right(), body.y, 1, body.height);
    frame.render_widget(
        Paragraph::new(vec![Line::raw("│"); usize::from(divider.height)])
            .style(Style::default().fg(p.muted)),
        divider,
    );
    let content = Rect::new(divider.right(), body.y, body.width - width - 1, body.height);
    (sidebar, content)
}

impl Panel {
    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.area = area;
        self.sidebar_area = Rect::default();
        self.list_area = Rect::default();
        let p = palette();
        let inner = draw_frame(frame, area, Tab::General, p);
        if inner.is_empty() {
            return;
        }

        let (body, detail_area, footer_area) = if inner.height >= 6 {
            let sections = Layout::vertical([
                Constraint::Min(2),
                Constraint::Length(1),
                Constraint::Length(2),
                Constraint::Length(1),
            ])
            .split(inner);
            crate::chrome::draw_border_rule(frame, sections[1], p.muted);
            (sections[0], sections[2], sections[3])
        } else if inner.height >= 3 {
            let sections =
                Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
            (sections[0], Rect::default(), sections[1])
        } else {
            (inner, Rect::default(), Rect::default())
        };

        (self.sidebar_area, self.list_area) = split_body(frame, body, p);
        if self.sidebar_area.is_empty() {
            self.sidebar_focus = false;
        } else {
            self.draw_sidebar(frame, self.sidebar_area, p);
        }
        self.draw_items(frame, self.list_area, p);
        self.draw_detail(frame, detail_area, p);
        self.draw_footer(frame, footer_area, p);
    }

    fn draw_sidebar(&self, frame: &mut Frame, area: Rect, p: &crate::themes::Palette) {
        let active = self.category_index();
        let entries: Vec<_> = Category::ALL
            .iter()
            .enumerate()
            .map(|(idx, category)| SidebarEntry {
                active: idx == active,
                icon: None,
                label: category.label(),
                count: None,
            })
            .collect();
        draw_sidebar(frame, area, self.sidebar_focus, &entries, p);
    }

    fn draw_items(&mut self, frame: &mut Frame, area: Rect, p: &Palette) {
        let Some(settings) = &self.settings else {
            let msg = if self.busy {
                "Loading settings.yml..."
            } else {
                "Failed to load settings.yml"
            };
            frame.render_widget(Line::styled(msg, Style::default().fg(p.activity)), area);
            return;
        };
        let visible = usize::from(area.height);
        if area.is_empty() {
            return;
        }
        let rows: Vec<_> = setting_rows().collect();
        let current = self.selected_row;
        let group_start = if matches!(
            rows.get(current.saturating_sub(1)),
            Some(SettingRow::Heading(_))
        ) && visible > 1
        {
            current.saturating_sub(1)
        } else {
            current
        };
        self.item_scroll = self
            .item_scroll
            .min(rows.len().saturating_sub(visible))
            .min(group_start)
            .max((current + 1).saturating_sub(visible));

        let item_indent = if area.width >= 12 { 2 } else { 0 };
        let item_width = area.width - item_indent;
        let value_offset = item_width
            .saturating_sub((item_width / 3).clamp(1, 12))
            .min(34);
        let active_group = self.selected_category();
        for (i, row) in rows.iter().enumerate().skip(self.item_scroll).take(visible) {
            let y = area.y + (i - self.item_scroll) as u16;
            match row {
                SettingRow::Heading(category) => {
                    frame.render_widget(
                        section_heading(category.label(), p),
                        Rect::new(area.x, y, area.width, 1),
                    );
                }
                SettingRow::Item(item) => {
                    let selected = i == current && !self.sidebar_focus;
                    let value_width = usize::from(item_width - value_offset);
                    let value = if selected && let Some(edit) = &self.editing {
                        let inner_budget = value_width.saturating_sub(3);
                        let (tail, _) = if inner_budget > 1
                            && Span::raw(edit.buffer.as_str()).width() > inner_budget
                        {
                            pp_tui_render::text::clip_tail(&edit.buffer, inner_budget - 1)
                        } else {
                            (edit.buffer.as_str(), 0)
                        };
                        let shown = if tail.len() < edit.buffer.len() {
                            format!("…{tail}")
                        } else {
                            edit.buffer.clone()
                        };
                        format!("[{shown}|]")
                    } else {
                        item.display_value(settings)
                    };
                    let (prefix, label, value_color) = if selected {
                        ("❯ ", p.accent, p.accent)
                    } else if item.category == active_group {
                        ("  ", p.text, p.activity)
                    } else {
                        ("  ", p.activity, p.activity)
                    };
                    frame.render_widget(
                        Line::styled(
                            format!("{prefix}{}", item.label),
                            Style::default().fg(label),
                        ),
                        Rect::new(area.x + item_indent, y, value_offset.saturating_sub(1), 1),
                    );
                    frame.render_widget(
                        Line::styled(value, Style::default().fg(value_color)),
                        Rect::new(
                            area.x + item_indent + value_offset,
                            y,
                            item_width - value_offset,
                            1,
                        ),
                    );
                }
            }
        }
    }

    fn draw_detail(&self, frame: &mut Frame, area: Rect, p: &crate::themes::Palette) {
        let mut lines = Vec::new();
        if let Some(item) = self.selected_item() {
            lines.push(Line::from(vec![
                Span::styled(
                    item.key,
                    Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                ),
                Span::styled(" — ", Style::default().fg(p.muted)),
                Span::styled(item.description, Style::default().fg(p.text)),
            ]));
        }
        lines.push(Line::styled(
            format!("File: {}", self.settings_display_path),
            Style::default().fg(p.muted),
        ));
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect, p: &crate::themes::Palette) {
        let line = if let Some(error) = &self.error {
            Line::styled(error.as_str(), Style::default().fg(p.removed))
        } else if let Some(status) = &self.status {
            Line::styled(status.as_str(), Style::default().fg(p.added))
        } else if let Some(edit) = &self.editing {
            let hint = match edit.kind {
                EditInputKind::Text => {
                    "Type editor command (empty = auto) · `Ctrl+U` clear · `Enter` save · `Esc` cancel"
                }
                EditInputKind::Int | EditInputKind::Float => {
                    "Type value · `Enter` save · `Esc` cancel edit"
                }
            };
            pp_tui_render::key_hint::line(hint)
        } else {
            pp_tui_render::key_hint::fit_best(
                &[
                    "`←/→` tabs · `Tab` focus · `↑/↓` move · `-/+/Space` adjust · `Enter` edit · `r` reload · `Esc` close",
                    "`←/→` tabs · `↑/↓` move · `Space` toggle · `Enter` edit · `Esc` close",
                    "`←/→` tabs · `Enter` edit · `Esc` close",
                ],
                area.width,
            )
        };
        frame.render_widget(line, area);
    }
}
