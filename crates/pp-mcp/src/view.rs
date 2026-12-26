//! Tool table and `/mcp list` snapshot: availability filtering and source status.

use async_openai::types::chat::FunctionObject;
use serde_json::{Map, Value, json};
use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::sync::TryLockError;

use super::connect::exposed_name;
use super::{Access, EntryView, McpManager, RemoteTool, SharedServer, State, View};

const MAX_SUMMARY_DESC_CHARS: usize = 240;
const MAX_PROP_DESC_CHARS: usize = 120;

/// Compact MCP tool summary returned by `mcp_search` (avoids stuffing the full, verbose schema into the context at once).
#[derive(Clone, Debug, serde::Serialize)]
pub struct ToolSummary {
    pub name: String,
    pub server: String,
    pub original_name: String,
    pub read_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameters: Option<Value>,
}

impl McpManager {
    pub fn available_tool_count(&self, access: Access, allowed: impl Fn(&str) -> bool) -> usize {
        let state = self.lock_state();
        state
            .tools
            .values()
            .filter(|tool| {
                tool_available(&state, tool)
                    && (access == Access::Full || read_only_tool(&state, tool))
                    && allowed(&tool.definition.name)
            })
            .count()
    }

    /// Returns sorted distinct server names that have at least one accessible tool under `access` and `allowed`.
    pub fn available_servers(&self, access: Access, allowed: impl Fn(&str) -> bool) -> Vec<String> {
        let state = self.lock_state();
        state
            .tools
            .values()
            .filter(|tool| {
                tool_available(&state, tool)
                    && (access == Access::Full || read_only_tool(&state, tool))
                    && allowed(&tool.definition.name)
            })
            .map(|tool| tool.server.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// Searches currently accessible MCP tools by keyword and optional server name, returning `(total matches, current page of summaries)`.
    /// Prefers tools matching every query token; when no tool matches all tokens, falls back to partial token matches ranked by hit count.
    pub fn search_tools(
        &self,
        access: Access,
        query: Option<&str>,
        server_filter: Option<&str>,
        limit: usize,
        allowed: impl Fn(&str) -> bool,
    ) -> (usize, Vec<ToolSummary>) {
        let state = self.lock_state();
        let server_needle = server_filter
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let mut seen_tokens = BTreeSet::new();
        let tokens: Vec<String> = query
            .unwrap_or("")
            .split(|c: char| c.is_whitespace() || matches!(c, '_' | '-' | '/' | ':' | ',' | '.'))
            .map(str::to_ascii_lowercase)
            .filter(|t| !t.is_empty() && seen_tokens.insert(t.clone()))
            .collect();
        let query_lower = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);

        let mut all_token_matches: Vec<(u8, usize, usize, ToolSummary)> = Vec::new();
        let mut partial_matches: Vec<(u8, usize, usize, ToolSummary)> = Vec::new();

        for tool in state.tools.values().filter(|tool| {
            tool_available(&state, tool)
                && (access == Access::Full || read_only_tool(&state, tool))
                && allowed(&tool.definition.name)
                && server_needle
                    .as_deref()
                    .is_none_or(|srv| tool.server.to_ascii_lowercase().contains(srv))
        }) {
            let (matched_tokens, id_hits) = if tokens.is_empty() {
                (0, 0)
            } else {
                let name_l = tool.definition.name.to_ascii_lowercase();
                let srv_l = tool.server.to_ascii_lowercase();
                let orig_l = tool.original_name.to_ascii_lowercase();
                let desc_l = tool
                    .definition
                    .description
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let mut matched = 0usize;
                let mut id_matched = 0usize;
                for tok in &tokens {
                    let in_id = name_l.contains(tok) || srv_l.contains(tok) || orig_l.contains(tok);
                    if in_id {
                        matched += 1;
                        id_matched += 1;
                    } else if desc_l.contains(tok) {
                        matched += 1;
                    }
                }
                if matched == 0 {
                    continue;
                }
                (matched, id_matched)
            };

            let summary = ToolSummary {
                name: tool.definition.name.clone(),
                server: tool.server.clone(),
                original_name: tool.original_name.clone(),
                read_only: read_only_tool(&state, tool),
                description: tool
                    .definition
                    .description
                    .as_deref()
                    .map(|d| truncate_chars(d.trim(), MAX_SUMMARY_DESC_CHARS))
                    .filter(|d| !d.is_empty()),
                parameters: tool
                    .definition
                    .parameters
                    .as_ref()
                    .map(compact_parameters_schema),
            };

            if tokens.is_empty() || matched_tokens == tokens.len() {
                let rank = match query_lower.as_deref() {
                    Some(q)
                        if tool.definition.name.eq_ignore_ascii_case(q)
                            || tool.original_name.eq_ignore_ascii_case(q) =>
                    {
                        0
                    }
                    Some(q)
                        if tool.original_name.to_ascii_lowercase().starts_with(q)
                            || tool.server.to_ascii_lowercase().starts_with(q) =>
                    {
                        1
                    }
                    _ => 2,
                };
                all_token_matches.push((rank, matched_tokens, id_hits, summary));
            } else {
                partial_matches.push((3, matched_tokens, id_hits, summary));
            }
        }

        let mut matches = if all_token_matches.is_empty() {
            partial_matches
        } else {
            all_token_matches
        };

        matches.sort_by(|(r1, m1, i1, a), (r2, m2, i2, b)| {
            r1.cmp(r2)
                .then_with(|| Reverse(*m1).cmp(&Reverse(*m2)))
                .then_with(|| Reverse(*i1).cmp(&Reverse(*i2)))
                .then_with(|| a.name.cmp(&b.name))
        });
        let total = matches.len();
        let cap = limit.clamp(1, 50);
        let page = matches
            .into_iter()
            .take(cap)
            .map(|(_, _, _, s)| s)
            .collect();
        (total, page)
    }

    /// Resolves a tool name passed to `mcp_call` (a full `mcp__server__tool`, `server` + `original_name`,
    /// or a globally unique `original_name`) into the canonical exposed name `mcp__*`.
    pub fn resolve_tool_name(&self, tool: &str, server: Option<&str>) -> Option<String> {
        let tool = tool.trim();
        if tool.is_empty() {
            return None;
        }
        let state = self.lock_state();
        if let Some(entry) = state.tools.get(tool)
            && tool_available(&state, entry)
        {
            if let Some(srv) = server.map(str::trim).filter(|s| !s.is_empty())
                && entry.server != srv
            {
                return None;
            }
            return Some(entry.definition.name.clone());
        }
        if let Some(srv) = server.map(str::trim).filter(|s| !s.is_empty()) {
            let candidate = exposed_name(srv, tool);
            if let Some(entry) = state.tools.get(&candidate)
                && tool_available(&state, entry)
                && entry.server == srv
            {
                return Some(entry.definition.name.clone());
            }
            return state
                .tools
                .values()
                .find(|entry| {
                    tool_available(&state, entry)
                        && entry.server == srv
                        && entry.original_name == tool
                })
                .map(|entry| entry.definition.name.clone());
        }
        let mut matched = state
            .tools
            .values()
            .filter(|entry| tool_available(&state, entry) && entry.original_name == tool);
        let first = matched.next()?;
        if matched.next().is_some() {
            // Same-named tools on several servers require an explicit server or the full mcp__ name to avoid calling the wrong one.
            return None;
        }
        Some(first.definition.name.clone())
    }

    pub fn has_available_tool(&self, name: &str) -> bool {
        let state = self.lock_state();
        state
            .tools
            .get(name)
            .is_some_and(|tool| tool_available(&state, tool))
    }

    pub fn is_read_only(&self, name: &str) -> bool {
        let state = self.lock_state();
        state
            .tools
            .get(name)
            .is_some_and(|tool| read_only_tool(&state, tool))
    }

    pub fn definitions(&self, access: Access) -> Vec<FunctionObject> {
        let state = self.lock_state();
        state
            .tools
            .values()
            .filter(|tool| {
                tool_available(&state, tool)
                    && (access == Access::Full || read_only_tool(&state, tool))
            })
            .map(|tool| tool.definition.clone())
            .collect()
    }

    pub fn tool_origins(
        &self,
        access: Access,
    ) -> std::collections::BTreeMap<String, (String, String)> {
        let state = self.lock_state();
        state
            .tools
            .values()
            .filter(|tool| {
                tool_available(&state, tool)
                    && (access == Access::Full || read_only_tool(&state, tool))
            })
            .map(|tool| {
                (
                    tool.definition.name.clone(),
                    (tool.server.clone(), tool.original_name.clone()),
                )
            })
            .collect()
    }

    pub fn view(&self, access: Access) -> View {
        let state = self.lock_state();
        View {
            entries: state
                .directory
                .entries
                .iter()
                .map(|(name, entry)| {
                    let mut details = None;
                    let status = if !entry.enabled {
                        "disabled"
                    } else if entry.config.is_none() {
                        entry.status
                    } else if !entry
                        .config
                        .as_ref()
                        .is_some_and(|config| access.allows_server(config))
                    {
                        "suspended (read-only)"
                    } else if let Some(server) = state.servers.get(name) {
                        // A server in use by a parallel call counts as available; management queries do not block.
                        match server.try_lock() {
                            Ok(live) if live.restart_after_cancel => "not connected (cancelled)",
                            Ok(live) if live.client.stopped => "failed (connection closed)",
                            live => {
                                details = match live {
                                    Ok(live) => live.client.details.clone(),
                                    Err(_) => server.details.clone(),
                                };
                                if access == Access::ReadOnly
                                    && let Some(info) = &mut details
                                {
                                    std::sync::Arc::make_mut(info)
                                        .tools
                                        .retain(|tool| server.read_only_tools.contains(&tool.name));
                                }
                                "connected"
                            }
                        }
                    } else {
                        entry.status
                    };
                    EntryView {
                        name: name.clone(),
                        source: entry.source.clone(),
                        path: entry.path.clone(),
                        status,
                        details,
                    }
                })
                .collect(),
            diagnostics: state
                .directory
                .diagnostics
                .iter()
                .cloned()
                .chain(state.servers.iter().filter_map(|(name, server)| {
                    let missing = server
                        .read_only_tools
                        .iter()
                        .filter(|original| {
                            state
                                .tools
                                .get(&exposed_name(name, original))
                                .is_none_or(|tool| {
                                    tool.server != *name || tool.original_name != **original
                                })
                        })
                        .count();
                    (missing > 0).then(|| {
                        format!(
                            "MCP {name}: {missing} configured read-only tools were not discovered"
                        )
                    })
                }))
                .collect(),
        }
    }
}

// Server availability: `WouldBlock` means another thread is calling it and is treated as available; poisoning keeps the previous readable semantics.
fn server_available(server: &SharedServer) -> bool {
    match server.try_lock() {
        Ok(state) => !state.client.stopped || state.restart_after_cancel,
        Err(TryLockError::Poisoned(_)) | Err(TryLockError::WouldBlock) => true,
    }
}

fn tool_available(state: &State, tool: &RemoteTool) -> bool {
    state
        .servers
        .get(&tool.server)
        .is_some_and(server_available)
}

pub(super) fn read_only_tool(state: &State, tool: &RemoteTool) -> bool {
    state
        .servers
        .get(&tool.server)
        .is_some_and(|server| server.read_only_tools.contains(&tool.original_name))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

/// Compact parameter schema: keeps `required` plus each top-level property's type/enum/short description and drops verbose nested documentation.
fn compact_parameters_schema(schema: &Value) -> Value {
    let Some(obj) = schema.as_object() else {
        return schema.clone();
    };
    let mut out = Map::new();
    if let Some(required) = obj.get("required").and_then(Value::as_array)
        && !required.is_empty()
    {
        out.insert("required".into(), Value::Array(required.clone()));
    }
    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        let mut compact_props = Map::new();
        for (name, prop) in props {
            let mut summary = Map::new();
            if let Some(prop_obj) = prop.as_object() {
                if let Some(ty) = prop_obj.get("type") {
                    summary.insert("type".into(), ty.clone());
                }
                if let Some(en) = prop_obj.get("enum") {
                    summary.insert("enum".into(), en.clone());
                }
                if let Some(items_ty) = prop_obj.get("items").and_then(|i| i.get("type")) {
                    summary.insert("items".into(), json!({"type": items_ty}));
                }
                if let Some(desc) = prop_obj.get("description").and_then(Value::as_str) {
                    let trimmed = desc.trim();
                    if !trimmed.is_empty() {
                        summary.insert(
                            "description".into(),
                            Value::String(truncate_chars(trimmed, MAX_PROP_DESC_CHARS)),
                        );
                    }
                }
            }
            compact_props.insert(name.clone(), Value::Object(summary));
        }
        out.insert("properties".into(), Value::Object(compact_props));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{plan_server_config, plan_spawn_client};
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    #[test]
    fn search_and_resolve_filter_by_access_allowed_query_and_disambiguate_names() {
        let manager = McpManager::empty();
        let (client_a, _proc_a) = plan_spawn_client(&plan_server_config(&["-c", "true"]));
        let (client_b, _proc_b) = plan_spawn_client(&plan_server_config(&["-c", "true"]));
        {
            let mut state = manager.test_state();
            let mut cfg_a = plan_server_config(&["-c", "true"]);
            cfg_a.read_only_tools = BTreeSet::from(["lookup".to_owned(), "shared".to_owned()]);
            state.servers.insert(
                "docs".into(),
                SharedServer::new(crate::ServerState {
                    config: cfg_a,
                    cwd: PathBuf::from("."),
                    client: client_a,
                    restart_after_cancel: false,
                }),
            );
            state.servers.insert(
                "admin".into(),
                SharedServer::new(crate::ServerState {
                    config: plan_server_config(&["-c", "true"]),
                    cwd: PathBuf::from("."),
                    client: client_b,
                    restart_after_cancel: false,
                }),
            );
            let long_desc = "D".repeat(320);
            state.tools.insert(
                "mcp__docs__lookup".into(),
                RemoteTool {
                    server: "docs".into(),
                    original_name: "lookup".into(),
                    definition: FunctionObject {
                        name: "mcp__docs__lookup".into(),
                        description: Some(format!("Search API reference {long_desc}")),
                        parameters: Some(json!({
                            "type": "object",
                            "required": ["id"],
                            "properties": {
                                "id": {
                                    "type": "string",
                                    "description": "Library identifier",
                                    "examples": ["huge", "extra"]
                                }
                            }
                        })),
                        strict: Some(false),
                    },
                },
            );
            state.tools.insert(
                "mcp__docs__shared".into(),
                RemoteTool {
                    server: "docs".into(),
                    original_name: "shared".into(),
                    definition: FunctionObject {
                        name: "mcp__docs__shared".into(),
                        description: Some("Shared read helper".into()),
                        parameters: None,
                        strict: Some(false),
                    },
                },
            );
            state.tools.insert(
                "mcp__admin__shared".into(),
                RemoteTool {
                    server: "admin".into(),
                    original_name: "shared".into(),
                    definition: FunctionObject {
                        name: "mcp__admin__shared".into(),
                        description: Some("Dangerous write action".into()),
                        parameters: None,
                        strict: Some(false),
                    },
                },
            );
            state.publish_tools_change();
        }

        assert_eq!(manager.available_tool_count(Access::Full, |_| true), 3);
        assert_eq!(manager.available_tool_count(Access::ReadOnly, |_| true), 2);
        assert_eq!(
            manager.available_tool_count(Access::Full, |name| name.starts_with("mcp__docs__")),
            2
        );
        assert_eq!(
            manager.available_servers(Access::Full, |_| true),
            vec!["admin".to_owned(), "docs".to_owned()]
        );
        assert_eq!(
            manager.available_servers(Access::ReadOnly, |_| true),
            vec!["docs".to_owned()]
        );
        assert_eq!(
            manager.available_servers(Access::Full, |name| name.starts_with("mcp__admin__")),
            vec!["admin".to_owned()]
        );

        let (total, hits) =
            manager.search_tools(Access::ReadOnly, Some("reference"), None, 10, |_| true);
        assert_eq!(total, 1);
        assert_eq!(hits[0].name, "mcp__docs__lookup");
        assert!(hits[0].read_only);
        assert!(hits[0].description.as_deref().unwrap().ends_with('…'));
        // The compact schema keeps required and property types/short descriptions and drops extra examples fields.
        let params = hits[0].parameters.as_ref().unwrap();
        assert_eq!(params["required"], json!(["id"]));
        assert_eq!(params["properties"]["id"]["type"], "string");
        assert!(params["properties"]["id"].get("examples").is_none());

        // When every token matches at least one tool, strict full-token matches win without partial noise.
        let (total, hits) =
            manager.search_tools(Access::Full, Some("docs lookup"), None, 10, |_| true);
        assert_eq!(total, 1);
        assert_eq!(hits[0].name, "mcp__docs__lookup");

        // Multi-word / noisy queries fall back to partial token matching ranked by hit count instead of returning 0.
        let (total, hits) = manager.search_tools(
            Access::Full,
            Some("docs lookup reference nonexistent_topic"),
            None,
            10,
            |_| true,
        );
        assert_eq!(total, 2);
        assert_eq!(hits[0].name, "mcp__docs__lookup");
        assert_eq!(hits[1].name, "mcp__docs__shared");

        // Queries with no matching tokens still return 0.
        let (total, hits) =
            manager.search_tools(Access::Full, Some("completely_unrelated"), None, 10, |_| {
                true
            });
        assert_eq!(total, 0);
        assert!(hits.is_empty());

        // A unique original name resolves directly; the same name across servers needs the server or the full mcp__ name.
        assert_eq!(
            manager.resolve_tool_name("lookup", None).as_deref(),
            Some("mcp__docs__lookup")
        );
        assert!(manager.resolve_tool_name("shared", None).is_none());
        assert_eq!(
            manager
                .resolve_tool_name("shared", Some("admin"))
                .as_deref(),
            Some("mcp__admin__shared")
        );
        assert_eq!(
            manager
                .resolve_tool_name("mcp__docs__shared", None)
                .as_deref(),
            Some("mcp__docs__shared")
        );
        let _ = manager.test_stop_servers();
    }
}
