use super::{Tab, render};
use crate::{commands::hooks, tui::themes};
use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseButton, MouseEventKind};
use pp_runtime::agent::{HookEntry, HookListing};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{List, ListState},
};

pub(in crate::tui) enum Action {
    None,
    Close,
    Toggle { id: String, enabled: bool },
}

#[derive(Default)]
pub(in crate::tui) struct Panel {
    pub area: Rect,
    pub saving: bool,
    rows: Rect,
    selection: ListState,
    message: Option<String>,
}

impl Panel {
    pub fn begin_save(&mut self) {
        self.saving = true;
        self.message = None;
    }

    pub fn finish_save(&mut self, result: Result<()>) {
        self.saving = false;
        self.message = Some(match result {
            Ok(()) => "Hook settings saved.".into(),
            Err(error) => hooks::single_line(&format!("{error:#}")),
        });
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect, listing: Result<&HookListing, &str>) {
        self.area = area;
        let palette = themes::palette();
        let body = render::draw_frame(frame, area, Tab::Hooks, palette);
        if body.is_empty() {
            return;
        }
        let footer = if self.saving {
            "Saving hook settings..."
        } else if let Some(message) = &self.message {
            message
        } else {
            "↑/↓ Select · Enter/Space Toggle · Esc Close"
        };
        frame.render_widget(
            Line::styled(footer, Style::default().fg(palette.activity)),
            Rect::new(body.x, body.bottom() - 1, body.width, 1),
        );
        self.rows = Rect {
            height: body.height - 1,
            ..body
        };

        let listing = match listing
            .and_then(|listing| hooks::empty_message(listing).map_or(Ok(listing), Err))
        {
            Ok(listing) => listing,
            Err(message) => {
                frame.render_widget(Line::raw(message), self.rows);
                return;
            }
        };
        let mut number = 1;
        let mut lines = Vec::new();
        for group in &listing.groups {
            lines.push(Line::styled(
                group.event.as_str(),
                Style::default()
                    .fg(palette.activity)
                    .add_modifier(Modifier::UNDERLINED),
            ));
            lines.extend(group.entries.iter().map(|entry| {
                let color = if entry.native.is_some() && entry.enabled {
                    palette.text
                } else {
                    palette.activity
                };
                Line::styled(
                    hooks::numbered_entry_text(entry, &mut number),
                    Style::default().fg(color),
                )
            }));
        }
        if self
            .selection
            .selected()
            .is_none_or(|index| entry_at(listing, index).is_none())
        {
            self.selection.select(Some(1));
        }
        let list = List::new(lines).highlight_symbol("❯ ").highlight_style(
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD),
        );
        frame.render_stateful_widget(list, self.rows, &mut self.selection);
    }

    pub fn handle(&mut self, event: Event, listing: Option<&HookListing>) -> Action {
        if self.saving {
            return Action::None;
        }
        if matches!(&event, Event::Key(key) if key.code == KeyCode::Esc && key.kind == KeyEventKind::Press)
        {
            return Action::Close;
        }
        let Some(listing) = listing.filter(|listing| listing.enabled) else {
            return Action::None;
        };
        let current = self.selection.selected().unwrap_or(1);
        let last = listing
            .groups
            .iter()
            .map(|group| 1 + group.entries.len())
            .sum::<usize>();
        let up = |start| {
            (0..start)
                .rev()
                .find(|row| entry_at(listing, *row).is_some())
        };
        let down = |start| (start..last).find(|row| entry_at(listing, *row).is_some());
        let page = usize::from(self.rows.height.max(1));
        let target = match event {
            Event::Key(key)
                if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat)
                    && key.modifiers.is_empty() =>
            {
                match key.code {
                    KeyCode::Up => up(current),
                    KeyCode::Down => down(current + 1),
                    KeyCode::PageUp => up(current.saturating_sub(page - 1).max(2)),
                    KeyCode::PageDown => down((current + page).min(last.saturating_sub(1))),
                    KeyCode::Home => (last > 1).then_some(1),
                    KeyCode::End => last.checked_sub(1),
                    KeyCode::Enter | KeyCode::Char(' ') if key.kind == KeyEventKind::Press => {
                        if let Some(entry) = entry_at(listing, current) {
                            if let Some(native) = &entry.native {
                                return Action::Toggle {
                                    id: native.id.clone(),
                                    enabled: !entry.enabled,
                                };
                            }
                            self.message =
                                Some("Plugin hooks are managed through /plugins.".into());
                        }
                        None
                    }
                    _ => None,
                }
            }
            Event::Mouse(mouse) if self.rows.contains((mouse.column, mouse.row).into()) => {
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        let row = self.selection.offset() + usize::from(mouse.row - self.rows.y);
                        entry_at(listing, row).map(|_| row)
                    }
                    MouseEventKind::ScrollUp => up(current),
                    MouseEventKind::ScrollDown => down(current + 1),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(row) = target {
            self.selection.select(Some(row));
            self.message = None;
        }
        Action::None
    }
}

fn entry_at(listing: &HookListing, mut row: usize) -> Option<&HookEntry> {
    for group in &listing.groups {
        row = row.checked_sub(1)?;
        if let Some(entry) = group.entries.get(row) {
            return Some(entry);
        }
        row -= group.entries.len();
    }
    None
}
