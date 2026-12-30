use pp_cli::cli;
use pp_cli::commands;
use pp_config::agent_store;
use pp_config::config;
use pp_core::cancellation;
use pp_runtime::agent;
use pp_workspace::host_defaults;

use pp_core::logging;
use pp_core::plan;

use pp_config::plugins;
use pp_config::skills;
use pp_runtime::system_prompt;
use pp_stats as stats;

use pp_tui as tui;

use anyhow::{Context, Result, ensure};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, parser::ValueSource};
use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(
    name = "pp",
    version,
    disable_version_flag = true,
    args_conflicts_with_subcommands = true,
    about = "Minimal coding agent using OpenAI-compatible Responses or Chat Completions",
    after_help = "Examples:\n  pp 'fix the failing test'      start an interactive session with a prompt\n  pp -p 'summarize README.md'    run one read-only task non-interactively\n  git diff | pp -p 'review'      pipe stdin into a non-interactive prompt\n  pp -p --mode json 'check'      emit a single structured JSON result\n  pp -p --allowed-tools 'Read,Bash(cargo test:*)' 'run tests'\n  pp -r [SESSION_ID]             open resume picker or resume by ID\n  pp -c [SESSION_ID]             continue latest or specific session\n  pp doctor                      check configuration, auth, sandbox, and runtimes\n  pp /COMMAND                    run a slash command immediately after startup\n\nUse `/login` and `/logout` in the TUI for subscription credentials, `pp stats --help` for statistics, or `pp gc [DAYS]` to clean old data."
)]
struct Args {
    #[command(subcommand)]
    subcommand: Option<Command>,

    /// Submit a prompt or command at startup, or supply the prompt for -p
    ///
    /// Use `pp -- stats` to submit `stats` as an interactive prompt.
    #[arg(value_name = "COMMAND_OR_PROMPT", num_args = 1.., trailing_var_arg = true)]
    command: Vec<String>,

    /// Change the working directory before starting the agent
    #[arg(short = 'C', long = "cd", value_name = "DIR")]
    cd: Option<PathBuf>,

    /// Print version information
    #[arg(short = 'v', short_alias = 'V', long, action = clap::ArgAction::Version)]
    version: (),

    /// Run one complete task non-interactively and exit; omit for an interactive session
    #[arg(short = 'p', long = "print", alias = "prompt", num_args = 0..=1, value_name = "PROMPT", help_heading = "Session & Input")]
    prompt: Option<Option<String>>,

    /// Output format for non-interactive -p runs (text, json, stream-json)
    #[arg(long, value_enum, value_name = "MODE", default_value_t = OutputModeCli::Text, help_heading = "Non-Interactive (-p)")]
    mode: OutputModeCli,

    /// Comma-separated tools allowed in this run (non-interactive -p defaults to "Read, Grep, Glob"; supports Bash(cmd:*) and Task)
    #[arg(
        long = "allowed-tools",
        alias = "allowed_tools",
        value_name = "TOOLS",
        action = clap::ArgAction::Append,
        help_heading = "Permissions & Sandbox"
    )]
    allowed_tools: Vec<String>,

    /// Comma-separated tools to deny (takes precedence over --allowed-tools; supports Bash(cmd:*))
    #[arg(
        long = "disallowed-tools",
        alias = "disallowed_tools",
        value_name = "TOOLS",
        action = clap::ArgAction::Append,
        help_heading = "Permissions & Sandbox"
    )]
    disallowed_tools: Vec<String>,

    /// Run in memory without persisting session files or acquiring session locks
    #[arg(
        long,
        alias = "no-session-persistence",
        help_heading = "Session & Input"
    )]
    ephemeral: bool,

    /// Maximum number of model requests allowed per run
    #[arg(long, value_name = "N", help_heading = "Non-Interactive (-p)")]
    max_turns: Option<usize>,

    /// Maximum wall-clock timeout for non-interactive -p runs (e.g. 30, 500ms, 30s, 5m)
    #[arg(long, value_name = "DURATION", help_heading = "Non-Interactive (-p)")]
    timeout: Option<String>,

    /// Require final non-interactive output to match a JSON Schema (inline JSON or file path)
    #[arg(
        long,
        value_name = "JSON_OR_FILE",
        help_heading = "Non-Interactive (-p)"
    )]
    output_schema: Option<String>,

    /// Write the final assistant text to PATH on success in non-interactive -p mode
    #[arg(
        short = 'o',
        long = "output-file",
        value_name = "PATH",
        help_heading = "Non-Interactive (-p)"
    )]
    output_file: Option<PathBuf>,

    /// Override reasoning effort for this run without saving (none, low, medium, high, xhigh, max)
    #[arg(long, value_name = "LEVEL", help_heading = "Model & Effort")]
    effort: Option<String>,

    /// Disable loading and executing lifecycle hooks for this run
    #[arg(long, help_heading = "System Prompt & Extensions")]
    no_hooks: bool,

    /// Disable loading and executing installed plugins for this run
    #[arg(long, help_heading = "System Prompt & Extensions")]
    no_plugins: bool,

    /// Replace the base system prompt with inline text or a file path
    #[arg(long, value_name = "TEXT_OR_FILE", conflicts_with_all = ["system_prompt_template", "resume", "continue_session"], help_heading = "System Prompt & Extensions")]
    system_prompt: Option<String>,

    /// Read a Handlebars base system prompt template from a file
    #[arg(long, value_name = "PATH", conflicts_with_all = ["resume", "continue_session"], help_heading = "System Prompt & Extensions")]
    system_prompt_template: Option<String>,

    /// Append to the system prompt from inline text or a file path
    #[arg(long, value_name = "TEXT_OR_FILE", conflicts_with_all = ["resume", "continue_session"], help_heading = "System Prompt & Extensions")]
    append_system_prompt: Option<String>,

    /// Open the resume session picker, or resume a saved session by exact ID
    #[arg(
        short = 'r',
        long = "resume",
        value_name = "SESSION_ID",
        num_args = 0..=1,
        conflicts_with = "continue_session",
        help_heading = "Session & Input"
    )]
    resume: Option<Option<String>>,

    /// Continue a saved session by exact ID, or the most recently modified one
    #[arg(
        short = 'c',
        long = "continue",
        value_name = "SESSION_ID",
        num_args = 0..=1,
        conflicts_with = "resume",
        help_heading = "Session & Input"
    )]
    continue_session: Option<Option<String>>,

    /// Select a permission preset for this run (plan, manual, acceptEdits, auto, fullAccess)
    #[arg(long, value_name = "MODE", conflicts_with_all = ["sandbox", "yolo"], help_heading = "Permissions & Sandbox")]
    permission_mode: Option<pp_config::config::PermissionMode>,

    /// Use Full Access in agent sessions, equivalent to --permission-mode fullAccess
    #[arg(long, global = true, help_heading = "Permissions & Sandbox")]
    yolo: bool,

    /// Override tools.sandbox.mode from settings.yml for this run
    #[arg(
        long,
        value_enum,
        value_name = "MODE",
        conflicts_with = "yolo",
        help_heading = "Permissions & Sandbox"
    )]
    sandbox: Option<SandboxModeCli>,

    /// Select the model for this run as [provider/]model[:effort] without saving preferences
    #[arg(long, value_name = "MODEL", help_heading = "Model & Effort")]
    model: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
enum OutputModeCli {
    #[default]
    Text,
    Json,
    StreamJson,
}

impl From<OutputModeCli> for cli::OutputMode {
    fn from(value: OutputModeCli) -> Self {
        match value {
            OutputModeCli::Text => Self::Text,
            OutputModeCli::Json => Self::Json,
            OutputModeCli::StreamJson => Self::StreamJson,
        }
    }
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum SandboxModeCli {
    Auto,
    WorkspaceWrite,
    ReadOnly,
    Off,
}

impl From<SandboxModeCli> for pp_config::config::SandboxMode {
    fn from(value: SandboxModeCli) -> Self {
        match value {
            SandboxModeCli::Auto => Self::Auto,
            SandboxModeCli::WorkspaceWrite => Self::WorkspaceWrite,
            SandboxModeCli::ReadOnly => Self::ReadOnly,
            SandboxModeCli::Off => Self::Off,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Remove expired sessions and related data, old logs, statistics, and unused locks, and recompress kept multi-frame sessions (default 90 days, max 36500)
    Gc {
        // 100-year cap: far below the earliest year chrono DateTime can represent, so the cutoff arithmetic cannot overflow.
        #[arg(
            default_value_t = 90,
            value_parser = clap::value_parser!(u32).range(1..=36_500)
        )]
        days: u32,
    },
    /// Start the stats page server
    Stats {
        /// Listen on a specific IPv4 or IPv6 address
        #[arg(long, default_value = "127.0.0.1", value_name = "IP")]
        host: std::net::IpAddr,
        #[arg(long, default_value_t = 3848)]
        port: u16,
        /// Start the server without opening a browser
        #[arg(long)]
        no_open: bool,
    },
    /// Create missing settings and model configuration files
    InitConfig,
    /// Check configuration, authentication, sandbox, runtimes, and workspace integrations
    Doctor {
        /// Emit the diagnostic report as JSON
        #[arg(long)]
        json: bool,
    },
    /// Manage installed plugins and marketplaces
    #[command(
        name = "plugins",
        alias = "plugin",
        after_help = "Examples:\n  pp plugins list\n  pp plugins marketplace add owner/repo\n  pp plugins install plugin@marketplace --yes\n  pp plugins enable <name>\n  pp plugins disable <name>\n  pp plugins uninstall <name>"
    )]
    Plugins {
        /// Plugin action arguments (list, install, uninstall, enable, disable, update, reload, marketplace ...)
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "ARG"
        )]
        args: Vec<String>,
    },
}

#[derive(Default)]
struct ErrorContext {
    session_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    result_written: bool,
}

fn parse_args() -> Args {
    let raw: Vec<_> = std::env::args_os().collect();
    let mut parser = Args::command();
    let mut matches = parser
        .try_get_matches_from_mut(&raw)
        .unwrap_or_else(|error| error.exit());

    if matches.value_source("prompt") == Some(ValueSource::CommandLine) {
        matches = Args::command()
            .mut_arg("command", |arg| arg.trailing_var_arg(false).num_args(0..=1))
            .try_get_matches_from(&raw)
            .unwrap_or_else(|error| error.exit());
    } else if matches
        .get_many::<String>("command")
        .and_then(|mut input| input.next())
        .is_some_and(|word| parser.find_subcommand(word).is_some())
    {
        // Resolve a registered name after root options, still letting clap honor `--`.
        let mut parser = Args::command().args_conflicts_with_subcommands(false);
        matches = parser
            .try_get_matches_from_mut(&raw)
            .unwrap_or_else(|error| error.exit());
        if let Some(name) = matches.subcommand_name()
            && parser.get_arguments().any(|arg| {
                !arg.is_global_set()
                    && matches.value_source(arg.get_id().as_str()) == Some(ValueSource::CommandLine)
            })
        {
            let message =
                format!("only --yolo can precede the '{name}' subcommand; use 'pp {name} --help'");
            parser
                .error(clap::error::ErrorKind::ArgumentConflict, message)
                .exit();
        }
    }
    Args::from_arg_matches_mut(&mut matches).unwrap_or_else(|error| error.exit())
}

fn main() -> ExitCode {
    logging::perf::mark("start");
    pp_runtime::raise_file_limit();
    host_defaults::install(host_defaults::capture());
    let args = parse_args();
    let output_mode: cli::OutputMode = args.mode.into();
    // Cleanup and config bootstrap do not need an extra diagnostic log.
    let logging = if matches!(
        args.subcommand,
        Some(Command::Gc { .. } | Command::InitConfig | Command::Doctor { .. })
    ) {
        None
    } else {
        match logging::init() {
            Ok(guard) => Some(guard),
            Err(_) => {
                let _ = writeln!(io::stderr().lock(), "warning: file logging unavailable");
                None
            }
        }
    };
    let started = std::time::Instant::now();
    let pid = std::process::id();
    let mode = if args.subcommand.is_some() {
        "stats"
    } else if args.prompt.is_some() {
        "prompt"
    } else if io::stdin().is_terminal() && io::stdout().is_terminal() {
        "tui"
    } else {
        "line"
    };
    let cwd = std::env::current_dir().ok();
    tracing::info!(
        event = "app_started",
        pid,
        mode,
        cwd = cwd
            .as_ref()
            .map(|path| tracing::field::display(path.display()))
    );
    let mut error_ctx = ErrorContext::default();
    let result = run(args, logging.as_ref(), &mut error_ctx);
    let elapsed_ms = started.elapsed().as_millis() as u64;
    if result.is_ok() {
        tracing::info!(event = "app_stopped", pid, status = "ok", elapsed_ms);
    } else if let Err(error) = &result {
        tracing::error!(
            event = "app_stopped",
            pid,
            status = "error",
            elapsed_ms,
            error = logging::diagnostic_text(&format!("{error:#}"))
        );
    }
    if logging
        .as_ref()
        .and_then(logging::LoggingGuard::take_error)
        .is_some()
    {
        let _ = writeln!(io::stderr().lock(), "warning: file logging unavailable");
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if output_mode.is_structured() && !error_ctx.result_written {
                let mut stdout = io::stdout().lock();
                let _ = cli::write_error_result(
                    &mut stdout,
                    &error,
                    error_ctx.session_id.as_deref(),
                    error_ctx.model.as_deref(),
                    error_ctx.effort.as_deref(),
                    elapsed_ms,
                );
            }
            let _ = writeln!(
                io::stderr().lock(),
                "error: {}",
                logging::diagnostic_text(&format!("{error:#}"))
            );
            ExitCode::from(cancellation::exit_code_for_error(&error))
        }
    }
}

/// Session titles for the traces list come from the derived index in history.db; `pp stats` only reads summaries.
/// The TUI syncs the index incrementally only when the session picker opens, so the first title lookup
/// forces one sync; otherwise the newest session has no summary yet. A failed sync does not block the
/// service: already indexed summaries stay usable.
fn session_titles() -> impl FnMut() -> Vec<(String, String)> {
    let mut store: Option<pp_runtime::history::Store> = None;
    let mut unavailable = false;
    move || {
        let Ok(dir) = config::global_dir() else {
            return Vec::new();
        };
        let path = dir.join("history.db");
        if store.is_none() {
            if !std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
                return Vec::new();
            }
            let opened = pp_runtime::history::Store::open(&path).map(|mut opened| {
                if opened
                    .sync_sessions(
                        &dir.join("sessions"),
                        &cancellation::CancellationToken::new(),
                    )
                    .is_err()
                {
                    tracing::warn!(event = "stats_session_titles_sync_failed");
                }
                opened
            });
            match opened {
                Ok(opened) => store = Some(opened),
                Err(_) => {
                    if !unavailable {
                        unavailable = true;
                        tracing::warn!(event = "stats_session_titles_unavailable");
                    }
                    return Vec::new();
                }
            }
        }
        let Some(store) = store.as_ref() else {
            return Vec::new();
        };
        match store.search_sessions(None, "") {
            Ok(sessions) => sessions
                .into_iter()
                .map(|session| (session.id, session.summary))
                .collect(),
            Err(_) => {
                if !unavailable {
                    unavailable = true;
                    tracing::warn!(event = "stats_session_titles_unavailable");
                }
                Vec::new()
            }
        }
    }
}

struct GcDisplay {
    terminal: bool,
    stage: &'static str,
    percent: u64,
}

impl GcDisplay {
    fn start(&mut self, stage: &'static str) {
        self.finish();
        self.stage = stage;
        self.render(0, format_args!(""));
    }

    fn update(&mut self, checked: u64, total: u64, details: std::fmt::Arguments<'_>) {
        let percent = checked * 100 / total;
        if self.terminal || self.percent != percent {
            self.render(percent, format_args!("  {checked}/{total}{details}"));
        }
    }

    fn finish(&mut self) {
        if self.percent < 100 {
            self.render(100, format_args!(""));
        }
    }

    fn render(&mut self, percent: u64, details: std::fmt::Arguments<'_>) {
        // A closed stderr must not interrupt cleanup.
        let prefix = if self.terminal && self.percent < 100 {
            "\r"
        } else {
            ""
        };
        let end = if self.terminal && percent < 100 {
            ""
        } else {
            "\n"
        };
        let line = format!("{prefix}{:<26} {percent:>3}%{details}{end}", self.stage);
        let _ = io::stderr().lock().write_all(line.as_bytes());
        self.percent = percent;
    }
}

impl Drop for GcDisplay {
    fn drop(&mut self) {
        if self.terminal && self.percent < 100 {
            let _ = writeln!(io::stderr().lock());
        }
    }
}

fn run_gc(days: u32) -> Result<()> {
    use agent::persistence::GcProgress;

    let mut progress = GcDisplay {
        terminal: io::stderr().is_terminal(),
        stage: "",
        percent: 100,
    };
    let cutoff = chrono::Utc::now() - chrono::Duration::days(days as i64);
    progress.start("[1/6] Statistics database");
    let mut statistics =
        stats::GarbageCollection::open().context("opening statistics database for cleanup")?;
    progress.start("[2/6] Sessions");
    let sessions = agent::persistence::gc(cutoff.into(), &mut statistics, |event| match event {
        GcProgress::SessionProcessed {
            checked,
            total,
            removed,
            recompressed,
        } => progress.update(
            checked,
            total,
            format_args!("  removed={removed} recompressed={recompressed}"),
        ),
        GcProgress::SweepingOrphans => progress.start("[3/6] Orphans and index"),
        GcProgress::CleaningLocks => progress.start("[4/6] Session locks"),
        GcProgress::ItemProcessed { checked, total } => {
            progress.update(checked, total, format_args!(""))
        }
    })
    .context("cleaning saved sessions")?;
    progress.start("[5/6] SQLite cleanup steps");
    let requests = statistics
        .finish(cutoff.timestamp_millis(), |checked, total| {
            progress.update(checked, total, format_args!(""))
        })
        .context("cleaning statistics database")?;
    progress.start("[6/6] Cleaning logs");
    let (logs_total, logs_removed) = logging::gc(
        cutoff.with_timezone(&chrono::Local).date_naive(),
        |checked, total| progress.update(checked, total, format_args!("")),
    )
    .context("cleaning log files")?;
    progress.finish();
    if progress.terminal && io::stdout().is_terminal() {
        return Ok(());
    }

    let prompts = sessions.prompts_removed;
    let orphans = sessions.orphans;
    let rows = [
        ("Logs:", (logs_total + prompts, logs_removed + prompts)),
        ("SQLite requests:", requests),
        ("Session locks:", sessions.locks),
        ("Sessions:", sessions.sessions),
    ]
    .map(|(label, (total, removed))| (label, [total, removed, total - removed]));
    let mut label_width = 0;
    let mut count_widths = [1; 3];
    for (label, counts) in rows {
        label_width = label_width.max(label.len());
        for (width, count) in count_widths.iter_mut().zip(counts) {
            let digits = count.checked_ilog10().unwrap_or(0) as usize + 1;
            *width = (*width).max(digits);
        }
    }

    let [total_width, removed_width, remaining_width] = count_widths;
    let mut stdout = io::stdout().lock();
    for (label, [total, removed, remaining]) in rows {
        writeln!(
            stdout,
            "{label:<label_width$} total={total:>total_width$}, removed={removed:>removed_width$}, remaining={remaining:>remaining_width$}"
        )?;
    }
    if orphans > 0 {
        writeln!(stdout, "{:<label_width$} sessions={orphans}", "Orphans:")?;
    }
    if sessions.recompressed_files > 0 {
        writeln!(
            stdout,
            "{:<label_width$} sessions={}, files={}",
            "Recompressed:", sessions.recompressed_sessions, sessions.recompressed_files
        )?;
    }
    Ok(())
}

fn run_doctor(json: bool) -> Result<()> {
    let cwd = std::env::current_dir().context("capturing working directory")?;
    let global_dir = config::global_dir().ok();
    let report = pp_runtime::doctor::collect(pp_runtime::doctor::Input {
        cwd: &cwd,
        config_dir: global_dir.as_deref(),
        runtime: None,
    });
    let mut stdout = io::stdout().lock();
    if json {
        writeln!(stdout, "{}", report.to_json_pretty()?)?;
        if report.has_errors() {
            // Keep stdout strictly valid JSON; surface the non-zero exit cleanly via stderr.
            std::process::exit(1);
        }
    } else {
        write!(stdout, "{}", report.format_text(!stdout.is_terminal()))?;
        if report.has_errors() {
            anyhow::bail!("doctor found one or more errors");
        }
    }
    Ok(())
}

fn usage_error(message: impl Into<String>) -> anyhow::Error {
    cancellation::UsageError(message.into()).into()
}

fn run(
    args: Args,
    logging: Option<&logging::LoggingGuard>,
    error_ctx: &mut ErrorContext,
) -> Result<()> {
    if let Some(subcommand) = args.subcommand {
        ensure!(
            args.mode == OutputModeCli::Text,
            cancellation::UsageError(
                "--mode json and --mode stream-json require -p (non-interactive mode)".into(),
            )
        );
        return match subcommand {
            Command::Gc { days } => run_gc(days),
            Command::InitConfig => config::initialize_defaults(&config::global_dir()?),
            Command::Doctor { json } => run_doctor(json),
            Command::Stats {
                host,
                port,
                no_open,
            } => stats::server::run(host, port, !no_open, session_titles()),
            Command::Plugins { args } => {
                let message = pp_cli::plugin_cli::run_subcommand(
                    &config::plugins_dir()?,
                    &config::global_dir()?,
                    &args,
                )?;
                if !message.is_empty() {
                    writeln!(io::stdout().lock(), "{message}")?;
                }
                Ok(())
            }
        };
    }
    let output_mode: cli::OutputMode = args.mode.into();
    let print_mode = args.prompt.is_some();
    if !print_mode {
        ensure!(
            !output_mode.is_structured(),
            cancellation::UsageError(
                "--mode json and --mode stream-json require -p (non-interactive mode)".into(),
            )
        );
        ensure!(
            args.timeout.is_none(),
            cancellation::UsageError("--timeout requires -p (non-interactive mode)".into())
        );
        ensure!(
            args.output_schema.is_none(),
            cancellation::UsageError("--output-schema requires -p (non-interactive mode)".into())
        );
        ensure!(
            args.output_file.is_none(),
            cancellation::UsageError(
                "-o / --output-file requires -p (non-interactive mode)".into()
            )
        );
    }
    if let Some(limit) = args.max_turns {
        ensure!(
            limit > 0,
            cancellation::UsageError("--max-turns must be at least 1".into())
        );
    }
    let timeout_duration = args
        .timeout
        .as_deref()
        .map(cli::parse_duration)
        .transpose()?;
    let effort_override = args
        .effort
        .as_deref()
        .map(|raw| {
            raw.trim()
                .to_ascii_lowercase()
                .parse::<pp_core::model::ThinkLevel>()
                .map_err(|error| usage_error(format!("{error:#}")))
        })
        .transpose()?;

    let caller_cwd = std::env::current_dir().context("capturing startup working directory")?;
    let cd_override = if let Some(dir) = &args.cd {
        let resolved = if dir.is_absolute() {
            dir.clone()
        } else {
            caller_cwd.join(dir)
        };
        let meta = std::fs::metadata(&resolved).map_err(|error| {
            usage_error(format!(
                "invalid -C/--cd directory `{}`: {error}",
                dir.display()
            ))
        })?;
        ensure!(
            meta.is_dir(),
            cancellation::UsageError(format!(
                "invalid -C/--cd path `{}`: not a directory",
                dir.display()
            ))
        );
        Some(resolved)
    } else {
        None
    };
    let output_file = args.output_file.map(|path| {
        if path.is_absolute() {
            path
        } else {
            caller_cwd.join(path)
        }
    });
    let output_schema = args
        .output_schema
        .as_deref()
        .map(cli::load_output_schema)
        .transpose()?;

    let mut continue_session = args.continue_session;
    let (non_interactive_prompt, initial_command) = if let Some(flag_prompt) = args.prompt {
        let positional = match args.command.len() {
            0 => None,
            1 => Some(args.command.into_iter().next().expect("length checked")),
            _ => {
                return Err(usage_error(
                    "unexpected extra positional arguments in -p mode (quote multi-word prompts: pp -p 'your prompt')",
                ));
            }
        };
        let mut explicit_prompt = match (flag_prompt, positional) {
            (Some(_), Some(_)) => {
                return Err(usage_error(
                    "unexpected extra positional prompt when -p already has a value",
                ));
            }
            (Some(text), None) | (None, Some(text)) => Some(text),
            (None, None) => None,
        };
        if explicit_prompt.is_none()
            && let Some(Some(candidate)) = &continue_session
            && agent::persistence::validate_id(candidate).is_err()
        {
            explicit_prompt = Some(candidate.clone());
            continue_session = Some(None);
        }
        let piped_stdin = cli::read_piped_stdin()?;
        // Validate combination up front while preserving the explicit prompt separately so
        // slash commands and invocable skills still expand when piped stdin is present.
        let _ = cli::combine_prompt_and_stdin(explicit_prompt.clone(), piped_stdin.clone())?;
        (Some((explicit_prompt, piped_stdin)), None)
    } else {
        if (args.resume.is_some() || continue_session.is_some()) && !args.command.is_empty() {
            return Err(usage_error(
                "unexpected positional command or prompt with -r/-c without -p",
            ));
        }
        let joined = args.command.join(" ");
        let input = joined.trim();
        (None, (!input.is_empty()).then(|| input.to_owned()))
    };

    let base_allowed = if !args.allowed_tools.is_empty() {
        Some(
            pp_tools::AllowedTools::parse_cli(&args.allowed_tools)
                .map_err(|error| usage_error(format!("{error:#}")))?,
        )
    } else if print_mode {
        Some(pp_tools::AllowedTools::default_non_interactive())
    } else {
        None
    };
    let allowed_tools =
        pp_tools::AllowedTools::with_disallowed(base_allowed, &args.disallowed_tools)
            .map_err(|error| usage_error(format!("{error:#}")))?;
    let subagents_enabled = allowed_tools
        .as_ref()
        .is_none_or(pp_tools::AllowedTools::enables_subagents);

    #[cfg(debug_assertions)]
    let _mock_server = {
        let server = pp_mock_ai::MockServer::start()?;
        pp_mock_ai::install_endpoint(server.endpoint())?;
        server
    };
    let use_tui = !print_mode && io::stdin().is_terminal() && io::stdout().is_terminal();
    if use_tui {
        pp_stats::suppress_stderr_warning();
    }
    let startup_permission = if args.yolo {
        Some(pp_config::config::PermissionMode::FullAccess)
    } else {
        args.permission_mode
    };
    if !use_tui && startup_permission == Some(pp_config::config::PermissionMode::Plan) {
        return Err(usage_error(
            "`--permission-mode plan` requires an interactive terminal.",
        ));
    }
    let continue_requested = continue_session.is_some();
    let resume_id = args
        .resume
        .as_ref()
        .and_then(|id| id.as_deref())
        .or_else(|| continue_session.as_ref().and_then(|id| id.as_deref()));
    // `pp -r` without an ID opens the TUI directly on the resume session picker;
    // it still requires an interactive terminal like any other TUI entry.
    let resume_picker = args.resume.is_some() && resume_id.is_none();
    if resume_picker && (print_mode || !use_tui) {
        return Err(usage_error(
            "`-r` without a session ID opens the session picker and requires an interactive terminal; use `pp -r SESSION_ID` to resume directly.",
        ));
    }
    if let Some(id) = resume_id {
        agent::persistence::validate_id(id).map_err(|error| usage_error(format!("{error:#}")))?;
        if !args.ephemeral {
            error_ctx.session_id = Some(id.to_owned());
        }
    }
    // Restore failures are fatal even in interactive mode, unlike unavailable
    // configuration for a fresh `pp`. Load the journal before tools, skills, and
    // the TUI workspace so everything runs from the saved working directory.
    let global_dir = config::global_dir();
    // Process-wide stats database handle: requests, tools, hooks and titles reuse one connection;
    // a parse failure is not fatal here and is surfaced by the existing config error path.
    let stats_database = pp_stats::database_path().map(pp_stats::Database::new);
    let mut initialized_store = match &global_dir {
        Ok(dir) => {
            match agent_store::initialize_store(dir, &cancellation::CancellationToken::new()) {
                Ok(store) => (Some(store), None),
                Err(error) => (None, Some(error)),
            }
        }
        Err(_) => (None, None),
    };
    let migration_error = initialized_store.1;
    logging::perf::mark("agent_db_ready");
    // Parse settings.yml once at startup: TUI appearance, cost display, skill discovery and the model
    // catalog share one snapshot. The one-time migration already ran in the previous step (legacy fields
    // were stripped from the file), so this reads the migrated config. Read failures still surface the
    // existing way: appearance falls back to defaults, the error joins skill diagnostics and the config
    // error path.
    let settings = match &global_dir {
        Ok(dir) => (|| {
            if migration_error.is_none() {
                config::initialize_defaults_with_store(dir, initialized_store.0.as_ref())?;
            }
            config::read_settings(&dir.join("settings.yml")).map(|settings| (dir.clone(), settings))
        })(),
        Err(error) => Err(anyhow::anyhow!("{error:#}")),
    };
    let (tui_settings, cost_display) = settings
        .as_ref()
        .map(|(_, settings)| (settings.tui.clone(), settings.cost.clone()))
        .unwrap_or_default();
    if let (Some(guard), Ok((_, loaded_settings))) = (logging, &settings) {
        guard.apply_retention_best_effort(loaded_settings.log_retention_days);
    }
    let logging_guard = logging.cloned();
    logging::perf::mark("settings_ready");
    let plugins = if args.no_plugins {
        plugins::PluginRegistry::empty()
    } else {
        match config::plugins_dir() {
            Ok(dir) => plugins::PluginRegistry::from_dir(&dir),
            Err(_) => plugins::PluginRegistry::empty(),
        }
    }
    .shared();
    let restored = if resume_id.is_some() || continue_requested {
        let dir = global_dir
            .as_ref()
            .map_err(|error| anyhow::anyhow!("{error:#}"))?;
        let sessions_dir = dir.join("sessions");
        let locks_dir = agent::persistence::locks::directory()?;
        let stats_path = stats_database
            .as_ref()
            .map_err(|error| anyhow::anyhow!("{error:#}"))?
            .path();
        Some(if args.ephemeral {
            agent::persistence::load_readonly(
                &sessions_dir,
                &locks_dir,
                resume_id,
                true,
                stats_path,
            )?
        } else {
            agent::persistence::load(
                &sessions_dir,
                &locks_dir,
                resume_id,
                // Loaded records drive per-session deduplication; CLI resume also needs a valid replay.
                true,
                stats_path,
            )?
        })
    } else {
        None
    };
    if !use_tui
        && restored
            .as_ref()
            .is_some_and(|session| session.work_mode() == plan::WorkMode::Plan)
    {
        anyhow::bail!("Saved session is in Plan mode; resume it in the TUI.");
    }
    let cwd = if let Some(dir) = cd_override {
        std::env::set_current_dir(&dir).context("restoring -C/--cd working directory")?;
        std::env::current_dir().context("restoring -C/--cd working directory")?
    } else if let Some(session) = &restored {
        std::env::set_current_dir(session.cwd()).context("restoring session working directory")?;
        std::env::current_dir().context("restoring session working directory")?
    } else {
        caller_cwd
    };
    // Process-wide MCP singleton: the root agent, subagents and resumed sessions share one instance,
    // shut down once after every mode returns.
    let mcp = std::sync::Arc::new(match global_dir.as_ref() {
        Ok(dir) => {
            pp_mcp::McpManager::new_with_plugins(dir.join("mcp.json"), cwd.clone(), plugins.clone())
        }
        Err(_) => pp_mcp::McpManager::empty(),
    });
    // Prompt errors must return before the interactive fallback; never silently disable or replace what
    // the user configured.
    let manager = mcp.clone();
    // Load the model catalog once at startup: migration and settings parsing are done, so this reuses
    // the same snapshot instead of re-reading settings.yml or reopening agent.db for a second migration
    // check. Load failures are not reported here; the existing startup path (`Bootstrap::model_state`)
    // reloads and reports the same error.
    let models = pp_config::model_state::SharedModels::default();
    if migration_error.is_none()
        && let Ok((dir, catalog_settings)) = &settings
        && let Some(store) = initialized_store.0.take()
        && let Ok(catalog) = config::ModelCatalog::from_migrated_settings_with_store(
            catalog_settings.clone(),
            &dir.join("settings.yml"),
            &dir.join("models.yml"),
            store,
        )
    {
        models.install(pp_config::model_state::ModelState::shared(catalog));
    }
    let result = (move || -> Result<()> {
        let prompt_source = if restored.is_none() {
            global_dir
                .as_ref()
                .ok()
                .map(|dir| {
                    system_prompt::Snapshot::discover(
                        &cwd,
                        dir,
                        args.system_prompt.as_deref(),
                        args.system_prompt_template.as_deref(),
                        args.append_system_prompt.as_deref(),
                    )
                })
                .transpose()?
        } else {
            None
        };
        let (file_commands, skills) = {
            let plugins_guard = plugins.lock().ok();
            let plugins_ref = plugins_guard.as_deref();
            let file_commands = match &global_dir {
                Ok(dir) => commands::FileCommands::from_sources(dir, Some(&cwd), plugins_ref),
                Err(error) => commands::FileCommands {
                    diagnostics: vec![format!("{error:#}")],
                    ..commands::FileCommands::default()
                },
            };
            let skills = match &settings {
                Ok((dir, settings)) => skills::Skills::from_settings_with_context(
                    settings,
                    dir,
                    Some(&cwd),
                    plugins_ref,
                ),
                Err(error) => {
                    let mut skills = skills::Skills::default();
                    skills.diagnostics.push(format!("{error:#}"));
                    skills
                }
            }
            .shared();
            (file_commands, skills)
        };
        logging::perf::mark("skills_ready");
        let sandbox = pp_sandbox::SharedSandbox::default();
        let sandbox_override = args.sandbox.map(Into::into);
        let bootstrap = global_dir.as_ref().ok().map(|dir| {
            let permission = pp_permission::Gate::for_process(
                dir,
                startup_permission,
                sandbox_override.is_some(),
            );
            if let Ok((_, loaded_settings)) = &settings {
                permission.set_config(loaded_settings.tools.clone());
            }
            if let Some(allowed) = &allowed_tools {
                allowed.apply_permission_grants(&permission);
            }
            let hooks_enabled = !args.no_hooks;
            let ephemeral = args.ephemeral;
            let max_turns = args.max_turns;
            agent::Bootstrap {
                dir: dir.clone(),
                cwd: cwd.clone(),
                skills: skills.clone(),
                plugins: plugins.clone(),
                prompt: prompt_source
                    .clone()
                    .unwrap_or_else(system_prompt::Snapshot::bundled),
                permission: std::sync::Arc::new(permission),
                sandbox_override,
                sandbox: sandbox.clone(),
                mcp: manager.clone(),
                models: models.clone(),
                allowed_tools: allowed_tools.clone(),
                subagents_enabled,
                hooks_enabled,
                ephemeral,
                max_turns,
                output_schema: output_schema.clone(),
            }
        });
        let migrated = migration_error.is_none();
        let mut agent = if let Some(error) = migration_error {
            if restored.is_some() {
                drop(restored);
                return Err(error.context("loading configuration for saved session"));
            }
            Err(error)
        } else {
            let bootstrap_ref = bootstrap
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Unable to locate global configuration directory"));
            match (restored, bootstrap_ref) {
                (Some(session), Ok(bootstrap)) => bootstrap.restore(session),
                (None, Ok(bootstrap)) => match stats_database.as_ref() {
                    Ok(stats) => bootstrap.build_with_stats(stats.clone()),
                    Err(error) => Err(anyhow::anyhow!("{error:#}")),
                },
                (_, Err(err)) => Err(err),
            }
        };
        logging::perf::mark("bootstrap_ready");
        if agent
            .as_ref()
            .err()
            .is_some_and(|error| error.is::<system_prompt::PromptFailure>())
        {
            return agent.map(|_| ());
        }
        if let Err(error) = &agent {
            tracing::warn!(
                event = "configuration_unavailable",
                pid = std::process::id(),
                error = logging::diagnostic_text(&format!("{error:#}")),
            );
        }
        if !use_tui && let Ok(agent) = &agent {
            let status = agent.sandbox_status();
            if let Some(warning) = status.warning() {
                tracing::warn!(event = "sandbox_unavailable", %warning);
                writeln!(io::stderr().lock(), "warning: {warning}")?;
            }
        }
        if let Ok(agent) = &agent {
            if let Some(id) = agent.session_id() {
                error_ctx.session_id = Some(id.to_owned());
            }
            error_ctx.model = Some(agent.current_model().reference.clone());
            error_ctx.effort = Some(agent.think_level().as_str().to_owned());
        }
        // `--model` applies to this run only; an explicit value that cannot be resolved is fatal and must
        // never fall back to the default model silently. When config itself is unusable `agent` is Err,
        // so there is no catalog to validate against and the existing interactive repair flow runs.
        if let Ok(agent) = agent.as_mut() {
            if let Some(query) = args.model.as_deref() {
                let selection = agent.select_model(query)?;
                error_ctx.model = Some(selection.reference.clone());
                error_ctx.effort = Some(selection.effort.as_str().to_owned());
            }
            if let Some(effort) = effort_override {
                agent
                    .set_think_level(effort)
                    .map_err(|error| usage_error(format!("{error:#}")))?;
                error_ctx.effort = Some(effort.as_str().to_owned());
            }
            if (args.model.is_some() || effort_override.is_some())
                && !use_tui
                && !output_mode.is_structured()
            {
                writeln!(
                    io::stderr().lock(),
                    "Model: {} (effort {})",
                    agent.current_model().reference,
                    agent.think_level().as_str()
                )?;
            }
        }
        // Non-interactive `-p` exits after a single task and never consumes background refresh notifications.
        let model_refresh = (use_tui || non_interactive_prompt.is_none())
            .then(|| {
                global_dir
                    .as_ref()
                    .ok()
                    .filter(|_| migrated)
                    .and_then(|dir| {
                        pp_config::auth::refresh::Worker::start(dir.clone(), models)
                            .inspect_err(|_| {
                                tracing::warn!("Could not start subscription model refresh")
                            })
                            .ok()
                    })
            })
            .flatten();
        if use_tui {
            if let Ok(agent) = agent.as_mut()
                && startup_permission == Some(pp_config::config::PermissionMode::Plan)
                && agent.workflow().mode != plan::WorkMode::Plan
            {
                agent.enter_plan(&cancellation::CancellationToken::new())?;
            }
            if agent.is_err()
                && let (Some(bootstrap), Ok((_, loaded_settings))) = (&bootstrap, &settings)
            {
                bootstrap.apply_tools_settings(&loaded_settings.tools);
            }
            return tui::run(
                agent,
                &cwd,
                skills,
                file_commands,
                continue_requested,
                resume_picker,
                tui_settings,
                cost_display,
                bootstrap,
                initial_command,
                logging_guard,
                model_refresh,
            );
        }
        if let Ok(agent) = &mut agent {
            // Deduplication state was rebuilt from the valid replay; the CLI keeps no display transcript.
            drop(agent.take_replay());
        }
        let resumed_id = if resume_id.is_some() || continue_requested {
            agent
                .as_ref()
                .ok()
                .and_then(|agent| agent.session_id())
                .map(str::to_owned)
        } else {
            None
        };
        let is_resumed = resumed_id.is_some();
        let mut stderr = io::stderr();
        if let Some((explicit_prompt, piped_stdin)) = non_interactive_prompt {
            let invocable_skills = skills
                .lock()
                .map(|guard| guard.invocable_skills())
                .unwrap_or_default();
            let expanded_explicit = match explicit_prompt {
                Some(raw) => {
                    match commands::expand_prompt_command(&raw, &file_commands, &invocable_skills)?
                    {
                        Some(expanded) => Some(expanded),
                        None => {
                            if commands::is_builtin_command(&raw) {
                                return Err(usage_error(format!(
                                    "built-in slash command '{}' is not supported in -p mode; run `pp '{}'` interactively",
                                    raw.split_whitespace().next().unwrap_or(&raw),
                                    raw.trim()
                                )));
                            }
                            Some(raw)
                        }
                    }
                }
                None => None,
            };
            let prompt = cli::combine_prompt_and_stdin(expanded_explicit, piped_stdin)?;
            let mut agent = agent?;
            if !output_mode.is_structured() {
                cli::prelude_non_interactive(
                    &skills,
                    &file_commands,
                    resumed_id.as_deref(),
                    &mut stderr,
                )?;
                print_plugin_diagnostics(&plugins, &mut stderr)?;
            }
            let mut stdout = io::stdout().lock();
            let guard = cli::RunGuard::install(timeout_duration)?;
            let has_schema = output_schema.is_some();
            // -p starts no idle polling and waits for no late diagnostics; servers are reclaimed as soon
            // as the task ends.
            let task = cli::run_cli_task_with_options(
                &mut agent,
                Some(&prompt),
                cli::NonInteractiveOptions {
                    mode: output_mode,
                    resumed: is_resumed,
                    buffer_text: has_schema,
                    output_file: output_file.as_deref(),
                    guard: Some(&guard),
                },
                &mut stdout,
                &mut stderr,
                &mut error_ctx.result_written,
            );
            let output_write = match (&task, &output_file) {
                (Ok(text), Some(path)) if !output_mode.is_structured() => {
                    cli::write_output_file(path, text)
                }
                _ => Ok(()),
            };
            let hint = if output_mode.is_structured() {
                Ok(())
            } else {
                cli::write_resume_hint(&mut stderr, agent.session_id()).map_err(anyhow::Error::from)
            };
            let result = task.and(output_write).and(hint);
            drop(guard);
            return cli::stop_cli_lsp(Some(&agent), result);
        }
        if !output_mode.is_structured() {
            cli::prelude(&skills, &file_commands, resumed_id.as_deref(), &mut stderr)?;
            print_plugin_diagnostics(&plugins, &mut stderr)?;
        }
        if continue_requested {
            let mut stdout = io::stdout().lock();
            let active = agent
                .as_mut()
                .map_err(|error| anyhow::anyhow!("{error:#}"))?;
            if let Err(error) = cli::run_cli_task(active, None, &mut stdout, &mut stderr) {
                return cli::stop_cli_lsp(Some(&*active), Err(error));
            }
        }
        cli::run_line_mode(
            agent,
            skills,
            plugins,
            bootstrap.as_ref(),
            &cwd,
            file_commands,
            initial_command,
            model_refresh,
        )
    })();
    stop_mcp(&mcp, result)
}

/// Stop the process-wide MCP servers once every mode has returned. Merging goes through core's shared
/// cleanup result so `CleanupError` keeps its type and semantic exit code; `McpManager::Drop` alone is
/// not an acceptable fallback.
fn stop_mcp(mcp: &pp_mcp::McpManager, result: Result<()>) -> Result<()> {
    cancellation::merge_cleanup_result(result, mcp.shutdown(), "stopping MCP servers")
}

fn print_plugin_diagnostics(
    plugins: &pp_config::plugins::SharedPlugins,
    stderr: &mut impl Write,
) -> Result<()> {
    if let Ok(guard) = plugins.lock() {
        for diagnostic in guard.diagnostics() {
            writeln!(stderr, "plugin: {diagnostic}")?;
        }
    }
    Ok(())
}
