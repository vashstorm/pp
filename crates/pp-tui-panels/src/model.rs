use std::cmp::Reverse;
use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};
use pp_config::config::{IconMode, ModelChoice};
use pp_core::model::ThinkLevel;
use pp_tui_render::{
    input::editor,
    key_hint,
    menu::{MenuEvent, MenuItem, SelectionMenu},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    Model(usize),
    Effort(ThinkLevel),
}
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear},
};
use ratatui_textarea::{CursorMove, TextArea, WrapMode};

const MAX_HEIGHT: u16 = 15;
const LIST_ROWS: usize = 11;
const HINT: &str = "`Enter` select · `Esc` cancel · `↑↓/PgUp/PgDn`/Wheel · `Tab` complete · `Ctrl + F` favorite · `Ctrl + S` default";
const EFFORT_HINT: &str = "`Enter` select · `Esc` back · `↑↓/←→/Tab`/Wheel";

fn legend_spans(icons: &[(&'static str, &'static str)]) -> Vec<Span<'static>> {
    let mut legend = Vec::new();
    for (index, &(icon, description)) in icons.iter().enumerate() {
        if index > 0 {
            legend.push(Span::raw(" · "));
        }
        legend.push(Span::styled(
            icon,
            pp_tui_render::menu::model_icon_style(icon),
        ));
        legend.push(Span::raw(format!(" {description}")));
    }
    legend
}

fn hint_line(
    width: u16,
    actions_list: &[&'static str],
    legend: Vec<Span<'static>>,
) -> Line<'static> {
    let legend_width = legend.iter().map(Span::width).sum::<usize>();
    let actions = actions_list
        .iter()
        .map(|actions| key_hint::line(actions))
        .find(|actions| actions.width() + 3 + legend_width <= usize::from(width));
    let mut spans = Vec::new();
    if let Some(actions) = actions {
        spans.extend(actions.spans);
        spans.push(Span::raw(" · "));
    }
    spans.extend(legend);
    Line::from(spans)
}

fn hint(width: u16) -> Line<'static> {
    let icons = match crate::themes::current_icons() {
        IconMode::Nerd => [("", "favorite"), ("", "default"), ("", "current")],
        IconMode::Unicode => [("★", "favorite"), ("⚑", "default"), ("✓", "current")],
        IconMode::Ascii => [("*", "favorite"), ("#", "default"), ("+", "current")],
    };
    hint_line(
        width,
        &[
            HINT,
            "`Enter/Esc` · `↑↓/Pg`/Wheel · `Tab` · `Ctrl + F/Ctrl + S`",
            "`Enter/Esc` · `Ctrl + F/Ctrl + S`",
        ],
        legend_spans(&icons),
    )
}

fn effort_hint(width: u16) -> Line<'static> {
    let icons = match crate::themes::current_icons() {
        IconMode::Nerd => [("", "default"), ("", "current")],
        IconMode::Unicode => [("⚑", "default"), ("✓", "current")],
        IconMode::Ascii => [("#", "default"), ("+", "current")],
    };
    hint_line(
        width,
        &[
            EFFORT_HINT,
            "`Enter/Esc` · `↑↓/←→/Tab`/Wheel",
            "`Enter/Esc`",
        ],
        legend_spans(&icons),
    )
}

fn effort_description(level: ThinkLevel) -> &'static str {
    match level {
        ThinkLevel::None => "Disable thinking",
        ThinkLevel::Low => "Light thinking",
        ThinkLevel::Medium => "Moderate thinking",
        ThinkLevel::High => "Deep thinking",
        ThinkLevel::Xhigh => "Extra-deep thinking",
        ThinkLevel::Max => "Highest level the model supports",
    }
}

fn effort_suffix(is_default: bool, is_current: bool, icons: IconMode) -> Option<&'static str> {
    match (is_default, is_current, icons) {
        (true, true, IconMode::Nerd) => Some("  "),
        (true, false, IconMode::Nerd) => Some(" "),
        (false, true, IconMode::Nerd) => Some(" "),
        (true, true, IconMode::Unicode) => Some(" ⚑ ✓"),
        (true, false, IconMode::Unicode) => Some(" ⚑"),
        (false, true, IconMode::Unicode) => Some(" ✓"),
        (true, true, IconMode::Ascii) => Some(" # +"),
        (true, false, IconMode::Ascii) => Some(" #"),
        (false, true, IconMode::Ascii) => Some(" +"),
        (false, false, _) => None,
    }
}

fn build_effort_entries(
    choice: &ModelChoice,
    is_current_model: bool,
    current_effort: ThinkLevel,
    default_think_level: ThinkLevel,
    selected_effort: Option<ThinkLevel>,
) -> (Vec<MenuItem<MenuAction>>, Vec<Option<&'static str>>, usize) {
    let icons = crate::themes::current_icons();
    let default_level = choice.thinking.effective_default(default_think_level);
    let levels: Vec<_> = choice.thinking.levels().collect();
    let items: Vec<_> = levels
        .iter()
        .copied()
        .map(|level| MenuItem {
            value: MenuAction::Effort(level),
            label: level.label().into(),
            description: effort_description(level).into(),
            icon: Some(pp_tui_render::transcript_style::think_icon(level)),
            current: is_current_model && level == current_effort,
        })
        .collect();
    let suffixes: Vec<_> = levels
        .iter()
        .copied()
        .map(|level| {
            effort_suffix(
                level == default_level,
                is_current_model && level == current_effort,
                icons,
            )
        })
        .collect();
    let target = selected_effort
        .filter(|level| choice.thinking.supports(*level))
        .unwrap_or_else(|| {
            if is_current_model && choice.thinking.supports(current_effort) {
                current_effort
            } else {
                choice.thinking.explicit_default().unwrap_or_else(|| {
                    if choice.thinking.supports(current_effort) {
                        current_effort
                    } else {
                        default_level
                    }
                })
            }
        });
    let preferred = levels
        .iter()
        .position(|&level| level == target)
        .unwrap_or(0);
    (items, suffixes, preferred)
}

struct EffortPicker {
    reference: String,
    menu: SelectionMenu<MenuAction>,
}

impl EffortPicker {
    fn selected(&self) -> Option<ThinkLevel> {
        match self
            .menu
            .selected_index()
            .map(|index| self.menu.items()[index].value)
        {
            Some(MenuAction::Effort(level)) => Some(level),
            _ => None,
        }
    }
}

pub struct Panel {
    pub search: TextArea<'static>,
    pub menu: SelectionMenu<MenuAction>,
    effort: Option<EffortPicker>,
    area: Rect,
    initial_height: u16,
}

pub enum Action {
    None,
    Cancel,
    SelectModel(usize),
    SelectEffort {
        reference: String,
        effort: ThinkLevel,
    },
    Favorite(usize),
    Default(usize),
}

impl Panel {
    pub fn new(query: &str, model_count: usize) -> Self {
        let mut panel = Self {
            search: editor(),
            menu: SelectionMenu::new(Vec::new(), 0),
            effort: None,
            area: Rect::default(),
            // The height is fixed from the full model list on open, so later filtering does not move the search box or hint row.
            initial_height: (4 + model_count.clamp(1, LIST_ROWS) as u16).min(MAX_HEIGHT),
        };
        panel.search.set_wrap_mode(WrapMode::None);
        panel.paste(query);
        panel
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn active_menu(&self) -> &SelectionMenu<MenuAction> {
        self.effort
            .as_ref()
            .map_or(&self.menu, |effort| &effort.menu)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_selecting_effort(&self) -> bool {
        self.effort.is_some()
    }

    pub fn open_effort(
        &mut self,
        choice: &ModelChoice,
        is_current_model: bool,
        current_effort: ThinkLevel,
        default_think_level: ThinkLevel,
    ) {
        let (items, suffixes, preferred) = build_effort_entries(
            choice,
            is_current_model,
            current_effort,
            default_think_level,
            None,
        );
        let menu = SelectionMenu::new(items, preferred)
            .with_model_style()
            .with_label_suffixes(suffixes)
            .with_max_rows(LIST_ROWS)
            .with_scrollbar()
            .with_hint(key_hint::line(EFFORT_HINT));
        self.effort = Some(EffortPicker {
            reference: choice.reference.clone(),
            menu,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn refresh(
        &mut self,
        choices: &[ModelChoice],
        current: Option<&str>,
        default: Option<&str>,
        favorites: &[String],
        usage: &BTreeMap<String, u64>,
        current_effort: ThinkLevel,
        default_think_level: ThinkLevel,
        edited: bool,
    ) {
        let query = self.search.lines()[0].trim();
        let folded = query.to_lowercase();
        let mut items: Vec<_> = choices
            .iter()
            .enumerate()
            .filter(|(_, choice)| {
                choice.reference.to_lowercase().contains(&folded)
                    || choice.model.to_lowercase().contains(&folded)
            })
            .map(|(index, choice)| MenuItem {
                value: MenuAction::Model(index),
                label: choice.reference.clone(),
                description: String::new(),
                icon: None,
                current: current == Some(choice.reference.as_str()),
            })
            .collect();
        // Stable sort: favorites first, then by descending actual request count (missing counts as 0), ties keep catalog order.
        items.sort_by_key(|item| match item.value {
            MenuAction::Model(index) => {
                let reference = &choices[index].reference;
                (
                    !favorites.contains(reference),
                    Reverse(usage.get(reference).copied().unwrap_or(0)),
                )
            }
            _ => (true, Reverse(0)),
        });
        let icons = crate::themes::current_icons();
        let suffixes: Vec<_> = items
            .iter()
            .map(|item| match item.value {
                MenuAction::Model(index) => match (
                    favorites.contains(&choices[index].reference),
                    default == Some(choices[index].reference.as_str()),
                    item.current,
                    icons,
                ) {
                    (true, true, true, IconMode::Nerd) => Some("   "),
                    (true, true, false, IconMode::Nerd) => Some("  "),
                    (true, false, true, IconMode::Nerd) => Some("  "),
                    (true, false, false, IconMode::Nerd) => Some(" "),
                    (false, true, true, IconMode::Nerd) => Some("  "),
                    (false, true, false, IconMode::Nerd) => Some(" "),
                    (false, false, true, IconMode::Nerd) => Some(" "),
                    (true, true, true, IconMode::Unicode) => Some(" ★ ⚑ ✓"),
                    (true, true, false, IconMode::Unicode) => Some(" ★ ⚑"),
                    (true, false, true, IconMode::Unicode) => Some(" ★ ✓"),
                    (true, false, false, IconMode::Unicode) => Some(" ★"),
                    (false, true, true, IconMode::Unicode) => Some(" ⚑ ✓"),
                    (false, true, false, IconMode::Unicode) => Some(" ⚑"),
                    (false, false, true, IconMode::Unicode) => Some(" ✓"),
                    (true, true, true, IconMode::Ascii) => Some(" * # +"),
                    (true, true, false, IconMode::Ascii) => Some(" * #"),
                    (true, false, true, IconMode::Ascii) => Some(" * +"),
                    (true, false, false, IconMode::Ascii) => Some(" *"),
                    (false, true, true, IconMode::Ascii) => Some(" # +"),
                    (false, true, false, IconMode::Ascii) => Some(" #"),
                    (false, false, true, IconMode::Ascii) => Some(" +"),
                    (false, false, false, _) => None,
                },
                _ => None,
            })
            .collect();
        if edited || self.menu.items() != items || self.menu.label_suffixes() != suffixes {
            let selected = (!edited).then(|| self.selected()).flatten();
            let preferred = items
                .iter()
                .position(|item| Some(item.value) == selected.map(MenuAction::Model))
                .or_else(|| {
                    items.iter().position(|item| match item.value {
                        MenuAction::Model(index) => choices[index].reference == query,
                        _ => false,
                    })
                })
                .or_else(|| items.iter().position(|item| item.current))
                .unwrap_or(0);
            self.menu = SelectionMenu::new(items, preferred)
                .with_model_style()
                .with_label_suffixes(suffixes)
                .with_empty_message("No matching models")
                .with_max_rows(LIST_ROWS)
                .with_scrollbar()
                .with_hint(key_hint::line(HINT));
        }
        if let Some(effort) = &mut self.effort {
            let Some(choice) = choices
                .iter()
                .find(|choice| choice.reference == effort.reference)
            else {
                self.effort = None;
                return;
            };
            let is_current = current == Some(choice.reference.as_str());
            let selected = effort.selected();
            let (effort_items, effort_suffixes, preferred) = build_effort_entries(
                choice,
                is_current,
                current_effort,
                default_think_level,
                selected,
            );
            if effort.menu.items() != effort_items
                || effort.menu.label_suffixes() != effort_suffixes
            {
                effort.menu = SelectionMenu::new(effort_items, preferred)
                    .with_model_style()
                    .with_label_suffixes(effort_suffixes)
                    .with_max_rows(LIST_ROWS)
                    .with_scrollbar()
                    .with_hint(key_hint::line(EFFORT_HINT));
            }
        }
    }

    fn selected(&self) -> Option<usize> {
        match self
            .menu
            .selected_index()
            .map(|index| self.menu.items()[index].value)
        {
            Some(MenuAction::Model(index)) => Some(index),
            _ => None,
        }
    }

    pub fn key(&mut self, key: KeyEvent, choices: &[ModelChoice]) -> (Action, bool) {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return (Action::None, false);
        }
        if let Some(effort) = &mut self.effort {
            if key.code == KeyCode::Esc && key.modifiers.is_empty() {
                if key.kind == KeyEventKind::Press {
                    self.effort = None;
                }
                return (Action::None, false);
            }
            if key.modifiers.is_empty()
                || (key.code == KeyCode::BackTab && key.modifiers == KeyModifiers::SHIFT)
            {
                let mapped = match key.code {
                    KeyCode::Left | KeyCode::BackTab => KeyEvent {
                        code: KeyCode::Up,
                        modifiers: KeyModifiers::NONE,
                        ..key
                    },
                    KeyCode::Right | KeyCode::Tab => KeyEvent {
                        code: KeyCode::Down,
                        modifiers: KeyModifiers::NONE,
                        ..key
                    },
                    _ => key,
                };
                if let MenuEvent::Confirm(MenuAction::Effort(level)) =
                    effort.menu.handle_key(mapped)
                {
                    return (
                        Action::SelectEffort {
                            reference: effort.reference.clone(),
                            effort: level,
                        },
                        false,
                    );
                }
            }
            return (Action::None, false);
        }
        if key.modifiers == KeyModifiers::CONTROL {
            match key.code {
                KeyCode::Char('f' | 's') => {
                    let action = if key.kind == KeyEventKind::Press {
                        self.selected()
                            .map(|index| {
                                if key.code == KeyCode::Char('f') {
                                    Action::Favorite(index)
                                } else {
                                    Action::Default(index)
                                }
                            })
                            .unwrap_or(Action::None)
                    } else {
                        Action::None
                    };
                    return (action, false);
                }
                KeyCode::Char('j' | 'm') => return (Action::None, false),
                KeyCode::Char('a') => {
                    self.search.move_cursor(CursorMove::Head);
                    return (Action::None, false);
                }
                KeyCode::Char('e') => {
                    self.search.move_cursor(CursorMove::End);
                    return (Action::None, false);
                }
                _ => {}
            }
        }
        if key.modifiers.is_empty() {
            match self.menu.handle_key(key) {
                MenuEvent::Cancel => return (Action::Cancel, false),
                MenuEvent::Confirm(MenuAction::Model(index)) => {
                    return (Action::SelectModel(index), false);
                }
                MenuEvent::Complete(MenuAction::Model(index)) => {
                    self.search = editor();
                    self.search.set_wrap_mode(WrapMode::None);
                    self.search.insert_str(&choices[index].reference);
                    return (Action::None, true);
                }
                MenuEvent::Handled => return (Action::None, false),
                _ => {}
            }
        }
        // The panel only allows single-line search; newlines, submit modifiers and function keys do not reach the main input box.
        if matches!(
            key.code,
            KeyCode::Enter | KeyCode::Tab | KeyCode::BackTab | KeyCode::Esc
        ) || key.modifiers.contains(KeyModifiers::ALT)
        {
            return (Action::None, false);
        }
        (Action::None, self.search.input(key))
    }

    pub fn paste(&mut self, text: &str) {
        if self.effort.is_some() {
            return;
        }
        self.search
            .insert_str(text.replace("\r\n", " ").replace(['\r', '\n'], " "));
    }

    pub fn wheel(&mut self, mouse: MouseEvent, lines: usize) -> bool {
        if !self.area.contains((mouse.column, mouse.row).into()) {
            return false;
        }
        let menu = self
            .effort
            .as_mut()
            .map_or(&mut self.menu, |effort| &mut effort.menu);
        match mouse.kind {
            MouseEventKind::ScrollUp => menu.wheel(true, lines),
            MouseEventKind::ScrollDown => menu.wheel(false, lines),
            _ => return false,
        }
        true
    }

    pub fn height(&self, available: u16) -> u16 {
        let preferred = match &self.effort {
            Some(effort) => {
                (4 + effort.menu.items().len().clamp(1, LIST_ROWS) as u16).min(MAX_HEIGHT)
            }
            None => self.initial_height,
        };
        preferred.min(available)
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let expanded = area.width > self.area.width;
        self.area = area;
        if area.is_empty() {
            return;
        }
        frame.render_widget(Clear, area);
        let header_height = if area.height >= 5 { 3 } else { 1 };
        let header = Rect::new(area.x, area.y, area.width, header_height);
        let inner = if header_height == 3 {
            let block = Block::default()
                .borders(Borders::TOP | Borders::BOTTOM)
                .border_style(Style::default().fg(pp_tui_render::menu::selected()));
            let inner = block.inner(header);
            frame.render_widget(block, header);
            inner
        } else {
            header
        };
        let rows = Rect::new(
            area.x,
            header.bottom(),
            area.width,
            area.height - header_height,
        );
        if let Some(effort) = &mut self.effort {
            let title = Line::from(vec![
                Span::styled(
                    "Select effort · ",
                    Style::default().fg(crate::themes::palette().muted),
                ),
                Span::styled(
                    pp_core::text::display_text(&effort.reference).into_owned(),
                    Style::default()
                        .fg(pp_tui_render::menu::selected())
                        .add_modifier(Modifier::BOLD),
                ),
            ]);
            frame.render_widget(title, Rect::new(inner.x, inner.y, inner.width, 1));
            effort.menu.set_hint(effort_hint(rows.width));
            effort.menu.draw(frame, rows);
            return;
        }
        let search_icon = Line::from(match crate::themes::current_icons() {
            IconMode::Nerd => " ",
            IconMode::Unicode => "⌕ ",
            IconMode::Ascii => "/ ",
        });
        let prefix = (search_icon.width() as u16).min(inner.width.saturating_sub(1));
        frame.render_widget(search_icon, Rect::new(inner.x, inner.y, prefix, 1));
        let input = Rect::new(inner.x + prefix, inner.y, inner.width - prefix, 1);
        frame.render_widget(&self.search, input);
        if input.width > 0 {
            // After widening, reclaim the excess horizontal offset; render first to update the editor's viewport size,
            // then scroll left as long as the cursor stays visible, without changing the query, cursor or undo history.
            let (_, left) = self.search.scroll_offset();
            let target = self
                .search
                .screen_cursor()
                .col
                .saturating_sub(usize::from(input.width - 1));
            let mut remaining = usize::from(left).saturating_sub(target);
            if expanded && remaining > 0 {
                while remaining > 0 {
                    let step = remaining.min(i16::MAX as usize) as i16;
                    self.search.scroll((0, -step));
                    remaining -= step as usize;
                }
                frame.render_widget(&self.search, input);
            }
            let cursor = self.search.screen_cursor();
            let (_, left) = self.search.scroll_offset();
            if let Some(column) = cursor.col.checked_sub(usize::from(left))
                && column < usize::from(input.width)
            {
                frame.set_cursor_position((input.x + column as u16, input.y));
            }
        }
        self.menu.set_hint(hint(rows.width));
        self.menu.draw(frame, rows);
    }
}
