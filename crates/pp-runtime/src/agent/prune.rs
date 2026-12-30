//! Cache-friendly deferred batch pruning layer: when the context watermark threshold is reached or a `ContextOverflow`
//! occurs, drop early verbose tool output, historical image payloads and Responses reasoning items of finished turns in
//! one pass, while keeping history strictly append-only the rest of the time to protect the prompt cache.

use super::{
    Agent, Session,
    context::{completion_boundaries, response_boundaries},
    tool_images,
    turn::response_input,
};
use anyhow::Result;
use async_openai::types::{chat as c, responses as r};
use serde_json::{Value, json};
use std::collections::HashMap;

/// Number of recent complete exchanges kept on a regular watermark trigger.
const PRUNE_KEEP_EXCHANGES: usize = 6;
/// Number of recent complete exchanges kept during emergency over-window pruning.
const AGGRESSIVE_KEEP_EXCHANGES: usize = 2;
/// Number of recent complete exchanges whose historical images are kept (older images become placeholders).
pub(super) const IMAGE_KEEP_EXCHANGES: usize = 2;
/// Only old tool output above this byte count is pruned; small output stays as is so the trade is not a loss.
const MIN_PRUNE_OUTPUT_BYTES: usize = 2048;
/// Idempotency marker: an already pruned stub is not processed again.
const PRUNED_OUTPUT_MARKER: &str = "[Pruned tool output:";
/// Text placeholder left after an old image is removed.
const IMAGE_OMITTED_PLACEHOLDER: &str = "[Image omitted; re-read if needed]";

struct CallHint<'a> {
    tool: &'a str,
    arguments: &'a str,
    parsed: Option<Option<String>>,
}

impl<'a> CallHint<'a> {
    fn new(tool: &'a str, arguments: &'a str) -> Self {
        Self {
            tool,
            arguments,
            parsed: None,
        }
    }

    fn target(&mut self) -> Option<&str> {
        let arguments = self.arguments;
        self.parsed
            .get_or_insert_with(|| extract_target_hint(arguments))
            .as_deref()
    }
}

fn extract_target_hint(arguments: &str) -> Option<String> {
    let val: Value = serde_json::from_str(arguments).ok()?;
    for key in ["path", "command", "pattern", "query", "url", "action"] {
        if let Some(s) = val.get(key).and_then(Value::as_str)
            && !s.trim().is_empty()
        {
            let trimmed = s.trim();
            let mut end = trimmed.len().min(80);
            while end > 0 && !trimmed.is_char_boundary(end) {
                end -= 1;
            }
            return Some(trimmed[..end].to_owned());
        }
    }
    None
}

fn boundary_cutoff(boundaries: &[usize], keep_exchanges: usize) -> usize {
    if boundaries.len() > keep_exchanges {
        boundaries[boundaries.len() - keep_exchanges - 1]
    } else {
        0
    }
}

#[derive(serde::Deserialize)]
struct PruneArtifactMeta {
    #[serde(default)]
    uri: Option<String>,
}

/// Lightweight metadata extractor for oversized tool outputs: validates full JSON syntax while
/// letting serde skip huge `content`/`output` payloads without constructing a `Value` DOM.
#[derive(serde::Deserialize)]
struct PruneOutputMeta {
    #[serde(default)]
    ok: Option<bool>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    artifact: Option<PruneArtifactMeta>,
}

/// Compress oversized old tool output into a lightweight stub, keeping `ok`, the tool name, the path/command and the `artifact://` reference.
fn prune_tool_output_text(raw: &str, hint: Option<&mut CallHint<'_>>) -> Option<String> {
    if raw.len() < MIN_PRUNE_OUTPUT_BYTES || raw.contains(PRUNED_OUTPUT_MARKER) {
        return None;
    }
    let parsed = serde_json::from_str::<PruneOutputMeta>(raw).ok();
    let artifact_uri = parsed
        .as_ref()
        .and_then(|v| v.artifact.as_ref())
        .and_then(|a| a.uri.as_deref());
    let source = parsed.as_ref().and_then(|v| v.source.as_deref());
    let mut note = format!("{PRUNED_OUTPUT_MARKER} {} bytes", raw.len());
    if let Some(hint) = hint {
        note.push_str("; tool=");
        note.push_str(hint.tool);
        if let Some(target) = hint.target() {
            note.push_str(" (");
            note.push_str(target);
            note.push(')');
        }
    }
    if let Some(src) = source {
        note.push_str("; source=");
        note.push_str(src);
    }
    if let Some(uri) = artifact_uri {
        note.push_str("; full output saved at ");
        note.push_str(uri);
    }
    note.push_str(". Re-read or re-run if needed.]");

    let replacement = if let Some(val) = parsed.as_ref() {
        let ok = val.ok.unwrap_or(true);
        let mut obj = serde_json::Map::new();
        obj.insert("ok".into(), Value::Bool(ok));
        obj.insert("pruned".into(), Value::Bool(true));
        obj.insert("original_bytes".into(), json!(raw.len()));
        if let Some(kind) = val.kind.as_deref() {
            obj.insert("kind".into(), Value::String(kind.to_owned()));
        }
        if let Some(src) = source {
            obj.insert("source".into(), Value::String(src.to_owned()));
        }
        if let Some(uri) = artifact_uri {
            obj.insert("artifact".into(), json!({"uri": uri}));
        }
        obj.insert("content".into(), Value::String(note));
        Value::Object(obj).to_string()
    } else {
        note
    };
    (replacement.len() < raw.len()).then_some(replacement)
}

fn strip_response_image_parts(parts: &mut [r::InputContent]) -> bool {
    let mut changed = false;
    for part in parts.iter_mut() {
        if matches!(part, r::InputContent::InputImage(_)) {
            *part = r::InputContent::InputText(r::InputTextContent {
                text: IMAGE_OMITTED_PLACEHOLDER.into(),
                prompt_cache_breakpoint: None,
            });
            changed = true;
        }
    }
    changed
}

fn omit_function_output_images(parts: &[r::InputContent]) -> Option<String> {
    if !parts
        .iter()
        .any(|p| matches!(p, r::InputContent::InputImage(_)))
    {
        return None;
    }
    let mut text = String::new();
    for part in parts {
        if let r::InputContent::InputText(t) = part {
            text.push_str(&t.text);
        }
    }
    if let Ok(mut val) = serde_json::from_str::<Value>(&text)
        && let Some(obj) = val.as_object_mut()
    {
        let summary = obj
            .get("content")
            .and_then(Value::as_str)
            .and_then(|s| s.lines().next())
            .unwrap_or("Image");
        obj.insert(
            "content".into(),
            Value::String(format!("{summary}\n{IMAGE_OMITTED_PLACEHOLDER}")),
        );
        obj.insert("image_omitted".into(), Value::Bool(true));
        return Some(val.to_string());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(IMAGE_OMITTED_PLACEHOLDER);
    Some(text)
}

fn retain_skipping_indices<T>(items: &mut Vec<T>, remove_indices: &[usize]) {
    if remove_indices.is_empty() {
        return;
    }
    let mut pos = 0usize;
    let mut next_drop = remove_indices.iter().copied().peekable();
    items.retain(|_| {
        let drop = next_drop.peek() == Some(&pos);
        if drop {
            next_drop.next();
        }
        pos += 1;
        !drop
    });
}

fn has_completion_prune_candidate(
    request: &c::CreateChatCompletionRequest,
    aggressive: bool,
) -> bool {
    let Ok(boundaries) = completion_boundaries(&request.messages) else {
        return false;
    };
    let keep = if aggressive {
        AGGRESSIVE_KEEP_EXCHANGES
    } else {
        PRUNE_KEEP_EXCHANGES
    };
    let tool_cutoff = boundary_cutoff(&boundaries, keep);
    let image_cutoff = boundary_cutoff(&boundaries, IMAGE_KEEP_EXCHANGES);
    if tool_cutoff == 0 && image_cutoff == 0 {
        return false;
    }
    for (index, message) in request.messages.iter().enumerate() {
        if index == 0 {
            continue;
        }
        if index < image_cutoff {
            if tool_images::chat_id(message).is_some() {
                return true;
            }
            if let c::ChatCompletionRequestMessage::User(user) = message
                && let c::ChatCompletionRequestUserMessageContent::Array(parts) = &user.content
                && parts.iter().any(|part| {
                    matches!(
                        part,
                        c::ChatCompletionRequestUserMessageContentPart::ImageUrl(_)
                    )
                })
            {
                return true;
            }
        }
        if index < tool_cutoff
            && let c::ChatCompletionRequestMessage::Tool(tool_msg) = message
            && let c::ChatCompletionRequestToolMessageContent::Text(text) = &tool_msg.content
            && text.len() >= MIN_PRUNE_OUTPUT_BYTES
            && !text.contains(PRUNED_OUTPUT_MARKER)
        {
            return true;
        }
    }
    false
}

fn has_response_prune_candidate(request: &r::CreateResponse, aggressive: bool) -> bool {
    let items = match &request.input {
        r::InputParam::Items(items) => items.as_slice(),
        r::InputParam::Text(_) => return false,
    };
    let Ok(boundaries) = response_boundaries(items) else {
        return false;
    };
    let keep = if aggressive {
        AGGRESSIVE_KEEP_EXCHANGES
    } else {
        PRUNE_KEEP_EXCHANGES
    };
    let tool_cutoff = boundary_cutoff(&boundaries, keep);
    let image_cutoff = boundary_cutoff(&boundaries, IMAGE_KEEP_EXCHANGES);
    if tool_cutoff == 0 && image_cutoff == 0 {
        return false;
    }
    for (index, item) in items.iter().enumerate() {
        if index < tool_cutoff && matches!(item, r::InputItem::Item(r::Item::Reasoning(_))) {
            return true;
        }
        if index < image_cutoff {
            let has_image = match item {
                r::InputItem::EasyMessage(msg) => matches!(
                    &msg.content,
                    r::EasyInputContent::ContentList(parts)
                        if parts.iter().any(|p| matches!(p, r::InputContent::InputImage(_)))
                ),
                r::InputItem::Item(r::Item::Message(r::MessageItem::Input(msg))) => msg
                    .content
                    .iter()
                    .any(|p| matches!(p, r::InputContent::InputImage(_))),
                r::InputItem::Item(r::Item::FunctionCallOutput(output)) => matches!(
                    &output.output,
                    r::FunctionCallOutput::Content(parts)
                        if parts.iter().any(|p| matches!(p, r::InputContent::InputImage(_)))
                ),
                _ => false,
            };
            if has_image {
                return true;
            }
        }
        if index < tool_cutoff
            && let r::InputItem::Item(r::Item::FunctionCallOutput(output)) = item
            && let r::FunctionCallOutput::Text(text) = &output.output
            && text.len() >= MIN_PRUNE_OUTPUT_BYTES
            && !text.contains(PRUNED_OUTPUT_MARKER)
        {
            return true;
        }
    }
    false
}

fn prune_completion(
    request: &mut c::CreateChatCompletionRequest,
    aggressive: bool,
) -> Result<bool> {
    let boundaries = completion_boundaries(&request.messages)?;
    let keep = if aggressive {
        AGGRESSIVE_KEEP_EXCHANGES
    } else {
        PRUNE_KEEP_EXCHANGES
    };
    let tool_cutoff = boundary_cutoff(&boundaries, keep);
    let image_cutoff = boundary_cutoff(&boundaries, IMAGE_KEEP_EXCHANGES);
    if tool_cutoff == 0 && image_cutoff == 0 {
        return Ok(false);
    }
    let mut raw_hints: HashMap<String, (String, String)> = HashMap::new();
    for message in &request.messages[..tool_cutoff] {
        if let c::ChatCompletionRequestMessage::Assistant(assistant) = message
            && let Some(calls) = &assistant.tool_calls
        {
            for call in calls {
                if let c::ChatCompletionMessageToolCalls::Function(func) = call {
                    raw_hints.insert(
                        func.id.clone(),
                        (func.function.name.clone(), func.function.arguments.clone()),
                    );
                }
            }
        }
    }
    let mut hint_cache: HashMap<String, CallHint<'_>> = raw_hints
        .iter()
        .map(|(id, (tool, args))| (id.clone(), CallHint::new(tool, args)))
        .collect();
    let mut changed = false;
    let mut remove_indices = Vec::new();
    for (index, message) in request.messages.iter_mut().enumerate() {
        if index == 0 {
            continue;
        }
        if index < image_cutoff {
            if tool_images::chat_id(message).is_some() {
                remove_indices.push(index);
                changed = true;
                continue;
            }
            if let c::ChatCompletionRequestMessage::User(user) = message
                && let c::ChatCompletionRequestUserMessageContent::Array(parts) = &mut user.content
            {
                for part in parts.iter_mut() {
                    if matches!(
                        part,
                        c::ChatCompletionRequestUserMessageContentPart::ImageUrl(_)
                    ) {
                        *part = c::ChatCompletionRequestUserMessageContentPart::Text(
                            c::ChatCompletionRequestMessageContentPartText {
                                text: IMAGE_OMITTED_PLACEHOLDER.into(),
                                prompt_cache_breakpoint: None,
                            },
                        );
                        changed = true;
                    }
                }
            }
        }
        if index < tool_cutoff
            && let c::ChatCompletionRequestMessage::Tool(tool_msg) = message
            && let c::ChatCompletionRequestToolMessageContent::Text(text) = &mut tool_msg.content
            && let Some(pruned) =
                prune_tool_output_text(text, hint_cache.get_mut(&tool_msg.tool_call_id))
        {
            *text = pruned;
            changed = true;
        }
    }
    retain_skipping_indices(&mut request.messages, &remove_indices);
    Ok(changed)
}

fn prune_response(request: &mut r::CreateResponse, aggressive: bool) -> Result<bool> {
    let items = response_input(request);
    let boundaries = response_boundaries(items)?;
    let keep = if aggressive {
        AGGRESSIVE_KEEP_EXCHANGES
    } else {
        PRUNE_KEEP_EXCHANGES
    };
    let tool_cutoff = boundary_cutoff(&boundaries, keep);
    let image_cutoff = boundary_cutoff(&boundaries, IMAGE_KEEP_EXCHANGES);
    if tool_cutoff == 0 && image_cutoff == 0 {
        return Ok(false);
    }
    let mut raw_hints: HashMap<String, (String, String)> = HashMap::new();
    for item in &items[..tool_cutoff] {
        if let r::InputItem::Item(r::Item::FunctionCall(call)) = item {
            raw_hints.insert(
                call.call_id.clone(),
                (call.name.clone(), call.arguments.clone()),
            );
        }
    }
    let mut hint_cache: HashMap<String, CallHint<'_>> = raw_hints
        .iter()
        .map(|(id, (tool, args))| (id.clone(), CallHint::new(tool, args)))
        .collect();
    let mut changed = false;
    let mut remove_indices = Vec::new();
    for (index, item) in items.iter_mut().enumerate() {
        if index < tool_cutoff && matches!(item, r::InputItem::Item(r::Item::Reasoning(_))) {
            remove_indices.push(index);
            changed = true;
            continue;
        }
        if index < image_cutoff {
            match item {
                r::InputItem::EasyMessage(msg) => {
                    if let r::EasyInputContent::ContentList(parts) = &mut msg.content
                        && strip_response_image_parts(parts)
                    {
                        changed = true;
                    }
                }
                r::InputItem::Item(r::Item::Message(r::MessageItem::Input(msg))) => {
                    if strip_response_image_parts(&mut msg.content) {
                        changed = true;
                    }
                }
                r::InputItem::Item(r::Item::FunctionCallOutput(output)) => {
                    if let r::FunctionCallOutput::Content(parts) = &output.output
                        && let Some(replacement) = omit_function_output_images(parts)
                    {
                        output.output = r::FunctionCallOutput::Text(replacement);
                        changed = true;
                    }
                }
                _ => {}
            }
        }
        if index < tool_cutoff
            && let r::InputItem::Item(r::Item::FunctionCallOutput(output)) = item
            && let r::FunctionCallOutput::Text(text) = &mut output.output
        {
            let hint = output
                .call_id
                .as_deref()
                .and_then(|id| hint_cache.get_mut(id));
            if let Some(pruned) = prune_tool_output_text(text, hint) {
                *text = pruned;
                changed = true;
            }
        }
    }
    retain_skipping_indices(items, &remove_indices);
    Ok(changed)
}

impl Agent {
    /// Batch-prune the historical context cheaply: no model call, committed transactionally to the journal, fully rolled back on failure.
    /// Returning `Ok(Some((before_tokens, after_tokens)))` means context space was freed successfully.
    pub(in crate::agent) fn prune_history_with_before(
        &mut self,
        aggressive: bool,
        known_before_tokens: Option<u64>,
    ) -> Result<Option<(u64, u64)>> {
        let has_candidate = match &self.session {
            Session::Completion(request) => has_completion_prune_candidate(request, aggressive),
            Session::Response(request) => has_response_prune_candidate(request, aggressive),
        };
        if !has_candidate {
            return Ok(None);
        }
        let before_tokens = match known_before_tokens {
            Some(tokens) => tokens,
            None => self.context_usage()?.estimated_tokens,
        };
        let backup = self.session.clone();
        let changed = match &mut self.session {
            Session::Completion(request) => prune_completion(request, aggressive),
            Session::Response(request) => prune_response(request, aggressive),
        };
        let changed = match changed {
            Ok(changed) => changed,
            Err(_) => {
                // Unsupported malformed history stays untouched and is left to the existing compaction/error path.
                self.session = backup;
                return Ok(None);
            }
        };
        if !changed {
            self.session = backup;
            return Ok(None);
        }
        let after_tokens = match self.context_usage() {
            Ok(usage) => usage.estimated_tokens,
            Err(error) => {
                self.session = backup;
                return Err(error);
            }
        };
        if after_tokens >= before_tokens {
            self.session = backup;
            return Ok(None);
        }
        let metadata = super::agent_metadata!(self);
        if let Err(error) =
            self.journal
                .replace_history(&metadata, (&self.session).into(), &self.workflow)
        {
            self.session = backup;
            return Err(error);
        }
        self.last_request = None;
        self.transmission = Default::default();
        self.client.reset_continuation();
        self.last_request_raw_tokens = None;
        self.tools.invalidate_read_dedup();
        super::context_diagnosis::trim_for_retained_turns(
            &mut self.thinking_history,
            self.session.retained_thinking_turns(),
        );
        tracing::info!(
            event = "context_pruned",
            aggressive,
            before_tokens,
            after_tokens
        );
        Ok(Some((before_tokens, after_tokens)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::history;
    use pp_config::config::EditMode;
    use pp_config::models::Protocol;
    use pp_tools::read::ToolImage;

    fn make_response_tool_exchange(
        request: &mut r::CreateResponse,
        idx: usize,
        output_text: String,
        with_reasoning: bool,
        with_image: bool,
    ) {
        let items = response_input(request);
        items.push(r::InputItem::EasyMessage(r::EasyInputMessage {
            role: r::Role::User,
            content: format!("turn {idx}").into(),
            ..Default::default()
        }));
        if with_reasoning {
            items.push(r::InputItem::Item(r::Item::Reasoning(r::ReasoningItem {
                id: Some(format!("rs_{idx}")),
                summary: vec![r::SummaryPart::SummaryText(r::SummaryTextContent {
                    text: "thought".into(),
                })],
                content: None,
                encrypted_content: Some("E".repeat(4096)),
                status: None,
            })));
        }
        let call_id = format!("call_{idx}");
        items.push(r::InputItem::Item(r::Item::FunctionCall(
            r::FunctionToolCall {
                call_id: call_id.clone(),
                name: "read".into(),
                arguments: json!({"path": format!("src/file_{idx}.rs")}).to_string(),
                id: None,
                status: None,
                namespace: None,
                caller: None,
                r#async: None,
            },
        )));
        let images = if with_image {
            vec![ToolImage {
                data_url: format!("data:image/png;base64,{}", "A".repeat(4096)),
            }]
        } else {
            Vec::new()
        };
        items.push(r::InputItem::Item(r::Item::FunctionCallOutput(
            r::FunctionCallOutputItemParam {
                call_id: Some(call_id),
                output: tool_images::response_output(output_text, images),
                id: None,
                status: None,
                name: None,
                namespace: None,
                caller: None,
            },
        )));
    }

    #[test]
    fn payload_limit_keeps_tool_text_and_reasoning_on_the_wire() {
        let Session::Response(mut request) = Session::new(
            "fixture/model".into(),
            Protocol::Response,
            "system".into(),
            EditMode::Replace,
        ) else {
            unreachable!();
        };
        let caption =
            json!({"ok": true, "kind": "image", "content": "Image\nFull caption"}).to_string();
        let large = "original tool output ".repeat(200);
        make_response_tool_exchange(&mut request, 0, caption.clone(), true, true);
        make_response_tool_exchange(&mut request, 1, large.clone(), false, false);
        make_response_tool_exchange(&mut request, 2, caption.clone(), false, true);
        make_response_tool_exchange(&mut request, 3, "latest".into(), false, false);

        let mut session = Session::Response(request);
        let mut state = crate::agent::transmission::Transmission::default();
        assert!(state.recover("fixture/model", &mut session).unwrap());
        let layout = state
            .prepare(&mut session, "fixture/model", Default::default(), false)
            .unwrap()
            .unwrap();
        let Session::Response(request) = &session else {
            unreachable!()
        };
        let mut items = serde_json::to_value(&request.input).unwrap();
        for group in layout.images {
            if group.exchange <= *layout.omitted_through {
                items[group.index] = group.replacement.unwrap();
            }
        }
        assert_eq!(items[1]["id"], "rs_0");
        assert_eq!(items[3]["output"][0]["text"], caption);
        assert_eq!(items[3]["output"][1]["type"], "input_text");
        assert_eq!(items[6]["output"], large);
        assert_eq!(items[9]["output"][1]["type"], "input_image");
        assert_eq!(
            serde_json::to_value(&request.input).unwrap()[3]["output"][1]["type"],
            "input_image"
        );
    }

    #[test]
    fn prune_response_trims_old_outputs_reasoning_and_images_while_keeping_recent_suffix() {
        let Session::Response(mut req) = Session::new(
            "fixture/model".into(),
            Protocol::Response,
            "system".into(),
            EditMode::Replace,
        ) else {
            unreachable!();
        };
        let big = json!({
            "ok": true,
            "source": "src/big.rs",
            "artifact": {"uri": "artifact://7"},
            "content": "z".repeat(4096)
        })
        .to_string();
        let img_json = json!({
            "ok": true,
            "kind": "image",
            "content": "Image: shot.png\nDimensions: 800 x 600"
        })
        .to_string();
        for idx in 0..8 {
            let body = if idx == 3 || idx == 7 {
                img_json.clone()
            } else {
                big.clone()
            };
            make_response_tool_exchange(&mut req, idx, body, true, idx == 3 || idx == 7);
        }
        assert!(prune_response(&mut req, false).unwrap());

        let items = response_input(&mut req);
        // The post-prune history boundary and cross-protocol conversion are still fully valid.
        assert!(response_boundaries(items).is_ok());
        assert!(
            history::convert(
                &Session::Response(req.clone()),
                "fixture/model".into(),
                Protocol::Completion,
                EditMode::Replace,
            )
            .is_ok()
        );

        let items = response_input(&mut req);
        // Reasoning of the earliest 2 exchanges has been pruned; the most recent 6 are kept.
        let reasoning_ids: Vec<&str> = items
            .iter()
            .filter_map(|item| match item {
                r::InputItem::Item(r::Item::Reasoning(rs)) => rs.id.as_deref(),
                _ => None,
            })
            .collect();
        assert_eq!(
            reasoning_ids,
            vec!["rs_2", "rs_3", "rs_4", "rs_5", "rs_6", "rs_7"]
        );

        // call_3 sits before image_cutoff and after tool_cutoff: the old image becomes a text placeholder, the text is kept.
        let call_3_out = items
            .iter()
            .find_map(|item| match item {
                r::InputItem::Item(r::Item::FunctionCallOutput(o))
                    if o.call_id.as_deref() == Some("call_3") =>
                {
                    Some(&o.output)
                }
                _ => None,
            })
            .unwrap();
        let r::FunctionCallOutput::Text(call_3_text) = call_3_out else {
            panic!("expected old image output collapsed to text");
        };
        assert!(
            call_3_text.contains(IMAGE_OMITTED_PLACEHOLDER),
            "{call_3_text}"
        );

        let call_1_out = items
            .iter()
            .find_map(|item| match item {
                r::InputItem::Item(r::Item::FunctionCallOutput(o))
                    if o.call_id.as_deref() == Some("call_1") =>
                {
                    Some(&o.output)
                }
                _ => None,
            })
            .unwrap();
        let r::FunctionCallOutput::Text(call_1_text) = call_1_out else {
            panic!("expected text output");
        };
        assert!(call_1_text.contains(PRUNED_OUTPUT_MARKER), "{call_1_text}");
        assert!(call_1_text.contains("artifact://7"), "{call_1_text}");

        let call_7_out = items
            .iter()
            .find_map(|item| match item {
                r::InputItem::Item(r::Item::FunctionCallOutput(o))
                    if o.call_id.as_deref() == Some("call_7") =>
                {
                    Some(&o.output)
                }
                _ => None,
            })
            .unwrap();
        assert!(matches!(call_7_out, r::FunctionCallOutput::Content(_)));

        // Idempotent: running the regular prune again immediately leaves history unchanged.
        assert!(!prune_response(&mut req, false).unwrap());
    }

    #[test]
    fn prune_completion_evicts_old_tool_outputs_and_image_attachments_cleanly() {
        let Session::Completion(mut req) = Session::new(
            "fixture/model".into(),
            Protocol::Completion,
            "system".into(),
            EditMode::Replace,
        ) else {
            unreachable!();
        };
        let big = json!({
            "ok": true,
            "source": "src/demo.rs",
            "content": "y".repeat(4096)
        })
        .to_string();
        for idx in 0..8 {
            req.messages.push(
                serde_json::from_value(json!({"role": "user", "content": format!("u{idx}")}))
                    .unwrap(),
            );
            let call_id = format!("c_{idx}");
            req.messages.push(
                serde_json::from_value(json!({
                    "role": "assistant",
                    "tool_calls": [{
                        "id": call_id,
                        "type": "function",
                        "function": {"name": "read", "arguments": "{\"path\":\"img.png\"}"}
                    }]
                }))
                .unwrap(),
            );
            let tool_text = if idx == 0 {
                json!({"ok": true, "kind": "image", "content": "Image: img.png"}).to_string()
            } else {
                big.clone()
            };
            req.messages.push(
                serde_json::from_value(json!({
                    "role": "tool",
                    "tool_call_id": call_id,
                    "content": tool_text
                }))
                .unwrap(),
            );
            if idx == 0 {
                tool_images::append_chat(
                    &mut req.messages,
                    vec![(
                        call_id,
                        vec![ToolImage {
                            data_url: format!("data:image/png;base64,{}", "B".repeat(2048)),
                        }],
                    )],
                );
            }
        }
        assert!(prune_completion(&mut req, false).unwrap());
        // Boundary checks and image attachment integrity still pass.
        assert!(completion_boundaries(&req.messages).is_ok());
        assert!(
            req.messages
                .iter()
                .all(|m| tool_images::chat_id(m).is_none()),
            "old image attachment should be removed"
        );
        // Cross-protocol conversion is still fully valid.
        assert!(
            history::convert(
                &Session::Completion(req.clone()),
                "fixture/model".into(),
                Protocol::Response,
                EditMode::Replace,
            )
            .is_ok()
        );
        // Idempotent.
        assert!(!prune_completion(&mut req, false).unwrap());
    }
}
