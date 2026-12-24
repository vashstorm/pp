//! Terminal rendering specific to LSP: tool cards, diagnostic groups and multi-file changes.
//!
//! This module only displays; the report itself is frozen into the tool result or the `LspDiagnostics` event,
//! and rendering never re-reads disk or queries the language server.

use crate::transcript::{block_line, diff_layout_styled, wrap_block};
use crate::transcript_style as palette;
use pp_core::events::FileDiff;
use pp_core::lsp_report::DiagnosticReport;
use pp_core::lsp_report::ReportDiagnostic;
use pp_core::lsp_report::ReportStatus;
use pp_core::lsp_report::ServerReport;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use serde_json::Value;

/// Maximum diagnostic body rows shown when collapsed (the summary row counts toward it).
pub const COLLAPSED_LINES: usize = 10;
const CONTENT_PREVIEW_LINES: usize = 4;

/// Multi-file changes accumulated by the LSP card; plain write/edit still keeps a single-file diff.
#[derive(Default)]
pub struct Block {
    pub content: Option<String>,
    pub changes: Vec<Change>,
}

pub struct Change {
    pub path: String,
    pub diff: FileDiff,
}

impl Block {
    /// Later notifications for the same path replace the earlier diff, while path order stays first-seen.
    pub fn record_change(&mut self, path: String, diff: FileDiff) {
        if let Some(existing) = self.changes.iter_mut().find(|change| change.path == path) {
            existing.diff = diff;
        } else {
            self.changes.push(Change { path, diff });
        }
    }

    pub fn set_content(&mut self, content: Option<String>) {
        if content.is_some() {
            self.content = content;
        }
    }
}

/// Title is always `LSP · <action> · <file/query>`; the last segment is omitted when the target is missing.
pub fn tool_title(arguments: &Value) -> String {
    let action = arguments["action"].as_str().unwrap_or("lsp");
    let target = arguments["file"]
        .as_str()
        .or_else(|| arguments["query"].as_str())
        .or_else(|| arguments["symbol"].as_str())
        .or_else(|| arguments["new_name"].as_str());
    let title = match target {
        Some(target) if !target.is_empty() => format!("LSP · {action} · {target}"),
        _ => format!("LSP · {action}"),
    };
    pp_core::text::display_text(&title).into_owned()
}

/// Title of the standalone card for a late report; it carries no tool name so it cannot look like a new call.
pub fn late_title() -> String {
    "LSP diagnostics (late)".into()
}

pub fn body(block: &Block, action: &str, width: u16, expanded: bool) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    if let Some(content) = &block.content
        && !content.trim().is_empty()
    {
        let mut content = if action == "symbols" {
            symbol_lines(content, width, expanded)
        } else {
            crate::markdown::parse(content).layout(width)
        };
        if action != "symbols" && !expanded && content.len() > CONTENT_PREVIEW_LINES {
            let hidden = content.len() - CONTENT_PREVIEW_LINES;
            content.truncate(CONTENT_PREVIEW_LINES);
            content.extend(wrap_block(
                block_line(
                    format!("… {hidden} more lines (Ctrl + O to expand)"),
                    Style::default().fg(palette::dim()),
                ),
                width,
                "",
            ));
        }
        rows.extend(content);
    }
    for change in &block.changes {
        rows.extend(change_lines(change, width, expanded));
    }
    rows
}

fn symbol_lines(content: &str, width: u16, expanded: bool) -> Vec<Line<'static>> {
    let mut lines = content.lines().peekable();
    // The file is already in the card title; the symbol body renders raw lines so Markdown does not merge newlines.
    if lines
        .peek()
        .is_some_and(|line| line.starts_with("Symbols in ") && line.ends_with(':'))
    {
        lines.next();
    }
    let lines: Vec<_> = lines.collect();
    let shown = if expanded {
        lines.len()
    } else {
        lines.len().min(CONTENT_PREVIEW_LINES)
    };
    let style = Style::default().fg(palette::text());
    let mut rows = Vec::new();
    let mut clipped = false;
    for line in &lines[..shown] {
        let safe = pp_core::text::display_text(line);
        let line = if expanded {
            safe.into_owned()
        } else {
            let preview = crate::tool_display::clip(&safe, usize::from(width), true);
            clipped |= preview != safe.as_ref();
            preview
        };
        rows.extend(wrap_block(block_line(line, style), width, ""));
    }
    let hint = if shown < lines.len() {
        Some(format!("… {} more · Ctrl + O", lines.len() - shown))
    } else if clipped {
        Some("Ctrl + O to expand".into())
    } else {
        None
    };
    if let Some(hint) = hint {
        rows.extend(wrap_block(
            block_line(hint, Style::default().fg(palette::dim())),
            width,
            "",
        ));
    }
    rows
}

fn path_spans(path: &str, color: Color) -> Vec<Span<'static>> {
    let path = pp_core::text::display_text(path).into_owned();
    match path.rsplit_once('/') {
        Some((directory, file)) => vec![
            Span::styled(
                format!("{directory}/"),
                Style::default().fg(palette::muted()),
            ),
            Span::styled(file.to_owned(), Style::default().fg(color)),
        ],
        None => vec![Span::styled(path, Style::default().fg(color))],
    }
}

fn change_label(change: &Change) -> (Option<&'static str>, Color) {
    match &change.diff {
        FileDiff::Text { deleted: true, .. } => (Some("Deleted · "), palette::removed()),
        FileDiff::Text { created: true, .. } => (Some("Created · "), palette::added()),
        FileDiff::Unavailable { .. } => (None, palette::muted()),
        _ => (None, palette::read_summary_path()),
    }
}

fn change_lines(change: &Change, width: u16, expanded: bool) -> Vec<Line<'static>> {
    let (prefix, color) = change_label(change);
    let mut spans = Vec::new();
    if let Some(prefix) = prefix {
        spans.push(Span::styled(
            prefix,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
    }
    spans.extend(path_spans(&change.path, color));
    let mut rows = wrap_block(Line::from(spans), width, "  ");
    rows.extend(diff_layout_styled(
        &change.diff,
        width,
        expanded,
        Some(&change.path),
    ));
    rows
}

fn status_label(status: &ReportStatus) -> &'static str {
    match status {
        ReportStatus::ReportedIssues => "issues",
        ReportStatus::ReportedClean => "clean",
        ReportStatus::Unreported => "unverified",
        ReportStatus::Failed => "failed",
        ReportStatus::Unsupported => "unsupported",
    }
}

fn status_color(status: &ReportStatus) -> Color {
    match status {
        ReportStatus::ReportedIssues => palette::error_border(),
        ReportStatus::ReportedClean => palette::added(),
        ReportStatus::Unreported => palette::accent(),
        ReportStatus::Failed => palette::removed(),
        ReportStatus::Unsupported => palette::muted(),
    }
}

fn severity_label(severity: u8) -> (&'static str, Color) {
    match severity {
        1 => ("[error]", palette::removed()),
        2 => ("[warning]", palette::accent()),
        3 => ("[info]", palette::link()),
        _ => ("[hint]", palette::muted()),
    }
}

fn summary(report: &DiagnosticReport) -> String {
    let mut counts: Vec<(&'static str, usize)> = Vec::new();
    for status in [
        ReportStatus::ReportedIssues,
        ReportStatus::ReportedClean,
        ReportStatus::Unreported,
        ReportStatus::Failed,
        ReportStatus::Unsupported,
    ] {
        let count = report
            .servers
            .iter()
            .filter(|server| server.status == status)
            .count();
        if count > 0 {
            let label = match status {
                ReportStatus::ReportedIssues => "issues",
                ReportStatus::ReportedClean => "clean",
                ReportStatus::Unreported => "unverified",
                ReportStatus::Failed => "failed",
                ReportStatus::Unsupported => "unsupported",
            };
            counts.push((label, count));
        }
    }
    let total = report.total();
    let mut parts = Vec::new();
    if total > 0 {
        parts.push(format!(
            "{total} {}",
            if total == 1 { "issue" } else { "issues" }
        ));
    }
    if counts.is_empty() && total == 0 {
        parts.push("no servers".into());
    } else if !counts.is_empty() {
        parts.push(
            counts
                .into_iter()
                .map(|(label, count)| format!("{label} ×{count}"))
                .collect::<Vec<_>>()
                .join(" · "),
        );
    }
    if report.deduplicated > 0 {
        parts.push(format!(
            "{} duplicate{} suppressed",
            report.deduplicated,
            if report.deduplicated == 1 { "" } else { "s" }
        ));
    }
    if report.omitted > 0 {
        parts.push(format!("{} omitted", report.omitted));
    }
    parts.join(" · ")
}

fn report_header(report: &DiagnosticReport, width: u16) -> Vec<Line<'static>> {
    let color = if report.has_issues() {
        palette::error_border()
    } else if report.omitted > 0 {
        palette::accent()
    } else if report.all_clean() {
        palette::added()
    } else {
        palette::accent()
    };
    let mut spans = vec![Span::styled("LSP ", Style::default().fg(palette::accent()))];
    spans.extend(path_spans(&report.path, palette::read_summary_path()));
    spans.push(Span::styled(
        format!(" · {}", summary(report)),
        Style::default().fg(color),
    ));
    wrap_block(Line::from(spans), width, "  ")
}

fn server_lines(server: &ServerReport, width: u16) -> Vec<Line<'static>> {
    let mut rows = wrap_block(
        Line::from(vec![
            Span::styled(
                format!("  {} · ", pp_core::text::display_text(&server.server)),
                Style::default().fg(palette::muted()),
            ),
            Span::styled(
                status_label(&server.status),
                Style::default()
                    .fg(status_color(&server.status))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" ({})", server.diagnostics.len()),
                Style::default().fg(palette::dim()),
            ),
        ]),
        width,
        "  ",
    );
    if let Some(note) = &server.note {
        rows.extend(wrap_block(
            block_line(
                format!("  {}", pp_core::text::display_text(note)),
                Style::default().fg(palette::dim()),
            ),
            width,
            "  ",
        ));
    }
    rows
}

fn diagnostic_line(diagnostic: &ReportDiagnostic, width: u16) -> Vec<Line<'static>> {
    let (severity, color) = severity_label(diagnostic.severity);
    let mut spans = vec![
        Span::styled(format!("  {severity} "), Style::default().fg(color)),
        Span::styled(
            if diagnostic.line_only {
                format!("{}", diagnostic.line)
            } else {
                format!("{}:{}", diagnostic.line, diagnostic.column)
            },
            Style::default().fg(palette::dim()),
        ),
        Span::styled(" ", Style::default()),
        Span::styled(
            pp_core::text::display_text(&diagnostic.message).into_owned(),
            Style::default().fg(palette::rg_text()),
        ),
    ];
    let mut detail = Vec::new();
    if let Some(source) = &diagnostic.source
        && !source.is_empty()
    {
        detail.push(pp_core::text::display_text(source).into_owned());
    }
    if let Some(code) = &diagnostic.code
        && !code.is_empty()
    {
        detail.push(pp_core::text::display_text(code).into_owned());
    }
    if !detail.is_empty() {
        spans.push(Span::styled(
            format!(" ({})", detail.join(" ")),
            Style::default().fg(palette::muted()),
        ));
    }
    wrap_block(Line::from(spans), width, "    ")
}

fn formatter_line(
    formatter: &pp_core::lsp_report::FormatterStatus,
    width: u16,
) -> Vec<Line<'static>> {
    let mut text = format!(
        "  format · {} · {}",
        status_label(&formatter.status),
        pp_core::text::display_text(&formatter.server)
    );
    if let Some(note) = &formatter.note {
        text.push_str(" · ");
        text.push_str(&pp_core::text::display_text(note));
    }
    wrap_block(
        block_line(text, Style::default().fg(palette::muted())),
        width,
        "  ",
    )
}

/// Render the report grouped by file/server; when collapsed keep the summary and the omitted count.
pub fn diagnostics_lines(
    reports: &[DiagnosticReport],
    width: u16,
    expanded: bool,
) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    for report in reports {
        rows.extend(report_header(report, width));
        let mut servers: Vec<_> = report.servers.iter().collect();
        if !expanded {
            servers.sort_by_key(|server| match server.status {
                ReportStatus::ReportedIssues => 0,
                ReportStatus::Failed => 1,
                ReportStatus::Unreported => 2,
                ReportStatus::Unsupported => 3,
                ReportStatus::ReportedClean => 4,
            });
        }
        for server in servers {
            if !expanded
                && server.status == ReportStatus::ReportedClean
                && server.diagnostics.is_empty()
                && server.note.is_none()
            {
                continue;
            }
            rows.extend(server_lines(server, width));
            for diagnostic in &server.diagnostics {
                rows.extend(diagnostic_line(diagnostic, width));
            }
        }
        if let Some(formatter) = &report.formatter {
            rows.extend(formatter_line(formatter, width));
        }
    }
    if rows.is_empty() {
        return rows;
    }
    if !expanded && rows.len() > COLLAPSED_LINES {
        let hidden = rows.len() - (COLLAPSED_LINES - 1);
        rows.truncate(COLLAPSED_LINES - 1);
        rows.extend(wrap_block(
            block_line(
                format!("… {hidden} more diagnostic lines (Ctrl + O to expand)"),
                Style::default().fg(palette::dim()),
            ),
            width,
            "",
        ));
    }
    rows
}

/// Structured report inside a tool result: an object for a single file, an array for globs. Used for inline display only,
/// while late delivery goes through events.
pub fn reports_from_result(result: &Value) -> Vec<DiagnosticReport> {
    let Some(value) = result.get("diagnostics") else {
        return Vec::new();
    };
    if value.is_array() {
        serde_json::from_value::<Vec<DiagnosticReport>>(value.clone()).unwrap_or_default()
    } else {
        serde_json::from_value::<DiagnosticReport>(value.clone())
            .ok()
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pp_core::lsp_report::FormatterStatus;
    use pp_core::lsp_report::ReportStatus;

    fn diagnostic(severity: u8, line: u32, message: &str) -> ReportDiagnostic {
        ReportDiagnostic {
            line,
            column: 3,
            end_line: line,
            end_column: 4,
            severity,
            message: message.into(),
            code: None,
            source: Some("test".into()),
            line_only: false,
        }
    }

    fn report() -> DiagnosticReport {
        DiagnosticReport {
            path: "src/demo.rs".into(),
            origin: "write".into(),
            owner: "root".into(),
            servers: vec![
                ServerReport {
                    server: "rust-analyzer".into(),
                    status: ReportStatus::ReportedIssues,
                    note: None,
                    diagnostics: vec![diagnostic(1, 4, "expected i32")],
                },
                ServerReport {
                    server: "biome".into(),
                    status: ReportStatus::ReportedClean,
                    note: None,
                    diagnostics: Vec::new(),
                },
            ],
            formatter: Some(FormatterStatus {
                server: "biome".into(),
                status: ReportStatus::ReportedClean,
                note: None,
            }),
            deduplicated: 1,
            omitted: 0,
            at_ms: 1,
        }
    }

    fn text(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(Line::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn lsp_terminal_report_groups_servers_and_uses_one_based_positions() {
        let text = text(&diagnostics_lines(&[report()], 120, true));
        assert!(text.contains("src/demo.rs"), "{text}");
        assert!(text.contains("rust-analyzer · issues"), "{text}");
        assert!(text.contains("[error] 4:3 expected i32"), "{text}");
        assert!(text.contains("biome · clean"), "{text}");
        assert!(text.contains("duplicate suppressed"), "{text}");
    }

    #[test]
    fn lsp_terminal_report_collapses_with_summary_and_expands() {
        let mut report = report();
        report.deduplicated = 0;
        report.servers[0].diagnostics = (1..=20)
            .map(|line| diagnostic(2, line, "warning"))
            .collect();
        let collapsed = text(&diagnostics_lines(&[report.clone()], 120, false));
        assert!(collapsed.lines().count() <= COLLAPSED_LINES, "{collapsed}");
        assert!(collapsed.contains("more diagnostic lines"), "{collapsed}");
        assert!(collapsed.contains("src/demo.rs"), "{collapsed}");
        let expanded = text(&diagnostics_lines(&[report], 120, true));
        assert!(expanded.lines().count() > COLLAPSED_LINES, "{expanded}");
        assert!(expanded.contains("20"), "{expanded}");
    }

    #[test]
    fn lsp_terminal_result_accepts_single_and_glob_reports() {
        let single = serde_json::json!({"diagnostics": report()});
        assert_eq!(reports_from_result(&single).len(), 1);
        let glob = serde_json::json!({"diagnostics": [report(), report()]});
        assert_eq!(reports_from_result(&glob).len(), 2);
        assert!(reports_from_result(&serde_json::json!({"content":"clean"})).is_empty());
    }

    #[test]
    fn lsp_terminal_reports_omitted_messages_without_claiming_clean() {
        let mut report = report();
        report.servers[0].diagnostics.clear();
        report.servers[0].status = ReportStatus::ReportedIssues;
        report.deduplicated = 0;
        // Automatic hooks keep only the first 50 structured messages; the rest are counted as omitted.
        report.omitted = 25;
        let text = text(&diagnostics_lines(&[report], 120, true));
        assert!(text.contains("25 issues"), "{text}");
        assert!(text.contains("25 omitted"), "{text}");
        assert!(!text.contains("no servers"), "{text}");
    }

    #[test]
    fn lsp_terminal_changes_accumulate_by_path_and_show_deletion() {
        let mut block = Block::default();
        block.record_change(
            "old/name.rs".into(),
            FileDiff::Text {
                created: false,
                deleted: true,
                added: 0,
                removed: 2,
                hunks: Vec::new(),
            },
        );
        block.record_change(
            "new/name.rs".into(),
            FileDiff::Text {
                created: true,
                deleted: false,
                added: 2,
                removed: 0,
                hunks: Vec::new(),
            },
        );
        // Repeated notifications for the same path replace instead of appending a second card.
        block.record_change(
            "new/name.rs".into(),
            FileDiff::Text {
                created: true,
                deleted: false,
                added: 3,
                removed: 0,
                hunks: Vec::new(),
            },
        );
        assert_eq!(block.changes.len(), 2);
        let rendered = text(&body(&block, "rename", 120, true));
        assert!(rendered.contains("Deleted · old/name.rs"), "{rendered}");
        assert!(rendered.contains("Created · new/name.rs"), "{rendered}");
    }
}
