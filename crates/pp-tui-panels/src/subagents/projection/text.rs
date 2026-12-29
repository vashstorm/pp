//! Summary text helpers: case-insensitive subsequence matching, single-line truncation and argument summaries.

use super::*;

/// Case-insensitive subsequence match (both sides already lowercased).
pub(super) fn fuzzy(needle: &str, haystack: &str) -> bool {
    let mut characters = haystack.chars();
    needle
        .chars()
        .all(|wanted| characters.any(|found| found == wanted))
}

/// Single-line summary: fold newlines/tabs and cap the number of Unicode scalars.
pub(in crate::subagents) fn truncate(text: &str) -> String {
    let folded: String = text
        .chars()
        .take(SUMMARY_SCALARS + 1)
        .map(|c| match c {
            '\n' | '\r' | '\t' => ' ',
            other => other,
        })
        .collect();
    pp_core::text::truncate_chars(&folded, SUMMARY_SCALARS, "…")
        .trim_end()
        .to_owned()
}

pub(super) fn summarize_arguments(arguments: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return truncate(arguments);
    };
    ["description", "path", "pattern", "command", "url", "input"]
        .iter()
        .filter_map(|key| value.get(key).and_then(serde_json::Value::as_str))
        .find(|text| !text.trim().is_empty())
        .map_or_else(|| truncate(arguments), truncate)
}

pub fn now_ms() -> u64 {
    pp_core::util::now_ms()
}
