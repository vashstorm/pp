//! Read-only local environment and configuration diagnostics (`pp doctor` / `/doctor`).
//!
//! Strictly synchronous, offline, and secret-free: never makes network requests, never writes
//! config or database files, and never starts persistent MCP, LSP, or REPL subprocesses.

use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use pp_config::config::{self, PermissionMode, Settings};
use pp_core::text::display_text;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Error,
    Info,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CheckItem {
    pub name: String,
    pub status: CheckStatus,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Section {
    pub title: String,
    pub items: Vec<CheckItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
    pub sections: Vec<Section>,
}

impl Report {
    pub fn has_errors(&self) -> bool {
        self.sections
            .iter()
            .flat_map(|s| s.items.iter())
            .any(|item| item.status == CheckStatus::Error)
    }

    /// Returns `(ok_count, warn_count, error_count)`. `Info` items are intentionally excluded.
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut ok = 0;
        let mut warn = 0;
        let mut err = 0;
        for item in self.sections.iter().flat_map(|s| s.items.iter()) {
            match item.status {
                CheckStatus::Ok => ok += 1,
                CheckStatus::Warn => warn += 1,
                CheckStatus::Error => err += 1,
                CheckStatus::Info => {}
            }
        }
        (ok, warn, err)
    }

    pub fn to_json_pretty(&self) -> anyhow::Result<String> {
        serde_json::to_string_pretty(self).map_err(Into::into)
    }

    pub fn format_text(&self, ascii: bool) -> String {
        let (ok, warn, err) = self.counts();
        let mut out = String::new();
        out.push_str(&format!(
            "pp doctor — {ok} ok, {warn} warning{}, {err} error{}\n",
            if warn == 1 { "" } else { "s" },
            if err == 1 { "" } else { "s" },
        ));
        out.push_str(&format!("cwd: {}\n", self.cwd));
        if let Some(dir) = &self.config_dir {
            out.push_str(&format!("config: {dir}\n"));
        }
        for section in &self.sections {
            out.push('\n');
            out.push_str(&section.title);
            out.push('\n');
            for item in &section.items {
                let marker = match (item.status, ascii) {
                    (CheckStatus::Ok, false) => "✓",
                    (CheckStatus::Ok, true) => "OK",
                    (CheckStatus::Warn, false) => "!",
                    (CheckStatus::Warn, true) => "WARN",
                    (CheckStatus::Error, false) => "✗",
                    (CheckStatus::Error, true) => "ERR",
                    (CheckStatus::Info, false) => "·",
                    (CheckStatus::Info, true) => "INFO",
                };
                out.push_str(&format!("  [{marker}] {}: {}\n", item.name, item.summary));
                if let Some(hint) = &item.hint {
                    let arrow = if ascii { "->" } else { "↳" };
                    out.push_str(&format!("      {arrow} {hint}\n"));
                }
            }
        }
        out
    }
}

/// Optional live snapshot supplied by an active CLI/TUI session so diagnostics reflect runtime state.
#[derive(Clone, Default)]
pub struct RuntimeContext {
    pub model_count: Option<usize>,
    pub current_model: Option<String>,
    pub effort: Option<String>,
    pub model_error: Option<String>,
    pub sandbox_status: Option<pp_sandbox::SandboxStatus>,
    pub permission_mode: Option<PermissionMode>,
    pub mcp_view: Option<pp_mcp::View>,
    pub lsp_summary: Option<std::result::Result<pp_lsp::LspDiscoverySummary, String>>,
    pub skill_count: Option<usize>,
    pub skill_diagnostics: Vec<String>,
    pub plugin_count: Option<usize>,
    pub plugin_enabled: Option<usize>,
    pub plugin_diagnostics: Vec<String>,
    pub hook_count: Option<usize>,
    pub hook_enabled: Option<usize>,
    pub hook_error: Option<String>,
    pub configured_editor: Option<String>,
}

pub struct Input<'a> {
    pub cwd: &'a Path,
    pub config_dir: Option<&'a Path>,
    pub runtime: Option<&'a RuntimeContext>,
}

pub fn collect(input: Input<'_>) -> Report {
    let cwd = input.cwd;
    let config_dir = input.config_dir;
    let runtime = input.runtime;

    let mut config_items = Vec::new();
    let mut loaded_settings: Option<Settings> = None;

    match config_dir {
        Some(dir) => {
            check_config_dir(dir, &mut config_items);
            loaded_settings = check_settings(dir, &mut config_items);
            check_models(dir, loaded_settings.as_ref(), runtime, &mut config_items);
            check_agent_db(dir, &mut config_items);
            check_history_db(dir, &mut config_items);
        }
        None => {
            config_items.push(CheckItem {
                name: "Config directory".into(),
                status: CheckStatus::Error,
                summary: "Unable to resolve ~/.pp/agent (HOME is missing or relative).".into(),
                hint: Some("Set HOME to an absolute directory path.".into()),
            });
            if let Some(err) = runtime.and_then(|rt| rt.model_error.as_deref()) {
                config_items.push(CheckItem {
                    name: "Models".into(),
                    status: CheckStatus::Warn,
                    summary: clean_error(err),
                    hint: Some("Run `/login` in TUI or configure ~/.pp/agent/models.yml.".into()),
                });
            }
        }
    }

    let mut auth_items = Vec::new();
    check_auth(config_dir, &mut auth_items);

    let mut security_items = Vec::new();
    check_sandbox(cwd, loaded_settings.as_ref(), runtime, &mut security_items);
    check_permissions(config_dir, runtime, &mut security_items);

    let mut runtime_items = Vec::new();
    check_bash(&mut runtime_items);
    check_eval(cwd, loaded_settings.as_ref(), &mut runtime_items);
    check_editor(loaded_settings.as_ref(), runtime, &mut runtime_items);

    let mut ext_items = Vec::new();
    check_mcp(config_dir, runtime, &mut ext_items);
    check_lsp(
        cwd,
        config_dir,
        loaded_settings.as_ref(),
        runtime,
        &mut ext_items,
    );
    check_skills(
        loaded_settings.as_ref(),
        config_dir,
        cwd,
        runtime,
        &mut ext_items,
    );
    check_plugins(config_dir, runtime, &mut ext_items);
    check_hooks(config_dir, cwd, runtime, &mut ext_items);

    Report {
        cwd: cwd.display().to_string(),
        config_dir: config_dir.map(|d| d.display().to_string()),
        sections: vec![
            Section {
                title: "Configuration & Storage".into(),
                items: config_items,
            },
            Section {
                title: "Authentication".into(),
                items: auth_items,
            },
            Section {
                title: "Sandbox & Permissions".into(),
                items: security_items,
            },
            Section {
                title: "Shell & Runtimes".into(),
                items: runtime_items,
            },
            Section {
                title: "Extensions & Integrations".into(),
                items: ext_items,
            },
        ],
    }
}

fn clean_error(text: impl AsRef<str>) -> String {
    let raw = display_text(text.as_ref());
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn check_config_dir(dir: &Path, items: &mut Vec<CheckItem>) {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() => items.push(CheckItem {
            name: "Config directory".into(),
            status: CheckStatus::Ok,
            summary: dir.display().to_string(),
            hint: None,
        }),
        Ok(_) => items.push(CheckItem {
            name: "Config directory".into(),
            status: CheckStatus::Error,
            summary: format!("{} exists but is not a directory.", dir.display()),
            hint: Some("Replace it with a regular directory (mode 0700).".into()),
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => items.push(CheckItem {
            name: "Config directory".into(),
            status: CheckStatus::Warn,
            summary: format!("{} does not exist yet.", dir.display()),
            hint: Some(
                "Run `pp init-config` to create default settings.yml and models.yml.".into(),
            ),
        }),
        Err(err) => items.push(CheckItem {
            name: "Config directory".into(),
            status: CheckStatus::Error,
            summary: format!("Cannot inspect {}: {err}", dir.display()),
            hint: Some("Check directory permissions.".into()),
        }),
    }
}

fn check_settings(dir: &Path, items: &mut Vec<CheckItem>) -> Option<Settings> {
    let path = dir.join("settings.yml");
    let exists = fs::symlink_metadata(&path).is_ok();
    match config::read_settings(&path) {
        Ok(settings) => {
            let summary = if exists {
                format!("Valid ({})", path.display())
            } else {
                "Not present (using built-in defaults)".into()
            };
            items.push(CheckItem {
                name: "settings.yml".into(),
                status: CheckStatus::Ok,
                summary,
                hint: None,
            });
            Some(settings)
        }
        Err(err) => {
            items.push(CheckItem {
                name: "settings.yml".into(),
                status: CheckStatus::Error,
                summary: clean_error(format!("{err:#}")),
                hint: Some(format!(
                    "Fix YAML syntax or field values in {}.",
                    path.display()
                )),
            });
            None
        }
    }
}

fn check_models(
    dir: &Path,
    settings: Option<&Settings>,
    runtime: Option<&RuntimeContext>,
    items: &mut Vec<CheckItem>,
) {
    if let Some(rt) = runtime {
        if let Some(err) = &rt.model_error {
            items.push(CheckItem {
                name: "Models".into(),
                status: CheckStatus::Warn,
                summary: clean_error(err),
                hint: Some(format!(
                    "Run `/login` in TUI or add a provider to {}.",
                    dir.join("models.yml").display()
                )),
            });
            return;
        }
        if let Some(count) = rt.model_count {
            let detail = match (&rt.current_model, &rt.effort) {
                (Some(model), Some(effort)) => {
                    format!("{count} available · active {model} (effort {effort})")
                }
                (Some(model), None) => format!("{count} available · active {model}"),
                _ => format!("{count} available"),
            };
            let (status, hint) = if count == 0 {
                (
                    CheckStatus::Warn,
                    Some(format!(
                        "Run `/login` in TUI or configure a provider in {}.",
                        dir.join("models.yml").display()
                    )),
                )
            } else {
                (CheckStatus::Ok, None)
            };
            items.push(CheckItem {
                name: "Models".into(),
                status,
                summary: detail,
                hint,
            });
            return;
        }
    }

    let Some(settings) = settings else {
        items.push(CheckItem {
            name: "Models".into(),
            status: CheckStatus::Info,
            summary: "Skipped because settings.yml could not be parsed.".into(),
            hint: None,
        });
        return;
    };
    let agent_db = dir.join("agent.db");
    let models_path = dir.join("models.yml");
    if !fs::symlink_metadata(&agent_db).is_ok_and(|m| m.is_file()) {
        // Avoid creating agent.db in read-only doctor mode.
        let has_manual = fs::symlink_metadata(&models_path).is_ok_and(|m| m.is_file());
        let has_sub = fs::symlink_metadata(dir.join("models-sub.yml")).is_ok_and(|m| m.is_file());
        if !has_manual && !has_sub {
            items.push(CheckItem {
                name: "Models".into(),
                status: CheckStatus::Warn,
                summary: "No models configured yet.".into(),
                hint: Some(format!(
                    "Run `/login` in TUI or add a provider in {}.",
                    models_path.display()
                )),
            });
            return;
        }
        items.push(CheckItem {
            name: "Models".into(),
            status: CheckStatus::Info,
            summary: "Model files exist; agent.db has not been initialized yet.".into(),
            hint: Some("Start `pp` once to initialize agent.db and verify model selection.".into()),
        });
        return;
    }
    match pp_config::agent_store::AgentStore::open(&agent_db) {
        Ok(store) => match config::ModelCatalog::from_migrated_settings_with_store(
            settings.clone(),
            &dir.join("settings.yml"),
            &models_path,
            store,
        ) {
            Ok(catalog) => {
                let choices = catalog.choices();
                let count = choices.len();
                let default = catalog.default_reference();
                let summary = if default.is_empty() {
                    format!("{count} available")
                } else {
                    format!("{count} available · default {default}")
                };
                items.push(CheckItem {
                    name: "Models".into(),
                    status: if count == 0 {
                        CheckStatus::Warn
                    } else {
                        CheckStatus::Ok
                    },
                    summary,
                    hint: (count == 0).then(|| {
                        format!(
                            "Run `/login` in TUI or add a provider in {}.",
                            models_path.display()
                        )
                    }),
                });
            }
            Err(err) => {
                items.push(CheckItem {
                    name: "Models".into(),
                    status: CheckStatus::Warn,
                    summary: clean_error(format!("{err:#}")),
                    hint: Some(format!(
                        "Run `/login` in TUI or configure a provider in {}.",
                        models_path.display()
                    )),
                });
            }
        },
        Err(err) => {
            items.push(CheckItem {
                name: "Models".into(),
                status: CheckStatus::Error,
                summary: clean_error(format!("{err:#}")),
                hint: Some("Repair or inspect ~/.pp/agent/agent.db.".into()),
            });
        }
    }
}

fn check_agent_db(dir: &Path, items: &mut Vec<CheckItem>) {
    let path = dir.join("agent.db");
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => items.push(CheckItem {
            name: "agent.db".into(),
            status: CheckStatus::Info,
            summary: "Not created yet (initialized on first run).".into(),
            hint: None,
        }),
        Err(err) => items.push(CheckItem {
            name: "agent.db".into(),
            status: CheckStatus::Error,
            summary: format!("Cannot inspect {}: {err}", path.display()),
            hint: None,
        }),
        Ok(meta) if !meta.is_file() => items.push(CheckItem {
            name: "agent.db".into(),
            status: CheckStatus::Error,
            summary: format!("{} is not a regular file.", path.display()),
            hint: Some("Remove the symlink or directory and let `pp` recreate it.".into()),
        }),
        Ok(_) => match pp_config::agent_store::AgentStore::open(&path) {
            Ok(_) => items.push(CheckItem {
                name: "agent.db".into(),
                status: CheckStatus::Ok,
                summary: "Schema valid".into(),
                hint: None,
            }),
            Err(err) => items.push(CheckItem {
                name: "agent.db".into(),
                status: CheckStatus::Error,
                summary: clean_error(format!("{err:#}")),
                hint: Some("Back up and inspect ~/.pp/agent/agent.db.".into()),
            }),
        },
    }
}

fn check_history_db(dir: &Path, items: &mut Vec<CheckItem>) {
    let path = dir.join("history.db");
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => items.push(CheckItem {
            name: "history.db".into(),
            status: CheckStatus::Info,
            summary: "Not created yet (initialized on first TUI run).".into(),
            hint: None,
        }),
        Err(err) => items.push(CheckItem {
            name: "history.db".into(),
            status: CheckStatus::Error,
            summary: format!("Cannot inspect {}: {err}", path.display()),
            hint: None,
        }),
        Ok(meta) if !meta.is_file() => items.push(CheckItem {
            name: "history.db".into(),
            status: CheckStatus::Error,
            summary: format!("{} is not a regular file.", path.display()),
            hint: Some("Remove the symlink or directory and restart `pp`.".into()),
        }),
        Ok(_) => match crate::history::Store::open(&path) {
            Ok(_) => items.push(CheckItem {
                name: "history.db".into(),
                status: CheckStatus::Ok,
                summary: "Schema valid".into(),
                hint: None,
            }),
            Err(err) => items.push(CheckItem {
                name: "history.db".into(),
                status: CheckStatus::Warn,
                summary: clean_error(format!("{err:#}")),
                hint: Some(
                    "Input history recall will be limited until history.db is repaired.".into(),
                ),
            }),
        },
    }
}

fn check_auth(config_dir: Option<&Path>, items: &mut Vec<CheckItem>) {
    let Some(dir) = config_dir else {
        items.push(CheckItem {
            name: "Subscriptions".into(),
            status: CheckStatus::Info,
            summary: "Skipped (no config directory).".into(),
            hint: None,
        });
        return;
    };
    let path = dir.join("agent.db");
    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        items.push(CheckItem {
            name: "Subscriptions".into(),
            status: CheckStatus::Info,
            summary: "None logged in".into(),
            hint: Some("Use `/login` in the TUI to authorize a subscription provider.".into()),
        });
        return;
    }
    match pp_config::auth::Store::load(&path) {
        Ok(store) => {
            let providers: Vec<&str> = pp_config::auth::Provider::ALL
                .into_iter()
                .filter(|p| store.credentials.contains_key(p))
                .map(|p| p.id())
                .collect();
            if providers.is_empty() {
                items.push(CheckItem {
                    name: "Subscriptions".into(),
                    status: CheckStatus::Info,
                    summary: "None logged in".into(),
                    hint: Some(
                        "Use `/login` in the TUI, or configure an API provider in models.yml."
                            .into(),
                    ),
                });
            } else {
                items.push(CheckItem {
                    name: "Subscriptions".into(),
                    status: CheckStatus::Ok,
                    summary: format!("Logged in: {}", providers.join(", ")),
                    hint: None,
                });
            }
        }
        Err(err) => items.push(CheckItem {
            name: "Subscriptions".into(),
            status: CheckStatus::Error,
            summary: clean_error(format!("{err:#}")),
            hint: Some("Check ~/.pp/agent/agent.db or re-authenticate with `/login`.".into()),
        }),
    }
}

fn check_sandbox(
    cwd: &Path,
    settings: Option<&Settings>,
    runtime: Option<&RuntimeContext>,
    items: &mut Vec<CheckItem>,
) {
    let status = if let Some(status) = runtime.and_then(|rt| rt.sandbox_status.clone()) {
        status
    } else {
        let sandbox_settings = settings
            .map(|s| s.tools.sandbox.clone())
            .unwrap_or_default();
        pp_sandbox::Sandbox::new(sandbox_settings, cwd).status()
    };
    let warning = status.warning();
    let summary = format!(
        "configured={} · effective={} · backend={} · read={} · network={}",
        status.configured.as_str(),
        status.effective.as_str(),
        status.backend,
        status.read_scope.as_str(),
        if status.network { "on" } else { "off" },
    );
    if let Some(warning) = warning {
        items.push(CheckItem {
            name: "Sandbox".into(),
            status: CheckStatus::Warn,
            summary,
            hint: Some(clean_error(warning)),
        });
    } else {
        items.push(CheckItem {
            name: "Sandbox".into(),
            status: CheckStatus::Ok,
            summary,
            hint: None,
        });
    }
}

fn check_permissions(
    config_dir: Option<&Path>,
    runtime: Option<&RuntimeContext>,
    items: &mut Vec<CheckItem>,
) {
    if let Some(mode) = runtime.and_then(|rt| rt.permission_mode) {
        items.push(CheckItem {
            name: "Permission mode".into(),
            status: CheckStatus::Ok,
            summary: format!("{} ({})", mode.title(), mode.as_str()),
            hint: None,
        });
    }
    if let Some(dir) = config_dir {
        let rules_path = dir.join("permission.toml");
        if fs::symlink_metadata(&rules_path).is_ok_and(|m| m.is_file()) {
            let gate = pp_permission::Gate::for_process(dir, None, false);
            match gate.list_rules() {
                Ok(text) => {
                    let count = text
                        .lines()
                        .filter(|line| line.trim_start().starts_with('['))
                        .count();
                    let summary = if count > 0 {
                        format!("{count} saved rule group(s) in permission.toml")
                    } else {
                        "permission.toml readable".into()
                    };
                    items.push(CheckItem {
                        name: "Permission rules".into(),
                        status: CheckStatus::Ok,
                        summary,
                        hint: None,
                    });
                }
                Err(err) => items.push(CheckItem {
                    name: "Permission rules".into(),
                    status: CheckStatus::Warn,
                    summary: clean_error(format!("{err:#}")),
                    hint: Some("Inspect rules with `/permissions rules`.".into()),
                }),
            }
        } else {
            items.push(CheckItem {
                name: "Permission rules".into(),
                status: CheckStatus::Info,
                summary: "No saved rules (permission.toml not created yet)".into(),
                hint: None,
            });
        }
    }
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

fn find_on_path(binary: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn check_bash(items: &mut Vec<CheckItem>) {
    match find_on_path("bash") {
        Some(path) => items.push(CheckItem {
            name: "bash".into(),
            status: CheckStatus::Ok,
            summary: path.display().to_string(),
            hint: None,
        }),
        None => items.push(CheckItem {
            name: "bash".into(),
            status: CheckStatus::Error,
            summary: "`bash` was not found on PATH.".into(),
            hint: Some("Install bash or add it to PATH; pp requires bash.".into()),
        }),
    }
}

fn check_eval(cwd: &Path, settings: Option<&Settings>, items: &mut Vec<CheckItem>) {
    let eval_settings = settings.map(|s| s.eval.clone()).unwrap_or_default();
    let probe = pp_tools::probe_eval_runtimes(cwd, &eval_settings);
    if !probe.enabled {
        items.push(CheckItem {
            name: "eval runtimes".into(),
            status: CheckStatus::Info,
            summary: "Disabled by settings (eval.enabled = false)".into(),
            hint: None,
        });
        return;
    }
    match probe.python {
        Ok(info) => items.push(CheckItem {
            name: "eval Python".into(),
            status: CheckStatus::Ok,
            summary: format!("{} ({})", info.kind, info.path),
            hint: None,
        }),
        Err(err) => items.push(CheckItem {
            name: "eval Python".into(),
            status: CheckStatus::Warn,
            summary: clean_error(err),
            hint: Some("Install Python 3.9+ or set eval.interpreter in settings.yml.".into()),
        }),
    }
    match probe.js {
        Ok(info) => items.push(CheckItem {
            name: "eval JavaScript".into(),
            status: CheckStatus::Ok,
            summary: format!("{} ({})", info.kind, info.path),
            hint: None,
        }),
        Err(err) => items.push(CheckItem {
            name: "eval JavaScript".into(),
            status: CheckStatus::Info,
            summary: clean_error(err),
            hint: Some(
                "Install Bun or Node.js 18+ (or set eval.js_runtime) to enable JS eval.".into(),
            ),
        }),
    }
}

fn check_editor(
    settings: Option<&Settings>,
    runtime: Option<&RuntimeContext>,
    items: &mut Vec<CheckItem>,
) {
    let configured = runtime
        .and_then(|rt| rt.configured_editor.as_deref())
        .or_else(|| settings.and_then(|s| s.tui.editor.as_deref()));
    let candidates: Vec<(&str, String)> = match configured {
        Some(cmd) => vec![("tui.editor", cmd.to_owned())],
        None => {
            let mut list = Vec::new();
            for var in ["VISUAL", "EDITOR"] {
                if let Ok(val) = env::var(var)
                    && !val.trim().is_empty()
                {
                    list.push((var, val));
                }
            }
            list.push(("fallback", "vi".to_owned()));
            list.push(("fallback", "nano".to_owned()));
            list
        }
    };
    for (source, raw) in candidates {
        let bin = raw.split_whitespace().next().unwrap_or("");
        if bin.is_empty() {
            continue;
        }
        let path = Path::new(bin);
        let found = if path.is_absolute() {
            is_executable(path).then(|| path.to_path_buf())
        } else {
            find_on_path(bin)
        };
        if let Some(resolved) = found {
            items.push(CheckItem {
                name: "External editor".into(),
                status: CheckStatus::Ok,
                summary: format!("{} (from {source})", resolved.display()),
                hint: None,
            });
            return;
        }
        if configured.is_some() {
            items.push(CheckItem {
                name: "External editor".into(),
                status: CheckStatus::Warn,
                summary: format!("Configured editor `{bin}` was not found."),
                hint: Some(
                    "Update tui.editor in settings.yml for Ctrl+G and external plan edits.".into(),
                ),
            });
            return;
        }
    }
    items.push(CheckItem {
        name: "External editor".into(),
        status: CheckStatus::Warn,
        summary: "No external editor found ($VISUAL, $EDITOR, vi, nano).".into(),
        hint: Some("Set $EDITOR or tui.editor in settings.yml for Ctrl+G editing.".into()),
    });
}

fn check_mcp(
    config_dir: Option<&Path>,
    runtime: Option<&RuntimeContext>,
    items: &mut Vec<CheckItem>,
) {
    if let Some(view) = runtime.and_then(|rt| rt.mcp_view.as_ref()) {
        summarize_mcp_view(view, items);
        return;
    }
    let Some(dir) = config_dir else {
        return;
    };
    let manager = pp_mcp::McpManager::new_isolated(dir.join("mcp.json"), PathBuf::from("."));
    let view = manager.view(pp_mcp::Access::Full);
    summarize_mcp_view(&view, items);
}

fn summarize_mcp_view(view: &pp_mcp::View, items: &mut Vec<CheckItem>) {
    let total = view.entries.len();
    let failed = view
        .entries
        .iter()
        .filter(|e| e.status.starts_with("failed"))
        .count();
    let disabled = view
        .entries
        .iter()
        .filter(|e| e.status == "disabled")
        .count();
    let connected = view
        .entries
        .iter()
        .filter(|e| e.status == "connected")
        .count();
    if total == 0 && view.diagnostics.is_empty() {
        items.push(CheckItem {
            name: "MCP".into(),
            status: CheckStatus::Info,
            summary: "No MCP servers configured".into(),
            hint: None,
        });
        return;
    }
    let summary = if connected > 0 || failed > 0 || disabled > 0 {
        format!(
            "{total} configured · {connected} connected · {failed} failed · {disabled} disabled"
        )
    } else {
        format!("{total} configured")
    };
    let status = if failed > 0 || !view.diagnostics.is_empty() {
        CheckStatus::Warn
    } else {
        CheckStatus::Ok
    };
    let hint = if !view.diagnostics.is_empty() {
        Some(clean_error(view.diagnostics[0].as_str()))
    } else if failed > 0 {
        Some("Use `/mcp` to inspect, reconnect, or disable failing servers.".into())
    } else {
        None
    };
    items.push(CheckItem {
        name: "MCP".into(),
        status,
        summary,
        hint,
    });
}

fn check_lsp(
    cwd: &Path,
    config_dir: Option<&Path>,
    settings: Option<&Settings>,
    runtime: Option<&RuntimeContext>,
    items: &mut Vec<CheckItem>,
) {
    let result = if let Some(summary) = runtime.and_then(|rt| rt.lsp_summary.clone()) {
        summary
    } else {
        let lsp_settings = settings.map(|s| s.lsp).unwrap_or_default();
        if !lsp_settings.enabled {
            items.push(CheckItem {
                name: "LSP".into(),
                status: CheckStatus::Info,
                summary: "Disabled by settings (lsp.enabled = false)".into(),
                hint: None,
            });
            return;
        }
        let user_config = config_dir.map(|d| d.join("lsp.json"));
        pp_lsp::Registry::new(cwd.to_path_buf(), user_config, lsp_settings).discovery_summary()
    };
    match result {
        Ok(summary) if !summary.enabled => items.push(CheckItem {
            name: "LSP".into(),
            status: CheckStatus::Info,
            summary: "Disabled by settings (lsp.enabled = false)".into(),
            hint: None,
        }),
        Ok(summary) if summary.servers.is_empty() => items.push(CheckItem {
            name: "LSP".into(),
            status: CheckStatus::Info,
            summary: "No matching language servers discovered for this directory".into(),
            hint: None,
        }),
        Ok(summary) => {
            let names: Vec<&str> = summary.servers.iter().map(|s| s.name.as_str()).collect();
            let lazy = if summary.lazy { "lazy" } else { "eager" };
            items.push(CheckItem {
                name: "LSP".into(),
                status: CheckStatus::Ok,
                summary: format!("{} ({lazy})", names.join(", ")),
                hint: None,
            });
        }
        Err(err) => items.push(CheckItem {
            name: "LSP".into(),
            status: CheckStatus::Warn,
            summary: clean_error(err),
            hint: Some("Check ~/.pp/agent/lsp.json or <cwd>/.pp/lsp.json.".into()),
        }),
    }
}

fn check_skills(
    settings: Option<&Settings>,
    config_dir: Option<&Path>,
    cwd: &Path,
    runtime: Option<&RuntimeContext>,
    items: &mut Vec<CheckItem>,
) {
    if let Some(count) = runtime.and_then(|rt| rt.skill_count) {
        let diag_count = runtime.map_or(0, |rt| rt.skill_diagnostics.len());
        let (status, hint) = if diag_count > 0 {
            (
                CheckStatus::Warn,
                Some(clean_error(&runtime.unwrap().skill_diagnostics[0])),
            )
        } else {
            (CheckStatus::Ok, None)
        };
        items.push(CheckItem {
            name: "Skills".into(),
            status,
            summary: if diag_count > 0 {
                format!("{count} loaded · {diag_count} diagnostic(s)")
            } else {
                format!("{count} loaded")
            },
            hint,
        });
        return;
    }
    let (Some(settings), Some(dir)) = (settings, config_dir) else {
        return;
    };
    let skills =
        pp_config::skills::Skills::from_settings_with_context(settings, dir, Some(cwd), None);
    let enabled = skills.entries.iter().filter(|s| s.enabled).count();
    let total = skills.entries.len();
    let diag_count = skills.diagnostics.len();
    items.push(CheckItem {
        name: "Skills".into(),
        status: if diag_count > 0 {
            CheckStatus::Warn
        } else if total == 0 {
            CheckStatus::Info
        } else {
            CheckStatus::Ok
        },
        summary: if diag_count > 0 {
            format!("{enabled}/{total} enabled · {diag_count} diagnostic(s)")
        } else {
            format!("{enabled}/{total} enabled")
        },
        hint: skills.diagnostics.first().map(clean_error),
    });
}

fn check_plugins(
    config_dir: Option<&Path>,
    runtime: Option<&RuntimeContext>,
    items: &mut Vec<CheckItem>,
) {
    if let Some(rt) = runtime
        && let (Some(total), Some(enabled)) = (rt.plugin_count, rt.plugin_enabled)
    {
        let diag_count = rt.plugin_diagnostics.len();
        items.push(CheckItem {
            name: "Plugins".into(),
            status: if diag_count > 0 {
                CheckStatus::Warn
            } else if total == 0 {
                CheckStatus::Info
            } else {
                CheckStatus::Ok
            },
            summary: if diag_count > 0 {
                format!("{enabled}/{total} enabled · {diag_count} diagnostic(s)")
            } else {
                format!("{enabled}/{total} enabled")
            },
            hint: rt.plugin_diagnostics.first().map(clean_error),
        });
        return;
    }
    let plugins_dir = config_dir
        .and_then(|dir| dir.parent())
        .map(|parent| parent.join("plugins"));
    if let Some(plugins_dir) = plugins_dir {
        if !fs::symlink_metadata(&plugins_dir).is_ok_and(|m| m.is_dir()) {
            items.push(CheckItem {
                name: "Plugins".into(),
                status: CheckStatus::Info,
                summary: "None installed".into(),
                hint: None,
            });
            return;
        }
        let reg = pp_config::plugins::PluginRegistry::from_dir(&plugins_dir);
        let entries = reg.entries();
        let total = entries.len();
        let enabled = entries.iter().filter(|p| p.enabled).count();
        let diag_count = reg.diagnostics().len();
        items.push(CheckItem {
            name: "Plugins".into(),
            status: if diag_count > 0 {
                CheckStatus::Warn
            } else if total == 0 {
                CheckStatus::Info
            } else {
                CheckStatus::Ok
            },
            summary: if diag_count > 0 {
                format!("{enabled}/{total} enabled · {diag_count} diagnostic(s)")
            } else {
                format!("{enabled}/{total} enabled")
            },
            hint: reg.diagnostics().first().map(clean_error),
        });
    }
}

fn check_hooks(
    config_dir: Option<&Path>,
    cwd: &Path,
    runtime: Option<&RuntimeContext>,
    items: &mut Vec<CheckItem>,
) {
    if let Some(rt) = runtime {
        if let Some(err) = &rt.hook_error {
            items.push(CheckItem {
                name: "Hooks".into(),
                status: CheckStatus::Warn,
                summary: clean_error(err),
                hint: Some("Check hooks.yml or use `/hooks` to inspect.".into()),
            });
            return;
        }
        if let (Some(total), Some(enabled)) = (rt.hook_count, rt.hook_enabled) {
            items.push(CheckItem {
                name: "Hooks".into(),
                status: if total == 0 {
                    CheckStatus::Info
                } else {
                    CheckStatus::Ok
                },
                summary: format!("{enabled}/{total} enabled"),
                hint: None,
            });
            return;
        }
    }
    let Some(dir) = config_dir else {
        return;
    };
    match config::load_hooks(dir, cwd) {
        Ok(hooks) => {
            let count: usize = config::HookEvent::ALL
                .into_iter()
                .flat_map(|event| hooks.groups(event).iter())
                .map(|group| group.hooks.len())
                .sum();
            items.push(CheckItem {
                name: "Hooks".into(),
                status: if count == 0 {
                    CheckStatus::Info
                } else {
                    CheckStatus::Ok
                },
                summary: if count == 0 {
                    "None configured".into()
                } else {
                    format!("{count} configured")
                },
                hint: None,
            });
        }
        Err(err) => items.push(CheckItem {
            name: "Hooks".into(),
            status: CheckStatus::Warn,
            summary: clean_error(format!("{err:#}")),
            hint: Some("Check ~/.pp/agent/hooks.yml and <cwd>/.pp/hooks.yml.".into()),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_empty_dir_reports_actionable_warnings_without_creating_files() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("agent");
        let report = collect(Input {
            cwd: dir.path(),
            config_dir: Some(&config_dir),
            runtime: None,
        });
        assert!(!config_dir.exists(), "doctor must stay read-only");
        assert!(!report.has_errors() || find_on_path("bash").is_none());
        let text = report.format_text(true);
        assert!(text.contains("pp doctor"), "{text}");
        assert!(text.contains("pp init-config"), "{text}");
        assert!(text.contains("/login"), "{text}");
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"sections\""), "{json}");
    }

    #[test]
    fn doctor_corrupt_settings_reports_error_without_leaking_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("agent");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("settings.yml"),
            "invalid: [unclosed secret-token-xyz",
        )
        .unwrap();
        let report = collect(Input {
            cwd: dir.path(),
            config_dir: Some(&config_dir),
            runtime: None,
        });
        assert!(report.has_errors());
        let text = report.format_text(false);
        assert!(!text.contains("secret-token-xyz"), "{text}");
    }
}
