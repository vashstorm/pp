//! Compatibility bridge for third-party plugin `hooks.json` handlers:
//! maps `pp` native tool names/inputs to third-party equivalents and converts
//! `updatedInput` aliases back to `pp` native argument fields.

use pp_config::config::HookEvent;
use serde_json::Value;
use std::borrow::Cow;
use std::path::Path;

/// Maps a `pp` native tool name to the third-party hook convention (`Edit`, `Write`, `Read`, `Grep`, `Glob`, `Bash`, ...).
pub(crate) fn pp_tool_to_plugin(name: &str) -> Cow<'_, str> {
    match name {
        "edit" => Cow::Borrowed("Edit"),
        "write" => Cow::Borrowed("Write"),
        "read" => Cow::Borrowed("Read"),
        "rg" => Cow::Borrowed("Grep"),
        "glob" => Cow::Borrowed("Glob"),
        "bash" | "bash_task" => Cow::Borrowed("Bash"),
        "web_search" => Cow::Borrowed("WebSearch"),
        "task" => Cow::Borrowed("Agent"),
        "ask" => Cow::Borrowed("AskUserQuestion"),
        "todo" => Cow::Borrowed("TodoWrite"),
        other => Cow::Borrowed(other),
    }
}

/// Expands `${PP_PLUGIN_ROOT}` and third-party `${CLAUDE_PLUGIN_ROOT}` compatibility placeholders.
pub(crate) fn expand_vars(text: &str, plugin_root: &Path) -> String {
    pp_config::plugins::expand_plugin_vars(text, plugin_root)
}

/// Adapts a `pp` hook stdin JSON envelope for a third-party plugin hook handler.
pub(crate) fn adapt_input(event: HookEvent, input: &Value) -> Value {
    let mut cloned = input.clone();
    let Some(root) = cloned.as_object_mut() else {
        return cloned;
    };
    if !event.is_tool_event() {
        return cloned;
    }
    let Some(pp_name) = root
        .get("tool_name")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return cloned;
    };
    let mapped_name = pp_tool_to_plugin(&pp_name).into_owned();
    root.insert("tool_name".to_owned(), Value::String(mapped_name));

    if let Some(Value::Object(tool_input)) = root.get_mut("tool_input") {
        if matches!(pp_name.as_str(), "edit" | "write" | "read")
            && !tool_input.contains_key("file_path")
            && let Some(path) = tool_input.get("path").cloned()
        {
            tool_input.insert("file_path".to_owned(), path);
        }
        if pp_name == "edit" {
            if !tool_input.contains_key("old_string")
                && let Some(old_text) = tool_input.get("old_text").cloned()
            {
                tool_input.insert("old_string".to_owned(), old_text);
            }
            if !tool_input.contains_key("new_string")
                && let Some(new_text) = tool_input.get("new_text").cloned()
            {
                tool_input.insert("new_string".to_owned(), new_text);
            }
        }
    }
    cloned
}

/// Converts third-party-style `updatedInput` keys (`file_path`, `old_string`, `new_string`)
/// back into `pp` native tool argument keys so strict tool deserializers accept them.
pub(crate) fn adapt_updated_input(pp_tool_name: Option<&str>, updated: &mut Value) {
    let Some(pp_tool_name) = pp_tool_name else {
        return;
    };
    let Some(map) = updated.as_object_mut() else {
        return;
    };
    if matches!(pp_tool_name, "edit" | "write" | "read")
        && let Some(file_path) = map.remove("file_path")
    {
        map.insert("path".to_owned(), file_path);
    }
    if pp_tool_name == "edit" {
        if let Some(old_string) = map.remove("old_string") {
            map.insert("old_text".to_owned(), old_string);
        }
        if let Some(new_string) = map.remove("new_string") {
            map.insert("new_text".to_owned(), new_string);
        }
    }
}
