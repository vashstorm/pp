//! Merges only adjacent text at the display layer; control events make the caller flush the buffer first.
use pp_core::events::AgentEvent;
const LIMIT: usize = 64 * 1024;
#[derive(Default)]
pub struct StreamBuffer {
    pending: Option<AgentEvent>,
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
        self.pending.take()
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
        self.pending.replace(event)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
