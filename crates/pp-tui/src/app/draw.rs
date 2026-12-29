use crate::{
    Alignment, App, Block, Borders, Color, Frame, Line, MainLayout, Rect, StatusContext, Style,
    Transcript, key_hint, menu, plan_list, platform_text, statusline, transcript_style, tree,
    welcome,
};
use pp_runtime::user_input::Image;
use ratatui::{style::Modifier, text::Span, widgets::Clear};

impl App {
    fn input_transcript(&self) -> &Transcript {
        self.review_transcript
            .as_ref()
            .filter(|_| !self.native_render)
            .unwrap_or(&self.conversation)
    }

    /// `image_count` is the number of active input attachments, computed once per frame by
    /// the caller; it only sizes the attachment area.
    pub(crate) fn main_layout(&mut self, area: Rect, image_count: usize) -> MainLayout {
        let status_height = u16::from(area.height >= 2);
        let available = area.height - status_height;
        let activity_height =
            u16::from(available > 1 && self.input_transcript().has_live_activity());
        let available = available - activity_height;
        let help_row = u16::from(!self.native_render && self.help_panel.is_some() && available > 1);
        let input_budget = available - help_row;
        let bordered = input_budget >= 3 && area.width >= 3;
        let border_height = if bordered { 2 } else { 0 };
        let prompt_width = area.width.saturating_sub(1).min(2);
        let input_height = crate::input_rows(
            &self.input,
            area.width - prompt_width,
            input_budget.saturating_sub(border_height).min(6),
        ) + border_height;
        let slash_menu = self
            .menu
            .as_ref()
            .filter(|menu| !self.native_render && menu.anchored_to_input());
        // Keep one row for the conversation, plus one for command completion when space
        // allows.
        let content_min =
            1 + u16::from(slash_menu.is_some() && available.saturating_sub(input_height) > 1);
        // The wrapped retry details yield to the conversation and input in short terminals.
        let notice_budget = available.saturating_sub(input_height + content_min);
        let retry_height = self.retry_notice.height(area.width).min(notice_budget);
        let attachments_height = (if image_count > 0 { 8 } else { 0 }
            + u16::from(self.resources.job.is_some()))
        .min(notice_budget - retry_height);
        let above = available.saturating_sub(input_height + attachments_height + retry_height);
        let activity_spacing = u16::from(activity_height > 0 && above > content_min);
        let above = above - activity_spacing;
        let base = Rect::new(area.x, area.y, area.width, above);
        let ask_height = if self.native_render {
            0
        } else {
            self.ask_panel
                .as_mut()
                .map_or(0, |panel| panel.height(base, area.height))
        }
        .min(above);
        // A very short terminal keeps at least one line of conversation content first.
        let ask_spacing = u16::from(ask_height > 0 && above - ask_height > 1);
        let remaining = above - ask_height - ask_spacing;
        let panel_budget = remaining.saturating_sub(content_min);
        let todo_height = if self.native_render || self.plan_panel.is_none() {
            self.todo_panel
                .height(area.width, area.height, panel_budget)
        } else {
            0
        };
        let todo_spacing = u16::from(todo_height > 0 && panel_budget > todo_height);
        let conversation_budget = remaining.saturating_sub(todo_height + todo_spacing);
        let completion_height =
            slash_menu.map_or(0, |menu| menu.height(conversation_budget.saturating_sub(1)));
        let conversation_height = conversation_budget - completion_height;
        let conversation = Rect::new(area.x, area.y, area.width, conversation_height);
        let ask = Rect::new(
            area.x,
            conversation.bottom() + ask_spacing,
            area.width,
            ask_height,
        );
        let todo = Rect::new(area.x, ask.bottom() + todo_spacing, area.width, todo_height);
        let attachments = Rect::new(area.x, todo.bottom(), area.width, attachments_height);
        let retry = Rect::new(area.x, attachments.bottom(), area.width, retry_height);
        let activity = Rect::new(
            area.x,
            retry.bottom() + activity_spacing,
            area.width,
            activity_height,
        );
        let slash_completion =
            slash_menu.map(|_| Rect::new(area.x, activity.bottom(), area.width, completion_height));
        let input = Rect::new(
            area.x,
            activity.bottom() + completion_height,
            area.width,
            input_height,
        );
        let status = Rect::new(area.x, input.bottom(), area.width, status_height);
        MainLayout {
            conversation,
            todo,
            ask,
            activity,
            retry,
            slash_completion,
            input,
            attachments,
            status,
            bordered,
        }
    }

    /// Entry point for unit tests that draw directly; the production path always reuses the
    /// layout and active attachments precomputed by `paint_surface`.
    #[cfg(test)]
    pub(crate) fn draw(&mut self, frame: &mut Frame, context: &StatusContext) {
        self.draw_with_layout(frame, context, None, None, false, false, false);
    }

    /// Reuses `layout` and `images` when `paint_surface` computed them first, so the input box
    /// and active attachments are not laid out or collected again every frame; with `exiting` a
    /// full-frame snapshot is also kept for the exit draw, while other frames avoid the extra
    /// copy.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_with_layout(
        &mut self,
        frame: &mut Frame,
        context: &StatusContext,
        known: Option<&MainLayout>,
        images: Option<&[Image]>,
        native_prepared: bool,
        reuse_cached_transcript: bool,
        exiting: bool,
    ) {
        self.draw_base_layout(
            frame,
            context,
            known,
            images,
            native_prepared,
            reuse_cached_transcript,
            exiting,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_base_layout(
        &mut self,
        frame: &mut Frame,
        context: &StatusContext,
        known: Option<&MainLayout>,
        images: Option<&[Image]>,
        native_prepared: bool,
        reuse_cached_transcript: bool,
        exiting: bool,
    ) {
        self.conversation.set_terminal_rows(frame.area().height);
        if let Some(review) = &mut self.review_transcript {
            review.set_terminal_rows(frame.area().height);
        }
        let area = frame.area();
        self.image_view.begin_frame(area);
        self.todo_panel.area = Rect::default();
        self.jump_to_bottom_area = None;
        if area.width == 0 || area.height == 0 {
            return;
        }
        if !self.native_render {
            if let Some(wizard) = &mut self.first_setting {
                wizard.draw(frame, area);
                return;
            }
            match &mut self.settings_view {
                Some(super::settings::SettingsView::General(panel)) => {
                    panel.draw(frame, area);
                    return;
                }
                Some(super::settings::SettingsView::Hooks(panel)) => {
                    panel.draw(
                        frame,
                        area,
                        self.hook_listing.as_ref().map_err(String::as_str),
                    );
                    return;
                }
                Some(super::settings::SettingsView::Roles(panel)) => {
                    let default_model = self
                        .current_model
                        .as_ref()
                        .map_or("", |model| model.reference.as_str());
                    panel.sync_runtime_state(
                        &self.model_roles,
                        default_model,
                        self.think_level,
                        self.override_selection.as_ref(),
                    );
                    panel.draw(frame, area);
                    return;
                }
                Some(super::settings::SettingsView::Themes(panel)) => {
                    panel.draw(frame, area);
                    return;
                }
                Some(super::settings::SettingsView::Skills(panel)) => {
                    panel.draw(frame, area);
                    return;
                }
                None => {}
            }
            if self.ask_panel.is_none()
                && let Some(panel) = &mut self.subagent_panel
            {
                panel.draw(frame, area, &mut self.child_drafts, &self.cost_display);
                return;
            }
            if let Some(panel) = &mut self.auth_panel {
                panel.draw(frame, area);
                return;
            }
            if let Some(panel) = &mut self.plan_leave_confirmation {
                panel.draw(frame, area);
                return;
            }
            if let Some(panel) = &mut self.session_panel {
                panel.draw(frame, area);
                return;
            }
            if let Some(panel) = &mut self.doctor_panel {
                panel.draw(frame, area);
                return;
            }
            if let Some(panel) = &mut self.context_panel {
                panel.draw(frame, area);
                return;
            }
            if let Some(panel) = &mut self.tree_panel
                && !panel.is_loading()
            {
                let available = area.height.saturating_sub(1);
                let height = available.saturating_sub(1);
                panel.draw(frame, Rect::new(area.x, area.y, area.width, height));
                if available > 0 {
                    frame.render_widget(
                        key_hint::line(tree::hint()),
                        Rect::new(area.x, area.y + height, area.width, 1),
                    );
                }
                self.draw_primary_statusline(
                    frame,
                    Rect::new(area.x, area.bottom() - 1, area.width, 1),
                    context,
                );
                return;
            }
        }
        if !self.native_render
            && let Some(panel) = &mut self.plan_panel
            && panel.token().is_none()
        {
            // Full-screen review/progress view: the status line stays at the bottom; Esc is
            // handled by the panel and only closes it. Details/review opened from /plan-list
            // also show one row of list shortcuts.
            let with_hint = self.plan_list_panel.is_some();
            let available = area.height.saturating_sub(1);
            let panel_height = available.saturating_sub(u16::from(with_hint));
            panel.draw(
                frame,
                Rect::new(area.x, area.y, area.width, panel_height),
                self.plan_progress,
                self.usage.as_ref(),
            );
            if with_hint && panel_height < available {
                frame.render_widget(
                    key_hint::line(plan_list::DETAIL_HINT),
                    Rect::new(area.x, area.y + panel_height, area.width, 1),
                );
            }
            self.draw_primary_statusline(
                frame,
                Rect::new(area.x, area.bottom() - 1, area.width, 1),
                context,
            );

            return;
        }
        if !self.native_render
            && let Some(panel) = &mut self.plan_list_panel
            && self.plan_panel.is_none()
        {
            // Full-screen plan management page: the status line stays at the bottom; Esc is
            // handled by the panel and only closes it.
            let available = area.height.saturating_sub(1);
            panel.draw(frame, Rect::new(area.x, area.y, area.width, available));
            self.draw_primary_statusline(
                frame,
                Rect::new(area.x, area.bottom() - 1, area.width, 1),
                context,
            );

            return;
        }
        let local_images;
        let images = match images {
            Some(images) => images,
            None if self.resources.images.is_empty() => &[],
            None => {
                local_images = self.resources.active_images(&self.input_text());
                &local_images
            }
        };
        let computed;
        let layout = match known {
            Some(layout) => layout,
            None => {
                computed = self.main_layout(area, images.len());
                &computed
            }
        };
        let MainLayout {
            conversation,
            todo,
            ask: ask_area,
            activity,
            retry,
            slash_completion,
            input,
            attachments,
            status,
            bordered,
        } = *layout;
        let loading = u16::from(self.resources.job.is_some() && attachments.height > 0);
        if loading > 0 {
            frame.render_widget(
                key_hint::line("preparing input resources… `Esc` to cancel"),
                Rect::new(attachments.x, attachments.y, attachments.width, 1),
            );
        }
        self.image_view.cards(
            frame,
            Rect::new(
                attachments.x,
                attachments.y + loading,
                attachments.width,
                attachments.height.saturating_sub(loading),
            ),
            images,
        );
        // File completion and the pending queue still draw their overlays inside the
        // conversation area.
        let menu_overlay_height = if self.native_render || slash_completion.is_some() {
            0
        } else {
            self.menu
                .as_ref()
                .map_or(0, |menu| menu.height(conversation.height))
        };
        let menu_area = slash_completion.unwrap_or_else(|| {
            Rect::new(
                conversation.x,
                conversation.bottom() - menu_overlay_height,
                conversation.width,
                menu_overlay_height,
            )
        });
        self.todo_panel.draw(frame, todo);
        let preview_area = conversation;
        let has_trailing = self
            .review_transcript
            .as_ref()
            .filter(|_| !self.native_render)
            .unwrap_or(&self.conversation)
            .has_entries();
        let conversation = if self.show_welcome
            && self.plan_panel.is_none()
            && self.mcp_panel.is_none()
            && self.btw_panel.is_none()
            && self.plugin_panel.is_none()
            && (self.native_render || self.help_panel.is_none())
        {
            welcome::draw(
                frame,
                conversation,
                welcome::WelcomeContext {
                    mcp_tips: &self.mcp_tip,
                    reserve_trailing: has_trailing,
                },
            )
        } else {
            conversation
        };
        let panel_area = Rect {
            height: conversation.height.saturating_sub(menu_overlay_height),
            ..conversation
        };
        if self.native_render {
            if native_prepared {
                self.conversation.draw_native_prepared(frame, conversation);
            } else if reuse_cached_transcript {
                self.conversation
                    .draw_native_reuse_cached(frame, conversation);
            } else {
                self.conversation.draw_native(frame, conversation);
            }
        } else if let Some(panel) = &mut self.help_panel {
            panel.draw(frame, panel_area);
        } else if let Some(panel) = &mut self.btw_panel {
            panel.draw(frame, panel_area);
        } else if let Some(panel) = &mut self.mcp_panel {
            panel.draw(frame, panel_area);
        } else if let Some(panel) = &mut self.plugin_panel {
            panel.draw(frame, panel_area);
        } else if let Some(panel) = &mut self.plan_panel {
            panel.draw(frame, conversation, self.plan_progress, self.usage.as_ref());
        } else {
            self.active_transcript().draw(frame, conversation);
        }
        self.input_transcript().draw_live_activity(frame, activity);
        self.retry_notice.draw(frame, retry);
        let slash_hint = self.slash_argument_hint();
        let (editor_area, show_idle_hint) = if bordered {
            let mut block = Block::default()
                .borders(Borders::TOP | Borders::BOTTOM)
                .border_style(
                    Style::default().fg(
                        if self
                            .plan_panel
                            .as_ref()
                            .is_some_and(|panel| !panel.input_focused())
                        {
                            transcript_style::muted()
                        } else if self.menu.is_some() {
                            menu::separator()
                        } else if self.shell_mode {
                            // The mode is independent of the body, so the leading `!` used to
                            // switch is not shown in the input box.
                            statusline::shell_mode()
                        } else {
                            statusline::accent()
                        },
                    ),
                );
            let notice = self.input_notice(input.width);
            let has_notice = notice.is_some();
            if let Some(line) = notice {
                block = block.title_bottom(line);
            }
            let inner = block.inner(input);
            frame.render_widget(block, input);
            let show_idle_hint = self.draw_input_status_with_hint(
                frame,
                Rect::new(input.x, input.y, input.width, 1),
                slash_hint.as_ref(),
            );
            (inner, show_idle_hint && !has_notice)
        } else {
            (input, false)
        };
        let prompt_width = editor_area.width.saturating_sub(1).min(2);
        if prompt_width > 0 && editor_area.height > 0 {
            frame.render_widget(
                Line::from("❯"),
                Rect::new(editor_area.x, editor_area.y, prompt_width, 1),
            );
        }
        let editor_area = Rect::new(
            editor_area.x + prompt_width,
            editor_area.y,
            editor_area.width - prompt_width,
            editor_area.height,
        );
        if editor_area.width > 0 && editor_area.height > 0 {
            frame.render_widget(&self.input, editor_area);
            if !self.resources.bindings.is_empty() {
                let input_lines = self.input.lines();
                let mut line_starts = Vec::with_capacity(input_lines.len());
                let mut acc = 0usize;
                for line in input_lines {
                    line_starts.push(acc);
                    acc += line.len() + 1;
                }
                let (top, left) = self.input.scroll_offset();
                for row in 0..editor_area.height {
                    for col in 0..editor_area.width {
                        let cursor = self.input.screen_to_data(
                            usize::from(row) + usize::from(top),
                            usize::from(col) + usize::from(left),
                        );
                        let line = &input_lines[cursor.0];
                        let col_bytes = if line.is_ascii() {
                            cursor.1.min(line.len())
                        } else {
                            line.chars()
                                .take(cursor.1)
                                .map(char::len_utf8)
                                .sum::<usize>()
                        };
                        let byte = line_starts[cursor.0] + col_bytes;
                        if self
                            .resources
                            .bindings
                            .values()
                            .any(|range| range.contains(&byte))
                        {
                            frame.buffer_mut()[(editor_area.x + col, editor_area.y + row)]
                                .set_fg(crate::attachment_edit::color());
                        }
                    }
                }
            }
            // Read the wrap and scroll offsets after rendering so the IME and the terminal
            // caret share the insertion position.
            let cursor = self.input.screen_cursor();
            let (top, left) = self.input.scroll_offset();
            if slash_hint.is_some()
                && !self.input.is_selecting()
                && (top, left) == (0, 0)
                && let Some((command, _)) = self.input.lines()[0].split_once(char::is_whitespace)
            {
                let width = Span::raw(command)
                    .width()
                    .min(usize::from(editor_area.width));
                for col in 0..width as u16 {
                    frame.buffer_mut()[(editor_area.x + col, editor_area.y)]
                        .set_fg(menu::selected());
                }
            }
            if let (Some(row), Some(column)) = (
                cursor.row.checked_sub(usize::from(top)),
                cursor.col.checked_sub(usize::from(left)),
            ) && self.ask_panel.is_none()
                && self.model_panel.is_none()
                && self.btw_panel.is_none()
                && self
                    .plugin_panel
                    .as_ref()
                    .is_none_or(|panel| panel.allows_input())
                && self
                    .mcp_panel
                    .as_ref()
                    .is_none_or(|panel| panel.allows_input())
                && self
                    .plan_panel
                    .as_ref()
                    .is_none_or(|panel| panel.input_focused())
                && row < usize::from(editor_area.height)
                && column < usize::from(editor_area.width)
            {
                if show_idle_hint && editor_area.width >= 9 {
                    // Leave the cursor cell and a gap clear of the placeholder.
                    let width = editor_area.width - 2;
                    let hint = if width >= 10 {
                        key_hint::fit_segments("`/` commands · `@` files · `!` shell", width)
                    } else {
                        key_hint::line("`F1` help")
                    };
                    frame
                        .render_widget(hint, Rect::new(editor_area.x + 2, editor_area.y, width, 1));
                } else if !self.input.is_selecting()
                    && self.input.lines().len() == 1
                    && self.input.cursor()
                        == ratatui_textarea::DataCursor(0, self.input.lines()[0].chars().count())
                    && let Some(hint) = &slash_hint
                    && !hint.placeholder.is_empty()
                {
                    let hint_column = column as u16 + 1;
                    let avail = editor_area.width.saturating_sub(hint_column);
                    if avail > 0 {
                        let ghost = key_hint::fit(
                            Line::styled(
                                hint.placeholder.clone(),
                                Style::default().fg(transcript_style::muted()),
                            ),
                            avail,
                        );
                        frame.render_widget(
                            ghost,
                            Rect::new(
                                editor_area.x + hint_column,
                                editor_area.y + row as u16,
                                avail,
                                1,
                            ),
                        );
                    }
                }
                frame.set_cursor_position((
                    editor_area.x + column as u16,
                    editor_area.y + row as u16,
                ));
            }
        }
        if menu_area.height > 0
            && let Some(menu) = &mut self.menu
        {
            menu.draw(frame, menu_area);
        }
        if status.height > 0 {
            self.draw_primary_statusline(frame, status, context);
        }
        if self.native_render && exiting {
            self.normal_snapshot = Some(std::sync::Arc::new(frame.buffer_mut().clone()));
        }
        if self.resource_input_available() && self.menu.is_none() {
            self.image_view.preview(frame, preview_area);
        }
        if !self.native_render
            && self.can_jump_to_bottom()
            && self.active_transcript().has_rows_below()
        {
            self.draw_jump_to_bottom(frame, conversation);
        }
        if !self.native_render
            && let Some(panel) = &mut self.model_panel
        {
            // The model panel expands upward, leaving room for the activity state above the
            // input box.
            let height = panel.height(activity.y.saturating_sub(area.y));
            let popup = Rect::new(input.x, activity.y - height, input.width, height);
            panel.draw(frame, popup);
        }
        if !self.native_render
            && let Some(panel) = &mut self.ask_panel
        {
            panel.draw(frame, ask_area);
        }
    }

    fn draw_jump_to_bottom(&mut self, frame: &mut Frame, conversation: Rect) {
        if conversation.is_empty() {
            return;
        }
        let style = Style::default()
            .fg(transcript_style::text())
            .bg(statusline::input_status_bg())
            .add_modifier(Modifier::BOLD);
        let below = self.active_transcript().scroll_metrics().rows_below();
        let long_label = if below > 0 {
            format!(" Jump to bottom (Esc · ↓ {below}) ")
        } else {
            " Jump to bottom (Esc / click) ↓ ".into()
        };
        let Some((line, width)) = [long_label.as_str(), " Bottom (Esc) ↓ ", "↓"]
            .into_iter()
            .map(|label| {
                let line = Line::styled(label.to_owned(), style);
                let width = line.width() as u16;
                (line, width)
            })
            .find(|(_, width)| *width <= conversation.width)
        else {
            return;
        };
        let x = conversation.x + (conversation.width - width) / 2;
        let y = conversation.bottom() - 1;
        let button = Rect::new(x, y, width, 1);
        if self.image_view.preview_overlaps(button) {
            return;
        }
        // Clear the leading cell too if the overlay starts inside a wide glyph.
        let buffer = frame.buffer_mut();
        if let Some(left) = (conversation.x..x)
            .rev()
            .find(|&column| buffer[(column, y)].symbol() != " ")
            && Span::raw(buffer[(left, y)].symbol()).width() > usize::from(x - left)
        {
            frame.render_widget(Clear, Rect::new(left, y, x - left, 1));
        }
        frame.render_widget(Clear, button);
        frame.render_widget(line, button);
        self.jump_to_bottom_area = Some(button);
    }

    fn draw_primary_statusline(
        &self,
        frame: &mut Frame,
        area: Rect,
        context: &statusline::StatusContext,
    ) {
        frame.render_widget(
            statusline::primary(
                self.current_model.as_ref(),
                self.think_level,
                self.workflow.mode,
                self.permission_mode,
                context,
                area.width,
            ),
            area,
        );
    }

    fn input_notice(&self, width: u16) -> Option<Line<'_>> {
        use crate::Level;
        use pp_config::config::IconMode;

        if width < 8 {
            return None;
        }
        let now = crate::Instant::now();
        let (level, message) =
            if let Some(toast) = self.toast.as_ref().filter(|t| now < t.expires_at) {
                (toast.level, toast.message.as_str())
            } else if self.escape_tap.is_armed(now) {
                (Level::Normal, "Press Esc again for session tree")
            } else {
                return None;
            };
        let (icon, color) = match level {
            Level::Normal => {
                let icon = match self.icons {
                    IconMode::Nerd => "\u{f05a}",
                    IconMode::Unicode => "ⓘ",
                    IconMode::Ascii => "i",
                };
                (icon, transcript_style::link())
            }
            Level::Success => (
                transcript_style::done_icon(self.icons),
                transcript_style::added(),
            ),
            Level::Warning => {
                let icon = match self.icons {
                    IconMode::Nerd => "\u{f071}",
                    IconMode::Unicode => "⚠",
                    IconMode::Ascii => "!",
                };
                (icon, transcript_style::accent())
            }
            Level::Error => (
                transcript_style::fail_icon(self.icons),
                transcript_style::error_border(),
            ),
        };
        let line = Line::from(vec![
            Span::styled(format!(" {icon} "), Style::default().fg(color)),
            Span::raw(message),
        ]);
        let mut line = key_hint::fit(line, width - 1);
        line.spans.push(Span::raw(" "));
        Some(
            line.alignment(Alignment::Right).style(
                Style::default()
                    .fg(transcript_style::text())
                    .bg(statusline::input_status_bg()),
            ),
        )
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn draw_input_status(&self, frame: &mut Frame, area: Rect) {
        let hint = self.slash_argument_hint();
        self.draw_input_status_with_hint(frame, area, hint.as_ref());
    }

    /// Returns whether the editor can show its idle placeholder after higher-priority notices.
    fn draw_input_status_with_hint(
        &self,
        frame: &mut Frame,
        area: Rect,
        slash_hint: Option<&super::slash_hint::SlashArgumentHint>,
    ) -> bool {
        let usage_style = Style::default().bg(statusline::input_status_bg());
        let mut right = area.right();
        let speed = self.token_speed.value();
        let subagents = self
            .subagent_status
            .map(|(_, counts)| counts)
            .unwrap_or_default();
        let live_output = self.token_speed.live_output_tokens();
        let task = self
            .task_status
            .as_ref()
            .map(|task| (task, &self.cost_display));
        let elapsed = self.conversation.task_duration();
        let usage = self.usage.as_ref().filter(|usage| {
            statusline::has_data(
                usage,
                speed,
                subagents.running,
                live_output,
                task,
                elapsed.as_deref(),
            )
        });
        // The ctx field is built once per frame, so the width budget and the real metric
        // cluster share one row.
        let context = usage.map(statusline::context_field);
        let context_width = context.as_ref().map_or(0, |context| {
            u16::try_from(context.width() + 2).unwrap_or(u16::MAX)
        });
        let pending_model = match (&self.state, &self.pending_model, self.pending_think) {
            (crate::State::Running, Some((_, reference)), _) => {
                Some(format!("→ {reference} · pending next request"))
            }
            (crate::State::Running, None, Some((revision, level))) if revision > 0 => Some(
                format!("thinking → {} · pending next request", level.label()),
            ),
            _ => None,
        };
        let extra = self
            .secondary_status
            .as_deref()
            .filter(|text| !text.is_empty())
            .or(pending_model.as_deref())
            .map(|extra| {
                Line::styled(format!(" {extra} "), Style::default().fg(Color::DarkGray))
                    .alignment(Alignment::Right)
            });
        let extra_width = extra.as_ref().map_or(0, |line| {
            u16::try_from(line.width()).unwrap_or(u16::MAX).min(
                (right - area.x)
                    .saturating_sub(context_width)
                    .min(area.width / 2),
            )
        });
        // Reserve the right side for live metrics before fitting the input mode and queue.
        if let Some(extra) = extra {
            right -= extra_width;
            frame.render_widget(extra, Rect::new(right, area.y, extra_width, 1));
        }
        let metric_width = right - area.x;
        let metrics = if let Some(usage) = usage {
            statusline::metric_fields(
                statusline::Metrics {
                    usage,
                    context: context.expect("ctx field is built alongside usage"),
                },
                speed,
                subagents,
                live_output,
                task,
                elapsed.as_deref(),
                metric_width,
            )
        } else {
            statusline::subagent_counts_line(subagents, metric_width)
        };
        if !metrics.spans.is_empty() {
            let width = u16::try_from(metrics.width()).unwrap_or(u16::MAX);
            right -= width;
            frame.render_widget(
                metrics.style(usage_style),
                Rect::new(right, area.y, width, 1),
            );
        }
        let left = area.x;
        let avail_left = right - left;
        let scroll_info = || {
            pp_tui_render::input::input_scroll_metrics(&self.input, area.width.saturating_sub(4), 6)
        };
        if let Some(snapshot) = &self.queue_snapshot
            && !snapshot.items.is_empty()
        {
            let paused = if self.queue_paused {
                platform_text(" · Paused · ⌥ + R resume", " · Paused · Alt + R resume")
            } else {
                platform_text(" · ⌥ + Q view", " · Ctrl + Q view")
            };
            let line = Line::styled(
                format!(
                    " Steering: {} · Queued: {}{paused} ",
                    snapshot.steering(),
                    snapshot.follow_up()
                ),
                Style::default().fg(transcript_style::muted()),
            );
            let width = u16::try_from(line.width())
                .unwrap_or(u16::MAX)
                .min(avail_left);
            frame.render_widget(line, Rect::new(left, area.y, width, 1));
        } else if self.shell_mode {
            if avail_left >= 8 {
                let line = Line::styled(
                    " Shell · Esc exit ",
                    Style::default().fg(statusline::shell_mode()),
                );
                let fitted = key_hint::fit(line, avail_left);
                let width = u16::try_from(fitted.width())
                    .unwrap_or(u16::MAX)
                    .min(avail_left);
                frame.render_widget(fitted, Rect::new(left, area.y, width, 1));
            }
        } else if let Some(scroll_info) = Some(scroll_info()).filter(|info| info.overflowing) {
            if avail_left >= 8 {
                let line = Line::styled(
                    format!(
                        " Ln {}/{} ",
                        scroll_info.cursor_line, scroll_info.total_lines
                    ),
                    Style::default().fg(transcript_style::muted()),
                );
                let fitted = key_hint::fit(line, avail_left);
                let width = u16::try_from(fitted.width())
                    .unwrap_or(u16::MAX)
                    .min(avail_left);
                frame.render_widget(fitted, Rect::new(left, area.y, width, 1));
            }
        } else if self.menu.is_none()
            && let Some(hint) = slash_hint
            && !hint.usage.is_empty()
            && avail_left >= 8
        {
            let line = key_hint::fit(
                Line::styled(
                    format!(" {} ", hint.usage),
                    Style::default().fg(transcript_style::muted()),
                ),
                avail_left,
            );
            let width = u16::try_from(line.width())
                .unwrap_or(u16::MAX)
                .min(avail_left);
            frame.render_widget(line, Rect::new(left, area.y, width, 1));
        } else if matches!(self.state, crate::State::Unavailable)
            && !self.show_welcome
            && self.menu.is_none()
            && avail_left >= 16
        {
            let line = key_hint::fit(
                Line::styled(
                    " Setup required · /login · /doctor ",
                    Style::default().fg(statusline::shell_mode()),
                ),
                avail_left,
            );
            let width = u16::try_from(line.width())
                .unwrap_or(u16::MAX)
                .min(avail_left);
            frame.render_widget(line, Rect::new(left, area.y, width, 1));
        } else {
            return matches!(self.state, crate::State::Ready)
                && !self.show_welcome
                && self.menu.is_none()
                && self.plan_panel.is_none()
                && self.input.lines() == [""]
                && self.resources.images.is_empty();
        }
        false
    }
}
