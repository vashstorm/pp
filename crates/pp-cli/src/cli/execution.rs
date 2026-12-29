//! Line-mode execution unit: normal Agent tasks and the embedded mock scenarios of dev
//! builds.

use anyhow::{Context, Result};
use std::{io::Write, path::Path};

use super::banner::cli_lsp_report;
use super::events::{cli_context_event, cli_output_result, cli_output_text, cli_write};
use super::mcp_status;
use super::non_interactive::RunGuard;
use pp_core::cancellation;
use pp_core::events;
#[cfg(debug_assertions)]
use pp_mock_ai as mock_ai;
use pp_runtime::agent;

fn tool_start_summary(name: &str, arguments: &serde_json::Value) -> String {
    let pick = |key: &str| {
        arguments
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let raw = match name {
        "read" | "write" | "edit" => pick("path").or_else(|| pick("file_path")),
        "rg" => pick("pattern"),
        "glob" => pick("pattern").or_else(|| pick("path")),
        "bash" => pick("command"),
        "bash_task" => pick("action"),
        "eval" => pick("title").or_else(|| pick("code")),
        "web_search" => pick("query"),
        "task" => pick("description"),
        _ => pick("path")
            .or_else(|| pick("query"))
            .or_else(|| pick("command")),
    };
    let Some(text) = raw else {
        return String::new();
    };
    let single = text.lines().next().unwrap_or(text).trim();
    let sanitized = pp_core::text::display_text(single);
    const MAX_CHARS: usize = 72;
    if sanitized.chars().count() <= MAX_CHARS {
        sanitized.into_owned()
    } else {
        let mut out: String = sanitized.chars().take(MAX_CHARS - 1).collect();
        out.push('…');
        out
    }
}

/// Non-interactive task options (output mode, resume marker, schema buffer, output file
/// and cancellation guard).
#[derive(Default)]
pub struct NonInteractiveOptions<'a> {
    pub mode: super::json::OutputMode,
    pub resumed: bool,
    pub buffer_text: bool,
    pub output_file: Option<&'a Path>,
    pub guard: Option<&'a RunGuard>,
}

/// A single execution unit in line mode: a normal Agent task, or the embedded mock
/// scenario of a dev build.
enum CliExecution<'a> {
    Agent {
        agent: &'a mut agent::Agent,
        prompt: Option<&'a str>,
    },
    #[cfg(debug_assertions)]
    Mock {
        test: mock_ai::MockTest,
        endpoint: mock_ai::MockEndpoint,
    },
}

pub fn run_cli_task(
    agent: &mut agent::Agent,
    prompt: Option<&str>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> Result<()> {
    run_cli_execution(
        CliExecution::Agent { agent, prompt },
        false,
        None,
        stdout,
        stderr,
    )
    .map(|_| ())
}

pub fn run_cli_task_with_options(
    agent: &mut agent::Agent,
    prompt: Option<&str>,
    options: NonInteractiveOptions<'_>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
    result_written: &mut bool,
) -> Result<String> {
    match options.mode {
        super::json::OutputMode::Text => run_cli_execution(
            CliExecution::Agent { agent, prompt },
            options.buffer_text,
            options.guard,
            stdout,
            stderr,
        ),
        super::json::OutputMode::Json | super::json::OutputMode::StreamJson => {
            super::json::run_json_task(agent, prompt, &options, stdout, stderr, result_written)
        }
    }
}

/// dev/test-only entry point: runs a real Agent scenario against the embedded mock
/// server without touching the normal session.
#[cfg(debug_assertions)]
pub fn run_cli_mock_test(
    test: mock_ai::MockTest,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> Result<()> {
    let endpoint = mock_ai::current_endpoint()?;
    run_cli_execution(
        CliExecution::Mock { test, endpoint },
        false,
        None,
        stdout,
        stderr,
    )
    .map(|_| ())
}

fn run_cli_execution(
    mut execution: CliExecution<'_>,
    buffer_text: bool,
    guard: Option<&RunGuard>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> Result<String> {
    use events::{AgentEvent, OutputStream};
    match &execution {
        CliExecution::Agent { agent, .. } => {
            // Startup connects may still be running in the background: print the
            // per-server results and the overall status before the first task.
            mcp_status::wait(agent, stderr, guard.map(RunGuard::token));
            for warning in agent.mcp_view().warnings() {
                writeln!(stderr, "{warning}")?;
            }
        }
        #[cfg(debug_assertions)]
        CliExecution::Mock { .. } => {}
    }
    let mut first_error = None;
    let (mut out_broken, mut err_broken) = (false, false);
    let (mut visible, mut content, mut newline) = (false, false, true);
    let mut current_tool = None;
    let mut thinking_newline = true;
    let mut context_usage = None;
    let mut streamed_output = String::new();
    let mut final_text = String::new();
    let mut current_delta_text = String::new();
    let mut emit = |event: AgentEvent| {
        // Runtime metrics events only serve the TUI; the CLI prints none of them and
        // must not trigger a thinking newline.
        if matches!(
            &event,
            AgentEvent::ModelRequestStarted
                | AgentEvent::ToolArgumentsDelta { .. }
                | AgentEvent::ModelOutputProgress { .. }
                | AgentEvent::ModelRequestFinished { .. }
                | AgentEvent::UserInputAccepted { .. }
                | AgentEvent::UserInputRejected { .. }
                | AgentEvent::PlanProgressUpdated { .. }
                | AgentEvent::ProjectInstructionsLoaded { .. }
        ) {
            return;
        }
        if !matches!(
            &event,
            AgentEvent::ThinkingDelta { .. } | AgentEvent::ReasoningSummaryDelta { .. }
        ) && !thinking_newline
        {
            cli_write(stderr, "\n", &mut err_broken, &mut first_error);
            thinking_newline = true;
        }
        match event {
            event @ (AgentEvent::ContextUpdated { .. }
            | AgentEvent::CompactionStarted { .. }
            | AgentEvent::CompactionFinished { .. }) => cli_context_event(
                event,
                &mut context_usage,
                stderr,
                &mut err_broken,
                &mut first_error,
            ),
            AgentEvent::ModelAttemptFailed {
                attempt,
                model,
                error,
            } => {
                if visible && !newline {
                    cli_write(stdout, "\n", &mut out_broken, &mut first_error);
                }
                cli_write(
                    stderr,
                    &format!(
                        "Model attempt {attempt} failed; partial output is excluded from history.\nModel: {model}\nReason: {error}\n"
                    ),
                    &mut err_broken,
                    &mut first_error,
                );
                visible = false;
                newline = true;
                current_delta_text.clear();
            }
            AgentEvent::ModelRouteChanged { model, source, .. } => {
                cli_write(
                    stderr,
                    &format!("{}: {model}\n", source.describe()),
                    &mut err_broken,
                    &mut first_error,
                );
            }
            AgentEvent::AssistantStarted => {
                visible = false;
                content = false;
                newline = true;
                current_delta_text.clear();
            }
            AgentEvent::ThinkingDelta { text } | AgentEvent::ReasoningSummaryDelta { text } => {
                if !text.is_empty() {
                    thinking_newline = text.ends_with('\n');
                }
                cli_write(stderr, &text, &mut err_broken, &mut first_error);
            }
            AgentEvent::AssistantDelta {
                text,
                refusal: false,
            } => {
                if !text.is_empty() {
                    current_delta_text.push_str(&text);
                    if !buffer_text {
                        cli_write(stdout, &text, &mut out_broken, &mut first_error);
                        visible = true;
                        content |= !text.trim().is_empty();
                        newline = text.ends_with('\n');
                    }
                }
            }
            AgentEvent::AssistantDelta { refusal: true, .. } => {}
            AgentEvent::AssistantFinished { text } => {
                if !text.is_empty() {
                    final_text = text.clone();
                } else if !current_delta_text.is_empty() {
                    final_text = std::mem::take(&mut current_delta_text);
                }
                current_delta_text.clear();
                if !buffer_text {
                    if !content && !text.is_empty() {
                        cli_write(stdout, &text, &mut out_broken, &mut first_error);
                        visible = true;
                        newline = text.ends_with('\n');
                    }
                    if visible && !newline {
                        cli_write(stdout, "\n", &mut out_broken, &mut first_error);
                    }
                }
                visible = false;
                newline = true;
            }
            AgentEvent::ToolStarted {
                id,
                name,
                arguments,
            } => {
                let parsed: serde_json::Value =
                    serde_json::from_str(&arguments).unwrap_or(serde_json::Value::Null);
                let detail = tool_start_summary(&name, &parsed);
                let line = if detail.is_empty() {
                    format!("tool {name}: running\n")
                } else {
                    format!("tool {name}: {detail}\n")
                };
                cli_write(stderr, &line, &mut err_broken, &mut first_error);
                streamed_output.clear();
                current_tool = Some((id, name));
            }
            AgentEvent::FileChanged { .. } => {}
            AgentEvent::ToolOutputSnapshot { id, output } => {
                let name = current_tool
                    .as_ref()
                    .filter(|(current_id, _)| current_id == &id)
                    .map_or("tool", |(_, name)| name.as_str());
                if !matches!(name, "wait" | "read") {
                    let label = match name {
                        "bash" | "bash_task" => "bash",
                        other => other,
                    };
                    let delta = cli_output_text(&output, &mut streamed_output, false, label);
                    cli_write(stderr, &delta, &mut err_broken, &mut first_error);
                }
            }
            AgentEvent::ToolOutput { id, stream, text } => {
                let name = current_tool
                    .as_ref()
                    .filter(|(current_id, _)| current_id == &id)
                    .map_or("tool", |(_, name)| name.as_str());
                if name == "read" {
                    return;
                }
                let label = match stream {
                    OutputStream::Stdout => "stdout",
                    OutputStream::Stderr => "stderr",
                };
                cli_write(
                    stderr,
                    &format!("[{name} {label}] {text}"),
                    &mut err_broken,
                    &mut first_error,
                );
            }
            AgentEvent::ToolFinished { id, result } => {
                let is_read = current_tool
                    .as_ref()
                    .is_some_and(|(current_id, name)| current_id == &id && name == "read");
                if current_tool
                    .as_ref()
                    .is_some_and(|(current_id, name)| current_id == &id && name == "wait")
                    && let Some(jobs) = result["jobs"].as_array()
                {
                    let running = jobs
                        .iter()
                        .filter(|job| matches!(job["status"].as_str(), Some("queued" | "running")))
                        .count();
                    let suffix = if result["interrupted"] == true {
                        "; interrupted by steering"
                    } else if result["timed_out"] == true {
                        "; timed out"
                    } else {
                        ""
                    };
                    cli_write(
                        stderr,
                        &format!(
                            "wait: {} settled, {running} running{suffix}\n",
                            jobs.len() - running
                        ),
                        &mut err_broken,
                        &mut first_error,
                    );
                }
                let output_label = match current_tool
                    .as_ref()
                    .filter(|(current_id, _)| current_id == &id)
                    .map_or("tool", |(_, name)| name.as_str())
                {
                    "bash" | "bash_task" => "bash",
                    other => other,
                };
                if output_label == "ast_edit"
                    && let Some(files) = result["files"].as_array()
                {
                    for patch in files.iter().filter_map(|f| f["diff"].as_str()) {
                        cli_write(
                            stderr,
                            &format!("{}\n", pp_core::text::display_text(patch)),
                            &mut err_broken,
                            &mut first_error,
                        );
                    }
                }
                if matches!(
                    output_label,
                    "ast_grep" | "find" | "ast_edit" | "checkpoint" | "rewind"
                ) {
                    if let Some(error) = result["error"].as_str() {
                        cli_write(
                            stderr,
                            &format!("{output_label}: {}\n", pp_core::text::display_text(error)),
                            &mut err_broken,
                            &mut first_error,
                        );
                    } else if let Some(items) = result["matches"]
                        .as_array()
                        .or_else(|| result["results"].as_array())
                    {
                        cli_write(
                            stderr,
                            &format!("{output_label}: {} matches\n", items.len()),
                            &mut err_broken,
                            &mut first_error,
                        );
                    }
                }
                if !is_read && result["output"].is_string() {
                    cli_write(
                        stderr,
                        &cli_output_result(&result, &mut streamed_output, output_label),
                        &mut err_broken,
                        &mut first_error,
                    );
                }
                if current_tool.as_ref().is_some_and(|(current_id, name)| {
                    current_id == &id
                        && matches!(
                            name.as_str(),
                            "rg" | "glob" | "web_search" | "todo" | "read"
                        )
                }) {
                    let content = if is_read {
                        result["error"].as_str()
                    } else {
                        result["content"]
                            .as_str()
                            .or_else(|| result["error"].as_str())
                    };
                    if let Some(content) = content {
                        let content = if current_tool
                            .as_ref()
                            .is_some_and(|(_, name)| matches!(name.as_str(), "read" | "todo"))
                        {
                            pp_core::text::display_text(content)
                        } else {
                            std::borrow::Cow::Borrowed(content)
                        };
                        cli_write(
                            stderr,
                            &format!("{content}\n"),
                            &mut err_broken,
                            &mut first_error,
                        );
                    }
                    if let Some(warnings) = result["warnings"].as_array() {
                        for warning in warnings.iter().filter_map(serde_json::Value::as_str) {
                            cli_write(
                                stderr,
                                &format!("Warning: {warning}\n"),
                                &mut err_broken,
                                &mut first_error,
                            );
                        }
                    }
                }
                if !is_read
                    && result["kind"] == "image"
                    && let Some(content) = result["content"].as_str()
                {
                    cli_write(
                        stderr,
                        &format!("{content}\n"),
                        &mut err_broken,
                        &mut first_error,
                    );
                }
                if let (Some(task_id), Some(status)) =
                    (result["task_id"].as_str(), result["status"].as_str())
                {
                    cli_write(
                        stderr,
                        &format!("task {task_id}: {status}\n"),
                        &mut err_broken,
                        &mut first_error,
                    );
                }
                // Inline LspDiagnostics only come from write/edit; the lsp tool body is
                // displayed here.
                let lsp_content = current_tool
                    .as_ref()
                    .is_some_and(|(current_id, name)| current_id == &id && name.as_str() == "lsp");
                if lsp_content && let Some(content) = result["content"].as_str() {
                    cli_write(
                        stderr,
                        &format!("\n{}\n", pp_core::text::display_text(content)),
                        &mut err_broken,
                        &mut first_error,
                    );
                }
                if let Some((current_id, name)) = current_tool.take()
                    && current_id == id
                {
                    let status = if result["ok"] == true { "ok" } else { "failed" };
                    cli_write(
                        stderr,
                        &format!("\ntool {name}: {status}\n"),
                        &mut err_broken,
                        &mut first_error,
                    );
                }
            }
            AgentEvent::TodoSnapshot { phases, status, .. } => {
                let preview = if matches!(
                    status,
                    pp_core::plan::PlanStatus::Draft | pp_core::plan::PlanStatus::Ready
                ) {
                    " · Preview (not executing)"
                } else {
                    ""
                };
                cli_write(
                    stderr,
                    &format!(
                        "Plan tasks · {status:?}{preview}\n{}\n",
                        pp_core::text::display_text(&pp_tools::todo::format_summary(
                            &phases,
                            &[],
                            true
                        ))
                    ),
                    &mut err_broken,
                    &mut first_error,
                );
            }
            AgentEvent::TodoReminder {
                todos,
                attempt,
                max_attempts,
            } => {
                // stderr notice plus the open items; stdout keeps only assistant text.
                let open: Vec<&pp_core::todo::TodoItem> = todos
                    .iter()
                    .filter(|item| {
                        !matches!(
                            item.status,
                            pp_core::todo::TodoStatus::Completed
                                | pp_core::todo::TodoStatus::Abandoned
                        )
                    })
                    .collect();
                cli_write(
                    stderr,
                    &format!(
                        "{} incomplete todos - reminder {attempt}/{max_attempts}\n",
                        open.len()
                    ),
                    &mut err_broken,
                    &mut first_error,
                );
                for item in &open {
                    cli_write(
                        stderr,
                        &format!("  - {}\n", pp_core::text::display_text(&item.content)),
                        &mut err_broken,
                        &mut first_error,
                    );
                }
            }
            AgentEvent::RequestRetrying {
                reason,
                attempt,
                wait_ms,
                ..
            } => {
                cli_write(
                    stderr,
                    &format!(
                        "{reason}; retrying in {} (attempt {attempt})\n",
                        crate::format_wait(wait_ms)
                    ),
                    &mut err_broken,
                    &mut first_error,
                );
            }
            AgentEvent::LspDiagnostics { id, report } => {
                cli_lsp_report(
                    &report,
                    id.is_none(),
                    stderr,
                    &mut err_broken,
                    &mut first_error,
                );
            }
            AgentEvent::SubagentResultsInjected { run_ids } => {
                cli_write(
                    stderr,
                    &format!("subagent results injected: {}\n", run_ids.join(", ")),
                    &mut err_broken,
                    &mut first_error,
                );
            }
            // Hook diagnostics go to stderr only: stdout is still model prose and is not
            // model context either.
            AgentEvent::HookDiagnostic { event, message } => {
                cli_write(
                    stderr,
                    &format!(
                        "{} hook: {}\n",
                        pp_core::text::display_text(&event),
                        pp_core::text::display_text(&message)
                    ),
                    &mut err_broken,
                    &mut first_error,
                );
            }
            AgentEvent::AutoReviewStarted { tool } => {
                cli_write(
                    stderr,
                    &format!("auto_review: reviewing {tool}\n"),
                    &mut err_broken,
                    &mut first_error,
                );
            }
            AgentEvent::AutoReviewFinished {
                tool,
                passed,
                reason,
            } => {
                let verdict = if passed { "pass" } else { "deny" };
                cli_write(
                    stderr,
                    &format!("auto_review ({tool}): {verdict} — {reason}\n"),
                    &mut err_broken,
                    &mut first_error,
                );
            }
            AgentEvent::ModelRequestStarted
            | AgentEvent::ToolArgumentsDelta { .. }
            | AgentEvent::ModelOutputProgress { .. }
            | AgentEvent::ModelRequestFinished { .. }
            | AgentEvent::HookStatus { .. }
            | AgentEvent::UserInputAccepted { .. }
            | AgentEvent::UserInputRejected { .. }
            | AgentEvent::ProjectInstructionsLoaded { .. }
            | AgentEvent::PlanProgressUpdated { .. }
            | AgentEvent::ToolShellSnapshot { .. }
            | AgentEvent::TodoStateUpdated { .. } => {}
        }
    };
    let fallback_token = cancellation::CancellationToken::new();
    let cancellation = guard.map_or(&fallback_token, RunGuard::token);
    let outcome = match &mut execution {
        CliExecution::Agent { agent, prompt } => match prompt {
            Some(prompt) => agent.run(prompt, cancellation, None, &mut emit),
            None => agent.continue_session(cancellation, None, &mut emit),
        },
        #[cfg(debug_assertions)]
        CliExecution::Mock { test, endpoint } => {
            mock_ai::run_test(*test, endpoint.clone(), None, cancellation, &mut |event| {
                if let mock_ai::MockTestEvent::Progress(event) = event {
                    emit(event);
                }
            })
            .map(|_| cancellation::RunOutcome::Completed)
        }
    };
    let result = match outcome {
        Ok(cancellation::RunOutcome::Cancelled) => Err(match guard {
            Some(guard) => guard.cancellation_error(),
            None => cancellation::Cancelled.into(),
        }),
        Ok(_) => Ok(()),
        Err(error) => Err(match guard {
            Some(guard) => guard.remap_error(error),
            None => error,
        }),
    };
    if !thinking_newline {
        cli_write(stderr, "\n", &mut err_broken, &mut first_error);
    }
    if buffer_text && result.is_ok() && !final_text.is_empty() {
        cli_write(stdout, &final_text, &mut out_broken, &mut first_error);
        if !final_text.ends_with('\n') {
            cli_write(stdout, "\n", &mut out_broken, &mut first_error);
        }
    } else if !buffer_text && visible && !newline {
        cli_write(stdout, "\n", &mut out_broken, &mut first_error);
    }
    match &mut execution {
        CliExecution::Agent { agent, .. } => {
            // Report a newly created session even when the task itself failed;
            // stdout stays reserved for model answers.
            if let Some(id) = agent.take_session_notice() {
                cli_write(
                    stderr,
                    &format!("Session: {id}\n"),
                    &mut err_broken,
                    &mut first_error,
                );
            }
            if let Some(usage) = context_usage {
                cli_write(
                    stderr,
                    &usage.cli_status(&agent.current_model().reference),
                    &mut err_broken,
                    &mut first_error,
                );
            }
        }
        #[cfg(debug_assertions)]
        CliExecution::Mock { .. } => {
            if let Some(usage) = context_usage {
                cli_write(
                    stderr,
                    &usage.cli_status("mock-root/primary"),
                    &mut err_broken,
                    &mut first_error,
                );
            }
        }
    }
    result?;
    if let Some(error) = first_error {
        return Err(error).context("writing task output");
    }
    Ok(final_text)
}
