use super::*;

#[test]
fn argument_previews_require_consistent_ids_and_complete_names() {
    let mut previews = Vec::new();
    let mut output = 0;
    let mut collect = |event| match event {
        AgentEvent::ToolArgumentsDelta { tool, index, text } => previews.push((tool, index, text)),
        AgentEvent::ModelOutputProgress { output_bytes } => output = output_bytes,
        _ => {}
    };
    let mut chunks = ChatStream::default();
    for delta in [
        json!({"index":0,"function":{"name":"bash","arguments":"{\"action\":"}}),
        json!({"index":0,"function":{"name":"_task","arguments":"\"stop\""}}),
        json!({"index":1,"function":{"name":"mcp__external__call","arguments":"{}"}}),
    ] {
        chunks
            .push(chat(json!({"tool_calls":[delta]}), None), &mut collect)
            .unwrap();
    }
    let mut stream = ResponsesStream::default();
    let added = |index, id, name| {
        event(
            json!({"type":"response.output_item.added","sequence_number":2,
        "output_index":index,"item":{"type":"function_call","id":id,"call_id":"call","name":name,"arguments":""}}),
        )
    };
    for chunk in [
        arguments_delta("fc", 2, "abc"),
        added(2, "fc", "eval"),
        arguments_delta("other", 2, "xx"),
        arguments_delta("fc", 2, "def"),
        added(3, "foreign", "mcp__server__echo"),
        arguments_delta("foreign", 3, "{}"),
        arguments_delta("bad", 4, "yy"),
        added(4, "other", "write"),
    ] {
        stream.push(chunk, &mut collect).unwrap();
    }
    assert_eq!(output, 12);
    assert_eq!(
        previews,
        vec![
            ("bash_task".into(), 0, "{\"action\":\"stop\"".into()),
            ("eval".into(), 2, "abc".into()),
            ("eval".into(), 2, "def".into())
        ]
    );
}
