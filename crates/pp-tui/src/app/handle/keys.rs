//! Key segments of `App::handle_inner`: consecutive ranges of the original key chain, each
//! returning `Some(quit)` at its first consumed key and `None` to let the next range run.
//! The ranges are order-sensitive (for example Tab reopening completion precedes the Plan
//! panel keys), so they must stay in this sequence.

use crossterm::event::{KeyEvent, KeyEventKind};

use crate::{
    App, CancellationToken, CursorMove, Event, FUNCTION_MODIFIER, KeyCode, KeyModifiers, Level,
    MenuAction, MenuEvent, PendingKind, State, WorkerCommand, sessions, tree,
};

impl App {
    /// Ctrl + C, the Hub toggle, the tree panel and an in-flight plan transition.
    pub(super) fn handle_key_global(&mut self, key: KeyEvent, dirty: &mut bool) -> Option<bool> {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if control && key.code == KeyCode::Char('c') {
            return Some(key.kind == KeyEventKind::Press && self.handle_ctrl_c(dirty));
        }
        if control
            && key.code == KeyCode::Char('d')
            && key.kind == KeyEventKind::Press
            && matches!(self.state, State::Ready | State::Unavailable)
            && self.input.lines().iter().all(String::is_empty)
            && self.resources.images.is_empty()
            && !self.shell_mode
            && self.completion_input_focused()
            && self.menu.is_none()
        {
            return Some(true);
        }
        // Alt+A toggles the Hub in the main view only; the empty state opens even
        // without a binding.
        if crate::app::hub::is_hub_toggle(&Event::Key(key)) && self.hub_toggle_allowed() {
            self.open_hub();
            *dirty = true;
            return Some(false);
        }
        *dirty = true;
        if let Some(panel) = &mut self.tree_panel {
            let action = panel.key(key);
            self.escape_tap.reset();
            match action {
                tree::Action::None => {}
                tree::Action::Cancel => {
                    self.tree_panel = None;
                    self.menu_dismissed = true;
                }
                tree::Action::Navigate(id) => {
                    self.send(WorkerCommand::NavigateTree(id), State::NavigatingTree);
                }
            }
            return Some(false);
        }
        if self.plan_panel.is_some()
            && matches!(self.state, State::PreparingExecution | State::ChangingPlan)
        {
            if key.code == KeyCode::Esc
                && key.modifiers.is_empty()
                && let Some(cancellation) = &self.active_cancellation
            {
                cancellation.cancel();
                self.secondary_status = Some("Cancelling plan transition...".into());
            }
            return Some(false);
        }
        None
    }

    /// Tab reopening completion, file-menu arrows and the Plan panel file menu.
    pub(super) fn handle_key_completion(&mut self, key: KeyEvent) -> Option<bool> {
        // After Esc collapses or history recall, an explicit Tab reopens completion.
        if key.code == KeyCode::Tab
            && key.modifiers.is_empty()
            && self.menu.is_none()
            && self.menu_dismissed
            && self.completion_input_focused()
        {
            self.refresh_candidates(true);
            if self.model_panel.is_some() {
                return Some(false);
            }
        }
        // The file menu owns the left/right arrows; normal chat and plan discussion share
        // the same navigation behavior.
        if self.completion_input_focused()
            && self.file_query.is_some()
            && (self.menu.is_some() || self.files_pending)
            && key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Left | KeyCode::Right)
        {
            if !self.files_pending && key.kind == KeyEventKind::Press {
                let action = if key.code == KeyCode::Left {
                    (!self.file_directory.is_empty()).then_some(MenuAction::FileParent)
                } else {
                    self.menu
                        .as_ref()
                        .filter(|menu| !menu.cycling_completion())
                        .and_then(|menu| {
                            menu.selected_index().map(|index| menu.items()[index].value)
                        })
                };
                if let Some(action) = action {
                    self.apply_menu_action(action, false);
                }
            }
            return Some(false);
        }
        if self
            .plan_panel
            .as_ref()
            .is_some_and(|panel| panel.input_focused())
            && self.file_query.is_some()
        {
            if key.code == KeyCode::Esc && key.modifiers.is_empty() {
                self.file_query = None;
                self.menu = None;
                self.menu_dismissed = true;
                return Some(false);
            }
            if self.files_pending && matches!(key.code, KeyCode::Enter | KeyCode::Tab) {
                return Some(false);
            }
            return self.handle_input_menu(key);
        }
        None
    }

    /// Plan panel keys, the plan list panel and the escape-tap reset condition.
    pub(super) fn handle_key_plan(&mut self, key: KeyEvent) -> Option<bool> {
        if self.handle_plan_keys(key) {
            return Some(false);
        }
        if let Some(panel) = &mut self.plan_list_panel {
            self.escape_tap.reset();
            let action = panel.key(key);
            self.apply_plan_list_action(action);
            return Some(false);
        }
        if self.ask_panel.is_some()
            || self.session_panel.is_some()
            || self.menu.is_some()
            || self.model_panel.is_some()
            || self.file_query.is_some()
        {
            self.escape_tap.reset();
        }
        None
    }

    /// Ctrl + O, the ask panel (with its Shift + Tab prompt), session, model and Shift + Enter.
    pub(super) fn handle_key_panels(&mut self, key: KeyEvent) -> Option<bool> {
        // Display toggles run before the regular menu and ask, but never through
        // full-screen panels.
        if key.code == KeyCode::Char('o')
            && key.modifiers == KeyModifiers::CONTROL
            && self.session_panel.is_none()
        {
            if key.kind == KeyEventKind::Press {
                if self.ask_panel.is_none() && self.review_transcript.is_none() {
                    if !self.history_browser {
                        self.conversation.begin_browse();
                    }
                    self.history_browser = true;
                }
                self.active_transcript().toggle_tool_output();
                let enabled = self.active_transcript().tools_expanded();
                self.notify(
                    Level::Normal,
                    format!(
                        "Tool output expansion: {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                );
            }
            return Some(false);
        }
        if crate::app::permissions::is_shift_tab(key)
            && self.ask_panel.is_some()
            && self
                .ask_id
                .as_deref()
                .is_some_and(crate::permissions::is_prompt)
        {
            if key.kind == KeyEventKind::Press {
                self.cycle_permission_mode();
            }
            return Some(false);
        }
        if let Some(panel) = &mut self.ask_panel {
            let action = panel.key(key);
            self.apply_ask_action(action);
            return Some(false);
        }
        // While the session panel is open it consumes keyboard input first; the editor,
        // history browsing and shortcuts do not pass through.
        if self.session_panel.is_some() {
            let action = self
                .session_panel
                .as_mut()
                .expect("active session panel")
                .key(key);
            // A query/range change issues an async Search immediately; results are
            // installed only for the newest request.
            self.search_session_panel();
            match action {
                sessions::Action::None => {}
                sessions::Action::Cancel => self.close_session_panel(),
                sessions::Action::Pin(index) => self.pin_session(index),
                sessions::Action::Resume(index) => {
                    let id = self
                        .session_panel
                        .as_ref()
                        .and_then(|panel| panel.id(index))
                        .expect("selection indexes the session list")
                        .to_owned();
                    if self.session_id.as_deref() == Some(id.as_str()) {
                        // Current session: just close the list without relocking its own
                        // journal.
                        self.close_session_panel();
                    } else {
                        self.session_panel
                            .as_mut()
                            .expect("active session panel")
                            .restore_started();
                        let cancellation = CancellationToken::new();
                        if !self.send(
                            WorkerCommand::Resume {
                                id,
                                cancellation: cancellation.clone(),
                            },
                            State::Resuming,
                        ) {
                            self.session_panel = None;
                        } else {
                            self.active_cancellation = Some(cancellation);
                        }
                    }
                }
                sessions::Action::Delete(index) => {
                    let id = self
                        .session_panel
                        .as_ref()
                        .and_then(|panel| panel.id(index))
                        .expect("selection indexes the session list")
                        .to_owned();
                    // Deletion still takes the session lock and removes the JSONL through
                    // the Agent worker; while the panel exists it blocks queue dispatch and
                    // editor input, so Ready is kept.
                    if !self.send(WorkerCommand::DeleteSession(id), State::Ready) {
                        self.session_panel = None;
                    }
                }
            }
            return Some(false);
        }
        if let Some(panel) = &mut self.model_panel {
            let (action, edited) = panel.key(key, &self.choices);
            self.apply_model_action(action);
            if self.model_panel.is_some() {
                self.refresh_candidates(edited);
            }
            return Some(false);
        }
        // Shift + Enter in the main input box always inserts a newline: completion/queue
        // menus, file selection and submission must not preempt it; only terminals with
        // keyboard protocols distinguish it from a plain Enter.
        if key.code == KeyCode::Enter && key.modifiers.contains(KeyModifiers::SHIFT) {
            self.input.insert_newline();
            self.refresh_candidates(true);
            return Some(false);
        }
        None
    }

    /// Function-modifier shortcuts, the pending queue menu, save/effort/permission shortcuts and
    pub(super) fn handle_key_shortcuts(&mut self, key: KeyEvent) -> Option<bool> {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.modifiers == FUNCTION_MODIFIER && self.menu.is_none() {
            match key.code {
                KeyCode::Char('t') => {
                    if key.kind == KeyEventKind::Press {
                        self.todo_panel.toggle();
                    }
                    return Some(false);
                }
                KeyCode::PageUp | KeyCode::PageDown if self.todo_panel.expanded => {
                    self.todo_panel.scroll(
                        key.code == KeyCode::PageUp,
                        usize::from(self.todo_panel.area.height.saturating_sub(1)).max(1),
                    );
                    return Some(false);
                }
                _ => {}
            }
        }
        let should_resume_queue = FUNCTION_MODIFIER == KeyModifiers::CONTROL
            && (self.queue_menu || self.can_resume_queue());
        if key.code == KeyCode::Char('r')
            && key.modifiers == KeyModifiers::CONTROL
            && key.kind == KeyEventKind::Press
            && self.completion_input_focused()
            && !should_resume_queue
            && self.menu.is_none()
        {
            self.open_history_search();
            return Some(false);
        }
        if key.code == KeyCode::Char('g')
            && key.modifiers == KeyModifiers::CONTROL
            && key.kind == KeyEventKind::Press
            && self.completion_input_focused()
            && self.plan_panel.is_none()
        {
            self.pending_draft_edit = true;
            return Some(false);
        }
        if key.modifiers == FUNCTION_MODIFIER && matches!(key.code, KeyCode::Char('q' | 'r')) {
            if key.kind == KeyEventKind::Press
                && self.model_picker_draft.is_none()
                && !self.skills_pending
            {
                if key.code == KeyCode::Char('r') {
                    self.resume_queue();
                } else if matches!(
                    self.state,
                    State::Running | State::Ready | State::Cancelling | State::Unavailable
                ) {
                    self.toggle_pending_menu();
                }
            }
            return Some(false);
        }
        if self.queue_menu {
            if key.code == KeyCode::Tab || key.code == KeyCode::BackTab {
                return Some(false);
            }
            if key.code == KeyCode::Enter && !key.modifiers.is_empty() {
                return Some(false);
            }
            if matches!(key.code, KeyCode::Delete | KeyCode::Backspace)
                && key.modifiers.is_empty()
                && key.kind == KeyEventKind::Press
                && let Some(id) = self.menu.as_ref().and_then(|menu| {
                    menu.selected_index()
                        .and_then(|idx| match menu.items()[idx].value {
                            MenuAction::PendingInput(id) => Some(id),
                            _ => None,
                        })
                })
            {
                self.discard_pending(id);
                return Some(false);
            }
            if let Some(menu) = &mut self.menu {
                match menu.handle_key(key) {
                    MenuEvent::Cancel => {
                        self.close_pending_menu();
                        return Some(false);
                    }
                    MenuEvent::Confirm(MenuAction::PendingInput(id)) => {
                        self.recall_pending(id);
                        return Some(false);
                    }
                    MenuEvent::Handled | MenuEvent::Complete(_) | MenuEvent::Confirm(_) => {
                        return Some(false);
                    }
                    MenuEvent::Ignored => {}
                }
            }
            // Normal editing closes the list before following the existing editor path.
            self.close_pending_menu();
        }
        if key.code == KeyCode::Enter
            && !matches!(key.modifiers, KeyModifiers::NONE | KeyModifiers::ALT)
        {
            return Some(false);
        }
        if key.code == KeyCode::Char('s')
            && (key.modifiers == KeyModifiers::CONTROL || key.modifiers == FUNCTION_MODIFIER)
        {
            if key.kind == KeyEventKind::Press
                && let Some(action) = self
                    .menu
                    .as_ref()
                    .and_then(|menu| menu.selected_index().map(|index| menu.items()[index].value))
                && self.shortcut_ready()
            {
                match action {
                    MenuAction::Effort(level) if key.modifiers == FUNCTION_MODIFIER => {
                        if self.send(
                            WorkerCommand::SaveDefaultThinkLevel(level),
                            State::SavingThinkDefault,
                        ) {
                            self.clear_input();
                        }
                    }
                    MenuAction::Model(index) if key.modifiers == KeyModifiers::CONTROL => {
                        self.request_save_default(self.choices[index].reference.clone());
                    }
                    _ => {}
                }
            }
            return Some(false);
        }
        if crate::app::permissions::is_shift_tab(key) {
            if key.kind == KeyEventKind::Press
                && self.menu.is_none()
                && self.model_picker_draft.is_none()
            {
                self.cycle_permission_mode();
            }
            return Some(false);
        }
        if crate::app::permissions::is_effort_shortcut(key) {
            if key.kind == KeyEventKind::Press
                && self.menu.is_none()
                && self.model_picker_draft.is_none()
                && self.think_switch_ready()
            {
                let thinking = self
                    .current_model
                    .as_ref()
                    .map(|model| model.thinking)
                    .unwrap_or_default();
                // A registered but unapplied desired value takes part in cycling: each
                // repeated press advances one level.
                let current = self
                    .pending_think
                    .map_or(self.think_level, |(_, level)| level);
                let next = thinking.next(current);
                if next != current {
                    self.submit_think_level(next);
                } else {
                    self.show_toast(
                        Level::Normal,
                        "Current model supports only one thinking level.",
                    );
                }
            }
            return Some(false);
        }
        if key.code == KeyCode::Char('p') && key.modifiers == FUNCTION_MODIFIER {
            if key.kind == KeyEventKind::Press {
                self.open_model_picker();
            }
            return Some(false);
        }
        if key.code == KeyCode::F(1) && key.modifiers.is_empty() {
            if key.kind == KeyEventKind::Press {
                self.show_help();
            }
            return Some(false);
        }
        if key.code == KeyCode::Esc && self.file_query.is_some() {
            self.file_query = None;
            self.menu = None;
            self.menu_dismissed = true;
            return Some(false);
        }
        if self.files_pending
            && self.file_query.is_some()
            && matches!(key.code, KeyCode::Enter | KeyCode::Tab)
        {
            return Some(false);
        }
        if control && key.code == KeyCode::Char('j') {
            self.input.insert_newline();
            self.refresh_candidates(true);
            return Some(false);
        }
        if control && !key.modifiers.contains(KeyModifiers::ALT) {
            let ratatui_textarea::DataCursor(row, column) = self.input.cursor();
            match key.code {
                KeyCode::Char('a') => {
                    if column > 0 {
                        self.input.move_cursor(CursorMove::Head);
                    }
                    self.refresh_candidates(false);
                    return Some(false);
                }
                KeyCode::Char('e') => {
                    let end = self.input.lines()[row].chars().count();
                    if column < end {
                        self.input.move_cursor(CursorMove::End);
                    }
                    self.refresh_candidates(false);
                    return Some(false);
                }
                KeyCode::Char('k') => {
                    // The trailing newline must go too, otherwise pressing repeatedly cannot
                    // delete line by line.
                    self.input.cancel_selection();
                    if self.input.delete_line_by_end() {
                        if self.input.lines().iter().all(String::is_empty) {
                            self.shell_mode = false;
                        }
                        self.refresh_candidates(true);
                    }
                    return Some(false);
                }
                KeyCode::Char('w') => {
                    let edited = self.edit_input(key);
                    if edited && self.input.lines().iter().all(String::is_empty) {
                        self.shell_mode = false;
                    }
                    self.refresh_candidates(edited);
                    return Some(false);
                }
                _ => {}
            }
        }
        if key.modifiers == KeyModifiers::ALT {
            match key.code {
                KeyCode::Backspace => {
                    let edited = self.edit_input(key);
                    if edited && self.input.lines().iter().all(String::is_empty) {
                        self.shell_mode = false;
                    }
                    self.refresh_candidates(edited);
                    return Some(false);
                }
                KeyCode::Char('b') => {
                    self.input.move_cursor(CursorMove::WordBack);
                    self.refresh_candidates(false);
                    return Some(false);
                }
                KeyCode::Char('f') => {
                    self.input.move_cursor(CursorMove::WordForward);
                    self.refresh_candidates(false);
                    return Some(false);
                }
                _ => {}
            }
        }
        None
    }

    fn handle_input_menu(&mut self, key: KeyEvent) -> Option<bool> {
        let menu = self.menu.as_mut()?;
        let first = usize::from(matches!(
            menu.items().first().map(|item| item.value),
            Some(MenuAction::FileParent)
        ));
        match menu.handle_completion_key(key, first) {
            MenuEvent::Ignored => return None,
            MenuEvent::Handled => {}
            MenuEvent::Cancel => self.dismiss_completion(),
            MenuEvent::Confirm(action) => return Some(self.apply_menu_action(action, true)),
            MenuEvent::Complete(action) => {
                self.apply_menu_action(action, false);
            }
        }
        Some(false)
    }

    /// Completion menu keys, Esc, shell-mode toggles and the final editor key dispatch.
    pub(super) fn handle_key_editor(&mut self, key: KeyEvent) -> Option<bool> {
        if let Some(quit) = self.handle_input_menu(key) {
            return Some(quit);
        }
        if key.code == KeyCode::Esc && key.modifiers.is_empty() {
            self.handle_escape_key(key);
            return Some(false);
        }
        if key.code == KeyCode::Char('!')
            && matches!(key.modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT)
            && !self.shell_mode
            && self.at_input_prefix()
        {
            if self.workflow.mode == pp_core::plan::WorkMode::Plan {
                self.show_toast(
                    Level::Warning,
                    "Shell commands are unavailable in Plan mode.",
                );
                return Some(false);
            }
            self.shell_mode = true;
            self.refresh_candidates(false);
            return Some(false);
        }
        if key.code == KeyCode::Backspace
            && key.modifiers.is_empty()
            && self.shell_mode
            && self.input.lines().iter().all(String::is_empty)
        {
            self.shell_mode = false;
            self.refresh_candidates(false);
            return Some(false);
        }
        match key.code {
            KeyCode::Enter => {
                if key.kind == KeyEventKind::Press
                    && matches!(key.modifiers, KeyModifiers::NONE | KeyModifiers::ALT)
                    && self.submit(if key.modifiers == KeyModifiers::ALT {
                        PendingKind::FollowUp
                    } else {
                        PendingKind::Steering
                    })
                {
                    return Some(true);
                }
            }
            KeyCode::PageUp => {
                if !self.history_browser {
                    self.active_transcript().begin_browse();
                }
                self.history_browser = true;
                self.active_transcript().page_up();
            }
            KeyCode::PageDown => {
                // Browsing ends only when the currently displayed transcript returns to the
                // bottom.
                self.active_transcript().page_down();
                if self.active_transcript().following() {
                    self.history_browser = false;
                }
            }
            KeyCode::Up | KeyCode::Down if key.modifiers.is_empty() => {
                let cursor = self.input.cursor();
                self.edit_input(key);
                // Move between displayed lines first and browse history only past the first
                // or last displayed line.
                if self.input.cursor() == cursor && self.model_picker_draft.is_none() {
                    self.navigate_history(key.code == KeyCode::Up);
                } else {
                    self.refresh_candidates(false);
                }
            }
            _ => {
                let edited = self.edit_input(key);
                if edited && self.input.lines().iter().all(String::is_empty) {
                    self.shell_mode = false;
                }
                self.refresh_candidates(edited);
            }
        }
        None
    }
}
