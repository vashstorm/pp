use crate::{
    App, State, Transcript, frame_clock, render_worker, statusline::StatusContext, surface,
};
use anyhow::Result;
use pp_runtime::user_input::Image;
use ratatui::{buffer::Buffer, layout::Rect};
use std::{
    io, thread,
    time::{Duration, Instant},
};

/// Zero-buffer backend for `ratatui::Terminal` so each frame hands its `Buffer` straight to
/// `Surface` via `mem::replace` without `TestBackend`'s shadow buffer, redundant diff, or clone.
pub(crate) struct CaptureBackend {
    pub(crate) area: Rect,
    cursor: ratatui::layout::Position,
    pub(crate) cursor_visible: bool,
}

impl CaptureBackend {
    pub(crate) fn new(width: u16, height: u16) -> Self {
        Self {
            area: Rect::new(0, 0, width, height),
            cursor: ratatui::layout::Position::ORIGIN,
            cursor_visible: false,
        }
    }

    pub(crate) fn resize(&mut self, width: u16, height: u16) {
        self.area = Rect::new(0, 0, width, height);
    }

    pub(crate) fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }

    pub(crate) fn cursor_position(&self) -> ratatui::layout::Position {
        self.cursor
    }
}

impl ratatui::backend::Backend for CaptureBackend {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, _content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
    {
        Ok(())
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.cursor_visible = false;
        Ok(())
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.cursor_visible = true;
        Ok(())
    }

    fn get_cursor_position(&mut self) -> io::Result<ratatui::layout::Position> {
        Ok(self.cursor)
    }

    fn set_cursor_position<P: Into<ratatui::layout::Position>>(
        &mut self,
        position: P,
    ) -> io::Result<()> {
        self.cursor = position.into();
        Ok(())
    }

    fn clear(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn clear_region(&mut self, _clear_type: ratatui::backend::ClearType) -> io::Result<()> {
        Ok(())
    }

    fn size(&self) -> io::Result<ratatui::layout::Size> {
        Ok(self.area.as_size())
    }

    fn window_size(&mut self) -> io::Result<ratatui::backend::WindowSize> {
        Ok(ratatui::backend::WindowSize {
            columns_rows: self.area.as_size(),
            pixels: ratatui::layout::Size::ZERO,
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn next_poll_timeout(
    app: &App,
    input_dirty: bool,
    content_dirty: bool,
    clock: &frame_clock::FrameClock,
    now: Instant,
) -> Duration {
    if input_dirty || app.receive_saturated {
        return Duration::ZERO;
    }
    if content_dirty {
        return clock.remaining(now);
    }
    let stream_wait = app
        .next_stream_delay(now, clock)
        .map(|delay| delay.max(clock.remaining(now)));
    let mut wait = if app
        .renderer
        .as_ref()
        .is_some_and(render_worker::Worker::pending)
    {
        Duration::from_millis(5)
    } else {
        let active = !matches!(app.state, State::Ready | State::Unavailable)
            || app.conversation.has_live_activity()
            || app
                .review_transcript
                .as_ref()
                .is_some_and(Transcript::has_live_activity)
            || app.token_speed.is_active()
            || app.retry_notice.is_active()
            || app.image_view.has_pending_or_hover()
            || app.resources.job.is_some()
            || app.files_pending
            || app.skills_pending
            || app.auth_pending
            || app.clipboard_copy_reply.is_some()
            || app.stats_worker.is_some()
            || app.subagent_panel.is_some()
            || app
                .hub_bound
                .as_ref()
                .is_some_and(pp_runtime::subagent::Binding::has_agents)
            || (app.show_welcome && !app.mcp_tip_dismissed && !app.mcp_tip_settled)
            || app.active_settings_tab().is_some()
            || app.session_panel.is_some()
            || app.model_refresh_pending
            || app.history_page_pending.is_some();
        if active {
            Duration::from_millis(10)
        } else {
            Duration::from_millis(50)
        }
    };
    if let Some(stream_wait) = stream_wait {
        wait = wait.min(stream_wait);
    }
    wait
}

pub(crate) struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        surface::restore();
    }
}

/// Geometry shared by the main screen and native-history commits; TODO never enters
/// the conversation viewport.
pub(crate) struct MainLayout {
    pub(crate) conversation: Rect,
    pub(crate) todo: Rect,
    pub(crate) ask: Rect,
    pub(crate) activity: Rect,
    // Automatic-retry notice box; always above the input box and never inside the
    // conversation area.
    pub(crate) retry: Rect,
    pub(crate) slash_completion: Option<Rect>,
    pub(crate) input: Rect,
    pub(crate) attachments: Rect,
    pub(crate) status: Rect,
    pub(crate) bordered: bool,
}

const EXIT_RENDER_WAIT_LIMIT: Duration = Duration::from_secs(2);

fn should_wait_pending_exit(
    exiting: bool,
    native_prepared: bool,
    render_pending: bool,
    deadline: Instant,
    now: Instant,
) -> bool {
    exiting && native_prepared && render_pending && now < deadline
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaintMode {
    Normal,
    /// Immediate echo for user input: skips pending native scrollback commits and reuses cached
    /// transcript layouts so only changed input-bar cells and the cursor are written to stdout.
    InputPriority {
        allow_native_commit: bool,
    },
    Exiting,
}

pub(crate) fn paint_surface(
    app: &mut App,
    context: &StatusContext,
    canvas: &mut ratatui::Terminal<CaptureBackend>,
    surface: &mut surface::Surface<impl io::Write>,
    rebuilding_history: &mut bool,
    mode: PaintMode,
) -> Result<bool> {
    let exiting = matches!(mode, PaintMode::Exiting);
    let input_priority = matches!(mode, PaintMode::InputPriority { .. });
    let allow_native_commit = match mode {
        PaintMode::Normal | PaintMode::Exiting => true,
        PaintMode::InputPriority {
            allow_native_commit,
        } => allow_native_commit,
    };
    app.image_view.suspended = exiting;
    if exiting {
        app.image_view.close();
    }
    let (width, height) = crossterm::terminal::size()?;
    let area = Rect::new(0, 0, width.max(1), height.max(1));
    if canvas.backend().area != area {
        canvas.backend_mut().resize(area.width, area.height);
        canvas.resize(area)?;
    }
    let alternate = !exiting && app.needs_alternate();
    app.native_render = !alternate;
    app.conversation.set_terminal_rows(area.height);
    // Input box and panel layout run once per frame: native batches and the full-frame draw
    // share the same geometry and the same active image attachments.
    let active_images = (!alternate && !app.resources.images.is_empty())
        .then(|| app.resources.active_images(&app.input_text()));
    let layout = (!alternate).then(|| {
        let image_count = active_images.as_ref().map_or(0, Vec::len);
        app.main_layout(area, image_count)
    });
    let images: Option<&[Image]> =
        (!alternate).then(|| active_images.as_deref().unwrap_or_default());
    let mut native_prepared = false;
    if !alternate && allow_native_commit {
        let conversation_height = layout.as_ref().expect("native layout").conversation.height;
        native_prepared = area.width > 0 && conversation_height > 0;
        let exit_wait_deadline = Instant::now() + EXIT_RENDER_WAIT_LIMIT;
        if native_prepared {
            loop {
                let Some(batch) =
                    app.conversation
                        .next_native_batch(area.width, conversation_height, exiting)
                else {
                    if should_wait_pending_exit(
                        exiting,
                        native_prepared,
                        app.conversation.render_pending(),
                        exit_wait_deadline,
                        Instant::now(),
                    ) {
                        thread::park_timeout(Duration::from_millis(1));
                        continue;
                    }
                    // Later batches may still appear while layout is pending, so the cursor
                    // must not be shown between batches.
                    if !app.conversation.render_pending() {
                        *rebuilding_history = false;
                    }
                    break;
                };
                app.conversation.preview_native_batch(&batch);
                let rendered = draw_frame(
                    app,
                    canvas,
                    surface,
                    context,
                    layout.as_ref(),
                    images,
                    true,
                    false,
                    exiting,
                )?;
                let buffer = if exiting {
                    app.normal_snapshot.as_ref().expect("normal frame").clone()
                } else {
                    rendered.expect("rendered frame")
                };
                // History rebuilding spans multiple frames; the input cursor returns only
                // after every batch is committed.
                let cursor = (canvas.backend().cursor_visible() && !*rebuilding_history)
                    .then(|| canvas.backend().cursor_position());
                surface.paint_images(
                    buffer,
                    cursor,
                    false,
                    &batch.rows,
                    &app.image_view.graphics,
                )?;
                app.conversation.acknowledge_native_batch(batch);
                if !exiting {
                    return Ok(true);
                }
            }
        }
    }
    let rendered = draw_frame(
        app,
        canvas,
        surface,
        context,
        layout.as_ref(),
        images,
        native_prepared,
        input_priority && !native_prepared,
        exiting,
    )?;
    let cursor = (canvas.backend().cursor_visible() && (alternate || !*rebuilding_history))
        .then(|| canvas.backend().cursor_position());
    let buffer = if exiting {
        app.normal_snapshot.as_ref().expect("normal frame").clone()
    } else {
        rendered.expect("rendered frame")
    };
    surface.paint_images(buffer, cursor, alternate, &[], &app.image_view.graphics)?;
    Ok(false)
}

/// Draws one frame: the exit path writes a full-frame snapshot, other paths hand ownership of
/// the rendered buffer directly to `Surface` via `mem::replace` using a recycled spare buffer.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_frame(
    app: &mut App,
    canvas: &mut ratatui::Terminal<CaptureBackend>,
    surface: &mut surface::Surface<impl io::Write>,
    context: &StatusContext,
    layout: Option<&MainLayout>,
    images: Option<&[Image]>,
    native_prepared: bool,
    reuse_cached_transcript: bool,
    exiting: bool,
) -> Result<Option<std::sync::Arc<Buffer>>> {
    let mut rendered = None;
    let mut spare = (!exiting).then(|| surface.take_spare_buffer(canvas.backend().area));
    canvas.draw(|frame| {
        app.draw_with_layout(
            frame,
            context,
            layout,
            images,
            native_prepared,
            reuse_cached_transcript,
            exiting,
        );
        if !exiting && let Some(mut empty) = spare.take() {
            if empty.area != frame.area() {
                empty.resize(frame.area());
            }
            let buffer = std::mem::replace(frame.buffer_mut(), empty);
            rendered = Some(std::sync::Arc::new(buffer));
        }
    })?;
    Ok(rendered)
}

#[cfg(test)]
mod exit_wait_tests {
    use super::*;

    #[test]
    fn exit_wait_skips_zero_height_native_and_bounds_pending_wait() {
        let now = Instant::now();
        let future = now + Duration::from_secs(1);
        let past = now - Duration::from_millis(1);
        assert!(should_wait_pending_exit(true, true, true, future, now));
        assert!(!should_wait_pending_exit(true, false, true, future, now));
        assert!(!should_wait_pending_exit(true, true, false, future, now));
        assert!(!should_wait_pending_exit(false, true, true, future, now));
        assert!(!should_wait_pending_exit(true, true, true, past, now));
    }

    #[test]
    fn poll_timeout_wakes_immediately_for_input_or_saturated_channel() {
        let mut app = App::new(Err(anyhow::anyhow!("fixture"))).unwrap();
        let mut clock = frame_clock::FrameClock::new(60);
        let now = Instant::now();
        clock.started(now);

        // Stream/content-only updates wait for the frame clock deadline.
        let content_wait = next_poll_timeout(&app, false, true, &clock, now);
        assert!(content_wait > Duration::ZERO);

        // User input bypasses FrameClock immediately.
        assert_eq!(
            next_poll_timeout(&app, true, true, &clock, now),
            Duration::ZERO
        );

        // Saturated worker channel wakes immediately to keep draining into StreamBuffer without
        // blocking the LLM worker.
        app.receive_saturated = true;
        assert_eq!(
            next_poll_timeout(&app, false, true, &clock, now),
            Duration::ZERO
        );
        app.receive_saturated = false;

        // Buffered stream text wakes at the scheduled reveal time instead of sleeping for the
        // idle 50 ms poll interval.
        app.stream.push_at(
            pp_core::events::AgentEvent::AssistantDelta {
                text: "smooth".into(),
                refusal: false,
            },
            now,
        );
        let ready_clock = frame_clock::FrameClock::new(60);
        assert_eq!(
            next_poll_timeout(&app, false, false, &ready_clock, now),
            Duration::ZERO
        );
        assert!(app.advance_stream(now, &ready_clock));
        let sub_frame_wait = next_poll_timeout(&app, false, false, &ready_clock, now);
        assert!(
            sub_frame_wait > Duration::ZERO && sub_frame_wait < Duration::from_millis(50),
            "expected bounded sub-frame wake wait, got {sub_frame_wait:?}"
        );
    }
}
