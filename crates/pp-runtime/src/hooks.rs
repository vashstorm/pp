//! Lifecycle command hooks: config compilation, event matching, serial execution and decision merging.
//!
//! Configuration comes from the user-level `~/.pp/agent/hooks.yml` and the startup directory's `.pp/hooks.yml`.
//! Only command handlers exist; a script receives a JSON envelope on stdin and expresses its decision
//! through stdout JSON and the exit code. Any process whose reaping cannot be confirmed is escalated to
//! `CleanupError`, and the caller must stop the task.

mod exec;
mod management;
mod plugin_compat;
pub(crate) mod protocol;

#[cfg(test)]
#[path = "hooks/tests.rs"]
mod integration;

use anyhow::{Context as _, Result, bail};
use management::NativeSource;
pub use management::{HookEntry, HookEventGroup, HookListing, NativeHook};
use pp_config::config::{HookEvent, HookFailurePolicy, HooksSettings};
use pp_config::plugins::{
    PluginHookSource, PluginRegistry, parse_plugin_hooks_value, read_plugin_hooks_json,
};
use pp_core::cancellation::{CancellationToken, Cancelled, CleanupError};
use pp_core::events::AgentEvent;
use serde_json::Value;
use std::time::{Duration, Instant};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::RwLock,
};

use protocol::Output;

/// Merge of all handler results within one event.
#[derive(Debug, Default)]
pub(crate) struct HookEffect {
    /// Event-level denial for UserPromptSubmit/PreToolUse; the continuation request for Stop.
    pub(crate) deny_reason: Option<String>,
    /// One-off forced approval reason for PreToolUse (stronger than allow, cannot skip the original approval).
    pub(crate) ask_reason: Option<String>,
    pub(crate) updated_input: Option<Value>,
    pub(crate) updated_output: Option<Value>,
    pub(crate) additional_context: Vec<String>,
    /// `continue:false`: stop the current task without disguising it as a user cancellation.
    pub(crate) stop_reason: Option<String>,
}

#[derive(Clone, Debug)]
enum HookProtocol {
    Native,
    PluginHandler {
        plugin_name: String,
        plugin_root: PathBuf,
    },
}

struct Handler {
    command: String,
    args: Option<Vec<String>>,
    timeout: Duration,
    on_failure: Option<HookFailurePolicy>,
    status_message: Option<String>,
    native: Option<NativeHook>,
}

#[derive(Debug)]
enum Matcher {
    All,
    Names(Vec<String>),
    Pattern(regex::Regex),
}

impl Matcher {
    fn compile(event: HookEvent, matcher: Option<&str>, group: usize) -> Result<Self> {
        let matcher = matcher.map(str::trim).unwrap_or_default();
        if matcher.is_empty() || matcher == "*" {
            return Ok(Self::All);
        }
        if !event.supports_matcher() {
            bail!(
                "hooks.{}[{group}].matcher must be empty or \"*\" for this event",
                event.as_str()
            );
        }
        // A matcher made up only of alphanumerics, `_`, `-`, spaces, commas and `|` is a name list;
        // everything else is treated as a Rust regex (JS look-around and backreferences are unsupported).
        if matcher
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' ' | ',' | '|'))
        {
            let names: Vec<String> = matcher
                .split([',', '|'])
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect();
            return Ok(Self::Names(names));
        }
        let pattern = regex::Regex::new(matcher).map_err(|_| {
            anyhow::anyhow!(
                "hooks.{}[{group}].matcher is not a supported regular expression (Rust regex syntax; look-around and backreferences are unavailable)",
                event.as_str()
            )
        })?;
        Ok(Self::Pattern(pattern))
    }

    fn matches_one(&self, candidate: Option<&str>) -> bool {
        match self {
            Self::All => true,
            Self::Names(names) => {
                candidate.is_some_and(|value| names.iter().any(|name| name == value))
            }
            Self::Pattern(pattern) => pattern.is_match(candidate.unwrap_or_default()),
        }
    }

    fn matches(&self, native_value: Option<&str>, alias: Option<&str>) -> bool {
        self.matches_one(native_value) || alias.is_some_and(|alias| self.matches_one(Some(alias)))
    }
}

struct Group {
    protocol: HookProtocol,
    matcher: Matcher,
    handlers: Vec<Handler>,
}

pub(crate) struct Runner {
    events: [Vec<Group>; HookEvent::ALL.len()],
    startup_diagnostics: Vec<String>,
    disabled: RwLock<BTreeSet<String>>,
}

impl Runner {
    pub(crate) fn empty() -> Self {
        Self {
            events: std::array::from_fn(|_| Vec::new()),
            startup_diagnostics: Vec::new(),
            disabled: RwLock::default(),
        }
    }

    /// Compiles native `hooks.yml` files strictly and appends enabled plugin `hooks.json` handlers.
    pub(crate) fn load_with_plugins(
        user: &Path,
        project: &Path,
        plugins: &PluginRegistry,
    ) -> Result<Self> {
        let settings = pp_config::config::read_settings(&user.with_file_name("settings.yml"))?;
        Self::load_with_plugins_and_disabled(user, project, plugins, settings.disabled_hooks)
    }

    /// Variant that reuses already-parsed `disabled_hooks` from `ModelCatalog` instead of re-reading `settings.yml`.
    pub(crate) fn load_with_plugins_and_disabled(
        user: &Path,
        project: &Path,
        plugins: &PluginRegistry,
        disabled_hooks: std::collections::BTreeSet<String>,
    ) -> Result<Self> {
        let mut runner = Self::empty();
        runner.disabled = RwLock::new(disabled_hooks);
        for (path, project) in [(user, false), (project, true)] {
            let settings = pp_config::config::read_hooks(path)?;
            let groups = Self::compile_groups(
                &settings,
                HookProtocol::Native,
                Some(NativeSource { path, project }),
            )
            .with_context(|| format!("compiling hooks from {}", path.display()))?;
            for (slot, groups) in runner.events.iter_mut().zip(groups) {
                slot.extend(groups);
            }
        }
        for (plugin_name, plugin_root, source) in plugins.hook_sources() {
            let parsed = match &source {
                PluginHookSource::File(path) => read_plugin_hooks_json(path),
                PluginHookSource::Inline(value) => parse_plugin_hooks_value(value),
            };
            match parsed.and_then(|settings| {
                Self::compile_groups(
                    &settings,
                    HookProtocol::PluginHandler {
                        plugin_name: plugin_name.clone(),
                        plugin_root: plugin_root.clone(),
                    },
                    None,
                )
            }) {
                Ok(groups_by_event) => {
                    for (slot, groups) in runner.events.iter_mut().zip(groups_by_event) {
                        slot.extend(groups);
                    }
                }
                Err(error) => {
                    let message = format!("plugin `{plugin_name}` hooks ignored: {error:#}");
                    tracing::warn!(plugin = %plugin_name, error = %error, "skipping invalid plugin hooks");
                    runner.startup_diagnostics.push(message);
                }
            }
        }
        Ok(runner)
    }

    #[cfg(test)]
    pub(crate) fn compile(settings: &HooksSettings) -> Result<Self> {
        Ok(Self {
            events: Self::compile_groups(settings, HookProtocol::Native, None)?,
            ..Self::empty()
        })
    }

    fn compile_groups(
        settings: &HooksSettings,
        protocol: HookProtocol,
        source: Option<NativeSource<'_>>,
    ) -> Result<[Vec<Group>; HookEvent::ALL.len()]> {
        let mut events: [Vec<Group>; HookEvent::ALL.len()] = std::array::from_fn(|_| Vec::new());
        let mut occurrences = BTreeMap::new();
        for (index, event) in HookEvent::ALL.iter().enumerate() {
            for (group_index, group) in settings.groups(*event).iter().enumerate() {
                if group.hooks.is_empty() {
                    continue;
                }
                let matcher = Matcher::compile(*event, group.matcher.as_deref(), group_index)?;
                let handlers = group
                    .hooks
                    .iter()
                    .map(|hook| {
                        let native = source
                            .map(|source| {
                                source.identify(*event, &group.matcher, hook, &mut occurrences)
                            })
                            .transpose()?;
                        Ok(Handler {
                            command: hook.command.clone(),
                            args: hook.args.clone(),
                            timeout: Duration::from_secs(hook.timeout),
                            on_failure: hook.on_failure,
                            status_message: hook.status_message.clone(),
                            native,
                        })
                    })
                    .collect::<Result<_>>()?;
                events[index].push(Group {
                    protocol: protocol.clone(),
                    matcher,
                    handlers,
                });
            }
        }
        Ok(events)
    }

    pub(crate) fn startup_diagnostics(&self) -> &[String] {
        &self.startup_diagnostics
    }

    pub(crate) fn has_handlers(&self, event: HookEvent) -> bool {
        let disabled = self.disabled.read().unwrap_or_else(|err| err.into_inner());
        self.events[event_index(event)]
            .iter()
            .flat_map(|group| &group.handlers)
            .any(|handler| handler.enabled(&disabled))
    }

    /// Runs every matching handler for the event serially and merges decisions by event rules.
    ///
    /// An `Err` return means the event must fail the task (control points default to fail-closed,
    /// `onFailure: block`, or a `CleanupError` whose reaping could not be confirmed); cancellation keeps
    /// the `Cancelled` type.
    #[cfg(test)]
    pub(crate) fn run(
        &self,
        event: HookEvent,
        input: &Value,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<HookEffect> {
        self.run_with_stats(event, input, None, cancellation, emit)
    }

    pub(crate) fn run_with_stats(
        &self,
        event: HookEvent,
        input: &Value,
        stats: Option<&pp_stats::Database>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<HookEffect> {
        let mut effect = HookEffect::default();
        let tool = input.get("tool_name").and_then(Value::as_str);
        let session_source = input.get("source").and_then(Value::as_str);
        let match_primary = if event.is_tool_event() {
            tool
        } else if event == HookEvent::SessionStart {
            session_source
        } else {
            None
        };
        let plugin_tool = if event.is_tool_event() {
            tool.map(plugin_compat::pp_tool_to_plugin)
        } else {
            None
        };
        let session_file = input
            .get("transcript_path")
            .and_then(Value::as_str)
            .map(Path::new);
        let cwd = input
            .get("cwd")
            .and_then(Value::as_str)
            .map(Path::new)
            .unwrap_or_else(|| Path::new("."));
        // Each handler sees the envelope as rewritten by its predecessors: `updatedToolOutput` is passed on to later handlers.
        let mut envelope = input.clone();
        let mut encoded_native: Option<Vec<u8>> = None;
        let mut encoded_plugin: Option<Vec<u8>> = None;
        for group in &self.events[event_index(event)] {
            let match_alias = match &group.protocol {
                HookProtocol::Native => None,
                HookProtocol::PluginHandler { .. } => plugin_tool.as_deref(),
            };
            if !group.matcher.matches(match_primary, match_alias) {
                continue;
            }
            for (index, handler) in group.handlers.iter().enumerate() {
                pp_core::cancellation::check(cancellation)?;
                if !handler.enabled(&self.disabled.read().unwrap_or_else(|err| err.into_inner())) {
                    continue;
                }
                let (bytes, strict, command, expanded_args, env) = match &group.protocol {
                    HookProtocol::Native => {
                        let bytes = match &encoded_native {
                            Some(bytes) => bytes,
                            None => {
                                let bytes = serde_json::to_vec(&envelope)
                                    .context("serializing hook input as JSON")?;
                                encoded_native = Some(bytes);
                                encoded_native.as_ref().expect("just inserted")
                            }
                        };
                        (
                            bytes.as_slice(),
                            true,
                            std::borrow::Cow::Borrowed(handler.command.as_str()),
                            handler.args.clone(),
                            Vec::new(),
                        )
                    }
                    HookProtocol::PluginHandler { plugin_root, .. } => {
                        let bytes = match &encoded_plugin {
                            Some(bytes) => bytes,
                            None => {
                                let adapted = plugin_compat::adapt_input(event, &envelope);
                                let bytes = serde_json::to_vec(&adapted)
                                    .context("serializing plugin hook input as JSON")?;
                                encoded_plugin = Some(bytes);
                                encoded_plugin.as_ref().expect("just inserted")
                            }
                        };
                        let root_str = plugin_root.to_string_lossy().into_owned();
                        let command = std::borrow::Cow::Owned(plugin_compat::expand_vars(
                            &handler.command,
                            plugin_root,
                        ));
                        let args = handler.args.as_ref().map(|items| {
                            items
                                .iter()
                                .map(|item| plugin_compat::expand_vars(item, plugin_root))
                                .collect::<Vec<_>>()
                        });
                        let env = vec![("PP_PLUGIN_ROOT".to_owned(), root_str)];
                        (bytes.as_slice(), false, command, args, env)
                    }
                };
                if let Some(status_msg) = &handler.status_message {
                    emit(AgentEvent::HookStatus {
                        event: event.as_str().to_owned(),
                        message: Some(status_msg.clone()),
                    });
                }
                let started = Instant::now();
                let exec_result = exec::run(
                    exec::Request {
                        command: &command,
                        args: expanded_args.as_deref(),
                        env: &env,
                        timeout: handler.timeout,
                        cwd,
                        input: bytes,
                    },
                    cancellation,
                );
                if handler.status_message.is_some() {
                    emit(AgentEvent::HookStatus {
                        event: event.as_str().to_owned(),
                        message: None,
                    });
                }
                let outcome = exec_result.and_then(|outcome| {
                    let mut parsed = protocol::parse_with_strict(
                        event,
                        outcome.code,
                        &outcome.stdout,
                        &outcome.stderr,
                        envelope.get("tool_response"),
                        strict,
                    )?;
                    if !strict
                        && event == HookEvent::PreToolUse
                        && let Some(updated) = parsed.updated_input.as_mut()
                    {
                        plugin_compat::adapt_updated_input(tool, updated);
                    }
                    Ok(parsed)
                });
                let duration = started.elapsed();
                let elapsed_ms = duration.as_millis() as u64;
                let duration_ms = duration.as_secs_f64() * 1000.0;
                let output = match outcome {
                    Ok(output) => output,
                    Err(error) => {
                        if error
                            .chain()
                            .any(|cause| cause.is::<Cancelled>() || cause.is::<CleanupError>())
                        {
                            return Err(error);
                        }
                        record_stat(
                            stats,
                            session_file,
                            cwd,
                            event,
                            tool,
                            pp_stats::HookStatus::Error,
                            false,
                            duration_ms,
                        );
                        let policy = handler.on_failure.unwrap_or(if event.is_control_point() {
                            HookFailurePolicy::Block
                        } else {
                            HookFailurePolicy::Continue
                        });
                        let message = protocol::bound(&format!(
                            "{event} hook handler [{index}] failed: {error:#}",
                            event = event.as_str()
                        ));
                        tracing::error!(
                            event = "hook_handler_failed",
                            hook = event.as_str(),
                            handler = index,
                            elapsed_ms,
                            policy = ?policy,
                            error = pp_core::logging::diagnostic_text(&format!("{error:#}"))
                        );
                        emit(AgentEvent::HookDiagnostic {
                            event: event.as_str().to_owned(),
                            message,
                        });
                        if policy == HookFailurePolicy::Block {
                            bail!(
                                "{} hook handler failed: {}",
                                event.as_str(),
                                protocol::bound(&format!("{error:#}"))
                            );
                        }
                        continue;
                    }
                };
                let blocked = output.deny.is_some() || output.stop.is_some();
                let modified = !blocked
                    && (output.updated_input.is_some()
                        || output.updated_output.is_some()
                        || !output.context.is_empty());
                record_stat(
                    stats,
                    session_file,
                    cwd,
                    event,
                    tool,
                    if blocked {
                        pp_stats::HookStatus::Blocked
                    } else {
                        pp_stats::HookStatus::Ok
                    },
                    modified,
                    duration_ms,
                );
                tracing::info!(
                    event = "hook_handler_finished",
                    hook = event.as_str(),
                    handler = index,
                    status = if blocked { "blocked" } else { "ok" },
                    elapsed_ms
                );
                if let Some(message) = output.system_message.clone() {
                    emit(AgentEvent::HookDiagnostic {
                        event: event.as_str().to_owned(),
                        message,
                    });
                }
                if let Some(updated) = output.updated_output.clone()
                    && let Value::Object(object) = &mut envelope
                {
                    object.insert("tool_response".to_owned(), updated);
                    encoded_native = None;
                    encoded_plugin = None;
                }
                merge(event, &mut effect, output);
                if effect.stop_reason.is_some() {
                    // Task-level stop wins: run no further handlers and execute no tools.
                    return Ok(effect);
                }
                if effect.deny_reason.is_some() {
                    return Ok(effect);
                }
            }
        }
        Ok(effect)
    }
}

fn merge(event: HookEvent, effect: &mut HookEffect, output: Output) {
    if let Some(reason) = output.stop {
        effect.stop_reason.get_or_insert(reason);
        return;
    }
    if event == HookEvent::Stop {
        // Both deny and additionalContext on Stop are "run another turn" requests.
        if let Some(reason) = output.deny {
            effect.deny_reason.get_or_insert(reason);
            return;
        }
    } else if let Some(reason) = output.deny {
        effect.deny_reason.get_or_insert(reason);
        return;
    }
    if let Some(reason) = output.ask {
        effect.ask_reason.get_or_insert(reason);
    }
    if let Some(input) = output.updated_input {
        effect.updated_input = Some(input);
    }
    if let Some(output) = output.updated_output {
        effect.updated_output = Some(output);
    }
    effect.additional_context.extend(output.context);
}

#[expect(clippy::too_many_arguments)]
fn record_stat(
    stats: Option<&pp_stats::Database>,
    session_file: Option<&Path>,
    cwd: &Path,
    event: HookEvent,
    tool: Option<&str>,
    status: pp_stats::HookStatus,
    modified: bool,
    duration_ms: f64,
) {
    let Some(database) = stats else {
        return;
    };
    let Some(session_file) = session_file.filter(|path| !path.as_os_str().is_empty()) else {
        return;
    };
    pp_stats::hook(
        database,
        &pp_stats::HookRun {
            session_file,
            cwd,
            event,
            tool,
            status,
            modified,
            timestamp: chrono::Utc::now().timestamp_millis(),
            duration_ms,
        },
    );
}

fn event_index(event: HookEvent) -> usize {
    match event {
        HookEvent::SessionStart => 0,
        HookEvent::UserPromptSubmit => 1,
        HookEvent::PreToolUse => 2,
        HookEvent::PostToolUse => 3,
        HookEvent::PostToolUseFailure => 4,
        HookEvent::Stop => 5,
    }
}
