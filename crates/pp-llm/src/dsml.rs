//! Strict recovery of DeepSeek DSML tool-call blocks leaked into reasoning streams.
//!
//! Some DeepSeek models and gateways occasionally emit `<｜DSML｜ calls>...</｜DSML｜ calls>`
//! (or `<｜DSML｜function_calls>...</｜DSML｜function_calls>`) inside reasoning output without
//! closing the reasoning block, leaving `content` and structured tool calls empty. This module
//! parses only a complete, well-formed trailing DSML block so partial or corrupted output still
//! fails validation and retries normally.

use serde_json::{Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MARKERS: [&str; 2] = ["\u{ff5c}DSML\u{ff5c}", "|DSML|"];
const WRAPPER_TAGS: [&str; 2] = ["calls", "function_calls"];

static NEXT_DSML_CALL_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RecoveredCall {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) arguments: String,
}

fn next_call_id() -> String {
    let seq = NEXT_DSML_CALL_ID.fetch_add(1, Ordering::Relaxed);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis());
    format!("call_dsml_{stamp:x}_{seq}")
}

/// Extracts a complete trailing DSML tool-call block from reasoning text.
///
/// Returns `(cleaned_reasoning_prefix, recovered_calls)` only when `text` ends with a complete,
/// syntactically valid wrapper containing one or more valid tool invocations.
pub(super) fn extract_trailing(text: &str) -> Option<(String, Vec<RecoveredCall>)> {
    let trimmed = text.trim_end();
    if !trimmed.ends_with('>') {
        return None;
    }
    let (marker, wrapper, close_start) = find_trailing_close_tag(trimmed)?;
    let (open_start, body_start) =
        find_matching_open_tag(&trimmed[..close_start], marker, wrapper)?;
    let body = &trimmed[body_start..close_start];
    let calls = parse_invokes(body, marker)?;
    if calls.is_empty() {
        return None;
    }
    let cleaned = text[..open_start].trim_end().to_owned();
    Some((cleaned, calls))
}

/// Strips optional ASCII spaces/tabs after a DSML marker.
fn trim_tag_ws(s: &str) -> &str {
    s.trim_start_matches([' ', '\t'])
}

/// Checks whether `trimmed` ends with `</{marker}{opt_ws}{wrapper}>` and returns its start offset.
fn find_trailing_close_tag(trimmed: &str) -> Option<(&'static str, &'static str, usize)> {
    let before_gt = trimmed.strip_suffix('>')?;
    for wrapper in WRAPPER_TAGS {
        let Some(before_wrapper) = before_gt.strip_suffix(wrapper) else {
            continue;
        };
        let before_ws = before_wrapper.trim_end_matches([' ', '\t']);
        for marker in MARKERS {
            let Some(before_marker) = before_ws.strip_suffix(marker) else {
                continue;
            };
            if let Some(prefix) = before_marker.strip_suffix("</") {
                return Some((marker, wrapper, prefix.len()));
            }
        }
    }
    None
}

/// Finds the last `<{marker}{opt_ws}{wrapper}>` before the closing tag.
fn find_matching_open_tag(prefix: &str, marker: &str, wrapper: &str) -> Option<(usize, usize)> {
    let needle = format!("<{marker}");
    let mut search_end = prefix.len();
    while let Some(pos) = prefix[..search_end].rfind(&needle) {
        let after_marker = &prefix[pos + needle.len()..];
        let after_ws = trim_tag_ws(after_marker);
        if let Some(rest) = after_ws.strip_prefix(wrapper)
            && rest.starts_with('>')
        {
            let body_start = prefix.len() - rest.len() + 1;
            return Some((pos, body_start));
        }
        search_end = pos;
    }
    None
}

/// Matches `<{marker}{opt_ws}{tag}` at the start of `s`, returning the remainder after `tag`
/// (which must begin with `>` or ASCII whitespace).
fn strip_open_tag<'a>(s: &'a str, marker: &str, tag: &str) -> Option<&'a str> {
    let rest = s.strip_prefix('<')?.strip_prefix(marker)?;
    let rest = trim_tag_ws(rest).strip_prefix(tag)?;
    if rest.starts_with('>') || rest.starts_with(|ch: char| ch.is_ascii_whitespace()) {
        Some(rest)
    } else {
        None
    }
}

/// Matches `</{marker}{opt_ws}{tag}>` at the start of `s`, returning the remainder after `>`.
fn strip_close_tag<'a>(s: &'a str, marker: &str, tag: &str) -> Option<&'a str> {
    let rest = s.strip_prefix("</")?.strip_prefix(marker)?;
    trim_tag_ws(rest).strip_prefix(tag)?.strip_prefix('>')
}

/// Finds the next `</{marker}{opt_ws}{tag}>` inside `s`, returning `(value_end, after_close)`.
fn find_close_tag(s: &str, marker: &str, tag: &str) -> Option<(usize, usize)> {
    let needle = format!("</{marker}");
    let mut offset = 0;
    while let Some(rel) = s[offset..].find(&needle) {
        let pos = offset + rel;
        let after_marker = &s[pos + needle.len()..];
        let after_ws = trim_tag_ws(after_marker);
        if let Some(rest) = after_ws.strip_prefix(tag)
            && let Some(after_gt) = rest.strip_prefix('>')
        {
            let after_close = s.len() - after_gt.len();
            return Some((pos, after_close));
        }
        offset = pos + needle.len();
    }
    None
}

/// Parses tag attributes up to the closing `>`, returning `(attributes, remainder_after_gt)`.
fn parse_tag_attributes(mut s: &str) -> Option<(Vec<(&str, &str)>, &str)> {
    let mut attrs = Vec::new();
    loop {
        s = s.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
        if let Some(after_gt) = s.strip_prefix('>') {
            return Some((attrs, after_gt));
        }
        let eq = s.find('=')?;
        let key = s[..eq].trim_end_matches(|ch: char| ch.is_ascii_whitespace());
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return None;
        }
        let after_eq = s[eq + 1..].trim_start_matches(|ch: char| ch.is_ascii_whitespace());
        let quote = after_eq.as_bytes().first().copied()?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let after_quote = &after_eq[1..];
        let close = after_quote.find(quote as char)?;
        let value = &after_quote[..close];
        attrs.push((key, value));
        s = &after_quote[close + 1..];
        // Attributes must be separated by whitespace or followed directly by `>`.
        if !s.starts_with('>') && !s.starts_with(|ch: char| ch.is_ascii_whitespace()) {
            return None;
        }
    }
}

fn parse_invokes(mut s: &str, marker: &str) -> Option<Vec<RecoveredCall>> {
    let mut calls = Vec::new();
    loop {
        s = s.trim_start();
        if s.is_empty() {
            return Some(calls);
        }
        let after_tag = strip_open_tag(s, marker, "invoke")?;
        let (attrs, after_open) = parse_tag_attributes(after_tag)?;
        let mut name: Option<&str> = None;
        for (key, value) in attrs {
            match key {
                "name" if name.is_none() => name = Some(value),
                _ => return None,
            }
        }
        let name = name?.trim();
        if name.is_empty() {
            return None;
        }
        let (params, after_invoke) = parse_parameters(after_open, marker)?;
        let arguments = serde_json::to_string(&Value::Object(params)).ok()?;
        calls.push(RecoveredCall {
            id: next_call_id(),
            name: name.to_owned(),
            arguments,
        });
        s = after_invoke;
    }
}

fn parse_parameters<'a>(mut s: &'a str, marker: &str) -> Option<(Map<String, Value>, &'a str)> {
    let mut params = Map::new();
    loop {
        s = s.trim_start();
        if let Some(after_invoke) = strip_close_tag(s, marker, "invoke") {
            return Some((params, after_invoke));
        }
        let after_tag = strip_open_tag(s, marker, "parameter")?;
        let (attrs, after_open) = parse_tag_attributes(after_tag)?;
        let mut name: Option<&str> = None;
        let mut is_string: Option<bool> = None;
        for (key, value) in attrs {
            match key {
                "name" if name.is_none() => name = Some(value),
                "string" if is_string.is_none() => match value {
                    "true" => is_string = Some(true),
                    "false" => is_string = Some(false),
                    _ => return None,
                },
                _ => return None,
            }
        }
        let name = name?.trim();
        if name.is_empty() || params.contains_key(name) {
            return None;
        }
        let (value_end, after_close) = find_close_tag(after_open, marker, "parameter")?;
        let raw_value = &after_open[..value_end];
        let parsed = match is_string {
            Some(true) => Value::String(raw_value.to_owned()),
            Some(false) => serde_json::from_str::<Value>(raw_value.trim()).ok()?,
            None => serde_json::from_str::<Value>(raw_value.trim())
                .unwrap_or_else(|_| Value::String(raw_value.to_owned())),
        };
        params.insert(name.to_owned(), parsed);
        s = &after_open[after_close..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_fullwidth_and_v32_dsml_invocations_preserving_types_and_code() {
        let reasoning = "Need to inspect and edit files.\n\n\
<｜DSML｜ calls>\n\
<｜DSML｜ invoke name=\"edit\">\n\
<｜DSML｜ parameter name=\"edits\" string=\"false\">[{\"oldText\": \"a\", \"newText\": \"b\"}]</｜DSML｜ parameter>\n\
<｜DSML｜ parameter name=\"path\" string=\"true\">src/styles.css</｜DSML｜ parameter>\n\
</｜DSML｜ invoke>\n\
<｜DSML｜ invoke name=\"write\">\n\
<｜DSML｜ parameter name=\"content\" string=\"true\">export type Box<T> = { value: T };\n</｜DSML｜ parameter>\n\
<｜DSML｜ parameter name=\"path\" string=\"true\">src/box.ts</｜DSML｜ parameter>\n\
</｜DSML｜ invoke>\n\
</｜DSML｜ calls>\n";

        let (cleaned, calls) = extract_trailing(reasoning).expect("valid DSML block");
        assert_eq!(cleaned, "Need to inspect and edit files.");
        assert_eq!(calls.len(), 2);
        assert_ne!(calls[0].id, calls[1].id);
        assert_eq!(calls[0].name, "edit");
        assert_eq!(
            serde_json::from_str::<Value>(&calls[0].arguments).unwrap(),
            serde_json::json!({
                "edits": [{"oldText": "a", "newText": "b"}],
                "path": "src/styles.css"
            })
        );
        assert_eq!(calls[1].name, "write");
        assert_eq!(
            serde_json::from_str::<Value>(&calls[1].arguments).unwrap(),
            serde_json::json!({
                "content": "export type Box<T> = { value: T };\n",
                "path": "src/box.ts"
            })
        );

        let v32 = "Thinking.\n\
<｜DSML｜function_calls>\n\
<｜DSML｜invoke name=\"todo\">\n\
</｜DSML｜invoke>\n\
</｜DSML｜function_calls>";
        let (cleaned, calls) = extract_trailing(v32).expect("v3.2 function_calls block");
        assert_eq!(cleaned, "Thinking.");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "todo");
        assert_eq!(calls[0].arguments, "{}");

        let ascii = "Check.\n<|DSML| calls><|DSML| invoke name=\"read\"><|DSML| parameter name=\"path\" string=\"true\">a.rs</|DSML| parameter></|DSML| invoke></|DSML| calls>";
        let (_, calls) = extract_trailing(ascii).expect("ascii DSML block");
        assert_eq!(calls[0].name, "read");
    }

    #[test]
    fn rejects_incomplete_non_trailing_or_malformed_dsml_blocks() {
        for invalid in [
            "Ordinary reasoning without tool calls.",
            // Trailing text after DSML block
            "<｜DSML｜ calls><｜DSML｜ invoke name=\"read\"></｜DSML｜ invoke></｜DSML｜ calls>\nactually never mind",
            // Unclosed wrapper
            "<｜DSML｜ calls><｜DSML｜ invoke name=\"read\"></｜DSML｜ invoke>",
            // Empty calls block
            "<｜DSML｜ calls></｜DSML｜ calls>",
            // Blank tool name
            "<｜DSML｜ calls><｜DSML｜ invoke name=\"  \"></｜DSML｜ invoke></｜DSML｜ calls>",
            // Invalid JSON when string="false"
            "<｜DSML｜ calls><｜DSML｜ invoke name=\"edit\"><｜DSML｜ parameter name=\"edits\" string=\"false\">{bad json</｜DSML｜ parameter></｜DSML｜ invoke></｜DSML｜ calls>",
            // Duplicate parameter name
            "<｜DSML｜ calls><｜DSML｜ invoke name=\"read\"><｜DSML｜ parameter name=\"path\" string=\"true\">a</｜DSML｜ parameter><｜DSML｜ parameter name=\"path\" string=\"true\">b</｜DSML｜ parameter></｜DSML｜ invoke></｜DSML｜ calls>",
        ] {
            assert!(
                extract_trailing(invalid).is_none(),
                "expected rejection for: {invalid}"
            );
        }
    }
}
