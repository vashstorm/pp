//! Shared execution and formatting for `pp plugins` CLI subcommand and interactive `/plugins`.

use crate::commands::PluginCommand;
use anyhow::{Context, Result, bail};
use pp_config::plugins::{
    LoadedPlugin, PluginInstallSummary, PluginOrigin, PluginRegistry, StagedInstall,
    format_install_count,
};
use pp_core::cancellation::CancellationToken;
use std::{
    io::{self, BufRead, IsTerminal},
    path::Path,
};

pub struct ExecutionOutput {
    pub message: String,
    pub mutated: bool,
}

/// Drops legacy per-skill and per-server disable overrides in `agent_dir` for components of a newly enabled plugin.
/// Plugin components can no longer be toggled on their own, so these records are stale and ignored anyway.
pub fn sync_enabled_plugin_resources(
    plugin: &LoadedPlugin,
    agent_dir: &Path,
    token: &CancellationToken,
) -> Result<()> {
    if !plugin.components.skills.is_empty() {
        pp_config::skills::clear_disabled_skills(
            &agent_dir.join("settings.yml"),
            &plugin.components.skills,
        )?;
    }
    if !plugin.components.mcp_servers.is_empty() {
        pp_mcp::clear_disabled_servers(
            &agent_dir.join("mcp.json"),
            &plugin.components.mcp_servers,
            token,
        )?;
    }
    Ok(())
}

/// Formats a plugin install security summary for user confirmation.
pub fn format_install_summary(summary: &PluginInstallSummary) -> String {
    let mut lines = Vec::new();
    let version = summary.version.as_deref().unwrap_or("unversioned");
    let origin = summary
        .marketplace
        .as_deref()
        .map(|mkt| format!(" · @{mkt}"))
        .unwrap_or_default();
    lines.push(format!("Plugin: {} ({version}{origin})", summary.name));
    if let Some(desc) = &summary.description {
        lines.push(format!("Description: {desc}"));
    }
    lines.push(format!(
        "Components: {} skill(s), {} command(s), {} agent(s), {} hook(s), {} MCP server(s), {} LSP declaration(s)",
        summary.skills_count,
        summary.commands_count,
        summary.agents_count,
        summary.hook_commands.len(),
        summary.mcp_servers.len(),
        summary.lsp_servers.len(),
    ));
    for (event, cmd) in &summary.hook_commands {
        lines.push(format!("  hook [{event}]: {cmd}"));
    }
    for server in &summary.mcp_servers {
        lines.push(format!("  mcp server: {server}"));
    }
    for lsp in &summary.lsp_servers {
        lines.push(format!("  lsp server (manifest declaration): {lsp}"));
    }
    if !summary.lsp_servers.is_empty() {
        lines.push("  note: pp manages active LSP servers via ~/.pp/agent/lsp.json".to_owned());
    }
    lines.join("\n")
}

/// Formats the current plugin & marketplace registry status.
pub fn format_registry_list(registry: &PluginRegistry) -> String {
    let mut lines = Vec::new();
    lines.push("Installed & local plugins:".to_owned());
    if registry.entries().is_empty() {
        lines.push("  (none)".to_owned());
    } else {
        for plugin in registry.entries() {
            let version = plugin.version.as_deref().unwrap_or("-");
            let source_tag = match (&plugin.origin, &plugin.marketplace) {
                (PluginOrigin::LocalDirectory, _) => " · local".to_owned(),
                (PluginOrigin::Installed, Some(mkt)) => format!(" · @{mkt}"),
                (PluginOrigin::Installed, None) => String::new(),
            };
            lines.push(format!(
                "  [{}] {} ({version}{source_tag}) — {} skill(s), {} command(s), {} agent(s), {} hook(s), {} mcp",
                if plugin.enabled { "x" } else { " " },
                plugin.name,
                plugin.components.skills.len(),
                plugin.components.commands.len(),
                plugin.components.agents.len(),
                plugin.components.hook_count,
                plugin.components.mcp_servers.len(),
            ));
            if !plugin.components.skills.is_empty() {
                lines.push(format!(
                    "      skills: {}",
                    plugin.components.skills.join(", ")
                ));
            }
            if !plugin.components.commands.is_empty() {
                lines.push(format!(
                    "      commands: {}",
                    plugin.components.commands.join(", ")
                ));
            }
            if !plugin.components.mcp_servers.is_empty() {
                lines.push(format!(
                    "      mcp: {}",
                    plugin.components.mcp_servers.join(", ")
                ));
            }
            if !plugin.components.agents.is_empty() {
                lines.push(format!(
                    "      agents: {}",
                    plugin.components.agents.join(", ")
                ));
            }
            if !plugin.components.hook_events.is_empty() {
                lines.push(format!(
                    "      hooks: {} ({})",
                    plugin.components.hook_events.join(", "),
                    plugin.components.hook_count
                ));
            }
        }
    }
    lines.push(String::new());
    lines.push("Registered marketplaces:".to_owned());
    if registry.marketplaces().is_empty() {
        lines.push("  (none)".to_owned());
    } else {
        let mkt_plugins = registry.marketplace_plugins();
        for (name, record) in registry.marketplaces() {
            let auto_tag = if record.auto_update {
                "auto-update: on"
            } else {
                "auto-update: off"
            };
            lines.push(format!("  {name} — {} ({auto_tag})", record.source));
            for entry in mkt_plugins.iter().filter(|p| p.marketplace == *name) {
                let ver = entry.version.as_deref().unwrap_or("-");
                let status = if entry.installed {
                    "installed"
                } else {
                    "not installed"
                };
                let count_tag = entry
                    .install_count
                    .map(|c| format!(" · {}", format_install_count(c)))
                    .unwrap_or_default();
                lines.push(format!(
                    "    {}@{name} ({ver}{count_tag}) [{status}]",
                    entry.name
                ));
            }
        }
    }
    for diag in registry.diagnostics() {
        lines.push(format!("diagnostic: {diag}"));
    }
    lines.join("\n")
}

pub fn format_marketplace_plugins(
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
            "No marketplaces registered; use `pp plugins marketplace add <repo-or-path>`.".into(),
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

pub fn execute_command(
    registry: &mut PluginRegistry,
    command: &PluginCommand,
    agent_dir: Option<&Path>,
    confirm_install: impl FnOnce(&StagedInstall) -> Result<bool>,
    token: &CancellationToken,
) -> Result<ExecutionOutput> {
    match command {
        PluginCommand::List | PluginCommand::OpenTab(_) => {
            let mutated = registry.reload_if_changed()?;
            Ok(ExecutionOutput {
                message: format_registry_list(registry),
                mutated,
            })
        }
        PluginCommand::Reload => {
            registry.reload()?;
            Ok(ExecutionOutput {
                message: format!("Reloaded {} plugin(s).", registry.entries().len()),
                mutated: true,
            })
        }
        PluginCommand::SyncOfficial { force } => {
            let synced = registry.sync_official_marketplace(*force, token)?;
            let message = if synced {
                "Synced official plugins marketplace.".to_owned()
            } else {
                "Official marketplace is already synced.".to_owned()
            };
            Ok(ExecutionOutput {
                message,
                mutated: false,
            })
        }
        PluginCommand::Install { target, .. } => {
            registry.reload()?;
            let staged = registry.prepare_install(target, token)?;
            if !confirm_install(&staged)? {
                return Ok(ExecutionOutput {
                    message: "Plugin installation cancelled.".to_owned(),
                    mutated: false,
                });
            }
            let summary = format_install_summary(&staged.summary);
            let installed = registry.commit_install(staged, token)?;
            if let Some(dir) = agent_dir {
                sync_enabled_plugin_resources(&installed, dir, token)?;
            }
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
            if let Some(dir) = agent_dir
                && let Some(plugin) = registry.plugin(name)
            {
                sync_enabled_plugin_resources(plugin, dir, token)?;
            }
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
        PluginCommand::MarketplaceList(name) => {
            registry.reload()?;
            Ok(ExecutionOutput {
                message: format_marketplace_plugins(registry, name.as_deref())?,
                mutated: false,
            })
        }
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
        PluginCommand::MarketplaceAutoUpdate { name, enabled } => {
            registry.marketplace_set_auto_update(name, *enabled, token)?;
            Ok(ExecutionOutput {
                message: format!(
                    "Set auto-update for `{name}` to {}.",
                    if *enabled { "on" } else { "off" }
                ),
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

pub(crate) fn confirm_install(
    summary: &PluginInstallSummary,
    non_interactive: bool,
    stderr: &mut impl io::Write,
    read_line: impl FnOnce() -> Result<Option<String>>,
) -> Result<bool> {
    writeln!(stderr, "{}", format_install_summary(summary))?;
    if non_interactive || !io::stdin().is_terminal() {
        bail!("non-interactive plugin install requires --yes");
    }
    write!(
        stderr,
        "Install and enable plugin `{}` (its hooks and MCP servers will run with your user permissions)? [y/N]: ",
        summary.name
    )?;
    stderr.flush()?;
    Ok(read_line()?
        .is_some_and(|answer| matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")))
}

/// CLI `pp plugins ...` entry point (usable without model configuration).
pub fn run_subcommand(plugins_dir: &Path, agent_dir: &Path, args: &[String]) -> Result<String> {
    let joined = args.join(" ");
    let command = PluginCommand::parse(&joined)?;
    let mut registry = PluginRegistry::from_dir(plugins_dir);
    let token = CancellationToken::new();
    let skip_confirm = matches!(command, PluginCommand::Install { yes: true, .. });
    let outcome = execute_command(
        &mut registry,
        &command,
        Some(agent_dir),
        |staged| {
            if skip_confirm {
                return Ok(true);
            }
            let mut stderr = io::stderr().lock();
            confirm_install(&staged.summary, false, &mut stderr, || {
                let mut line = String::new();
                io::stdin()
                    .lock()
                    .read_line(&mut line)
                    .context("reading confirmation")?;
                Ok(Some(line))
            })
        },
        &token,
    )?;
    Ok(outcome.message)
}
