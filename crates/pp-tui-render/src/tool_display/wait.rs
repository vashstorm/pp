//! The wait box only draws the task overview published by the worker; it never shows result bodies, queries tasks or reads logs.
use super::*;
use crate::transcript::card::classic_title_spans;

pub fn render_inner(
    view: View<'_>,
    width: u16,
    include_header: bool,
) -> (ratatui::style::Color, Vec<Line<'static>>) {
    let result = view.result;
    let jobs = result.and_then(|r| r["jobs"].as_array());
    let jobs = jobs.map(Vec::as_slice).unwrap_or_default();
    let pending = |j: &&Value| matches!(j["status"].as_str(), Some("queued" | "running"));
    let running = jobs.iter().filter(pending).count();
    let waiting_for_batch = view.running && running > 0;
    let failed = jobs.iter().filter(|j| j["status"] == "failed").count();
    let cancelled = jobs
        .iter()
        .filter(|j| {
            matches!(
                j["status"].as_str(),
                Some("cancelled" | "stopped" | "interrupted")
            )
        })
        .count();
    let settled = jobs.len() - running;
    let done = settled.saturating_sub(failed + cancelled);
    let color = if view.failed || failed > 0 {
        palette::removed()
    } else if view.running {
        palette::accent()
    } else {
        palette::added()
    };
    let style = Style::default().fg(palette::read_text());
    let border = Style::default().fg(color);
    let mut body = Vec::new();
    if include_header {
        let suffix = if result.is_some_and(|r| r["cancelled"] == true) {
            " · cancelled"
        } else if result.is_some_and(|r| r["interrupted"] == true) {
            " · interrupted by steering"
        } else if result.is_some_and(|r| r["timed_out"] == true) {
            " · timed out"
        } else if view.running {
            " · waiting"
        } else {
            " · snapshot"
        };
        let [icon, title] = classic_title_spans("wait", "Wait", Style::default().bold());
        let mut stats = Vec::new();
        for (count, label) in [
            (running, "running"),
            (done, "done"),
            (failed, "failed"),
            (cancelled, "cancelled"),
        ] {
            if count > 0 || stats.is_empty() && running + done + failed + cancelled == 0 {
                stats.push(format!("{count} {label}"));
            }
        }
        body.push(Line::from(vec![
            icon,
            title,
            Span::styled(format!(" · {}{suffix}", stats.join(" · ")), border.bold()),
        ]));
    }
    if !jobs.is_empty() {
        let cells = usize::from(width).saturating_sub(14).clamp(1, 24);
        let filled = cells * settled / jobs.len();
        let keepalive_pings = result
            .and_then(|r| r["keepalive_pings"].as_u64())
            .unwrap_or(0);
        let keepalive_suffix = if keepalive_pings > 0 {
            format!(" · keep-alive ×{keepalive_pings}")
        } else {
            String::new()
        };
        let (bar_fill, bar_empty) =
            if crate::theme::current_icons() == pp_config::config::IconMode::Ascii {
                ("#", ".")
            } else {
                ("█", "░")
            };
        body.push(Line::styled(
            format!(
                "[{}{}] {settled}/{} settled{keepalive_suffix}",
                bar_fill.repeat(filled),
                bar_empty.repeat(cells - filled),
                jobs.len()
            ),
            border,
        ));
    } else {
        body.push(Line::styled(
            if view.failed {
                result
                    .and_then(|r| r["error"].as_str())
                    .unwrap_or(view.text)
                    .to_owned()
            } else if view.running {
                "Preparing wait…".into()
            } else {
                "Nothing to wait for".into()
            },
            style,
        ));
    }
    let shown = if view.expanded || view.context.full {
        jobs.len()
    } else {
        jobs.len().min(8)
    };
    for job in jobs.iter().take(shown) {
        let duration_ms = job["duration_ms"].as_u64().unwrap_or(0);
        let status = job["status"].as_str().unwrap_or("unknown");
        let active = matches!(status, "queued" | "running");
        let icons = crate::theme::current_icons();
        let (icon, tone) = match status {
            "queued" | "running" if view.running => (
                palette::waiting_clock(u128::from(duration_ms)),
                palette::accent(),
            ),
            "queued" | "running" => (
                if icons == pp_config::config::IconMode::Ascii {
                    "o"
                } else {
                    "○"
                },
                palette::accent(),
            ),
            "failed" => (palette::fail_icon(icons), palette::removed()),
            "cancelled" | "stopped" | "interrupted" => (
                if icons == pp_config::config::IconMode::Ascii {
                    "x"
                } else {
                    "■"
                },
                palette::muted(),
            ),
            _ => (palette::done_icon(icons), palette::added()),
        };
        let seconds = duration_ms / 1000;
        let kind = job["type"].as_str().unwrap_or("job");
        let id = job["id"].as_str().unwrap_or("?");
        let injected = kind == "task" && !active && job["injected"] == true;
        // A waiting card shows the delivery state of succeeded subtasks early, while the terminal state still comes from the injection event.
        let awaiting_injection = kind == "task" && waiting_for_batch && job["delivered"] == false;
        let (status, delivery) = if status == "completed" && (injected || awaiting_injection) {
            ("injected", "")
        } else if injected {
            (status, " · injected")
        } else if job["delivered"] == true && !active {
            (status, " · delivered")
        } else {
            (status, "")
        };
        let summary = format!(
            "{icon} [{kind}] {id} · {status}{delivery} · {}m{:02}s",
            seconds / 60,
            seconds % 60
        );
        let label = job["label"].as_str().unwrap_or_default();
        if kind == "task" {
            let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
            let summary = if label.is_empty() {
                summary
            } else {
                format!("{summary} · {label}")
            };
            body.push(Line::styled(
                clip(&summary, usize::from(width), true),
                style.fg(tone),
            ));
        } else {
            body.push(Line::styled(summary, style.fg(tone)));
            body.push(Line::styled(format!("  {label}"), style));
        }
    }
    if shown < jobs.len() {
        body.push(Line::styled(
            format!("… {} more jobs (Ctrl + O to expand)", jobs.len() - shown),
            style.fg(palette::muted()),
        ));
    }
    (color, body)
}

pub fn render(view: View<'_>, width: u16) -> Vec<Line<'static>> {
    let framed = width >= 8;
    let inner = if framed { width - 4 } else { width };
    let (color, body) = render_inner(view, inner, true);
    let border = Style::default().fg(if color == palette::removed() {
        color
    } else {
        palette::classic_tool_theme("wait").border
    });
    let mut rows = Vec::new();
    if framed {
        rows.push(Line::styled(
            format!("╭{}╮", "─".repeat(usize::from(width) - 2)),
            border,
        ));
    }
    for line in body {
        for mut row in wrap_block(line, inner.max(1), "") {
            if framed {
                let padding = usize::from(inner).saturating_sub(row.width());
                row.spans.insert(0, Span::styled("│ ", border));
                row.spans
                    .push(Span::styled(format!("{} │", " ".repeat(padding)), border));
            }
            rows.push(row);
        }
    }
    if framed {
        rows.push(Line::styled(
            format!("╰{}╯", "─".repeat(usize::from(width) - 2)),
            border,
        ));
    }
    rows
}
