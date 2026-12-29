//! Coalesce adjacent deltas and pace visible text between control events.
use pp_core::events::AgentEvent;
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

const LIMIT: usize = 64 * 1024;
// Spread a typical burst over about five frames at 60 FPS. Bound Unicode work
// on the UI thread even when the provider sends a whole document in one go.
const REVEAL_WINDOW: Duration = Duration::from_millis(80);
const REVEAL_LIMIT: usize = 4096;

#[derive(Default)]
pub struct StreamBuffer {
    pending: Option<AgentEvent>,
    last_frame: Option<Instant>,
    peak_graphemes: usize,
}
impl StreamBuffer {
    pub fn is_empty(&self) -> bool {
        self.pending.is_none()
    }
    pub fn is_full(&self) -> bool {
        matches!(
            &self.pending,
            Some(
                AgentEvent::ThinkingDelta { text }
                    | AgentEvent::ReasoningSummaryDelta { text }
                    | AgentEvent::AssistantDelta { text, .. }
                    | AgentEvent::ToolArgumentsDelta { text, .. }
            ) if text.len() >= LIMIT
        )
    }
    pub fn take(&mut self) -> Option<AgentEvent> {
        self.last_frame = None;
        self.peak_graphemes = 0;
        self.pending.take()
    }

    /// Start immediately, then compensate for slow paints and input-priority frames.
    pub fn take_frame(&mut self, now: Instant, interval: Duration) -> Option<AgentEvent> {
        let event = self.pending.as_mut()?;
        let text = match event {
            AgentEvent::ThinkingDelta { text }
            | AgentEvent::ReasoningSummaryDelta { text }
            | AgentEvent::AssistantDelta { text, .. } => text,
            _ => return self.take(),
        };
        let elapsed = self
            .last_frame
            .map_or(interval, |last| now.saturating_duration_since(last));
        if elapsed >= REVEAL_WINDOW || text.len() > REVEAL_LIMIT {
            return self.take();
        }

        // Keep the pace steady as a burst drains, but speed up when more text arrives.
        let pending = text.graphemes(true).count();
        self.peak_graphemes = self.peak_graphemes.max(pending);
        let budget = (self.peak_graphemes as f64 * elapsed.div_duration_f64(REVEAL_WINDOW))
            .round()
            .max(1.0) as usize;
        if budget >= pending {
            return self.take();
        }
        let (end, _) = text.grapheme_indices(true).nth(budget)?;
        let text = text.drain(..end).collect();
        self.last_frame = Some(now);
        Some(match event {
            AgentEvent::ThinkingDelta { .. } => AgentEvent::ThinkingDelta { text },
            AgentEvent::ReasoningSummaryDelta { .. } => AgentEvent::ReasoningSummaryDelta { text },
            AgentEvent::AssistantDelta { refusal, .. } => AgentEvent::AssistantDelta {
                text,
                refusal: *refusal,
            },
            _ => unreachable!(),
        })
    }

    pub fn push(&mut self, event: AgentEvent) -> Option<AgentEvent> {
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
            let pending = self
                .pending
                .as_mut()
                .expect("there is already text of the same kind");
            match (pending, event) {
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
                    a.push_str(&b);
                    if a.len() >= LIMIT {
                        return self.take();
                    }
                    return None;
                }
                _ => unreachable!(),
            }
        }
        if self.pending.is_none()
            && matches!(
                &event,
                AgentEvent::ThinkingDelta { text }
                    | AgentEvent::ReasoningSummaryDelta { text }
                    | AgentEvent::AssistantDelta { text, .. }
                    | AgentEvent::ToolArgumentsDelta { text, .. }
            if text.len() >= LIMIT)
        {
            return Some(event);
        }
        let previous = self.take();
        self.pending = Some(event);
        previous
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paced_frames_keep_graphemes_intact_across_appends_and_refusal_changes() {
        let mut buffer = StreamBuffer::default();
        let start = Instant::now();
        let step = Duration::from_millis(16);
        let reply = |text: &str, refusal| AgentEvent::AssistantDelta {
            text: text.into(),
            refusal,
        };
        // Wide CJK, a joined emoji, and a combining mark exercise grapheme boundaries.
        buffer.push(reply("中👩‍💻e", true));
        for (i, expected) in ["中", "👩‍💻", "e\u{301}"].into_iter().enumerate() {
            if i == 1 {
                buffer.push(reply("\u{301}nd", true));
            }
            assert!(matches!(
                buffer.take_frame(start + step * i as u32, step),
                Some(AgentEvent::AssistantDelta { text, refusal: true }) if text == expected
            ));
        }
        assert!(matches!(
            buffer.push(reply("ok", false)),
            Some(AgentEvent::AssistantDelta { text, refusal: true }) if text == "nd"
        ));
        assert!(matches!(
            buffer.take_frame(start + Duration::from_secs(1), step),
            Some(AgentEvent::AssistantDelta { text, refusal: false }) if text == "o"
        ));
        assert!(
            matches!(buffer.take(), Some(AgentEvent::AssistantDelta { text, .. }) if text == "k")
        );
    }

    #[test]
    fn paced_frames_accelerate_for_backlog_and_catch_up_after_a_stall() {
        let mut buffer = StreamBuffer::default();
        let start = Instant::now();
        let step = Duration::from_millis(16);
        let thinking = |text: String| AgentEvent::ThinkingDelta { text };
        buffer.push(thinking("begin".into()));
        let mut visible = String::new();
        for i in 0..3 {
            if i == 1 {
                buffer.push(thinking("x".repeat(96)));
            }
            let Some(AgentEvent::ThinkingDelta { text }) =
                buffer.take_frame(start + step * i, step)
            else {
                panic!("missing thinking frame");
            };
            if i == 0 {
                assert_eq!(text, "b");
            } else {
                assert!((10..30).contains(&text.len()));
            }
            visible.push_str(&text);
        }
        let Some(AgentEvent::ThinkingDelta { text }) =
            buffer.take_frame(start + Duration::from_millis(200), step)
        else {
            panic!("missing thinking tail");
        };
        visible.push_str(&text);
        assert_eq!(visible, format!("begin{}", "x".repeat(96)));
        assert!(buffer.is_empty());
    }

    #[test]
    fn low_fps_large_bursts_and_tool_arguments_skip_pacing() {
        let mut buffer = StreamBuffer::default();
        for (text, interval) in [("summary".to_owned(), 100), ("s".repeat(8192), 16)] {
            buffer.push(AgentEvent::ReasoningSummaryDelta { text: text.clone() });
            assert!(matches!(
                buffer.take_frame(Instant::now(), Duration::from_millis(interval)),
                Some(AgentEvent::ReasoningSummaryDelta { text: actual }) if actual == text
            ));
        }
        let json = r#"{"path":"demo.rs"}"#;
        buffer.push(AgentEvent::ToolArgumentsDelta {
            tool: "write".into(),
            index: 1,
            text: json.into(),
        });
        assert!(matches!(
            buffer.take_frame(Instant::now(), Duration::from_millis(16)),
            Some(AgentEvent::ToolArgumentsDelta { index: 1, text, .. }) if text == json
        ));
    }

    #[test]
    fn stream_buffer_preserves_types_refusals_unicode_and_limit() {
        let mut buffer = StreamBuffer::default();
        assert!(buffer.is_empty());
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
