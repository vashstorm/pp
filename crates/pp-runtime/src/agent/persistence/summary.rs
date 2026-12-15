//! Shared rules for the session list projection: header validation, record classification
//! and terminal status determination.
//!
//! `persistence::index` reuses these rules when streaming the derived projection per file,
//! so there is no second summary/status implementation.

use super::{Header, compact_summary, parse_timestamp};
use anyhow::{Result, ensure};
use serde::Deserialize;

const APPROVED_PLAN_PREFIX: &str = "Implement the explicitly approved plan below.";
const LISTED_EXECUTE_PREFIX: &str =
    "Execute the selected Markdown plan below after local approval.";
const LISTED_CONTINUE_PREFIX: &str = "Continue planning the selected Markdown plan below.";

/// Whether a cached catalog summary came from a legacy synthetic plan prompt whose derived row
/// should be re-projected under the current listing rules.
pub(super) fn needs_reindex(summary: &str) -> bool {
    summary.starts_with(APPROVED_PLAN_PREFIX)
        || summary.starts_with(LISTED_EXECUTE_PREFIX)
        || summary.starts_with(LISTED_CONTINUE_PREFIX)
}

fn is_listed_plan_open_prompt(content: &str) -> bool {
    (content.starts_with(LISTED_EXECUTE_PREFIX) || content.starts_with(LISTED_CONTINUE_PREFIX))
        && content.contains("\n\nPlan id: ")
        && content.contains("[Selected Markdown snapshot]")
}

fn extract_plan_prompt_title(content: &str, open_tag: &str, close_tag: &str) -> Option<String> {
    let (_, after_open) = content.split_once(open_tag)?;
    let body = after_open.strip_prefix('\n').unwrap_or(after_open);
    let snapshot = body
        .split_once(close_tag)
        .map_or(body, |(snapshot, _)| snapshot);
    let file_name = content
        .lines()
        .find_map(|line| line.strip_prefix("Path:"))
        .map(str::trim)
        .and_then(|path| path.rsplit(['/', '\\']).next())
        .filter(|name| !name.is_empty())
        .unwrap_or("");
    let title = pp_core::plan::plan_display_title(snapshot, file_name);
    let compact = compact_summary(&title, 80);
    (!compact.is_empty()).then_some(compact)
}

/// Validate and return the session header from the first journal line (with its complete
/// trailing newline): kind must be session, the version must be supported, id must match the
/// file name, cwd must be absolute and the timestamp must parse.
#[cfg(test)]
pub(super) fn header(line: &[u8], id: &str) -> Result<Header> {
    ensure!(line.ends_with(b"\n"), "incomplete session header");
    let header: Header =
        serde_json::from_slice(line).map_err(|_| anyhow::anyhow!("invalid session header"))?;
    validate_header(&header, id)?;
    Ok(header)
}

pub(super) fn header_value(value: serde_json::Value, id: &str) -> Result<Header> {
    let header: Header =
        serde_json::from_value(value).map_err(|_| anyhow::anyhow!("invalid session header"))?;
    validate_header(&header, id)?;
    Ok(header)
}

fn validate_header(header: &Header, id: &str) -> Result<()> {
    ensure!(
        header.kind == "session",
        "first record must be a session header"
    );
    ensure!(header.id == id, "session ID does not match filename");
    ensure!(
        header.cwd.is_absolute(),
        "session working directory must be absolute"
    );
    parse_timestamp(&header.timestamp)?;
    Ok(())
}

#[derive(Deserialize)]
struct SummaryEntry {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, rename = "customType")]
    custom_type: String,
    #[serde(default)]
    data: Option<serde_json::Value>,
    #[serde(default)]
    message: Option<SummaryMessage>,
}

#[derive(Deserialize)]
#[serde(tag = "role")]
enum SummaryMessage {
    #[serde(rename = "user")]
    User { content: String },
    #[serde(rename = "assistant")]
    Assistant {
        #[serde(default)]
        content: Vec<SummaryContent>,
        #[serde(default, rename = "stopReason")]
        stop_reason: String,
        #[serde(default, rename = "ppReplay")]
        replay: Option<SummaryReplay>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct SummaryReplay {
    #[serde(default)]
    order: Vec<SummaryStep>,
}
#[derive(Deserialize)]
#[serde(tag = "kind")]
enum SummaryStep {
    #[serde(rename = "finish")]
    Finish { text: Option<String> },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub(super) struct SummaryContent {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    text: String,
}

/// Classification of one complete journal record; a JSON parse failure makes it a bad
/// record, which the caller handles with the "before/after the first user" rule.
pub(super) enum Classified {
    /// The actual body of a `type=message`, `role=user` record; only these records enter the
    /// prompt index.
    User(String),
    /// The content parts of a `type=message`, `role=assistant` record; used only for the
    /// first preview.
    Assistant(Vec<SummaryContent>, bool),
    /// User-assigned custom session title from `pp.title`; latest wins over the first prompt.
    Title(String),
    Compaction,
    /// Remaining records (native state, events, tool results, ...) do not take part in the
    /// projection.
    Other(Option<bool>),
}

/// Classify one complete record line according to the listing summary rules.
#[cfg(test)]
pub(super) fn classify(line: &[u8]) -> Result<Classified> {
    let entry: SummaryEntry =
        serde_json::from_slice(line).map_err(|_| anyhow::anyhow!("invalid session record"))?;
    classify_entry(entry)
}

/// Classify one already-expanded record value according to the listing summary rules.
pub(super) fn classify_value(value: serde_json::Value) -> Result<Classified> {
    let entry: SummaryEntry =
        serde_json::from_value(value).map_err(|_| anyhow::anyhow!("invalid session record"))?;
    classify_entry(entry)
}

fn classify_entry(entry: SummaryEntry) -> Result<Classified> {
    if entry.custom_type == "pp.session_state"
        && entry
            .data
            .as_ref()
            .is_some_and(|data| data["compaction"] == true)
    {
        return Ok(Classified::Compaction);
    }
    if entry.custom_type == "pp.title" {
        let title = entry
            .data
            .as_ref()
            .and_then(|data| data.get("title"))
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("invalid session title record"))?;
        return Ok(Classified::Title(title.to_owned()));
    }
    if matches!(entry.custom_type.as_str(), "pp.error" | "pp.cancelled") {
        return Ok(Classified::Other(Some(false)));
    }
    if entry.kind != "message" {
        return Ok(Classified::Other(None));
    }
    Ok(match entry.message {
        Some(SummaryMessage::User { content }) => Classified::User(content),
        Some(SummaryMessage::Assistant { stop_reason, .. })
            if matches!(stop_reason.as_str(), "aborted" | "error") =>
        {
            Classified::Other(Some(false))
        }
        Some(SummaryMessage::Assistant {
            mut content,
            stop_reason,
            replay,
        }) => {
            if let Some(replay) = replay
                && let Some(text) = replay.order.into_iter().rev().find_map(|step| match step {
                    SummaryStep::Finish { text } => Some(text.unwrap_or_else(|| {
                        content
                            .iter()
                            .filter(|part| part.kind == "text")
                            .map(|part| part.text.as_str())
                            .collect()
                    })),
                    SummaryStep::Other => None,
                })
            {
                content = vec![SummaryContent {
                    kind: "text".into(),
                    text,
                }];
            }
            Classified::Assistant(content, stop_reason == "stop")
        }
        _ => Classified::Other(None),
    })
}

impl Classified {
    pub(super) fn status(&self) -> Option<bool> {
        match self {
            Self::User(_) => Some(false),
            Self::Assistant(_, done) => Some(*done),
            Self::Title(_) | Self::Compaction => None,
            Self::Other(status) => *status,
        }
    }
}

/// Accumulator for the first user summary (80 characters), optional custom session title
/// (latest `pp.title` wins), and the first assistant text preview (200 characters), following
/// the same rules as the legacy listing entry point.
#[derive(Default)]
pub(super) struct Head {
    summary: Option<String>,
    plan_open_summary: Option<String>,
    has_activity: bool,
    title: Option<String>,
    compacted: bool,
    preview: String,
}

impl Head {
    pub(super) fn feed(&mut self, record: Classified) {
        match record {
            Classified::Compaction => self.compacted = true,
            Classified::User(content) => {
                if self.summary.is_none()
                    && self.plan_open_summary.is_none()
                    && is_listed_plan_open_prompt(&content)
                {
                    let extracted = extract_plan_prompt_title(
                        &content,
                        "[Selected Markdown snapshot]",
                        "[/Selected Markdown snapshot]",
                    )
                    .unwrap_or_else(|| compact_summary(&content, 80));
                    self.plan_open_summary = Some(extracted);
                } else {
                    self.has_activity = true;
                    self.summary.get_or_insert_with(|| {
                        if content.starts_with(APPROVED_PLAN_PREFIX)
                            && let Some(title) = extract_plan_prompt_title(
                                &content,
                                "[Approved Markdown snapshot]",
                                "[/Approved Markdown snapshot]",
                            )
                        {
                            return title;
                        }
                        compact_summary(&content, 80)
                    });
                }
            }
            Classified::Title(title) => {
                let compact = compact_summary(&title, 80);
                if !compact.is_empty() {
                    self.title = Some(compact);
                }
            }
            Classified::Assistant(content, _) => {
                self.has_activity = true;
                if self.preview.is_empty() {
                    self.preview = compact_summary(
                        &content
                            .iter()
                            .filter(|part| part.kind == "text")
                            .map(|part| part.text.as_str())
                            .collect::<Vec<_>>()
                            .join(" "),
                        200,
                    );
                }
            }
            Classified::Other(Some(_)) => {
                self.has_activity = true;
            }
            Classified::Other(None) => {}
        }
    }

    /// Whether the first real user message (or active plan-open session) has been seen; this is
    /// the boundary for the bad-record "whole file invalid / keep prefix" decision.
    pub(super) fn has_summary(&self) -> bool {
        self.compacted
            || self.summary.is_some()
            || (self.plan_open_summary.is_some() && self.has_activity)
    }

    /// A compacted session can outlive its last user record. Never fabricate a
    /// searchable user prompt just to keep the session in the picker.
    pub(super) fn finish(self) -> Option<(String, String)> {
        let summary = self
            .summary
            .or_else(|| {
                self.has_activity
                    .then_some(self.plan_open_summary)
                    .flatten()
            })
            .or_else(|| self.compacted.then(|| "Compacted session".to_owned()))?;
        Some((self.title.unwrap_or(summary), self.preview))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_classify_and_snapshot_summary_rules() {
        let id = format!("2026-10-17T01-02-03-{}", "a".repeat(32));
        let valid = format!(
            "{}\n",
            serde_json::json!({"type":"session","id":id,"timestamp":"2026-10-17T01:02:03Z","cwd":"/project"})
        );
        assert!(header(valid.as_bytes(), &id).is_ok());
        for broken in [
            "{\"type\":\"session\",\"version\":3,\"id\":\"mismatch\"}\n",
            "{\"type\":\"message\"}\n",
            "{\"type\":\"session\",\"version\":2}\n",
            "broken\n",
            "",
        ] {
            assert!(header(broken.as_bytes(), &id).is_err(), "{broken}");
        }

        let user = "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"  Fix\\ntests \"}}\n";
        let assistant = "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"thinking\",\"thinking\":\"hidden\"},{\"type\":\"text\",\"text\":\"Already\\nfixed\"}]}}\n";
        let other = "{\"type\":\"custom\",\"customType\":\"pp.native_append\",\"data\":{\"messages\":[]}}\n";
        assert!(classify(other.as_bytes()).is_ok());
        let mut head = Head::default();
        assert!(!head.has_summary());
        for line in [other, user, assistant] {
            head.feed(classify(line.as_bytes()).unwrap());
        }
        assert_eq!(
            head.finish().unwrap(),
            ("Fix tests".into(), "Already fixed".into())
        );
        // Non-string user content is treated as a bad record (consistent with the listing
        // rules).
        assert!(
            classify(
                "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":[]}}\n"
                    .as_bytes()
            )
            .is_err()
        );
        assert!(Head::default().finish().is_none());

        // The final assistant text in the snapshot wins over concatenated text fragments.
        for (finish, expected) in [
            (serde_json::json!({"kind":"finish"}), "prefixsuffix"),
            (
                serde_json::json!({"kind":"finish","text":"final replacement"}),
                "final replacement",
            ),
        ] {
            let message = serde_json::json!({"type":"message","message":{"role":"assistant","stopReason":"stop",
                "content":[{"type":"text","text":"prefix"},{"type":"thinking","thinking":"thought"},{"type":"text","text":"suffix"}],
                "ppReplay":{"version":1,"attempt":"fixture","order":[finish]}}});
            let mut head = Head::default();
            head.feed(Classified::User("question".into()));
            head.feed(classify(message.to_string().as_bytes()).unwrap());
            assert_eq!(head.finish().unwrap().1, expected);
            assert_eq!(
                super::super::replay::completed_text(&message["message"]).as_deref(),
                Some(expected)
            );
        }

        // Custom `pp.title` overrides the first user prompt without changing completion status
        // or listing a session that has no user message.
        let mut head = Head::default();
        let first_title = "{\"type\":\"custom\",\"customType\":\"pp.title\",\"data\":{\"title\":\"first name\"}}\n";
        let second_title = "{\"type\":\"custom\",\"customType\":\"pp.title\",\"data\":{\"title\":\"  final\\tname  \"}}\n";
        head.feed(classify(first_title.as_bytes()).unwrap());
        assert!(!head.has_summary());
        assert!(head.finish().is_none());

        let mut head = Head::default();
        let title_record = classify(first_title.as_bytes()).unwrap();
        assert_eq!(title_record.status(), None);
        head.feed(classify(user.as_bytes()).unwrap());
        head.feed(title_record);
        head.feed(classify(second_title.as_bytes()).unwrap());
        assert_eq!(head.finish().unwrap().0, "final name");

        assert!(
            classify("{\"type\":\"custom\",\"customType\":\"pp.title\",\"data\":{}}\n".as_bytes())
                .is_err()
        );

        // Unexecuted `/plan-list` selection stubs without follow-up activity are not listed,
        // while active ones fall back to the follow-up prompt or plan title.
        let stub_prompt = "Execute the selected Markdown plan below after local approval.\n\nPlan id: 0123456789abcdef0123456789abcdef\nPath: /home/u/.pp/plans/abcd/drafts/my-plan.md\n\n[Selected Markdown snapshot]\n# My Plan\n\n- [ ] step\n[/Selected Markdown snapshot]";
        let mut head = Head::default();
        head.feed(Classified::User(stub_prompt.into()));
        assert!(!head.has_summary());
        assert!(head.finish().is_none());

        let mut head = Head::default();
        head.feed(Classified::User(stub_prompt.into()));
        head.feed(Classified::User("refine step 2".into()));
        assert!(head.has_summary());
        assert_eq!(head.finish().unwrap().0, "refine step 2");

        let mut head = Head::default();
        head.feed(Classified::User(stub_prompt.into()));
        head.feed(Classified::Other(Some(false)));
        assert!(head.has_summary());
        assert_eq!(head.finish().unwrap().0, "My Plan");

        // Legacy approved-plan executions extract the plan display title (ignoring `#` inside
        // fenced code blocks and falling back to the filename stem when there is no H1).
        let approved_h1 = "Implement the explicitly approved plan below. Normal system, current project and skill rules still apply.\n\nApproved plan: 0123456789abcdef0123456789abcdef\nPath: /home/u/.pp/plans/abcd/drafts/fix-dup.md\nRevision: 1\n\n[Approved Markdown snapshot]\n# Fix duplicate sessions\n\n- [ ] done\n[/Approved Markdown snapshot]";
        let mut head = Head::default();
        head.feed(Classified::User(approved_h1.into()));
        assert_eq!(head.finish().unwrap().0, "Fix duplicate sessions");

        let approved_no_h1 = "Implement the explicitly approved plan below. Normal system, current project and skill rules still apply.\n\nApproved plan: 0123456789abcdef0123456789abcdef\nPath: /home/u/.pp/plans/abcd/drafts/increase-backend-logging.md\nRevision: 1\n\n[Approved Markdown snapshot]\n## Goals\n```sh\n# shell comment not h1\n```\n[/Approved Markdown snapshot]";
        let mut head = Head::default();
        head.feed(Classified::User(approved_no_h1.into()));
        assert_eq!(head.finish().unwrap().0, "increase-backend-logging");
    }
}
