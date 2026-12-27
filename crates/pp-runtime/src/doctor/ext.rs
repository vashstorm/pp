use std::{
    fs,
    path::{Path, PathBuf},
};

use pp_config::config::{self, Settings};

use super::{CheckItem, CheckStatus, RuntimeContext, clean_error};

pub(super) fn check_mcp(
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

pub(super) fn check_lsp(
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

pub(super) fn check_skills(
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

pub(super) fn check_plugins(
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

pub(super) fn check_hooks(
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
