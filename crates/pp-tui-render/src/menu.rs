use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use ratatui::{
    Frame,
    layout::{Constraint, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{
        Cell, Clear, Row, Scrollbar, ScrollbarOrientation, ScrollbarState, Table, TableState,
    },
};

pub fn separator() -> Color {
    crate::theme::palette().menu_separator
}

pub fn selected() -> Color {
    crate::theme::palette().menu_selected
}

const MAX_ROWS: usize = 8;

fn model_label() -> Color {
    crate::theme::palette().menu_model_label
}

fn model_detail() -> Color {
    crate::theme::palette().menu_model_detail
}

fn model_selected() -> Color {
    crate::theme::palette().menu_model_selected
}

fn file_selected() -> Color {
    crate::theme::palette().menu_file_selected
}

fn favorite() -> Color {
    crate::theme::palette().menu_favorite
}

fn default_model() -> Color {
    crate::theme::palette().menu_default_model
}

fn current_model() -> Color {
    crate::theme::palette().menu_current_model
}

pub fn model_icon_style(icon: &str) -> Style {
    let color = match icon {
        "" | "★" | "*" => favorite(),
        "" | "⚑" | "#" => default_model(),
        "" | "✓" | "+" => current_model(),
        _ => model_detail(),
    };
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

struct MenuStyle {
    label: Color,
    detail: Color,
    selected: Modifier,
    current_suffix: &'static str,
}

impl Default for MenuStyle {
    fn default() -> Self {
        Self {
            label: crate::transcript_style::muted(),
            detail: crate::transcript_style::muted(),
            selected: Modifier::empty(),
            current_suffix: " (current)",
        }
    }
}

#[derive(PartialEq, Eq)]
pub struct MenuItem<T> {
    pub value: T,
    pub label: String,
    pub description: String,
    pub icon: Option<&'static str>,
    pub current: bool,
}

#[derive(PartialEq, Eq)]
enum CompletionState {
    Idle,
    UserMoved,
    Preview,
    Cycling,
}

pub struct SelectionMenu<T> {
    items: Vec<MenuItem<T>>,
    selection: TableState,
    completion: CompletionState,
    page_size: usize,
    hint: Option<Line<'static>>,
    anchored_to_input: bool,
    accent: Color,
    style: MenuStyle,
    label_suffixes: Vec<Option<&'static str>>,
    label_hints: Vec<Option<String>>,
    empty_message: Option<&'static str>,
    max_rows: usize,
    scrollbar: bool,
    single_column: bool,
    left_padding: u16,
    column_spacing: u16,
    cached_label_width: Option<u16>,
}

pub enum MenuEvent<T> {
    Ignored,
    Handled,
    Cancel,
    Confirm(T),
    Complete(T),
}

impl<T: Copy> SelectionMenu<T> {
    pub fn new(items: Vec<MenuItem<T>>, selected: usize) -> Self {
        let initial = (!items.is_empty()).then(|| selected.min(items.len() - 1));
        Self {
            items,
            selection: TableState::default().with_selected(initial),
            completion: CompletionState::Idle,
            page_size: 1,
            hint: None,
            anchored_to_input: false,
            accent: self::selected(),
            style: MenuStyle::default(),
            label_suffixes: Vec::new(),
            label_hints: Vec::new(),
            empty_message: None,
            max_rows: MAX_ROWS,
            scrollbar: false,
            single_column: false,
            left_padding: 0,
            column_spacing: 8,
            cached_label_width: None,
        }
    }

    pub fn with_accent(mut self, accent: Color) -> Self {
        self.accent = accent;
        self
    }

    pub fn with_max_rows(mut self, rows: usize) -> Self {
        self.max_rows = rows.max(1);
        self
    }

    pub fn with_scrollbar(mut self) -> Self {
        self.scrollbar = true;
        self
    }

    pub fn wheel(&mut self, up: bool, lines: usize) {
        if let Some(selected) = self.selected_index() {
            let next = if up {
                selected.saturating_sub(lines)
            } else {
                selected.saturating_add(lines).min(self.items.len() - 1)
            };
            self.selection.select(Some(next));
        }
    }

    pub fn with_argument_style(mut self, suggest_only: bool) -> Self {
        self.column_spacing = 3;
        if suggest_only {
            self.selection.select(None);
        }
        self
    }

    pub fn with_model_style(mut self) -> Self {
        self.accent = model_selected();
        self.style = MenuStyle {
            label: model_label(),
            detail: model_detail(),
            selected: Modifier::BOLD,
            current_suffix: "",
        };
        self
    }

    pub fn with_file_style(mut self) -> Self {
        self.accent = file_selected();
        self.style = MenuStyle {
            label: crate::transcript_style::text(),
            detail: crate::transcript_style::muted(),
            selected: Modifier::BOLD,
            current_suffix: "",
        };
        self.single_column = true;
        self.left_padding = 4;
        self
    }

    pub fn with_label_suffixes(mut self, suffixes: Vec<Option<&'static str>>) -> Self {
        self.label_suffixes = suffixes;
        self.cached_label_width = None;
        self
    }

    pub fn label_suffixes(&self) -> &[Option<&'static str>] {
        &self.label_suffixes
    }

    pub fn with_label_hints(mut self, hints: Vec<Option<String>>) -> Self {
        self.label_hints = hints;
        self.cached_label_width = None;
        self
    }

    pub fn label_hints(&self) -> &[Option<String>] {
        &self.label_hints
    }

    pub fn with_empty_message(mut self, message: &'static str) -> Self {
        self.empty_message = Some(message);
        self
    }

    pub fn with_hint(mut self, hint: impl Into<Line<'static>>) -> Self {
        self.set_hint(hint);
        self
    }

    pub fn with_input_anchor(mut self) -> Self {
        self.anchored_to_input = true;
        // Align the selection marker with the first character after the input prompt.
        self.left_padding = 2;
        self
    }

    pub fn anchored_to_input(&self) -> bool {
        self.anchored_to_input
    }

    /// Accept the initial highlight as a completion even before the first Tab.
    pub fn with_completion_preview(mut self) -> Self {
        self.completion = CompletionState::Preview;
        self
    }

    pub fn cycling_completion(&self) -> bool {
        self.completion == CompletionState::Cycling
    }

    pub fn set_hint(&mut self, hint: impl Into<Line<'static>>) {
        self.hint = Some(hint.into());
    }

    pub fn items_mut(&mut self) -> &mut [MenuItem<T>] {
        self.cached_label_width = None;
        &mut self.items
    }

    pub fn items(&self) -> &[MenuItem<T>] {
        &self.items
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selection.selected()
    }

    pub fn height(&self, available: u16) -> u16 {
        let rows = self
            .items
            .len()
            .min(self.max_rows)
            .max(usize::from(self.empty_message.is_some()));
        (rows as u16 + u16::from(self.hint.is_some())).min(available)
    }

    /// Only input completions cycle. Rows before `first` are navigation actions.
    pub fn handle_completion_key(&mut self, key: KeyEvent, first: usize) -> MenuEvent<T> {
        if key.code == KeyCode::Tab {
            if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
                return MenuEvent::Handled;
            }
            let Some(item) = self.items.get(first) else {
                return MenuEvent::Handled;
            };
            if first + 1 == self.items.len() {
                return MenuEvent::Complete(item.value);
            }
            let next = if self.cycling_completion() {
                self.selected_index()
                    .filter(|&i| i >= first && i + 1 < self.items.len())
                    .map_or(first, |i| i + 1)
            } else if self.completion == CompletionState::UserMoved
                && let Some(selected) = self.selected_index().filter(|&i| i >= first)
            {
                selected
            } else {
                first
            };
            self.selection.select(Some(next));
            self.completion = CompletionState::Cycling;
            return MenuEvent::Handled;
        }
        if matches!(
            self.completion,
            CompletionState::Preview | CompletionState::Cycling
        ) && matches!(key.code, KeyCode::Enter | KeyCode::Char(' '))
        {
            return if key.kind == KeyEventKind::Press
                && key.modifiers.is_empty()
                && let Some(index) = self.selected_index()
            {
                MenuEvent::Complete(self.items[index].value)
            } else {
                MenuEvent::Handled
            };
        }
        let result = self.handle_key(key);
        if matches!(
            key.code,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::PageUp
                | KeyCode::PageDown
        ) && self.completion == CompletionState::Idle
        {
            self.completion = CompletionState::UserMoved;
        }
        result
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> MenuEvent<T> {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return MenuEvent::Ignored;
        }
        if key.code == KeyCode::Esc {
            return MenuEvent::Cancel;
        }
        let Some(selected) = self.selected_index() else {
            if !self.items.is_empty() {
                let index = match key.code {
                    KeyCode::Down | KeyCode::Home | KeyCode::PageDown => 0,
                    KeyCode::Up | KeyCode::End | KeyCode::PageUp => self.items.len() - 1,
                    _ => return MenuEvent::Ignored,
                };
                self.selection.select(Some(index));
                return MenuEvent::Handled;
            }
            return if self.empty_message.is_some()
                && matches!(key.code, KeyCode::Enter | KeyCode::Tab)
            {
                MenuEvent::Handled
            } else {
                MenuEvent::Ignored
            };
        };
        let last = self.items.len() - 1;
        let next = match key.code {
            KeyCode::Up => selected.saturating_sub(1),
            KeyCode::Down => (selected + 1).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            KeyCode::PageUp => selected.saturating_sub(self.page_size),
            KeyCode::PageDown => selected.saturating_add(self.page_size).min(last),
            KeyCode::Enter | KeyCode::Tab => {
                // A held confirmation key only processes the first press, preventing repeated execution.
                if key.kind != KeyEventKind::Press {
                    return MenuEvent::Handled;
                }
                return if key.code == KeyCode::Enter {
                    MenuEvent::Confirm(self.items[selected].value)
                } else {
                    MenuEvent::Complete(self.items[selected].value)
                };
            }
            _ => return MenuEvent::Ignored,
        };
        self.selection.select(Some(next));
        MenuEvent::Handled
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        frame.render_widget(Clear, area);
        let padding = self.left_padding.min(area.width);
        let area = Rect::new(area.x + padding, area.y, area.width - padding, area.height);
        if area.width == 0 {
            return;
        }
        let hint_height = u16::from(self.hint.is_some() && area.height > 1);
        let hint_above = if self.anchored_to_input {
            hint_height
        } else {
            0
        };
        let mut rows_area = Rect::new(
            area.x,
            area.y + hint_above,
            area.width,
            area.height - hint_height,
        );
        if hint_height > 0 {
            let hint_y = if self.anchored_to_input {
                area.y
            } else {
                rows_area.bottom()
            };
            frame.render_widget(
                self.hint
                    .clone()
                    .unwrap_or_default()
                    .style(Style::default().fg(self.style.detail)),
                Rect::new(area.x, hint_y, area.width, hint_height),
            );
        }
        if self.items.is_empty() {
            if let Some(message) = self.empty_message {
                frame.render_widget(
                    Line::styled(message, Style::default().fg(self.style.detail)),
                    rows_area,
                );
            }
            return;
        }
        self.page_size = usize::from(rows_area.height).max(1);
        if self.anchored_to_input {
            // Fill the candidate area after the terminal grows so an old scroll offset cannot leave blank rows above the input box.
            let last_page_start = self.items.len().saturating_sub(self.page_size);
            let offset = self.selection.offset_mut();
            *offset = (*offset).min(last_page_start);
        }
        let scrollbar_area =
            (self.scrollbar && self.items.len() > self.page_size && rows_area.width > 1)
                .then_some(rows_area);
        if scrollbar_area.is_some() {
            rows_area.width -= 1;
        }
        let selected = self.selected_index();
        // Align descriptions to the name's actual display width; wide terminals do not stretch the two-column gap.
        let label_width = if self.single_column {
            rows_area.width
        } else {
            let raw_width = *self.cached_label_width.get_or_insert_with(|| {
                self.items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        2 + item.icon.map_or(0, |icon| Line::from(icon).width() + 1)
                            + Line::from(item.label.as_str()).width()
                            + self
                                .label_suffixes
                                .get(index)
                                .and_then(|suffix| *suffix)
                                .map_or(0, |suffix| Line::from(suffix).width())
                            + self
                                .label_hints
                                .get(index)
                                .and_then(Option::as_deref)
                                .filter(|hint| !hint.is_empty())
                                .map_or(0, |hint| 1 + Line::from(hint).width())
                    })
                    .max()
                    .unwrap_or(0)
                    .min(usize::from(u16::MAX)) as u16
            });
            raw_width.min(area.width / 2)
        };
        let visible_rows = usize::from(rows_area.height);
        let mut offset = self.selection.offset();
        if visible_rows == 0 {
            offset = 0;
        } else {
            if let Some(selected) = selected {
                if selected >= offset.saturating_add(visible_rows) {
                    offset = selected + 1 - visible_rows;
                } else if selected < offset {
                    offset = selected;
                }
            }
            offset = offset.min(self.items.len().saturating_sub(1));
        }
        *self.selection.offset_mut() = offset;
        let end = offset.saturating_add(visible_rows).min(self.items.len());
        let rows = (offset..end).map(|index| {
            let item = &self.items[index];
            let active = selected == Some(index);
            let emphasis = if active {
                self.style.selected
            } else {
                Modifier::empty()
            };
            let label_style = Style::default()
                .fg(if active {
                    self.accent
                } else {
                    self.style.label
                })
                .add_modifier(emphasis);
            let detail_style = Style::default()
                .fg(if active {
                    self.accent
                } else {
                    self.style.detail
                })
                .add_modifier(emphasis);
            let caret = if crate::theme::current_icons() == pp_config::config::IconMode::Ascii {
                ">"
            } else {
                "❯"
            };
            let mut label = vec![Span::styled(
                format!("{} ", if active { caret } else { " " }),
                detail_style,
            )];
            if let Some(icon) = item.icon {
                label.push(Span::styled(format!("{icon} "), detail_style));
            }
            if let Some(suffix) = self.label_suffixes.get(index).and_then(|suffix| *suffix) {
                let prefix_width: usize = label.iter().map(Span::width).sum();
                let available = usize::from(label_width).saturating_sub(prefix_width);
                let name_width = available.saturating_sub(Line::from(suffix).width());
                label.push(Span::styled(
                    fit_label(&item.label, name_width),
                    label_style,
                ));
                label.extend(
                    suffix
                        .split_whitespace()
                        .map(|icon| Span::styled(format!(" {icon}"), model_icon_style(icon))),
                );
            } else {
                label.push(Span::styled(item.label.as_str(), label_style));
                if let Some(hint) = self
                    .label_hints
                    .get(index)
                    .and_then(Option::as_deref)
                    .filter(|hint| !hint.is_empty())
                {
                    let used_width: usize = label.iter().map(Span::width).sum();
                    let remaining = usize::from(label_width).saturating_sub(used_width);
                    if remaining >= 2 {
                        let shown = fit_label(hint, remaining - 1);
                        if !shown.is_empty() {
                            let hint_style = Style::default()
                                .fg(if active {
                                    self.accent
                                } else {
                                    self.style.detail
                                })
                                .add_modifier(Modifier::DIM);
                            label.push(Span::styled(format!(" {shown}"), hint_style));
                        }
                    }
                }
            }
            let current = if item.current {
                self.style.current_suffix
            } else {
                ""
            };
            let mut cells = vec![Cell::from(Line::from(label))];
            if !self.single_column {
                cells
                    .push(Cell::from(format!("{}{current}", item.description)).style(detail_style));
            }
            Row::new(cells)
        });
        let widths = if self.single_column {
            vec![Constraint::Min(0)]
        } else {
            vec![Constraint::Length(label_width), Constraint::Min(0)]
        };
        let table = Table::new(rows, widths).column_spacing(
            self.column_spacing
                .min(area.width.saturating_sub(label_width)),
        );
        let mut visible_state = TableState::default().with_offset(0);
        visible_state.select(selected.and_then(|idx| idx.checked_sub(offset)));
        frame.render_stateful_widget(table, rows_area, &mut visible_state);
        if let Some(area) = scrollbar_area {
            let mut state =
                ScrollbarState::new(self.items.len().saturating_sub(self.page_size) + 1)
                    .position(self.selection.offset());
            frame.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .begin_symbol(None)
                    .end_symbol(None),
                area,
                &mut state,
            );
        }
    }

    /// ask uses a vertical text layout and reuses the menu's focus and scroll state.
    pub fn choices_height(&self, width: u16, editor_height: Option<u16>) -> u16 {
        let prefix_width = self.choice_prefix_width();
        self.items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let height =
                    choice_lines(item, width.saturating_sub(prefix_width), Style::default()).len()
                        as u16;
                if index + 1 == self.items.len() {
                    height.max(editor_height.unwrap_or(0))
                } else {
                    height
                }
            })
            .fold(0, u16::saturating_add)
    }

    fn choice_prefix_width(&self) -> u16 {
        3 + self
            .items
            .iter()
            .map(|item| Span::raw(item.icon.unwrap_or_default()).width() as u16)
            .max()
            .unwrap_or(0)
    }

    /// Return the text area of the last item being edited so ask can draw its input box in place.
    pub fn draw_choices(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        editor_height: Option<u16>,
    ) -> Option<Rect> {
        use crate::transcript_style::{accent, added, dim};

        if area.is_empty() {
            return None;
        }
        let compact = area.height < 3;
        self.page_size = usize::from(area.height).max(1);
        let prefix_width = self.choice_prefix_width();
        let focused = self.selected_index();
        let mut heights = Vec::with_capacity(self.items.len());
        let rows: Vec<_> = self
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let active = focused == Some(index);
                let label_style = if active {
                    Style::default().fg(accent())
                } else {
                    Style::default()
                };
                let mut lines =
                    choice_lines(item, area.width.saturating_sub(prefix_width), label_style);
                if compact {
                    lines.truncate(1);
                }
                let editing = editor_height.filter(|_| index + 1 == self.items.len());
                let height = editing
                    .unwrap_or(0)
                    .max(lines.len() as u16)
                    .min(area.height);
                if editing.is_some() {
                    lines.clear();
                }
                heights.push(height);
                Row::new([
                    Cell::from(if active { "❯" } else { " " }).style(Style::default().fg(accent())),
                    Cell::from(item.icon.unwrap_or_default()).style(
                        Style::default()
                            .fg(if item.current { added() } else { dim() })
                            .add_modifier(ratatui::style::Modifier::BOLD),
                    ),
                    Cell::from(Text::from(lines)),
                ])
                .height(height)
            })
            .collect();
        let table = Table::new(
            rows,
            [
                Constraint::Length(1),
                Constraint::Length(prefix_width - 3),
                Constraint::Min(0),
            ],
        )
        .column_spacing(1);
        frame.render_stateful_widget(table, area, &mut self.selection);
        editor_height?;
        let last = heights.len().checked_sub(1)?;
        let y = heights[self.selection.offset()..last]
            .iter()
            .fold(area.y, |y, height| y.saturating_add(*height));
        Some(Rect::new(
            area.x + prefix_width.min(area.width),
            y.min(area.bottom()),
            area.width.saturating_sub(prefix_width),
            heights[last].min(area.bottom().saturating_sub(y)),
        ))
    }
}

// Reserve display columns for the suffix and truncate the name on grapheme boundaries.
fn fit_label(text: &str, width: usize) -> &str {
    use unicode_segmentation::UnicodeSegmentation;
    let mut used = 0;
    for (index, grapheme) in text.grapheme_indices(true) {
        used += Span::raw(grapheme).width();
        if used > width {
            return &text[..index];
        }
    }
    text
}

fn choice_lines<T>(item: &MenuItem<T>, width: u16, label_style: Style) -> Vec<Line<'static>> {
    use crate::transcript::{block_line, wrap_block};
    use crate::transcript_style::muted;

    let mut lines: Vec<_> = wrap_block(block_line(item.label.clone(), label_style), width, "")
        .into_iter()
        .take(2)
        .collect();
    if lines.is_empty() {
        lines.push(Line::default());
    }
    if !item.description.is_empty() {
        lines.extend(
            wrap_block(
                block_line(item.description.clone(), Style::default().fg(muted())),
                width.saturating_sub(2),
                "",
            )
            .into_iter()
            .map(|mut line| {
                line.spans.insert(0, Span::raw("  "));
                line
            })
            .take(2),
        );
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use ratatui::{Terminal, backend::TestBackend};

    fn items(count: usize) -> Vec<MenuItem<usize>> {
        (0..count)
            .map(|index| MenuItem {
                value: index,
                label: format!("item-{index}"),
                description: format!("detail-{index}"),
                icon: (index == 0).then_some("◆"),
                current: index == 1,
            })
            .collect()
    }

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn tab_highlight_scrolls_and_wraps_without_accepting_held_keys() {
        let mut menu = SelectionMenu::new(items(3), 1).with_input_anchor();
        let mut terminal = Terminal::new(TestBackend::new(60, 1)).unwrap();
        for index in [0, 1, 2, 0] {
            menu.handle_completion_key(press(KeyCode::Tab), 0);
            for code in [KeyCode::Tab, KeyCode::Enter, KeyCode::Char(' ')] {
                let mut key = press(code);
                key.kind = KeyEventKind::Repeat;
                assert!(matches!(
                    menu.handle_completion_key(key, 0),
                    MenuEvent::Handled
                ));
            }
            terminal
                .draw(|frame| menu.draw(frame, frame.area()))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let row: String = (0..60).map(|x| buffer[(x, 0)].symbol()).collect();
            assert!(row.contains(&format!("item-{index}")));
            let x = row.chars().position(|c| c == 'i').unwrap() as u16;
            assert_eq!(buffer[(x, 0)].fg, selected());
            assert!(!buffer[(x, 0)].modifier.contains(Modifier::UNDERLINED));
        }
    }

    #[test]
    fn navigation_clamps_pages_and_confirms_only_on_first_press() {
        let mut menu = SelectionMenu::new(items(12), 0);
        let mut terminal = Terminal::new(TestBackend::new(100, 4)).unwrap();
        terminal
            .draw(|frame| menu.draw(frame, frame.area()))
            .unwrap();
        menu.handle_key(press(KeyCode::Up));
        assert_eq!(menu.selected_index(), Some(0));
        menu.handle_key(press(KeyCode::PageDown));
        assert_eq!(menu.selected_index(), Some(4));
        menu.handle_key(press(KeyCode::End));
        menu.handle_key(press(KeyCode::Down));
        assert_eq!(menu.selected_index(), Some(11));
        menu.handle_key(press(KeyCode::PageUp));
        assert_eq!(menu.selected_index(), Some(7));
        assert!(matches!(
            menu.handle_key(press(KeyCode::Tab)),
            MenuEvent::Complete(7)
        ));
        assert!(matches!(
            menu.handle_key(press(KeyCode::Enter)),
            MenuEvent::Confirm(7)
        ));
        for code in [KeyCode::Tab, KeyCode::Enter] {
            let mut key = press(code);
            key.kind = KeyEventKind::Repeat;
            assert!(matches!(menu.handle_key(key), MenuEvent::Handled));
        }
        assert!(matches!(
            menu.handle_key(press(KeyCode::Esc)),
            MenuEvent::Cancel
        ));
        assert!(matches!(
            menu.handle_key(press(KeyCode::Char('x'))),
            MenuEvent::Ignored
        ));
    }

    #[test]
    fn rendering_shares_columns_colors_current_marker_and_scroll_position() {
        let mut menu = SelectionMenu::new(items(12), 1);
        let mut terminal = Terminal::new(TestBackend::new(100, 4)).unwrap();
        terminal
            .draw(|frame| menu.draw(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(2, 0)].symbol(), "◆");
        assert_eq!(buffer[(4, 0)].symbol(), "i");
        assert_eq!(buffer[(0, 1)].symbol(), "❯");
        assert_eq!(buffer[(2, 1)].fg, selected());
        assert_eq!(buffer[(18, 1)].symbol(), "d");
        assert_eq!(buffer[(18, 1)].fg, selected());
        assert_eq!(buffer[(18, 0)].fg, crate::transcript_style::muted());
        let row: String = (0..100).map(|x| buffer[(x, 1)].symbol()).collect();
        assert!(row.replace(' ', "").contains("detail-1(current)"));
        assert_eq!(menu.height(30), 8);
        assert_eq!(menu.height(2), 2);
        let mut wide = Terminal::new(TestBackend::new(200, 4)).unwrap();
        wide.draw(|frame| menu.draw(frame, frame.area())).unwrap();
        assert_eq!(wide.backend().buffer()[(18, 1)].symbol(), "d");
        menu.handle_key(press(KeyCode::End));
        terminal
            .draw(|frame| menu.draw(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let last: String = (0..100).map(|x| buffer[(x, 3)].symbol()).collect();
        assert!(last.contains("❯ item-11"));
    }

    #[test]
    fn file_style_renders_inset_single_column_with_yellow_selection() {
        let mut entries = items(2);
        entries[0].icon = None;
        entries[0].label = "a-very-long-file-name-that-uses-the-whole-menu-width.rs".into();
        let mut menu = SelectionMenu::new(entries, 1).with_file_style();
        assert_eq!(menu.height(30), 2);
        let mut terminal = Terminal::new(TestBackend::new(80, 3)).unwrap();
        terminal
            .draw(|frame| menu.draw(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let row = |y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>();
        assert!(row(0).contains(&menu.items()[0].label));
        assert!(row(1).contains("❯ item-1"));
        for y in 0..2 {
            assert!((0..4).all(|x| buffer[(x, y)].symbol() == " "));
            assert!(!row(y).contains("detail-"));
        }
        assert_eq!(buffer[(6, 0)].fg, crate::transcript_style::text());
        assert_eq!(buffer[(4, 1)].symbol(), "❯");
        assert_eq!(buffer[(4, 1)].fg, file_selected());
        assert_eq!(buffer[(6, 1)].fg, file_selected());
        assert!(buffer[(6, 1)].modifier.contains(Modifier::BOLD));
        assert!(row(2).trim().is_empty());
        menu.handle_key(press(KeyCode::Up));
        terminal
            .draw(|frame| menu.draw(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(4, 0)].symbol(), "❯");
        assert_eq!(buffer[(6, 0)].fg, file_selected());
        assert_eq!(buffer[(6, 1)].fg, crate::transcript_style::text());
        for width in [1, 2, 4, 5, 20] {
            let mut narrow = Terminal::new(TestBackend::new(width, 1)).unwrap();
            narrow.draw(|frame| menu.draw(frame, frame.area())).unwrap();
        }
    }

    #[test]
    fn model_style_renders_bright_labels_colored_icons_and_empty_results() {
        let mut menu = SelectionMenu::new(items(2), 1)
            .with_model_style()
            .with_label_suffixes(vec![Some("   "), Some("   ")])
            .with_hint("Search: type")
            .with_empty_message("No matching models");
        let mut terminal = Terminal::new(TestBackend::new(100, 3)).unwrap();
        terminal
            .draw(|frame| menu.draw(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(4, 0)].fg, model_label());
        assert_eq!(buffer[(4, 1)].fg, model_selected());
        assert!(buffer[(4, 1)].modifier.contains(Modifier::BOLD));
        for y in 0..2 {
            for (icon, color) in [
                ("", Color::Rgb(254, 188, 56)),
                ("", Color::Rgb(187, 154, 247)),
                ("", Color::Rgb(158, 206, 106)),
            ] {
                let x = (0..100).find(|x| buffer[(*x, y)].symbol() == icon).unwrap();
                assert_eq!(buffer[(x, y)].fg, color);
                assert!(buffer[(x, y)].modifier.contains(Modifier::BOLD));
            }
        }
        let row: String = (0..100).map(|x| buffer[(x, 0)].symbol()).collect();
        assert!(row.contains("item-0   "));
        let row: String = (0..100).map(|x| buffer[(x, 1)].symbol()).collect();
        assert!(!row.contains("(current)"));
        assert_eq!(buffer[(0, 2)].fg, model_detail());
        menu.items_mut()[0].label = "模型名称很长-long-model-name".into();
        menu.items_mut()[0].icon = None;
        for width in [1, 2, 10, 20, 100] {
            let mut narrow = Terminal::new(TestBackend::new(width, 3)).unwrap();
            narrow.draw(|frame| menu.draw(frame, frame.area())).unwrap();
            if width >= 10 {
                assert!((0..width).any(|x| narrow.backend().buffer()[(x, 0)].symbol() == ""));
            }
        }
        let mut empty = SelectionMenu::<usize>::new(Vec::new(), 0)
            .with_model_style()
            .with_hint("Search: type")
            .with_empty_message("No matching models");
        assert_eq!(empty.height(30), 2);
        terminal
            .draw(|frame| empty.draw(frame, frame.area()))
            .unwrap();
        let row: String = (0..100)
            .map(|x| terminal.backend().buffer()[(x, 0)].symbol())
            .collect();
        assert!(row.contains("No matching models"));
        for code in [KeyCode::Enter, KeyCode::Tab] {
            assert!(matches!(empty.handle_key(press(code)), MenuEvent::Handled));
        }
    }

    #[test]
    fn empty_menu_and_out_of_range_initial_selection_are_safe() {
        let mut empty = SelectionMenu::<usize>::new(Vec::new(), 42);
        assert_eq!(empty.height(30), 0);
        assert_eq!(empty.selected_index(), None);
        for code in [KeyCode::Enter, KeyCode::Tab, KeyCode::Up, KeyCode::Down] {
            assert!(matches!(empty.handle_key(press(code)), MenuEvent::Ignored));
        }
        let menu = SelectionMenu::new(items(2), 42);
        assert_eq!(menu.selected_index(), Some(1));
    }

    #[test]
    fn label_hints_render_dimmed_and_truncate_safely_on_narrow_widths() {
        let entries = vec![
            MenuItem {
                value: 0usize,
                label: "/btw".into(),
                description: "Ask a side question".into(),
                icon: None,
                current: false,
            },
            MenuItem {
                value: 1usize,
                label: "/help".into(),
                description: "Show commands".into(),
                icon: None,
                current: false,
            },
        ];
        let mut menu =
            SelectionMenu::new(entries, 0).with_label_hints(vec![Some("<question>".into()), None]);
        let mut terminal = Terminal::new(TestBackend::new(80, 2)).unwrap();
        terminal
            .draw(|frame| menu.draw(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let row0: String = (0..80).map(|x| buffer[(x, 0)].symbol()).collect();
        assert!(row0.contains("❯ /btw <question>"), "{row0}");
        let hint_col = row0.find('<').unwrap() as u16;
        assert_eq!(buffer[(hint_col, 0)].fg, selected());
        assert!(buffer[(hint_col, 0)].modifier.contains(Modifier::DIM));

        menu.handle_key(press(KeyCode::Down));
        terminal
            .draw(|frame| menu.draw(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(hint_col, 0)].fg, crate::transcript_style::muted());
        assert!(buffer[(hint_col, 0)].modifier.contains(Modifier::DIM));

        for width in [1, 4, 8, 12, 20] {
            let mut narrow = Terminal::new(TestBackend::new(width, 2)).unwrap();
            narrow.draw(|frame| menu.draw(frame, frame.area())).unwrap();
        }
    }
}
