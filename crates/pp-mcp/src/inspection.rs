//! Bounded, display-only snapshots. Server annotations never grant read-only access.

use serde_json::Value;
use std::{collections::BTreeSet, sync::Arc};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerDetails {
    pub protocol: String,
    pub resources: bool,
    pub prompts: bool,
    pub tools: Vec<Arc<ToolView>>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ToolView {
    pub name: String,
    pub full_name: String,
    pub behavior: Vec<&'static str>,
    pub description: String,
    pub parameters: Vec<ParameterView>,
    pub omitted_parameters: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ParameterView {
    pub name: String,
    pub required: bool,
    pub kind: String,
    pub description: String,
}

impl ServerDetails {
    pub(super) fn from_initialize(result: &Value) -> Self {
        let caps = &result["capabilities"];
        Self {
            protocol: result["protocolVersion"]
                .as_str()
                .unwrap_or_default()
                .into(),
            resources: caps["resources"].is_object(),
            prompts: caps["prompts"].is_object(),
            tools: Vec::new(),
        }
    }
}

fn preview(text: &str, limit: usize) -> String {
    let text = text.trim();
    let Some((end, _)) = text.char_indices().nth(limit) else {
        return pp_core::text::display_text(text).into_owned();
    };
    let extra = text[end..].chars().count();
    format!(
        "{}… [+{extra} chars]",
        pp_core::text::display_text(&text[..end])
    )
}

fn parameter_type(schema: &Value) -> String {
    match &schema["type"] {
        Value::String(kind) => preview(kind, 60),
        Value::Array(kinds) => kinds
            .iter()
            .filter_map(Value::as_str)
            .take(8)
            .map(|kind| preview(kind, 30))
            .collect::<Vec<_>>()
            .join(" | "),
        _ if schema["enum"].is_array() => "enum".into(),
        _ if schema["oneOf"].is_array() || schema["anyOf"].is_array() => "union".into(),
        _ => "any".into(),
    }
}

impl ToolView {
    pub(super) fn from_tool(tool: &Value, full_name: &str) -> Self {
        let hints = &tool["annotations"];
        let mut behavior = Vec::new();
        if hints["readOnlyHint"] == true {
            behavior.push("read-only");
        } else {
            if let Some(destructive) = hints["destructiveHint"].as_bool() {
                behavior.push(if destructive {
                    "destructive"
                } else {
                    "additive"
                });
            } else if hints["readOnlyHint"] == false {
                behavior.push("may write");
            }
            if hints["idempotentHint"] == true {
                behavior.push("idempotent");
            }
        }
        if let Some(open) = hints["openWorldHint"].as_bool() {
            behavior.push(if open { "open-world" } else { "closed-world" });
        }
        let schema = &tool["inputSchema"];
        let required: BTreeSet<_> = schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let mut result = Self {
            name: tool["name"].as_str().unwrap_or_default().into(),
            full_name: full_name.into(),
            behavior,
            description: preview(tool["description"].as_str().unwrap_or_default(), 1600),
            ..Self::default()
        };
        if let Some(props) = schema["properties"].as_object() {
            result.parameters = props
                .iter()
                .take(128)
                .map(|(name, prop)| ParameterView {
                    name: preview(name, 120),
                    required: required.contains(name.as_str()),
                    kind: parameter_type(prop),
                    description: preview(prop["description"].as_str().unwrap_or_default(), 240),
                })
                .collect();
            result.omitted_parameters = props.len() - result.parameters.len();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_preview_uses_annotations_and_limits_untrusted_schema_text() {
        // A multibyte boundary at the truncation point verifies character-based preview limits.
        let tool = ToolView::from_tool(
            &json!({
                "name": "docs.lookup",
                "annotations": {"readOnlyHint":true, "destructiveHint":true, "openWorldHint":false},
                "description": format!("{}界tail", "x".repeat(1599)),
                "inputSchema": {
                    "required":["id"],
                    "properties": {
                        "id": {"type":["string", "null"], "description":"Library\u{1b}name"},
                        "limit": {"type":"integer", "default":42}
                    }
                }
            }),
            "mcp__docs__tool_123",
        );
        assert_eq!(tool.behavior, ["read-only", "closed-world"]);
        assert!(tool.description.ends_with("界… [+4 chars]"));
        let id = tool.parameters.iter().find(|p| p.name == "id").unwrap();
        assert!(id.required);
        assert_eq!(id.kind, "string | null");
        assert!(!id.description.contains('\u{1b}'));
        let limit = tool.parameters.iter().find(|p| p.name == "limit").unwrap();
        assert!(!limit.required && limit.description.is_empty());
    }
}
