//! Line-mode event output: stdout/stderr deltas, shell run status and context
//! compaction results.

use anyhow::{Context, Result};
use std::io::{self, Write};

use pp_core::cancellation;
use pp_core::context;
use pp_core::events;
use pp_runtime::agent;

// Display failures must not interrupt recording results of tools that already ran.
pub(crate) fn cli_write(
    writer: &mut impl Write,
    text: &str,
    broken: &mut bool,
    first_error: &mut Option<io::Error>,
) {
    if *broken {
        return;
    }
    if let Err(error) = writer
        .write_all(text.as_bytes())
        .and_then(|()| writer.flush())
    {
        *broken = true;
        if first_error.is_none() {
            *first_error = Some(error);
        }
    }
}

// Stops appending once the head/tail window scrolls, and only re-displays the final
// tail window at the end, so the head is never printed repeatedly.
pub(crate) fn cli_output_delta(output: &str, previous: &mut String, finished: bool) -> String {
    if let Some(delta) = output.strip_prefix(previous.as_str()) {
        let delta = delta.to_owned();
        previous.push_str(&delta);
        delta
    } else if finished {
        let tail = output
            .find("[OUTPUT TRUNCATED:")
            .map_or(output, |offset| &output[offset..]);
        format!("\n[Final output preview]\n{tail}")
    } else {
        String::new()
    }
}

pub(crate) fn cli_output_text(
    output: &str,
    previous: &mut String,
    finished: bool,
    label: &str,
) -> String {
    let delta = cli_output_delta(output, previous, finished);
    if delta.is_empty() {
        if finished && !previous.is_empty() && !previous.ends_with('\n') {
            "\n".into()
        } else {
            String::new()
        }
    } else {
        format!(
            "[{label} output] {delta}{}",
            if finished && !delta.ends_with('\n') {
                "\n"
            } else {
                ""
            }
        )
    }
}

pub(crate) fn cli_output_result(
    value: &serde_json::Value,
    previous: &mut String,
    label: &str,
) -> String {
    let mut text = cli_output_text(
        value["output"].as_str().unwrap_or_default(),
        previous,
        true,
        label,
    );
    let notice = pp_workspace::output::notice(value);
    if !notice.is_empty() {
        text.push_str(&notice);
        text.push('\n');
    }
    if let Some(notice) = pp_workspace::output::pipeline_failure_notice(value) {
        text.push('[');
        text.push_str(&notice);
        text.push_str(
            "]
",
        );
    }
    text
}

pub(crate) fn run_cli_shell(
    agent: &mut agent::Agent,
    command: &str,
    stderr: &mut impl Write,
) -> Result<()> {
    use events::{AgentEvent, OutputStream};
    let mut broken = false;
    let mut first_error = None;
    let mut newline = true;
    let mut streamed_output = String::new();
    let call_id = format!("{}cli", events::MANUAL_SHELL_CALL_PREFIX);
    let result = agent.run_shell(
        command,
        &call_id,
        &cancellation::CancellationToken::new(),
        &mut |event| match event {
            AgentEvent::ToolStarted { .. } => {
                cli_write(stderr, "shell: running\n", &mut broken, &mut first_error)
            }
            AgentEvent::ToolShellSnapshot { .. } => {}
            AgentEvent::ToolOutputSnapshot { output, .. } => {
                let delta = cli_output_text(&output, &mut streamed_output, false, "shell");
                cli_write(stderr, &delta, &mut broken, &mut first_error);
                newline = delta.ends_with('\n');
            }
            AgentEvent::ToolOutput { stream, text, .. } => {
                let label = match stream {
                    OutputStream::Stdout => "stdout",
                    OutputStream::Stderr => "stderr",
                };
                cli_write(
                    stderr,
                    &format!("[shell {label}] {text}"),
                    &mut broken,
                    &mut first_error,
                );
                newline = text.ends_with('\n');
            }
            AgentEvent::ToolFinished { result, .. } => {
                if result["output"].is_string() {
                    cli_write(
                        stderr,
                        &cli_output_result(&result, &mut streamed_output, "shell"),
                        &mut broken,
                        &mut first_error,
                    );
                }
                if !newline {
                    cli_write(stderr, "\n", &mut broken, &mut first_error);
                }
                let status = if result["cancelled"] == true {
                    "shell: cancelled".to_owned()
                } else if result["timed_out"] == true {
                    "shell: timed out".to_owned()
                } else if let Some(code) = result["exit_code"].as_i64() {
                    format!("shell: exit {code}")
                } else {
                    "shell: failed".to_owned()
                };
                cli_write(
                    stderr,
                    &format!("{status}\n"),
                    &mut broken,
                    &mut first_error,
                );
                for key in ["error", "warning"] {
                    if let Some(message) = result[key].as_str() {
                        cli_write(
                            stderr,
                            &format!("shell: {message}\n"),
                            &mut broken,
                            &mut first_error,
                        );
                    }
                }
                if let Some(warnings) = result["warnings"].as_array() {
                    for warning in warnings.iter().filter_map(serde_json::Value::as_str) {
                        cli_write(
                            stderr,
                            &format!("shell: {warning}\n"),
                            &mut broken,
                            &mut first_error,
                        );
                    }
                }
                if result["stdout_truncated"] == true
                    || result["stderr_truncated"] == true
                    || result["truncated"] == true
                {
                    cli_write(
                        stderr,
                        "shell: output truncated\n",
                        &mut broken,
                        &mut first_error,
                    );
                }
            }
            _ => {}
        },
    );
    if result.as_ref().is_err_and(|error| {
        error
            .chain()
            .any(|cause| cause.is::<cancellation::CleanupError>())
    }) {
        return result;
    }
    if let Some(error) = first_error {
        return Err(error).context("writing shell output");
    }
    result
}

#[cfg(debug_assertions)]
fn run_cli_web_search_queries(
    queries: &[String],
    stderr: &mut impl Write,
    mut exec: impl FnMut(
        &str,
        &str,
        &cancellation::CancellationToken,
        &mut dyn FnMut(events::AgentEvent),
    ) -> Result<()>,
) -> Result<()> {
    let token = cancellation::CancellationToken::new();
    run_cli_web_search_with(stderr, |emit| {
        for (index, query) in queries.iter().enumerate() {
            if token.is_cancelled() {
                break;
            }
            let call_id = cli_web_search_call_id(queries.len(), index);
            exec(query, &call_id, &token, emit)?;
        }
        Ok(())
    })
}

#[cfg(debug_assertions)]
pub(crate) fn run_cli_web_search(
    agent: &mut agent::Agent,
    queries: &[String],
    provider: Option<pp_config::config::WebSearchProvider>,
    stderr: &mut impl Write,
) -> Result<()> {
    run_cli_web_search_queries(queries, stderr, |query, call_id, token, emit| {
        agent.run_web_search(query, provider, call_id, token, emit)
    })
}

#[cfg(debug_assertions)]
pub(crate) fn run_cli_web_search_standalone(
    queries: &[String],
    provider: Option<pp_config::config::WebSearchProvider>,
    stderr: &mut impl Write,
) -> Result<()> {
    let cwd = std::env::current_dir().context("determining current directory")?;
    run_cli_web_search_queries(queries, stderr, |query, call_id, token, emit| {
        agent::run_web_search_standalone(&cwd, None, query, provider, call_id, token, emit)
    })
}

#[cfg(debug_assertions)]
fn cli_web_search_call_id(total: usize, index: usize) -> String {
    if total == 1 {
        "test-web-search-cli".to_owned()
    } else {
        format!("test-web-search-cli-{}", index + 1)
    }
}

#[cfg(debug_assertions)]
fn run_cli_web_search_with(
    stderr: &mut impl Write,
    run: impl FnOnce(&mut dyn FnMut(events::AgentEvent)) -> Result<()>,
) -> Result<()> {
    use events::AgentEvent;
    let mut broken = false;
    let mut first_error = None;
    let mut emit = |event: AgentEvent| match event {
        AgentEvent::ToolStarted { .. } => cli_write(
            stderr,
            "tool web_search: running\n",
            &mut broken,
            &mut first_error,
        ),
        AgentEvent::ToolFinished { result, .. } => {
            if result["ok"] == true {
                if let (Some(provider), Some(count)) = (
                    result["provider_label"]
                        .as_str()
                        .or_else(|| result["provider"].as_str()),
                    result["details"]["source_count"].as_u64(),
                ) {
                    let noun = if count == 1 { "result" } else { "results" };
                    cli_write(
                        stderr,
                        &format!("web_search: {provider} ({count} {noun})\n"),
                        &mut broken,
                        &mut first_error,
                    );
                }
                if let Some(content) = result["content"].as_str()
                    && !content.is_empty()
                {
                    cli_write(
                        stderr,
                        &format!("{}\n", pp_core::text::display_text(content)),
                        &mut broken,
                        &mut first_error,
                    );
                }
                cli_write(
                    stderr,
                    "tool web_search: ok\n",
                    &mut broken,
                    &mut first_error,
                );
            } else {
                if let Some(error) = result["error"].as_str() {
                    cli_write(
                        stderr,
                        &format!("{}\n", pp_core::text::display_text(error)),
                        &mut broken,
                        &mut first_error,
                    );
                }
                cli_write(
                    stderr,
                    "tool web_search: failed\n",
                    &mut broken,
                    &mut first_error,
                );
            }
        }
        _ => {}
    };
    let result = run(&mut emit);
    if result.as_ref().is_err_and(|error| {
        error
            .chain()
            .any(|cause| cause.is::<cancellation::CleanupError>())
    }) {
        return result;
    }
    if let Some(error) = first_error {
        return Err(error).context("writing web_search output");
    }
    result
}

pub(crate) fn cli_context_event(
    event: events::AgentEvent,
    usage: &mut Option<context::ContextUsage>,
    stderr: &mut impl Write,
    broken: &mut bool,
    first_error: &mut Option<io::Error>,
) {
    match event {
        events::AgentEvent::ContextUpdated { usage: current } => *usage = Some(current),
        events::AgentEvent::CompactionStarted { .. } => {
            cli_write(stderr, "Compacting context...\n", broken, first_error)
        }
        events::AgentEvent::CompactionFinished {
            before_tokens,
            after_tokens,
        } => cli_write(
            stderr,
            &format!("Context compacted: ~{before_tokens} → ~{after_tokens} tokens (estimated)\n"),
            broken,
            first_error,
        ),
        _ => {}
    }
}

pub(crate) fn run_cli_compaction(
    agent: &mut agent::Agent,
    focus: Option<&str>,
    stderr: &mut impl Write,
) -> Result<()> {
    use agent::context::CompactionOutcome;
    let mut usage = None;
    let mut broken = false;
    let mut first_error = None;
    let result = agent.compact(
        focus,
        &cancellation::CancellationToken::new(),
        &mut |event| {
            cli_context_event(event, &mut usage, stderr, &mut broken, &mut first_error);
        },
    );
    match &result {
        Ok(CompactionOutcome::Unchanged) => cli_write(
            stderr,
            "Nothing to compact.\n",
            &mut broken,
            &mut first_error,
        ),
        Ok(CompactionOutcome::Cancelled) => cli_write(
            stderr,
            "Context compaction cancelled.\n",
            &mut broken,
            &mut first_error,
        ),
        _ => {}
    }
    if let Some(id) = agent.take_session_notice() {
        cli_write(
            stderr,
            &format!("Session: {id}\n"),
            &mut broken,
            &mut first_error,
        );
    }
    let usage = match usage {
        Some(usage) => usage,
        None => agent.context_usage()?,
    };
    cli_write(
        stderr,
        &usage.cli_status(&agent.current_model().reference),
        &mut broken,
        &mut first_error,
    );
    if let Some(error) = first_error {
        return Err(error).context("writing context output");
    }
    result.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_output_delta_appends_prefix_keeps_rewrites_and_shows_truncated_tail_once() {
        // (previous, output, finished, expected delta, expected previous afterwards)
        let cases = [
            ("a", "ab", false, "b", "ab"),
            ("ab", "abc\n", false, "c\n", "abc\n"),
            ("a", "zz", false, "", "a"),
            ("a", "zz", true, "\n[Final output preview]\nzz", "a"),
            (
                "abc",
                "xyz\n[OUTPUT TRUNCATED: 10 lines]\ntail",
                true,
                "\n[Final output preview]\n[OUTPUT TRUNCATED: 10 lines]\ntail",
                "abc",
            ),
        ];
        for (previous, output, finished, expected_delta, expected_previous) in cases {
            let mut previous = previous.to_owned();
            let delta = cli_output_delta(output, &mut previous, finished);
            assert_eq!(delta, expected_delta, "output {output:?}");
            assert_eq!(previous, expected_previous, "output {output:?}");
        }
    }
}
