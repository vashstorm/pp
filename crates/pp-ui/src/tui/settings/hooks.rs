use super::{Tab, render};
use crate::{
    commands::hooks::{self, COLUMN_GAP, EntryText, MAX_COMMAND_WIDTH, Row, SOURCE_WIDTH},
    tui::{themes, tool_display::clip},
};
use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseButton, MouseEventKind};
use pp_runtime::agent::{HookEntry, HookListing};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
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
            self.rows = Rect::default();
            return;
        }
        let status = self
            .saving
            .then_some("Saving hook settings...")
            .or(self.message.as_deref());
        let footer = status.map_or_else(
            || crate::tui::key_hint::line("`↑/↓` Select · `Enter/Space` Toggle · `Esc` Close"),
            |message| Line::styled(message, Style::default().fg(palette.activity)),
        );
        frame.render_widget(footer, Rect::new(body.x, body.bottom() - 1, body.width, 1));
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
        let rows: Vec<_> = hooks::rows(listing).collect();
        if self
            .selection
            .selected()
            .is_none_or(|index| entry_at(&rows, index).is_none())
        {
            self.selection
                .select(rows.iter().position(|row| matches!(row, Row::Entry(_))));
        }

        let remaining = usize::from(self.rows.width).saturating_sub(2 + SOURCE_WIDTH + COLUMN_GAP);
        let command_width = (remaining * 3 / 5).min(MAX_COMMAND_WIDTH);
        let details_width = remaining - command_width;
        let primary = Style::default().fg(palette.text);
        let secondary = Style::default().fg(palette.activity);
        let focused = Style::default()
            .fg(palette.accent)
            .add_modifier(Modifier::BOLD);
        let selected = self.selection.selected();
        let mut number = 1;
        let lines = rows.into_iter().enumerate().map(|(index, row)| match row {
            Row::Heading(event) => Line::from(vec![
                Span::styled(event.as_str(), primary),
                Span::raw("  "),
                Span::styled(hooks::event_description(event), secondary),
            ]),
            Row::Entry(entry) => {
                let EntryText {
                    source,
                    command,
                    details,
                } = EntryText::new(entry, &mut number);
                let is_selected = selected == Some(index);
                let command_style = if is_selected {
                    focused
                } else if entry.enabled {
                    primary
                } else {
                    secondary
                };
                let command = Span::styled(clip(&command, command_width, true), command_style);
                let gap = COLUMN_GAP + command_width.saturating_sub(command.width());
                Line::from(vec![
                    Span::styled(if is_selected { "❯ " } else { "  " }, focused),
                    Span::styled(format!("{source:SOURCE_WIDTH$}"), secondary),
                    command,
                    Span::raw(" ".repeat(gap)),
                    Span::styled(clip(&details, details_width, true), secondary),
                ])
            }
            Row::Gap => Line::default(),
        });
        frame.render_stateful_widget(List::new(lines), self.rows, &mut self.selection);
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
        let rows: Vec<_> = hooks::rows(listing).collect();
        let last = rows.len();
        let current = self
            .selection
            .selected()
            .filter(|&row| row < last)
            .unwrap_or(1);
        let up = |start| (0..start).rev().find(|row| entry_at(&rows, *row).is_some());
        let down = |start| (start..last).find(|row| entry_at(&rows, *row).is_some());
        let page = usize::from(self.rows.height.max(1));
        let target = match event {
            Event::Key(key)
                if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat)
                    && key.modifiers.is_empty() =>
            {
                match key.code {
                    KeyCode::Up => up(current),
                    KeyCode::Down => down(current + 1),
                    KeyCode::PageUp => up(current.saturating_sub(page - 1)).or_else(|| down(0)),
                    KeyCode::PageDown => down(current + page).or_else(|| up(last)),
                    KeyCode::Home => down(0),
                    KeyCode::End => up(last),
                    KeyCode::Enter | KeyCode::Char(' ') if key.kind == KeyEventKind::Press => {
                        if let Some(entry) = entry_at(&rows, current) {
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
                        entry_at(&rows, row).map(|_| row)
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

fn entry_at<'a>(rows: &[Row<'a>], row: usize) -> Option<&'a HookEntry> {
    match rows.get(row)? {
        Row::Entry(entry) => Some(entry),
        _ => None,
    }
}
