//! Interactive `/plugins` manager panel for installed and local directory plugins.

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use pp_config::plugins::{LoadedPlugin, MarketplacePlugin, PluginOrigin, PluginRegistry};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};
use std::path::PathBuf;

pub(super) enum Action {
    None,
    Close,
    Toggle { name: String, enabled: bool },
    Install { target: String },
    Reload,
}

#[derive(Clone, Debug)]
enum Row {
    Loaded(Box<LoadedPlugin>),
    Available(MarketplacePlugin),
}

impl Row {
    fn name(&self) -> &str {
        match self {
            Self::Loaded(plugin) => &plugin.name,
            Self::Available(entry) => &entry.name,
        }
    }
}

pub(super) struct Panel {
    rows: Vec<Row>,
    marketplaces: Vec<(String, String)>,
    diagnostics: Vec<String>,
    plugins_dir: PathBuf,
    selected: usize,
    list_scroll: usize,
    list_area: Rect,
    area: Rect,
    pub(super) busy: bool,
    error: Option<String>,
}

impl Panel {
    pub(super) fn list(registry: &PluginRegistry) -> Self {
        let mut panel = Self {
            rows: Vec::new(),
            marketplaces: Vec::new(),
            diagnostics: Vec::new(),
            plugins_dir: PathBuf::new(),
            selected: 0,
            list_scroll: 0,
            list_area: Rect::default(),
            area: Rect::default(),
            busy: false,
            error: None,
        };
        panel.apply_snapshot(registry);
        panel
    }

    pub(super) fn apply_snapshot(&mut self, registry: &PluginRegistry) {
        let previous = self
            .rows
            .get(self.selected)
            .map(|row| row.name().to_owned());
        let mut rows: Vec<Row> = registry
            .entries()
            .iter()
            .cloned()
            .map(|plugin| Row::Loaded(Box::new(plugin)))
            .collect();
        rows.extend(
            registry
                .marketplace_plugins()
                .iter()
                .filter(|entry| !entry.installed)
                .cloned()
                .map(Row::Available),
        );
        self.rows = rows;
        self.marketplaces = registry
            .marketplaces()
            .iter()
            .map(|(name, record)| (name.clone(), record.source.clone()))
            .collect();
        self.diagnostics = registry.diagnostics().to_vec();
        self.plugins_dir = registry.plugins_dir().to_path_buf();
        self.selected = previous
            .and_then(|name| self.rows.iter().position(|row| row.name() == name))
            .unwrap_or_else(|| self.selected.min(self.rows.len().saturating_sub(1)));
        self.busy = false;
        self.error = None;
    }

    pub(super) fn set_error(&mut self, message: String) {
        self.busy = false;
        self.error = Some(pp_core::text::display_text(&message).into_owned());
    }

    pub(super) fn allows_input(&self) -> bool {
        false
    }

    pub(super) fn captures(&self, event: &Event) -> bool {
        if self.busy
            && let Event::Key(key) = event
            && key.code == KeyCode::Esc
            && key.modifiers.is_empty()
        {
            return false;
        }
        true
    }

    pub(super) fn handle(&mut self, event: &Event) -> Action {
        if self.busy {
            return Action::None;
        }
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                self.key(key)
            }
            Event::Mouse(mouse) if self.area.contains((mouse.column, mouse.row).into()) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => {
                        self.move_selection(-1);
                        Action::None
                    }
                    MouseEventKind::ScrollDown => {
                        self.move_selection(1);
                        Action::None
                    }
                    MouseEventKind::Down(MouseButton::Left)
                        if self.list_area.contains((mouse.column, mouse.row).into()) =>
                    {
                        let row = usize::from(mouse.row - self.list_area.y) + self.list_scroll;
                        if row < self.rows.len() {
                            self.selected = row;
                            if mouse.column == self.list_area.x + 2 {
                                return self.activate_selected();
                            }
                        }
                        Action::None
                    }
                    _ => Action::None,
                }
            }
            _ => Action::None,
        }
    }

    fn key(&mut self, key: &KeyEvent) -> Action {
        if !key.modifiers.is_empty() && key.modifiers != KeyModifiers::SHIFT {
            return Action::None;
        }
        match key.code {
            KeyCode::Esc => Action::Close,
            KeyCode::Up | KeyCode::Char('k') => {
                self.move_selection(-1);
                Action::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.move_selection(1);
                Action::None
            }
            KeyCode::Home => {
                self.selected = 0;
                Action::None
            }
            KeyCode::End => {
                self.selected = self.rows.len().saturating_sub(1);
                Action::None
            }
            KeyCode::Char('r') if key.kind == KeyEventKind::Press => Action::Reload,
            KeyCode::Char(' ') | KeyCode::Enter if key.kind == KeyEventKind::Press => {
                self.activate_selected()
            }
            _ => Action::None,
        }
    }

    fn move_selection(&mut self, delta: isize) {
        if self.rows.is_empty() {
            self.selected = 0;
            return;
        }
        if delta < 0 {
            self.selected = self.selected.saturating_sub(1);
        } else {
            self.selected = (self.selected + 1).min(self.rows.len().saturating_sub(1));
        }
    }

    fn activate_selected(&self) -> Action {
        let Some(row) = self.rows.get(self.selected) else {
            return Action::None;
        };
        match row {
            Row::Loaded(plugin) => Action::Toggle {
                name: plugin.name.clone(),
                enabled: !plugin.enabled,
            },
            Row::Available(entry) => Action::Install {
                target: format!("{}@{}", entry.name, entry.marketplace),
            },
        }
    }

    pub(super) fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.area = area;
        self.list_area = Rect::default();
        if area.width < 3 || area.height < 3 {
            return;
        }
        let p = super::themes::palette();
        let icons = super::themes::current_icons();
        frame.render_widget(Clear, area);
        frame.render_widget(
            Block::default().style(Style::default().bg(p.panel_bg).fg(p.text)),
            area,
        );
        let loaded_count = self
            .rows
            .iter()
            .filter(|row| matches!(row, Row::Loaded(_)))
            .count();
        let enabled_count = self
            .rows
            .iter()
            .filter(|row| matches!(row, Row::Loaded(plugin) if plugin.enabled))
            .count();
        let available_count = self.rows.len() - loaded_count;
        let title = if available_count > 0 {
            format!(" Plugins ({enabled_count}/{loaded_count} · {available_count} available) ")
        } else {
            format!(" Plugins ({enabled_count}/{loaded_count}) ")
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .title(Line::styled(
                title,
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
            ))
            .border_style(Style::default().fg(p.panel_border));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let (header_area, body_area, detail_area, footer_area) = if inner.height >= 9 {
            let detail_height = if inner.height >= 16 { 6 } else { 4 };
            let sections = Layout::vertical([
                Constraint::Length(1),
                Constraint::Min(2),
                Constraint::Length(1),
                Constraint::Length(detail_height),
                Constraint::Length(1),
            ])
            .split(inner);
            frame.render_widget(
                Line::styled(
                    "─".repeat(usize::from(sections[2].width)),
                    Style::default().fg(p.muted),
                ),
                sections[2],
            );
            (
                Some(sections[0]),
                sections[1],
                Some(sections[3]),
                Some(sections[4]),
            )
        } else if inner.height >= 4 {
            let sections =
                Layout::vertical([Constraint::Min(2), Constraint::Length(1)]).split(inner);
            (None, sections[0], None, Some(sections[1]))
        } else {
            (None, inner, None, None)
        };

        if let Some(header) = header_area {
            let dir_display = if self.plugins_dir.as_os_str().is_empty() {
                "~/.pp/plugins".to_owned()
            } else {
                pp_core::text::display_text(&self.plugins_dir.display().to_string()).into_owned()
            };
            frame.render_widget(
                Line::from(vec![
                    Span::styled(" Directory: ", Style::default().fg(p.muted)),
                    Span::styled(dir_display, Style::default().fg(p.text)),
                ]),
                header,
            );
        }

        self.list_area = body_area;
        self.draw_list(frame, body_area, p, icons);
        if let Some(detail) = detail_area {
            self.draw_detail(frame, detail, p);
        }
        if let Some(footer) = footer_area {
            self.draw_footer(frame, footer, p);
        }
    }

    fn draw_list(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        p: &super::themes::Palette,
        icons: pp_config::config::IconMode,
    ) {
        if area.is_empty() {
            return;
        }
        if self.rows.is_empty() {
            let dir_hint = if self.plugins_dir.as_os_str().is_empty() {
                "~/.pp/plugins".to_owned()
            } else {
                self.plugins_dir.display().to_string()
            };
            frame.render_widget(
                Paragraph::new(format!(
                    " No plugins found. Place plugin folders in {dir_hint} or run /plugins install <target>."
                ))
                .style(Style::default().fg(p.muted))
                .wrap(Wrap { trim: false }),
                area,
            );
            return;
        }
        let enabled_dot = match icons {
            pp_config::config::IconMode::Nerd => "\u{f0765}",
            pp_config::config::IconMode::Unicode => "●",
            pp_config::config::IconMode::Ascii => "*",
        };
        let disabled_dot = match icons {
            pp_config::config::IconMode::Nerd => "\u{f0766}",
            pp_config::config::IconMode::Unicode => "○",
            pp_config::config::IconMode::Ascii => "o",
        };
        let visible = usize::from(area.height).max(1);
        if self.selected < self.list_scroll {
            self.list_scroll = self.selected;
        } else if self.selected >= self.list_scroll + visible {
            self.list_scroll = self.selected + 1 - visible;
        }
        let name_width = self
            .rows
            .iter()
            .map(|row| row.name().chars().count())
            .max()
            .unwrap_or(12)
            .min(usize::from(area.width).saturating_sub(14).max(4));
        for (row_idx, (idx, item)) in self
            .rows
            .iter()
            .enumerate()
            .skip(self.list_scroll)
            .take(visible)
            .enumerate()
        {
            let selected = idx == self.selected;
            let prefix = if selected { "❯ " } else { "  " };
            let spans = match item {
                Row::Loaded(plugin) => {
                    let dot = if plugin.enabled {
                        enabled_dot
                    } else {
                        disabled_dot
                    };
                    let dot_color = if plugin.enabled { p.added } else { p.muted };
                    let name_style = if selected {
                        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
                    } else if plugin.enabled {
                        Style::default().fg(p.text)
                    } else {
                        Style::default().fg(p.muted)
                    };
                    let version = plugin.version.as_deref().unwrap_or("-");
                    let origin = match (&plugin.origin, &plugin.marketplace) {
                        (PluginOrigin::LocalDirectory, _) => "local".to_owned(),
                        (PluginOrigin::Installed, Some(mkt)) => format!("@{mkt}"),
                        (PluginOrigin::Installed, None) => "installed".to_owned(),
                    };
                    let summary = component_counts_summary(plugin);
                    let mut spans = vec![
                        Span::styled(
                            prefix,
                            Style::default().fg(if selected { p.accent } else { p.muted }),
                        ),
                        Span::styled(format!("{dot} "), Style::default().fg(dot_color)),
                        Span::styled(
                            format!(
                                "{:<width$} ",
                                pp_core::text::display_text(&plugin.name),
                                width = name_width
                            ),
                            name_style,
                        ),
                        Span::styled(
                            format!("({version} · {origin})"),
                            Style::default().fg(p.muted),
                        ),
                    ];
                    if !summary.is_empty() {
                        spans.push(Span::styled(
                            format!("  {summary}"),
                            Style::default().fg(if plugin.enabled { p.text } else { p.muted }),
                        ));
                    }
                    spans
                }
                Row::Available(entry) => {
                    let name_style = if selected {
                        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(p.text)
                    };
                    let version = entry.version.as_deref().unwrap_or("-");
                    vec![
                        Span::styled(
                            prefix,
                            Style::default().fg(if selected { p.accent } else { p.muted }),
                        ),
                        Span::styled(
                            "+ ",
                            Style::default().fg(if selected { p.accent } else { p.muted }),
                        ),
                        Span::styled(
                            format!(
                                "{:<width$} ",
                                pp_core::text::display_text(&entry.name),
                                width = name_width
                            ),
                            name_style,
                        ),
                        Span::styled(
                            format!("({version} · @{})", entry.marketplace),
                            Style::default().fg(p.muted),
                        ),
                        Span::styled("  available (not installed)", Style::default().fg(p.muted)),
                    ]
                }
            };
            frame.render_widget(
                Line::from(spans),
                Rect::new(area.x, area.y + row_idx as u16, area.width, 1),
            );
        }
    }

    fn draw_detail(&self, frame: &mut Frame, area: Rect, p: &super::themes::Palette) {
        if area.is_empty() {
            return;
        }
        let mut details = Vec::new();
        if let Some(row) = self.rows.get(self.selected) {
            match row {
                Row::Loaded(plugin) => {
                    let desc = plugin
                        .description
                        .as_deref()
                        .map(|d| pp_core::text::display_text(d).into_owned())
                        .filter(|d| !d.is_empty());
                    let path = pp_core::text::display_text(&plugin.root.display().to_string())
                        .into_owned();
                    if let Some(desc) = desc {
                        details.push(Line::styled(
                            format!(" {desc}"),
                            Style::default().fg(p.text),
                        ));
                    }
                    details.push(Line::styled(
                        format!(" Path: {path}"),
                        Style::default().fg(p.muted),
                    ));
                    let mut groups = Vec::new();
                    if !plugin.components.skills.is_empty() {
                        groups.push(format!("Skills: {}", plugin.components.skills.join(", ")));
                    }
                    if !plugin.components.commands.is_empty() {
                        groups.push(format!(
                            "Commands: {}",
                            plugin.components.commands.join(", ")
                        ));
                    }
                    if !plugin.components.mcp_servers.is_empty() {
                        groups.push(format!("MCP: {}", plugin.components.mcp_servers.join(", ")));
                    }
                    if !plugin.components.agents.is_empty() {
                        groups.push(format!("Agents: {}", plugin.components.agents.join(", ")));
                    }
                    if !plugin.components.hook_events.is_empty() {
                        groups.push(format!(
                            "Hooks: {} ({})",
                            plugin.components.hook_events.join(", "),
                            plugin.components.hook_count
                        ));
                    }
                    if groups.is_empty() {
                        details.push(Line::styled(
                            " Components: none",
                            Style::default().fg(p.muted),
                        ));
                    } else {
                        for line in groups {
                            details.push(Line::styled(
                                format!(" {}", pp_core::text::display_text(&line)),
                                Style::default().fg(p.text),
                            ));
                        }
                    }
                }
                Row::Available(entry) => {
                    let desc = entry
                        .description
                        .as_deref()
                        .map(|d| pp_core::text::display_text(d).into_owned())
                        .filter(|d| !d.is_empty());
                    if let Some(desc) = desc {
                        details.push(Line::styled(
                            format!(" {desc}"),
                            Style::default().fg(p.text),
                        ));
                    }
                    details.push(Line::styled(
                        format!(
                            " Status: Available in marketplace @{} (not installed)",
                            entry.marketplace
                        ),
                        Style::default().fg(p.muted),
                    ));
                    details.push(Line::styled(
                        format!(" Source: {}", pp_core::text::display_text(&entry.source)),
                        Style::default().fg(p.muted),
                    ));
                    details.push(Line::styled(
                        format!(
                            " Press Space or Enter to install {}@{}",
                            entry.name, entry.marketplace
                        ),
                        Style::default().fg(p.accent),
                    ));
                }
            }
        }
        if !self.marketplaces.is_empty() {
            let names: Vec<&str> = self.marketplaces.iter().map(|(n, _)| n.as_str()).collect();
            details.push(Line::styled(
                format!(" Marketplaces: {}", names.join(", ")),
                Style::default().fg(p.muted),
            ));
        }
        for diagnostic in &self.diagnostics {
            details.push(Line::styled(
                format!(" {diagnostic}"),
                Style::default().fg(p.removed),
            ));
        }
        frame.render_widget(Paragraph::new(details).wrap(Wrap { trim: false }), area);
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect, p: &super::themes::Palette) {
        if area.is_empty() {
            return;
        }
        let line = if let Some(error) = &self.error {
            Line::styled(format!(" {error}"), Style::default().fg(p.removed))
        } else if self.busy {
            Line::styled(" Applying plugin changes…", Style::default().fg(p.accent))
        } else if matches!(self.rows.get(self.selected), Some(Row::Available(_))) {
            Line::styled(
                " ↑↓ select · Space/Enter install · r reload · Esc close",
                Style::default().fg(p.muted),
            )
        } else {
            Line::styled(
                " ↑↓ select · Space/Enter toggle · r reload · Esc close",
                Style::default().fg(p.muted),
            )
        };
        frame.render_widget(line, area);
    }
}

fn component_counts_summary(plugin: &LoadedPlugin) -> String {
    let mut parts = Vec::new();
    if !plugin.components.skills.is_empty() {
        parts.push(format!("{} skill", plugin.components.skills.len()));
    }
    if !plugin.components.commands.is_empty() {
        parts.push(format!("{} cmd", plugin.components.commands.len()));
    }
    if !plugin.components.mcp_servers.is_empty() {
        parts.push(format!("{} mcp", plugin.components.mcp_servers.len()));
    }
    if !plugin.components.agents.is_empty() {
        parts.push(format!("{} agent", plugin.components.agents.len()));
    }
    if plugin.components.hook_count > 0 {
        parts.push(format!("{} hook", plugin.components.hook_count));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use std::fs;

    #[test]
    fn plugins_panel_navigates_toggles_and_renders_components() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join(".pp/plugins");
        let alpha = plugins_dir.join("alpha");
        let beta = plugins_dir.join("beta");
        fs::create_dir_all(alpha.join(".claude-plugin")).unwrap();
        fs::create_dir_all(alpha.join("skills/lint")).unwrap();
        fs::create_dir_all(alpha.join("commands")).unwrap();
        fs::write(
            alpha.join(".claude-plugin/plugin.json"),
            r#"{"name":"alpha","version":"1.0.0","description":"Alpha pack"}"#,
        )
        .unwrap();
        fs::write(
            alpha.join("skills/lint/SKILL.md"),
            "---\nname: lint\ndescription: Lint skill\n---\nBody\n",
        )
        .unwrap();
        fs::write(alpha.join("commands/check.md"), "Check $ARGUMENTS").unwrap();
        fs::write(
            alpha.join(".mcp.json"),
            r#"{"mcpServers":{"alpha-mcp":{"command":"echo"}}}"#,
        )
        .unwrap();

        fs::create_dir_all(beta.join(".claude-plugin")).unwrap();
        fs::write(
            beta.join(".claude-plugin/plugin.json"),
            r#"{"name":"beta","version":"0.2.0","description":"Beta pack"}"#,
        )
        .unwrap();

        let registry = PluginRegistry::from_dir(&plugins_dir);
        let mut panel = Panel::list(&registry);
        assert!(!panel.allows_input());

        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
        terminal
            .draw(|frame| panel.draw(frame, frame.area()))
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("Plugins (2/2)"), "{text}");
        assert!(text.contains("Skills: lint"), "{text}");
        assert!(text.contains("Commands: /check"), "{text}");
        assert!(text.contains("MCP: alpha-mcp"), "{text}");

        // Pressing Space toggles the selected plugin (`alpha` -> disabled).
        let press = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        assert!(matches!(
            panel.handle(&press(KeyCode::Char(' '))),
            Action::Toggle { ref name, enabled: false } if name == "alpha"
        ));
        // Move down to `beta` and toggle (`beta` -> disabled).
        assert!(matches!(panel.handle(&press(KeyCode::Down)), Action::None));
        assert!(matches!(
            panel.handle(&press(KeyCode::Enter)),
            Action::Toggle { ref name, enabled: false } if name == "beta"
        ));
        assert!(matches!(
            panel.handle(&press(KeyCode::Char('r'))),
            Action::Reload
        ));
        assert!(matches!(panel.handle(&press(KeyCode::Esc)), Action::Close));

        // Busy panel ignores edits while allowing Esc through for worker cancellation.
        panel.busy = true;
        assert!(!panel.captures(&press(KeyCode::Esc)));
        assert!(panel.captures(&press(KeyCode::Char(' '))));
        assert!(matches!(
            panel.handle(&press(KeyCode::Char(' '))),
            Action::None
        ));
    }

    #[test]
    fn plugins_panel_shows_and_installs_uninstalled_marketplace_plugins() {
        let dir = tempfile::tempdir().unwrap();
        let mkt_src = dir.path().join("mkt-src");
        let plug_src = mkt_src.join("plugin");
        fs::create_dir_all(mkt_src.join(".claude-plugin")).unwrap();
        fs::create_dir_all(plug_src.join(".claude-plugin")).unwrap();
        fs::write(
            mkt_src.join(".claude-plugin/marketplace.json"),
            r#"{"name":"design-mkt","plugins":[{"name":"impeccable","version":"4.13.1","description":"Design pack","source":"./plugin"}]}"#,
        )
        .unwrap();
        fs::write(
            plug_src.join(".claude-plugin/plugin.json"),
            r#"{"name":"impeccable","version":"4.13.1","description":"Design pack"}"#,
        )
        .unwrap();

        let token = pp_core::cancellation::CancellationToken::new();
        let mut registry = PluginRegistry::from_dir(&dir.path().join(".pp/plugins"));
        registry
            .marketplace_add(mkt_src.to_str().unwrap(), &token)
            .unwrap();

        let mut panel = Panel::list(&registry);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
        terminal
            .draw(|frame| panel.draw(frame, frame.area()))
            .unwrap();
        let before: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(before.contains("Plugins (0/0 · 1 available)"), "{before}");
        assert!(before.contains("impeccable"), "{before}");
        assert!(before.contains("available (not installed)"), "{before}");
        assert!(before.contains("Space/Enter install"), "{before}");

        let press = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        assert!(matches!(
            panel.handle(&press(KeyCode::Enter)),
            Action::Install { ref target } if target == "impeccable@design-mkt"
        ));

        // Once installed, the plugin appears once as a loaded entry and is no longer listed as available.
        registry.install("impeccable@design-mkt", &token).unwrap();
        panel.apply_snapshot(&registry);
        terminal
            .draw(|frame| panel.draw(frame, frame.area()))
            .unwrap();
        let after: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(after.contains("Plugins (1/1)"), "{after}");
        assert!(!after.contains("available (not installed)"), "{after}");
        assert!(matches!(
            panel.handle(&press(KeyCode::Char(' '))),
            Action::Toggle { ref name, enabled: false } if name == "impeccable"
        ));
    }
}
