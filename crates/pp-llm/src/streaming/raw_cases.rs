//! Tests for BYOT wire preservation, decoding errors, and usage compatibility.
//!
//! The failure context relies on `ChatEvent` keeping the raw wire text at the deserialization boundary; three things are pinned here:
//! a valid frame's `raw` matches the input bytes byte for byte (whitespace included), invalid JSON fails at the BYOT boundary and
//! keeps the serde_json Syntax/Eof category, and extreme numbers that RawValue accepts but Value rejects
//! still land in the existing `invalid JSON structure` bucket through `redacted_error`.

use super::{ChatEvent, ResponseEvent, ResponsesStream};
use async_openai::types::responses::ResponseStreamEvent;
use pp_core::{context::TokenUsage, events::AgentEvent};
use serde_json::{error::Category, json};

// Same deserialization boundary as BYOT: the SDK calls from_str directly on the SSE data payload.
fn decode(raw: &str) -> Result<ChatEvent, serde_json::Error> {
    serde_json::from_str::<ChatEvent>(raw)
}

#[test]
fn chat_event_preserves_wire_bytes_and_syntax_category() {
    // Valid frame: RawValue buffers from the value's first byte, keeping inner whitespace and field order,
    // which the old compact re-serialization flattened away; transport whitespace around the value is not part of the JSON value.
    let wire = r#" {"id":"chatcmpl-1" ,  "object":"chat.completion.chunk", "choices":[]} "#;
    let event = decode(wire).unwrap();
    assert_eq!(event.raw, wire.trim());
    assert!(event.raw.contains(r#""chatcmpl-1" ,  "object""#));
    assert_eq!(event.value["id"], "chatcmpl-1");

    // Syntax errors and truncated frames both fail at the BYOT boundary; the serde_json category is preserved.
    for (frame, category) in [
        (r#"{"evidence":"broken",}"#, Category::Syntax),
        (r#"{"choices":[{"delta":"partial"#, Category::Eof),
        (r#"not json at all"#, Category::Syntax),
    ] {
        let error = decode(frame).err().unwrap();
        assert_eq!(error.classify(), category, "{frame}: {error}");
    }

    // RawValue only validates syntax, so extreme numbers get through; Value's rejection goes through a custom conversion,
    // classifies as Data and still lands in the invalid JSON structure bucket via redacted_error.
    let frame = r#"{"choices":[],"usage":{"total_tokens":1e999}}"#;
    let error = decode(frame).err().unwrap();
    assert_eq!(error.classify(), Category::Data);
    let redacted = crate::retry::redacted_error(
        async_openai::error::OpenAIError::JSONDeserialize(error, frame.to_owned()),
        "Chat Completions",
    )
    .to_string();
    assert!(redacted.contains("invalid JSON structure"), "{redacted}");
    assert!(redacted.contains("line 1"), "{redacted}");
}

#[test]
fn responses_reasoning_aliases_stream_once_and_preserve_wire_data() {
    for kind in ["response.reasoning", "response.reasoning_text"] {
        let mut stream = ResponsesStream::default();
        let mut thinking = Vec::new();
        let mut progress = Vec::new();
        for (sequence, suffix, field, text) in [
            (3, "delta", "delta", "inspect"),
            (4, "done", "text", "inspect more"),
        ] {
            let raw = json!({
                "type":format!("{kind}.{suffix}"), "sequence_number":sequence,
                "item_id":"rs", "output_index":0, "content_index":0, field:text
            })
            .to_string();
            let ResponseEvent(event, _, original) = serde_json::from_str(&raw).unwrap();
            assert_eq!(original, raw);
            stream
                .push(event, &mut |event| match event {
                    AgentEvent::ThinkingDelta { text } => thinking.push(text),
                    AgentEvent::ModelOutputProgress { output_bytes } => progress.push(output_bytes),
                    _ => {}
                })
                .unwrap();
        }
        assert_eq!(thinking, ["inspect", " more"]);
        assert_eq!(progress, [7]);
    }
}

#[test]
fn responses_reasoning_aliases_reject_invalid_payloads_and_unknown_events() {
    let mut frame = json!({
        "type":"response.reasoning.delta", "sequence_number":3,
        "item_id":"rs", "output_index":0, "content_index":0, "delta":"inspect"
    });
    for (field, invalid) in [
        ("type", json!("response.reasoning.done")),
        ("type", json!("response.reasoning.other")),
        ("content_index", json!(-1)),
        ("delta", json!(null)),
    ] {
        let original = frame[field].take();
        frame[field] = invalid;
        assert!(serde_json::from_str::<ResponseEvent>(&frame.to_string()).is_err());
        frame[field] = original;
    }
}

#[test]
fn responses_preserve_reported_usage_with_optional_output_details() {
    for (details, reasoning_tokens) in [
        (None, None),
        (Some(json!({"reasoning_tokens": 3})), Some(3)),
    ] {
        let mut usage = json!({
            "input_tokens":14, "output_tokens":5, "total_tokens":19,
            "input_tokens_details":{"cached_tokens":4, "cache_write_tokens":2}
        });
        if let Some(details) = details {
            usage["output_tokens_details"] = details;
        }
        let raw = json!({"type":"response.completed", "sequence_number":7, "response":{
            "id":"fixture", "object":"response", "created_at":0, "model":"fixture",
            "status":"completed", "usage":usage, "output":[{
                "id":"fc", "type":"function_call", "status":"completed", "call_id":"call",
                "name":"read", "arguments":"{}"
            }]
        }})
        .to_string();
        let ResponseEvent(event, usage, original) = serde_json::from_str(&raw).unwrap();
        assert!(matches!(event, ResponseStreamEvent::ResponseCompleted(_)));
        assert_eq!(original, raw);
        assert_eq!(
            usage,
            Some(TokenUsage {
                input_tokens: 14,
                output_tokens: 5,
                cached_tokens: Some(4),
                cache_write_tokens: Some(2),
                reasoning_tokens,
            })
        );
    }
}
