//! Coalesce adjacent deltas and pace visible text smoothly across frames.
use crate::frame_clock::FrameClock;
use pp_core::events::AgentEvent;
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

const LIMIT: usize = 64 * 1024;
// Bound Unicode work when the provider sends a whole document in one go.
const REVEAL_LIMIT: usize = 4096;
// Minimum comfortable reveal speed (graphemes/sec) so short bursts finish promptly
// while still allowing smooth sub-frame pacing for slow streams.
const MIN_REVEAL_RATE: f64 = 18.0;
// Cap upstream arrival samples to avoid outliers from tiny OS scheduling intervals.
const MAX_ARRIVAL_RATE: f64 = 20_000.0;
// Asymmetric velocity smoothing: accelerate quickly for bursts, decelerate gently for smoothness.
const RATE_ATTACK_TAU_SECS: f64 = 0.04;
const RATE_DECAY_TAU_SECS: f64 = 0.18;
// EMA time constant for estimating the upstream provider's true arrival rate.
const ARRIVAL_EMA_TAU_SECS: f64 = 0.25;
// Minimum elapsed window between arrival-rate samples to filter packet-level jitter.
const MIN_ARRIVAL_SAMPLE_SECS: f64 = 0.050;
// Idle gap beyond which pacing resets as a fresh burst.
const IDLE_RESET_SECS: f64 = 0.5;
// Maximum leading whitespace graphemes coalesced onto the next visible grapheme so
// indentation and blank lines never create empty-looking stall frames.
const MAX_WHITESPACE_COALESCE: usize = 32;
// Floating-point slack to avoid leaving 1 grapheme behind due to 1-ULP rounding.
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

struct StepPlan {
    overdue: usize,
    frame_budget: usize,
    next_carry: f64,
    next_rate: f64,
    next_burst_floor: f64,
    wait: Duration,
}

#[derive(Default)]
pub struct StreamBuffer {
    pending: Option<AgentEvent>,
    /// Byte offset of the unrevealed suffix inside `pending`'s text buffer.
    offset: usize,
    last_kind: Option<StreamKind>,
    /// Timestamp of the last frame that actually revealed text; kept across natural drains
    /// so back-to-back streaming chunks maintain an unbroken rhythm.
    last_frame: Option<Instant>,
    /// Fractional grapheme credit carried across frames for sub-frame pacing.
    carry: f64,
    /// Smoothed reveal speed in graphemes per second.
    display_rate: f64,
    /// Uniform speed floor committed for the currently draining burst so a single
    /// burst finishes evenly instead of decaying into a slow exponential tail.
    burst_floor: f64,
    /// Unrevealed graphemes remaining immediately after the previous reveal frame.
    prev_pending: usize,
    /// Smoothed upstream arrival speed in graphemes per second.
    arrival_rate: Option<f64>,
    /// Timestamp of the most recent arrival-rate sample boundary.
    last_arrival: Option<Instant>,
    /// Graphemes accumulated since `last_arrival` (coalesces chunks arriving in one batch).
    arrival_accum: usize,
}

impl StreamBuffer {
    pub fn is_empty(&self) -> bool {
        self.pending_slice().is_none_or(str::is_empty)
    }

    pub fn is_full(&self) -> bool {
        self.pending_slice().is_some_and(|text| text.len() >= LIMIT)
    }

    /// Drain all buffered text immediately and reset pacing state (used for control events,
    /// stream kind switches, cancellation, and exit).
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
        if !kind.is_paced() || remaining.len() > REVEAL_LIMIT {
            return Some(Duration::ZERO);
        }
        let pending = grapheme_count(remaining);
        if pending == 0 {
            return None;
        }
        let plan = self.plan_step(now, clock, pending);
        if plan.overdue + plan.frame_budget > 0 {
            Some(Duration::ZERO)
        } else {
            Some(plan.wait)
        }
    }

    /// Reveal the next smoothly paced slice of buffered text, or `None` when waiting for the
    /// next sub-frame grapheme slot (leaving the buffer intact for a later frame).
    pub fn take_frame(&mut self, now: Instant, clock: &FrameClock) -> Option<AgentEvent> {
        let kind = self.pending.as_ref().and_then(StreamKind::of)?;
        if !kind.is_paced() {
            return self.take();
        }
        let remaining_len = self.pending_slice()?.len();
        if remaining_len == 0 {
            self.pending = None;
            self.offset = 0;
            self.prev_pending = 0;
            return None;
        }
        if remaining_len > REVEAL_LIMIT {
            return self.take();
        }

        let remaining = self.pending_slice().expect("pending slice exists");
        let pending = grapheme_count(remaining);
        if pending == 0 {
            self.pending = None;
            self.offset = 0;
            self.prev_pending = 0;
            return None;
        }

        let plan = self.plan_step(now, clock, pending);
        let planned_budget = plan.overdue + plan.frame_budget;
        if planned_budget == 0 {
            return None;
        }

        let actual_budget = if planned_budget >= pending {
            pending
        } else {
            expand_leading_whitespace(remaining, planned_budget).min(pending)
        };

        if actual_budget >= pending {
            let event = self.take_remaining_event();
            self.finish_natural_drain(now, plan.next_rate);
            return event;
        }

        let split = grapheme_byte_end(remaining, actual_budget)?;
        let chunk = remaining[..split].to_owned();
        self.offset += split;
        self.last_frame = Some(now);
        self.carry = plan.next_carry;
        self.display_rate = plan.next_rate;
        self.burst_floor = plan.next_burst_floor;
        self.prev_pending = pending - actual_budget;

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

    pub fn push_at(&mut self, event: AgentEvent, now: Instant) -> Option<AgentEvent> {
        let incoming_kind = StreamKind::of(&event);
        let compatible = matches!(
            (&self.pending, &event),
            (
                Some(AgentEvent::ThinkingDelta { .. }),
                AgentEvent::ThinkingDelta { .. }
            ) | (
                Some(AgentEvent::ReasoningSummaryDelta { .. }),
                AgentEvent::ReasoningSummaryDelta { .. }
            )
        ) || matches!(
            (&self.pending, &event),
            (
                Some(AgentEvent::AssistantDelta { refusal: a, .. }),
                AgentEvent::AssistantDelta { refusal: b, .. }
            ) if a == b
        ) || matches!(
            (&self.pending, &event),
            (
                Some(AgentEvent::ToolArgumentsDelta { tool: ta, index: ia, .. }),
                AgentEvent::ToolArgumentsDelta { tool: tb, index: ib, .. }
            ) if ia == ib && ta == tb
        );

        if compatible {
            let paced = incoming_kind.is_some_and(StreamKind::is_paced);
            let added = if paced {
                event_text(&event)
                    .filter(|text| text.len() <= REVEAL_LIMIT)
                    .map_or(0, grapheme_count)
            } else {
                0
            };
            let pending = self
                .pending
                .as_mut()
                .expect("there is already text of the same kind");
            let offset = self.offset;
            let full = match (pending, event) {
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
                    a.push_str(&b);
                    a.len() - self.offset >= LIMIT
                }
                _ => unreachable!(),
            };
            if paced {
                self.record_arrival(added, now);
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
            if incoming_kind.is_some_and(StreamKind::is_paced) {
                let added = event_text(&event)
                    .filter(|text| text.len() <= REVEAL_LIMIT)
                    .map_or(0, grapheme_count);
                self.record_arrival(added, now);
            }
            self.offset = 0;
            self.pending = Some(event);
            return None;
        }

        let previous = self.take();
        self.last_kind = incoming_kind;
        if event_text(&event).is_some_and(|text| text.len() >= LIMIT) {
            self.reset_pacing();
            // Caller can only receive one returned event; flush previous first and retain none.
            // Existing contract returns `previous` and buffers `event`, which `is_full()` catches.
        } else if incoming_kind.is_some_and(StreamKind::is_paced) {
            let added = event_text(&event)
                .filter(|text| text.len() <= REVEAL_LIMIT)
                .map_or(0, grapheme_count);
            self.record_arrival(added, now);
        }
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
        self.burst_floor = 0.0;
        self.prev_pending = 0;
        self.arrival_rate = None;
        self.last_arrival = None;
        self.arrival_accum = 0;
    }

    fn finish_natural_drain(&mut self, now: Instant, rate: f64) {
        self.last_frame = Some(now);
        self.carry = 0.0;
        self.display_rate = rate;
        self.burst_floor = 0.0;
        self.prev_pending = 0;
    }

    fn record_arrival(&mut self, added: usize, now: Instant) {
        if added == 0 {
            return;
        }
        match self.last_arrival {
            None => {
                // First chunk sets the time origin; wait for the next arrival to measure a rate.
                self.last_arrival = Some(now);
                self.arrival_accum = 0;
            }
            Some(last) => {
                let dt = now.saturating_duration_since(last).as_secs_f64();
                if dt >= IDLE_RESET_SECS {
                    self.arrival_rate = None;
                    self.last_arrival = Some(now);
                    self.arrival_accum = 0;
                } else if dt < MIN_ARRIVAL_SAMPLE_SECS {
                    self.arrival_accum = self.arrival_accum.saturating_add(added);
                } else {
                    let count = self.arrival_accum.saturating_add(added);
                    let sample = (count as f64 / dt).clamp(MIN_REVEAL_RATE, MAX_ARRIVAL_RATE);
                    let alpha = 1.0 - (-dt / ARRIVAL_EMA_TAU_SECS).exp();
                    self.arrival_rate = Some(match self.arrival_rate {
                        Some(prev) => prev + (sample - prev) * alpha,
                        None => sample,
                    });
                    self.last_arrival = Some(now);
                    self.arrival_accum = 0;
                }
            }
        }
    }

    fn plan_step(&self, now: Instant, clock: &FrameClock, pending: usize) -> StepPlan {
        let interval = clock.interval().as_secs_f64();
        let window = clock.reveal_frames as f64 * interval;
        let backlog_rate = (pending as f64 / window).max(MIN_REVEAL_RATE);

        let dt = self
            .last_frame
            .map(|last| now.saturating_duration_since(last).as_secs_f64());
        let fresh = dt.is_none_or(|dt| dt >= IDLE_RESET_SECS) || self.display_rate <= 0.0;

        if fresh {
            let rate = backlog_rate.max(self.arrival_rate.unwrap_or(0.0));
            let share = rate * interval;
            let (frame_budget, next_carry) = if share >= 1.0 - EPS {
                let budget = (share + EPS).floor() as usize;
                (budget, (share - budget as f64).max(0.0))
            } else {
                // Zero first-character latency on a fresh burst.
                (1, 0.0)
            };
            return StepPlan {
                overdue: 0,
                frame_budget,
                next_carry,
                next_rate: rate,
                next_burst_floor: if self.arrival_rate.is_none() {
                    rate
                } else {
                    0.0
                },
                wait: Duration::ZERO,
            };
        }

        let dt = dt.expect("non-fresh pacing has last_frame");

        // Resuming from a naturally drained buffer within the continuous stream window.
        if self.prev_pending == 0 {
            let target_rate = backlog_rate
                .max(self.arrival_rate.unwrap_or(0.0))
                .max(MIN_REVEAL_RATE);
            let next_rate = smooth_rate(self.display_rate, target_rate, dt);
            // Cap credit accumulated while waiting for the network so a late chunk isn't dumped all at once.
            let max_resume_credit = (next_rate * interval).max(1.0);
            let credit = (next_rate * dt).min(max_resume_credit);
            let frame_budget = (credit + EPS).floor() as usize;
            let (next_carry, wait) = if frame_budget >= 1 {
                ((credit - frame_budget as f64).max(0.0), Duration::ZERO)
            } else {
                let wait_secs = wait_until_credit(credit, next_rate, target_rate);
                (credit, wait_duration(wait_secs))
            };
            let next_burst_floor = if self.arrival_rate.is_none() {
                backlog_rate
            } else {
                0.0
            };
            return StepPlan {
                overdue: 0,
                frame_budget,
                next_carry,
                next_rate,
                next_burst_floor,
                wait,
            };
        }

        // Continuing an active queue: isolate overdue catch-up from stalls so only pre-stall
        // queued graphemes are caught up without rushing newly arrived text.
        let (overdue, caught_up_all_old, active_dt, carry_after_overdue, rate_base, floor_base) =
            if dt > interval * 1.5 {
                let missed = (dt - interval).max(0.0);
                let missed_credit = self.carry + self.display_rate * missed;
                let raw_overdue = (missed_credit + EPS).floor() as usize;
                let overdue = raw_overdue.min(self.prev_pending);
                if overdue == self.prev_pending {
                    let remaining_after = pending.saturating_sub(overdue);
                    let new_backlog_rate = (remaining_after as f64 / window).max(MIN_REVEAL_RATE);
                    let new_rate = new_backlog_rate.max(self.arrival_rate.unwrap_or(0.0));
                    let new_floor = if self.arrival_rate.is_none() {
                        new_backlog_rate
                    } else {
                        0.0
                    };
                    (overdue, true, interval, 0.0, new_rate, new_floor)
                } else {
                    let carry_rem = (missed_credit - overdue as f64).max(0.0);
                    (
                        overdue,
                        false,
                        interval,
                        carry_rem,
                        self.display_rate,
                        self.burst_floor,
                    )
                }
            } else {
                (
                    0,
                    false,
                    dt,
                    self.carry,
                    self.display_rate,
                    self.burst_floor,
                )
            };

        let remaining_after = pending.saturating_sub(overdue);
        if remaining_after == 0 {
            return StepPlan {
                overdue,
                frame_budget: 0,
                next_carry: 0.0,
                next_rate: rate_base,
                next_burst_floor: 0.0,
                wait: Duration::ZERO,
            };
        }

        let rem_backlog_rate = (remaining_after as f64 / window).max(MIN_REVEAL_RATE);
        let next_burst_floor = if self.arrival_rate.is_none() {
            floor_base.max(rem_backlog_rate)
        } else {
            0.0
        };
        let target_rate = rem_backlog_rate
            .max(self.arrival_rate.unwrap_or(0.0))
            .max(next_burst_floor)
            .max(MIN_REVEAL_RATE);
        let next_rate = if caught_up_all_old {
            target_rate
        } else {
            smooth_rate(rate_base, target_rate, active_dt)
        };

        let credit = carry_after_overdue + next_rate * active_dt;
        let (frame_budget, next_carry, wait) = if caught_up_all_old && credit < 1.0 - EPS {
            // Reveal the first grapheme of the post-stall tail alongside caught-up text.
            (1, 0.0, Duration::ZERO)
        } else {
            let budget = (credit + EPS).floor() as usize;
            if overdue + budget >= 1 {
                (budget, (credit - budget as f64).max(0.0), Duration::ZERO)
            } else {
                let wait_secs = wait_until_credit(credit, next_rate, target_rate);
                (0, credit, wait_duration(wait_secs))
            }
        };

        StepPlan {
            overdue,
            frame_budget,
            next_carry,
            next_rate,
            next_burst_floor,
            wait,
        }
    }
}

fn smooth_rate(current: f64, target: f64, dt: f64) -> f64 {
    if dt <= 0.0 {
        return current;
    }
    let tau = if target >= current {
        RATE_ATTACK_TAU_SECS
    } else {
        RATE_DECAY_TAU_SECS
    };
    let alpha = 1.0 - (-dt / tau).exp();
    current + (target - current) * alpha
}

fn wait_until_credit(credit: f64, current_rate: f64, target_rate: f64) -> f64 {
    let need = (1.0 - credit).max(0.0);
    if need <= 0.0 || current_rate <= 0.0 {
        return 0.0;
    }
    let est = need / current_rate;
    // Account for rate decay during the sleep window so the woken frame reliably crosses 1.0.
    let floor_rate = smooth_rate(current_rate, target_rate, est)
        .min(current_rate)
        .max(MIN_REVEAL_RATE);
    need / floor_rate
}

fn wait_duration(secs: f64) -> Duration {
    if !secs.is_finite() || secs <= 0.0 {
        return Duration::ZERO;
    }
    // Small cushion ensures the woken frame crosses `credit >= 1.0` without an extra 1 ms spin.
    Duration::from_secs_f64((secs + 0.0001).min(IDLE_RESET_SECS)).max(Duration::from_millis(1))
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

fn grapheme_byte_end(text: &str, count: usize) -> Option<usize> {
    if is_plain_ascii(text) {
        (count <= text.len()).then_some(count)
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
    if is_plain_ascii(text) {
        let bytes = text.as_bytes();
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
    fn paced_frames_distribute_a_burst_evenly_at_the_configured_fps() {
        for (fps, frames) in [(60, 6), (75, 8), (90, 9), (120, 12)] {
            let clock = FrameClock::new(fps);
            let mut buffer = StreamBuffer::default();
            let start = Instant::now();
            let body = "0123456789".repeat(10);
            buffer.push_at(
                AgentEvent::ReasoningSummaryDelta { text: body.clone() },
                start,
            );
            let mut output = String::new();
            let mut sizes = Vec::new();
            for i in 0..frames {
                let Some(AgentEvent::ReasoningSummaryDelta { text }) =
                    buffer.take_frame(start + clock.interval() * i, &clock)
                else {
                    panic!("missing frame {i} at {fps} FPS");
                };
                sizes.push(text.len());
                output.push_str(&text);
            }
            assert_eq!(output, body);
            assert!(sizes.iter().max().unwrap() - sizes.iter().min().unwrap() <= 1);
            assert!(buffer.is_empty());
        }
    }

    #[test]
    fn slow_stream_paces_evenly_across_sub_frame_intervals_at_high_fps() {
        // Simulate a 40-grapheme/sec CJK stream (2 chars every 50 ms) on a 120 FPS display:
        // sub-frame pacing should spread reveals evenly instead of dumping 2 chars in 16 ms
        // and stalling for 34 ms.
        let clock = FrameClock::new(120);
        let mut buffer = StreamBuffer::default();
        let start = Instant::now();
        let chunks = [
            "我们", "正在", "优化", "终端", "打字", "效果", "确保", "丝滑",
        ];
        let mut chunk_idx = 0usize;
        let mut now = start;
        let mut revealed = String::new();
        let mut reveal_times = Vec::new();

        for step in 0..80 {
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
                    revealed.push_str(&text);
                    reveal_times.push(now.duration_since(start));
                }
            }
            now = target;
            if chunk_idx < chunks.len() {
                buffer.push_at(
                    AgentEvent::AssistantDelta {
                        text: chunks[chunk_idx].into(),
                        refusal: false,
                    },
                    now,
                );
                chunk_idx += 1;
            }
            if let Some(AgentEvent::AssistantDelta { text, .. }) = buffer.take_frame(now, &clock) {
                revealed.push_str(&text);
                reveal_times.push(now.duration_since(start));
            }
            if chunk_idx == chunks.len() && buffer.is_empty() {
                break;
            }
        }

        let expected: String = chunks.concat();
        assert_eq!(revealed, expected);
        // After the initial warm-up, consecutive reveals should be well-spaced without 35ms+ stalls.
        let gaps: Vec<u128> = reveal_times
            .windows(2)
            .skip(2)
            .map(|w| w[1].saturating_sub(w[0]).as_millis())
            .collect();
        assert!(
            gaps.iter().all(|&g| (15..=40).contains(&g)),
            "expected steady 15..=40 ms reveal cadence for 40 chars/s stream, got gaps={gaps:?}"
        );
    }

    #[test]
    fn leading_whitespace_coalesces_with_first_visible_grapheme() {
        let clock = FrameClock::new(60);
        let mut buffer = StreamBuffer::default();
        let start = Instant::now();
        // Indented code line: first frame should reveal indentation + first visible char together.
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

        // Pure-whitespace buffer still drains cleanly without stalling.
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
    fn a_late_frame_catches_up_old_text_without_rushing_the_next_burst() {
        let clock = FrameClock::new(60);
        let start = Instant::now();
        let mut buffer = StreamBuffer::default();
        buffer.push_at(
            AgentEvent::ThinkingDelta {
                text: "x".repeat(120),
            },
            start,
        );
        assert!(matches!(buffer.take_frame(start, &clock),
            Some(AgentEvent::ThinkingDelta { text }) if text == "x".repeat(20)));
        let late = start + Duration::from_millis(150);
        buffer.push_at(
            AgentEvent::ThinkingDelta {
                text: "tail".into(),
            },
            late,
        );
        assert!(matches!(buffer.take_frame(late, &clock),
            Some(AgentEvent::ThinkingDelta { text }) if text == format!("{}t", "x".repeat(100))));
        let delay = buffer
            .next_reveal_delay(late, &clock)
            .expect("remaining tail has scheduled delay");
        assert!(delay > Duration::ZERO);
        assert!(matches!(buffer.take_frame(late + delay, &clock),
            Some(AgentEvent::ThinkingDelta { text }) if text == "a"));
        assert!(matches!(buffer.take(), Some(AgentEvent::ThinkingDelta { text }) if text == "il"));
    }

    #[test]
    fn changing_fps_keeps_physical_reveal_speed_smooth() {
        let mut buffer = StreamBuffer::default();
        let start = Instant::now();
        buffer.push_at(
            AgentEvent::ThinkingDelta {
                text: "x".repeat(144),
            },
            start,
        );
        // 60 FPS: 144 graphemes over 100 ms = 1440/s -> 24 graphemes in the opening frame.
        assert!(matches!(buffer.take_frame(start, &FrameClock::new(60)),
            Some(AgentEvent::ThinkingDelta { text }) if text.len() == 24));
        // Switching to 120 FPS halves the frame interval -> 12 graphemes per frame at the same 1440/s velocity.
        let fast = FrameClock::new(120);
        assert!(matches!(buffer.take_frame(start + fast.interval(), &fast),
            Some(AgentEvent::ThinkingDelta { text }) if text.len() == 12));
        assert!(
            matches!(buffer.take(), Some(AgentEvent::ThinkingDelta { text }) if text.len() == 108)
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
        // Wide CJK, a joined emoji, and a combining mark exercise grapheme boundaries.
        buffer.push_at(reply("中👩‍💻e", true), start);
        let mut now = start;
        for (i, expected) in ["中", "👩‍💻", "e\u{301}"].into_iter().enumerate() {
            if i == 1 {
                buffer.push_at(reply("\u{301}nd", true), now);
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
    fn paced_frames_accelerate_smoothly_for_backlog_and_catch_up_after_a_stall() {
        let mut buffer = StreamBuffer::default();
        let start = Instant::now();
        let clock = FrameClock::new(60);
        let step = clock.interval();
        let thinking = |text: String| AgentEvent::ThinkingDelta { text };
        buffer.push_at(thinking("begin".into()), start);
        let mut visible = String::new();
        let mut frame_lens = Vec::new();
        for i in 0..4 {
            let now = start + step * i;
            if i == 1 {
                buffer.push_at(thinking("x".repeat(96)), now);
            }
            let Some(AgentEvent::ThinkingDelta { text }) = buffer.take_frame(now, &clock) else {
                panic!("missing thinking frame {i}");
            };
            frame_lens.push(text.len());
            visible.push_str(&text);
        }
        assert_eq!(frame_lens[0], 1);
        // Velocity ramps up smoothly rather than jumping abruptly to full burst speed on frame 1.
        assert!(
            frame_lens[1] > frame_lens[0] && frame_lens[2] >= frame_lens[1],
            "expected smooth ramp-up, got {frame_lens:?}"
        );
        let Some(AgentEvent::ThinkingDelta { text }) =
            buffer.take_frame(start + Duration::from_millis(250), &clock)
        else {
            panic!("missing thinking tail");
        };
        visible.push_str(&text);
        assert_eq!(visible, format!("begin{}", "x".repeat(96)));
        assert!(buffer.is_empty());
    }

    #[test]
    fn large_bursts_and_tool_arguments_skip_pacing() {
        let mut buffer = StreamBuffer::default();
        let clock = FrameClock::new(120);
        let text = "s".repeat(8192);
        buffer.push(AgentEvent::ReasoningSummaryDelta { text: text.clone() });
        assert_eq!(
            buffer.next_reveal_delay(Instant::now(), &clock),
            Some(Duration::ZERO)
        );
        assert!(matches!(
            buffer.take_frame(Instant::now(), &clock),
            Some(AgentEvent::ReasoningSummaryDelta { text: actual }) if actual == text
        ));
        let json = r#"{"path":"demo.rs"}"#;
        buffer.push(AgentEvent::ToolArgumentsDelta {
            tool: "write".into(),
            index: 1,
            text: json.into(),
        });
        assert_eq!(
            buffer.next_reveal_delay(Instant::now(), &clock),
            Some(Duration::ZERO)
        );
        assert!(matches!(
            buffer.take_frame(Instant::now(), &clock),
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
