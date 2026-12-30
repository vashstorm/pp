//! Coalesce adjacent deltas and pace visible text smoothly across frames using a
//! dual-watermark reservoir, cruise deadband, fixed-cadence frame grid, and per-frame
//! step slew-rate limiting.
use crate::frame_clock::FrameClock;
use pp_core::events::AgentEvent;
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

/// Hard memory cap for buffered text (bytes) to keep memory bounded on runaway streams.
const LIMIT: usize = 64 * 1024;
/// Idle gap beyond which pacing resets as a fresh burst.
const IDLE_RESET_SECS: f64 = 0.6;
/// Target backlog reservoir (seconds) held to absorb upstream SSE jitter.
const TARGET_RESERVOIR_SECS: f64 = 1.0;
/// Below this runway (seconds), gently decelerate to preserve the reservoir.
const LOW_WATERMARK_SECS: f64 = 0.65;
/// Above this runway (seconds), gently accelerate to keep latency bounded.
const HIGH_WATERMARK_SECS: f64 = 1.35;
/// Above this runway (seconds), enter flood protection with a faster (still ramped) climb.
const FLOOD_WATERMARK_SECS: f64 = 2.4;
/// Time constants (seconds) for exponential rate adjustments outside the cruise deadband.
const DECEL_TAU_SECS: f64 = 0.55;
const ACCEL_TAU_SECS: f64 = 0.35;
const FLOOD_TAU_SECS: f64 = 0.16;
const DRAIN_TAU_SECS: f64 = 0.14;
/// Steady reveal speed bounds (graphemes per second).
const MIN_DISPLAY_RATE: f64 = 18.0;
const STARTUP_RATE: f64 = 24.0;
const MAX_DISPLAY_RATE: f64 = 24_000.0;
/// Soft-drain parameters when a structural event (e.g. Finished / ToolStarted) is queued.
const DRAIN_TARGET_SECS: f64 = 0.45;
const DRAIN_MIN_RATE: f64 = 60.0;
const MAX_DRAIN_SECS: f64 = 1.2;
/// Small timing tolerance so `FrameClock` wakeups never miss a frame edge by microseconds.
const FRAME_TOLERANCE: Duration = Duration::from_micros(500);
/// Maximum catch-up multiplier (in nominal frame slots) when the terminal itself stalls.
const MAX_STALL_SLOTS: f64 = 2.5;
/// Maximum leading whitespace graphemes coalesced onto the next visible grapheme so
/// indentation and blank lines never create empty-looking stall frames.
const MAX_WHITESPACE_COALESCE: usize = 32;
/// Maximum backward scan (bytes) when locating a guaranteed grapheme boundary at a push seam.
const SEAM_SCAN_LIMIT: usize = 128;
/// Floating-point slack to avoid leaving 1 grapheme behind due to rounding.
const EPS: f64 = 1e-6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamKind {
    Thinking,
    ReasoningSummary,
    Assistant { refusal: bool },
    ToolArguments,
}

impl StreamKind {
    fn of(event: &AgentEvent) -> Option<Self> {
        match event {
            AgentEvent::ThinkingDelta { .. } => Some(Self::Thinking),
            AgentEvent::ReasoningSummaryDelta { .. } => Some(Self::ReasoningSummary),
            AgentEvent::AssistantDelta { refusal, .. } => {
                Some(Self::Assistant { refusal: *refusal })
            }
            AgentEvent::ToolArgumentsDelta { .. } => Some(Self::ToolArguments),
            _ => None,
        }
    }

    fn is_paced(self) -> bool {
        !matches!(self, Self::ToolArguments)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PacingMode {
    /// Normal streaming: maintain the ~1s reservoir inside the cruise deadband.
    #[default]
    Cruise,
    /// Soft-drain: a structural boundary is waiting; smoothly accelerate to empty the buffer.
    Draining { started_at: Instant },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WatermarkZone {
    Low,
    Cruise,
    CatchUp,
    Flood,
    Draining,
}

struct StepPlan {
    frame_budget: usize,
    next_carry: f64,
    next_rate: f64,
    wait: Duration,
}

#[derive(Default)]
pub struct StreamBuffer {
    pending: Option<AgentEvent>,
    /// Byte offset of the unrevealed suffix inside `pending`'s text buffer.
    offset: usize,
    /// Cached grapheme count of `pending[offset..]` for O(1) backlog queries (paced kinds only).
    pending_graphemes: usize,
    last_kind: Option<StreamKind>,
    /// Timestamp of the last frame that revealed text; preserved across natural drains
    /// so back-to-back streaming chunks maintain an unbroken rhythm.
    last_frame: Option<Instant>,
    /// Fractional grapheme accumulator (`0.0..1.0`) for Bresenham frame-grid pacing.
    carry: f64,
    /// Current reveal speed in graphemes per second.
    display_rate: f64,
    /// Planned (pre-whitespace-expansion) grapheme budget emitted on the previous reveal frame.
    last_frame_budget: usize,
    /// Configured FPS of the previous reveal frame so FPS switches rescale slew bounds cleanly.
    last_fps: u16,
    mode: PacingMode,
}

impl StreamBuffer {
    pub fn is_empty(&self) -> bool {
        self.pending_slice().is_none_or(str::is_empty)
    }

    pub fn is_full(&self) -> bool {
        self.pending_slice().is_some_and(|text| text.len() >= LIMIT)
    }

    pub fn has_paced_pending(&self) -> bool {
        !self.is_empty()
            && self
                .pending
                .as_ref()
                .and_then(StreamKind::of)
                .is_some_and(StreamKind::is_paced)
    }

    pub fn is_draining(&self) -> bool {
        matches!(self.mode, PacingMode::Draining { .. })
    }

    pub fn pending_graphemes(&self) -> usize {
        self.pending_graphemes
    }

    /// Whether pushing `event` would replace a non-empty paced buffer of a different stream kind.
    pub fn would_switch_stream(&self, event: &AgentEvent) -> bool {
        self.has_paced_pending() && !events_compatible(self.pending.as_ref(), event)
    }

    /// Switch a non-empty paced buffer into soft-drain mode so it empties smoothly before a
    /// queued structural event is delivered.
    pub fn begin_drain(&mut self, now: Instant) {
        if self.has_paced_pending() && !self.is_draining() {
            self.mode = PacingMode::Draining { started_at: now };
        }
    }

    /// Drain all buffered text immediately and reset pacing state (used for cancellation,
    /// urgent interactive dialogs, errors, and exit).
    pub fn take(&mut self) -> Option<AgentEvent> {
        let event = self.take_remaining_event();
        self.reset_pacing();
        event
    }

    /// Time until the next grapheme should be revealed, or `None` when nothing is buffered.
    pub fn next_reveal_delay(&self, now: Instant, clock: &FrameClock) -> Option<Duration> {
        let event = self.pending.as_ref()?;
        let kind = StreamKind::of(event)?;
        let remaining = self.pending_slice()?;
        if remaining.is_empty() {
            return None;
        }
        if !kind.is_paced() {
            return Some(Duration::ZERO);
        }
        if self.pending_graphemes == 0 {
            return None;
        }
        let plan = self.plan_step(now, clock, self.pending_graphemes);
        if plan.frame_budget > 0 {
            Some(Duration::ZERO)
        } else {
            Some(plan.wait)
        }
    }

    /// Reveal the next smoothly paced slice of buffered text aligned to `clock.fps()`, or `None`
    /// when waiting for the next scheduled frame slot.
    pub fn take_frame(&mut self, now: Instant, clock: &FrameClock) -> Option<AgentEvent> {
        let kind = self.pending.as_ref().and_then(StreamKind::of)?;
        if !kind.is_paced() {
            return self.take();
        }
        let remaining_len = self.pending_slice()?.len();
        if remaining_len == 0 || self.pending_graphemes == 0 {
            self.pending = None;
            self.offset = 0;
            self.pending_graphemes = 0;
            return None;
        }

        let pending = self.pending_graphemes;
        let plan = self.plan_step(now, clock, pending);
        if plan.frame_budget == 0 {
            return None;
        }

        let remaining = self.pending_slice().expect("pending slice exists");
        let actual_budget = if plan.frame_budget >= pending {
            pending
        } else {
            expand_leading_whitespace(remaining, plan.frame_budget).min(pending)
        };

        if actual_budget >= pending {
            let event = self.take_remaining_event();
            self.finish_natural_drain(now, plan.next_rate, plan.frame_budget, clock.fps());
            return event;
        }

        let split = grapheme_byte_end(remaining, actual_budget)?;
        let chunk = remaining[..split].to_owned();
        self.offset += split;
        self.pending_graphemes = pending.saturating_sub(actual_budget);
        self.last_frame = Some(now);
        self.carry = plan.next_carry;
        self.display_rate = plan.next_rate;
        self.last_frame_budget = plan.frame_budget;
        self.last_fps = clock.fps();

        Some(match self.pending.as_ref().expect("pending event exists") {
            AgentEvent::ThinkingDelta { .. } => AgentEvent::ThinkingDelta { text: chunk },
            AgentEvent::ReasoningSummaryDelta { .. } => {
                AgentEvent::ReasoningSummaryDelta { text: chunk }
            }
            AgentEvent::AssistantDelta { refusal, .. } => AgentEvent::AssistantDelta {
                text: chunk,
                refusal: *refusal,
            },
            _ => unreachable!(),
        })
    }

    pub fn push(&mut self, event: AgentEvent) -> Option<AgentEvent> {
        self.push_at(event, Instant::now())
    }

    pub fn push_at(&mut self, event: AgentEvent, _now: Instant) -> Option<AgentEvent> {
        let incoming_kind = StreamKind::of(&event);
        if events_compatible(self.pending.as_ref(), &event) {
            let paced = incoming_kind.is_some_and(StreamKind::is_paced);
            let pending = self
                .pending
                .as_mut()
                .expect("there is already text of the same kind");
            let offset = self.offset;
            let (full, added_delta) = match (pending, event) {
                (AgentEvent::ThinkingDelta { text: a }, AgentEvent::ThinkingDelta { text: b })
                | (
                    AgentEvent::ReasoningSummaryDelta { text: a },
                    AgentEvent::ReasoningSummaryDelta { text: b },
                )
                | (
                    AgentEvent::AssistantDelta { text: a, .. },
                    AgentEvent::AssistantDelta { text: b, .. },
                )
                | (
                    AgentEvent::ToolArgumentsDelta { text: a, .. },
                    AgentEvent::ToolArgumentsDelta { text: b, .. },
                ) => {
                    if offset >= 1024 && offset * 2 >= a.len() {
                        a.drain(..offset);
                        self.offset = 0;
                    }
                    let delta = if paced {
                        push_and_count_delta(a, self.offset, &b)
                    } else {
                        a.push_str(&b);
                        0
                    };
                    (a.len() - self.offset >= LIMIT, delta)
                }
                _ => unreachable!(),
            };
            if paced {
                self.pending_graphemes = self.pending_graphemes.saturating_add_signed(added_delta);
            }
            if full {
                return self.take();
            }
            return None;
        }

        if self.pending.is_none() {
            if self.last_kind != incoming_kind {
                self.reset_pacing();
                self.last_kind = incoming_kind;
            }
            if event_text(&event).is_some_and(|text| text.len() >= LIMIT) {
                self.reset_pacing();
                return Some(event);
            }
            self.pending_graphemes = if incoming_kind.is_some_and(StreamKind::is_paced) {
                event_text(&event).map_or(0, grapheme_count)
            } else {
                0
            };
            self.offset = 0;
            self.pending = Some(event);
            return None;
        }

        let previous = self.take();
        self.last_kind = incoming_kind;
        self.pending_graphemes = if incoming_kind.is_some_and(StreamKind::is_paced)
            && !event_text(&event).is_some_and(|text| text.len() >= LIMIT)
        {
            event_text(&event).map_or(0, grapheme_count)
        } else {
            0
        };
        self.offset = 0;
        self.pending = Some(event);
        previous
    }

    fn pending_slice(&self) -> Option<&str> {
        let text = event_text(self.pending.as_ref()?)?;
        text.get(self.offset..)
    }

    fn take_remaining_event(&mut self) -> Option<AgentEvent> {
        let mut event = self.pending.take()?;
        let offset = std::mem::take(&mut self.offset);
        self.pending_graphemes = 0;
        if offset > 0 {
            let text = event_text_mut(&mut event)?;
            if offset >= text.len() {
                return None;
            }
            text.drain(..offset);
        }
        Some(event)
    }

    fn reset_pacing(&mut self) {
        self.last_kind = None;
        self.last_frame = None;
        self.carry = 0.0;
        self.display_rate = 0.0;
        self.last_frame_budget = 0;
        self.last_fps = 0;
        self.mode = PacingMode::Cruise;
    }

    fn finish_natural_drain(&mut self, now: Instant, rate: f64, budget: usize, fps: u16) {
        if self.is_draining() {
            // Completing a soft-drain ends this segment cleanly so the next segment starts fresh.
            self.reset_pacing();
            return;
        }
        self.last_frame = Some(now);
        self.carry = 0.0;
        self.display_rate = rate;
        self.last_frame_budget = budget;
        self.last_fps = fps;
    }

    fn plan_step(&self, now: Instant, clock: &FrameClock, pending: usize) -> StepPlan {
        let fps = f64::from(clock.fps());
        let interval = clock.interval();
        let interval_secs = interval.as_secs_f64();

        let elapsed = self
            .last_frame
            .map(|last| now.saturating_duration_since(last));
        let fresh = elapsed.is_none_or(|dt| dt.as_secs_f64() >= IDLE_RESET_SECS)
            || self.display_rate <= 0.0;

        if fresh {
            // Zero first-character latency on a fresh burst; start at a gentle rate so the
            // ~1s reservoir builds naturally unless a large burst is already buffered.
            let initial_rate = match self.mode {
                PacingMode::Draining { .. } => {
                    (pending as f64 / DRAIN_TARGET_SECS).clamp(DRAIN_MIN_RATE, fps)
                }
                PacingMode::Cruise => {
                    (pending as f64 / TARGET_RESERVOIR_SECS).clamp(STARTUP_RATE, fps)
                }
            };
            return StepPlan {
                frame_budget: 1,
                next_carry: 0.0,
                next_rate: initial_rate,
                wait: Duration::ZERO,
            };
        }

        // Safety valve: if soft-drain has exceeded its maximum wall-clock ceiling (e.g. a
        // severely stalled terminal), finish remaining text cleanly on this frame.
        if let PacingMode::Draining { started_at } = self.mode
            && now.saturating_duration_since(started_at).as_secs_f64() >= MAX_DRAIN_SECS
        {
            return StepPlan {
                frame_budget: pending,
                next_carry: 0.0,
                next_rate: self.display_rate,
                wait: Duration::ZERO,
            };
        }

        let elapsed = elapsed.expect("non-fresh pacing has last_frame");
        let (probe_rate, _) = self.compute_next_rate(now, pending, interval_secs);
        let per_frame = (probe_rate * interval_secs).max(EPS);
        let max_ticks = (IDLE_RESET_SECS * fps).ceil().max(1.0) as u32;
        let ticks_needed = if self.carry + per_frame >= 1.0 - EPS {
            1
        } else {
            ((1.0 - self.carry - EPS) / per_frame)
                .ceil()
                .clamp(1.0, f64::from(max_ticks)) as u32
        };

        let ready_delay = interval.saturating_mul(ticks_needed);
        if elapsed + FRAME_TOLERANCE < ready_delay {
            let remaining = ready_delay
                .saturating_sub(elapsed)
                .max(Duration::from_millis(1));
            return StepPlan {
                frame_budget: 0,
                next_carry: self.carry,
                next_rate: self.display_rate,
                wait: remaining,
            };
        }

        // Nominal fixed-cadence stepping: absorb normal OS sleep jitter as exactly `ticks_needed`
        // frames, and only scale up modestly when the terminal genuinely stalled across multiple
        // frame periods (e.g. slow terminal backpressure or typing yield).
        let elapsed_secs = elapsed.as_secs_f64();
        let ready_secs = ready_delay.as_secs_f64();
        let frame_ticks = if ticks_needed == 1 && elapsed_secs > ready_secs + interval_secs * 0.8 {
            (elapsed_secs / interval_secs).clamp(1.0, MAX_STALL_SLOTS)
        } else {
            f64::from(ticks_needed)
        };
        let step_secs = frame_ticks * interval_secs;

        let (next_rate, zone) = self.compute_next_rate(now, pending, step_secs);
        let credit = self.carry + next_rate * step_secs;
        let raw_budget = ((credit + EPS).floor() as usize).max(1);

        let clamped_budget = self.clamp_step_budget(raw_budget, zone, clock.fps(), frame_ticks);
        let frame_budget = clamped_budget.min(pending);
        let next_carry = if clamped_budget != raw_budget {
            // Avoid integral windup when the slew-rate limiter caps this frame's jump.
            0.0
        } else {
            (credit - raw_budget as f64).clamp(0.0, 1.0 - EPS)
        };

        StepPlan {
            frame_budget,
            next_carry,
            next_rate,
            wait: Duration::ZERO,
        }
    }

    fn compute_next_rate(
        &self,
        now: Instant,
        pending: usize,
        step_secs: f64,
    ) -> (f64, WatermarkZone) {
        let current = self.display_rate.max(MIN_DISPLAY_RATE);
        if let PacingMode::Draining { started_at } = self.mode {
            let drain_elapsed = now.saturating_duration_since(started_at).as_secs_f64();
            let remaining_window = (DRAIN_TARGET_SECS - drain_elapsed).max(0.08);
            let target = (pending as f64 / remaining_window)
                .max(DRAIN_MIN_RATE)
                .max(current)
                .min(MAX_DISPLAY_RATE);
            let next = exp_approach(current, target, step_secs, DRAIN_TAU_SECS);
            return (
                next.clamp(MIN_DISPLAY_RATE, MAX_DISPLAY_RATE),
                WatermarkZone::Draining,
            );
        }

        let runway_secs = pending as f64 / current;
        if (LOW_WATERMARK_SECS..=HIGH_WATERMARK_SECS).contains(&runway_secs) {
            // Inside the cruise deadband: lock reveal velocity completely for metronome smoothness.
            return (current, WatermarkZone::Cruise);
        }

        if runway_secs < LOW_WATERMARK_SECS {
            let target = (pending as f64 / TARGET_RESERVOIR_SECS).max(MIN_DISPLAY_RATE);
            let next = exp_approach(current, target, step_secs, DECEL_TAU_SECS);
            return (
                next.clamp(MIN_DISPLAY_RATE, MAX_DISPLAY_RATE),
                WatermarkZone::Low,
            );
        }

        let target = (pending as f64 / TARGET_RESERVOIR_SECS).clamp(current, MAX_DISPLAY_RATE);
        if runway_secs <= FLOOD_WATERMARK_SECS {
            let next = exp_approach(current, target, step_secs, ACCEL_TAU_SECS);
            (
                next.clamp(MIN_DISPLAY_RATE, MAX_DISPLAY_RATE),
                WatermarkZone::CatchUp,
            )
        } else {
            let next = exp_approach(current, target, step_secs, FLOOD_TAU_SECS);
            (
                next.clamp(MIN_DISPLAY_RATE, MAX_DISPLAY_RATE),
                WatermarkZone::Flood,
            )
        }
    }

    fn clamp_step_budget(
        &self,
        raw_budget: usize,
        zone: WatermarkZone,
        fps: u16,
        frame_ticks: f64,
    ) -> usize {
        if self.last_frame_budget == 0 {
            return raw_budget;
        }
        // Rescale previous frame budget when the user switches `tui.max_fps` mid-stream so the
        // physical reveal velocity remains seamless across refresh-rate changes.
        let baseline = if self.last_fps > 0 && self.last_fps != fps {
            ((self.last_frame_budget as f64 * f64::from(self.last_fps) / f64::from(fps)).round()
                as usize)
                .max(1)
        } else {
            self.last_frame_budget
        };

        let max_up = if frame_ticks > 1.5 {
            ((baseline as f64 * frame_ticks).ceil() as usize).max(baseline + 1)
        } else {
            let step = match zone {
                WatermarkZone::Flood | WatermarkZone::Draining => (baseline / 4).max(1),
                WatermarkZone::Low | WatermarkZone::Cruise | WatermarkZone::CatchUp => {
                    (baseline / 5).max(1)
                }
            };
            baseline.saturating_add(step)
        };
        let max_down = baseline.saturating_sub((baseline / 5).max(1)).max(1);
        raw_budget.clamp(max_down, max_up)
    }
}

fn exp_approach(current: f64, target: f64, dt: f64, tau: f64) -> f64 {
    if dt <= 0.0 || tau <= 0.0 {
        return current;
    }
    let alpha = 1.0 - (-dt / tau).exp();
    current + (target - current) * alpha
}

fn events_compatible(existing: Option<&AgentEvent>, incoming: &AgentEvent) -> bool {
    matches!(
        (existing, incoming),
        (
            Some(AgentEvent::ThinkingDelta { .. }),
            AgentEvent::ThinkingDelta { .. }
        ) | (
            Some(AgentEvent::ReasoningSummaryDelta { .. }),
            AgentEvent::ReasoningSummaryDelta { .. }
        )
    ) || matches!(
        (existing, incoming),
        (
            Some(AgentEvent::AssistantDelta { refusal: a, .. }),
            AgentEvent::AssistantDelta { refusal: b, .. }
        ) if a == b
    ) || matches!(
        (existing, incoming),
        (
            Some(AgentEvent::ToolArgumentsDelta { tool: ta, index: ia, .. }),
            AgentEvent::ToolArgumentsDelta { tool: tb, index: ib, .. }
        ) if ia == ib && ta == tb
    )
}

fn is_plain_ascii(text: &str) -> bool {
    text.is_ascii() && !text.as_bytes().contains(&b'\r')
}

fn grapheme_count(text: &str) -> usize {
    if is_plain_ascii(text) {
        text.len()
    } else {
        text.graphemes(true).count()
    }
}

/// Append `chunk` to `buf` and return the exact signed change in grapheme count for `buf[offset..]`
/// without rescanning the entire buffered prefix.
fn push_and_count_delta(buf: &mut String, offset: usize, chunk: &str) -> isize {
    if chunk.is_empty() {
        return 0;
    }
    let existing = &buf[offset..];
    if is_plain_ascii(chunk) && !(existing.ends_with('\r') && chunk.starts_with('\n')) {
        buf.push_str(chunk);
        return chunk.len() as isize;
    }
    let seam_rel = find_seam_boundary(existing);
    let seam_abs = offset + seam_rel;
    let before = grapheme_count(&buf[seam_abs..]);
    buf.push_str(chunk);
    let after = grapheme_count(&buf[seam_abs..]);
    after as isize - before as isize
}

/// Locate a byte index in `text` guaranteed to start a fresh UAX #29 grapheme cluster so
/// re-counting from that seam across an append produces the exact delta.
fn find_seam_boundary(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let floor = text.len().saturating_sub(SEAM_SCAN_LIMIT);
    for (idx, ch) in text.char_indices().rev() {
        if idx < floor {
            break;
        }
        // Printable ASCII (0x20..=0x7E) and CJK Unified Ideographs never extend a preceding
        // grapheme cluster under UAX #29, so a grapheme break is guaranteed right before them.
        if matches!(ch, ' '..='~' | '\u{4E00}'..='\u{9FFF}') {
            return idx;
        }
    }
    0
}

fn prefix_is_plain_ascii(bytes: &[u8], limit: usize) -> bool {
    let end = limit.min(bytes.len());
    bytes[..end].iter().all(|&b| b < 0x80 && b != b'\r')
}

fn grapheme_byte_end(text: &str, count: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    // Checking `count + 1` bytes (with lookahead) guarantees the final ASCII byte is not followed
    // by a combining mark or `\r\n` seam, avoiding an O(buffer_len) scan on every frame.
    if count <= bytes.len() && prefix_is_plain_ascii(bytes, count.saturating_add(1)) {
        Some(count)
    } else {
        text.grapheme_indices(true).nth(count).map(|(idx, _)| idx)
    }
}

/// If the planned prefix consists purely of whitespace (e.g. code indentation or blank lines)
/// and a visible grapheme follows within `MAX_WHITESPACE_COALESCE`, include up to that visible
/// grapheme so the user sees continuous visual progress instead of blank-looking frames.
fn expand_leading_whitespace(text: &str, budget: usize) -> usize {
    if budget == 0 {
        return 0;
    }
    let bytes = text.as_bytes();
    let max_probe = budget
        .saturating_add(MAX_WHITESPACE_COALESCE)
        .saturating_add(1);
    if prefix_is_plain_ascii(bytes, max_probe) {
        let prefix = &bytes[..budget.min(bytes.len())];
        if prefix.iter().any(|b| !b.is_ascii_whitespace()) {
            return budget;
        }
        let limit = (budget + MAX_WHITESPACE_COALESCE).min(bytes.len());
        for (idx, byte) in bytes[budget..limit].iter().enumerate() {
            if !byte.is_ascii_whitespace() {
                return budget + idx + 1;
            }
        }
        return budget;
    }

    let mut graphemes = text.graphemes(true);
    let mut all_ws = true;
    for _ in 0..budget {
        match graphemes.next() {
            Some(g) => {
                if !g.chars().all(char::is_whitespace) {
                    all_ws = false;
                    break;
                }
            }
            None => return budget,
        }
    }
    if !all_ws {
        return budget;
    }
    for (offset, g) in graphemes.take(MAX_WHITESPACE_COALESCE).enumerate() {
        if !g.chars().all(char::is_whitespace) {
            return budget + offset + 1;
        }
    }
    budget
}

fn event_text(event: &AgentEvent) -> Option<&str> {
    match event {
        AgentEvent::ThinkingDelta { text }
        | AgentEvent::ReasoningSummaryDelta { text }
        | AgentEvent::AssistantDelta { text, .. }
        | AgentEvent::ToolArgumentsDelta { text, .. } => Some(text.as_str()),
        _ => None,
    }
}

fn event_text_mut(event: &mut AgentEvent) -> Option<&mut String> {
    match event {
        AgentEvent::ThinkingDelta { text }
        | AgentEvent::ReasoningSummaryDelta { text }
        | AgentEvent::AssistantDelta { text, .. }
        | AgentEvent::ToolArgumentsDelta { text, .. } => Some(text),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_jittery_stream_builds_reservoir_and_cruises_with_stable_per_frame_output() {
        for fps in [60u16, 90, 120] {
            let clock = FrameClock::new(fps);
            let mut buffer = StreamBuffer::default();
            let start = Instant::now();
            // Simulate a 240 graphemes/sec upstream arriving in jittery 125 ms lumps (30 chars
            // every 125 ms) for 4 seconds = 960 graphemes total.
            let chunk_interval = Duration::from_millis(125);
            let mut next_chunk_at = start;
            let mut chunks_sent = 0usize;
            let total_chunks = 32usize;
            let mut expected = String::new();
            let mut revealed = String::new();
            let mut cruise_sizes = Vec::new();
            let mut cruise_backlogs = Vec::new();

            let total_frames = usize::from(fps) * 6;
            for frame in 0..total_frames {
                let now = start + clock.interval() * frame as u32;
                while chunks_sent < total_chunks && now >= next_chunk_at {
                    let text = format!("{:030}", chunks_sent);
                    expected.push_str(&text);
                    buffer.push_at(
                        AgentEvent::AssistantDelta {
                            text,
                            refusal: false,
                        },
                        next_chunk_at,
                    );
                    chunks_sent += 1;
                    next_chunk_at += chunk_interval;
                }
                if chunks_sent == total_chunks && !buffer.is_empty() && !buffer.is_draining() {
                    buffer.begin_drain(now);
                }
                if let Some(AgentEvent::AssistantDelta { text, .. }) =
                    buffer.take_frame(now, &clock)
                {
                    let elapsed_secs = now.duration_since(start).as_secs_f64();
                    if (2.0..=3.8).contains(&elapsed_secs) {
                        cruise_sizes.push(text.len());
                        cruise_backlogs.push(buffer.pending_graphemes());
                    }
                    revealed.push_str(&text);
                }
                if chunks_sent == total_chunks && buffer.is_empty() {
                    break;
                }
            }

            assert_eq!(revealed, expected);
            assert!(buffer.is_empty());
            // During steady cruise (t = 2.0s..3.8s), every frame should emit without stalling,
            // adjacent frames should never jump sharply, and the reservoir should stay healthy.
            let expected_cruise_frames = (f64::from(fps) * 1.6) as usize;
            assert!(
                cruise_sizes.len() >= expected_cruise_frames,
                "expected continuous per-frame output at {fps} FPS, got {} frames",
                cruise_sizes.len()
            );
            for pair in cruise_sizes.windows(2) {
                let diff = pair[0].abs_diff(pair[1]);
                assert!(
                    diff <= 2,
                    "per-frame step jumped too sharply at {fps} FPS: {pair:?} in {cruise_sizes:?}"
                );
            }
            let min_backlog = *cruise_backlogs.iter().min().unwrap();
            assert!(
                min_backlog >= 80,
                "expected healthy ~1s reservoir during cruise at {fps} FPS, min backlog={min_backlog}"
            );
        }
    }

    #[test]
    fn slow_stream_paces_evenly_on_high_fps_frame_grid_without_clumping() {
        // Simulate a 40-grapheme/sec CJK stream (2 chars every 50 ms) over 2.5 seconds on a
        // 120 FPS display: uniform frame-grid error diffusion should emit 1 grapheme per reveal
        // at steady intervals without clumping or stalling.
        let clock = FrameClock::new(120);
        let mut buffer = StreamBuffer::default();
        let start = Instant::now();
        let phrase = [
            "我们", "正在", "优化", "终端", "打字", "效果", "确保", "每帧", "节奏", "均匀",
        ];
        let total_chunks = 50usize;
        let mut chunk_idx = 0usize;
        let mut now = start;
        let mut expected = String::new();
        let mut revealed = String::new();
        let mut reveal_times = Vec::new();
        let mut reveal_lens = Vec::new();

        for step in 0..160 {
            let target = start + Duration::from_millis(step * 50);
            while now < target && !buffer.is_empty() {
                let delay = buffer
                    .next_reveal_delay(now, &clock)
                    .unwrap_or(Duration::ZERO);
                let next_tick = (now + delay.max(clock.interval())).min(target);
                now = next_tick;
                if let Some(AgentEvent::AssistantDelta { text, .. }) =
                    buffer.take_frame(now, &clock)
                {
                    reveal_lens.push(text.graphemes(true).count());
                    revealed.push_str(&text);
                    reveal_times.push(now.duration_since(start));
                }
            }
            now = target;
            if chunk_idx < total_chunks {
                let chunk = phrase[chunk_idx % phrase.len()];
                expected.push_str(chunk);
                buffer.push_at(
                    AgentEvent::AssistantDelta {
                        text: chunk.into(),
                        refusal: false,
                    },
                    now,
                );
                chunk_idx += 1;
            } else if !buffer.is_empty() && !buffer.is_draining() {
                buffer.begin_drain(now);
            }
            if let Some(AgentEvent::AssistantDelta { text, .. }) = buffer.take_frame(now, &clock) {
                reveal_lens.push(text.graphemes(true).count());
                revealed.push_str(&text);
                reveal_times.push(now.duration_since(start));
            }
            if chunk_idx == total_chunks && buffer.is_empty() {
                break;
            }
        }

        assert_eq!(revealed, expected);
        assert!(
            reveal_lens.iter().all(|&n| n == 1),
            "expected 1 grapheme per emitted frame on slow stream, got {reveal_lens:?}"
        );
        // Once past the opening frame and before soft-drain, consecutive reveals should remain
        // evenly spaced on the 120 Hz grid with no large jitter spikes.
        let cruise_gaps: Vec<u128> = reveal_times
            .windows(2)
            .skip(2)
            .take(55)
            .map(|w| w[1].saturating_sub(w[0]).as_millis())
            .collect();
        assert!(
            cruise_gaps.iter().all(|&g| (16..=60).contains(&g)),
            "expected steady 16..=60 ms cadence for 40 chars/s stream at 120 FPS, got gaps={cruise_gaps:?}"
        );
    }

    #[test]
    fn leading_whitespace_coalesces_with_first_visible_grapheme() {
        let clock = FrameClock::new(60);
        let mut buffer = StreamBuffer::default();
        let start = Instant::now();
        buffer.push_at(
            AgentEvent::AssistantDelta {
                text: "        let x = 1;".into(),
                refusal: false,
            },
            start,
        );
        let Some(AgentEvent::AssistantDelta { text, .. }) = buffer.take_frame(start, &clock) else {
            panic!("expected opening reveal");
        };
        assert!(
            text.starts_with("        l"),
            "expected indentation coalesced with 'l', got {text:?}"
        );

        let mut ws_only = StreamBuffer::default();
        ws_only.push_at(
            AgentEvent::AssistantDelta {
                text: "   ".into(),
                refusal: false,
            },
            start,
        );
        let Some(AgentEvent::AssistantDelta { text, .. }) = ws_only.take_frame(start, &clock)
        else {
            panic!("expected pure whitespace to reveal");
        };
        assert_eq!(text, " ");
    }

    #[test]
    fn soft_drain_finishes_smoothly_without_dumping_the_reservoir_at_once() {
        let clock = FrameClock::new(60);
        let mut buffer = StreamBuffer::default();
        let start = Instant::now();
        let body = "a".repeat(240);
        buffer.push_at(
            AgentEvent::AssistantDelta {
                text: body.clone(),
                refusal: false,
            },
            start,
        );
        // Opening frame reveals first char immediately (0 ms latency).
        let Some(AgentEvent::AssistantDelta { text: first, .. }) = buffer.take_frame(start, &clock)
        else {
            panic!("expected immediate opening char");
        };
        assert_eq!(first.len(), 1);

        // Trigger soft-drain (as when AssistantFinished arrives).
        buffer.begin_drain(start);
        assert!(buffer.is_draining());

        let mut output = first;
        let mut drain_steps = Vec::new();
        for i in 1..=90 {
            let now = start + clock.interval() * i;
            if let Some(AgentEvent::AssistantDelta { text, .. }) = buffer.take_frame(now, &clock) {
                drain_steps.push(text.len());
                output.push_str(&text);
            }
            if buffer.is_empty() {
                break;
            }
        }
        assert_eq!(output, body);
        assert!(!buffer.is_draining());
        assert!(
            drain_steps.len() >= 10 && drain_steps.len() <= 45,
            "expected smooth multi-frame soft drain (~0.2..0.75 s), got {} frames: {drain_steps:?}",
            drain_steps.len()
        );
        for pair in drain_steps.windows(2) {
            let allowed = (pair[0] / 4).max(1) + 1;
            assert!(
                pair[1] <= pair[0] + allowed,
                "soft drain jumped too abruptly: {pair:?} in {drain_steps:?}"
            );
        }
    }

    #[test]
    fn changing_fps_mid_stream_scales_per_frame_budget_proportionally() {
        let mut buffer = StreamBuffer::default();
        let start = Instant::now();
        let clock_60 = FrameClock::new(60);
        let clock_120 = FrameClock::new(120);
        let body = "x".repeat(600);
        buffer.push_at(AgentEvent::ThinkingDelta { text: body }, start);

        // Warm up at 60 FPS until per-frame output reaches >= 4 chars/frame.
        let mut last_frame_at = start;
        let mut last_60 = 0usize;
        for i in 0..45u32 {
            let now = start + clock_60.interval() * i;
            if let Some(AgentEvent::ThinkingDelta { text }) = buffer.take_frame(now, &clock_60) {
                last_60 = text.len();
                last_frame_at = now;
            }
        }
        assert!(
            last_60 >= 4,
            "expected warmed-up 60 FPS budget >= 4, got {last_60}"
        );

        // Switching to 120 FPS should roughly halve the per-frame budget cleanly on the very next
        // 120 Hz tick.
        let Some(AgentEvent::ThinkingDelta { text: first_120 }) =
            buffer.take_frame(last_frame_at + clock_120.interval(), &clock_120)
        else {
            panic!("expected 120 FPS frame");
        };
        assert!(
            first_120.len() <= last_60.div_ceil(2) + 1 && !first_120.is_empty(),
            "expected 120 FPS budget (~half of {last_60}), got {}",
            first_120.len()
        );
    }

    #[test]
    fn paced_frames_keep_graphemes_intact_across_appends_and_refusal_changes() {
        let mut buffer = StreamBuffer::default();
        let start = Instant::now();
        let clock = FrameClock::new(60);
        let reply = |text: &str, refusal| AgentEvent::AssistantDelta {
            text: text.into(),
            refusal,
        };
        // Wide CJK, a joined emoji, and a combining mark split across appends exercise exact
        // seam-based grapheme accounting.
        buffer.push_at(reply("中👩‍💻e", true), start);
        assert_eq!(buffer.pending_graphemes(), 3);
        let mut now = start;
        for (i, expected) in ["中", "👩‍💻", "e\u{301}"].into_iter().enumerate() {
            if i == 1 {
                buffer.push_at(reply("\u{301}nd", true), now);
                assert_eq!(buffer.pending_graphemes(), 4);
            }
            if i > 0 {
                let wait = buffer
                    .next_reveal_delay(now, &clock)
                    .expect("next grapheme scheduled");
                now += wait;
            }
            assert!(matches!(
                buffer.take_frame(now, &clock),
                Some(AgentEvent::AssistantDelta { text, refusal: true }) if text == expected
            ));
        }
        assert_eq!(buffer.pending_graphemes(), 2);
        assert!(matches!(
            buffer.push_at(reply("ok", false), now),
            Some(AgentEvent::AssistantDelta { text, refusal: true }) if text == "nd"
        ));
        assert!(matches!(
            buffer.take_frame(now + Duration::from_secs(1), &clock),
            Some(AgentEvent::AssistantDelta { text, refusal: false }) if text == "o"
        ));
        assert!(
            matches!(buffer.take(), Some(AgentEvent::AssistantDelta { text, .. }) if text == "k")
        );
    }

    #[test]
    fn large_bursts_remain_paced_while_tool_arguments_skip_pacing() {
        let mut buffer = StreamBuffer::default();
        let clock = FrameClock::new(120);
        let start = Instant::now();
        // 8 KiB burst no longer hits a 4 KiB dump cliff; it opens smoothly and paces cleanly.
        let text = "s".repeat(8192);
        buffer.push_at(
            AgentEvent::ReasoningSummaryDelta { text: text.clone() },
            start,
        );
        assert_eq!(buffer.pending_graphemes(), 8192);
        let Some(AgentEvent::ReasoningSummaryDelta { text: first }) =
            buffer.take_frame(start, &clock)
        else {
            panic!("expected opening frame");
        };
        assert_eq!(first.len(), 1);
        assert_eq!(buffer.pending_graphemes(), 8191);
        let _ = buffer.take();

        let json = r#"{"path":"demo.rs"}"#;
        buffer.push_at(
            AgentEvent::ToolArgumentsDelta {
                tool: "write".into(),
                index: 1,
                text: json.into(),
            },
            start,
        );
        assert!(!buffer.has_paced_pending());
        assert_eq!(
            buffer.next_reveal_delay(start, &clock),
            Some(Duration::ZERO)
        );
        assert!(matches!(
            buffer.take_frame(start, &clock),
            Some(AgentEvent::ToolArgumentsDelta { index: 1, text, .. }) if text == json
        ));
    }

    #[test]
    fn stream_buffer_preserves_types_refusals_unicode_and_limit() {
        let mut buffer = StreamBuffer::default();
        assert!(buffer.is_empty());
        assert_eq!(
            buffer.next_reveal_delay(Instant::now(), &FrameClock::new(60)),
            None
        );
        for text in ["中", "文🙂"] {
            assert!(
                buffer
                    .push(AgentEvent::ThinkingDelta { text: text.into() })
                    .is_none()
            );
        }
        assert!(!buffer.is_empty());
        assert_eq!(buffer.pending_graphemes(), 3);
        assert!(
            matches!(buffer.push(AgentEvent::AssistantDelta { text: "ok".into(), refusal: false }), Some(AgentEvent::ThinkingDelta { text }) if text == "中文🙂")
        );
        assert!(
            matches!(buffer.push(AgentEvent::AssistantDelta { text: "no".into(), refusal: true }), Some(AgentEvent::AssistantDelta { text, refusal: false }) if text == "ok")
        );
        assert!(
            matches!(buffer.take(), Some(AgentEvent::AssistantDelta { text, refusal: true }) if text == "no")
        );
        assert!(
            buffer
                .push(AgentEvent::ToolArgumentsDelta {
                    tool: "write".into(),
                    index: 0,
                    text: "{\"path\":".into(),
                })
                .is_none()
        );
        assert!(
            buffer
                .push(AgentEvent::ToolArgumentsDelta {
                    tool: "write".into(),
                    index: 0,
                    text: "\"a.rs\"}".into(),
                })
                .is_none()
        );
        assert!(matches!(
            buffer.push(AgentEvent::ToolArgumentsDelta {
                tool: "write".into(),
                index: 1,
                text: "{".into(),
            }),
            Some(AgentEvent::ToolArgumentsDelta { tool, index: 0, text })
                if tool == "write" && text == "{\"path\":\"a.rs\"}"
        ));
        assert!(matches!(
            buffer.take(),
            Some(AgentEvent::ToolArgumentsDelta { tool, index: 1, text })
                if tool == "write" && text == "{"
        ));
        buffer.push(AgentEvent::ThinkingDelta { text: "a".into() });
        assert!(
            matches!(buffer.push(AgentEvent::ThinkingDelta { text: "x".repeat(LIMIT) }), Some(AgentEvent::ThinkingDelta { text }) if text.len() == LIMIT + 1)
        );
        assert!(buffer.take().is_none());
        assert!(buffer.is_empty());
    }
}
