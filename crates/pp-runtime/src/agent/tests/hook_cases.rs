//! Visibility boundaries of the five-event hooks: input rejection, argument rewriting, result transformation, restricted paths and Stop.

mod post_stop_cases;
mod prompt_pre_cases;

use pp_test_support::TestServer;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

fn hook_script(dir: &Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/bash\n{body}\n")).unwrap();
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(&path, permissions).unwrap();
    path.display().to_string()
}

/// Body of the user-level `hooks.yml`: only top-level event keys.
fn hook_yaml(event: &str, script: &str) -> String {
    format!("{event}:\n  - hooks:\n      - type: command\n        command: '{script}'\n")
}

fn two_hook_yaml(first: &str, first_script: &str, second: &str, second_script: &str) -> String {
    format!(
        "{first}:\n  - hooks:\n      - type: command\n        command: '{first_script}'\n{second}:\n  - hooks:\n      - type: command\n        command: '{second_script}'\n"
    )
}

/// Extract tool results as (call_id, text) in native order.
fn tool_outputs(protocol: &str, body: &Value) -> Vec<(String, String)> {
    match protocol {
        "completion" => body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["role"] == "tool")
            .map(|entry| {
                (
                    entry["tool_call_id"].as_str().unwrap().to_owned(),
                    entry["content"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect(),
        _ => body["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["type"] == "function_call_output")
            .map(|entry| {
                (
                    entry["call_id"].as_str().unwrap().to_owned(),
                    entry["output"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect(),
    }
}

/// Native assistant calls: name and raw argument string.
fn assistant_arguments(protocol: &str, body: &Value) -> Vec<(String, String)> {
    match protocol {
        "completion" => body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["role"] == "assistant")
            .flat_map(|entry| {
                entry["tool_calls"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|call| {
                        (
                            call["function"]["name"].as_str().unwrap().to_owned(),
                            call["function"]["arguments"].as_str().unwrap().to_owned(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect(),
        _ => body["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["type"] == "function_call")
            .map(|entry| {
                (
                    entry["name"].as_str().unwrap().to_owned(),
                    entry["arguments"].as_str().unwrap().to_owned(),
                )
            })
            .collect(),
    }
}

fn developer_texts(protocol: &str, body: &Value) -> Vec<String> {
    let entries = match protocol {
        "completion" => body["messages"].as_array().unwrap().clone(),
        _ => body["input"].as_array().unwrap().clone(),
    };
    entries
        .into_iter()
        .filter(|entry| entry["role"] == "developer")
        .map(|entry| match &entry["content"] {
            Value::String(text) => text.clone(),
            other => panic!("unexpected developer content {other}"),
        })
        .collect()
}

fn no_more_requests(server: &TestServer) {
    assert!(
        server
            .recv_timeout(Duration::from_millis(150))
            .unwrap()
            .is_none(),
        "a hook failure must not fall through to a model request"
    );
}
