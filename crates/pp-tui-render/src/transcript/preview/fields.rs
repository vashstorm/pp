//! Incremental, display-only projection of allowlisted fields from incomplete JSON into
//! `TranscriptEntry::arguments`. A key is matched only at its expected path; unknown keys,
//! arbitrary MCP arguments, and raw JSON are never exposed.

use super::{OpenStep, OpenString};
use serde_json::{Map, Value};

const MAX_STACK_DEPTH: usize = 32;
const MAX_ARRAY_ITEMS: usize = 64;

#[derive(Default)]
pub(super) struct Fields {
    cursor: usize,
    stack: Vec<Container>,
    open: Option<OpenString>,
    active_string: Option<(StringTarget, usize)>,
    last_open_len: usize,
    open_number: Option<(&'static str, u64, bool)>,
    stopped: bool,
}

enum Container {
    Object(Option<String>),
    Array(usize),
}

#[derive(Clone, Copy)]
enum StringTarget {
    Top(&'static str),
    TopArray(&'static str),
    ArrayObject(&'static str, &'static str),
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
                Container::Array(_) => path.push_str("[]"),
            }
        }
        Some(path)
    }

    fn current_array_index(&self) -> usize {
        self.stack
            .iter()
            .rev()
            .find_map(|frame| match frame {
                Container::Array(index) => Some(*index),
                Container::Object(_) => None,
            })
            .unwrap_or(0)
    }

    pub(super) fn advance(&mut self, tool: &str, raw: &str, arguments: &mut Value) -> bool {
        let bytes = raw.as_bytes();
        let mut changed = false;
        while !self.stopped && self.cursor < bytes.len() {
            if let Some(open) = &mut self.open {
                match open.advance(bytes, raw) {
                    OpenStep::NeedMore => {
                        if let Some((target, arr_idx)) = self.active_string
                            && open.decoded.len() != self.last_open_len
                        {
                            self.last_open_len = open.decoded.len();
                            changed |= write_string(arguments, target, arr_idx, &open.decoded);
                        }
                        break;
                    }
                    OpenStep::Invalid => {
                        self.stopped = true;
                        break;
                    }
                    OpenStep::Closed { close, decoded } => {
                        self.cursor = close + 1;
                        self.open = None;
                        self.last_open_len = 0;
                        let active = self.active_string.take();
                        if let Some(value) = decoded {
                            if let Some(Container::Object(key @ None)) = self.stack.last_mut() {
                                *key = Some(value);
                            } else if let Some((target, arr_idx)) = active
                                && !value.is_empty()
                            {
                                changed |= write_string(arguments, target, arr_idx, &value);
                            }
                        }
                        continue;
                    }
                }
            }

            let byte = bytes[self.cursor];
            if let Some((key, value, overflow)) = self.open_number {
                if byte.is_ascii_digit() {
                    self.cursor += 1;
                    let digit = u64::from(byte - b'0');
                    let next = value.checked_mul(10).and_then(|v| v.checked_add(digit));
                    self.open_number =
                        Some((key, next.unwrap_or(value), overflow || next.is_none()));
                    continue;
                }
                self.open_number = None;
                if !overflow {
                    changed |= write_u64(arguments, key, value);
                }
            }

            self.cursor += 1;
            match byte {
                b',' => match self.stack.last_mut() {
                    Some(Container::Object(key)) => *key = None,
                    Some(Container::Array(index)) => *index = index.saturating_add(1),
                    None => {}
                },
                b'}' | b']' => {
                    self.stack.pop();
                    self.stopped = self.stack.is_empty();
                }
                b'{' | b'[' => {
                    if self.stack.len() >= MAX_STACK_DEPTH {
                        self.stopped = true;
                        break;
                    }
                    self.stack.push(if byte == b'{' {
                        Container::Object(None)
                    } else {
                        Container::Array(0)
                    });
                }
                b'"' => {
                    let is_key = matches!(self.stack.last(), Some(Container::Object(None)));
                    self.active_string = if is_key {
                        None
                    } else {
                        self.next_path()
                            .and_then(|path| string_field(tool, &path))
                            .map(|target| (target, self.current_array_index()))
                    };
                    self.last_open_len = 0;
                    self.open = Some(OpenString::new(
                        None,
                        is_key || self.active_string.is_some(),
                        self.cursor,
                    ));
                }
                b'0'..=b'9' => {
                    if !matches!(self.stack.last(), Some(Container::Object(None)))
                        && let Some(key) = self.next_path().and_then(|path| u64_field(tool, &path))
                    {
                        self.open_number = Some((key, u64::from(byte - b'0'), false));
                    }
                }
                _ => {}
            }
        }
        changed
    }
}

fn ensure_object(arguments: &mut Value) -> &mut Map<String, Value> {
    if !arguments.is_object() {
        *arguments = Value::Object(Map::new());
    }
    arguments.as_object_mut().expect("arguments is an object")
}

fn write_string(arguments: &mut Value, target: StringTarget, arr_idx: usize, value: &str) -> bool {
    let safe = pp_core::text::display_text(value);
    let map = ensure_object(arguments);
    match target {
        StringTarget::Top(key) => {
            if map.get(key).and_then(Value::as_str) == Some(safe.as_ref()) {
                return false;
            }
            map.insert(key.to_owned(), Value::String(safe.into_owned()));
            true
        }
        StringTarget::TopArray(key) => {
            if arr_idx >= MAX_ARRAY_ITEMS {
                return false;
            }
            let entry = map
                .entry(key.to_owned())
                .or_insert_with(|| Value::Array(Vec::new()));
            let Some(items) = entry.as_array_mut() else {
                return false;
            };
            while items.len() <= arr_idx {
                items.push(Value::String(String::new()));
            }
            if items[arr_idx].as_str() == Some(safe.as_ref()) {
                return false;
            }
            items[arr_idx] = Value::String(safe.into_owned());
            true
        }
        StringTarget::ArrayObject(arr_key, field_key) => {
            if arr_idx >= MAX_ARRAY_ITEMS {
                return false;
            }
            let entry = map
                .entry(arr_key.to_owned())
                .or_insert_with(|| Value::Array(Vec::new()));
            let Some(items) = entry.as_array_mut() else {
                return false;
            };
            while items.len() <= arr_idx {
                items.push(Value::Object(Map::new()));
            }
            let Some(obj) = items[arr_idx].as_object_mut() else {
                return false;
            };
            if obj.get(field_key).and_then(Value::as_str) == Some(safe.as_ref()) {
                return false;
            }
            obj.insert(field_key.to_owned(), Value::String(safe.into_owned()));
            true
        }
    }
}

fn write_u64(arguments: &mut Value, key: &str, value: u64) -> bool {
    let map = ensure_object(arguments);
    if map.get(key).and_then(Value::as_u64) == Some(value) {
        return false;
    }
    map.insert(key.to_owned(), Value::from(value));
    true
}

fn string_field(tool: &str, path: &str) -> Option<StringTarget> {
    use StringTarget::{ArrayObject, Top, TopArray};
    Some(match (tool, path) {
        ("bash", "command") => Top("command"),
        ("bash", "mode") => Top("mode"),
        ("bash_task", "action") => Top("action"),
        ("bash_task", "task_id") => Top("task_id"),
        ("eval", "language") => Top("language"),
        ("eval", "title") => Top("title"),
        ("eval", "code") => Top("code"),
        ("read", "path") => Top("path"),
        ("rg", "pattern") => Top("pattern"),
        ("rg", "path") => Top("path"),
        ("rg", "output_mode") => Top("output_mode"),
        ("glob", "pattern") => Top("pattern"),
        ("glob", "path") => Top("path"),
        ("web_search", "query") => Top("query"),
        ("web_search", "provider") => Top("provider"),
        ("find", "query") => Top("query"),
        ("find", "path") => Top("path"),
        ("ast_grep", "pattern") => Top("pattern"),
        ("ast_grep", "paths[]") => TopArray("paths"),
        ("ast_edit", "action") => Top("action"),
        ("ast_edit", "preview_id") => Top("preview_id"),
        ("ast_edit", "paths[]") => TopArray("paths"),
        ("ast_edit", "ops[].pattern") => ArrayObject("ops", "pattern"),
        ("ast_edit", "ops[].replacement") => ArrayObject("ops", "replacement"),
        ("lsp", "action") => Top("action"),
        ("lsp", "file") => Top("file"),
        ("lsp", "query") => Top("query"),
        ("lsp", "symbol") => Top("symbol"),
        ("lsp", "new_name") => Top("new_name"),
        ("task", "context") => Top("context"),
        ("task", "tasks[].name") => ArrayObject("tasks", "name"),
        ("task", "tasks[].role") => ArrayObject("tasks", "role"),
        ("task", "tasks[].task") => ArrayObject("tasks", "task"),
        ("wait", "run_ids[]") => TopArray("run_ids"),
        ("wait", "task_ids[]") => TopArray("task_ids"),
        ("checkpoint", "goal") => Top("goal"),
        ("rewind", "report") => Top("report"),
        ("mcp_search", "server") => Top("server"),
        ("mcp_search", "query") => Top("query"),
        ("mcp_call", "server") => Top("server"),
        ("mcp_call", "tool") => Top("tool"),
        ("todo", "op") => Top("op"),
        _ => return None,
    })
}

fn u64_field(tool: &str, path: &str) -> Option<&'static str> {
    match (tool, path) {
        ("read", "offset") => Some("offset"),
        ("read", "limit") => Some("limit"),
        _ => None,
    }
}
