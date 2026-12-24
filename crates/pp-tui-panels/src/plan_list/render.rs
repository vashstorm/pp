//! Drawing of the list, search row and confirmation dialog, plus path/category/time formatting.

use super::*;

impl Panel {
    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        frame.render_widget(Clear, area);
        if area.is_empty() {
            return;
        }
        frame.render_widget(
            Block::default()
                .borders(Borders::TOP)
                .border_style(Style::default().fg(muted()))
                .title(Line::styled(
                    " Plan list ",
                    Style::default().fg(accent()).add_modifier(Modifier::BOLD),
                )),
            area,
        );
        if area.height < 2 {
            return;
        }
        let mut y = area.y + 1;
        let bottom = area.bottom();
        // Category tab row: All / Drafts / Done.
        if y < bottom {
            let mut spans = Vec::with_capacity(6);
            for tab in [Tab::All, Tab::Drafts, Tab::Done] {
                spans.push(Span::styled(
                    format!(" {} ", tab.label()),
                    if tab == self.tab {
                        Style::default()
                            .fg(if tab == Tab::All { code() } else { tab.color() })
                            .add_modifier(Modifier::BOLD | Modifier::REVERSED)
                    } else {
                        Style::default().fg(tab.color())
                    },
                ));
                spans.push(Span::raw(" "));
            }
            frame.render_widget(Line::from(spans), Rect::new(area.x, y, area.width, 1));
            y += 1;
        }
        // Input row: the rename editor takes precedence, every other state shows the search entry.
        let mut cursor = None;
        if y < bottom.saturating_sub(1) {
            if let Some(name) = &self.rename {
                let row = Rect::new(area.x, y, area.width, 1);
                let prefix = "rename> ";
                let prefix_width = (prefix.len() as u16).min(row.width.saturating_sub(1));
                frame.render_widget(
                    Line::styled(prefix, Style::default().fg(accent())),
                    Rect::new(row.x, row.y, prefix_width, 1),
                );
                let input = Rect::new(
                    row.x + prefix_width,
                    row.y,
                    row.width.saturating_sub(prefix_width),
                    1,
                );
                let available = usize::from(input.width.saturating_sub(1));
                let (tail, width) = pp_tui_render::text::clip_tail(name, available);
                frame.render_widget(Line::styled(tail, Style::default().fg(accent())), input);
                if input.width > 0 {
                    cursor = Some((input.x + width as u16, input.y));
                }
            } else {
                cursor = self.draw_search(frame, Rect::new(area.x, y, area.width, 1));
            }
            y += 1;
        }
        // Error row: keep the old list and input, showing only a visible notice.
        if y < bottom
            && let Some(error) = &self.error
        {
            frame.render_widget(
                Line::styled(error.clone(), Style::default().fg(removed())),
                Rect::new(area.x, y, area.width, 1),
            );
            y += 1;
        }
        // Bottom hints and diagnostics; diagnostics take at most two rows and are truncated beyond that.
        let diagnostics = self.listing.diagnostics.len().min(2) as u16;
        let hint_y = bottom.saturating_sub(1 + diagnostics);
        if y < hint_y {
            let path_rows = hint_y.saturating_sub(y + 1);
            let lines = if self.loaded
                && path_rows > 0
                && let Some(path) = self.displayed_path()
            {
                wrap_block(
                    Line::styled(
                        format!("Path: {}", path.display()),
                        Style::default().fg(muted()),
                    ),
                    area.width,
                    "",
                )
            } else {
                Vec::new()
            };
            let list_bottom = hint_y - lines.len().min(usize::from(path_rows)) as u16;
            let list_area = Rect::new(area.x, y, area.width, list_bottom - y);
            self.draw_entries(frame, list_area);
            for (row, line) in (list_bottom..hint_y).zip(lines) {
                frame.render_widget(line, Rect::new(area.x, row, area.width, 1));
            }
        }
        for (index, diagnostic) in self.listing.diagnostics.iter().take(2).enumerate() {
            let y = hint_y + index as u16;
            if y >= bottom.saturating_sub(1) {
                break;
            }
            frame.render_widget(
                Line::styled(
                    display_text(diagnostic).into_owned(),
                    Style::default().fg(dim()),
                ),
                Rect::new(area.x, y, area.width, 1),
            );
        }
        if let Some(label) = self.phase.busy_label().filter(|_| self.loaded) {
            frame.render_widget(
                Line::styled(format!(" {label}"), Style::default().fg(accent())),
                Rect::new(area.x, bottom - 1, area.width, 1),
            );
        } else {
            let hint = if self.rename.is_some() {
                RENAME_HINT
            } else if self.confirm.is_some() {
                CONFIRM_HINT
            } else if self.searching {
                SEARCH_HINT
            } else {
                HINT
            };
            frame.render_widget(
                pp_tui_render::key_hint::fit_best(
                    &[
                        hint,
                        "`↑/↓` move · `Enter` open · `n` new · `r` rename · `d` delete · `Esc` close",
                        "`Enter` open · `n` new · `d` delete · `Esc` close",
                    ],
                    area.width,
                ),
                Rect::new(area.x, bottom - 1, area.width, 1),
            );
        }
        if self.confirm.is_some() {
            self.draw_confirmation(frame, area);
        }
        if let Some((x, y)) = cursor {
            frame.set_cursor_position((x, y));
        }
    }

    fn draw_search(&self, frame: &mut Frame, area: Rect) -> Option<(u16, u16)> {
        let prefix = "Search: ";
        // While editing, leave at least one column for the cursor; narrow windows shorten the prefix first.
        let prefix_width =
            (prefix.len() as u16).min(area.width.saturating_sub(u16::from(self.searching)));
        frame.render_widget(
            Line::styled(prefix, Style::default().fg(muted())),
            Rect::new(area.x, area.y, prefix_width, 1),
        );
        let input = Rect::new(area.x + prefix_width, area.y, area.width - prefix_width, 1);
        if !self.searching && self.query.is_empty() {
            frame.render_widget(
                pp_tui_render::key_hint::line("Press `/` to search")
                    .style(Style::default().fg(dim())),
                input,
            );
            return None;
        }
        let available = usize::from(input.width.saturating_sub(u16::from(self.searching)));
        // Clip the tail by whole graphemes and screen columns so CJK, combining characters or emoji are never split.
        let (tail, width) = pp_tui_render::text::clip_tail(&self.query, available);
        frame.render_widget(Line::styled(tail, Style::default().fg(accent())), input);
        self.searching.then_some((input.x + width as u16, input.y))
    }

    /// Centered delete-confirmation box: clear the interior before drawing the border so list rows behind it do not show through;
    /// the content is the full relative path, a fixed hint and a button row defaulting to Cancel.
    fn draw_confirmation(&mut self, frame: &mut Frame, area: Rect) {
        if area.width < 28 || area.height < 9 {
            if area.height > 0 && area.width > 0 {
                let target = self
                    .confirm
                    .as_ref()
                    .map(|c| c.path.as_str())
                    .unwrap_or("plan");
                let text = format!("Delete {target}? Enter confirm · Esc cancel");
                let y = area.bottom() - 1;
                frame.render_widget(Clear, Rect::new(area.x, y, area.width, 1));
                frame.render_widget(
                    Line::styled(
                        pp_tui_render::text::clip(&text, usize::from(area.width), true),
                        Style::default().fg(pp_tui_render::transcript_style::error_border()),
                    ),
                    Rect::new(area.x, y, area.width, 1),
                );
            }
            return;
        }
        let width = area.width.saturating_sub(4).min(72);
        let height = 7.min(area.height.saturating_sub(2));
        let area = Rect {
            x: area.x + (area.width - width) / 2,
            y: area.y + (area.height - height) / 2,
            width,
            height,
        };
        // List rows are drawn first in the same frame, Block only draws the border and the body spans just its actual columns,
        // so not clearing first would let row content leak into blank interior rows and past the body's end.
        frame.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(removed()))
            .title(Span::styled(
                " Delete plan? ",
                Style::default().fg(removed()).add_modifier(Modifier::BOLD),
            ));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let Some(confirm) = &mut self.confirm else {
            return;
        };
        if confirm.width != Some(inner.width) {
            let mut lines = wrap_block(
                Line::raw(format!("Path: {}", confirm.path)),
                inner.width,
                "",
            );
            let notice = if confirm.missing {
                DELETE_MISSING_NOTICE
            } else {
                DELETE_NOTICE
            };
            lines.extend(wrap_block(Line::raw(notice), inner.width, ""));
            confirm.lines = lines;
            confirm.width = Some(inner.width);
        }
        if inner.height > 1 {
            for (row, line) in confirm
                .lines
                .iter()
                .take(usize::from(inner.height - 1))
                .enumerate()
            {
                frame.render_widget(
                    line.clone(),
                    Rect::new(inner.x, inner.y + row as u16, inner.width, 1),
                );
            }
        }
        // The description may wrap; the button row is pinned to the bottom of the box and visibility wins when space runs out.
        let button = |label: &str, selected: bool| {
            Span::styled(
                format!(" {label} "),
                if selected {
                    Style::default()
                        .fg(accent())
                        .add_modifier(Modifier::BOLD | Modifier::REVERSED)
                } else {
                    Style::default().fg(muted())
                },
            )
        };
        frame.render_widget(
            Line::from(vec![
                button("Cancel", !confirm.delete_selected),
                Span::raw("  "),
                button("Delete", confirm.delete_selected),
            ]),
            Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
        );
    }

    fn draw_entries(&mut self, frame: &mut Frame, area: Rect) {
        if !self.loaded
            && let Some(label) = self.phase.busy_label()
        {
            frame.render_widget(
                Paragraph::new(label).style(Style::default().fg(accent())),
                area,
            );
            return;
        }
        if self.filtered.is_empty() {
            let message = if !self.query.is_empty() {
                "No matching plans."
            } else if self.tab != Tab::All {
                "No plans in this category."
            } else {
                EMPTY_NEW_PLAN
            };
            frame.render_widget(
                Paragraph::new(message).style(Style::default().fg(muted())),
                area,
            );
            return;
        }
        self.page_size = usize::from(area.height.max(1));
        self.selected = self.selected.min(self.filtered.len().saturating_sub(1));
        self.offset = crate::viewport::offset_for(
            self.offset,
            self.selected,
            self.page_size,
            self.filtered.len(),
        );
        let now = SystemTime::now();
        for (row, &index) in self
            .filtered
            .iter()
            .enumerate()
            .skip(self.offset)
            .take(self.page_size)
        {
            let y = area.y + (row - self.offset) as u16;
            if y >= area.bottom() {
                break;
            }
            let entry = &self.listing.entries[index];
            let selected = row == self.selected;
            let marker = if selected { "❯ " } else { "  " };
            let row_style = if selected {
                Style::default().fg(selected_fg()).bg(selected_bg())
            } else {
                Style::default().bg(if row % 2 == 0 {
                    row_bg()
                } else {
                    alternate_row_bg()
                })
            };
            // Selected rows use dark text throughout so time, title and status stay legible on the light blue background.
            let text_style = |color| {
                if selected {
                    Style::default()
                } else {
                    Style::default().fg(color)
                }
            };
            let age = if entry.missing {
                String::new()
            } else {
                format_age(entry.modified, now)
            };
            let age = format!("{age:<10}  ");
            let prefix_width = 2 + age.len();
            let mut spans = vec![Span::raw(marker), Span::styled(age, text_style(age_fg()))];
            if let Some(error) = &entry.error {
                spans.push(Span::styled(
                    display_text(&entry.file_name).into_owned(),
                    text_style(removed()),
                ));
                spans.push(Span::styled(
                    format!("  {}", display_text(error)),
                    text_style(removed()),
                ));
            } else {
                let badge = if self.tab == Tab::All {
                    format!(" [{}]", category_label(entry.location))
                } else {
                    String::new()
                };
                let title_width =
                    usize::from(area.width).saturating_sub(prefix_width + badge.len());
                let color_index = entry.id.bytes().fold(0usize, |hash, byte| {
                    hash.wrapping_mul(31).wrapping_add(usize::from(byte))
                }) % TITLE_COLORS.len();
                spans.push(Span::styled(
                    truncate_title(&display_text(&entry.title), title_width),
                    text_style(TITLE_COLORS[color_index]),
                ));
                spans.push(Span::styled(
                    badge,
                    text_style(category_color(entry.location)),
                ));
            }
            frame.render_widget(
                Paragraph::new(Line::from(spans)).style(row_style),
                Rect::new(area.x, y, area.width, 1),
            );
        }
    }
}

pub(super) fn relative_path(entry: &PlanListEntry) -> String {
    path_for(&entry.file_name, entry.location)
}

pub(super) fn category_label(location: PlanLocation) -> &'static str {
    match location {
        PlanLocation::Drafts => "Draft",
        PlanLocation::Done => "Done",
    }
}

pub(super) fn category_color(location: PlanLocation) -> Color {
    match location {
        PlanLocation::Drafts => accent(),
        PlanLocation::Done => added(),
    }
}

fn truncate_title(title: &str, width: usize) -> String {
    pp_tui_render::text::clip(title, width, true)
}

fn format_age(time: SystemTime, now: SystemTime) -> String {
    let seconds = now.duration_since(time).unwrap_or_default().as_secs();
    let (value, unit) = match seconds {
        0..60 => return "just now".into(),
        60..3600 => (seconds / 60, "m"),
        3600..86_400 => (seconds / 3600, "h"),
        _ => (seconds / 86_400, "d"),
    };
    format!("{value}{unit} ago")
}
