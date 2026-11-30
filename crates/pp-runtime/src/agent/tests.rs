use super::turn::apply_todo_change;
use super::*;
use pp_test_support::CapturedRequest;
use serde_json::{Value, json};

mod eval_cases;
mod hook_cases;
mod hook_permission_cases;
mod input_tool_cases;
mod model_role_cases;
mod plan_model_cases;
mod refresh_cases;
mod runtime_model_cases;
mod session_task_cases;
mod tree_todo_cases;
mod turn_input_cases;

/// The fourth argument is the body of the user-level `hooks.yml`; an empty string means the file is not written.
pub(super) fn runtime_input_agent(
    dir: &std::path::Path,
    protocol: &str,
    address: &str,
    hooks: &str,
) -> Agent {
    let hooks = (!hooks.is_empty()).then_some(hooks);
    runtime_agent(dir, protocol, address, "", hooks)
}

/// Variant that appends a body to `settings.yml`: tests old config migration and plain settings fields.
pub(super) fn runtime_settings_agent(
    dir: &std::path::Path,
    protocol: &str,
    address: &str,
    settings_extra: &str,
) -> Agent {
    runtime_agent(dir, protocol, address, settings_extra, None)
}

/// Constructor for cases that need both a settings body and a hooks body (for example approvals plus hooks).
pub(super) fn runtime_agent(
    dir: &std::path::Path,
    protocol: &str,
    address: &str,
    settings_extra: &str,
    hooks: Option<&str>,
) -> Agent {
    let settings = dir.join("settings.yml");
    let models = dir.join("models.yml");
    std::fs::write(
        &settings,
        format!("# test settings\nrate_limit_retry_budget_seconds: 0\n{settings_extra}"),
    )
    .unwrap();
    if let Some(hooks) = hooks {
        std::fs::write(dir.join("hooks.yml"), hooks).unwrap();
    }
    let model = json!({"model":"one"});
    std::fs::write(
        &models,
        json!({"providers":{"fixture": {
            "api_key":"fixture-key",
            "protocol":protocol,
            "base_url":format!("http://{address}/v1"),
            "models":{"one":model}
        }}})
        .to_string(),
    )
    .unwrap();
    Agent::new(
        ModelCatalog::from_files(&settings, &models).unwrap(),
        Tools::new(dir.to_owned(), EditMode::Replace).unwrap(),
        dir.join("sessions"),
    )
    .unwrap()
}

/// Test-built Agents write only to the stats database inside the temporary workspace, never to the developer's real `~/.pp/stats`.
#[test]
fn test_constructor_keeps_statistics_inside_the_session_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let agent = runtime_input_agent(dir.path(), "completion", "127.0.0.1:1", "");
    let stats = agent.journal.stats_database().to_owned();
    assert_eq!(stats, dir.path().join("sessions/.stats/stats.db"));
    let context = agent.journal.stats_context(
        &Metadata {
            role_route: None,
            cwd: agent.tools.cwd(),
            model_reference: &agent.current_model.reference,
            think_level: agent.think_level,
            edit_mode: agent.tools.edit_mode(),
            tool_limits: agent.tools.limits,
            base_system: &agent.base_system,
            prompt_source: agent.prompt_source.as_ref(),
        },
        "task",
        &[],
    );
    assert_eq!(context.database, stats);
    if let Ok(production) = pp_stats::database_path() {
        assert_ne!(
            production, stats,
            "test Agents must not write the real stats database; isolation comes from Agent::new's temporary paths"
        );
    }
}

// --- shared Plan-mode test fixtures (plan_review / plan_workflow) ---
pub(super) const PLAN_CONTENT: &str =
    "# Create hello\n\n- [ ] Create hello.txt and read back hello.\n";

pub(super) const ORIGIN: &str = "ORIGIN-MARKER create hello with newline question";

pub(super) const EXPLORATION: &str = "EXPLORATION-MARKER planning chat";

pub(super) fn seed_session(agent: &mut Agent, user: &str) {
    // A real task appends the user message natively before the journal
    // records the projection and state.
    super::append_user_to(&mut agent.session, user);
    agent
        .session
        .set_tools(agent.tools.all_definitions(agent.workflow.mode));
    let metadata = Metadata {
        role_route: None,
        cwd: agent.tools.cwd(),
        model_reference: &agent.current_model.reference,
        think_level: agent.think_level,
        edit_mode: agent.tools.edit_mode(),
        tool_limits: agent.tools.limits,
        base_system: &agent.base_system,
        prompt_source: agent.prompt_source.as_ref(),
    };
    agent
        .journal
        .sent(
            &metadata,
            (&agent.session).into(),
            &agent.workflow,
            Some(user),
            None,
        )
        .unwrap();
}

pub(super) fn plan_workflow(
    content: &str,
    origin: &str,
    status: pp_core::plan::PlanStatus,
) -> pp_core::plan::WorkflowState {
    let mut document = pp_core::plan::PlanDocument::new().unwrap();
    if !content.is_empty() {
        document.revision = 1;
        document.title = "Create hello".into();
        document.content = content.into();
    }
    document.origin_prompt = origin.into();
    document.status = status;
    // Legacy session semantics: no AI file name, located under Plans, falling back to the <id>.md path.
    document.location = pp_core::plan::PlanLocation::Plans;
    pp_core::plan::WorkflowState {
        mode: pp_core::plan::WorkMode::Plan,
        plan: Some(document),
        review: None,
        ..Default::default()
    }
}

pub(super) fn write_plan_file(agent: &Agent, content: &str) {
    let document = agent.workflow.plan.as_ref().unwrap();
    let path = agent
        .tools
        .cwd()
        .join(document.path().expect("fixture plan has a saved path"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// Latest persisted workflow record, read directly from the JSONL journal
/// without taking the session's exclusive flock (the agent holds it).
pub(super) fn journal_workflow(dir: &std::path::Path, id: &str) -> pp_core::plan::WorkflowState {
    let path = super::persistence::session_file_path(&dir.join("sessions"), id);
    let text = crate::agent::persistence::tests::read_log(&path);
    let mut latest = None;
    for line in text.lines() {
        let record: serde_json::Value = serde_json::from_str(line).unwrap();
        if matches!(
            record["customType"].as_str(),
            Some("pp.workflow" | "pp.session_state")
        ) {
            latest = Some(serde_json::from_value(record["data"]["workflow"].clone()).unwrap());
        }
    }
    latest.expect("workflow record persisted")
}

/// Error text for result types without a `Debug` implementation.
pub(super) fn err_message<T>(result: Result<T>) -> String {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(error) => error.to_string(),
    }
}

pub(super) fn sse_stream(request: CapturedRequest, events: &[Value]) {
    let mut stream = request.start_sse().unwrap();
    for event in events {
        match event {
            Value::String(text) => stream.frame(text).unwrap(),
            event => stream.event(event).unwrap(),
        }
    }
    stream.finish();
}

pub(super) fn completion_stream(request: CapturedRequest, message: Value, finish: &str) {
    let chunk = |delta: Value, finish: Option<&str>| {
        json!({
            "id":"chatcmpl-fixture", "object":"chat.completion.chunk",
            "created":1, "model":"one",
            "choices":[{"index":0,"delta":delta,"finish_reason":finish}]
        })
    };
    sse_stream(
        request,
        &[
            chunk(message, None),
            chunk(json!({}), Some(finish)),
            Value::String("[DONE]".into()),
        ],
    );
}

/// `emit_part_done` covers both server shapes: the reviewer fixture omits
/// `response.content_part.done`, while the chat fixture sends it.
pub(super) fn response_stream(request: CapturedRequest, output: &[Value], emit_part_done: bool) {
    let mut events = Vec::new();
    let mut sequence = 0u64;
    for (output_index, item) in output.iter().enumerate() {
        if let Some(parts) = item["content"].as_array() {
            for (content_index, part) in parts.iter().enumerate() {
                let (event_type, text) = match part["type"].as_str() {
                    Some("output_text") => ("response.output_text.delta", part["text"].as_str()),
                    Some("refusal") => ("response.refusal.delta", part["refusal"].as_str()),
                    _ => continue,
                };
                events.push(json!({
                    "type":event_type, "sequence_number":sequence,
                    "item_id":item["id"], "output_index":output_index,
                    "content_index":content_index, "delta":text.unwrap(),
                    "logprobs":[]
                }));
                sequence += 1;
                if emit_part_done {
                    events.push(json!({
                        "type":"response.content_part.done", "sequence_number":sequence,
                        "item_id":item["id"], "output_index":output_index,
                        "content_index":content_index, "part":part
                    }));
                    sequence += 1;
                }
            }
        }
        events.push(json!({
            "type":"response.output_item.done", "sequence_number":sequence,
            "output_index":output_index, "item":item
        }));
        sequence += 1;
    }
    events.push(json!({
        "type":"response.completed", "sequence_number":sequence,
        "response":{
            "id":"resp-fixture", "object":"response", "created_at":1,
            "model":"one", "status":"completed", "output":output
        }
    }));
    sse_stream(request, &events);
}

pub(super) fn final_for(
    protocol: &str,
    request: CapturedRequest,
    text: &str,
    emit_part_done: bool,
) {
    match protocol {
        "completion" => {
            completion_stream(request, json!({"role":"assistant","content":text}), "stop")
        }
        _ => response_stream(
            request,
            std::slice::from_ref(&json!({
                "type":"message", "id":"msg-final", "role":"assistant",
                "phase":"final_answer", "status":"completed",
                "content":[{"type":"output_text","text":text,
                            "annotations":[],"logprobs":null}]
            })),
            emit_part_done,
        ),
    }
}

pub(super) fn tool_call_for(protocol: &str, request: CapturedRequest, name: &str, arguments: &str) {
    match protocol {
        "completion" => completion_stream(
            request,
            json!({"role":"assistant","content":null,"tool_calls":[{
                "id":"call-1", "type":"function", "index":0,
                "function":{"name":name,"arguments":arguments}
            }]}),
            "tool_calls",
        ),
        _ => response_stream(
            request,
            std::slice::from_ref(&json!({
                "type":"function_call", "id":"fc-1", "call_id":"call-1",
                "name":name, "arguments":arguments, "status":"completed"
            })),
            true,
        ),
    }
}

/// Multiple tool calls in one turn: call IDs are call-1..call-N in order.
pub(super) fn tool_batch_for(protocol: &str, request: CapturedRequest, calls: &[(&str, &str)]) {
    match protocol {
        "completion" => completion_stream(
            request,
            json!({"role":"assistant","content":null,"tool_calls":calls.iter().enumerate().map(
                |(index, (name, arguments))| json!({
                    "id": format!("call-{index}", index = index + 1),
                    "type":"function", "index": index,
                    "function":{"name":name,"arguments":arguments}
                })
            ).collect::<Vec<_>>()}),
            "tool_calls",
        ),
        _ => response_stream(
            request,
            &calls
                .iter()
                .enumerate()
                .map(|(index, (name, arguments))| {
                    json!({
                        "type": "function_call", "id": format!("fc-{index}", index = index + 1),
                        "call_id": format!("call-{index}", index = index + 1),
                        "name": name, "arguments": arguments, "status": "completed"
                    })
                })
                .collect::<Vec<_>>(),
            true,
        ),
    }
}

fn message_text(item: &Value) -> String {
    match &item["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|part| match part["type"].as_str().unwrap() {
                "input_text" | "output_text" => part["text"].as_str().unwrap(),
                other => panic!("unexpected content type {other}"),
            })
            .collect(),
        content => panic!("unexpected message content {content}"),
    }
}

pub(super) fn user_messages(protocol: &str, body: &Value) -> Vec<String> {
    let entries = match protocol {
        "completion" => body["messages"].as_array().unwrap(),
        _ => body["input"].as_array().unwrap(),
    };
    entries
        .iter()
        .filter(|entry| entry["role"] == "user")
        .map(message_text)
        .collect()
}

fn seed_exchange(agent: &mut Agent, user: &str, assistant: &str) {
    agent.append_user(user);
    match &mut agent.session {
        Session::Completion(request) => {
            request.messages.push(ChatCompletionRequestMessage::Assistant(
                async_openai::types::chat::ChatCompletionRequestAssistantMessage {
                    content: Some(
                        async_openai::types::chat::ChatCompletionRequestAssistantMessageContent::Text(
                            assistant.into(),
                        ),
                    ),
                    ..Default::default()
                },
            ));
        }
        Session::Response(request) => {
            response_input(request).push(InputItem::EasyMessage(EasyInputMessage {
                role: Role::Assistant,
                content: assistant.into(),
                ..Default::default()
            }));
        }
    }
}
