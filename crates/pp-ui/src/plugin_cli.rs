//! Shared execution and formatting for `pp plugin` CLI subcommand and interactive `/plugin`.

use crate::commands::PluginCommand;
use anyhow::{Context, Result, bail};
use pp_config::plugins::{PluginInstallSummary, PluginRegistry, StagedInstall};
use pp_core::cancellation::CancellationToken;
use std::io::{self, BufRead, IsTerminal, Write};

pub struct ExecutionOutput {
    pub message: String,
    pub mutated: bool,
}

/// Formats a plugin install security summary for user confirmation.
pub fn format_install_summary(summary: &PluginInstallSummary) -> String {
    let mut lines = Vec::new();
    let version = summary.version.as_deref().unwrap_or("unversioned");
    lines.push(format!("Plugin: {} ({version})", summary.name));
    if let Some(desc) = &summary.description {
        lines.push(format!("Description: {desc}"));
    }
    lines.push(format!(
        "Components: {} skill(s), {} command(s), {} agent(s), {} hook(s), {} MCP server(s)",
        summary.skills_count,
        summary.commands_count,
        summary.agents_count,
        summary.hook_commands.len(),
        summary.mcp_servers.len(),
    ));
    for (event, cmd) in &summary.hook_commands {
        lines.push(format!("  hook [{event}]: {cmd}"));
    }
    for server in &summary.mcp_servers {
        lines.push(format!("  mcp server: {server}"));
    }
    lines.join("\n")
}

/// Formats the current plugin & marketplace registry status.
pub fn format_registry_list(registry: &PluginRegistry) -> String {
    let mut lines = Vec::new();
    lines.push("Installed plugins:".to_owned());
    if registry.entries().is_empty() {
        lines.push("  (none)".to_owned());
    } else {
        for plugin in registry.entries() {
            let status = if plugin.enabled {
                "enabled"
            } else {
                "disabled"
            };
            let version = plugin.version.as_deref().unwrap_or("-");
            let mkt = plugin
                .marketplace
                .as_deref()
                .map(|m| format!(" @{m}"))
                .unwrap_or_default();
            lines.push(format!(
                "  [{}] {} ({version}{mkt}) — {} skill(s), {} command(s), {} agent(s), {} hook(s), {} mcp",
                if plugin.enabled { "x" } else { " " },
                plugin.name,
                plugin.skill_dirs.len(),
                plugin.command_paths.len(),
                plugin.agent_paths.len(),
                plugin.hook_sources.len(),
                plugin.mcp_sources.len(),
            ));
            let _ = status;
        }
    }
    lines.push(String::new());
    lines.push("Registered marketplaces:".to_owned());
    if registry.marketplaces().is_empty() {
        lines.push("  (none)".to_owned());
    } else {
        for (name, record) in registry.marketplaces() {
            lines.push(format!("  {name} — {}", record.source));
        }
    }
    for diag in registry.diagnostics() {
        lines.push(format!("diagnostic: {diag}"));
    }
    lines.join("\n")
}

pub(crate) fn format_marketplace_plugins(
    registry: &PluginRegistry,
    target: Option<&str>,
) -> Result<String> {
    let mut lines = Vec::new();
    let names: Vec<String> = match target {
        Some(name) => vec![name.to_owned()],
        None => registry.marketplaces().keys().cloned().collect(),
    };
    if names.is_empty() {
        return Ok(
            "No marketplaces registered; use `pp plugin marketplace add <repo-or-path>`.".into(),
        );
    }
    for name in names {
        let manifest = registry.list_marketplace_plugins(&name)?;
        lines.push(format!("Marketplace: {}", manifest.name));
        if let Some(desc) = &manifest.description {
            lines.push(format!("  {desc}"));
        }
        for entry in &manifest.plugins {
            let ver = entry.version.as_deref().unwrap_or("-");
            let desc = entry.description.as_deref().unwrap_or("");
            lines.push(format!("  {}@{name} ({ver}) — {desc}", entry.name));
        }
    }
    Ok(lines.join("\n"))
}

pub(crate) fn execute_command(
    registry: &mut PluginRegistry,
    command: &PluginCommand,
    confirm_install: impl FnOnce(&StagedInstall) -> Result<bool>,
    token: &CancellationToken,
) -> Result<ExecutionOutput> {
    match command {
        PluginCommand::List => Ok(ExecutionOutput {
            message: format_registry_list(registry),
            mutated: false,
        }),
        PluginCommand::Reload => {
            registry.reload()?;
            Ok(ExecutionOutput {
                message: format!("Reloaded {} plugin(s).", registry.entries().len()),
                mutated: true,
            })
        }
        PluginCommand::Install { target, .. } => {
            let staged = registry.prepare_install(target, token)?;
            if !confirm_install(&staged)? {
                return Ok(ExecutionOutput {
                    message: "Plugin installation cancelled.".to_owned(),
                    mutated: false,
                });
            }
            let summary = format_install_summary(&staged.summary);
            let installed = registry.commit_install(staged, token)?;
            Ok(ExecutionOutput {
                message: format!(
                    "Installed and enabled plugin `{}`.\n{summary}",
                    installed.name
                ),
                mutated: true,
            })
        }
        PluginCommand::Uninstall(name) => {
            registry.uninstall(name, token)?;
            Ok(ExecutionOutput {
                message: format!("Uninstalled plugin `{name}`."),
                mutated: true,
            })
        }
        PluginCommand::Enable(name) => {
            registry.set_enabled(name, true, token)?;
            Ok(ExecutionOutput {
                message: format!("Enabled plugin `{name}`."),
                mutated: true,
            })
        }
        PluginCommand::Disable(name) => {
            registry.set_enabled(name, false, token)?;
            Ok(ExecutionOutput {
                message: format!("Disabled plugin `{name}`."),
                mutated: true,
            })
        }
        PluginCommand::Update(name) => {
            let updated = registry.update(name.as_deref(), token)?;
            let message = if updated.is_empty() {
                "No plugins installed to update.".to_owned()
            } else {
                format!("Updated plugin(s): {}", updated.join(", "))
            };
            Ok(ExecutionOutput {
                message,
                mutated: !updated.is_empty(),
            })
        }
        PluginCommand::MarketplaceAdd(spec) => {
            let name = registry.marketplace_add(spec, token)?;
            Ok(ExecutionOutput {
                message: format!("Added marketplace `{name}`."),
                mutated: false,
            })
        }
        PluginCommand::MarketplaceList(name) => Ok(ExecutionOutput {
            message: format_marketplace_plugins(registry, name.as_deref())?,
            mutated: false,
        }),
        PluginCommand::MarketplaceUpdate(name) => {
            let updated = registry.marketplace_update(name.as_deref(), token)?;
            let message = if updated.is_empty() {
                "No marketplaces registered to update.".to_owned()
            } else {
                format!("Updated marketplace(s): {}", updated.join(", "))
            };
            Ok(ExecutionOutput {
                message,
                mutated: false,
            })
        }
        PluginCommand::MarketplaceRemove(name) => {
            registry.marketplace_remove(name, token)?;
            Ok(ExecutionOutput {
                message: format!("Removed marketplace `{name}`."),
                mutated: false,
            })
        }
    }
}

/// CLI `pp plugin ...` entry point (usable without model configuration).
pub fn run_subcommand(global_dir: &std::path::Path, args: &[String]) -> Result<String> {
    let joined = args.join(" ");
    let command = PluginCommand::parse(&joined)?;
    let mut registry = PluginRegistry::from_dir(global_dir);
    let token = CancellationToken::new();
    let skip_confirm = matches!(command, PluginCommand::Install { yes: true, .. });
    let outcome = execute_command(
        &mut registry,
        &command,
        |staged| {
            if skip_confirm {
                return Ok(true);
            }
            let mut stderr = io::stderr().lock();
            writeln!(stderr, "{}", format_install_summary(&staged.summary))?;
            if !io::stdin().is_terminal() {
                bail!("non-interactive plugin install requires --yes");
            }
            write!(
                stderr,
                "Install and enable plugin `{}` (its hooks and MCP servers will run with your user permissions)? [y/N]: ",
                staged.summary.name
            )?;
            stderr.flush()?;
            let mut line = String::new();
            io::stdin()
                .lock()
                .read_line(&mut line)
                .context("reading confirmation")?;
            let answer = line.trim().to_ascii_lowercase();
            Ok(matches!(answer.as_str(), "y" | "yes"))
        },
        &token,
    )?;
    Ok(outcome.message)
}
