//! TUI session cost and task title; subagents inherit the root session's accounting handle.
use super::*;
use async_openai::types::responses::{OutputItem, SummaryPart};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(super) struct Runtime {
    pub(super) view: Option<pp_config::task_status::View>,
    pub(super) accounting: Option<pp_config::task_status::Ledger>,
}

impl Agent {
    pub fn enable_task_status(&mut self, view: pp_config::task_status::View) {
        self.task_status.view = Some(view);
        if self.journal.id().is_some() {
            self.restore_session_cost();
        } else {
            self.clear_session_cost();
        }
    }

    pub(super) fn restore_session_cost(&mut self) {
        self.set_task_accounting(None);
        if let Some(view) = &self.task_status.view
            && let Some(file) = self.journal.active_session_path()
        {
            let history = pp_stats::session_cost(&file).unwrap_or_else(|_| {
                tracing::warn!(event = "session_cost_history_unavailable");
                Default::default()
            });
            let ledger = view.restore(&self.catalog, history);
            self.set_task_accounting(Some(ledger));
        }
    }

    pub(super) fn clear_session_cost(&mut self) {
        self.set_task_accounting(None);
        if let Some(view) = &self.task_status.view {
            view.clear();
        }
    }

    pub(crate) fn set_task_accounting(&mut self, ledger: Option<pp_config::task_status::Ledger>) {
        self.task_status.accounting = ledger.clone();
        self.client.set_task_accounting(ledger.clone());
        if let Some(binding) = &self.subagent {
            binding.set_accounting(ledger);
        }
    }

    pub(super) fn begin_task_status(&mut self) {
        if let Some(view) = &self.task_status.view {
            let ledger = view.begin(&self.catalog);
            self.set_task_accounting(Some(ledger));
        } else {
            self.client
                .set_task_accounting(self.task_status.accounting.clone());
        }
    }

    pub(super) fn continue_task_status(&mut self) {
        if let Some(view) = &self.task_status.view {
            let ledger = view.accounting(&self.catalog);
            self.set_task_accounting(Some(ledger));
        } else {
            self.client
                .set_task_accounting(self.task_status.accounting.clone());
        }
    }
}

pub(super) fn record_summary_title(ledger: &pp_config::task_status::Ledger, output: &[OutputItem]) {
    let title = output
        .iter()
        .filter_map(|item| match item {
            OutputItem::Reasoning(reasoning) => Some(&reasoning.summary),
            _ => None,
        })
        .flatten()
        .find_map(|part| {
            let SummaryPart::SummaryText(part) = part;
            let title = normalize_title(&part.text);
            (!title.is_empty()).then_some(title)
        });
    if let Some(title) = title {
        ledger.title(title);
    }
}

fn normalize_title(text: &str) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean: String = clean.chars().filter(|ch| !ch.is_control()).collect();
    // A provider may return a DSML tool call as content, so check the full reply
    // before truncating.
    if ["<｜DSML｜", "</｜DSML｜", "<|DSML|", "</|DSML|"]
        .iter()
        .any(|marker| clean.contains(marker))
    {
        return String::new();
    }
    let mut result = String::new();
    for ch in clean.trim_matches(['"', '\'', '`']).graphemes(true) {
        if format!("{result}{ch}").width() > 32 {
            break;
        }
        result.push_str(ch);
    }
    result.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn task_title_normalization_and_dsml_rejection() {
        assert_eq!(
            normalize_title("  \"fix\n session history\"  "),
            "fix session history"
        );
        let title = normalize_title(&"中🙂".repeat(40));
        assert_eq!(title.width(), 32);
        assert_eq!(normalize_title("a\u{1b}b\r\nc"), "ab c");

        // A provider may stream a DSML tool call as content; it must never become a title.
        for reply in [
            "<｜DSML｜ calls>\n<｜DSML｜ invoke",
            "<|DSML|tool_calls>",
            "</｜DSML｜invoke>",
            "This task title is longer than 32 columns\n<｜DSML｜invoke",
        ] {
            assert_eq!(normalize_title(reply), "", "{reply:?}");
        }
        assert_eq!(normalize_title("Fix DSML parsing"), "Fix DSML parsing");
    }
}
