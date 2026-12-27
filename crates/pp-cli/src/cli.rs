//! Line-mode CLI: line-by-line stdin reads, event -> stdout/stderr output,
//! `/command` dispatch and shutdown cleanup.

mod banner;
mod events;
mod execution;
mod json;
mod mcp_status;
mod non_interactive;

pub(crate) use banner::cli_lsp_report;
pub use banner::prelude;
pub use banner::prelude_non_interactive;
pub use banner::stop_cli_lsp;
pub use banner::write_resume_hint;
use banner::{CLI_IDLE_TICK, CliInput, cli_input_lines};
use events::{cli_write, run_cli_compaction, run_cli_shell};
#[cfg(debug_assertions)]
use events::{run_cli_web_search, run_cli_web_search_standalone};
#[cfg(debug_assertions)]
pub use execution::run_cli_mock_test;
pub use execution::{NonInteractiveOptions, run_cli_task, run_cli_task_with_options};
pub use json::{OutputMode, write_error_result};
pub use non_interactive::{
    RunGuard, combine_prompt_and_stdin, load_output_schema, parse_duration, read_piped_stdin,
    write_output_file,
};

use anyhow::{Context, Result, bail};
use std::{
    io::{self, IsTerminal, Write},
    path::Path,
    sync::mpsc,
};

use crate::commands;
use crate::tips;
use pp_config::skills;
use pp_core::cancellation;
use pp_core::events as core_events;
use pp_runtime::agent;

/// Line-mode interaction loop: reads stdin line by line, dispatches `/command` and
/// prints the results.
///
/// `initial_command` is the startup command given as a CLI positional argument: it
/// synthesizes a single line and prints no prompt; an unknown command or a parse error
/// fails this run (scripts see a non-zero exit code), while real stdin lines keep their
/// existing semantics.
#[allow(clippy::too_many_arguments)]
pub fn run_line_mode(
    mut agent: Result<agent::Agent>,
    skills: skills::SharedSkills,
    plugins: pp_config::plugins::SharedPlugins,
    bootstrap: Option<&agent::Bootstrap>,
    cwd: &Path,
    mut file_commands: commands::FileCommands,
    initial_command: Option<String>,
    model_refresh: Option<pp_config::auth::refresh::Worker>,
) -> Result<()> {
    let mut stderr = io::stderr();
    let mut stdout = io::stdout().lock();
    writeln!(stderr, "pp — use /help for commands")?;
    if let Err(error) = &agent {
        writeln!(stderr, "error: {error:#}")?;
        writeln!(
            stderr,
            "Configuration unavailable; model tasks are disabled. Run `pp doctor` or `/doctor` to inspect setup, or check ~/.pp/agent/ (`pp init-config` / interactive `/login`). /quit still exits cleanly."
        )?;
    }
    let input = match cli_input_lines() {
        Ok(input) => input,
        Err(error) => return stop_cli_lsp(agent.as_ref().ok(), Err(error)),
    };
    let mut initial = initial_command;
    let mut stats: Option<crate::stats::Worker> = None;
    let mut prompt_shown = false;
    loop {
        let synthetic = initial.is_some();
        let line = match next_line(
            &input,
            &mut initial,
            &mut prompt_shown,
            &mut agent,
            &mut stderr,
        ) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => return stop_cli_lsp(agent.as_ref().ok(), Err(error)),
        };
        if model_refresh
            .as_ref()
            .is_some_and(|worker| worker.updated())
        {
            if let Ok(active) = &mut agent {
                // Keep the working snapshot on failure. An explicit /model reports errors.
                let _ = active.refresh_model_catalog();
            } else if let Some(factory) = bootstrap {
                agent = factory.build();
            }
        }
        let prompt = line.trim();
        if prompt.is_empty() {
            continue;
        }
        let invocable_skills = if prompt.starts_with('/') {
            skills
                .lock()
                .map(|guard| guard.invocable_skills())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let command = match commands::parse_with_skills(
            line.trim_end_matches(['\r', '\n']),
            &file_commands,
            &invocable_skills,
        ) {
            Ok(command) => command,
            Err(error) => {
                if synthetic {
                    return stop_cli_lsp(agent.as_ref().ok(), Err(error));
                }
                writeln!(stderr, "error: {error:#}")?;
                continue;
            }
        };
        // Unknown commands are silently ignored, same as the TUI; an explicit startup
        // command is the exception and must produce a non-zero exit code.
        if matches!(command, Some(commands::Command::Unknown)) {
            if synthetic {
                let message =
                    match commands::suggest_command(prompt, &file_commands, &invocable_skills) {
                        Some(suggestion) => {
                            format!(
                                "unknown command: {prompt}; did you mean {suggestion}? (use /help)"
                            )
                        }
                        None => format!("unknown command: {prompt}; use /help"),
                    };
                return stop_cli_lsp(agent.as_ref().ok(), Err(anyhow::anyhow!(message)));
            }
            continue;
        }
        let command = match handle_local_command(
            command,
            synthetic,
            &mut agent,
            &skills,
            &plugins,
            bootstrap,
            cwd,
            &mut file_commands,
            &mut stats,
            &input,
            &mut stdout,
            &mut stderr,
        ) {
            Ok(Flow::Quit) => break,
            Ok(Flow::Continue) => continue,
            Ok(Flow::Agent(command)) => command,
            Err(error) => return stop_cli_lsp(agent.as_ref().ok(), Err(error)),
        };
        let agent = match &mut agent {
            Ok(agent) => agent,
            Err(error) => {
                writeln!(stderr, "error: {error:#}")?;
                continue;
            }
        };
        if let Err(error) = run_agent_command(agent, command, prompt, &mut stdout, &mut stderr) {
            if is_cleanup_error(&error) {
                return stop_cli_lsp(Some(&*agent), Err(error));
            }
            writeln!(stderr, "error: {error:#}")?;
        }
    }
    let hint = match agent.as_ref().ok().and_then(|agent| agent.session_id()) {
        Some(id) => writeln!(stderr)
            .and_then(|()| write_resume_hint(&mut stderr, Some(id)))
            .map_err(anyhow::Error::from),
        None => Ok(()),
    };
    stop_cli_lsp(agent.as_ref().ok(), hint)
}

/// Outcome of the local `/command` stage.
enum Flow<'a> {
    /// Handled locally; read the next line.
    Continue,
    /// `/quit`: leave the loop so the shutdown tail runs.
    Quit,
    /// Not a local command: the agent stage runs this command, or the plain prompt.
    Agent(Option<commands::Command<'a>>),
}

/// Whether an error chain carries the typed cleanup error, which must exit through
/// `stop_cli_lsp` instead of a plain `error:` prompt.
fn is_cleanup_error(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.is::<cancellation::CleanupError>())
}

/// Reads the next line for the line-mode loop: the startup command first, then stdin with an
/// idle tick that only surfaces late LSP diagnostics. `Ok(None)` ends the loop (EOF or a closed
/// reader); an idle tick yields an empty line, which the caller skips like a blank input line.
fn next_line(
    input: &mpsc::Receiver<CliInput>,
    initial: &mut Option<String>,
    prompt_shown: &mut bool,
    agent: &mut Result<agent::Agent>,
    mut stderr: &mut impl Write,
) -> Result<Option<String>> {
    // The startup command synthesizes a single line: print no prompt and keep
    // waiting for real stdin afterwards.
    let initial_line = initial.take();
    if initial_line.is_some() {
        *prompt_shown = false;
    } else if !*prompt_shown {
        write!(stderr, "> ")?;
        stderr.flush()?;
        *prompt_shown = true;
    }
    match initial_line {
        Some(line) => Ok(Some(line)),
        None => match input.recv_timeout(CLI_IDLE_TICK) {
            Ok(CliInput::Line(line)) => {
                *prompt_shown = false;
                Ok(Some(line))
            }
            Ok(CliInput::Eof) => Ok(None),
            Ok(CliInput::Error(error)) => Err(error).context("reading stdin"),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // While idle, only surface late diagnostics; never resume the model or
                // continue the session automatically.
                let polled = match agent.as_mut() {
                    Ok(active) => {
                        let mut reports = Vec::new();
                        let polled = active.poll_lsp_diagnostics(&mut |event| reports.push(event));
                        let mut broken = false;
                        let mut first_error = None;
                        if !reports.is_empty() {
                            if *prompt_shown {
                                cli_write(&mut stderr, "\n", &mut broken, &mut first_error);
                            }
                            for event in reports {
                                if let core_events::AgentEvent::LspDiagnostics { report, .. } =
                                    event
                                {
                                    cli_lsp_report(
                                        &report,
                                        true,
                                        &mut stderr,
                                        &mut broken,
                                        &mut first_error,
                                    );
                                }
                            }
                            if *prompt_shown {
                                write!(stderr, "> ")?;
                                stderr.flush()?;
                            }
                        }
                        match (polled, first_error) {
                            (Ok(()), None) => Ok(()),
                            (Ok(()), Some(error)) => Err(error).context("writing LSP diagnostics"),
                            (Err(error), _) => Err(error),
                        }
                    }
                    Err(_) => Ok(()),
                };
                polled?;
                Ok(Some(String::new()))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(None),
        },
    }
}

/// Local `/command` stage: `/tasks`, command normalization and every command that needs no
/// model request. Handled commands return `Flow::Continue`/`Flow::Quit`; anything this stage
/// does not own comes back in `Flow::Agent` for the agent stage.
fn build_cli_doctor_context(
    agent: Option<&agent::Agent>,
    skills: &skills::SharedSkills,
    plugins: &pp_config::plugins::SharedPlugins,
) -> pp_runtime::doctor::RuntimeContext {
    let mut ctx = pp_runtime::doctor::RuntimeContext::default();
    if let Ok(guard) = skills.lock() {
        ctx.skill_count = Some(guard.entries.len());
        ctx.skill_diagnostics = guard.diagnostics.clone();
    }
    if let Ok(guard) = plugins.lock() {
        let entries = guard.entries();
        ctx.plugin_count = Some(entries.len());
        ctx.plugin_enabled = Some(entries.iter().filter(|p| p.enabled).count());
        ctx.plugin_diagnostics = guard.diagnostics().to_vec();
    }
    if let Some(active) = agent {
        ctx.model_count = Some(active.model_choices().len());
        ctx.current_model = Some(active.current_model().reference.clone());
        ctx.effort = Some(active.think_level().as_str().to_owned());
        ctx.sandbox_status = Some(active.sandbox_status());
        ctx.permission_mode = Some(active.permission_mode());
        ctx.mcp_view = Some(active.mcp_view());
        ctx.lsp_summary = active.lsp_registry().map(|reg| reg.discovery_summary());
        let listing = active.hook_listing();
        let total: usize = listing.groups.iter().map(|g| g.entries.len()).sum();
        let enabled: usize = listing
            .groups
            .iter()
            .flat_map(|g| g.entries.iter())
            .filter(|e| e.enabled)
            .count();
        ctx.hook_count = Some(total);
        ctx.hook_enabled = Some(enabled);
    }
    ctx
}

// `stdout` only feeds the `#[cfg(debug_assertions)]` `/test-*` branches below.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(debug_assertions), allow(unused_variables))]
fn handle_local_command<'a>(
    command: Option<commands::Command<'a>>,
    synthetic: bool,
    agent: &mut Result<agent::Agent>,
    skills: &skills::SharedSkills,
    plugins: &pp_config::plugins::SharedPlugins,
    bootstrap: Option<&agent::Bootstrap>,
    cwd: &Path,
    file_commands: &mut commands::FileCommands,
    stats: &mut Option<crate::stats::Worker>,
    input: &mpsc::Receiver<CliInput>,
    stdout: &mut impl Write,
    mut stderr: &mut io::Stderr,
) -> Result<Flow<'a>> {
    let agent_dir = bootstrap.map(|bootstrap| bootstrap.dir.as_path());
    if matches!(command, Some(commands::Command::Tasks)) {
        if let Ok(agent) = agent.as_mut() {
            agent.ensure_subagents()?;
            if let Some(binding) = agent.subagents() {
                let snapshots = binding.snapshots();
                let list = snapshots.as_array().map(Vec::as_slice).unwrap_or(&[]);
                if list.is_empty() {
                    writeln!(stderr, "No subagent tasks running.")?;
                } else {
                    writeln!(stderr, "{:<14} {:<12} {:<12} TASK", "ID", "ROLE", "STATUS")?;
                    for snap in list {
                        let id = snap.get("id").and_then(|v| v.as_str()).unwrap_or("-");
                        let role = snap.get("role").and_then(|v| v.as_str()).unwrap_or("-");
                        let status = snap.get("status").and_then(|v| v.as_str()).unwrap_or("-");
                        let task = snap
                            .get("task")
                            .or_else(|| snap.get("title"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let task = task.lines().next().unwrap_or(task);
                        let task_short: String = task.chars().take(48).collect();
                        writeln!(
                            stderr,
                            "{:<14} {:<12} {:<12} {}",
                            pp_core::text::display_text(id),
                            pp_core::text::display_text(role),
                            pp_core::text::display_text(status),
                            pp_core::text::display_text(&task_short),
                        )?;
                    }
                }
            } else {
                writeln!(
                    stderr,
                    "No subagents; use /agents or configured .pp/agents and ~/.pp/agent/agents definitions."
                )?;
            }
        }
        return Ok(Flow::Continue);
    }
    let command = match command {
        Some(commands::Command::Setting(commands::SettingTab::Themes)) => {
            Some(commands::Command::Themes(commands::ThemeCommand {
                theme: None,
                icons: None,
                tools: None,
            }))
        }
        Some(commands::Command::Setting(commands::SettingTab::Skills)) => {
            Some(commands::Command::Skills(commands::SkillCommand::List))
        }
        Some(commands::Command::Setting(commands::SettingTab::Roles)) => {
            Some(commands::Command::Agents)
        }
        Some(commands::Command::Setting(commands::SettingTab::Hooks)) => {
            Some(commands::Command::Hooks(commands::hooks::Action::List))
        }
        other => other,
    };
    match command {
        Some(commands::Command::FirstSetting) => {
            writeln!(stderr, "/setup requires an interactive terminal.")?;
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Setting(commands::SettingTab::General)) => {
            writeln!(
                stderr,
                "/setting requires an interactive terminal; edit settings.yml directly instead."
            )?;
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Agents) => {
            writeln!(
                stderr,
                "/agents requires an interactive terminal; configure model_roles in settings.yml instead."
            )?;
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Quit) => return Ok(Flow::Quit),
        Some(commands::Command::Themes(cmd)) => {
            if let Err(error) = handle_cli_themes(cmd, stderr) {
                writeln!(stderr, "error: {error:#}")?;
            }
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Mcp(action)) => {
            let action = action.unwrap_or(pp_mcp::Action::Help);
            if matches!(action, pp_mcp::Action::Help) {
                writeln!(stderr, "{}", pp_mcp::help())?;
            } else {
                match agent.as_mut() {
                    Ok(agent) => match agent
                        .manage_mcp(&action, &pp_core::cancellation::CancellationToken::new())
                    {
                        Ok(view) => writeln!(stderr, "{}", view.text())?,
                        Err(error) => {
                            if error.is::<pp_core::cancellation::CleanupError>() {
                                return Err(error);
                            }
                            writeln!(stderr, "error: {error:#}")?;
                        }
                    },
                    Err(_) => writeln!(
                        stderr,
                        "MCP management unavailable: fix the startup config first"
                    )?,
                }
            }
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Plugin(cmd)) => {
            let token = cancellation::CancellationToken::new();
            let skip_confirm = matches!(cmd, commands::PluginCommand::Install { yes: true, .. });
            let result = (|| -> Result<String> {
                let mut reg = plugins
                    .lock()
                    .map_err(|_| anyhow::anyhow!("plugin registry unavailable"))?;
                let outcome = crate::plugin_cli::execute_command(
                    &mut reg,
                    &cmd,
                    agent_dir,
                    |staged| {
                        if skip_confirm {
                            return Ok(true);
                        }
                        writeln!(
                            stderr,
                            "{}",
                            crate::plugin_cli::format_install_summary(&staged.summary)
                        )?;
                        if synthetic || !io::stdin().is_terminal() {
                            bail!("non-interactive plugin install requires --yes");
                        }
                        write!(
                            stderr,
                            "Install and enable plugin `{}` (its hooks and MCP servers will run with your user permissions)? [y/N]: ",
                            staged.summary.name
                        )?;
                        stderr.flush()?;
                        match input.recv() {
                            Ok(CliInput::Line(answer)) => Ok(matches!(
                                answer.trim().to_ascii_lowercase().as_str(),
                                "y" | "yes"
                            )),
                            Ok(CliInput::Eof) => Ok(false),
                            Ok(CliInput::Error(error)) => Err(error.into()),
                            Err(_) => Ok(false),
                        }
                    },
                    &token,
                )?;
                if outcome.mutated {
                    if let Ok(mut skills_guard) = skills.lock() {
                        skills_guard.reload_with_plugins(Some(&reg))?;
                    }
                    if let Some(dir) = agent_dir {
                        *file_commands =
                            commands::FileCommands::from_sources(dir, Some(cwd), Some(&reg));
                    }
                    drop(reg);
                    if let Ok(active) = agent.as_mut() {
                        active.reload_plugins()?;
                        active.manage_mcp(&pp_mcp::Action::Reload, &token)?;
                    }
                }
                Ok(outcome.message)
            })();
            match result {
                Ok(message) => writeln!(stderr, "{message}")?,
                Err(error) => {
                    if error.is::<cancellation::CleanupError>() {
                        return Err(error);
                    }
                    writeln!(stderr, "error: {error:#}")?;
                }
            }
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Skills(selection)) => {
            let result = (|| -> Result<()> {
                let plugin_guard = plugins.lock().ok();
                let plugin_ref = plugin_guard.as_deref();
                let mut skills = skills
                    .lock()
                    .map_err(|_| anyhow::anyhow!("skill registry unavailable"))?;
                match selection {
                    commands::SkillCommand::List | commands::SkillCommand::Sources => {}
                    commands::SkillCommand::Toggle(name, enabled) => {
                        skills.save_selection(&[(name.to_owned(), enabled)])?;
                        if plugin_ref.is_some() {
                            skills.reload_with_plugins(plugin_ref)?;
                        }
                    }
                    commands::SkillCommand::Source(source, enabled) => {
                        skills.save_source_with_plugins(source, enabled, plugin_ref)?;
                    }
                }
                for source in skills::SkillSource::ALL {
                    writeln!(
                        stderr,
                        "[{}] source:{} ({})",
                        if skills.sources.contains(&source) {
                            "x"
                        } else {
                            " "
                        },
                        source.name(),
                        source.roots().join(", ")
                    )?;
                }
                for skill in &skills.entries {
                    let plugin_tag = skill
                        .plugin_name
                        .as_deref()
                        .map(|plugin| format!(" [plugin:{plugin}]"))
                        .unwrap_or_default();
                    writeln!(
                        stderr,
                        "[{}] {}{} — {} ({})",
                        if skill.enabled { "x" } else { " " },
                        skill.name,
                        plugin_tag,
                        skill.description,
                        skill.path.display()
                    )?;
                }
                for diagnostic in &skills.diagnostics {
                    writeln!(stderr, "skill: {diagnostic}")?;
                }
                Ok(())
            })();
            if let Err(error) = result {
                writeln!(stderr, "error: {error:#}")?;
            }
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Doctor) => {
            let runtime = build_cli_doctor_context(agent.as_ref().ok(), skills, plugins);
            let report = pp_runtime::doctor::collect(pp_runtime::doctor::Input {
                cwd,
                config_dir: agent_dir,
                runtime: Some(&runtime),
            });
            write!(stderr, "{}", report.format_text(false))?;
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Help) => {
            writeln!(stderr, "{}", commands::help(file_commands))?;
            return Ok(Flow::Continue);
        }
        Some(commands::Command::HelpTopic(topic)) => {
            match commands::help_for(topic, file_commands) {
                Some(text) => writeln!(stderr, "{text}")?,
                None => {
                    let invocable = skills
                        .lock()
                        .map(|guard| guard.invocable_skills())
                        .unwrap_or_default();
                    writeln!(
                        stderr,
                        "{}",
                        commands::help_topic_missing_message(topic, file_commands, &invocable)
                    )?;
                }
            }
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Tips) => {
            writeln!(stderr, "{}", tips::text())?;
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Hooks(action)) => {
            let listing = (|| {
                let listing = match &agent {
                    Ok(active) => active.hook_listing(),
                    Err(_) => bootstrap
                        .context("Hook configuration is unavailable.")?
                        .hook_listing()?,
                };
                if let commands::hooks::Action::Set { number, enabled } = action {
                    let id = commands::hooks::native_id(&listing, number)?;
                    match &agent {
                        Ok(active) => active.set_hook_enabled(id, enabled),
                        Err(_) => bootstrap
                            .context("Hook configuration is unavailable.")?
                            .set_hook_enabled(id, enabled),
                    }
                } else {
                    Ok(listing)
                }
            })();
            match listing {
                Ok(listing) => commands::hooks::write_listing(&listing, &mut stderr)?,
                Err(error) => {
                    let message = commands::hooks::single_line(&format!("{error:#}"));
                    writeln!(stderr, "error: {message}")?;
                }
            }
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Stats(arguments)) => {
            // Browser warnings and launcher replies travel on two channels: drain
            // each independently so no line is lost.
            if let Some(worker) = stats.as_ref() {
                worker.drain_warnings(&mut stderr);
            }
            let result = (|| -> Result<String> {
                if stats.is_none() {
                    *stats = Some(crate::stats::Worker::new()?);
                }
                let worker = stats.as_ref().context("statistics launcher unavailable")?;
                worker.open(arguments)?;
                worker
                    .replies
                    .recv()
                    .context("statistics launcher stopped")?
            })();
            match result {
                Ok(message) => writeln!(stderr, "{message}")?,
                Err(error) => writeln!(stderr, "error: {error:#}")?,
            }
            if let Some(worker) = stats.as_ref() {
                worker.drain_warnings(&mut stderr);
            }
            return Ok(Flow::Continue);
        }
        // Line mode has no session picker; resuming by ID still uses startup flags.
        Some(commands::Command::Resume) => {
            writeln!(
                stderr,
                "/resume requires the TUI; use pp --resume SESSION_ID."
            )?;
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Tree) => {
            writeln!(stderr, "/tree requires the TUI; run pp in a terminal.")?;
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Context) => {
            if let Ok(active) = agent.as_mut() {
                match active.diagnose_context() {
                    Ok(report) => {
                        writeln!(
                            stderr,
                            "Context: {} / {} tokens",
                            report.active_tokens,
                            report
                                .context_window
                                .map_or_else(|| "?".into(), |w| w.to_string())
                        )?;
                        for cat in &report.categories {
                            if cat.tokens > 0 {
                                writeln!(stderr, "  {:<28} {:>8} tokens", cat.name, cat.tokens)?;
                            }
                        }
                    }
                    Err(error) => writeln!(stderr, "error: {error:#}")?,
                }
            } else {
                writeln!(stderr, "/context requires a configured session.")?;
            }
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Plan(_)) => {
            writeln!(stderr, "/plan requires the TUI; run pp in a terminal.")?;
            return Ok(Flow::Continue);
        }
        Some(commands::Command::Login | commands::Command::Logout) => {
            writeln!(
                stderr,
                "/login and /logout require the TUI; run pp in a terminal."
            )?;
            return Ok(Flow::Continue);
        }
        Some(commands::Command::PlanList) => {
            writeln!(stderr, "/plan-list requires the TUI; run pp in a terminal.")?;
            return Ok(Flow::Continue);
        }
        #[cfg(debug_assertions)]
        Some(commands::Command::TestPermission) => {
            writeln!(
                stderr,
                "/test-permission requires the TUI; run pp in a terminal."
            )?;
            return Ok(Flow::Continue);
        }
        _ => {}
    }
    #[cfg(debug_assertions)]
    if let Some(commands::Command::TestWebSearch(cmd)) = &command {
        let result = match &mut *agent {
            Ok(active) => run_cli_web_search(active, &cmd.queries, cmd.provider, &mut stderr),
            Err(_) => run_cli_web_search_standalone(&cmd.queries, cmd.provider, &mut stderr),
        };
        if let Err(error) = result {
            if is_cleanup_error(&error) {
                return Err(error);
            }
            writeln!(stderr, "error: {error:#}")?;
        }
        return Ok(Flow::Continue);
    }
    // `/test-*` needs no real configuration: the embedded mock server is used even
    // when startup failed.
    #[cfg(debug_assertions)]
    if let Some(commands::Command::MockTest(test)) = &command {
        if let Err(error) = run_cli_mock_test(*test, stdout, &mut stderr) {
            if is_cleanup_error(&error) {
                return Err(error);
            }
            writeln!(stderr, "error: {error:#}")?;
        }
        return Ok(Flow::Continue);
    }
    Ok(Flow::Agent(command))
}

/// Agent stage for one command (or a plain prompt line). A returned error is routed by the
/// caller: a typed cleanup error stops the run, anything else becomes an `error:` prompt.
fn run_agent_command(
    agent: &mut agent::Agent,
    command: Option<commands::Command<'_>>,
    prompt: &str,
    mut stdout: &mut impl Write,
    mut stderr: &mut impl Write,
) -> Result<()> {
    match command {
        Some(commands::Command::Shell(command)) => run_cli_shell(agent, command, &mut stderr)?,
        Some(commands::Command::Think(level)) => {
            if let Some(level) = level
                && let Err(error) = agent.set_think_level(level)
            {
                writeln!(stderr, "error: {error:#}")?;
                return Ok(());
            }
            write!(
                stderr,
                "Thinking level: {} (options: ",
                agent.think_level().label()
            )?;
            for (index, level) in agent.current_model().thinking.levels().enumerate() {
                if index != 0 {
                    write!(stderr, ", ")?;
                }
                write!(stderr, "{}", level.as_str())?;
            }
            writeln!(stderr, ")")?;
        }
        Some(commands::Command::Permissions(command)) => match command.apply(agent) {
            Ok(Some(message)) => writeln!(stderr, "{message}")?,
            Ok(None) => {}
            Err(error) => writeln!(
                stderr,
                "error: {}",
                pp_core::logging::diagnostic_text(&format!("{error:#}"))
            )?,
        },
        Some(commands::Command::Sandbox(mode)) => {
            if let Some(mode) = mode
                && let Err(error) = agent.set_sandbox_override(Some(mode))
            {
                writeln!(stderr, "error: {error:#}")?;
                return Ok(());
            }
            writeln!(stderr, "{}", agent.sandbox_status().summary())?;
        }
        Some(commands::Command::Compact(focus)) => {
            if let Err(error) = run_cli_compaction(agent, focus, &mut stderr) {
                writeln!(stderr, "error: {error:#}")?;
            }
        }
        Some(commands::Command::Btw(question)) => {
            let mut wrote_any = false;
            let mut ended_with_newline = false;
            let mut write_error: Option<std::io::Error> = None;
            match agent.ask_side_question(
                question,
                &cancellation::CancellationToken::new(),
                &mut |delta| {
                    if write_error.is_some() {
                        return;
                    }
                    if let Err(error) = stdout
                        .write_all(delta.as_bytes())
                        .and_then(|()| stdout.flush())
                    {
                        write_error = Some(error);
                        return;
                    }
                    wrote_any = true;
                    ended_with_newline = delta.ends_with('\n');
                },
            ) {
                Ok(agent::BtwOutcome::Answered(answer)) => {
                    if let Some(error) = write_error {
                        return Err(error.into());
                    }
                    if !wrote_any {
                        stdout.write_all(answer.as_bytes())?;
                        ended_with_newline = answer.ends_with('\n');
                    }
                    if !ended_with_newline {
                        writeln!(stdout)?;
                    }
                    stdout.flush()?;
                }
                Ok(agent::BtwOutcome::Cancelled) => {
                    writeln!(stderr, "Side question cancelled.")?;
                }
                Err(error) => writeln!(stderr, "error: {error:#}")?,
            }
        }
        Some(commands::Command::Copy(_)) => {
            writeln!(
                stderr,
                "/copy requires an interactive terminal; use /dump result to save the latest response."
            )?;
        }
        Some(commands::Command::Rename(Some(name))) => match agent.rename_session(name) {
            Ok(title) => writeln!(stderr, "Session renamed to: {title}")?,
            Err(error) => writeln!(stderr, "error: {error:#}")?,
        },
        Some(commands::Command::Rename(None)) => {
            if let Some(title) = agent.session_title() {
                writeln!(stderr, "Session name: {title}")?;
            } else {
                writeln!(stderr, "Session has no custom name. Usage: /rename <name>")?;
            }
        }
        Some(commands::Command::Dump(mode)) => match agent.dump(mode) {
            Ok(output) => writeln!(stderr, "{}", output.summary())?,
            Err(error) => writeln!(stderr, "error: {error:#}")?,
        },
        Some(commands::Command::New) => {
            agent.reset();
            writeln!(stderr, "Session reset.")?;
        }
        Some(commands::Command::Model(None)) => {
            if let Err(error) = agent.reload_models() {
                writeln!(stderr, "error: {error:#}")?;
            }
            for choice in agent.model_choices() {
                let marker = if choice.reference == agent.current_model().reference {
                    "*"
                } else {
                    " "
                };
                writeln!(
                    stderr,
                    "{marker} {} ({}) [{}]",
                    choice.reference, choice.model, choice.protocol
                )?;
            }
            writeln!(stderr, "Use /model provider/model to switch.")?;
        }
        Some(commands::Command::Model(Some(reference))) => {
            match agent
                .reload_models()
                .and_then(|()| agent.switch_model(reference))
            {
                Ok(()) => {
                    let choice = agent.current_model();
                    writeln!(
                        stderr,
                        "Current model: {} ({})\nSource: {}",
                        choice.reference,
                        choice.model,
                        agent.model_source().describe()
                    )?;
                }
                Err(error) => writeln!(stderr, "error: {error:#}")?,
            }
        }
        Some(
            commands::Command::Doctor
            | commands::Command::Help
            | commands::Command::HelpTopic(_)
            | commands::Command::Tips
            | commands::Command::Hooks(_)
            | commands::Command::Stats(_)
            | commands::Command::Quit
            | commands::Command::Themes(_)
            | commands::Command::Skills(_)
            | commands::Command::Mcp(_)
            | commands::Command::Plugin(_)
            | commands::Command::Resume
            | commands::Command::Tree
            | commands::Command::Context
            | commands::Command::Agents
            | commands::Command::Tasks
            | commands::Command::Setting(_)
            | commands::Command::FirstSetting
            | commands::Command::PlanList
            | commands::Command::Login
            | commands::Command::Logout
            | commands::Command::Plan(_),
        ) => unreachable!(),
        Some(commands::Command::Unknown) => unreachable!(),
        #[cfg(debug_assertions)]
        Some(
            commands::Command::MockTest(_)
            | commands::Command::TestWebSearch(_)
            | commands::Command::TestPermission,
        ) => unreachable!(),
        Some(commands::Command::Prompt(prompt)) => {
            run_cli_task(agent, Some(&prompt), &mut stdout, &mut stderr)?
        }
        None => run_cli_task(agent, Some(prompt), &mut stdout, &mut stderr)?,
    }
    Ok(())
}

fn handle_cli_themes(cmd: commands::ThemeCommand, stderr: &mut io::Stderr) -> Result<()> {
    let dir = pp_config::config::global_dir()?;
    let path = dir.join("settings.yml");
    let current = if path.exists() {
        pp_config::config::read_settings(&path)?.tui
    } else {
        pp_config::config::TuiSettings::default()
    };
    if cmd.theme.is_none() && cmd.icons.is_none() && cmd.tools.is_none() {
        writeln!(
            stderr,
            "Theme: {} ({}), Icons: {} ({}), Tools: {} ({})",
            current.theme.label(),
            current.theme.as_str(),
            current.icons.label(),
            current.icons.as_str(),
            current.tool_style.label(),
            current.tool_style.as_str()
        )?;
        writeln!(
            stderr,
            "Available icons: {}",
            pp_config::config::IconMode::ALL_NAMES
        )?;
        writeln!(
            stderr,
            "Available themes: {}",
            pp_config::config::Theme::ALL_NAMES
        )?;
        writeln!(
            stderr,
            "Available tool styles: {}",
            pp_config::config::ToolStyle::ALL_NAMES
        )?;
        return Ok(());
    }
    let theme = cmd.theme.unwrap_or(current.theme);
    let icons = cmd.icons.unwrap_or(current.icons);
    let tools = cmd.tools.unwrap_or(current.tool_style);
    pp_config::config::TuiSettings::save_appearance(&path, theme, icons, tools)?;
    writeln!(
        stderr,
        "Saved theme: {} ({}), icons: {} ({}), tools: {} ({})",
        theme.label(),
        theme.as_str(),
        icons.label(),
        icons.as_str(),
        tools.label(),
        tools.as_str()
    )?;
    Ok(())
}
