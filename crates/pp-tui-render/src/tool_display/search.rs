//! Title and result body layout of rg/glob/plan_search.

use super::*;
use crate::transcript::card::{self, CardSurface};

fn rg_mode<'a>(view: &'a View<'_>) -> &'a str {
    view.result
        .and_then(|r| r["details"]["outputMode"].as_str())
        .or_else(|| view.arguments["output_mode"].as_str())
        .unwrap_or("content")
}

fn rg_indent(width: u16) -> &'static str {
    if width >= 12 { "  " } else { "" }
}

pub fn rg_header(view: &View<'_>, width: u16) -> Vec<Line<'static>> {
    let text = card::surface_style(CardSurface::Rg, palette::rg_text());
    let meta = text.fg(palette::rg_meta());
    let pattern = view.arguments["pattern"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| {
            view.arguments["args"]
                .as_array()
                .map(|args| serde_json::to_string(args).expect("JSON values serialize"))
                .unwrap_or_default()
        });
    let [icon, title] =
        card::classic_title_spans("rg", "Grep  ", text.add_modifier(Modifier::BOLD));
    let mut header = Line::from(vec![icon, title, Span::styled(pattern, text)]);
    let indent = rg_indent(width);
    let mut used = header.width();
    let mut detail = |value: String, style: Style| {
        let span = Span::styled(value, style);
        if used + 3 + span.width() > usize::from(width) {
            header.spans.push(Span::raw(format!("\n{indent}")));
            used = indent.len();
        } else {
            header.spans.push(Span::styled(" · ", meta));
            used += 3;
        }
        used += span.width();
        header.spans.push(span);
    };
    let details = view.result.map(|result| &result["details"]);
    let output_mode = rg_mode(view);
    if output_mode != "content" {
        detail(output_mode.to_owned(), meta);
    }
    if view.failed {
        detail("failed".into(), text.fg(palette::removed()));
    } else if output_mode == "files_with_matches"
        && let Some(files) = details.and_then(|d| d["fileCount"].as_u64())
    {
        detail(
            format!("{files} {}", if files == 1 { "file" } else { "files" }),
            meta,
        );
    } else if let Some((matches, files)) = details.and_then(|d| {
        Some((
            if output_mode == "count" {
                d["totalMatchCount"].as_u64()?
            } else {
                d["matchCount"].as_u64()?
            },
            d["fileCount"].as_u64()?,
        ))
    }) {
        let partial =
            if output_mode == "count" && details.is_some_and(|d| d["countComplete"] == false) {
                " (partial)"
            } else {
                ""
            };
        detail(
            format!(
                "{matches} {}{partial} · {files} {}",
                if matches == 1 { "match" } else { "matches" },
                if files == 1 { "file" } else { "files" }
            ),
            meta,
        );
    } else if view.running {
        detail("running".into(), text.fg(palette::accent()));
    }

    let file = details
        .filter(|d| output_mode == "content" && d["fileCount"] == 1)
        .and_then(|d| d["fileMatches"][0]["path"].as_str());
    let scope = details
        .and_then(|d| d["scopePath"].as_str())
        .or_else(|| view.arguments["path"].as_str())
        .filter(|path| *path != ".");
    if !view.failed {
        let path_style = text.fg(palette::read_summary_path());
        if let Some(file) = file {
            header
                .spans
                .push(Span::styled(format!("\n{indent}{file}"), path_style));
        } else if let Some(scope) = scope {
            detail(scope.to_owned(), path_style);
        }
    }
    wrap_block(header, width, indent)
}

pub fn web_search_header(view: &View<'_>, width: u16) -> Vec<Line<'static>> {
    let style = card::surface_style(CardSurface::WebSearch, palette::rg_text());
    let meta = style.fg(palette::rg_meta());
    let query = view.arguments["query"].as_str().unwrap_or_default();
    let provider = view
        .result
        .and_then(|r| {
            r["provider_label"]
                .as_str()
                .or_else(|| r["provider"].as_str())
        })
        .or_else(|| view.arguments["provider"].as_str());
    let [icon, title] = card::classic_title_spans("web_search", "Web Search: ", style);
    let mut spans = vec![
        icon,
        title,
        Span::styled(pp_core::text::display_text(query).into_owned(), style),
    ];
    if let Some(provider) = provider {
        spans.push(Span::styled(format!(" · {provider}"), meta));
    }
    if view.failed {
        spans.push(Span::styled(" · failed", style.fg(palette::removed())));
    } else if view.running {
        spans.push(Span::styled(" · running", style.fg(palette::accent())));
    } else if let Some(count) = view
        .result
        .and_then(|r| r["details"]["source_count"].as_u64())
    {
        spans.push(Span::styled(
            format!(
                " · {count} {}",
                if count == 1 { "result" } else { "results" }
            ),
            meta,
        ));
    }
    wrap_block(Line::from(spans), width, "  ")
}

pub(super) fn web_search_body(view: &View<'_>, width: u16) -> Vec<Line<'static>> {
    let style = card::surface_style(
        CardSurface::WebSearch,
        if view.failed {
            palette::removed()
        } else {
            palette::rg_text()
        },
    );
    let meta = style.fg(palette::rg_meta());
    let rows = if view.context.full || view.failed {
        wrap(
            logical(view.text).into_iter().map(str::to_owned),
            width,
            style,
        )
    } else {
        head(
            view.text,
            if view.expanded {
                usize::MAX
            } else {
                FIND_ITEMS
            },
            false,
            true,
            width,
            style,
            MoreHint::Expand("lines"),
        )
    };
    if view.failed {
        return rows;
    }
    rows.into_iter()
        .map(|row| {
            let line = row.to_string();
            let trimmed = line.trim_start();
            if line.starts_with("Note:") {
                Line::styled(line, style.fg(palette::accent()))
            } else if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                Line::styled(line, style.fg(palette::read_summary_path()))
            } else if line.starts_with('[') && line.contains(']') {
                Line::styled(line, style.fg(palette::rg_title()))
            } else if line.starts_with('…') {
                Line::styled(line, meta)
            } else {
                Line::styled(line, style)
            }
        })
        .collect()
}

pub fn glob_header(view: &View<'_>, width: u16) -> Vec<Line<'static>> {
    let style = card::surface_style(CardSurface::from_search_tool(view.name), palette::rg_text());
    let (status, color) = if view.failed {
        (" · failed", palette::removed())
    } else if view.running {
        (" · running", palette::accent())
    } else {
        ("", palette::rg_meta())
    };
    let [icon, title] = card::classic_title_spans("glob", "Glob: ", style);
    let mut spans = vec![
        icon,
        title,
        Span::styled(
            match view.arguments["pattern"].as_str() {
                Some(pattern) => format!(
                    "{pattern} · {}",
                    view.arguments["path"].as_str().unwrap_or(".")
                ),
                None => view.arguments["path"].as_str().unwrap_or(".").to_owned(),
            },
            style,
        ),
    ];
    if !view.failed
        && !view.running
        && let Some(count) = view.result.and_then(|r| r["count"].as_u64())
    {
        spans.push(Span::styled(
            format!(" · {count} {}", if count == 1 { "file" } else { "files" }),
            style.fg(palette::rg_meta()),
        ));
    }
    spans.push(Span::styled(status, style.fg(color)));
    wrap_block(Line::from(spans), width, "  ")
}

fn search_row(line: &str, view: &View<'_>) -> Line<'static> {
    let style = card::surface_style(CardSurface::from_search_tool(view.name), palette::rg_text());
    let meta = style.fg(palette::rg_meta());
    if view.failed {
        return Line::styled(line.to_owned(), style.fg(palette::removed()));
    }
    if line.starts_with('…') || line.starts_with('[') || line.starts_with("No ") {
        return Line::styled(line.to_owned(), meta);
    }
    if view.name == "glob" {
        if line.starts_with("Warning:") {
            return Line::styled(line.to_owned(), style.fg(palette::accent()));
        }
        let split = line.trim_end_matches('/').rfind('/').map_or(0, |i| i + 1);
        return Line::from(vec![
            Span::styled(line[..split].to_owned(), meta),
            Span::styled(
                line[split..].to_owned(),
                style.fg(if line.ends_with('/') {
                    palette::rg_title()
                } else {
                    palette::read_summary_path()
                }),
            ),
        ])
        .style(style);
    }
    Line::styled(line.to_owned(), style)
}

fn search_rows(rows: Vec<Line<'static>>, view: &View<'_>) -> Vec<Line<'static>> {
    rows.into_iter()
        .map(|row| search_row(&row.to_string(), view))
        .collect()
}

pub(super) fn glob_body(view: &View<'_>, width: u16) -> Vec<Line<'static>> {
    let style = card::surface_style(CardSurface::from_search_tool(view.name), palette::rg_text());
    let mut depth = 0;
    let grouped = view.result.is_some_and(|r| r["content"].is_string()) && !view.failed;
    let lines = logical(view.text)
        .into_iter()
        .map(|line| {
            if grouped {
                let level = line.bytes().take_while(|b| *b == b'#').count();
                if level > 0 && line[level..].starts_with(' ') && line.ends_with('/') {
                    depth = level;
                    return format!(
                        "{}{}",
                        "  ".repeat(level.saturating_sub(1)),
                        &line[level + 1..]
                    );
                }
                return format!("{}{line}", "  ".repeat(depth));
            }
            line.to_owned()
        })
        .collect::<Vec<_>>();
    let mut rows = if view.context.full || view.failed {
        wrap(lines, width, style)
    } else {
        head(
            &lines.join("\n"),
            if view.expanded {
                usize::MAX
            } else {
                FIND_ITEMS
            },
            false,
            true,
            width,
            style,
            MoreHint::Expand("items"),
        )
    };
    append_notices(&mut rows, view.result, width, style);
    search_rows(rows, view)
}

enum GrepRow<'a> {
    Path(&'a str),
    Source {
        matched: bool,
        number: &'a str,
        code: &'a str,
    },
    Text(&'a str),
}

fn rg_rows<'a>(view: &'a View<'_>, mode: &str) -> (Vec<GrepRow<'a>>, usize) {
    let structured =
        !view.failed && mode == "content" && view.result.is_some_and(|r| r["content"].is_string());
    let details = view.result.map(|r| &r["details"]);
    let single = details.is_some_and(|d| d["fileCount"] == 1);
    let files = details.and_then(|d| d["fileMatches"].as_array());
    let mut file_index = 0;
    let mut digits = 0;
    let mut lines = Vec::new();
    for line in logical(view.text) {
        if !view.context.full && line.trim().is_empty() {
            continue;
        }
        if structured {
            // The path already shows in the title or file group; the hash anchor stays in the raw tool result.
            if single
                && files.is_some()
                && line.starts_with('[')
                && line.ends_with(']')
                && line.contains('#')
            {
                continue;
            }
            if let Some(files) = files
                && let Some(heading) = line.strip_prefix('#')
                && let Some((_, path)) = heading.trim_start_matches('#').split_once(' ')
            {
                if !path.ends_with('/') {
                    let path = files
                        .get(file_index)
                        .and_then(|file| file["path"].as_str())
                        .unwrap_or(path);
                    if !single {
                        lines.push(GrepRow::Path(path));
                    }
                    file_index += 1;
                }
                continue;
            }
            if let Some((prefix, code)) = line.split_once([':', '|'])
                && let Some(number) = prefix.strip_prefix(['*', ' '])
                && !number.is_empty()
                && number.bytes().all(|b| b.is_ascii_digit())
            {
                digits = digits.max(number.len());
                lines.push(GrepRow::Source {
                    matched: prefix.starts_with('*'),
                    number,
                    code,
                });
                continue;
            }
        }
        lines.push(GrepRow::Text(line));
    }

    (lines, digits)
}

pub(super) fn rg_body(view: &View<'_>, width: u16) -> Vec<Line<'static>> {
    let style = card::surface_style(CardSurface::Rg, palette::rg_text());
    let meta = style.fg(palette::rg_meta());
    let mode = rg_mode(view);
    let (mut lines, digits) = rg_rows(view, mode);
    let hidden = if !view.context.full && !view.expanded && lines.len() > RG_LINES {
        let hidden = lines.len() - (RG_LINES - 1);
        lines.truncate(RG_LINES - 1);
        hidden
    } else {
        0
    };
    let indent = rg_indent(width);
    let marker = if crate::theme::current_icons() == pp_config::config::IconMode::Ascii {
        ">"
    } else {
        "›"
    };
    let code_indent = " ".repeat(indent.len() + digits + 4);
    let mut rows = Vec::with_capacity(lines.len());
    for line in lines {
        let mut continuation = indent;
        let line = match line {
            GrepRow::Path(path) => Line::styled(
                format!("{indent}{path}"),
                style.fg(palette::read_summary_path()),
            ),
            GrepRow::Source {
                matched,
                number,
                code,
            } => {
                let mark = if matched { marker } else { " " };
                let gutter = format!("{indent}{mark} {number:>digits$}  ");
                if code_indent.len() * 2 <= usize::from(width) {
                    continuation = &code_indent;
                }
                let number_style = if matched {
                    style.fg(palette::rg_title()).add_modifier(Modifier::BOLD)
                } else {
                    meta
                };
                Line::from(vec![
                    Span::styled(gutter, number_style),
                    Span::styled(code.to_owned(), if matched { style } else { meta }),
                ])
            }
            GrepRow::Text(line) => {
                let tone = if view.failed {
                    style.fg(palette::removed())
                } else if line == "..." || line.starts_with(['…', '[']) || line.starts_with("No ")
                {
                    meta
                } else if mode == "files_with_matches" {
                    style.fg(palette::read_summary_path())
                } else {
                    style
                };
                Line::styled(format!("{indent}{line}"), tone)
            }
        };
        // Preview and expanded views clip to one physical row. History wraps with the code column.
        visit_wrapped_rows(line, width, continuation, |row| {
            rows.push(row);
            view.context.full
        });
    }
    if hidden > 0 {
        let message = format!("{indent}{}", hint(hidden, MoreHint::Expand("items")));
        rows.push(Line::styled(
            clip(&message, usize::from(width), false),
            meta,
        ));
    }
    rows
}

pub(super) fn plan_search(view: &View<'_>, width: u16, style: Style) -> Vec<Line<'static>> {
    let Some(matches) = view.result.and_then(|r| r["matches"].as_array()) else {
        return head(
            view.text,
            if view.expanded {
                SEARCH_EXPANDED_LINES
            } else {
                RG_LINES
            },
            true,
            true,
            width,
            style,
            if view.expanded {
                MoreHint::Plain("lines")
            } else {
                MoreHint::Expand("lines")
            },
        );
    };
    let mut lines = Vec::new();
    let mut previous = "";
    for item in matches {
        let path = item["path"].as_str().unwrap_or_default();
        if path != previous {
            lines.push(path.to_owned());
            previous = path;
        }
        lines.push(format!(
            "  {}│{}",
            item["line"],
            item["text"].as_str().unwrap_or_default()
        ));
    }
    let mut rows = head(
        &lines.join("\n"),
        if view.expanded {
            SEARCH_EXPANDED_LINES
        } else {
            RG_LINES
        },
        true,
        true,
        width,
        style,
        if view.expanded {
            MoreHint::Plain("lines")
        } else {
            MoreHint::Expand("lines")
        },
    );
    append_notices(&mut rows, view.result, width, style);
    rows
}
