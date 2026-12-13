use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use pp_config::config::ModelChoice;
use pp_config::config::ModelRole;
use pp_config::config::ModelRoles;
use pp_config::config::RoleAssignment;
use pp_config::config::RoleModel;
use pp_config::model_state::Selection;
use pp_core::model::ThinkLevel;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use pp_tui_render::transcript_style as palette;

mod keys;
mod picker;
mod render;
mod rows;

#[cfg(test)]
fn bg() -> Color {
    crate::themes::palette().panel_bg
}

fn border() -> Color {
    crate::themes::palette().panel_border
}

fn gold() -> Color {
    crate::themes::palette().accent
}

fn text_fg() -> Color {
    crate::themes::palette().text
}

fn muted() -> Color {
    if crate::themes::current_theme() == pp_config::config::Theme::Default {
        Color::Rgb(98, 104, 118)
    } else {
        crate::themes::palette().muted
    }
}

fn green() -> Color {
    if crate::themes::current_theme() == pp_config::config::Theme::Default {
        Color::Rgb(131, 207, 126)
    } else {
        crate::themes::palette().added
    }
}

// Consistent with the status bar/transcript: Nerd Font, standard single-width Unicode, and ASCII icons are all one column wide.
fn roles_icon() -> &'static str {
    match crate::themes::current_icons() {
        pp_config::config::IconMode::Nerd => "\u{f000e}",
        pp_config::config::IconMode::Unicode => "❖",
        pp_config::config::IconMode::Ascii => "R",
    }
}

fn models_icon() -> &'static str {
    match crate::themes::current_icons() {
        pp_config::config::IconMode::Nerd => "\u{f0279}",
        pp_config::config::IconMode::Unicode => "◈",
        pp_config::config::IconMode::Ascii => "M",
    }
}

fn provider_icon() -> &'static str {
    match crate::themes::current_icons() {
        pp_config::config::IconMode::Nerd => "\u{f048d}",
        pp_config::config::IconMode::Unicode => "◇",
        pp_config::config::IconMode::Ascii => "P",
    }
}

fn fallback_icon() -> &'static str {
    match crate::themes::current_icons() {
        pp_config::config::IconMode::Nerd => "\u{f060d}",
        pp_config::config::IconMode::Unicode => "↳",
        pp_config::config::IconMode::Ascii => ">",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Roles,
    Models,
    Effort,
}

pub enum Action {
    None,
    Close,
    Save(ModelRole, Option<RoleAssignment>),
    Favorite(String),
    /// Clear the main session's manual override and return to the configured default.
    ClearOverride,
}

pub struct Panel {
    choices: Vec<ModelChoice>,
    favorites: Vec<String>,
    roles: ModelRoles,
    providers: Vec<String>,
    provider_counts: Vec<usize>,
    cached_indices: Option<(usize, String, Vec<usize>)>,
    default_model: String,
    default_effort: ThinkLevel,
    /// Current manual override `a`; display only, clearing goes through [`Action::ClearOverride`].
    override_selection: Option<Selection>,
    view: View,
    sidebar: usize,
    sidebar_focus: bool,
    role_index: usize,
    editing_fallback: bool,
    selected: usize,
    query: String,
    pending: Option<RoleAssignment>,
    pub area: Rect,
    body: Rect,
    sidebar_area: Rect,
    sidebar_scroll: usize,
    scroll: usize,
    pub busy: bool,
    message: String,
}

impl Panel {
    pub fn new(
        choices: Vec<ModelChoice>,
        favorites: Vec<String>,
        roles: ModelRoles,
        default_model: String,
        effort: ThinkLevel,
        override_selection: Option<Selection>,
    ) -> Self {
        let mut panel = Self {
            choices: vec![],
            favorites,
            roles,
            providers: vec![],
            provider_counts: vec![],
            cached_indices: None,
            default_model,
            default_effort: effort,
            override_selection,
            view: View::Roles,
            sidebar: 0,
            sidebar_focus: true,
            role_index: 0,
            editing_fallback: false,
            selected: 0,
            query: String::new(),
            pending: None,
            area: Rect::default(),
            body: Rect::default(),
            sidebar_area: Rect::default(),
            sidebar_scroll: 0,
            scroll: 0,
            busy: false,
            message: String::new(),
        };
        panel.update_choices(choices);
        panel
    }

    pub fn update_override(&mut self, selection: Option<Selection>) {
        if self.override_selection != selection {
            self.override_selection = selection;
        }
    }

    pub fn sync_runtime_state(
        &mut self,
        roles: &ModelRoles,
        default_model: &str,
        effort: ThinkLevel,
        override_sel: Option<&Selection>,
    ) {
        if self.roles != *roles
            || self.default_model != default_model
            || self.default_effort != effort
        {
            self.update_roles(roles.clone(), default_model.to_owned(), effort);
        }
        if self.override_selection.as_ref() != override_sel {
            self.override_selection = override_sel.cloned();
        }
    }

    pub fn is_typing_input(&self) -> bool {
        self.view == View::Models && !self.sidebar_focus
    }

    /// While the model/level picker is open, ←/→ and Tab belong to it and the outer tab yields.
    pub fn is_picking(&self) -> bool {
        self.view != View::Roles
    }

    pub fn update_choices(&mut self, choices: Vec<ModelChoice>) {
        self.providers = choices
            .iter()
            .filter_map(|choice| choice.reference.split_once('/').map(|(p, _)| p.to_owned()))
            .collect();
        self.providers.sort();
        self.providers.dedup();
        self.provider_counts = vec![0; self.providers.len()];
        for choice in &choices {
            if let Some((id, _)) = choice.reference.split_once('/')
                && let Ok(idx) = self.providers.binary_search_by(|p| p.as_str().cmp(id))
            {
                self.provider_counts[idx] += 1;
            }
        }
        self.choices = choices;
        self.cached_indices = None;
        self.sidebar = self.sidebar.min(self.providers.len() + 1);
        let len = self.model_indices_cached().len();
        self.selected = self.selected.min(len.saturating_sub(1));
    }

    pub fn update_favorites(&mut self, favorites: Vec<String>) {
        if self.favorites == favorites {
            return;
        }
        let selected = if self.view == View::Models {
            let slot = self.selected;
            self.model_indices_cached().get(slot).copied()
        } else {
            None
        };
        self.favorites = favorites;
        self.cached_indices = None;
        if let Some(selected) = selected {
            self.selected = self
                .model_indices_cached()
                .iter()
                .position(|&index| index == selected)
                .unwrap_or(0);
        }
    }

    pub fn update_roles(&mut self, roles: ModelRoles, default_model: String, effort: ThinkLevel) {
        if self.roles == roles
            && self.default_model == default_model
            && self.default_effort == effort
        {
            return;
        }
        let selected = (self.role(), self.on_fallback());
        self.roles = roles;
        let rows = self.rows();
        self.role_index = rows
            .iter()
            .position(|r| *r == selected)
            .or_else(|| rows.iter().position(|r| *r == (selected.0, false)))
            .unwrap_or(0);
        self.default_model = default_model;
        self.default_effort = effort;
    }

    pub fn saved(&mut self) {
        self.busy = false;
        self.view = View::Roles;
        self.sidebar = 0;
        self.sidebar_focus = false;
        self.pending = None;
        self.message.clear();
        self.scroll = 0;
    }

    pub fn runtime_status(&mut self, message: String) {
        self.message = pp_core::text::display_text(&message).into_owned();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;
    use ratatui::{Terminal, backend::TestBackend};

    fn panel() -> Panel {
        let choices = ["one", "two"]
            .into_iter()
            .map(|name| ModelChoice {
                reference: format!("fixture/{name}"),
                model: name.into(),
                protocol: pp_config::models::Protocol::Completion,
                thinking: if name == "two" {
                    pp_config::models::ModelThinking::without_reasoning()
                } else {
                    Default::default()
                },
                context_window: None,
            })
            .collect();
        Panel::new(
            choices,
            vec![],
            ModelRoles::new(),
            "fixture/one".into(),
            ThinkLevel::High,
            None,
        )
    }

    fn key(panel: &mut Panel, code: KeyCode) -> Action {
        panel.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
    }

    fn draw(panel: &mut Panel, width: u16, height: u16) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| panel.draw(frame, frame.area()))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn model_favorites_sort_and_shortcut() {
        let mut p1 = panel();
        p1.begin_models();
        p1.selected = 1;
        p1.update_favorites(vec!["fixture/two".into(), "unavailable/model".into()]);
        assert_eq!(p1.model_indices(), vec![1, 0]);
        assert_eq!(p1.selected, 0);
        let text: String = draw(&mut p1, 140, 24)
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("❯ fixture/two \u{f005}") && text.contains("Ctrl + F favorite"));
        p1.sidebar = 2;
        p1.query = "TWO".into();
        p1.update_favorites(vec![]);
        assert_eq!((p1.model_indices(), p1.selected), (vec![1], 0));
        p1.query.clear();
        assert_eq!(p1.model_indices(), vec![0, 1]);

        let mut p2 = panel();
        let shortcut = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL);
        assert!(matches!(p2.handle(Event::Key(shortcut)), Action::None));
        p2.begin_models();
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            assert!(matches!(
                p2.handle(Event::Key(KeyEvent { kind, ..shortcut })),
                Action::None
            ));
        }
        assert!(
            matches!(p2.handle(Event::Key(shortcut)), Action::Favorite(r) if r == "fixture/one")
        );
        p2.query = "missing".into();
        assert!(matches!(p2.handle(Event::Key(shortcut)), Action::None));
        p2.query.clear();
        p2.sidebar_focus = true;
        assert!(matches!(p2.handle(Event::Key(shortcut)), Action::None));
    }

    #[test]
    fn roles_layout_icons_and_enabled_toggles() {
        let mut p1 = panel();
        p1.roles.insert(
            ModelRole::Fast,
            RoleAssignment {
                fallback: None,
                enabled: true,
                model: "fixture/two".into(),
                effort: ThinkLevel::None,
            },
        );
        let b1 = draw(&mut p1, 140, 24);
        let t1: String = b1.content.iter().map(|c| c.symbol()).collect();
        for label in [
            "Override",
            "Roles",
            "All models",
            "DEFAULT",
            "FAST",
            "SLOW",
            "VISION",
            "PLAN",
            "REVIEW",
            "EXPLORER",
            "high",
            "none",
            "1/7",
        ] {
            assert!(t1.contains(label), "{label}: {t1}");
        }
        assert!(!t1.contains("SMOL") && b1[(50, 20)].bg == bg() && b1[(0, 5)].fg == border());
        for (w, h) in [(80, 12), (42, 8), (12, 4), (1, 1)] {
            draw(&mut p1, w, h);
        }

        let mut p2 = panel();
        p2.sidebar_focus = false;
        p2.roles.insert(
            ModelRole::Default,
            RoleAssignment {
                enabled: true,
                model: "fixture/one".into(),
                effort: ThinkLevel::High,
                fallback: Some(RoleModel {
                    model: "fixture/two".into(),
                    effort: ThinkLevel::None,
                }),
            },
        );
        let b2 = draw(&mut p2, 140, 24);
        let t2: String = b2.content.iter().map(|c| c.symbol()).collect();
        for icon in [
            roles_icon(),
            models_icon(),
            provider_icon(),
            pp_tui_render::transcript_style::status_dot(true),
            pp_tui_render::transcript_style::status_dot(false),
            fallback_icon(),
        ] {
            assert!(t2.contains(icon) && Span::raw(icon).width() == 1);
        }
        let x = p2.body.x;
        let y = p2.body.y + p2.content_offset();
        assert_eq!(
            (
                b2[(x + 2, y)].symbol(),
                b2[(x + 13, y)].symbol(),
                b2[(x + 13, y + 1)].symbol(),
                b2[(x + 13, y + 1)].fg,
                b2[(x + 15, y + 1)].symbol(),
            ),
            (
                pp_tui_render::transcript_style::status_dot(true),
                "f",
                fallback_icon(),
                muted(),
                "f",
            )
        );
        assert!(!t2.contains("FALLBACK"));
        let assignment = p2.roles.get_mut(&ModelRole::Default).unwrap();
        assignment.model = format!("fixture/{}", "long-model".repeat(10));
        assignment.fallback.as_mut().unwrap().model = assignment.model.clone();
        for width in [42, 80, 140] {
            let bw = draw(&mut p2, width, 24);
            let yw = p2.body.y + p2.content_offset();
            for (row_y, effort) in [(yw, "high"), (yw + 1, "none")] {
                let row: String = (p2.body.x..p2.body.right())
                    .map(|c| bw[(c, row_y)].symbol())
                    .collect();
                assert!(row.ends_with(effort), "width {width}: {row}");
            }
        }
        draw(&mut p2, 140, 24);
        let Action::Save(ModelRole::Default, Some(off)) =
            p2.handle(Event::Mouse(crossterm::event::MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: x + 2,
                row: y,
                modifiers: KeyModifiers::NONE,
            }))
        else {
            panic!("clicking the toggle icon should flip the enabled state");
        };
        assert!(!off.enabled && off.fallback.is_some());

        let mut p3 = panel();
        let mut val = RoleAssignment {
            fallback: None,
            enabled: true,
            model: "fixture/two".into(),
            effort: ThinkLevel::None,
        };
        p3.roles.insert(ModelRole::Fast, val.clone());
        p3.roles.insert(
            ModelRole::Review,
            RoleAssignment {
                enabled: false,
                ..val.clone()
            },
        );
        key(&mut p3, KeyCode::Tab);
        key(&mut p3, KeyCode::Down);
        key(&mut p3, KeyCode::Down);
        let b3 = draw(&mut p3, 140, 24);
        let x3 = p3.body.x;
        let y3 = p3.body.y + p3.content_offset();
        assert_ne!(b3[(x3 + 2, y3 + 1)].fg, muted());
        assert_eq!(b3[(x3 + 13, y3 + 4)].fg, muted());
        key(&mut p3, KeyCode::Up);
        let Action::Save(ModelRole::Fast, Some(off3)) = key(&mut p3, KeyCode::Char(' ')) else {
            panic!("Space should flip the enabled state");
        };
        val.enabled = false;
        assert_eq!(off3, val);
    }

    #[test]
    fn roles_effort_selection_cycling_cancel_and_busy() {
        let mut p1 = panel();
        key(&mut p1, KeyCode::Tab);
        key(&mut p1, KeyCode::Down);
        assert_eq!(p1.role(), ModelRole::Fast);
        key(&mut p1, KeyCode::Enter);
        p1.handle(Event::Paste("two".into()));
        assert!(matches!(key(&mut p1, KeyCode::Enter), Action::None));
        assert_eq!(p1.efforts(), [ThinkLevel::None]);
        let Action::Save(ModelRole::Fast, Some(a1)) = key(&mut p1, KeyCode::Enter) else {
            panic!("a single save is expected");
        };
        assert_eq!(
            (a1.model.as_str(), a1.effort),
            ("fixture/two", ThinkLevel::None)
        );

        let mut p2 = panel();
        key(&mut p2, KeyCode::Tab);
        key(&mut p2, KeyCode::Enter);
        key(&mut p2, KeyCode::Enter);
        let selected_bg = crate::themes::palette().panel_alt_bg;
        for (width, expected_rows) in [(110, 1), (42, 2)] {
            let buffer = draw(&mut p2, width, 20);
            let mut rows = std::collections::BTreeSet::new();
            for level in ThinkLevel::ALL {
                let label = format!("{} {} ", palette::think_icon(level), level.as_str());
                let (row, cells, start) = buffer
                    .content
                    .chunks(usize::from(width))
                    .enumerate()
                    .find_map(|(r, cs)| {
                        let t: String = cs.iter().map(|c| c.symbol()).collect();
                        let s = t.find(&label)?;
                        Some((r, cs, t[..s].chars().count()))
                    })
                    .unwrap();
                let focused = level == ThinkLevel::High;
                assert_eq!(cells[start - 2].symbol(), if focused { "[" } else { " " });
                assert_eq!(
                    cells[start + 2].bg,
                    if focused { selected_bg } else { bg() }
                );
                rows.insert(row);
            }
            assert_eq!(rows.len(), expected_rows);
        }
        key(&mut p2, KeyCode::Right);
        key(&mut p2, KeyCode::Right);
        let buffer = draw(&mut p2, 18, 7);
        let focused: String = p2
            .body
            .rows()
            .flat_map(|row| (row.left()..row.right()).map(move |x| (x, row.y)))
            .map(|pos| &buffer[pos])
            .filter(|cell| cell.bg == selected_bg)
            .map(|cell| cell.symbol())
            .collect();
        assert_eq!(
            focused,
            format!("[ {} max ]", palette::think_icon(ThinkLevel::Max))
        );

        let mut p3 = panel();
        key(&mut p3, KeyCode::Tab);
        key(&mut p3, KeyCode::Enter);
        key(&mut p3, KeyCode::Enter);
        key(&mut p3, KeyCode::Esc);
        key(&mut p3, KeyCode::Esc);
        assert!(
            p3.roles.is_empty()
                && matches!(
                    key(&mut p3, KeyCode::Delete),
                    Action::Save(ModelRole::Default, None)
                )
        );
        p3.busy = true;
        assert!(
            matches!(key(&mut p3, KeyCode::Enter), Action::None)
                && matches!(key(&mut p3, KeyCode::Esc), Action::None)
        );
        p3.saved();
        assert!(matches!(key(&mut p3, KeyCode::Esc), Action::Close));

        let mut p4 = panel();
        key(&mut p4, KeyCode::Enter);
        key(&mut p4, KeyCode::Enter);
        key(&mut p4, KeyCode::Enter);
        key(&mut p4, KeyCode::Tab);
        key(&mut p4, KeyCode::Right);
        assert_eq!(p4.selected, 5);
        key(&mut p4, KeyCode::Left);
        key(&mut p4, KeyCode::BackTab);
        key(&mut p4, KeyCode::Left);
        key(&mut p4, KeyCode::Left);
        key(&mut p4, KeyCode::Left);
        assert!(!p4.sidebar_focus && p4.selected == 0);
        let Action::Save(ModelRole::Default, Some(a4)) = key(&mut p4, KeyCode::Enter) else {
            panic!("save");
        };
        assert_eq!(a4.effort, p4.efforts()[0]);
    }

    #[test]
    fn fallback_roles_shortcuts_same_model_and_before_primary() {
        let mut panel = panel();
        panel.roles.insert(
            ModelRole::Default,
            RoleAssignment {
                enabled: true,
                model: "fixture/one".into(),
                effort: ThinkLevel::High,
                fallback: Some(RoleModel {
                    model: "fixture/two".into(),
                    effort: ThinkLevel::None,
                }),
            },
        );
        key(&mut panel, KeyCode::Tab);
        key(&mut panel, KeyCode::Down);
        assert!(panel.on_fallback());
        assert_eq!(panel.role(), ModelRole::Default);
        key(&mut panel, KeyCode::Char('t'));
        assert_eq!(panel.efforts(), [ThinkLevel::None]);
        let Action::Save(_, Some(updated)) = key(&mut panel, KeyCode::Enter) else {
            panic!("an independent thinking level should be saved");
        };
        assert_eq!(updated.effort, ThinkLevel::High);
        panel.saved();
        let Action::Save(_, Some(updated)) = key(&mut panel, KeyCode::Char('x')) else {
            panic!("only the fallback model should be cleared");
        };
        assert!(updated.fallback.is_none());
        assert!(!updated.model.is_empty());
        key(&mut panel, KeyCode::Up);
        let Action::Save(_, Some(updated)) = key(&mut panel, KeyCode::Char('x')) else {
            panic!("the fallback configuration should be kept");
        };
        assert!(updated.model.is_empty());
        assert!(updated.fallback.is_some());
        assert!(!updated.enabled);
        panel.roles.insert(ModelRole::Default, updated);
        assert!(matches!(key(&mut panel, KeyCode::Char(' ')), Action::None));
        key(&mut panel, KeyCode::Enter);
        key(&mut panel, KeyCode::Enter);
        let Action::Save(_, Some(updated)) = key(&mut panel, KeyCode::Enter) else {
            panic!("the primary model should be filled in");
        };
        assert!(!updated.enabled);
        assert!(updated.fallback.is_some());
        panel.saved();
        key(&mut panel, KeyCode::Char('f'));
        assert!(panel.editing_fallback);
        key(&mut panel, KeyCode::Esc);
        assert_eq!(panel.view, View::Roles);
        for (width, height) in [(140, 24), (70, 7), (12, 4)] {
            draw(&mut panel, width, height);
        }

        for editing_fallback in [false, true] {
            let mut ps = self::panel();
            let value = RoleAssignment {
                enabled: true,
                model: "fixture/one".into(),
                effort: ThinkLevel::High,
                fallback: Some(RoleModel {
                    model: "fixture/one".into(),
                    effort: ThinkLevel::Low,
                }),
            };
            ps.roles.insert(ModelRole::Default, value.clone());
            key(&mut ps, KeyCode::Tab);
            if editing_fallback {
                key(&mut ps, KeyCode::Down);
            }
            key(&mut ps, KeyCode::Enter);
            key(&mut ps, KeyCode::Enter);
            let Action::Save(ModelRole::Default, Some(updated)) = key(&mut ps, KeyCode::Enter)
            else {
                panic!("saving should be allowed when primary and fallback are equal");
            };
            assert_eq!(updated, value);
        }

        let mut pb = self::panel();
        key(&mut pb, KeyCode::Tab);
        key(&mut pb, KeyCode::Char('f'));
        key(&mut pb, KeyCode::Enter);
        let Action::Save(ModelRole::Default, Some(ab)) = key(&mut pb, KeyCode::Enter) else {
            panic!("saving the fallback should be allowed without a primary model");
        };
        assert!(ab.model.is_empty() && !ab.enabled && ab.fallback.unwrap().model == "fixture/one");
    }

    #[test]
    fn override_row_is_read_only_and_backspace_clears_it_only_when_present() {
        let mut panel = panel();
        key(&mut panel, KeyCode::Tab);
        // Without an override, Backspace produces no clear action and never deletes a role.
        assert!(matches!(key(&mut panel, KeyCode::Backspace), Action::None));
        let buffer = draw(&mut panel, 140, 24);
        let text = buffer
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("Override"));
        assert!(text.contains("none"));
        assert!(text.contains("Backspace clear override"));

        panel.update_override(Some(Selection {
            reference: "fixture/two".into(),
            effort: ThinkLevel::None,
        }));
        let buffer = draw(&mut panel, 140, 24);
        let rows = buffer
            .content
            .chunks(usize::from(buffer.area.width))
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>();
        let override_row = rows
            .iter()
            .find(|row| row.contains("Override"))
            .expect("read-only Override row");
        assert!(override_row.contains("fixture/two"), "{override_row}");
        // The effort column shows the none level; the model column itself must not repeat the none placeholder.
        let (model_part, _) = override_row
            .split_once(palette::think_icon(ThinkLevel::None))
            .unwrap_or((override_row.as_str(), ""));
        assert!(!model_part.contains("none"), "{override_row}");
        assert!(matches!(
            key(&mut panel, KeyCode::Backspace),
            Action::ClearOverride
        ));
        // The read-only row takes no part in role selection: Delete still deletes the selected role.
        assert!(matches!(
            key(&mut panel, KeyCode::Delete),
            Action::Save(ModelRole::Default, None)
        ));
        // View switches and narrow panels must not panic.
        for (width, height) in [(42, 12), (20, 6), (8, 4)] {
            draw(&mut panel, width, height);
        }
    }
}
