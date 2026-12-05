use anyhow::{Context, Result, bail};
use pp_config::config::HookEvent;
use pp_runtime::agent::{HookEntry, HookListing};
use ratatui::text::Span;
use std::{fmt::Write as _, io, num::NonZeroUsize};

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

pub(crate) enum Row<'a> {
    Heading(HookEvent),
    Entry(&'a HookEntry),
    Gap,
}

pub(crate) fn rows(listing: &HookListing) -> impl Iterator<Item = Row<'_>> {
    listing
        .groups
        .iter()
        .enumerate()
        .flat_map(|(index, group)| {
            let gap = (index > 0).then_some(Row::Gap);
            gap.into_iter()
                .chain(std::iter::once(Row::Heading(group.event)))
                .chain(group.entries.iter().map(Row::Entry))
        })
}

pub(crate) fn event_description(event: HookEvent) -> &'static str {
    match event {
        HookEvent::SessionStart => "when a session starts",
        HookEvent::UserPromptSubmit => "when a prompt is submitted",
        HookEvent::PreToolUse => "before tool execution",
        HookEvent::PostToolUse => "after successful tool execution",
        HookEvent::PostToolUseFailure => "after failed tool execution",
        HookEvent::Stop => "before the agent finishes responding",
    }
}

pub(crate) const SOURCE_WIDTH: usize = "[Project] ".len();
pub(crate) const MAX_COMMAND_WIDTH: usize = 50;
pub(crate) const COLUMN_GAP: usize = 2;

pub(crate) struct EntryText {
    pub source: &'static str,
    pub command: String,
    pub details: String,
}

impl EntryText {
    pub(crate) fn new(entry: &HookEntry, next_number: &mut usize) -> Self {
        let command = match &entry.args {
            Some(args) => std::iter::once(entry.command.as_str())
                .chain(args.iter().map(String::as_str))
                .map(command_word)
                .collect::<Vec<_>>()
                .join(" "),
            None => entry.command.clone(),
        };

        let mut details = String::new();
        let source = if let Some(native) = &entry.native {
            let status = if entry.enabled { "enabled" } else { "disabled" };
            let _ = write!(details, "#{} {status} · ", *next_number);
            *next_number += 1;
            if native.project {
                "[Project]"
            } else {
                "[User]"
            }
        } else {
            if let Some(plugin) = &entry.plugin_name {
                let _ = write!(details, "{plugin} · ");
            }
            "[Plugin]"
        };
        if entry.matcher != "*" {
            let _ = write!(details, "{} · ", entry.matcher);
        }
        details.push_str("command");
        Self {
            source,
            command: single_line(&command),
            details: single_line(&details),
        }
    }
}

fn command_word(word: &str) -> String {
    let word = pp_core::logging::diagnostic_text(word);
    if !word.is_empty()
        && word
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_./:+,@%-".contains(&byte))
    {
        word
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

pub(crate) fn write_listing(listing: &HookListing, output: &mut impl io::Write) -> io::Result<()> {
    if let Some(message) = empty_message(listing) {
        return writeln!(output, "{message}");
    }

    let mut number = 1;
    for row in rows(listing) {
        match row {
            Row::Heading(event) => {
                writeln!(output, "{}  {}", event.as_str(), event_description(event))?;
            }
            Row::Entry(entry) => {
                let EntryText {
                    source,
                    command,
                    details,
                } = EntryText::new(entry, &mut number);
                let gap =
                    COLUMN_GAP + MAX_COMMAND_WIDTH.saturating_sub(Span::raw(&command).width());
                writeln!(
                    output,
                    "{source:SOURCE_WIDTH$}{command}{:gap$}{details}",
                    ""
                )?;
            }
            Row::Gap => writeln!(output)?,
        }
    }
    Ok(())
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
