use super::*;
use crate::tui::settings::{Tab, render as settings_render};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState},
};

pub(super) const MAX_LIST_ROWS: u16 = 8;

impl Panel {
    pub(in crate::tui) fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.area = area;
        self.sidebar_area = Rect::default();
        self.list_area = Rect::default();
        self.preview_area = Rect::default();
        let appearance = self.preview_appearance();
        let p = palette_for(appearance.theme);
        let inner = settings_render::draw_frame(frame, area, Tab::Themes, p);
        if inner.is_empty() {
            return;
        }

        let (body, footer_area) = if inner.height >= 2 {
            let sections =
                Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
            (sections[0], sections[1])
        } else {
            (inner, Rect::default())
        };
        let (sidebar, right_area) = settings_render::split_body(frame, body, p);
        self.sidebar_area = sidebar;
        if sidebar.is_empty() {
            self.sidebar_focus = false;
        } else {
            self.draw_sidebar(frame, sidebar, p, appearance.icons);
        }

        self.draw_right(frame, right_area, p, appearance);
        self.draw_footer(frame, footer_area, p);
    }

    fn draw_sidebar(&self, frame: &mut Frame, area: Rect, p: &Palette, selected_icons: IconMode) {
        if area.is_empty() {
            return;
        }
        let items = [
            (
                self.category == Category::IconMode,
                match selected_icons {
                    IconMode::Nerd => "\u{f0279}",
                    IconMode::Unicode => "◈",
                    IconMode::Ascii => "I",
                },
                "Icon Style",
                selected_icons.as_str().to_owned(),
            ),
            (
                self.category == Category::Theme,
                match selected_icons {
                    IconMode::Nerd => "\u{f09a9}",
                    IconMode::Unicode => "✦",
                    IconMode::Ascii => "T",
                },
                "Color Theme",
                Theme::ALL.len().to_string(),
            ),
            (
                self.category == Category::Tools,
                match selected_icons {
                    IconMode::Nerd => "\u{f0ad}",
                    IconMode::Unicode => "⌘",
                    IconMode::Ascii => "C",
                },
                "Tools",
                ToolStyle::ALL.len().to_string(),
            ),
        ];
        let mut lines = Vec::with_capacity(items.len());
        for (active, icon, name, count) in items {
            let label_style = if active {
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(p.activity)
            };
            let used = Line::from(format!("  {icon} {name}{count}")).width();
            let gap = usize::from(area.width.saturating_sub(1))
                .saturating_sub(used)
                .max(1);
            lines.push(Line::from(vec![
                Span::styled(
                    if active && self.sidebar_focus {
                        "❯ "
                    } else {
                        "  "
                    },
                    label_style,
                ),
                Span::styled(format!("{icon} "), label_style),
                Span::styled(name, label_style),
                Span::styled(
                    format!("{}{count}", " ".repeat(gap)),
                    Style::default().fg(p.muted),
                ),
            ]));
        }
        frame.render_widget(Paragraph::new(lines), area);
    }

    pub(super) fn draw_right(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        p: &Palette,
        appearance: Appearance,
    ) {
        if area.is_empty() {
            return;
        }
        // Size the top list slot from the largest row count across all categories (capped at MAX_LIST_ROWS) so the preview never jumps when switching category while the preview still gets ample height.
        let max_list_rows = (IconMode::ALL
            .len()
            .max(Theme::ALL.len())
            .max(ToolStyle::ALL.len()) as u16)
            .min(MAX_LIST_ROWS);
        let list_area = if area.height >= 12 {
            let list_height = max_list_rows.min(area.height - 6);
            let spacer = u16::from(area.height > list_height + 8);
            let list_area = Rect::new(area.x, area.y, area.width, list_height);
            let preview_y = area.y + list_height + spacer;
            let preview_area = Rect::new(
                area.x,
                preview_y,
                area.width,
                area.bottom().saturating_sub(preview_y),
            );
            self.preview_area = preview_area;
            if self.category == Category::Tools {
                super::tools_preview::draw(
                    frame,
                    preview_area,
                    p,
                    appearance,
                    &mut self.preview_scroll,
                    &mut self.preview_cache,
                );
            } else {
                super::preview::draw(
                    frame,
                    preview_area,
                    p,
                    appearance,
                    self.category,
                    &mut self.preview_scroll,
                    &mut self.preview_cache,
                );
            }
            list_area
        } else {
            self.preview_scroll.total = 0;
            self.preview_scroll.visible = 0;
            area
        };
        self.draw_list(frame, list_area, p, appearance.icons);
    }

    fn draw_list(&mut self, frame: &mut Frame, area: Rect, p: &Palette, icons: IconMode) {
        if area.is_empty() {
            self.list_area = area;
            return;
        }
        let total = self.list_len();
        let visible = usize::from(area.height).max(1);
        let selected_idx = self.selected_index();
        self.list_scroll = self.list_scroll.min(total.saturating_sub(visible));
        if selected_idx < self.list_scroll {
            self.list_scroll = selected_idx;
        } else if selected_idx >= self.list_scroll + visible {
            self.list_scroll = selected_idx + 1 - visible;
        }
        let has_scrollbar = total > visible && area.width > 1;
        let rows_area = if has_scrollbar {
            Rect::new(area.x, area.y, area.width - 1, area.height)
        } else {
            area
        };
        let scrollbar_area =
            has_scrollbar.then(|| Rect::new(area.right() - 1, area.y, 1, area.height));
        self.list_area = rows_area;
        let saved_dot = match icons {
            IconMode::Nerd => "\u{f0765}",
            IconMode::Unicode => "●",
            IconMode::Ascii => "*",
        };
        let other_dot = match icons {
            IconMode::Nerd => "\u{f0766}",
            IconMode::Unicode => "○",
            IconMode::Ascii => "o",
        };

        match self.category {
            Category::IconMode => {
                for (row, (idx, mode)) in IconMode::ALL
                    .iter()
                    .copied()
                    .enumerate()
                    .skip(self.list_scroll)
                    .take(visible)
                    .enumerate()
                {
                    let selected = idx == self.icon_index && !self.sidebar_focus;
                    let is_saved = mode == self.saved.icons;
                    let row_bg = if selected { p.panel_alt_bg } else { p.panel_bg };
                    let marker = if selected { "❯ " } else { "  " };
                    let dot = if is_saved { saved_dot } else { other_dot };
                    let dot_color = if is_saved { p.added } else { p.muted };
                    let sample = match mode {
                        IconMode::Nerd => "\u{f1d9} \u{ec19} \u{f07c} \u{f00c}",
                        IconMode::Unicode => "➤ ◈ ⌂ ✓",
                        IconMode::Ascii => "> @ / * +",
                    };
                    let row_rect =
                        Rect::new(rows_area.x, rows_area.y + row as u16, rows_area.width, 1);
                    frame.render_widget(
                        Block::default().style(Style::default().bg(row_bg)),
                        row_rect,
                    );
                    let line = Line::from(vec![
                        Span::styled(
                            marker,
                            Style::default()
                                .fg(p.accent)
                                .bg(row_bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("{dot} "), Style::default().fg(dot_color).bg(row_bg)),
                        Span::styled(
                            format!("{:<10}", mode.label()),
                            Style::default()
                                .fg(if selected { p.accent } else { p.text })
                                .bg(row_bg)
                                .add_modifier(if selected {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(
                            format!(" ({})", mode.as_str()),
                            Style::default().fg(p.muted).bg(row_bg),
                        ),
                        Span::styled(
                            format!("  {sample}"),
                            Style::default().fg(p.status_model).bg(row_bg),
                        ),
                        Span::styled(
                            format!("  {}", mode.description()),
                            Style::default().fg(p.muted).bg(row_bg),
                        ),
                    ]);
                    frame.render_widget(line, row_rect);
                }
            }
            Category::Theme => {
                for (row, (idx, theme)) in Theme::ALL
                    .iter()
                    .copied()
                    .enumerate()
                    .skip(self.list_scroll)
                    .take(visible)
                    .enumerate()
                {
                    let selected = idx == self.theme_index && !self.sidebar_focus;
                    let is_saved = theme == self.saved.theme;
                    let row_bg = if selected { p.panel_alt_bg } else { p.panel_bg };
                    let marker = if selected { "❯ " } else { "  " };
                    let dot = if is_saved { saved_dot } else { other_dot };
                    let dot_color = if is_saved { p.added } else { p.muted };
                    let row_rect =
                        Rect::new(rows_area.x, rows_area.y + row as u16, rows_area.width, 1);
                    frame.render_widget(
                        Block::default().style(Style::default().bg(row_bg)),
                        row_rect,
                    );
                    let mut spans = vec![
                        Span::styled(
                            marker,
                            Style::default()
                                .fg(p.accent)
                                .bg(row_bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("{dot} "), Style::default().fg(dot_color).bg(row_bg)),
                        Span::styled(
                            format!("{:<16}", theme.label()),
                            Style::default()
                                .fg(if selected { p.accent } else { p.text })
                                .bg(row_bg)
                                .add_modifier(if selected {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(" ", Style::default().bg(row_bg)),
                    ];
                    for color in palette_for(theme).swatch() {
                        spans.push(Span::styled("██", Style::default().fg(color).bg(row_bg)));
                    }
                    spans.push(Span::styled(
                        format!("  {}", theme.description()),
                        Style::default().fg(p.muted).bg(row_bg),
                    ));
                    frame.render_widget(Line::from(spans), row_rect);
                }
            }
            Category::Tools => {
                for (row, (idx, style)) in ToolStyle::ALL
                    .iter()
                    .copied()
                    .enumerate()
                    .skip(self.list_scroll)
                    .take(visible)
                    .enumerate()
                {
                    let selected = idx == self.tools_index && !self.sidebar_focus;
                    let is_saved = style == self.saved.tools;
                    let row_bg = if selected { p.panel_alt_bg } else { p.panel_bg };
                    let marker = if selected { "❯ " } else { "  " };
                    let dot = if is_saved { saved_dot } else { other_dot };
                    let dot_color = if is_saved { p.added } else { p.muted };
                    let motif = tool_style_motif(style, icons == IconMode::Ascii);
                    let row_rect =
                        Rect::new(rows_area.x, rows_area.y + row as u16, rows_area.width, 1);
                    frame.render_widget(
                        Block::default().style(Style::default().bg(row_bg)),
                        row_rect,
                    );
                    let line = Line::from(vec![
                        Span::styled(
                            marker,
                            Style::default()
                                .fg(p.accent)
                                .bg(row_bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("{dot} "), Style::default().fg(dot_color).bg(row_bg)),
                        Span::styled(
                            format!("{:<10}", style.label()),
                            Style::default()
                                .fg(if selected { p.accent } else { p.text })
                                .bg(row_bg)
                                .add_modifier(if selected {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(
                            format!(" {motif:<5}"),
                            Style::default().fg(p.status_model).bg(row_bg),
                        ),
                        Span::styled(
                            format!(" {}", style.description()),
                            Style::default().fg(p.muted).bg(row_bg),
                        ),
                    ]);
                    frame.render_widget(line, row_rect);
                }
            }
        }

        if let Some(sb_area) = scrollbar_area {
            let mut state =
                ScrollbarState::new(total.saturating_sub(visible) + 1).position(self.list_scroll);
            frame.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .begin_symbol(None)
                    .end_symbol(None)
                    .track_style(Style::default().fg(p.dim).bg(p.panel_bg))
                    .thumb_style(Style::default().fg(p.panel_border).bg(p.panel_bg)),
                sb_area,
                &mut state,
            );
        }
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect, p: &Palette) {
        if area.is_empty() {
            return;
        }
        if let Some(error) = &self.error {
            frame.render_widget(
                Line::styled(error.as_str(), Style::default().fg(p.removed)),
                area,
            );
            return;
        }
        if self.busy {
            frame.render_widget(
                Line::styled(
                    match self.category {
                        Category::IconMode => "Saving icon style...",
                        Category::Theme => "Saving color theme...",
                        Category::Tools => "Saving tool card style...",
                    },
                    Style::default().fg(p.accent),
                ),
                area,
            );
            return;
        }
        let hint = if self.sidebar_focus {
            "`←/→` tabs · `↑↓` setting · `Tab/Enter` focus list · `J/K` or wheel scroll preview · `Esc` cancel"
        } else if self.sidebar_area.width > 0 {
            "`←/→` tabs · `Tab` focus · `↑↓` preview · `J/K/Ctrl+U/D` or wheel scroll · `Enter` save · `Esc` cancel"
        } else {
            "`←/→` tabs · `Tab` next setting · `↑↓` preview · `J/K/Ctrl+U/D` scroll · `Enter` save · `Esc` cancel"
        };
        frame.render_widget(crate::tui::key_hint::line(hint), area);
    }
}

fn tool_style_motif(style: ToolStyle, ascii: bool) -> &'static str {
    if ascii {
        match style {
            ToolStyle::Classic | ToolStyle::Classic2 => "+-+",
            ToolStyle::Rail => "*|`",
            ToolStyle::Slab => "|=-",
            ToolStyle::Badge => "[#]",
            ToolStyle::Hanging => "*\\-",
            ToolStyle::Ledger => "---",
        }
    } else {
        match style {
            ToolStyle::Classic | ToolStyle::Classic2 => "╭─╮",
            ToolStyle::Rail => "●│╰",
            ToolStyle::Slab => "▌▀▄",
            ToolStyle::Badge => "[■]",
            ToolStyle::Hanging => "●⎿ ",
            ToolStyle::Ledger => "───",
        }
    }
}
