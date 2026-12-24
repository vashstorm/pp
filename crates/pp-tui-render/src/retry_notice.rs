//! Shared notice box for automatic request retries.
use crate::transcript_style;
use pp_core::events::RequestRetryReason;
use pp_core::text::display_text;
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Block, Paragraph, Wrap},
};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct RetryNotice {
    backoff: Option<Backoff>,
    show_cancel_hint: bool,
}

struct Backoff {
    reason: RequestRetryReason,
    detail: Option<String>,
    /// Sequence number of the attempt that just failed (starting at 1).
    attempt: u32,
    deadline: Instant,
    /// Remaining seconds rounded up, so the display stays stable within one second.
    shown_seconds: u64,
}

impl Backoff {
    fn new(
        reason: RequestRetryReason,
        detail: Option<String>,
        attempt: u32,
        wait: Duration,
        now: Instant,
    ) -> Self {
        let mut notice = Self {
            reason,
            detail,
            attempt,
            deadline: now + wait,
            shown_seconds: 0,
        };
        notice.shown_seconds = notice.remaining_seconds(now);
        notice
    }

    fn remaining_seconds(&self, now: Instant) -> u64 {
        let remaining = self.deadline.saturating_duration_since(now);
        remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)
    }

    fn line(&self, show_cancel_hint: bool) -> Line<'static> {
        let mut spans = vec![Span::styled(
            if self.shown_seconds == 0 {
                format!(
                    " attempt {} failed: {}; retrying now…",
                    self.attempt, self.reason
                )
            } else {
                format!(
                    " attempt {} failed: {}; retrying in {}s",
                    self.attempt, self.reason, self.shown_seconds
                )
            },
            Style::default().fg(transcript_style::text()),
        )];
        if show_cancel_hint {
            spans.push(Span::styled(
                " · ",
                Style::default().fg(transcript_style::muted()),
            ));
            spans.push(crate::key_hint::key("Esc").into_owned());
            spans.push(Span::styled(
                " cancels",
                Style::default().fg(transcript_style::muted()),
            ));
        }
        Line::from(spans)
    }

    fn body(&self, show_cancel_hint: bool) -> Paragraph<'_> {
        let detail_style = Style::default().fg(transcript_style::muted());
        let mut lines = vec![self.line(show_cancel_hint)];
        if let Some(detail) = &self.detail {
            lines.push(Line::styled(
                format!(" {}", display_text(detail)),
                detail_style,
            ));
        }
        Paragraph::new(lines).wrap(Wrap { trim: false })
    }
}

trait SpanOwned {
    fn into_owned(self) -> Span<'static>;
}

impl SpanOwned for Span<'_> {
    fn into_owned(self) -> Span<'static> {
        Span::styled(self.content.into_owned(), self.style)
    }
}

const MAX_NOTICE_HEIGHT: u16 = 6;

impl RetryNotice {
    pub fn new(show_cancel_hint: bool) -> Self {
        Self {
            backoff: None,
            show_cancel_hint,
        }
    }

    pub fn start(
        &mut self,
        reason: RequestRetryReason,
        detail: Option<String>,
        attempt: u32,
        wait: Duration,
        now: Instant,
    ) {
        self.backoff = (!wait.is_zero()).then(|| Backoff::new(reason, detail, attempt, wait, now));
    }

    pub fn clear(&mut self) {
        self.backoff = None;
    }

    pub fn is_active(&self) -> bool {
        self.backoff.is_some()
    }

    /// Advances the countdown; stays visible at `0s` as "retrying now…" until cleared by the
    /// next model event so there is no blank flicker.
    pub fn tick(&mut self, now: Instant) -> bool {
        let Some(notice) = &mut self.backoff else {
            return false;
        };
        let seconds = notice.remaining_seconds(now);
        let changed = notice.shown_seconds != seconds;
        notice.shown_seconds = seconds;
        changed
    }

    pub fn height(&self, width: u16) -> u16 {
        if width < 4 {
            return 0;
        }
        self.backoff.as_ref().map_or(0, |notice| {
            u16::try_from(notice.body(self.show_cancel_hint).line_count(width - 2) + 2)
                .unwrap_or(MAX_NOTICE_HEIGHT)
                .min(MAX_NOTICE_HEIGHT)
        })
    }

    /// Fixed notice box: separate from the conversation area and never scrolled out of the
    /// viewport.
    pub fn draw(&self, frame: &mut Frame, area: Rect) {
        let Some(notice) = &self.backoff else {
            return;
        };
        if area.width < 4 || area.height == 0 {
            return;
        }
        let accent = Style::default().fg(transcript_style::accent());
        let border_type = if crate::theme::current_icons() == pp_config::config::IconMode::Ascii {
            ratatui::widgets::BorderType::Plain
        } else {
            ratatui::widgets::BorderType::Rounded
        };
        let block = Block::bordered()
            .border_type(border_type)
            .border_style(accent)
            .title(Line::styled(" Retrying ", accent));
        frame.render_widget(notice.body(self.show_cancel_hint).block(block), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_countdown_uses_stable_whole_seconds_at_boundaries() {
        let now = Instant::now();
        let notice = Backoff::new(
            RequestRetryReason::Timeout,
            None,
            1,
            Duration::from_secs(2),
            now,
        );
        assert!(notice.line(true).to_string().contains("retrying in 2s"));
        for (elapsed, seconds) in [
            (Duration::ZERO, 2),
            (Duration::from_millis(100), 2),
            (Duration::from_secs(1) - Duration::from_nanos(1), 2),
            (Duration::from_secs(1), 1),
            (Duration::from_secs(2) - Duration::from_nanos(1), 1),
            (Duration::from_secs(2), 0),
            (Duration::from_secs(3), 0),
        ] {
            assert_eq!(notice.remaining_seconds(now + elapsed), seconds);
        }
    }
}
