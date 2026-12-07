//! Local discard confirmation for an unsaved plan; reads no file and calls no model.
use crossterm::event::KeyEvent;
use pp_tui_render::menu::{MenuEvent, MenuItem, SelectionMenu};
use ratatui::{
    Frame,
    layout::Rect,
    widgets::{Block, Borders, Paragraph, Wrap},
};

pub enum Action {
    None,
    Cancel,
    Discard,
}

pub struct Panel {
    pub plan_id: String,
    pub reenter: bool,
    menu: SelectionMenu<bool>,
}

impl Panel {
    pub fn new(plan_id: String, reenter: bool) -> Self {
        let menu = SelectionMenu::new(
            vec![
                MenuItem {
                    value: false,
                    label: "Cancel, keep planning".into(),
                    description: String::new(),
                    icon: None,
                    current: false,
                },
                MenuItem {
                    value: true,
                    label: if reenter {
                        "Discard changes and start a new plan"
                    } else {
                        "Discard changes and exit"
                    }
                    .into(),
                    description: String::new(),
                    icon: None,
                    current: false,
                },
            ],
            0,
        )
        .with_hint(pp_tui_render::key_hint::line(
            "`↑↓` Navigate · `Enter` Confirm · `Esc` Cancel",
        ));
        Self {
            plan_id,
            reenter,
            menu,
        }
    }

    pub fn key(&mut self, key: KeyEvent) -> Action {
        match self.menu.handle_key(key) {
            MenuEvent::Cancel | MenuEvent::Confirm(false) => Action::Cancel,
            MenuEvent::Confirm(true) => Action::Discard,
            _ => Action::None,
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let dialog = crate::chrome::centered_rect(area, 76, 9);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Discard unsaved changes? ");
        let inner = crate::chrome::draw_panel_box(frame, dialog, block);
        if inner.is_empty() {
            return;
        }
        let menu_height = self.menu.height(inner.height);
        let message_height = inner.height.saturating_sub(menu_height);
        frame.render_widget(
            Paragraph::new(if self.reenter {
                "The current plan has not been saved. Discard these changes and start a new plan? Saved files and conversation history are kept."
            } else {
                "The current plan has not been saved. Discard these changes and exit Plan mode? Saved files and conversation history are kept."
            })
            .wrap(Wrap { trim: false }),
            Rect::new(inner.x, inner.y, inner.width, message_height),
        );
        self.menu.draw(
            frame,
            Rect::new(inner.x, inner.y + message_height, inner.width, menu_height),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn draw_clears_background_before_rendering_dialog() {
        let mut panel = Panel::new("plan-1".into(), false);
        let mut terminal = Terminal::new(TestBackend::new(80, 14)).unwrap();
        terminal
            .draw(|frame| {
                let fill = "X".repeat(80);
                for row in 0..14 {
                    frame.render_widget(Paragraph::new(fill.as_str()), Rect::new(0, row, 80, 1));
                }
                panel.draw(frame, frame.area());
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let dialog = crate::chrome::centered_rect(Rect::new(0, 0, 80, 14), 76, 9);
        let leaked = (dialog.y + 1..dialog.bottom() - 1)
            .flat_map(|y| (dialog.x + 1..dialog.right() - 1).map(move |x| (x, y)))
            .any(|(x, y)| buffer[(x, y)].symbol() == "X");
        assert!(
            !leaked,
            "plan_leave dialog left underlying background characters un-cleared"
        );
    }
}
