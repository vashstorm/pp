use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use pp_config::config::{self, Settings};

use super::{CheckItem, CheckStatus, RuntimeContext, clean_error};

pub(super) fn check_config_dir(dir: &Path, items: &mut Vec<CheckItem>) {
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

pub(super) fn check_settings(dir: &Path, items: &mut Vec<CheckItem>) -> Option<Settings> {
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

pub(super) fn check_models(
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
        if !has_manual {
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

pub(super) fn check_agent_db(dir: &Path, items: &mut Vec<CheckItem>) {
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

pub(super) fn check_history_db(dir: &Path, items: &mut Vec<CheckItem>) {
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

pub(super) fn check_auth(config_dir: Option<&Path>, items: &mut Vec<CheckItem>) {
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

pub(super) fn check_sandbox(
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

pub(super) fn check_permissions(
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

pub(super) fn find_on_path(binary: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

pub(super) fn check_bash(items: &mut Vec<CheckItem>) {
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

pub(super) fn check_eval(cwd: &Path, settings: Option<&Settings>, items: &mut Vec<CheckItem>) {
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

pub(super) fn check_editor(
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
