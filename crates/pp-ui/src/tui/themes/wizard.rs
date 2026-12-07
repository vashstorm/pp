use super::{Appearance, Category, Panel, palette_for};
use crossterm::event::{Event, KeyCode, KeyEventKind};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};

pub(in crate::tui) enum Action {
    None,
    Save(Option<Appearance>),
}

pub(in crate::tui) struct Wizard {
    choices: Panel,
    review: bool,
    first_launch: bool,
}

impl Wizard {
    pub(in crate::tui) fn new(appearance: Appearance, first_launch: bool) -> Self {
        Self {
            choices: Panel::new(appearance),
            review: false,
            first_launch,
        }
    }

    fn appearance(&self) -> Appearance {
        Appearance {
            theme: self.choices.selected_theme(),
            icons: self.choices.selected_icons(),
            tools: self.choices.selected_tools(),
        }
    }

    pub(in crate::tui) fn handle(&mut self, event: Event) -> Action {
        if self.choices.busy {
            return Action::None;
        }
        if let Event::Key(key) = &event
            && key.modifiers.is_empty()
        {
            match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Left => {
                    return if key.kind == KeyEventKind::Press {
                        self.navigate(key.code)
                    } else {
                        Action::None
                    };
                }
                _ => {}
            }
        }
        // Category changes belong to the wizard. The shared picker still handles option
        // movement, clicks and preview scrolling within the current step.
        if !self.review
            && !matches!(&event, Event::Key(key) if matches!(key.code, KeyCode::Tab | KeyCode::BackTab | KeyCode::Enter | KeyCode::Esc))
        {
            self.choices.handle(event);
        }
        Action::None
    }

    fn navigate(&mut self, key: KeyCode) -> Action {
        self.choices.error = None;
        match key {
            KeyCode::Esc if self.first_launch => self.save(None),
            KeyCode::Esc => Action::None,
            KeyCode::Left if self.review => {
                self.review = false;
                Action::None
            }
            KeyCode::Left if self.choices.category != Category::IconMode => {
                self.choices.set_category(self.choices.category.step(-1));
                Action::None
            }
            KeyCode::Enter if self.review => self.save(Some(self.appearance())),
            KeyCode::Enter if self.choices.category == Category::Tools => {
                self.review = true;
                Action::None
            }
            KeyCode::Enter => {
                self.choices.set_category(self.choices.category.next());
                Action::None
            }
            _ => Action::None,
        }
    }

    fn save(&mut self, appearance: Option<Appearance>) -> Action {
        self.choices.busy = true;
        Action::Save(appearance)
    }

    pub(in crate::tui) fn save_failed(&mut self, error: String, skipped: bool) {
        if skipped {
            self.first_launch = false;
        }
        self.choices.set_error(error);
    }

    pub(in crate::tui) fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.choices.area = area;
        self.choices.list_area = Rect::default();
        self.choices.preview_area = Rect::default();
        let appearance = self.appearance();
        let p = palette_for(appearance.theme);
        let outer = Block::default()
            .title(" First Setup ")
            .borders(Borders::ALL)
            .style(Style::default().bg(p.panel_bg).fg(p.text))
            .border_style(Style::default().fg(p.panel_border));
        let inner = outer.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(outer, area);
        if inner.is_empty() {
            return;
        }

        let [header, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(inner);
        let title = if self.review {
            "Review Appearance".to_owned()
        } else {
            let step = match self.choices.category {
                Category::IconMode => 1,
                Category::Theme => 2,
                Category::Tools => 3,
            };
            format!("{step}/3  {}", self.choices.category_label())
        };
        let heading = Style::default().fg(p.accent).add_modifier(Modifier::BOLD);
        frame.render_widget(Line::styled(title, heading), header);

        if self.review {
            let lines = [
                ("Icon Style", appearance.icons.label()),
                ("Color Theme", appearance.theme.label()),
                ("Tools", appearance.tools.label()),
            ]
            .map(|(label, value)| {
                Line::from(vec![
                    Span::styled(format!("{label:<13}"), Style::default().fg(p.muted)),
                    Span::styled(value, Style::default().fg(p.text)),
                ])
            });
            frame.render_widget(Paragraph::new(lines.to_vec()), body);
        } else {
            self.choices.draw_right(frame, body, p, appearance);
        }

        let escape = if self.first_launch {
            " · `Esc` skip"
        } else {
            ""
        };
        let hint = if let Some(error) = &self.choices.error {
            frame.render_widget(
                Line::styled(error.as_str(), Style::default().fg(p.removed)),
                footer,
            );
            return;
        } else if self.choices.busy {
            frame.render_widget(
                Line::styled("Saving setup...", Style::default().fg(p.muted)),
                footer,
            );
            return;
        } else if self.review {
            format!("`Enter` save · `←` back{escape}")
        } else {
            let back = if self.choices.category == Category::IconMode {
                ""
            } else {
                " · `←` back"
            };
            format!("`↑/↓` choose · `Enter` next{back}{escape}")
        };
        frame.render_widget(crate::tui::key_hint::line(&hint), footer);
    }
}
