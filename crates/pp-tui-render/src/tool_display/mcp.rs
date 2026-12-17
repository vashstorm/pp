//! MCP call and result presentation shared by direct and proxied tools.

use super::{
    MCP_EXPANDED_LINES, MCP_LINES, Value, View, clip, logical_lines, mcp_preview, palette,
};
use crate::transcript::wrap_block;
use pp_config::config::IconMode;
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

pub(crate) fn text_content(payload: &Value) -> Option<std::borrow::Cow<'_, str>> {
    let mut blocks = payload["content"]
        .as_array()?
        .iter()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .filter(|text| !text.is_empty());
    let mut text = std::borrow::Cow::Borrowed(blocks.next()?);
    for block in blocks {
        let joined = text.to_mut();
        joined.push_str("\n\n");
        joined.push_str(block);
    }
    Some(text)
}

fn dim() -> Style {
    Style::default().fg(palette::dim())
}

pub(super) fn body(view: View<'_>, width: u16) -> Vec<Line<'static>> {
    let args = if view.name == "mcp_call" {
        &view.arguments["arguments"]
    } else {
        view.arguments
    };

    let ascii = crate::theme::current_icons() == IconMode::Ascii;
    let mut rows = Vec::new();
    if let Some(fields) = args.as_object().filter(|fields| !fields.is_empty()) {
        if view.expanded {
            rows.push(section("Arguments", dim(), ascii));
            tree_rows(&mut rows, args, width, ascii);
            if !view.running || !view.text.is_empty() {
                rows.push(Line::default());
            }
        } else if view.running {
            let hook = if ascii { " \\- " } else { " └─ " };
            let width = usize::from(width);
            let key_style = Style::default().fg(palette::muted());
            let value_style = Style::default().fg(palette::text());
            let mut spans = vec![Span::styled(hook, dim())];
            let mut used = Span::raw(hook).width();
            for (index, (key, value)) in fields.iter().enumerate() {
                let mut part = vec![];
                if index > 0 {
                    part.push(Span::styled(", ", dim()));
                }
                let key = pp_core::text::display_text(key).replace(['\n', '\t'], " ");
                part.push(Span::styled(key, key_style));
                part.push(Span::styled("=", dim()));
                part.push(Span::styled(
                    match value {
                        Value::Array(items) => format!("[{} items]", items.len()),
                        Value::Object(fields) => format!("{{{} keys}}", fields.len()),
                        Value::String(s) => Value::String(clip(s, width, true)).to_string(),
                        scalar => scalar.to_string(),
                    },
                    value_style,
                ));
                used += part.iter().map(Span::width).sum::<usize>();
                spans.extend(part);
                if used > width {
                    break;
                }
            }
            rows.push(crate::text::fit_line(Line::from(spans), width, true));
        }
    }
    let result = result_rows(&view, width, ascii);
    if view.expanded && !rows.is_empty() && !result.is_empty() {
        let (label, color) = if view.failed {
            ("Error", palette::removed())
        } else {
            ("Result", palette::muted())
        };
        rows.push(section(label, Style::default().fg(color), ascii));
    }
    rows.extend(result);
    rows
}

/// Section heading used in the expanded view to separate arguments from the result.
fn section(label: &str, style: Style, ascii: bool) -> Line<'static> {
    let caret = if ascii { "v " } else { "▾ " };
    Line::from(vec![
        Span::styled(caret, dim()),
        Span::styled(label.to_owned(), style.add_modifier(Modifier::BOLD)),
    ])
}

fn result_rows(view: &View<'_>, width: u16, ascii: bool) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    let payload = view.result.map(|r| &r["result"]).unwrap_or(&Value::Null);
    let content = text_content(payload);
    let structured = payload
        .get("structuredContent")
        .filter(|v| !v.is_null() && content.is_none());
    let empty = content.is_none()
        && payload["content"].as_array().is_some_and(|blocks| {
            blocks
                .iter()
                .all(|block| block["type"] == "text" && block["text"].as_str() == Some(""))
        })
        && !view.failed;
    let text = content
        .as_deref()
        .unwrap_or(if empty { "" } else { view.text })
        .trim_end();
    if let Some(value) = structured {
        json_rows(&mut rows, value, view, width, ascii);
        return rows;
    } else if text.is_empty() {
        if !view.running {
            rows.push(Line::styled("(no output)", dim()));
        }
        return rows;
    } else if !view.failed && text.trim_start().starts_with(['{', '[']) {
        let parsed = serde_json::from_str::<Value>(text).ok();
        if let Some(value @ (Value::Object(_) | Value::Array(_))) = parsed.as_ref() {
            json_rows(&mut rows, value, view, width, ascii);
            return rows;
        }
    }
    let style = Style::default().fg(if view.failed {
        palette::removed()
    } else {
        palette::text()
    });
    let limit = if view.expanded {
        MCP_EXPANDED_LINES
    } else {
        MCP_LINES
    };
    let mut lines = logical_lines(text);
    for line in lines.by_ref().take(limit) {
        if view.expanded {
            rows.extend(wrap_block(Line::styled(line.to_owned(), style), width, ""));
        } else {
            rows.push(Line::styled(clip(line, usize::from(width), true), style));
        }
    }
    let hidden = lines.count();
    let hint = match (hidden, view.expanded) {
        (0, true) => return rows,
        (0, false) => "(Ctrl + O to expand)".into(),
        (n, true) => format!("… {n} more lines"),
        (n, false) => format!("… {n} more lines (Ctrl + O to expand)"),
    };
    rows.extend(wrap_block(Line::styled(hint, dim()), width, ""));
    rows
}

fn json_rows(
    rows: &mut Vec<Line<'static>>,
    value: &Value,
    view: &View<'_>,
    width: u16,
    ascii: bool,
) {
    if view.expanded {
        tree_rows(rows, value, width, ascii);
    } else {
        let mut preview = mcp_preview::preview(value, width.saturating_sub(3));
        let hint = preview.pop();
        let count = preview.len();
        for (index, item) in preview.into_iter().enumerate() {
            let prefix = match (ascii, index + 1 == count) {
                (true, true) => "\\- ",
                (true, false) => "+- ",
                (false, true) => "└─ ",
                (false, false) => "├─ ",
            };
            let (key, rest) = item.split_once(": ").unwrap_or(("", &item));
            let mut spans = vec![Span::styled(prefix, dim())];
            if !key.is_empty() {
                spans.push(Span::styled(
                    format!("{key}: "),
                    Style::default().fg(palette::muted()),
                ));
            }
            spans.push(Span::styled(
                rest.to_owned(),
                Style::default().fg(palette::text()),
            ));
            rows.push(crate::text::fit_line(
                Line::from(spans),
                usize::from(width),
                true,
            ));
        }
        if let Some(hint) = hint {
            rows.extend(wrap_block(Line::styled(hint, dim()), width, ""));
        }
    }
}

/// Render from JSON values so punctuation and indentation inside a key or string remain data.
fn tree_rows(rows: &mut Vec<Line<'static>>, value: &Value, width: u16, ascii: bool) {
    let mut tree = Tree {
        rows,
        width,
        ascii,
        remaining: 200,
        truncated: false,
    };
    tree.children(value, "", 0);
    if tree.truncated {
        tree.rows.push(Line::styled("…", dim()));
    }
}

struct Tree<'a> {
    rows: &'a mut Vec<Line<'static>>,
    width: u16,
    ascii: bool,
    remaining: usize,
    truncated: bool,
}

impl Tree<'_> {
    fn children(&mut self, parent: &Value, indent: &str, depth: usize) {
        match parent {
            Value::Object(fields) if !fields.is_empty() => {
                for (index, (key, value)) in fields.iter().enumerate() {
                    if !self.node(key, value, indent, depth, index, fields.len()) {
                        break;
                    }
                }
            }
            Value::Array(items) if !items.is_empty() => {
                for (index, value) in items.iter().enumerate() {
                    if !self.node(
                        &format!("[{index}]"),
                        value,
                        indent,
                        depth,
                        index,
                        items.len(),
                    ) {
                        break;
                    }
                }
            }
            empty => self.rows.push(Line::styled(empty.to_string(), dim())),
        }
    }

    fn node(
        &mut self,
        key: &str,
        value: &Value,
        indent: &str,
        depth: usize,
        index: usize,
        count: usize,
    ) -> bool {
        if self.remaining == 0 {
            self.truncated = true;
            return false;
        }
        let last = index + 1 == count;
        let marker = match (self.ascii, last) {
            (true, true) => "\\- ",
            (true, false) => "+- ",
            (false, true) => "└─ ",
            (false, false) => "├─ ",
        };
        let (text, color, children) = match value {
            Value::Object(fields) => (
                format!("{{{}}}", fields.len()),
                palette::dim(),
                !fields.is_empty(),
            ),
            Value::Array(items) => (
                format!("[{}]", items.len()),
                palette::dim(),
                !items.is_empty(),
            ),
            Value::String(s) => {
                // Preserve embedded newlines and bound wide strings before wrapping them.
                let clipped = clip(s, 2000, true);
                self.truncated |= clipped.ends_with('…') && clipped != *s;
                (format!("\"{clipped}\""), palette::edit_string(), false)
            }
            scalar => (
                scalar.to_string(),
                if scalar.is_number() {
                    palette::edit_number()
                } else {
                    palette::syntax_keyword()
                },
                false,
            ),
        };
        let sep = if value.is_object() || value.is_array() {
            " "
        } else {
            ": "
        };
        let key = pp_core::text::display_text(key).replace(['\n', '\t'], " ");
        let mut head = vec![
            Span::styled(format!("{indent}{marker}"), dim()),
            Span::styled(format!("{key}{sep}"), Style::default().fg(palette::muted())),
        ];
        let continuation = " ".repeat(
            head.iter()
                .map(Span::width)
                .sum::<usize>()
                .min(usize::from(self.width)),
        );
        for (index, part) in text.split('\n').enumerate() {
            if self.remaining == 0 {
                self.truncated = true;
                return false;
            }
            self.remaining -= 1;
            let mut spans = if index == 0 {
                std::mem::take(&mut head)
            } else {
                vec![Span::styled(continuation.clone(), dim())]
            };
            spans.push(Span::styled(part.to_owned(), Style::default().fg(color)));
            self.rows
                .extend(wrap_block(Line::from(spans), self.width, ""));
        }
        if children {
            if depth + 1 < 6 {
                let branch = if last {
                    "   "
                } else if self.ascii {
                    "|  "
                } else {
                    "│  "
                };
                self.children(value, &format!("{indent}{branch}"), depth + 1);
            } else {
                self.truncated = true;
            }
        }
        true
    }
}
