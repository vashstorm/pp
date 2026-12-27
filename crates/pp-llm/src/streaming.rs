mod chat;
mod responses;

pub(super) use chat::{ChatChunk, ChatEvent, ChatStream, ChatTermination};
pub(super) use responses::{
    ResponseEvent, ResponsesStream, response_error_description, response_failure_description,
};

#[cfg(test)]
use async_openai::types::{
    chat::{ChatCompletionMessageToolCalls, Role},
    responses::ResponseStreamEvent,
};
#[cfg(test)]
use chat::chat_decode_error;
#[cfg(test)]
use pp_core::events::AgentEvent;
#[cfg(test)]
use std::collections::BTreeMap;

// Capture the cache-write amount before the SDK drops unknown extensions; never infer it from the input remainder.
fn cache_write_tokens(usage: &serde_json::Value, details: &str) -> Option<u64> {
    usage[details]["cache_write_tokens"]
        .as_u64()
        .or_else(|| usage["cache_write_tokens"].as_u64())
        .or_else(|| usage["cache_creation_input_tokens"].as_u64())
}

/// Preview allowlist: accept literal tool names only and never carry the model's raw string into events or the UI.
fn preview_tool(name: &str) -> Option<&'static str> {
    match name {
        "edit" => Some("edit"),
        "write" => Some("write"),
        _ => None,
    }
}

#[cfg(test)]
mod raw_cases;
#[cfg(test)]
mod tests;
