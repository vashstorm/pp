//! Incremental, display-only selection of fields from incomplete JSON.
//! A key is matched only at its expected path. Never fall back to raw JSON.
use super::{LIMIT_HINT, Line, OpenStep, OpenString, Style, palette, wrap_block};

#[derive(Default)]
pub(super) struct Fields {
    cursor: usize,
    stack: Vec<Container>,
    open: Option<OpenString>,
    label: Option<&'static str>,
    body: String,
    result_fields: usize,
    stopped: bool,
}

enum Container {
    Object(Option<String>),
    Array,
}

impl Fields {
    fn next_path(&self) -> Option<String> {
        let mut path = String::new();
        for frame in &self.stack {
            match frame {
                Container::Object(key) => {
                    let key = key.as_ref()?;
                    // Reject literal dotted paths and keys that impersonate an array.
                    if key.is_empty()
                        || key.len() > 32
                        || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    {
                        return None;
                    }
                    if !path.is_empty() {
                        path.push('.');
                    }
                    path.push_str(key);
                }
                Container::Array => path.push_str("[]"),
            }
        }
        Some(path)
    }

    pub(super) fn advance(&mut self, tool: &str, raw: &str) {
        let bytes = raw.as_bytes();
        while !self.stopped && self.cursor < bytes.len() {
            if let Some(open) = &mut self.open {
                match open.advance(bytes, raw) {
                    OpenStep::NeedMore => break,
                    OpenStep::Invalid => {
                        self.stopped = true;
                        break;
                    }
                    OpenStep::Closed { close, decoded } => {
                        self.cursor = close + 1;
                        self.open = None;
                        if let Some(value) = decoded {
                            if let Some(Container::Object(key @ None)) = self.stack.last_mut() {
                                *key = Some(value);
                            } else if let Some(label) = self.label.take() {
                                self.append(label, &value);
                            }
                        }
                        continue;
                    }
                }
            }
            let byte = bytes[self.cursor];
            self.cursor += 1;
            match byte {
                b',' => {
                    if let Some(Container::Object(key)) = self.stack.last_mut() {
                        *key = None;
                    }
                }
                b'}' | b']' => {
                    self.stack.pop();
                    self.stopped = self.stack.is_empty();
                }
                b'{' | b'[' => {
                    if self.stack.len() >= 32 {
                        self.stopped = true;
                        break;
                    }
                    self.stack.push(if byte == b'{' {
                        Container::Object(None)
                    } else {
                        Container::Array
                    });
                }
                b'"' => {
                    let key = matches!(self.stack.last(), Some(Container::Object(None)));
                    self.label = self.next_path().and_then(|path| field(tool, &path));
                    self.open = Some(OpenString::new(
                        None,
                        key || self.label.is_some(),
                        self.cursor,
                    ));
                }
                _ => {}
            }
            // The result schema is supplied by the caller. Show structure, never arbitrary values.
            if tool == "yield"
                && self.body.is_empty()
                && matches!(self.stack.first(), Some(Container::Object(Some(key))) if key == "data")
                && !byte.is_ascii_whitespace()
                && byte != b':'
            {
                let kind = match byte {
                    b'{' => "object",
                    b'[' => "array",
                    b'"' => "string",
                    b't' | b'f' => "boolean",
                    b'n' => "null",
                    _ => "number",
                };
                self.body = format!("Structured result · {kind}");
            }
            if tool == "yield"
                && byte == b':'
                && self.stack.len() == 2
                && self.body.starts_with("Structured result · object")
            {
                self.result_fields += 1;
                self.body = format!(
                    "Structured result · object · fields: {}",
                    self.result_fields
                );
            }
        }
    }

    fn append(&mut self, label: &str, value: &str) {
        if !self.body.is_empty() {
            self.body.push('\n');
        }
        self.body.push_str(label);
        self.body.push_str(value);
    }

    pub(super) fn layout(
        &self,
        tool: &str,
        width: u16,
        expanded: bool,
        truncated: bool,
    ) -> Vec<Line<'static>> {
        let accent = Style::default().fg(palette::tool_accent(tool));
        let mut lines = wrap_block(
            Line::styled(
                format!("▌ {} · Generating", palette::tool_label(tool)),
                accent,
            ),
            width,
            "",
        );
        let mut body = self.body.clone();
        if let (Some(label), Some(open)) = (self.label, &self.open) {
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(label);
            body.push_str(&open.decoded);
        }
        let safe = pp_core::text::display_text(&body);
        lines.extend(crate::tool_display::write_body(
            &safe,
            width,
            expanded,
            Style::default().fg(palette::text()),
        ));
        if truncated {
            lines.extend(wrap_block(Line::styled(LIMIT_HINT, accent), width, ""));
        }
        lines
    }
}

fn field(tool: &str, path: &str) -> Option<&'static str> {
    Some(match (tool, path) {
        ("bash", "command")
        | ("eval", "code")
        | ("read", "path")
        | ("checkpoint", "goal")
        | ("rewind", "report")
        | ("ask", "questions[].question")
        | ("task", "tasks[].task")
        | ("todo", "task" | "items[]" | "list[].items[]" | "reason") => "",
        ("rg" | "glob" | "ast_grep", "pattern") | ("ast_edit", "ops[].pattern") => "Pattern: ",
        ("rg" | "glob", "path") | ("ast_grep" | "ast_edit", "paths[]") | ("lsp", "file") => {
            "Path: "
        }
        ("ast_edit", "ops[].replacement") => "Replace: ",
        ("ast_edit", "preview_id") => "Preview: ",
        ("bash_task" | "ast_edit" | "lsp", "action") | ("todo", "op") => "Action: ",
        ("lsp", "symbol") => "Symbol: ",
        ("web_search" | "find" | "mcp_search" | "lsp", "query") => "Query: ",
        ("ask", "questions[].options[].label" | "questions[].options[]") => "  - ",
        ("task", "tasks[].role") => "Role: ",
        ("task", "context") => "Context: ",
        ("todo", "list[].phase" | "phase") => "Phase: ",
        ("wait", "run_ids[]") => "Run: ",
        ("wait", "task_ids[]") | ("bash_task", "task_id") => "Task: ",
        ("mcp_search" | "mcp_call", "server") => "Server: ",
        ("mcp_call", "tool") => "Tool: ",
        _ => return None,
    })
}
