//! Esc key semantics: close history browsing/shell mode, cancel the run or prepare the session
//! tree entry.

use crossterm::event::{KeyEvent, KeyEventKind};

use crate::{App, Instant, Level, State};

impl App {
    /// Progressive Ctrl + C:
    /// 1) Close open overlay/modal (cancelling pending auth/btw).
    /// 2) Cancel active running task/shell/compaction/review and arm double-tap quit.
    /// 3) Clear non-empty input draft or exit shell mode and arm double-tap quit.
    /// 4) Idle + empty: first press arms double-tap quit; second press within 1.5s exits.
    pub(super) fn handle_ctrl_c(&mut self, dirty: &mut bool) -> bool {
        let now = Instant::now();
        *dirty = true;
        if self.quit_tap.is_armed(now) {
            self.quit_tap.reset();
            return true;
        }
        // 1. Close overlays/modals first.
        if let Some(wizard) = self.first_setting.take() {
            let _ = wizard;
            self.quit_tap.arm(now);
            self.show_toast(Level::Warning, "Setup closed · Press Ctrl+C again to exit");
            return false;
        }
        if self.history_search_panel.take().is_some() {
            self.menu_dismissed = true;
            return false;
        }
        if self.doctor_panel.is_some() {
            self.close_doctor();
            return false;
        }
        if self.help_panel.take().is_some() {
            return false;
        }
        if self.plugin_panel.is_some() {
            self.close_plugin_panel();
            self.menu_dismissed = true;
            self.refresh_candidates(false);
            return false;
        }
        if self.mcp_panel.take().is_some() {
            self.menu_dismissed = true;
            self.refresh_candidates(false);
            return false;
        }
        if self.btw_panel.is_some() {
            if matches!(self.state, State::AskingBtw)
                && let Some(cancellation) = &self.active_cancellation
            {
                cancellation.cancel();
            }
            self.btw_panel = None;
            self.menu_dismissed = true;
            self.refresh_candidates(false);
            return false;
        }
        if self.auth_panel.take().is_some() {
            if let Some(token) = &self.auth_cancellation {
                token.cancel();
            }
            return false;
        }
        if self.tree_panel.take().is_some() {
            self.menu_dismissed = true;
            return false;
        }
        if self.context_panel.take().is_some() {
            return false;
        }
        if self.session_panel.take().is_some() {
            return false;
        }
        if self.model_panel.is_some() {
            self.close_model_panel();
            return false;
        }
        if self.active_settings_tab().is_some() {
            self.replace_settings_view(None);
            self.dismiss_completion();
            return false;
        }
        if self.subagent_panel.is_some() {
            self.close_hub();
            return false;
        }
        if self.plan_leave_confirmation.take().is_some() {
            return false;
        }
        // 2. Cancel active running operation and arm force-quit.
        if matches!(
            self.state,
            State::Running
                | State::RunningShell
                | State::RunningTools
                | State::RunningWebSearch
                | State::ManagingMcp
                | State::ManagingPlugins
                | State::Compacting
                | State::AskingBtw
                | State::ReviewingPlan
        ) {
            if let Some(cancellation) = &self.active_cancellation {
                cancellation.cancel();
            }
            if !matches!(
                self.state,
                State::RunningShell | State::RunningWebSearch | State::ReviewingPlan
            ) {
                self.queue_paused = true;
                self.conversation.cancelling();
                self.state = State::Cancelling;
            }
            self.quit_tap.arm(now);
            self.show_toast(Level::Warning, "Cancelling… Press Ctrl+C again to exit");
            self.escape_tap.reset();
            return false;
        }
        if matches!(self.state, State::Cancelling) {
            return true;
        }
        // 3. Clear input draft or exit shell mode.
        let has_draft = !self.input.lines().iter().all(String::is_empty)
            || !self.resources.images.is_empty()
            || self.shell_mode;
        if has_draft {
            self.clear_input();
            self.shell_mode = false;
            self.menu = None;
            self.menu_dismissed = true;
            self.quit_tap.arm(now);
            self.show_toast(Level::Normal, "Input cleared · Press Ctrl+C again to exit");
            self.escape_tap.reset();
            return false;
        }
        // 4. Idle & empty: arm double-tap exit.
        self.quit_tap.arm(now);
        self.show_toast(Level::Warning, "Press Ctrl+C again to exit");
        false
    }
    pub(super) fn handle_escape_key(&mut self, key: KeyEvent) {
        if self.history_browser {
            // Restore only the currently displayed transcript: after browsing the review tab,
            // Esc resumes following instead of unconditionally pulling the main conversation to
            // the bottom (whose scroll position stays put).
            self.resume_transcript_following();
            self.escape_tap.reset();
            return;
        }
        if self.shell_mode
            && !matches!(
                self.state,
                State::RunningShell
                    | State::Running
                    | State::RunningTools
                    | State::RunningWebSearch
                    | State::Compacting
                    | State::AskingBtw
                    | State::ReviewingPlan
            )
        {
            self.shell_mode = false;
            self.menu_dismissed = true;
            self.escape_tap.reset();
            return;
        }
        if key.kind == KeyEventKind::Press
            && matches!(self.state, State::RunningShell | State::RunningWebSearch)
        {
            if let Some(cancellation) = &self.active_cancellation {
                cancellation.cancel();
                self.secondary_status = Some(if matches!(self.state, State::RunningShell) {
                    "Cancelling shell...".into()
                } else {
                    "Cancelling web search...".into()
                });
            }
            self.escape_tap.reset();
            return;
        }
        if key.kind == KeyEventKind::Press
            && matches!(
                self.state,
                State::Running
                    | State::RunningTools
                    | State::ManagingMcp
                    | State::ManagingPlugins
                    | State::Compacting
                    | State::AskingBtw
                    | State::ReviewingPlan
            )
            && let Some(cancellation) = &self.active_cancellation
        {
            cancellation.cancel();
            self.queue_paused = true;
            match self.state {
                State::ManagingMcp => {
                    self.secondary_status = Some("Cancelling MCP management…".into());
                }
                State::ManagingPlugins => {
                    self.secondary_status = Some("Cancelling plugin management…".into());
                }
                State::AskingBtw => {
                    self.secondary_status = Some("Cancelling side question...".into());
                }
                State::RunningTools => {
                    self.secondary_status = Some("Cancelling mock test...".into());
                }
                State::ReviewingPlan => {
                    // Cancel the reviewer but stay in ReviewingPlan until the worker's controlled
                    // PlanReviewed shutdown returns to the five-item menu.
                    if let Some(review) = &mut self.review_transcript {
                        review.cancelling();
                    }
                    self.secondary_status = Some("Cancelling review...".into());
                }
                _ => self.conversation.cancelling(),
            }
            if !matches!(self.state, State::ReviewingPlan) {
                self.state = State::Cancelling;
            }
            self.escape_tap.reset();
        } else if key.kind == KeyEventKind::Press
            && matches!(self.state, State::Ready)
            && !self.skills_pending
            && self.active_settings_tab().is_none()
            && self.input.lines().iter().all(String::is_empty)
        {
            if self.escape_tap.press(Instant::now()) {
                self.open_tree();
            }
        } else {
            self.escape_tap.reset();
        }
    }
}
