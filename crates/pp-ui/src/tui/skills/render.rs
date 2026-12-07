use pp_config::{config::IconMode, skills::SkillSource};
use pp_core::{context::estimate_tokens_from_bytes, text::display_text};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Paragraph, Wrap},
};
use unicode_segmentation::UnicodeSegmentation;

use super::{Detail, Panel, skill_label};
use crate::{
    shortcuts::platform_text,
    tui::{
        roles::search_icon,
        settings::{Tab, render as settings_render},
        themes::{self, Palette},
    },
};

const SAVE_KEY: &str = platform_text("⌥S", "Ctrl+S");
const ALL_SKILLS_LABEL: &str = "All Skills";

impl Panel {
    pub(in crate::tui) fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.area = area;
        self.sidebar_area = Rect::default();
        self.list_area = Rect::default();
        self.search_area = Rect::default();

        let p = themes::palette();
        let icons = themes::current_icons();
        let inner = settings_render::draw_frame(frame, area, Tab::Skills, p);
        if inner.is_empty() {
            return;
        }
        let (body, footer) = if inner.height >= 3 {
            let sections =
                Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
            (sections[0], sections[1])
        } else {
            (inner, Rect::default())
        };

        if let Some(detail) = self.detail {
            self.draw_detail(frame, body, detail, p);
        } else {
            let (sidebar, content) = settings_render::split_body(frame, body, p);
            self.sidebar_area = sidebar;
            if sidebar.is_empty() {
                self.sidebar_focus = false;
            } else {
                self.draw_sidebar(frame, sidebar, p, icons);
            }
            if sidebar.is_empty() && content.height == 1 {
                let label = if self.sources_tab {
                    "Sources"
                } else {
                    ALL_SKILLS_LABEL
                };
                frame.render_widget(Line::styled(label, Style::default().fg(p.accent)), content);
            } else if self.loading {
                frame.render_widget(
                    Line::styled("Loading skills...", Style::default().fg(p.muted)),
                    content,
                );
            } else if self.sources_tab {
                self.draw_sources(frame, content, p, icons);
            } else {
                self.draw_skills(frame, content, p, icons);
            }
        }
        self.draw_footer(frame, footer, p);
    }

    fn draw_sidebar(&self, frame: &mut Frame, area: Rect, p: &Palette, icons: IconMode) {
        if area.is_empty() {
            return;
        }
        let sources_enabled = SkillSource::ALL
            .iter()
            .filter(|source| self.sources.contains(source))
            .count();
        let sources_count = format!("{sources_enabled}/{}", SkillSource::ALL.len());
        let skills_enabled = self.entries.iter().filter(|skill| skill.enabled).count();
        let skills_count = format!("{skills_enabled}/{}", self.entries.len());
        let items = [
            (
                !self.sources_tab,
                match icons {
                    IconMode::Nerd => "\u{f000e}",
                    IconMode::Unicode => "❖",
                    IconMode::Ascii => "A",
                },
                ALL_SKILLS_LABEL,
                skills_count,
            ),
            (
                self.sources_tab,
                match icons {
                    pp_config::config::IconMode::Nerd => "\u{f048d}",
                    pp_config::config::IconMode::Unicode => "◇",
                    pp_config::config::IconMode::Ascii => "S",
                },
                "Sources",
                sources_count,
            ),
        ];
        let mut lines = Vec::with_capacity(items.len());
        for (active, icon, name, count) in items {
            let label_style = if active {
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(p.activity)
            };
            let used = Line::from(format!("  {icon} {name}{count}")).width();
            let gap = usize::from(area.width.saturating_sub(1))
                .saturating_sub(used)
                .max(1);
            lines.push(Line::from(vec![
                Span::styled(
                    if active && self.sidebar_focus {
                        "❯ "
                    } else {
                        "  "
                    },
                    label_style,
                ),
                Span::styled(format!("{icon} "), label_style),
                Span::styled(name, label_style),
                Span::styled(
                    format!("{}{count}", " ".repeat(gap)),
                    Style::default().fg(p.muted),
                ),
            ]));
        }
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn draw_sources(&mut self, frame: &mut Frame, area: Rect, p: &Palette, icons: IconMode) {
        self.list_area = area;
        let selected = self.source_selection.selected().unwrap_or(0);
        let visible = usize::from(area.height);
        self.list_scroll = list_offset(self.list_scroll, selected, visible, SkillSource::ALL.len());
        for (row, (index, source)) in SkillSource::ALL
            .into_iter()
            .enumerate()
            .skip(self.list_scroll)
            .take(visible)
            .enumerate()
        {
            let enabled = self.sources.contains(&source);
            let glyph = match (icons, enabled) {
                (IconMode::Nerd, true) => "\u{f0765}",
                (IconMode::Nerd, false) => "\u{f0766}",
                (IconMode::Unicode, true) => "●",
                (IconMode::Ascii, true) => "*",
                (IconMode::Ascii, false) => "o",
                (IconMode::Unicode, false) => "○",
            };
            let mut spans = row_prefix(index == selected && !self.sidebar_focus, enabled, glyph, p);
            spans.push(Span::styled(
                format!("{:<8} ", source.name()),
                name_style(index == selected && !self.sidebar_focus, enabled, p),
            ));
            spans.push(Span::styled(
                source.roots().join(", "),
                Style::default().fg(p.muted),
            ));
            frame.render_widget(Line::from(spans), row_area(area, row));
        }
    }

    fn draw_skills(&mut self, frame: &mut Frame, mut area: Rect, p: &Palette, icons: IconMode) {
        if area.is_empty() {
            return;
        }
        let count = self.matches.len();
        let muted = Style::default().fg(p.muted);
        if area.height >= 3 {
            let total = self.entries.len();
            let count_label = if count == total {
                format!("{total} {}", if total == 1 { "skill" } else { "skills" })
            } else {
                format!("{count} of {total} skills")
            };
            frame.render_widget(Line::styled(count_label, muted), row_area(area, 0));
            area.y += 1;
            area.height -= 1;
        }

        if area.height >= 2 {
            self.search_area = row_area(area, 0);
            self.draw_search(frame, self.search_area, p);
            area.y += 1;
            area.height -= 1;
        }
        if area.height >= 5 {
            area.y += 1;
            area.height -= 1;
        }

        if count == 0 {
            let message = if self.entries.is_empty() {
                "No skills found. Enable Claude or Codex in Sources, or update skill_dirs and press r."
            } else {
                "No matching skills."
            };
            frame.render_widget(
                Paragraph::new(message)
                    .style(muted)
                    .wrap(Wrap { trim: false }),
                area,
            );
            return;
        }

        let overflow = count > usize::from(area.height) && area.height >= 2;
        let visible = usize::from(area.height) - usize::from(overflow);
        self.list_area = Rect {
            height: visible as u16,
            ..area
        };
        let selected = self.selection.selected().unwrap_or(0);
        self.list_scroll = list_offset(self.list_scroll, selected, visible, count);

        let longest_description = self
            .matches
            .iter()
            .map(|&index| self.entries[index].description.len())
            .max()
            .unwrap_or(0);
        let max_tokens = estimate_tokens_from_bytes(longest_description as u64);
        let metadata_width = Span::raw(format!("plugin · ~{max_tokens} tokens")).width();
        let width = usize::from(area.width);
        let show_metadata = width >= 4 + 12 + 2 + metadata_width;
        let available = width.saturating_sub(4);
        let name_width = if show_metadata {
            let longest = self
                .matches
                .iter()
                .map(|&index| Span::raw(skill_label(&self.entries[index])).width())
                .max()
                .unwrap_or(0);
            longest.min(available - metadata_width - 2)
        } else {
            available
        };

        for (row, &index) in self.matches[self.list_scroll..]
            .iter()
            .take(visible)
            .enumerate()
        {
            let skill = &self.entries[index];
            let active = self.list_scroll + row == selected && !self.sidebar_focus;
            let glyph = match (icons, skill.enabled) {
                (IconMode::Ascii, true) => "+",
                (IconMode::Ascii, false) => "o",
                (_, true) => "✓",
                (_, false) => "○",
            };
            let mut spans = row_prefix(active, skill.enabled, glyph, p);
            let name = shorten(&skill_label(skill), name_width);
            let padding = name_width.saturating_sub(Span::raw(name.as_str()).width()) + 2;
            spans.push(Span::styled(name, name_style(active, skill.enabled, p)));
            if show_metadata {
                let tokens = estimate_tokens_from_bytes(skill.description.len() as u64);
                let source = if skill.plugin_name.is_some() {
                    "plugin"
                } else {
                    "local"
                };
                spans.push(Span::styled(
                    format!("{}{source} · ~{tokens} tokens", " ".repeat(padding)),
                    muted,
                ));
            }
            frame.render_widget(Line::from(spans), row_area(area, row));
        }

        if overflow {
            let above = self.list_scroll;
            let below = count - (above + visible);
            let marker = match (above, below) {
                (0, below) => format!("  ↓ {below} more"),
                (above, 0) => format!("  ↑ {above} more"),
                (above, below) => format!("  ↑ {above} more · ↓ {below} more"),
            };
            frame.render_widget(Line::styled(marker, muted), row_area(area, visible));
        }
    }

    fn draw_search(&self, frame: &mut Frame, area: Rect, p: &Palette) {
        let muted = Style::default().fg(p.muted);
        let icon = Span::styled(format!("{} ", search_icon()), muted);
        let prefix_width = (icon.width() as u16).min(area.width);
        frame.render_widget(Line::from(icon), area);
        let field = Rect::new(area.x + prefix_width, area.y, area.width - prefix_width, 1);
        if field.is_empty() {
            return;
        }
        let mut spans = vec![Span::styled(
            self.query.as_str(),
            Style::default().fg(p.text),
        )];
        if self.searching {
            spans.push(Span::styled(
                " ",
                Style::default().add_modifier(Modifier::REVERSED),
            ));
        }
        if self.query.is_empty() {
            spans.push(Span::styled("Search skills…", muted));
        }
        let line = Line::from(spans);
        let skip = if self.query.is_empty() {
            0
        } else {
            line.width().saturating_sub(usize::from(field.width))
        };
        frame.render_widget(
            Paragraph::new(line).scroll((0, u16::try_from(skip).unwrap_or(u16::MAX))),
            field,
        );
    }

    fn draw_detail(&mut self, frame: &mut Frame, area: Rect, detail: Detail, p: &Palette) {
        let muted = Style::default().fg(p.muted);
        let title = Style::default().fg(p.accent).add_modifier(Modifier::BOLD);
        let mut lines = Vec::new();
        match detail {
            Detail::Skill => {
                let Some(skill) = self
                    .selected_skill()
                    .and_then(|index| self.entries.get(index))
                else {
                    return;
                };
                lines.push(Line::styled(skill_label(skill), title));
                let state = if skill.enabled { "Enabled" } else { "Disabled" };
                let source = match &skill.plugin_name {
                    Some(plugin) => format!("{state} · Plugin: {plugin}"),
                    None => format!("{state} · Local"),
                };
                lines.push(Line::styled(source, muted));
                lines.push(Line::styled(
                    format!("Source: {}", display_text(&skill.path.to_string_lossy())),
                    muted,
                ));
                lines.push(Line::default());
                lines.extend(
                    Text::styled(
                        display_text(&skill.description).into_owned(),
                        Style::default().fg(p.text),
                    )
                    .lines,
                );
            }
            Detail::Diagnostics => {
                lines.push(Line::styled("Skill scan warnings", title));
                lines.push(Line::default());
                for diagnostic in &self.diagnostics {
                    lines.extend(
                        Text::styled(
                            display_text(diagnostic).into_owned(),
                            Style::default().fg(p.removed),
                        )
                        .lines,
                    );
                }
            }
        }
        let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
        let max_scroll = paragraph
            .line_count(area.width)
            .saturating_sub(usize::from(area.height));
        self.detail_scroll = self
            .detail_scroll
            .min(u16::try_from(max_scroll).unwrap_or(u16::MAX));
        frame.render_widget(paragraph.scroll((self.detail_scroll, 0)), area);
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect, p: &Palette) {
        if area.is_empty() {
            return;
        }
        let line = if let Some(error) = &self.error {
            Line::styled(error.as_str(), Style::default().fg(p.removed))
        } else if self.saving {
            Line::styled("Saving skills...", Style::default().fg(p.accent))
        } else if self.busy {
            Line::styled("Loading skills...", Style::default().fg(p.accent))
        } else {
            let view = if self.sidebar_area.is_empty() {
                "`Tab` switch view"
            } else {
                "`Tab` switch focus"
            };
            let warnings = if self.detail.is_none() && !self.diagnostics.is_empty() {
                " · `d` scan warnings"
            } else {
                ""
            };
            let hints = if self.detail.is_some() {
                [
                    "`Esc` back · `↑↓` scroll · `PgUp/PgDn` page".into(),
                    "`Esc` back".into(),
                ]
            } else if self.sidebar_focus {
                [
                    format!("`Enter` focus list · `↑↓` view · `Esc` cancel{warnings}"),
                    format!("`Enter` focus list{warnings}"),
                ]
            } else if self.sources_tab {
                [
                    format!(
                        "`Enter` save · `Space` toggle · {view} · `r` rescan · `Esc` cancel{warnings}"
                    ),
                    format!("`Enter` save · {view}{warnings}"),
                ]
            } else if self.searching {
                [
                    "`Enter` details · `↑↓` move to list · `Esc` clear search".into(),
                    "`Enter` details · `Esc` clear".into(),
                ]
            } else {
                [
                    format!(
                        "`Enter` details · `{SAVE_KEY}` save · `/` search · `Space` toggle · {view} · `r` rescan{warnings}"
                    ),
                    format!("`Enter` details · `{SAVE_KEY}` save · `/` search{warnings}"),
                ]
            };
            let [full, compact] = hints;
            let full = crate::tui::key_hint::line(&full);
            let hint = if full.width() <= usize::from(area.width) {
                full
            } else {
                crate::tui::key_hint::line(&compact)
            };
            frame.render_widget(hint, area);
            return;
        };
        frame.render_widget(line, area);
    }
}

fn row_area(area: Rect, row: usize) -> Rect {
    Rect::new(area.x, area.y + row as u16, area.width, 1)
}

fn list_offset(previous: usize, selected: usize, visible: usize, count: usize) -> usize {
    previous
        .min(selected)
        .min(count.saturating_sub(visible))
        .max((selected + 1).saturating_sub(visible))
}

fn row_prefix(selected: bool, enabled: bool, glyph: &str, p: &Palette) -> Vec<Span<'static>> {
    vec![
        Span::styled(
            if selected { "❯ " } else { "  " },
            Style::default().fg(p.accent),
        ),
        Span::styled(
            format!("{glyph} "),
            Style::default().fg(if enabled { p.added } else { p.muted }),
        ),
    ]
}

fn name_style(selected: bool, enabled: bool, p: &Palette) -> Style {
    if selected {
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(if enabled { p.text } else { p.muted })
    }
}

fn shorten(name: &str, width: usize) -> String {
    if Span::raw(name).width() <= width {
        return name.to_owned();
    }
    let Some(limit) = width.checked_sub(1) else {
        return String::new();
    };
    let mut used = 0;
    let mut shortened = String::new();
    for grapheme in name.graphemes(true) {
        used += Span::raw(grapheme).width();
        if used > limit {
            break;
        }
        shortened.push_str(grapheme);
    }
    shortened.push('…');
    shortened
}
