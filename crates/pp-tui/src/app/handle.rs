mod escape;
mod keys;
mod modals;
mod overlay_io;
mod plan_keys;

use crate::{
    App, Event, FUNCTION_MODIFIER, Instant, KeyCode, KeyEventKind, KeyModifiers, Level, PendingKind,
};
use crossterm::event::{MouseButton, MouseEventKind};

pub(super) fn is_ignored_modal_event(event: &Event) -> bool {
    match event {
        Event::Mouse(mouse) => !matches!(
            mouse.kind,
            MouseEventKind::Down(MouseButton::Left)
                | MouseEventKind::ScrollUp
                | MouseEventKind::ScrollDown
        ),
        Event::Key(key) => key.kind == KeyEventKind::Release,
        _ => false,
    }
}

pub(super) fn filter_fullscreen_modal_event(event: &Event) -> Option<bool> {
    if is_ignored_modal_event(event) {
        return Some(false);
    }
    if let Event::Key(key) = event
        && key.code == KeyCode::Char('c')
        && key.modifiers.contains(KeyModifiers::CONTROL)
    {
        return Some(key.kind == KeyEventKind::Press);
    }
    None
}

impl App {
    pub(crate) fn handle(&mut self, event: Event, dirty: &mut bool) -> bool {
        if self.desktop_notifications.update_focus(&event) {
            return false;
        }
        match &event {
            Event::Mouse(mouse) if self.resource_input_available() && self.menu.is_none() => {
                let (handled, changed) = self.image_view.mouse(*mouse, Instant::now());
                *dirty |= changed;
                if handled {
                    return false;
                }
            }
            Event::Resize(_, _) => {
                self.jump_to_bottom_area = None;
                *dirty |= self.image_view.close();
            }
            Event::Key(_) | Event::Paste(_) => {
                *dirty |= self.image_view.close();
            }
            _ => {}
        }
        let tab = matches!(&event, Event::Key(key) if key.code == KeyCode::Tab);
        let load_references = tab
            || matches!(&event, Event::Key(key) if key.code == KeyCode::Enter || matches!(key.code, KeyCode::Char(c) if c.is_whitespace()))
            || matches!(&event, Event::Paste(_));
        let clipboard_key = matches!(&event, Event::Key(key) if key.code == KeyCode::Char('v') && key.modifiers == KeyModifiers::CONTROL);
        let input_focused = self.completion_input_focused();
        // Plain text input keeps no image edit records and copies no whole draft.
        if self.resources.images.is_empty() && self.resources.job.is_none() && !clipboard_key {
            let before = load_references.then(|| self.input_text());
            let quit = self.handle_inner(event, dirty);
            let changed = (!tab || self.file_query.is_none())
                && before.is_some_and(|before| before != self.input_text());
            self.after_input_event(changed, input_focused);
            return quit;
        }
        let before = self.input_text();
        let raw_before = self.raw_input_text();
        let previous = self.resources.bindings.clone();
        let undo = matches!(&event, Event::Key(key) if key.code == KeyCode::Char('u') && key.modifiers == KeyModifiers::CONTROL);
        let redo = FUNCTION_MODIFIER != KeyModifiers::CONTROL
            && matches!(&event, Event::Key(key) if key.code == KeyCode::Char('r') && key.modifiers == KeyModifiers::CONTROL);
        if matches!(&event, Event::Key(key) if key.code == KeyCode::Esc)
            && self.resources.job.is_some()
        {
            self.resources.cancel();
            self.notify(
                Level::Normal,
                "Input resource loading cancelled; draft kept.".into(),
            );
            *dirty = true;
            return false;
        }
        if matches!(&event, Event::Key(key) if key.code == KeyCode::Char('v') && key.modifiers == KeyModifiers::CONTROL && key.kind != KeyEventKind::Release)
            && self.resource_input_available()
        {
            self.start_resource_job(
                crate::resources::Operation::Clipboard,
                PendingKind::Steering,
            );
            *dirty = true;
            return false;
        }
        if self.resource_input_available() {
            let cursor = crate::attachment_edit::offset(&self.input, self.input.cursor());
            crate::attachment_edit::normalize(&mut self.input, &self.resources.bindings, cursor);
            if (undo || redo)
                && matches!(&event, Event::Key(key) if key.kind != KeyEventKind::Release)
            {
                self.resources.undo_input(&mut self.input, redo);
                self.resources.cancel();
                self.refresh_candidates(true);
                *dirty = true;
                return false;
            }
        }
        let replacement = matches!(&event, Event::Paste(_));
        let epoch = self.resources.epoch;
        let selection = self.input.selection_range().map(|((a, b), (c, d))| {
            crate::attachment_edit::offset(&self.input, ratatui_textarea::DataCursor(a, b))
                ..crate::attachment_edit::offset(&self.input, ratatui_textarea::DataCursor(c, d))
        });
        let old_cursor = crate::attachment_edit::offset(&self.input, self.input.cursor());
        let quit = self.handle_inner(event, dirty);
        if epoch == self.resources.epoch {
            let raw_after = self.raw_input_text();
            let range = (raw_before != raw_after
                || (replacement && selection.as_ref().is_some_and(|range| !range.is_empty())))
            .then(|| {
                crate::attachment_edit::edited_range(
                    &raw_before,
                    &raw_after,
                    old_cursor,
                    crate::attachment_edit::offset(&self.input, self.input.cursor()),
                    selection,
                )
            });
            self.resources
                .edited(raw_before, raw_after, previous, range);
            crate::attachment_edit::normalize(
                &mut self.input,
                &self.resources.bindings,
                old_cursor,
            );
        }
        if self
            .resources
            .job
            .as_ref()
            .is_some_and(|job| job.source != self.input_text() || job.cursor != self.input.cursor())
            || !self.resource_input_available()
        {
            self.resources.cancel();
        }
        let changed =
            load_references && (!tab || self.file_query.is_none()) && before != self.input_text();
        self.after_input_event(changed, input_focused);
        quit
    }

    /// Shared tail of both input paths: reload image references for an edited draft and refresh
    /// completion candidates when focus moved.
    fn after_input_event(&mut self, changed: bool, input_focused: bool) {
        if changed {
            self.load_image_references(false, PendingKind::Steering);
        }
        if input_focused != self.completion_input_focused() {
            self.refresh_candidates(false);
        }
    }

    pub(crate) fn handle_inner(&mut self, event: Event, dirty: &mut bool) -> bool {
        if !matches!(&event, Event::Key(key) if key.code == KeyCode::Esc
            && key.modifiers.is_empty() && key.kind == KeyEventKind::Press)
        {
            self.escape_tap.reset();
        }
        if matches!(&event, Event::Key(key) if key.kind == KeyEventKind::Press
            && !(key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)))
        {
            self.quit_tap.reset();
        }
        // Overlay chain: each stage consumes the event (`Some(quit)`) or passes it on.
        if let Some(quit) = self.handle_first_setting_event(&event, dirty) {
            return quit;
        }
        if let Some(quit) = self.handle_history_search_event(&event, dirty) {
            return quit;
        }
        let input_focused = self.completion_input_focused();
        if let Some(quit) = self.handle_help_event(&event, input_focused, dirty) {
            return quit;
        }
        if let Some(quit) = self.handle_plugin_event(&event, input_focused, dirty) {
            return quit;
        }
        if let Some(quit) = self.handle_btw_event(&event, dirty) {
            return quit;
        }
        if let Some(quit) = self.handle_mcp_event(&event, input_focused, dirty) {
            return quit;
        }
        if let Some(quit) = self.handle_hub_event(&event, dirty) {
            return quit;
        }
        if let Some(quit) = self.handle_auth_event(&event, dirty) {
            return quit;
        }
        if let Some(quit) = self.handle_settings_panel_event(&event, dirty) {
            return quit;
        }
        if let Some(quit) = self.handle_context_event(&event, dirty) {
            return quit;
        }
        if let Some(quit) = self.handle_plan_leave_event(&event, dirty) {
            return quit;
        }
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                // Key ranges run in their original order; the first `Some(quit)` wins.
                if let Some(quit) = self.handle_key_global(key, dirty) {
                    return quit;
                }
                if let Some(quit) = self.handle_key_completion(key) {
                    return quit;
                }
                if let Some(quit) = self.handle_key_plan(key) {
                    return quit;
                }
                if let Some(quit) = self.handle_key_panels(key) {
                    return quit;
                }
                if let Some(quit) = self.handle_key_shortcuts(key) {
                    return quit;
                }
                if let Some(quit) = self.handle_key_editor(key) {
                    return quit;
                }
            }
            other => {
                self.handle_non_key_event(other, dirty);
            }
        }
        false
    }
}
