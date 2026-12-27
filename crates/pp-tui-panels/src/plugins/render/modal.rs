use pp_config::plugins::format_install_count;
use pp_core::text::display_text;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};

use super::super::state::{ConfirmKind, Modal, marketplace_plugin_key};
use super::format_updated_age;
use crate::themes::Palette;

impl super::super::Panel {
    pub(super) fn draw_modal(&self, frame: &mut Frame, area: Rect, p: &Palette) {
        let Some(modal) = &self.modal else {
            return;
        };
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut scroll: u16 = 0;

        match modal {
            Modal::AddMarketplace { input } => {
                lines.push(Line::styled(
                    " Add Marketplace",
                    Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                ));
                lines.push(Line::raw(""));
                lines.push(Line::styled(
                    " Enter a GitHub slug (owner/repo), git URL, marketplace.json URL, or local directory:",
                    Style::default().fg(p.muted),
                ));
                lines.push(Line::raw(""));
                lines.push(Line::from(vec![
                    Span::styled(" > ", Style::default().fg(p.accent)),
                    Span::styled(
                        display_text(input).into_owned(),
                        Style::default().fg(p.text),
                    ),
                    Span::styled("▌", Style::default().fg(p.accent)),
                ]));
                lines.push(Line::raw(""));
                lines.push(Line::styled(
                    " Example: anthropics/claude-plugins-official",
                    Style::default().fg(p.muted),
                ));
            }
            Modal::ConfirmAction { kind, target } => {
                let (title, prompt) = match kind {
                    ConfirmKind::UninstallPlugin => (
                        " Uninstall Plugin",
                        format!(" Uninstall plugin `{target}` and remove its installed files?"),
                    ),
                    ConfirmKind::RemoveMarketplace => (
                        " Remove Marketplace",
                        format!(" Remove marketplace `{target}` from registered marketplaces?"),
                    ),
                };
                lines.push(Line::styled(
                    title,
                    Style::default().fg(p.removed).add_modifier(Modifier::BOLD),
                ));
                lines.push(Line::raw(""));
                lines.push(Line::styled(prompt, Style::default().fg(p.text)));
                lines.push(Line::raw(""));
                lines.push(pp_tui_render::key_hint::line(
                    " Press `Enter` / `y` to confirm, or `Esc` / `n` to cancel.",
                ));
            }
            Modal::ConfirmInstall {
                items,
                failed,
                scroll: s,
                ..
            } => {
                scroll = *s;
                lines.push(Line::styled(
                    format!(" Confirm Plugin Installation ({} plugin(s))", items.len()),
                    Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                ));
                lines.push(Line::styled(
                    " Hooks and MCP servers run with your user permissions.",
                    Style::default().fg(p.muted),
                ));
                if !failed.is_empty() {
                    lines.push(Line::raw(""));
                    lines.push(Line::styled(
                        " Failed to prepare:",
                        Style::default().fg(p.removed).add_modifier(Modifier::BOLD),
                    ));
                    for (target, err) in failed {
                        lines.push(Line::styled(
                            format!("   - {}: {}", display_text(target), display_text(err)),
                            Style::default().fg(p.removed),
                        ));
                    }
                }
                for item in items {
                    let s = &item.summary;
                    let ver = s.version.as_deref().unwrap_or("unversioned");
                    let mkt = s
                        .marketplace
                        .as_deref()
                        .map(|m| format!(" · @{m}"))
                        .unwrap_or_default();
                    let alias = if s.marketplace.as_deref().map_or(item.target != s.name, |m| {
                        item.target != format!("{}@{m}", s.name)
                    }) {
                        format!(" ← {}", display_text(&item.target))
                    } else {
                        String::new()
                    };
                    lines.push(Line::raw(""));
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!(" {} ", display_text(&s.name)),
                            Style::default().fg(p.link).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("({ver}{mkt}{alias})"), Style::default().fg(p.muted)),
                    ]));
                    if let Some(desc) = &s.description {
                        lines.push(Line::styled(
                            format!("   {}", display_text(desc)),
                            Style::default().fg(p.text),
                        ));
                    }
                    lines.push(Line::styled(
                        format!(
                            "   Components: {} skill(s), {} cmd(s), {} agent(s), {} hook(s), {} MCP, {} LSP",
                            s.skills_count,
                            s.commands_count,
                            s.agents_count,
                            s.hook_commands.len(),
                            s.mcp_servers.len(),
                            s.lsp_servers.len(),
                        ),
                        Style::default().fg(p.activity),
                    ));
                    for (event, cmd) in &s.hook_commands {
                        lines.push(Line::styled(
                            format!("   hook [{event}]: {}", display_text(cmd)),
                            Style::default().fg(p.accent),
                        ));
                    }
                    for srv in &s.mcp_servers {
                        lines.push(Line::styled(
                            format!("   mcp server: {}", display_text(srv)),
                            Style::default().fg(p.accent),
                        ));
                    }
                    for lsp in &s.lsp_servers {
                        lines.push(Line::styled(
                            format!(
                                "   lsp declaration: {} (pp manages LSP via ~/.pp/agent/lsp.json)",
                                display_text(lsp)
                            ),
                            Style::default().fg(p.muted),
                        ));
                    }
                }
            }
            Modal::DiscoverDetail { target, action_idx } => {
                if let Some(entry) = self
                    .marketplace_plugins
                    .iter()
                    .find(|p| marketplace_plugin_key(p) == *target)
                {
                    let title = entry.display_name.as_deref().unwrap_or(&entry.name);
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!(" {}", display_text(title)),
                            Style::default().fg(p.link).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("  ({}@{})", entry.name, entry.marketplace),
                            Style::default().fg(p.muted),
                        ),
                    ]));
                    if let Some(desc) = &entry.description {
                        lines.push(Line::raw(""));
                        lines.push(Line::styled(
                            format!(" {}", display_text(desc)),
                            Style::default().fg(p.text),
                        ));
                    }
                    lines.push(Line::raw(""));
                    if let Some(ver) = &entry.version {
                        lines.push(Line::styled(
                            format!(" Version: {ver}"),
                            Style::default().fg(p.muted),
                        ));
                    }
                    if let Some(author) = &entry.author {
                        lines.push(Line::styled(
                            format!(" Author: {}", display_text(author)),
                            Style::default().fg(p.muted),
                        ));
                    }
                    if let Some(cat) = &entry.category {
                        lines.push(Line::styled(
                            format!(" Category: {}", display_text(cat)),
                            Style::default().fg(p.muted),
                        ));
                    }
                    if let Some(count) = entry.install_count {
                        lines.push(Line::styled(
                            format!(" Popularity: {}", format_install_count(count)),
                            Style::default().fg(p.muted),
                        ));
                    }
                    if let Some(hp) = &entry.homepage {
                        lines.push(Line::styled(
                            format!(" Homepage: {}", display_text(hp)),
                            Style::default().fg(p.muted),
                        ));
                    }
                    lines.push(Line::styled(
                        format!(" Source: {}", display_text(&entry.source)),
                        Style::default().fg(p.muted),
                    ));
                    if let Some(reason) = &entry.unsupported_reason {
                        lines.push(Line::styled(
                            format!(" Note: {reason}"),
                            Style::default().fg(p.removed),
                        ));
                    }
                    lines.push(Line::raw(""));
                    let buttons: Vec<&str> =
                        if !entry.installed && entry.unsupported_reason.is_none() {
                            vec!["Install plugin", "Back"]
                        } else {
                            vec!["Back"]
                        };
                    append_action_buttons(&mut lines, &buttons, *action_idx, p);
                }
            }
            Modal::InstalledDetail { name, action_idx } => {
                if let Some(plugin) = self.loaded.iter().find(|p| p.name == *name) {
                    let ver = plugin.version.as_deref().unwrap_or("-");
                    let status = if plugin.enabled {
                        "enabled"
                    } else {
                        "disabled"
                    };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!(" {}", display_text(&plugin.name)),
                            Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("  ({ver} · {status})"),
                            Style::default().fg(p.muted),
                        ),
                    ]));
                    if let Some(desc) = &plugin.description {
                        lines.push(Line::raw(""));
                        lines.push(Line::styled(
                            format!(" {}", display_text(desc)),
                            Style::default().fg(p.text),
                        ));
                    }
                    lines.push(Line::raw(""));
                    lines.push(Line::styled(
                        format!(
                            " Path: {}",
                            display_text(&plugin.root.display().to_string())
                        ),
                        Style::default().fg(p.muted),
                    ));
                    if !plugin.components.skills.is_empty() {
                        lines.push(Line::styled(
                            format!(" Skills: {}", plugin.components.skills.join(", ")),
                            Style::default().fg(p.text),
                        ));
                    }
                    if !plugin.components.commands.is_empty() {
                        lines.push(Line::styled(
                            format!(" Commands: {}", plugin.components.commands.join(", ")),
                            Style::default().fg(p.text),
                        ));
                    }
                    if !plugin.components.agents.is_empty() {
                        lines.push(Line::styled(
                            format!(" Agents: {}", plugin.components.agents.join(", ")),
                            Style::default().fg(p.text),
                        ));
                    }
                    if !plugin.components.mcp_servers.is_empty() {
                        lines.push(Line::styled(
                            format!(" MCP: {}", plugin.components.mcp_servers.join(", ")),
                            Style::default().fg(p.text),
                        ));
                    }
                    if !plugin.components.lsp_servers.is_empty() {
                        lines.push(Line::styled(
                            format!(
                                " LSP declarations: {} (managed via ~/.pp/agent/lsp.json)",
                                plugin.components.lsp_servers.join(", ")
                            ),
                            Style::default().fg(p.muted),
                        ));
                    }
                    if !plugin.components.hook_events.is_empty() {
                        lines.push(Line::styled(
                            format!(
                                " Hooks: {} ({})",
                                plugin.components.hook_events.join(", "),
                                plugin.components.hook_count
                            ),
                            Style::default().fg(p.text),
                        ));
                    }
                    lines.push(Line::raw(""));
                    let actions = self.installed_detail_actions(plugin);
                    append_action_buttons(&mut lines, &actions, *action_idx, p);
                }
            }
            Modal::MarketplaceDetail { name, action_idx } => {
                if let Some(mkt) = self.marketplaces.iter().find(|m| m.name == *name) {
                    lines.push(Line::styled(
                        format!(" {}", display_text(&mkt.name)),
                        Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                    ));
                    if let Some(desc) = &mkt.description {
                        lines.push(Line::raw(""));
                        lines.push(Line::styled(
                            format!(" {}", display_text(desc)),
                            Style::default().fg(p.text),
                        ));
                    }
                    lines.push(Line::raw(""));
                    lines.push(Line::styled(
                        format!(" Source: {}", display_text(&mkt.source)),
                        Style::default().fg(p.muted),
                    ));
                    if let Some(owner) = &mkt.owner {
                        lines.push(Line::styled(
                            format!(" Owner: {}", display_text(owner)),
                            Style::default().fg(p.muted),
                        ));
                    }
                    lines.push(Line::styled(
                        format!(
                            " Plugins: {} · Auto-update: {} · {}",
                            mkt.plugin_count,
                            if mkt.auto_update { "on" } else { "off" },
                            format_updated_age(mkt.updated_at_ms)
                        ),
                        Style::default().fg(p.muted),
                    ));
                    lines.push(Line::styled(
                        format!(" Cache: {}", display_text(&mkt.path.display().to_string())),
                        Style::default().fg(p.muted),
                    ));
                    if let Some(err) = &mkt.last_error {
                        lines.push(Line::styled(
                            format!(" Last sync error: {}", display_text(err)),
                            Style::default().fg(p.removed),
                        ));
                    }
                    lines.push(Line::raw(""));
                    let actions = self.marketplace_detail_actions(mkt);
                    append_action_buttons(&mut lines, &actions, *action_idx, p);
                }
            }
        }

        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .scroll((scroll, 0)),
            area,
        );
    }
}

fn append_action_buttons(
    lines: &mut Vec<Line<'static>>,
    actions: &[&str],
    selected: usize,
    p: &Palette,
) {
    for (idx, label) in actions.iter().enumerate() {
        let active = idx == selected;
        let prefix = if active { " ❯ " } else { "   " };
        let style = if active {
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.text)
        };
        lines.push(Line::styled(format!("{prefix}[ {label} ]"), style));
    }
}
