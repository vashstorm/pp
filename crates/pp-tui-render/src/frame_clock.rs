//! Every normal frame shares a frame deadline; input handling never waits for drawing.
use pp_config::config::TuiSettings;
use std::time::{Duration, Instant};

/// Stream frame ceiling while the user is actively typing so stdout stays clear for instant keystroke echo.
const TYPING_STREAM_INTERVAL: Duration = Duration::from_millis(40);
/// Upper bound on adaptive backpressure backoff so streaming still progresses smoothly on slow terminals.
const MAX_BACKPRESSURE_INTERVAL: Duration = Duration::from_millis(100);

pub struct FrameClock {
    interval: Duration,
    pub(crate) reveal_frames: usize,
    next: Option<Instant>,
}
impl FrameClock {
    pub fn new(fps: u16) -> Self {
        let fps = fps.clamp(TuiSettings::MIN_FPS, TuiSettings::MAX_FPS);
        Self {
            interval: Duration::from_secs_f64(1.0 / f64::from(fps)),
            // With the first frame visible immediately, the last is less than 0.1 s away.
            reveal_frames: usize::from(fps).div_ceil(10),
            next: None,
        }
    }
    pub fn interval(&self) -> Duration {
        self.interval
    }
    pub fn ready(&self, now: Instant) -> bool {
        self.next.is_none_or(|next| now >= next)
    }
    pub fn started(&mut self, now: Instant) {
        self.next = Some(now + self.interval);
    }
    /// Schedule the next stream/background frame after a completed paint: honors `max_fps` when
    /// idle on a fast terminal, yields while the user is actively typing, and backs off if the
    /// terminal write itself was slow.
    pub fn complete(&mut self, now: Instant, paint_duration: Duration, typing_active: bool) {
        // Count paint time toward the frame period, without accumulating missed deadlines.
        let mut delay = self.interval.saturating_sub(paint_duration);
        if typing_active {
            delay = delay.max(TYPING_STREAM_INTERVAL);
        }
        let backpressure = paint_duration
            .saturating_mul(2)
            .min(MAX_BACKPRESSURE_INTERVAL);
        delay = delay.max(backpressure);
        self.next = Some(now + delay);
    }
    pub fn remaining(&self, now: Instant) -> Duration {
        self.next
            .map_or(Duration::ZERO, |next| next.saturating_duration_since(now))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frame_clock_caps_all_dirty_sources_without_catchup() {
        for fps in [60, 90, 120] {
            let mut clock = FrameClock::new(fps);
            let mut now = Instant::now();
            assert!(clock.ready(now));
            for _ in 0..20 {
                clock.started(now);
                for _source in ["input", "stream", "notification", "history"] {
                    assert!(!clock.ready(now + clock.interval - Duration::from_nanos(1)));
                }
                now += clock.interval;
                assert!(clock.ready(now));
            }
            now += Duration::from_secs(1);
            clock.started(now);
            assert!(!clock.ready(now));
            assert_eq!(clock.remaining(now), clock.interval);
        }
    }

    #[test]
    fn frame_clock_complete_adapts_to_typing_and_paint_backpressure() {
        let mut clock = FrameClock::new(60);
        let now = Instant::now();

        // Fast paint while idle stays at configured max_fps.
        clock.complete(now, Duration::from_millis(1), false);
        assert_eq!(
            clock.remaining(now) + Duration::from_millis(1),
            clock.interval
        );

        // Active typing yields stream cadence to keep input echo unobstructed.
        clock.complete(now, Duration::from_millis(1), true);
        assert_eq!(clock.remaining(now), TYPING_STREAM_INTERVAL);

        // Slow terminal write backs off proportionally, capped at MAX_BACKPRESSURE_INTERVAL.
        clock.complete(now, Duration::from_millis(30), false);
        assert_eq!(clock.remaining(now), Duration::from_millis(60));
        clock.complete(now, Duration::from_millis(80), true);
        assert_eq!(clock.remaining(now), MAX_BACKPRESSURE_INTERVAL);

        // The fastest supported clock still reserves time for input and slow terminals.
        let mut fast_clock = FrameClock::new(120);
        fast_clock.complete(now, Duration::from_millis(1), true);
        assert_eq!(fast_clock.remaining(now), TYPING_STREAM_INTERVAL);
        fast_clock.complete(now, Duration::from_millis(1), false);
        assert_eq!(
            fast_clock.remaining(now) + Duration::from_millis(1),
            Duration::from_nanos(8_333_333)
        );
    }
}
