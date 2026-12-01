//! Tree checklist layout of phases and tasks for the fixed TODO area.

use super::*;

// =============================================================================
// Full checklist layout of the fixed TODO area
// =============================================================================

/// Phase numbers use the Roman numerals of upstream ROMAN_PAIRS and serve display only.
fn phase_roman(mut number: usize) -> String {
    const PAIRS: [(usize, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut roman = String::new();
    for (value, symbol) in PAIRS {
        while number >= value {
            roman.push_str(symbol);
            number -= value;
        }
    }
    roman
}

/// Three-column checkbox where the status marker and the body share one color; completed items are checked but never struck through.
pub(in crate::tui) fn todo_task_styles(
    status: pp_core::todo::TodoStatus,
) -> (&'static str, Style, Style) {
    use pp_core::todo::TodoStatus;
    let (symbol, marker, text) = match status {
        TodoStatus::Pending => (
            "[ ]",
            palette::muted(),
            Style::default().fg(palette::muted()),
        ),
        TodoStatus::InProgress => (
            "[ ]",
            palette::todo_active(),
            Style::default()
                .fg(palette::todo_active())
                .add_modifier(Modifier::BOLD),
        ),
        TodoStatus::Completed => (
            match crate::tui::themes::current_icons() {
                pp_config::config::IconMode::Nerd => "[\u{f00c}]",
                pp_config::config::IconMode::Unicode => "[✓]",
                pp_config::config::IconMode::Ascii => "[+]",
            },
            palette::added(),
            Style::default().fg(palette::added()),
        ),
        TodoStatus::Abandoned => (
            "[ ]",
            palette::muted(),
            Style::default().fg(palette::muted()),
        ),
        TodoStatus::Blocked => (
            "[!]",
            palette::accent(),
            Style::default().fg(palette::accent()),
        ),
    };
    (symbol, Style::default().fg(marker), text)
}

/// Phase row: `I. Name (closed/total)`, colored by the phase status.
pub(in crate::tui) fn todo_phase_line(
    phase: &pp_core::todo::TodoPhase,
    index: usize,
) -> Line<'static> {
    use pp_core::todo::TodoStatus;
    let closed = phase
        .tasks
        .iter()
        .filter(|task| matches!(task.status, TodoStatus::Completed | TodoStatus::Abandoned))
        .count();
    let active = phase
        .tasks
        .iter()
        .any(|task| task.status == TodoStatus::InProgress);
    let color = if phase
        .tasks
        .iter()
        .all(|task| task.status == TodoStatus::Completed)
    {
        palette::added()
    } else if active {
        palette::todo_active()
    } else {
        palette::muted()
    };
    Line::from(vec![
        Span::styled(
            format!("{}. ", phase_roman(index + 1)),
            Style::default().fg(color),
        ),
        Span::styled(
            pp_core::text::display_text(&phase.name).into_owned(),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" ({closed}/{})", phase.tasks.len()),
            Style::default().fg(palette::muted()),
        ),
    ])
}

/// Tree branch of the phase row's first line: shared by the expanded checklist and folded window; narrow windows shorten the branch.
pub(in crate::tui) fn todo_phase_prefix(width: u16) -> &'static str {
    if width >= 5 { "├─ " } else { "├" }
}

/// Tree branch of the task row's first line: leaves columns for the body by available width, `last` marks the last visible task in the phase.
pub(in crate::tui) fn todo_task_prefix(width: u16, last: bool) -> &'static str {
    match (width, last) {
        (12.., true) => "│  └─ ",
        (12.., false) => "│  ├─ ",
        (10.., true) => "│ └ ",
        (10.., false) => "│ ├ ",
        (8.., true) => "└ ",
        (8.., false) => "├ ",
        _ => "",
    }
}

/// Indent of a wrapped continuation line, aligned with the first-line branch to the task body.
fn todo_task_continuation(width: u16, last: bool) -> &'static str {
    match (width, last) {
        (12.., true) => "│         ",
        (12.., false) => "│  │      ",
        (10.., true) => "│       ",
        (10.., false) => "│ │     ",
        (8.., true) => "      ",
        (8.., false) => "│     ",
        (6.., _) => "    ",
        _ => "",
    }
}

/// Wrap by body width first, then add the branch line by line; explicit newlines keep the connector as well.
fn todo_tree_rows(
    content: Line<'static>,
    width: u16,
    first: Line<'static>,
    continuation: &str,
) -> Vec<Line<'static>> {
    let body_width = width.saturating_sub(first.width() as u16).max(1);
    wrap_block(content, body_width, "")
        .into_iter()
        .enumerate()
        .map(|(index, row)| {
            let mut prefix = if index == 0 {
                first.clone()
            } else {
                Line::styled(continuation.to_owned(), Style::default().fg(palette::dim()))
            };
            prefix.spans.extend(row.spans);
            prefix
        })
        .collect()
}

/// Structured full checklist: phase headers `I. Name (closed/total)` and task rows colored by status.
/// All dynamic text is wrapped through display_text for safe display, and duplicate copy gets a phase+occurrence disambiguation hint.
pub(in crate::tui) struct TodoChecklist {
    pub(in crate::tui) rows: Vec<Line<'static>>,
    pub(in crate::tui) task_rows: Vec<usize>,
}

pub(in crate::tui) fn todo_checklist(
    phases: &[pp_core::todo::TodoPhase],
    width: u16,
) -> TodoChecklist {
    use pp_core::todo::TodoStatus;
    use std::collections::HashMap;

    let mut totals: HashMap<&str, usize> = HashMap::new();
    for phase in phases {
        for task in &phase.tasks {
            *totals.entry(task.content.as_str()).or_default() += 1;
        }
    }
    let mut occurrence: HashMap<&str, usize> = HashMap::new();

    let mut rows = Vec::new();
    let mut task_rows = Vec::new();
    for (index, phase) in phases.iter().enumerate() {
        rows.extend(todo_tree_rows(
            todo_phase_line(phase, index),
            width,
            Line::styled(
                todo_phase_prefix(width),
                Style::default().fg(palette::dim()),
            ),
            if width >= 5 { "│  " } else { "│" },
        ));
        for (task_index, task) in phase.tasks.iter().enumerate() {
            let (symbol, marker, style) = todo_task_styles(task.status);
            let tag = match &task.status {
                TodoStatus::Pending | TodoStatus::Completed => String::new(),
                TodoStatus::InProgress => " (in progress)".to_owned(),
                TodoStatus::Abandoned => " (dropped)".to_owned(),
                TodoStatus::Blocked => match &task.blocker {
                    Some(reason) => format!(" (blocked: {reason})"),
                    None => " (blocked)".to_owned(),
                },
            };
            let mut spans = vec![Span::styled(
                pp_core::text::display_text(&task.content).into_owned(),
                style,
            )];
            if !tag.is_empty() {
                spans.push(Span::styled(
                    pp_core::text::display_text(&tag).into_owned(),
                    style,
                ));
            }
            if totals[task.content.as_str()] > 1 {
                let ordinal = {
                    let slot = occurrence.entry(task.content.as_str()).or_default();
                    *slot += 1;
                    *slot
                };
                spans.push(Span::styled(
                    format!(
                        " · phase \"{}\" occurrence {ordinal}",
                        pp_core::text::display_text(&phase.name)
                    ),
                    Style::default().fg(palette::muted()),
                ));
            }
            let last = task_index + 1 == phase.tasks.len();
            // Shorten the branch on narrow windows, keeping at least two columns for the CJK body.
            let mut prefix = Line::styled(
                todo_task_prefix(width, last),
                Style::default().fg(palette::dim()),
            );
            if width >= 6 {
                prefix
                    .spans
                    .push(Span::styled(format!("{symbol} "), marker));
            }
            task_rows.push(rows.len());
            rows.extend(todo_tree_rows(
                Line::from(spans),
                width,
                prefix,
                todo_task_continuation(width, last),
            ));
        }
    }
    TodoChecklist { rows, task_rows }
}

/// Failures show the diagnosis only and never expand the old checklist carried with the result again.
pub(super) fn todo_body(view: &View<'_>, width: u16) -> Vec<Line<'static>> {
    if !view.failed {
        return Vec::new();
    }
    let result = view.result.unwrap_or(&Value::Null);
    let error = result["error"]
        .as_str()
        .or_else(|| {
            result["content"]
                .as_str()
                .and_then(|text| text.lines().next())
        })
        .unwrap_or(view.text);
    wrap(
        logical(error).into_iter().map(str::to_owned),
        width,
        Style::default().fg(palette::removed()),
    )
}
