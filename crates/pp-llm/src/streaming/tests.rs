mod argument_previews;
use super::*;
use crate::parse::into_completion_turn;
use async_openai::types::chat::ChatCompletionRequestAssistantMessageContent;
use pp_core::context::TokenUsage;
use serde_json::{Value, json};

fn chat(delta: Value, finish: Option<&str>) -> ChatChunk {
    ChatChunk::decode(json!({
        "id":"fixture", "object":"chat.completion.chunk", "created":0, "model":"fixture",
        "choices":[{"index":0,"delta":delta,"finish_reason":finish}]
    }))
    .unwrap()
}

fn usage_chunk(usage: Value) -> ChatChunk {
    ChatChunk::decode(json!({
        "id":"fixture", "object":"chat.completion.chunk", "created":0, "model":"fixture",
        "choices":[], "usage":usage
    }))
    .unwrap()
}

fn event(value: Value) -> ResponseStreamEvent {
    serde_json::from_value(value).unwrap()
}

fn text(value: &str) -> Value {
    json!({"type":"output_text","text":value,"annotations":[]})
}

fn message(id: &str, content: Value) -> Value {
    json!({"type":"message","id":id,"role":"assistant","status":"completed","content":content})
}

fn completed(output: Value) -> ResponseStreamEvent {
    completed_with(output, None)
}

fn completed_with(output: Value, usage: Option<Value>) -> ResponseStreamEvent {
    let mut response = json!({
        "id":"fixture","object":"response","created_at":0,
        "model":"fixture","status":"completed","output":output
    });
    if let Some(usage) = usage {
        response["usage"] = usage;
    }
    event(json!({"type":"response.completed","sequence_number":100,"response":response}))
}

fn terminal_response(kind: &str, details: Value) -> ResponseStreamEvent {
    let mut response = json!({
        "id":"fixture", "object":"response", "created_at":0, "model":"fixture",
        "status":kind.strip_prefix("response.").unwrap(), "output":[]
    });
    let Value::Object(details) = details else {
        panic!("terminal response details must be an object");
    };
    response.as_object_mut().unwrap().extend(details);
    event(json!({"type":kind,"sequence_number":100,"response":response}))
}

fn delta(output: u32, content: u32, value: &str) -> ResponseStreamEvent {
    event(
        json!({"type":"response.output_text.delta","sequence_number":1,
            "item_id":"fixture","output_index":output,"content_index":content,"delta":value}),
    )
}

fn part_done(output: u32, content: u32, value: &str) -> ResponseStreamEvent {
    event(
        json!({"type":"response.content_part.done","sequence_number":2,
            "item_id":"fixture","output_index":output,"content_index":content,"part":text(value)}),
    )
}

fn arguments_delta(item_id: &str, output_index: u32, value: &str) -> ResponseStreamEvent {
    event(
        json!({"type":"response.function_call_arguments.delta","sequence_number":1,
            "item_id":item_id,"output_index":output_index,"delta":value}),
    )
}

#[test]
fn streaming_file_argument_previews_and_argument_progress() {
    let mut stream = ChatStream::default();
    let mut events = Vec::new();
    // Split tool names and arguments that arrive before the name is complete publish only the not-yet-shown arguments;
    // the Bash preview is independent of the two file calls.
    for delta in [
        json!({"tool_calls":[{"index":2,"id":"edit-call","type":"function","function":{"name":"ed","arguments":"{\"path\":"}}]}),
        json!({"tool_calls":[{"index":2,"function":{"name":"it","arguments":"\"demo\""}}]}),
        json!({"tool_calls":[{"index":2,"function":{"arguments":",\"edits\":["}}]}),
        json!({"tool_calls":[{"index":0,"id":"bash-call","type":"function","function":{"name":"bash","arguments":"{\"command\":\"true\"}"}}]}),
        json!({"tool_calls":[{"index":1,"id":"write-call","type":"function","function":{"name":"write","arguments":"{\"path\":\"demo.txt\","}}]}),
        json!({"tool_calls":[{"index":1,"function":{"arguments":"\"content\":\"hi\"}"}}]}),
    ] {
        stream
            .push(chat(delta, None), &mut |event| events.push(event))
            .unwrap();
    }
    let previews: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolArgumentsDelta { tool, index, text } => {
                Some((tool.as_str(), *index, text.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        previews,
        vec![
            ("edit", 2, r#"{"path":"demo""#),
            ("edit", 2, r#","edits":["#),
            ("bash", 0, r#"{"command":"true"}"#),
            ("write", 1, r#"{"path":"demo.txt","#),
            ("write", 1, r#""content":"hi"}"#),
        ]
    );
    assert!(stream.finish().is_err());
    assert!(!events.iter().any(|event| matches!(
        event,
        AgentEvent::ToolStarted { .. } | AgentEvent::FileChanged { .. }
    )));

    let mut stream = ResponsesStream::default();
    let mut events = Vec::new();
    let item = json!({"type":"function_call","id":"fc","call_id":"edit-call","name":"edit","arguments":""});
    stream.push(event(json!({"type":"response.output_item.added","sequence_number":0,"output_index":0,"item":item})), &mut |event| events.push(event)).unwrap();
    for text in [r#"{"input":"[demo#ABCD]\n"#, "PUT 1.=1:\\n+中"] {
        assert!(
            stream
                .push(arguments_delta("fc", 0, text), &mut |event| events
                    .push(event))
                .unwrap()
                .is_none()
        );
    }
    // write and edit share the same preview event and take output_index as the index.
    let item = json!({"type":"function_call","id":"fc-write","call_id":"write-call","name":"write","arguments":""});
    stream.push(event(json!({"type":"response.output_item.added","sequence_number":0,"output_index":1,"item":item})), &mut |event| events.push(event)).unwrap();
    for text in [r#"{"path":"demo.txt","#, r#""content":"hi"}"#] {
        stream
            .push(arguments_delta("fc-write", 1, text), &mut |event| {
                events.push(event)
            })
            .unwrap();
    }
    // A non-file preview also includes arguments supplied by the added event.
    let item = json!({"type":"function_call","id":"fc-bash","call_id":"bash-call","name":"bash","arguments":"{\"command\":"});
    stream.push(event(json!({"type":"response.output_item.added","sequence_number":0,"output_index":2,"item":item})), &mut |event| events.push(event)).unwrap();
    stream
        .push(arguments_delta("fc-bash", 2, "\"true\"}"), &mut |event| {
            events.push(event)
        })
        .unwrap();
    // done is a duplicate copy and does not publish the arguments again.
    stream.push(event(json!({"type":"response.function_call_arguments.done","sequence_number":2,"item_id":"fc","output_index":0,"arguments":"{}","name":"edit"})), &mut |event| events.push(event)).unwrap();
    let previews: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolArgumentsDelta { tool, index, text } => {
                Some((tool.as_str(), *index, text.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        previews,
        vec![
            ("edit", 0, r#"{"input":"[demo#ABCD]\n"#),
            ("edit", 0, "PUT 1.=1:\\n+中"),
            ("write", 1, r#"{"path":"demo.txt","#),
            ("write", 1, r#""content":"hi"}"#),
            ("bash", 2, r#"{"command":"#),
            ("bash", 2, r#""true"}"#),
        ]
    );
    assert!(!events.iter().any(|event| matches!(
        event,
        AgentEvent::ToolStarted { .. } | AgentEvent::FileChanged { .. }
    )));

    // Chat tool arguments advance progress without answer text.
    let arguments = ["{\"command\":", "\"true\"}"];
    let mut stream = ChatStream::default();
    let first = progress_of(|emit| {
        stream
            .push(
                chat(
                    json!({"tool_calls":[{"index":0,"id":"call","type":"function",
                            "function":{"name":"shell","arguments":arguments[0]}}]}),
                    None,
                ),
                emit,
            )
            .unwrap();
    });
    let second = progress_of(|emit| {
        stream
            .push(
                chat(
                    json!({"tool_calls":[{"index":0,
                            "function":{"arguments":arguments[1]}}]}),
                    Some("tool_calls"),
                ),
                emit,
            )
            .unwrap();
    });
    assert_eq!(first, Some(arguments[0].len() as u64));
    assert_eq!(
        second,
        Some((arguments[0].len() + arguments[1].len()) as u64)
    );

    // Responses argument progress without visible answer.
    let mut stream = ResponsesStream::default();
    let mut visible = Vec::new();
    let first = {
        let mut seen = None;
        let mut emit = |event| match event {
            AgentEvent::AssistantDelta { text, refusal } => visible.push((text, refusal)),
            AgentEvent::ModelOutputProgress { output_bytes } => seen = Some(output_bytes),
            _ => {}
        };
        assert!(
            stream
                .push(arguments_delta("fc", 0, arguments[0]), &mut emit)
                .unwrap()
                .is_none()
        );
        seen
    };
    let second = {
        let mut seen = None;
        let mut emit = |event| match event {
            AgentEvent::AssistantDelta { text, refusal } => visible.push((text, refusal)),
            AgentEvent::ModelOutputProgress { output_bytes } => seen = Some(output_bytes),
            _ => {}
        };
        assert!(
            stream
                .push(arguments_delta("fc", 0, arguments[1]), &mut emit)
                .unwrap()
                .is_none()
        );
        seen
    };
    assert_eq!(first, Some(arguments[0].len() as u64));
    assert_eq!(
        second,
        Some((arguments[0].len() + arguments[1].len()) as u64)
    );
    assert!(visible.is_empty());
}

#[test]
fn streaming_responses_decode_aliases_and_pending_arguments() {
    for (kind, payload) in [
        ("response.content_part.added", json!({"part":text("")})),
        ("response.content_part.done", json!({"part":text("answer")})),
        ("response.output_text.delta", json!({"delta":"answer"})),
        ("response.output_text.done", json!({"text":"answer"})),
        ("response.refusal.delta", json!({"delta":"refused"})),
        ("response.refusal.done", json!({"refusal":"refused"})),
    ] {
        let mut value = json!({"type":kind, "sequence_number":1,
            "item_id":"msg", "output_index":0, "summary_index":2});
        value
            .as_object_mut()
            .unwrap()
            .extend(payload.as_object().unwrap().clone());
        let raw = value.to_string();
        let decoded: ResponseEvent = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            decoded.2, raw,
            "the diagnostic snapshot must keep the original fields"
        );
        assert_eq!(serde_json::to_value(decoded.0).unwrap()["content_index"], 2);

        value["content_index"] = json!(1);
        let decoded: ResponseEvent = serde_json::from_str(&value.to_string()).unwrap();
        assert_eq!(serde_json::to_value(decoded.0).unwrap()["content_index"], 1);
        value.as_object_mut().unwrap().remove("content_index");
        for index in [
            Value::Null,
            json!(-1),
            json!(1.5),
            json!("0"),
            json!(4294967296_u64),
        ] {
            value["summary_index"] = index;
            assert!(serde_json::from_str::<ResponseEvent>(&value.to_string()).is_err());
        }
        value.as_object_mut().unwrap().remove("summary_index");
        assert!(serde_json::from_str::<ResponseEvent>(&value.to_string()).is_err());
        value["summary_index"] = json!(0);
        value["content_index"] = Value::Null;
        assert!(serde_json::from_str::<ResponseEvent>(&value.to_string()).is_err());
    }
    let raw = json!({"type":"response.reasoning_summary_text.delta", "sequence_number":1,
        "item_id":"rs", "output_index":0, "content_index":0, "delta":"thinking"});
    assert!(serde_json::from_str::<ResponseEvent>(&raw.to_string()).is_err());

    for (raw, expected) in [
        (
            json!({"type":"response.content_part.added", "sequence_number":1,
            "item_id":"private-id", "output_index":0, "part":text("private-text")}),
            "missing field `content_index`",
        ),
        (
            json!({"type":"response.output_text.delta", "sequence_number":1,
            "item_id":"private-id", "output_index":0, "content_index":"private-index",
            "delta":"private-text"}),
            "invalid field type",
        ),
        (json!({"type":"private-event"}), "unsupported enum value"),
    ] {
        let raw = raw.to_string();
        let error = serde_json::from_str::<ResponseEvent>(&raw).err().unwrap();
        let error = crate::retry::redacted_error(
            async_openai::error::OpenAIError::JSONDeserialize(error, raw.clone()),
            "Responses",
        )
        .to_string();
        assert!(error.contains(expected), "{error}");
        if raw.contains("response.content_part.added") {
            assert!(
                error.contains("event: response.content_part.added"),
                "{error}"
            );
        }
        assert!(!error.contains("private-"), "{error}");
    }

    for arguments in [
        None,
        Some(Value::Null),
        Some(json!("")),
        Some(json!("{\"questions\":")),
    ] {
        let mut item = json!({
            "type":"function_call", "id":"fc", "call_id":"call", "name":"ask",
            "status":"in_progress"
        });
        let expected_preview = arguments
            .as_ref()
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if let Some(arguments) = arguments {
            item["arguments"] = arguments;
        }
        let raw = json!({"type":"response.output_item.added", "sequence_number":0,
            "output_index":0, "item":item})
        .to_string();
        let event: ResponseEvent = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            event.2, raw,
            "the diagnostic snapshot should keep the original event"
        );
        let mut stream = ResponsesStream::default();
        let mut events = Vec::new();
        assert!(
            stream
                .push(event.0, &mut |event| events.push(event))
                .unwrap()
                .is_none()
        );
        assert!(
            if expected_preview {
                matches!(events.as_slice(), [AgentEvent::ToolArgumentsDelta {tool,index:0,text}] if tool == "ask" && text == "{\"questions\":")
            } else {
                events.is_empty()
            },
            "starting arguments should not trigger a question or error display"
        );
    }
    for stage in ["done", "completed"] {
        let item = json!({"type":"function_call", "id":"fc", "call_id":"call",
            "name":"ask", "arguments":null, "status":"completed"});
        let value = if stage == "done" {
            json!({"type":"response.output_item.done", "sequence_number":1,
                "output_index":0, "item":item})
        } else {
            json!({"type":"response.completed", "sequence_number":2, "response":{
                "id":"fixture", "object":"response", "created_at":0, "model":"fixture",
                "status":"completed", "output":[item]
            }})
        };
        assert!(
            serde_json::from_str::<ResponseEvent>(&value.to_string()).is_err(),
            "completion events must still validate the argument type"
        );
    }
}

fn capture(target: &mut Vec<(String, bool)>) -> impl FnMut(AgentEvent) + '_ {
    |event| {
        if let AgentEvent::AssistantDelta { text, refusal } = event {
            target.push((text, refusal));
        }
    }
}

fn progress_of(push: impl FnOnce(&mut dyn FnMut(AgentEvent))) -> Option<u64> {
    let mut seen = None;
    push(&mut |event| {
        if let AgentEvent::ModelOutputProgress { output_bytes } = event {
            seen = Some(output_bytes);
        }
    });
    seen
}

#[test]
fn streaming_text_progress_and_thinking_extensions() {
    let payload = "指标完成 value";
    let whole: [&str; 1] = [payload];
    let pieces: [&str; 3] = ["指", "标完成 ", "value"];
    let mut totals = Vec::new();
    for split in [&whole[..], &pieces[..]] {
        let mut stream = ChatStream::default();
        totals.push(progress_of(|emit| {
            for piece in split {
                stream
                    .push(chat(json!({"content": piece}), None), &mut *emit)
                    .unwrap();
            }
        }));
    }
    assert_eq!(
        totals,
        [Some(payload.len() as u64), Some(payload.len() as u64)]
    );

    let mut stream = ResponsesStream::default();
    let streamed = progress_of(|emit| {
        assert!(stream.push(delta(0, 0, "answer"), emit).unwrap().is_none());
    });
    assert_eq!(streamed, Some("answer".len() as u64));
    let done = progress_of(|emit| {
        assert!(
            stream
                .push(part_done(0, 0, "answer"), emit)
                .unwrap()
                .is_none()
        );
    });
    assert_eq!(done, None);
    let completed_bytes = progress_of(|emit| {
        assert!(
            stream
                .push(
                    completed(json!([message("m", json!([text("answer")]))])),
                    emit,
                )
                .unwrap()
                .is_some()
        );
    });
    assert_eq!(completed_bytes, None);

    for field in ["reasoning_content", "reasoning", "reasoning_text"] {
        let mut stream = ChatStream::default();
        let mut thinking = String::new();
        let mut answer = String::new();
        let mut emit = |event| match event {
            AgentEvent::ThinkingDelta { text } => thinking.push_str(&text),
            AgentEvent::AssistantDelta { text, .. } => answer.push_str(&text),
            _ => {}
        };
        stream
            .push(
                chat(json!({"role":"assistant",field:"inspect more"}), None),
                &mut emit,
            )
            .unwrap();
        stream
            .push(
                chat(json!({field:" then answer","content":"done"}), Some("stop")),
                &mut emit,
            )
            .unwrap();
        let turn = into_completion_turn(stream.finish().unwrap()).unwrap();
        assert_eq!(thinking, "inspect more then answer");
        assert_eq!(answer, "done");
        assert_eq!(
            turn.message.content,
            Some(ChatCompletionRequestAssistantMessageContent::Text(
                "done".into()
            ))
        );
        assert_eq!(turn.usage, None);
    }

    let mut stream = ChatStream::default();
    let mut thinking = String::new();
    stream
        .push(
            chat(
                json!({"role":"assistant","content":"answer", "reasoning_content":"inspect",
                    "reasoning":"duplicate", "reasoning_text":"duplicate", "reasoning_opaque":"private-opaque"}),
                Some("stop"),
            ),
            &mut |event| {
                if let AgentEvent::ThinkingDelta { text } | AgentEvent::ReasoningSummaryDelta { text } = event {
                    thinking.push_str(&text);
                }
            },
        )
        .unwrap();
    assert_eq!(thinking, "inspect");
    assert!(into_completion_turn(stream.finish().unwrap()).is_ok());

    for summary in [true, false] {
        let mut stream = ResponsesStream::default();
        let mut thinking = String::new();
        let mut emit = |event| match event {
            AgentEvent::ThinkingDelta { text } => {
                assert!(!summary);
                thinking.push_str(&text);
            }
            AgentEvent::ReasoningSummaryDelta { text } => {
                assert!(summary);
                thinking.push_str(&text);
            }
            _ => {}
        };
        let kind = if summary {
            "response.reasoning_summary_text"
        } else {
            "response.reasoning_text"
        };
        let index = if summary {
            "summary_index"
        } else {
            "content_index"
        };
        stream.push(event(json!({"type":format!("{kind}.delta"),"sequence_number":1,"item_id":"r","output_index":0,index:0,"delta":"inspect"})), &mut emit).unwrap();
        stream.push(event(json!({"type":format!("{kind}.done"),"sequence_number":2,"item_id":"r","output_index":0,index:0,"text":"inspect more"})), &mut emit).unwrap();
        let reasoning = if summary {
            json!({"type":"reasoning","id":"r","status":"completed","summary":[{"type":"summary_text","text":"inspect more"}],"encrypted_content":"opaque-never-display"})
        } else {
            json!({"type":"reasoning","id":"r","status":"completed","summary":[],"content":[{"type":"reasoning_text","text":"inspect more"}],"encrypted_content":"opaque-never-display"})
        };
        stream.push(event(json!({"type":"response.output_item.done","sequence_number":3,"output_index":0,"item":reasoning})), &mut emit).unwrap();
        let turn = stream
            .push(
                completed(json!([reasoning, message("m", json!([text("answer")]))])),
                &mut emit,
            )
            .unwrap()
            .unwrap();
        assert_eq!(thinking, "inspect more");
        assert_eq!(turn.text, "answer");
    }
}

#[test]
fn streaming_chat_decoding_and_metadata_diagnostics() {
    let baseline = json!({"id":"fixture", "created":0, "model":"fixture",
        "choices":[{"index":0,"delta":{"role":"assistant","content":"OK"},"finish_reason":"stop"}]});
    let chunk = ChatChunk::decode(baseline.clone()).unwrap();
    assert_eq!(chunk.native.object, "chat.completion.chunk");
    let mut stream = ChatStream::default();
    stream.push(chunk, &mut |_| {}).unwrap();
    assert!(into_completion_turn(stream.finish().unwrap()).is_ok());
    for invalid in [Value::Null, json!([]), json!(123)] {
        let mut value = baseline.clone();
        value["object"] = invalid;
        let error = ChatChunk::decode(value).err().unwrap();
        assert_eq!(
            error.to_string(),
            "decoding Chat Completions response: invalid field type at object"
        );
    }

    let baseline = json!({"id":"fixture", "object":"chat.completion.chunk", "created":0,
        "model":"fixture", "choices":[{"index":0,"delta":{"role":"assistant"}}]});
    let mut missing = baseline.clone();
    missing.as_object_mut().unwrap().remove("created");
    let mut delta = baseline.clone();
    delta["choices"][0]["delta"] = Value::Null;
    let mut content = baseline.clone();
    content["choices"][0]["delta"]["content"] = json!({"private-field":"private-value"});
    let mut finish = baseline.clone();
    finish["choices"][0]["finish_reason"] = "private-value".into();
    let mut tier = baseline.clone();
    tier["service_tier"] = "private-value".into();
    let mut usage = baseline.clone();
    usage["usage"] = json!({"prompt_tokens":1,"completion_tokens":2});
    for (value, expected) in [
        (missing, "missing field at created"),
        (delta, "invalid field type at choices[0].delta"),
        (content, "invalid field type at choices[0].delta.content"),
        (finish, "unsupported enum value at choices[0].finish_reason"),
        (tier, "unsupported enum value at service_tier"),
        (usage, "missing field at usage.total_tokens"),
    ] {
        let error = ChatChunk::decode(value).err().unwrap();
        assert_eq!(
            error.to_string(),
            format!("decoding Chat Completions response: {expected}")
        );
        assert!(!format!("{error:?}").contains("private"));
    }
    for value in [
        json!({"error":{"code":"private-code","message":"private-message","param":"private-param"}}),
        json!({"error":"private-message"}),
    ] {
        let error = ChatChunk::decode(value).err().unwrap();
        assert_eq!(
            error.to_string(),
            "Chat Completions stream error: unrecognized error code"
        );
        assert!(!format!("{error:?}").contains("private"));
    }
    let error = ChatChunk::decode(
        json!({"error":{"code":"rate_limit_exceeded","message":"private-message"}}),
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("rate_limit_exceeded"));
    assert!(!format!("{error:?}").contains("private"));

    let error = serde_path_to_error::deserialize::<_, BTreeMap<String, u8>>(
        json!({"private-field":"private-value"}),
    )
    .err()
    .unwrap();
    let error = chat_decode_error(error);
    assert_eq!(
        error.to_string(),
        "decoding Chat Completions response: invalid field type at <field>"
    );
    assert!(!format!("{error:?}").contains("private"));

    let mut stream = ChatStream::default();
    let mut visible = Vec::new();
    stream
        .push(
            chat(json!({"role":"assistant","content":"partial"}), None),
            &mut capture(&mut visible),
        )
        .unwrap();
    let mut value = json!({"id":"fixture", "object":"chat.completion.chunk", "created":0,
        "model":"fixture", "choices":[{"index":0,"delta":{"content":"discarded"},"finish_reason":"error"}],
        "usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12}});
    value["error"] = Value::Null;
    let error = stream
        .push(
            ChatChunk::decode(value).unwrap(),
            &mut capture(&mut visible),
        )
        .err()
        .unwrap();
    assert!(error.to_string().contains("finish_reason=error"));
    assert_eq!(visible, [("partial".into(), false)]);
    let snapshot = stream.stats_snapshot();
    assert_eq!(snapshot["finish_reason"], "error");
    assert_eq!(snapshot["usage"]["prompt_tokens"], 10);
    assert!(stream.finish().is_err());
}

#[test]
fn streaming_chat_tool_aggregation_refusals_and_role_completion() {
    for field in ["content", "refusal"] {
        let mut stream = ChatStream::default();
        stream
            .push(
                chat(
                    json!({"role":"assistant",field:"Cannot help"}),
                    Some("refusal"),
                ),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(stream.stats_snapshot()["finish_reason"], "refusal");
        let turn = into_completion_turn(stream.finish().unwrap()).unwrap();
        assert!(turn.refusal);
        assert_eq!(
            turn.message.content,
            Some(ChatCompletionRequestAssistantMessageContent::Text(
                "Cannot help".into()
            ))
        );
    }
    let mut empty = ChatStream::default();
    empty
        .push(
            chat(json!({"role":"assistant"}), Some("refusal")),
            &mut |_| {},
        )
        .unwrap();
    assert!(empty.finish().and_then(into_completion_turn).is_err());

    let mut pending = ChatStream::default();
    pending
        .push(
            chat(
                json!({"role":"assistant", "tool_calls":[{"index":0,"id":"call", "type":"function",
        "function":{"name":"write","arguments":"{}"}}]}),
                None,
            ),
            &mut |_| {},
        )
        .unwrap();
    pending
        .push(
            chat(json!({"content":"Cannot help"}), Some("refusal")),
            &mut |_| {},
        )
        .unwrap();
    assert!(
        pending
            .finish()
            .err()
            .unwrap()
            .to_string()
            .contains("refusal cannot authorize tool calls")
    );

    let mut finished = ChatStream::default();
    finished
        .push(
            chat(json!({"role":"assistant","content":"done"}), Some("stop")),
            &mut |_| {},
        )
        .unwrap();
    assert!(
        finished
            .push(chat(json!({}), Some("refusal")), &mut |_| {})
            .is_err()
    );

    let mut stream = ChatStream::default();
    let mut visible = Vec::new();
    stream.push(chat(json!({"content":"before","tool_calls":[
            {"index":1,"id":"second","type":"function","function":{"name":"ba","arguments":"{\"command\":"}},
            {"index":0,"id":"first","type":"function","function":{"name":"wr","arguments":"{\"path\":"}}
        ]}), None), &mut capture(&mut visible)).unwrap();
    stream
        .push(
            chat(
                json!({"role":"assistant","tool_calls":[
                    {"index":0,"function":{"name":"ite","arguments":"\"a\",\"content\":\"b\"}"}},
                    {"index":1,"function":{"name":"sh","arguments":"\"true\"}"}}
                ]}),
                Some("tool_calls"),
            ),
            &mut capture(&mut visible),
        )
        .unwrap();
    let turn = into_completion_turn(stream.finish().unwrap()).unwrap();
    assert_eq!(visible, [("before".into(), false)]);
    let calls = turn.message.tool_calls.unwrap();
    let ChatCompletionMessageToolCalls::Function(first) = &calls[0] else {
        panic!()
    };
    let ChatCompletionMessageToolCalls::Function(second) = &calls[1] else {
        panic!()
    };
    assert_eq!((&*first.id, &*first.function.name), ("first", "write"));
    assert_eq!(first.function.arguments, r#"{"path":"a","content":"b"}"#);
    assert_eq!((&*second.id, &*second.function.name), ("second", "bash"));
    assert_eq!(second.function.arguments, r#"{"command":"true"}"#);

    let mut unfinished = ChatStream::default();
    unfinished
        .push(
            chat(json!({"role":"assistant","content":"partial"}), None),
            &mut |_| {},
        )
        .unwrap();
    assert!(
        unfinished
            .finish()
            .err()
            .unwrap()
            .to_string()
            .contains("before finish_reason")
    );
    for (delta, finish) in [
        (json!({"role":"user","content":"wrong role"}), "stop"),
        (json!({"role":"assistant","content":"truncated"}), "length"),
        (
            json!({"role":"assistant","tool_calls":[
                {"index":0,"id":"same","function":{"name":"write","arguments":"{}"}},
                {"index":1,"id":"same","function":{"name":"write","arguments":"{}"}}
            ]}),
            "tool_calls",
        ),
    ] {
        let mut stream = ChatStream::default();
        stream.push(chat(delta, Some(finish)), &mut |_| {}).unwrap();
        assert!(stream.finish().and_then(into_completion_turn).is_err());
    }
    let mut stream = ChatStream::default();
    assert!(
        stream
            .push(
                chat(
                    json!({"function_call":{"name":"write","arguments":"{}"}}),
                    None
                ),
                &mut |_| {}
            )
            .is_err()
    );

    for role in [None, Some(Value::Null)] {
        for tools in [false, true] {
            let mut delta = if tools {
                json!({"tool_calls":[{"index":0,"id":"call", "type":"function",
                    "function":{"name":"read","arguments":"{\"path\":\"probe.txt\"}"}}]})
            } else {
                json!({"content":"answer"})
            };
            if let Some(role) = &role {
                delta["role"] = role.clone();
            }
            let mut stream = ChatStream::default();
            stream.push(chat(delta, None), &mut |_| {}).unwrap();
            assert_eq!(stream.role, None);
            stream
                .push(
                    chat(json!({}), Some(if tools { "tool_calls" } else { "stop" })),
                    &mut |_| {},
                )
                .unwrap();
            let response = stream.finish().unwrap();
            assert_eq!(response.choices[0].message.role, Role::Assistant);
            let turn = into_completion_turn(response).unwrap();
            assert_eq!(turn.message.tool_calls.is_some(), tools);
        }
    }

    for (role, finish) in [
        (None, None),
        (None, Some("length")),
        (Some("user"), Some("stop")),
    ] {
        let mut stream = ChatStream::default();
        stream
            .push(chat(json!({"content":"partial"}), None), &mut |_| {})
            .unwrap();
        let delta = role.map_or_else(|| json!({}), |role| json!({"role":role}));
        stream.push(chat(delta, finish), &mut |_| {}).unwrap();
        assert!(stream.finish().and_then(into_completion_turn).is_err());
    }
    let mut empty = ChatStream::default();
    empty
        .push(chat(json!({}), Some("stop")), &mut |_| {})
        .unwrap();
    assert!(empty.finish().and_then(into_completion_turn).is_err());
    let mut conflicting = ChatStream::default();
    conflicting
        .push(chat(json!({"role":"assistant"}), None), &mut |_| {})
        .unwrap();
    assert!(
        conflicting
            .push(
                chat(json!({"role":"user","content":"wrong"}), Some("stop")),
                &mut |_| {}
            )
            .is_err()
    );

    let mut stream = ChatStream::default();
    let mut visible = Vec::new();
    stream
        .push(
            chat(json!({"role":"assistant","refusal":"no"}), None),
            &mut capture(&mut visible),
        )
        .unwrap();
    stream
        .push(
            chat(json!({"content":"yes"}), Some("stop")),
            &mut capture(&mut visible),
        )
        .unwrap();
    stream
        .push(
            usage_chunk(json!({"prompt_tokens":10,"completion_tokens":2,"total_tokens":12})),
            &mut capture(&mut visible),
        )
        .unwrap();
    stream
        .push(
            usage_chunk(
                json!({"prompt_tokens":12000,"completion_tokens":300,"total_tokens":12300,"prompt_tokens_details":{"cached_tokens":40}}),
            ),
            &mut capture(&mut visible),
        )
        .unwrap();
    let turn = into_completion_turn(stream.finish().unwrap()).unwrap();
    assert_eq!(
        turn.message.content,
        Some(ChatCompletionRequestAssistantMessageContent::Text(
            "yes".into()
        ))
    );
    assert!(!turn.refusal);
    assert_eq!(
        turn.usage,
        Some(TokenUsage {
            input_tokens: 12000,
            output_tokens: 300,
            cache_write_tokens: None,
            cached_tokens: Some(40),
            reasoning_tokens: None,
        })
    );
    assert_eq!(visible, [("no".into(), true), ("yes".into(), false)]);
}

#[test]
fn streaming_chat_folds_deepseek_cache_split_into_cached_tokens() {
    for (usage, cached_tokens) in [
        // The details field is optional; the top-level split alone carries the cache read.
        (
            json!({"prompt_tokens":100,"completion_tokens":5,"total_tokens":105,"prompt_cache_hit_tokens":80,"prompt_cache_miss_tokens":20}),
            Some(80),
        ),
        // `prompt_tokens` equals hit + miss, so a lone miss count still yields the hit count.
        (
            json!({"prompt_tokens":100,"completion_tokens":5,"total_tokens":105,"prompt_cache_miss_tokens":20}),
            Some(80),
        ),
        // The details field stays authoritative when both shapes are present.
        (
            json!({"prompt_tokens":100,"completion_tokens":5,"total_tokens":105,"prompt_tokens_details":{"cached_tokens":70},"prompt_cache_hit_tokens":80}),
            Some(70),
        ),
        // Nothing reported and a miss count larger than the prompt both stay unknown.
        (
            json!({"prompt_tokens":100,"completion_tokens":5,"total_tokens":105}),
            None,
        ),
        (
            json!({"prompt_tokens":100,"completion_tokens":5,"total_tokens":105,"prompt_cache_miss_tokens":101}),
            None,
        ),
    ] {
        let chunk = usage_chunk(usage);
        assert_eq!(
            chunk
                .native
                .usage
                .unwrap()
                .prompt_tokens_details
                .and_then(|details| details.cached_tokens),
            cached_tokens
        );
    }
}

#[test]
fn streaming_responses_ordering_and_completed_turn_flags() {
    let usage = json!({
        "input_tokens":12000, "output_tokens":300, "total_tokens":12300,
        "input_tokens_details":{"cached_tokens":40},
        "output_tokens_details":{"reasoning_tokens":50}
    });
    let mut stream = ResponsesStream::default();
    let turn = stream
        .push(
            completed_with(json!([message("m", json!([text("answer")]))]), Some(usage)),
            &mut |_| {},
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        turn.usage,
        Some(TokenUsage {
            input_tokens: 12000,
            output_tokens: 300,
            cache_write_tokens: None,
            cached_tokens: Some(40),
            reasoning_tokens: Some(50),
        })
    );
    assert!(!turn.refusal);

    let refusal = json!([{"type":"refusal","refusal":"cannot"}]);
    let mut stream = ResponsesStream::default();
    let turn = stream
        .push(completed(json!([message("m", refusal)])), &mut |_| {})
        .unwrap()
        .unwrap();
    assert!(turn.refusal);
    assert_eq!(turn.usage, None);

    let mut stream = ResponsesStream::default();
    let turn = stream
        .push(
            completed(json!([message(
                "m",
                json!([{"type":"refusal","refusal":"cannot"}, text("answer")])
            )])),
            &mut |_| {},
        )
        .unwrap()
        .unwrap();
    assert!(!turn.refusal);

    let mut stream = ResponsesStream::default();
    let mut visible = Vec::new();
    stream
        .push(delta(1, 0, "C"), &mut capture(&mut visible))
        .unwrap();
    stream
        .push(delta(0, 1, "B"), &mut capture(&mut visible))
        .unwrap();
    assert!(visible.is_empty());
    stream
        .push(delta(0, 0, "A"), &mut capture(&mut visible))
        .unwrap();
    assert_eq!(visible, [("A".into(), false)]);
    stream
        .push(part_done(0, 0, "A"), &mut capture(&mut visible))
        .unwrap();
    assert_eq!(visible, [("A".into(), false), ("B".into(), false)]);
    stream
        .push(
            event(
                json!({"type":"response.output_item.done","sequence_number":3,
            "output_index":0,"item":message("first", json!([text("A"),text("B")]))}),
            ),
            &mut capture(&mut visible),
        )
        .unwrap();
    assert_eq!(
        visible,
        [
            ("A".into(), false),
            ("B".into(), false),
            ("C".into(), false)
        ]
    );
    let turn = stream
        .push(
            completed(json!([
                message("first", json!([text("A"), text("B")])),
                message("second", json!([text("C")]))
            ])),
            &mut capture(&mut visible),
        )
        .unwrap()
        .unwrap();
    assert_eq!(turn.text, "ABC");
    assert!(!turn.has_calls);
    assert_eq!(visible.len(), 3);

    let mut stream = ResponsesStream::default();
    let mut visible = Vec::new();
    stream
        .push(delta(0, 0, "A"), &mut capture(&mut visible))
        .unwrap();
    stream
        .push(delta(0, 1, "C"), &mut capture(&mut visible))
        .unwrap();
    stream
        .push(part_done(0, 0, "AB"), &mut capture(&mut visible))
        .unwrap();
    assert_eq!(visible, [("A".into(), false)]);
    stream
        .push(
            completed(json!([message("m", json!([text("AB"), text("C")]))])),
            &mut capture(&mut visible),
        )
        .unwrap();
    assert_eq!(visible, [("A".into(), false), ("BC".into(), false)]);

    for (parts, expected, refusal) in [
        (json!([text("whole")]), "whole", false),
        (
            json!([{"type":"refusal","refusal":"cannot"}]),
            "cannot",
            true,
        ),
        (
            json!([{"type":"refusal","refusal":"cannot"},text("answer")]),
            "answer",
            false,
        ),
    ] {
        let mut stream = ResponsesStream::default();
        let mut visible = Vec::new();
        let turn = stream
            .push(
                completed(json!([message("m", parts)])),
                &mut capture(&mut visible),
            )
            .unwrap()
            .unwrap();
        assert_eq!(turn.text, expected);
        assert_eq!(visible, [(expected.into(), refusal)]);
    }

    for output in [
        json!([message("m", json!([text("different")])),
                {"type":"function_call","id":"fc","call_id":"call","name":"write","arguments":"{}"}]),
        json!([message("m", json!([text("partial-tail")])),
                {"type":"function_call","id":"fc","call_id":"","name":"write","arguments":"{}"}]),
    ] {
        let mut stream = ResponsesStream::default();
        let mut visible = Vec::new();
        stream
            .push(delta(0, 0, "partial"), &mut capture(&mut visible))
            .unwrap();
        assert!(
            stream
                .push(completed(output), &mut capture(&mut visible))
                .is_err()
        );
        assert_eq!(visible, [("partial".into(), false)]);
    }

    let mut stream = ResponsesStream::default();
    let mut visible = Vec::new();
    for value in [
        json!({"type":"response.function_call_arguments.delta","sequence_number":1,
                "item_id":"fc","output_index":0,"delta":"{}"}),
        json!({"type":"response.function_call_arguments.done","sequence_number":2,
                "item_id":"fc","output_index":0,"arguments":"{}","name":"write"}),
    ] {
        assert!(
            stream
                .push(event(value), &mut capture(&mut visible))
                .unwrap()
                .is_none()
        );
    }
    assert!(visible.is_empty());
    let turn = stream
        .push(
            completed(json!([
                {"type":"function_call","id":"fc","call_id":"call","name":"write","arguments":"{}"},
                message("m", json!([text("tool preface")]))
            ])),
            &mut capture(&mut visible),
        )
        .unwrap()
        .unwrap();
    assert!(turn.has_calls);
    assert_eq!(turn.text, "tool preface");
    assert_eq!(visible, [("tool preface".into(), false)]);
}

#[test]
fn streaming_responses_failure_and_incomplete_diagnostics() {
    let private = "private-provider-body fixture-key https://private.invalid/\u{1b}[31m";
    for kind in ["response.failed", "error"] {
        for code in [
            "invalid_request",
            "invalid_request_error",
            "server_error",
            "rate_limit_exceeded",
            "invalid_prompt",
        ] {
            let failure = if kind == "error" {
                event(json!({"type":kind,"sequence_number":1,
                        "code":code,"message":private,"param":private}))
            } else {
                terminal_response(
                    kind,
                    json!({"error":{
                        "code":code,"message":private,"param":private
                    }}),
                )
            };
            let error = ResponsesStream::default()
                .push(failure, &mut |_| panic!("failure must not emit output"))
                .err()
                .unwrap();
            let diagnostic = format!("{error:#}\n{error:?}");
            assert!(diagnostic.contains(if kind == "error" { "error event" } else { kind }));
            assert!(diagnostic.contains(code));
            if code.starts_with("invalid_request") {
                assert!(diagnostic.contains("reasoning.effort"));
                assert!(diagnostic.contains("/effort low"));
                assert!(diagnostic.contains("request options"));
            }
            for secret in ["private-provider-body", "fixture-key", "https://", "\u{1b}"] {
                assert!(!diagnostic.contains(secret));
            }
        }
    }

    for kind in ["response.failed", "error"] {
        for code in [
            Some("private-code fixture-key https://private.invalid/"),
            Some("invalid_request\nprivate-suffix"),
            Some("server_error-private-suffix"),
            Some(""),
            None,
        ] {
            let private = "private-message fixture-key https://private.invalid/";
            let failure = if kind == "error" {
                event(json!({"type":kind,"sequence_number":1,
                        "code":code,"message":private,"param":"private-param"}))
            } else {
                let error = code.map(|code| json!({"code":code,"message":private}));
                terminal_response(kind, json!({"error":error}))
            };
            let error = ResponsesStream::default()
                .push(failure, &mut |_| panic!("failure must not emit output"))
                .err()
                .unwrap();
            let diagnostic = format!("{error:#}\n{error:?}");
            assert!(diagnostic.contains(if kind == "error" { "error event" } else { kind }));
            for secret in [
                "private-code",
                "private-suffix",
                "private-message",
                "private-param",
                "fixture-key",
                "https://",
                "invalid_request",
                "server_error",
            ] {
                assert!(!diagnostic.contains(secret));
            }
        }
    }
    for failure in [
        terminal_response("response.failed", json!({})),
        event(json!({"type":"error","sequence_number":1,"message":"private-message"})),
    ] {
        assert!(
            ResponsesStream::default()
                .push(failure, &mut |_| {})
                .is_err()
        );
    }

    for reason in [
        "max_output_tokens",
        "content_filter",
        "private-reason fixture-key https://private.invalid/",
        "max_output_tokens\nprivate-suffix",
        "content_filter-private-suffix",
        "",
    ] {
        let error = ResponsesStream::default()
            .push(
                terminal_response(
                    "response.incomplete",
                    json!({
                        "incomplete_details":{"reason":reason},
                        "error":{"code":"private-code","message":"private-message"}
                    }),
                ),
                &mut |_| panic!("incomplete response must not emit output"),
            )
            .err()
            .unwrap();
        let diagnostic = format!("{error:#}\n{error:?}");
        assert!(diagnostic.contains("response.incomplete"));
        if matches!(reason, "max_output_tokens" | "content_filter") {
            assert!(diagnostic.contains(reason));
        } else {
            assert!(!diagnostic.contains("max_output_tokens"));
            assert!(!diagnostic.contains("content_filter"));
            if !reason.is_empty() {
                assert!(!diagnostic.contains(reason));
            }
        }
        for secret in ["private-", "fixture-key", "https://"] {
            assert!(!diagnostic.contains(secret));
        }
    }
    for details in [json!({}), json!({"incomplete_details":null})] {
        let error = ResponsesStream::default()
            .push(
                terminal_response("response.incomplete", details),
                &mut |_| {},
            )
            .err()
            .unwrap();
        assert!(error.to_string().contains("response.incomplete"));
    }

    let output = json!([
        message("m", json!([text("partial-uncommitted-tail")])),
        {"type":"function_call","id":"fc","call_id":"call","name":"write","arguments":"{}"}
    ]);
    for (failure, label) in [
        (
            terminal_response("response.failed", json!({"output":output})),
            "response.failed",
        ),
        (
            terminal_response("response.incomplete", json!({"output":output})),
            "response.incomplete",
        ),
        (
            event(json!({"type":"error","sequence_number":3,"message":"private-message"})),
            "error event",
        ),
    ] {
        let mut stream = ResponsesStream::default();
        let mut visible = Vec::new();
        assert!(
            stream
                .push(delta(0, 0, "partial"), &mut capture(&mut visible))
                .unwrap()
                .is_none()
        );
        assert!(
            stream
                .push(
                    event(json!({
                        "type":"response.output_item.done","sequence_number":2,"output_index":1,
                        "item":{"type":"function_call","id":"fc","call_id":"call",
                            "name":"write","arguments":"{}"}
                    })),
                    &mut capture(&mut visible)
                )
                .unwrap()
                .is_none()
        );
        let error = stream
            .push(failure, &mut capture(&mut visible))
            .err()
            .unwrap();
        let diagnostic = error.to_string();
        assert!(diagnostic.contains(label));
        for other in ["response.failed", "response.incomplete", "error event"] {
            if other != label {
                assert!(!diagnostic.contains(other));
            }
        }
        assert!(!diagnostic.contains("private-message"));
        assert_eq!(visible, [("partial".into(), false)]);
    }
}
