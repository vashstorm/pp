use pp_config::config::IconMode;
use pp_config::plugins::{LoadedPlugin, PluginOrigin, format_install_count};
use pp_core::text::display_text;
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};
use unicode_segmentation::UnicodeSegmentation;

use super::{
    Tab,
    state::{ConfirmKind, Modal, marketplace_plugin_key},
};
use crate::tui::{
    roles::search_icon,
    themes::{self, Palette},
};

fn truncate_display(text: &str, max_width: usize) -> String {
    let clean = display_text(text);
    if max_width == 0 {
        return String::new();
    }
    if Line::from(clean.as_ref()).width() <= max_width {
        return clean.into_owned();
    }
    if max_width == 1 {
        return "…".to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for grapheme in clean.graphemes(true) {
        let w = Span::raw(grapheme).width();
        if used + w > max_width - 1 {
            break;
        }
        out.push_str(grapheme);
        used += w;
    }
    out.push('…');
    out
}

fn pad_to_width(text: &str, target_width: usize) -> String {
    let current = Line::from(text).width();
    if current >= target_width {
        text.to_owned()
    } else {
        format!("{text}{}", " ".repeat(target_width - current))
    }
}

fn adjust_scroll(scroll: usize, selected: usize, visible: usize) -> usize {
    let vis = visible.max(1);
    if selected < scroll {
        selected
    } else if selected >= scroll + vis {
        selected + 1 - vis
    } else {
        scroll
    }
}

fn format_updated_age(updated_at_ms: u64) -> String {
    if updated_at_ms == 0 {
        return "never updated".to_owned();
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let secs = now_ms.saturating_sub(updated_at_ms) / 1000;
    if secs < 60 {
        "updated just now".to_owned()
    } else if secs < 3600 {
        format!("updated {}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("updated {}h ago", secs / 3600)
    } else {
        format!("updated {}d ago", secs / 86_400)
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
    if !plugin.components.lsp_servers.is_empty() {
        parts.push(format!("{} lsp", plugin.components.lsp_servers.len()));
    }
    parts.join(" · ")
}

impl super::Panel {
    pub(in crate::tui) fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.area = area;
        self.list_area = Rect::default();
        self.search_area = Rect::default();
        self.tab_slots.clear();
        self.filter_slots.clear();

        if area.width < 3 || area.height < 3 {
            return;
        }
        let p = themes::palette();
        let icons = themes::current_icons();
        frame.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .style(Style::default().bg(p.panel_bg).fg(p.text))
            .border_style(Style::default().fg(p.panel_border));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let (header_area, divider_area, body_area, footer_area) = if inner.height >= 5 {
            let sections = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(1),
                Constraint::Length(1),
            ])
            .split(inner);
            (
                Some(sections[0]),
                Some(sections[1]),
                sections[2],
                Some(sections[3]),
            )
        } else if inner.height >= 3 {
            let sections = Layout::vertical([
                Constraint::Length(1),
                Constraint::Min(1),
                Constraint::Length(1),
            ])
            .split(inner);
            (Some(sections[0]), None, sections[1], Some(sections[2]))
        } else {
            (None, None, inner, None)
        };

        if let Some(header) = header_area {
            self.draw_tab_bar(frame, header, p);
        }
        if let Some(divider) = divider_area {
            let rule = Line::from(vec![
                Span::raw("├"),
                Span::raw("─".repeat(usize::from(inner.width))),
                Span::raw("┤"),
            ])
            .style(Style::default().fg(p.panel_border));
            frame.render_widget(rule, Rect::new(area.x, divider.y, area.width, 1));
        }

        if self.modal.is_some() {
            self.draw_modal(frame, body_area, p);
        } else {
            match self.tab {
                Tab::Discover => self.draw_discover(frame, body_area, p),
                Tab::Installed => self.draw_installed(frame, body_area, p, icons),
                Tab::Marketplaces => self.draw_marketplaces(frame, body_area, p),
                Tab::Errors => self.draw_errors(frame, body_area, p),
            }
        }

        if let Some(footer) = footer_area {
            self.draw_footer(frame, footer, p);
        }
    }

    fn draw_tab_bar(&mut self, frame: &mut Frame, area: Rect, p: &Palette) {
        if area.is_empty() {
            return;
        }
        let err_count = self.diagnostics.len();
        let mut cursor = area.x + 1;
        let title = "Plugins";
        let title_w = Line::from(title).width() as u16;
        if cursor < area.right() {
            frame.render_widget(
                Line::styled(
                    truncate_display(title, usize::from(area.right().saturating_sub(cursor))),
                    Style::default().fg(p.text).add_modifier(Modifier::BOLD),
                ),
                Rect::new(cursor, area.y, title_w.min(area.right() - cursor), 1),
            );
            cursor = cursor.saturating_add(title_w + 2);
        }

        for tab in Tab::ALL {
            if cursor >= area.right() {
                break;
            }
            let active = tab == self.tab;
            let base_label = match tab {
                Tab::Errors if err_count > 0 => format!("Errors ({err_count})"),
                _ => tab.label().to_owned(),
            };
            let pill = if active {
                format!(" {base_label} ")
            } else {
                base_label
            };
            let w = (Line::from(pill.as_str()).width() as u16).min(area.right() - cursor);
            if w == 0 {
                break;
            }
            let style = if active {
                Style::default()
                    .bg(p.panel_selected_bg)
                    .fg(p.panel_selected_fg)
                    .add_modifier(Modifier::BOLD)
            } else if tab == Tab::Errors && err_count > 0 {
                Style::default().fg(p.removed)
            } else {
                Style::default().fg(p.activity)
            };
            let rect = Rect::new(cursor, area.y, w, 1);
            frame.render_widget(
                Line::styled(truncate_display(&pill, usize::from(w)), style),
                rect,
            );
            self.tab_slots.push((rect, tab));
            cursor = cursor.saturating_add(w + if active { 2 } else { 3 });
        }
    }

    fn draw_search_bar(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        p: &Palette,
        query: &str,
        placeholder: &str,
    ) {
        self.search_area = area;
        if area.is_empty() {
            return;
        }
        let icon = search_icon();
        let mut spans = vec![Span::styled(
            format!(" {icon} "),
            Style::default().fg(if self.searching { p.accent } else { p.muted }),
        )];
        if query.is_empty() && !self.searching {
            spans.push(Span::styled(placeholder, Style::default().fg(p.muted)));
        } else {
            let max_q = usize::from(area.width).saturating_sub(6);
            spans.push(Span::styled(
                truncate_display(query, max_q),
                Style::default().fg(p.text),
            ));
            if self.searching {
                spans.push(Span::styled("▌", Style::default().fg(p.accent)));
            }
        }
        frame.render_widget(Line::from(spans), area);
    }

    fn draw_discover(&mut self, frame: &mut Frame, mut area: Rect, p: &Palette) {
        if area.is_empty() {
            return;
        }
        if area.height >= 2 {
            let search_rect = Rect::new(area.x, area.y, area.width, 1);
            let q = self.discover_query.clone();
            self.draw_search_bar(frame, search_rect, p, &q, "Search plugins...");
            area.y += 1;
            area.height -= 1;
        }
        if area.height >= 2 && (!self.marketplaces.is_empty() || !self.selected_discover.is_empty())
        {
            let filter_rect = Rect::new(area.x, area.y, area.width, 1);
            self.draw_marketplace_filter_bar(frame, filter_rect, p);
            area.y += 1;
            area.height -= 1;
        }
        if area.height >= 4 {
            area.y += 1;
            area.height -= 1;
        }

        if self.discover_matches.is_empty() {
            let msg = if self.busy {
                " Syncing claude-plugins-official marketplace… (Esc to cancel)".to_owned()
            } else if self.marketplaces.is_empty() {
                " No marketplace plugins available. Press u to sync claude-plugins-official or open Marketplaces to add one.".to_owned()
            } else {
                " No matching plugins found.".to_owned()
            };
            frame.render_widget(
                Paragraph::new(msg)
                    .style(Style::default().fg(if self.busy { p.accent } else { p.muted }))
                    .wrap(Wrap { trim: false }),
                area,
            );
            return;
        }

        self.list_area = area;
        let visible_items = (usize::from(area.height) / 2).max(1);
        self.discover_scroll =
            adjust_scroll(self.discover_scroll, self.discover_selected, visible_items);

        let left_col = usize::from(area.width).saturating_sub(38).clamp(18, 42);
        for (slot_idx, (match_idx, &entry_idx)) in self
            .discover_matches
            .iter()
            .enumerate()
            .skip(self.discover_scroll)
            .take(visible_items)
            .enumerate()
        {
            let y = area.y + (slot_idx as u16) * 2;
            if y >= area.bottom() {
                break;
            }
            let entry = &self.marketplace_plugins[entry_idx];
            let selected = match_idx == self.discover_selected;
            let key = marketplace_plugin_key(entry);
            let checked = self.selected_discover.contains(&key);

            let prefix = if selected { "❯ " } else { "  " };
            let (badge, badge_color) = if entry.installed {
                ("[✓]", p.added)
            } else if entry.unsupported_reason.is_some() {
                ("[!]", p.removed)
            } else if checked {
                ("[x]", p.added)
            } else {
                ("[ ]", p.muted)
            };

            let display_title = entry.display_name.as_deref().unwrap_or(&entry.name);
            let name_style = if selected {
                Style::default().fg(p.link).add_modifier(Modifier::BOLD)
            } else if entry.unsupported_reason.is_some() {
                Style::default().fg(p.muted)
            } else {
                Style::default().fg(p.link)
            };

            let right_meta = if let Some(reason) = &entry.unsupported_reason {
                let _ = reason;
                format!("{} · unsupported source", entry.marketplace)
            } else if entry.installed {
                let state = if entry.enabled {
                    "installed"
                } else {
                    "installed · disabled"
                };
                format!("{} · {state}", entry.marketplace)
            } else if let Some(count) = entry.install_count {
                format!("{} · {}", entry.marketplace, format_install_count(count))
            } else if let Some(cat) = &entry.category {
                format!("{} · {cat}", entry.marketplace)
            } else if let Some(ver) = &entry.version {
                format!("{} · v{ver}", entry.marketplace)
            } else {
                entry.marketplace.clone()
            };

            let row1_width = usize::from(area.width);
            let name_budget = left_col.saturating_sub(6).max(8);
            let truncated_name = truncate_display(display_title, name_budget);
            let padded_name = if row1_width >= 60 {
                pad_to_width(&truncated_name, left_col.saturating_sub(6))
            } else {
                truncated_name
            };
            let prefix_w = 2 + 4 + Line::from(padded_name.as_str()).width() + 2;
            let meta_budget = row1_width.saturating_sub(prefix_w);
            let meta_text = truncate_display(&right_meta, meta_budget);

            let mut spans = vec![
                Span::styled(
                    prefix,
                    Style::default().fg(if selected { p.accent } else { p.muted }),
                ),
                Span::styled(format!("{badge} "), Style::default().fg(badge_color)),
                Span::styled(padded_name, name_style),
            ];
            if !meta_text.is_empty() {
                spans.push(Span::styled(
                    format!("  {meta_text}"),
                    Style::default().fg(p.muted),
                ));
            }
            frame.render_widget(Line::from(spans), Rect::new(area.x, y, area.width, 1));

            if y + 1 < area.bottom() {
                let desc = entry
                    .description
                    .as_deref()
                    .or(entry.unsupported_reason.as_deref())
                    .unwrap_or("");
                let desc_budget = row1_width.saturating_sub(6);
                let desc_text = truncate_display(desc, desc_budget);
                frame.render_widget(
                    Line::styled(
                        format!("      {desc_text}"),
                        Style::default().fg(if selected { p.text } else { p.muted }),
                    ),
                    Rect::new(area.x, y + 1, area.width, 1),
                );
            }
        }
    }

    fn draw_marketplace_filter_bar(&mut self, frame: &mut Frame, area: Rect, p: &Palette) {
        if area.is_empty() {
            return;
        }
        let mut cursor = area.x + 1;
        let all_count = self.discover_count_for_marketplace(None);
        let mut chips: Vec<(String, Option<String>)> = vec![(format!("All {all_count}"), None)];
        for mkt in &self.marketplaces {
            let count = self.discover_count_for_marketplace(Some(&mkt.name));
            chips.push((format!("{} {count}", mkt.name), Some(mkt.name.clone())));
        }

        for (idx, (label, filter_val)) in chips.into_iter().enumerate() {
            if idx > 0 {
                if cursor + 3 >= area.right() {
                    break;
                }
                frame.render_widget(
                    Line::styled(" · ", Style::default().fg(p.muted)),
                    Rect::new(cursor, area.y, 3, 1),
                );
                cursor += 3;
            }
            let avail = usize::from(area.right().saturating_sub(cursor));
            if avail == 0 {
                break;
            }
            let shown = truncate_display(&label, avail);
            let w = (Line::from(shown.as_str()).width() as u16).min(area.right() - cursor);
            let active = self.marketplace_filter == filter_val;
            let style = if active {
                Style::default().fg(p.text).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(p.muted)
            };
            let rect = Rect::new(cursor, area.y, w, 1);
            frame.render_widget(Line::styled(shown, style), rect);
            self.filter_slots.push((rect, filter_val));
            cursor += w;
        }

        let suffix = if !self.selected_discover.is_empty() {
            format!(
                "  ({} selected · press i to install)",
                self.selected_discover.len()
            )
        } else {
            "  (ctrl+s to filter by marketplace)".to_owned()
        };
        if cursor < area.right() {
            let avail = usize::from(area.right() - cursor);
            let shown = truncate_display(&suffix, avail);
            let style = if !self.selected_discover.is_empty() {
                Style::default().fg(p.added)
            } else {
                Style::default().fg(p.muted)
            };
            frame.render_widget(
                Line::styled(shown, style),
                Rect::new(cursor, area.y, area.right() - cursor, 1),
            );
        }
    }

    fn draw_installed(&mut self, frame: &mut Frame, mut area: Rect, p: &Palette, icons: IconMode) {
        if area.is_empty() {
            return;
        }
        if area.height >= 2 {
            let search_rect = Rect::new(area.x, area.y, area.width, 1);
            let q = self.installed_query.clone();
            self.draw_search_bar(frame, search_rect, p, &q, "Search installed plugins...");
            area.y += 1;
            area.height -= 1;
        }
        if area.height >= 2 {
            let enabled_count = self.loaded.iter().filter(|pl| pl.enabled).count();
            let dir_display = if self.plugins_dir.as_os_str().is_empty() {
                "~/.pp/plugins".to_owned()
            } else {
                display_text(&self.plugins_dir.display().to_string()).into_owned()
            };
            let summary = format!(
                " {enabled_count}/{} enabled · {dir_display}",
                self.loaded.len()
            );
            frame.render_widget(
                Line::styled(
                    truncate_display(&summary, usize::from(area.width)),
                    Style::default().fg(p.muted),
                ),
                Rect::new(area.x, area.y, area.width, 1),
            );
            area.y += 1;
            area.height -= 1;
        }
        if area.height >= 4 {
            area.y += 1;
            area.height -= 1;
        }

        if self.installed_matches.is_empty() {
            let msg = if self.loaded.is_empty() {
                " No plugins installed. Switch to Discover or run /plugins install <target>."
            } else {
                " No matching installed plugins."
            };
            frame.render_widget(
                Paragraph::new(msg)
                    .style(Style::default().fg(p.muted))
                    .wrap(Wrap { trim: false }),
                area,
            );
            return;
        }

        self.list_area = area;
        let visible_items = (usize::from(area.height) / 2).max(1);
        self.installed_scroll = adjust_scroll(
            self.installed_scroll,
            self.installed_selected,
            visible_items,
        );

        let enabled_dot = match icons {
            IconMode::Nerd => "\u{f0765}",
            IconMode::Unicode => "●",
            IconMode::Ascii => "*",
        };
        let disabled_dot = match icons {
            IconMode::Nerd => "\u{f0766}",
            IconMode::Unicode => "○",
            IconMode::Ascii => "o",
        };

        for (slot_idx, (match_idx, &plugin_idx)) in self
            .installed_matches
            .iter()
            .enumerate()
            .skip(self.installed_scroll)
            .take(visible_items)
            .enumerate()
        {
            let y = area.y + (slot_idx as u16) * 2;
            if y >= area.bottom() {
                break;
            }
            let plugin = &self.loaded[plugin_idx];
            let selected = match_idx == self.installed_selected;
            let prefix = if selected { "❯ " } else { "  " };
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
                    truncate_display(&plugin.name, usize::from(area.width).saturating_sub(12)),
                    name_style,
                ),
                Span::styled(
                    format!(" ({version} · {origin})"),
                    Style::default().fg(p.muted),
                ),
            ];
            if !summary.is_empty() {
                spans.push(Span::styled(
                    format!("  {summary}"),
                    Style::default().fg(if plugin.enabled { p.text } else { p.muted }),
                ));
            }
            frame.render_widget(Line::from(spans), Rect::new(area.x, y, area.width, 1));

            if y + 1 < area.bottom() {
                let desc = plugin
                    .description
                    .as_deref()
                    .filter(|d| !d.trim().is_empty())
                    .map(|d| display_text(d).into_owned())
                    .unwrap_or_else(|| {
                        display_text(&plugin.root.display().to_string()).into_owned()
                    });
                frame.render_widget(
                    Line::styled(
                        format!(
                            "    {}",
                            truncate_display(&desc, usize::from(area.width).saturating_sub(4))
                        ),
                        Style::default().fg(p.muted),
                    ),
                    Rect::new(area.x, y + 1, area.width, 1),
                );
            }
        }
    }

    fn draw_marketplaces(&mut self, frame: &mut Frame, area: Rect, p: &Palette) {
        if area.is_empty() {
            return;
        }
        self.list_area = area;
        let total_items = self.marketplaces.len() + 1;
        let visible_slots = usize::from(area.height).div_ceil(2).max(1);
        self.marketplaces_scroll = adjust_scroll(
            self.marketplaces_scroll,
            self.marketplaces_selected,
            visible_slots,
        );

        let mut y = area.y;
        for idx in self.marketplaces_scroll..total_items {
            if y >= area.bottom() {
                break;
            }
            let selected = idx == self.marketplaces_selected;
            let prefix = if selected { "❯ " } else { "  " };
            if idx == 0 {
                frame.render_widget(
                    Line::from(vec![
                        Span::styled(
                            prefix,
                            Style::default().fg(if selected { p.accent } else { p.muted }),
                        ),
                        Span::styled(
                            "+ Add marketplace",
                            Style::default()
                                .fg(if selected { p.accent } else { p.link })
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]),
                    Rect::new(area.x, y, area.width, 1),
                );
                y += 1;
                continue;
            }
            let mkt = &self.marketplaces[idx - 1];
            let auto = if mkt.auto_update {
                "auto-update: on"
            } else {
                "auto-update: off"
            };
            let mut spans = vec![
                Span::styled(
                    prefix,
                    Style::default().fg(if selected { p.accent } else { p.muted }),
                ),
                Span::styled(
                    mkt.name.as_str(),
                    Style::default()
                        .fg(if selected { p.accent } else { p.text })
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {} plugins · {auto}", mkt.plugin_count),
                    Style::default().fg(p.muted),
                ),
            ];
            if mkt.last_error.is_some() {
                spans.push(Span::styled(
                    " · sync error",
                    Style::default().fg(p.removed),
                ));
            }
            frame.render_widget(Line::from(spans), Rect::new(area.x, y, area.width, 1));
            y += 1;
            if y < area.bottom() {
                let age = format_updated_age(mkt.updated_at_ms);
                let owner_part = mkt
                    .owner
                    .as_deref()
                    .map(|o| format!(" · {o}"))
                    .unwrap_or_default();
                let line2 = format!("  {}{owner_part} · {age}", display_text(&mkt.source));
                frame.render_widget(
                    Line::styled(
                        truncate_display(&line2, usize::from(area.width)),
                        Style::default().fg(p.muted),
                    ),
                    Rect::new(area.x, y, area.width, 1),
                );
                y += 1;
            }
        }
    }

    fn draw_errors(&mut self, frame: &mut Frame, area: Rect, p: &Palette) {
        if area.is_empty() {
            return;
        }
        if self.diagnostics.is_empty() {
            frame.render_widget(
                Paragraph::new(" No plugin or marketplace errors.")
                    .style(Style::default().fg(p.muted)),
                area,
            );
            return;
        }
        let mut lines = Vec::with_capacity(self.diagnostics.len());
        for diag in &self.diagnostics {
            lines.push(Line::from(vec![
                Span::styled(
                    format!(" [{}] ", display_text(&diag.source)),
                    Style::default().fg(p.removed).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    display_text(&diag.message).into_owned(),
                    Style::default().fg(p.text),
                ),
            ]));
        }
        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .scroll((self.errors_scroll as u16, 0)),
            area,
        );
    }

    fn draw_modal(&self, frame: &mut Frame, area: Rect, p: &Palette) {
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
                lines.push(Line::styled(
                    " Press Enter / y to confirm, or Esc / n to cancel.",
                    Style::default().fg(p.muted),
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

    fn draw_footer(&self, frame: &mut Frame, area: Rect, p: &Palette) {
        if area.is_empty() {
            return;
        }
        let line = if let Some(error) = &self.error {
            Line::styled(
                truncate_display(&format!(" {error}"), usize::from(area.width)),
                Style::default().fg(p.removed),
            )
        } else if self.busy {
            Line::styled(
                " Applying plugin changes… (Esc to cancel)",
                Style::default().fg(p.accent),
            )
        } else {
            let hint = match &self.modal {
                Some(Modal::ConfirmInstall { .. }) => {
                    " Enter/y confirm install · ↑↓ scroll · Esc/n cancel"
                }
                Some(Modal::ConfirmAction { .. }) => " Enter/y confirm · Esc/n cancel",
                Some(Modal::AddMarketplace { .. }) => " Enter add marketplace · Esc cancel",
                Some(
                    Modal::DiscoverDetail { .. }
                    | Modal::InstalledDetail { .. }
                    | Modal::MarketplaceDetail { .. },
                ) => " ↑↓ select action · Enter activate · Esc back",
                None if self.searching => {
                    " Type to filter · Backspace delete · Enter/↓ navigate · Esc clear"
                }
                None => match self.tab {
                    Tab::Discover => {
                        " Space select · i install · Enter details · / search · Ctrl+S filter · u sync · Tab/←→ tab · Esc close"
                    }
                    Tab::Installed => {
                        " Space toggle · Enter details · u update · x uninstall · / search · r reload · Tab/←→ tab · Esc close"
                    }
                    Tab::Marketplaces => {
                        " a add · Enter details · u update · U update all · t auto-update · x remove · Tab/←→ tab · Esc close"
                    }
                    Tab::Errors => " ↑↓ scroll · r reload · Tab/←→ tab · Esc close",
                },
            };
            Line::styled(
                truncate_display(hint, usize::from(area.width)),
                Style::default().fg(p.muted),
            )
        };
        frame.render_widget(line, area);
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
