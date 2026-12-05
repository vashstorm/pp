use anyhow::{Context, Result, bail};
use pp_runtime::agent::{HookEntry, HookListing};
use std::{fmt::Write as _, num::NonZeroUsize};

pub(crate) const USAGE: &str = "/hooks [list|enable ID|disable ID]";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    List,
    Set { number: NonZeroUsize, enabled: bool },
}

impl Action {
    pub(crate) fn parse(argument: &str) -> Result<Self> {
        let words: Vec<_> = argument.split_whitespace().collect();
        match words.as_slice() {
            [] | ["list"] => Ok(Self::List),
            [action @ ("enable" | "disable"), number] => Ok(Self::Set {
                number: number
                    .parse()
                    .with_context(|| format!("usage: {USAGE} (ID must be a positive number)"))?,
                enabled: *action == "enable",
            }),
            _ => bail!("usage: {USAGE}"),
        }
    }
}

pub(crate) fn native_id(listing: &HookListing, number: NonZeroUsize) -> Result<&str> {
    if let Some(message) = empty_message(listing) {
        bail!("{message}");
    }
    listing
        .groups
        .iter()
        .flat_map(|group| &group.entries)
        .filter_map(|entry| entry.native.as_ref())
        .nth(number.get() - 1)
        .map(|native| native.id.as_str())
        .context("Unknown native hook ID. Use /hooks list to see available IDs.")
}

pub(crate) fn empty_message(listing: &HookListing) -> Option<&'static str> {
    if !listing.enabled {
        Some("Lifecycle hooks are disabled for this run (--no-hooks).")
    } else if listing.groups.is_empty() {
        Some("No lifecycle hooks are configured.")
    } else {
        None
    }
}

pub(crate) fn entry_text(entry: &HookEntry) -> String {
    let mut text = String::new();
    if let Some(plugin) = &entry.plugin_name {
        let _ = write!(text, "[plugin:{plugin}] ");
    }
    if entry.matcher != "*" {
        let _ = write!(text, "[match:{}] ", entry.matcher);
    }
    text.push_str(&entry.command);
    if let Some(args) = &entry.args {
        let _ = write!(text, " {args:?}");
    }
    single_line(&text)
}

pub(crate) fn numbered_entry_text(entry: &HookEntry, next_number: &mut usize) -> String {
    let text = entry_text(entry);
    let Some(native) = &entry.native else {
        return text;
    };
    let number = *next_number;
    *next_number += 1;
    let status = if entry.enabled { "enabled" } else { "disabled" };
    let source = if native.project { "project" } else { "user" };
    format!("{number}. [{status}] [{source}] {text}")
}

pub(crate) fn single_line(text: &str) -> String {
    let redacted = pp_core::logging::diagnostic_text(text);
    let mut escaped = String::with_capacity(redacted.len());
    for character in redacted.chars() {
        if character.is_control() {
            escaped.extend(character.escape_default());
        } else {
            escaped.push(character);
        }
    }
    escaped
}
