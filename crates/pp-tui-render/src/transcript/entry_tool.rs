//! Titles, footers, paths and consecutive read summaries of tool cards.

use super::*;

/// Shorten only paths inside the working directory; never touches the disk and does not alter the original tool call arguments.
pub(super) fn display_path<'a>(cwd: Option<&std::path::Path>, path: &'a str) -> &'a str {
    let Some(cwd) = cwd else { return path };
    let Ok(relative) = std::path::Path::new(path).strip_prefix(cwd) else {
        return path;
    };
    // Keep paths that may escape the working directory so external files are not shown as project files.
    let mut depth = 0usize;
    for component in relative.components() {
        match component {
            std::path::Component::Normal(_) => depth += 1,
            std::path::Component::ParentDir => {
                let Some(parent) = depth.checked_sub(1) else {
                    return path;
                };
                depth = parent;
            }
            _ => {}
        }
    }
    relative
        .to_str()
        .filter(|path| !path.is_empty())
        .unwrap_or(path)
}

pub(super) fn tool_entry_kind(name: &str, arguments: Option<&Value>) -> EntryKind {
    let applying_ast = name == "ast_edit" && arguments.is_some_and(|v| v["action"] == "apply");
    if matches!(name, "bash" | "bash_task") {
        EntryKind::Bash
    } else if name == "eval" {
        EntryKind::Eval
    } else if name == "rg" {
        EntryKind::Rg
    } else if matches!(name, "edit" | "write") {
        EntryKind::Diff
    } else if name == "ask" {
        EntryKind::Ask
    } else if name == "lsp" || applying_ast {
        EntryKind::Lsp
    } else {
        EntryKind::Data
    }
}

pub(super) fn tool_entry_title(
    name: &str,
    kind: EntryKind,
    arguments: Option<&Value>,
    cwd: Option<&std::path::Path>,
    previewing: bool,
) -> String {
    let detail = arguments.and_then(|args| {
        args.get(match name {
            "bash" => "command",
            _ => "path",
        })
        .and_then(Value::as_str)
        .or_else(|| {
            (name == "edit")
                .then(|| pp_tools::edit_path(args))
                .flatten()
        })
    });
    let search_args = arguments
        .and_then(|args| args.get("args"))
        .and_then(Value::as_array)
        .filter(|args| args.iter().all(Value::is_string));
    let label = palette::mcp_display_parts(name, arguments.unwrap_or(&Value::Null))
        .map(|(server, tool)| palette::mcp_label(&server, &tool).into())
        .unwrap_or_else(|| palette::tool_label(name));
    let title = if name == "lsp" {
        crate::lsp::tool_title(arguments.unwrap_or(&Value::Null))
    } else if name == "eval" {
        let lang = tool_display::EvalLang::from_raw(arguments.and_then(|a| a["language"].as_str()));
        let label = arguments
            .and_then(|a| a["title"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match label {
            Some(label) => format!("{} · {label}", lang.label()),
            None => lang.label().to_owned(),
        }
    } else if palette::is_mcp_tool(name) {
        if name == "mcp_call"
            && palette::mcp_display_parts(name, arguments.unwrap_or(&Value::Null)).is_none()
            && let Some(server) = arguments
                .and_then(|args| args["server"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            format!("{label} · {}", pp_core::text::display_text(server))
        } else {
            label.into_owned()
        }
    } else if name == "bash_task" {
        let action = arguments
            .and_then(|args| args["action"].as_str())
            .filter(|s| !s.is_empty());
        let task_id = arguments
            .and_then(|args| args["task_id"].as_str())
            .filter(|s| !s.is_empty());
        if previewing {
            match (action, task_id) {
                (Some(action), Some(task_id)) => format!("{label} · {action} · {task_id}"),
                (Some(part), None) | (None, Some(part)) => format!("{label} · {part}"),
                (None, None) => label.into_owned(),
            }
        } else {
            format!(
                "{label} · {} · {}",
                action.unwrap_or("unknown"),
                task_id.unwrap_or("unknown")
            )
        }
    } else if name == "todo" {
        // Keep Todo when op is missing; infer the operation from the result correction once it completes.
        match arguments.and_then(|args| args["op"].as_str()) {
            Some(op) => format!("Todo · {}", pp_core::text::display_text(op)),
            None => "Todo".to_owned(),
        }
    } else if matches!(
        name,
        "ast_grep" | "ast_edit" | "checkpoint" | "rewind" | "mcp_search"
    ) || (name == "find" && search_args.is_none())
    {
        let field = match name {
            "ast_grep" => "pattern",
            "ast_edit" => "action",
            "checkpoint" => "goal",
            "rewind" => "report",
            _ => "query",
        };
        let text = arguments
            .and_then(|v| v[field].as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                (name == "mcp_search")
                    .then(|| arguments.and_then(|v| v["server"].as_str()))
                    .flatten()
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default();
        if text.is_empty() && (previewing || name == "mcp_search") {
            label.into_owned()
        } else {
            format!(
                "{label} · {}",
                pp_core::text::display_text(&text[..text.floor_char_boundary(128)])
            )
        }
    } else if matches!(name, "rg" | "find") {
        search_args.map_or_else(
            || {
                if name == "rg" {
                    let pattern = arguments.and_then(|a| a["pattern"].as_str()).unwrap_or("");
                    let path = arguments.and_then(|a| a["path"].as_str()).unwrap_or(".");
                    format!("{label} · {pattern} · {path}")
                } else {
                    label.to_string()
                }
            },
            |args| {
                format!(
                    "{label} · {}",
                    serde_json::to_string(args).expect("JSON values serialize")
                )
            },
        )
    } else {
        match detail {
            Some(command) if name == "bash" && !command.is_empty() => format!("$ {command}"),
            Some(_) if name == "bash" && previewing => String::new(),
            None if name == "bash" && previewing => String::new(),
            Some(path) if matches!(name, "read" | "write" | "edit") && !path.is_empty() => {
                let path = display_path(cwd, path);
                format!("{label} · {path}")
            }
            Some(path) if !path.is_empty() => format!("{label} · {path}"),
            _ => label.into_owned(),
        }
    };
    let title = if matches!(kind, EntryKind::Diff | EntryKind::Ask) {
        pp_core::text::display_text(&title).into_owned()
    } else {
        title
    };
    if matches!(name, "bash" | "lsp" | "eval") {
        title
    } else {
        format!("{} {title}", palette::tool_icon(name))
    }
}

impl TranscriptEntry {
    /// Tool key used for colors, icons and labels; differs from `tool` only for manual shell cards.
    pub(super) fn appearance_tool(&self) -> Option<&str> {
        if self.manual_shell {
            Some(palette::USER_SHELL_TOOL)
        } else {
            self.tool.as_deref()
        }
    }

    pub(super) fn tool_accent(&self) -> Color {
        palette::tool_accent(self.appearance_tool().unwrap_or_default())
    }

    pub(super) fn is_collapsible_tool(&self) -> bool {
        // Late diagnostics carry no tool call ID but can still be expanded to the full report with Ctrl + O.
        self.kind == EntryKind::Lsp
            || (self.tool.is_some() && self.kind != EntryKind::Ask && !self.is_file_read())
    }

    fn format_elapsed(&self, elapsed: std::time::Duration) -> String {
        if self.status == EntryStatus::Running {
            let label = if self.kind == EntryKind::Bash {
                "Wall"
            } else {
                "Elapsed"
            };
            format!("{label}: {}s", elapsed.as_secs())
        } else {
            format!("Wall: {:.2}s", elapsed.as_secs_f64())
        }
    }

    fn format_timeout(seconds: u64) -> String {
        if seconds == 0 {
            "Timeout: none".into()
        } else {
            format!("Timeout: {seconds}s")
        }
    }

    fn apply_footer(&mut self, footer: String, footer_warning: String) -> bool {
        if self.footer == footer && self.footer_warning == footer_warning {
            return false;
        }
        // Running bash/eval cards render `Source::Bottom` directly from `entry.footer` on draw;
        // updating the elapsed time keeps the layout intact when the footer slot already exists.
        let keep_layout = self.layout.is_some()
            && self.status == EntryStatus::Running
            && matches!(self.kind, EntryKind::Bash | EntryKind::Eval)
            && !self.footer.is_empty()
            && !footer.is_empty()
            && self.footer_warning == footer_warning
            && card::current_style() != pp_config::config::ToolStyle::Hanging;
        self.footer = footer;
        self.footer_warning = footer_warning;
        if !keep_layout {
            self.layout = None;
        }
        true
    }

    pub(super) fn update_bash_footer(&mut self, elapsed: Option<std::time::Duration>) -> bool {
        let mut parts = Vec::new();
        if self.status == EntryStatus::Failed
            && let Some(result) = &self.result
        {
            if result["timed_out"] == true {
                parts.push("Timed out".into());
            } else if result["cancelled"] == true {
                parts.push("Cancelled".into());
            } else if let Some(code) = result["exit_code"].as_i64()
                && code != 0
            {
                parts.push(format!("Exit: {code}"));
            }
        }
        if let Some(elapsed) = elapsed {
            parts.push(self.format_elapsed(elapsed));
        }
        if let Some(seconds) = self.bash_timeout_seconds {
            parts.push(Self::format_timeout(seconds));
        }
        self.apply_footer(parts.join(" · "), String::new())
    }

    pub(super) fn update_eval_footer(&mut self, elapsed: Option<std::time::Duration>) -> bool {
        let mut parts = Vec::new();
        if let Some(count) = self
            .result
            .as_ref()
            .and_then(|result| result["execution_count"].as_u64())
            .filter(|count| *count > 0)
        {
            parts.push(format!("#{count}"));
        }
        if let Some(elapsed) = elapsed {
            parts.push(self.format_elapsed(elapsed));
        }
        if let Some(seconds) = self.eval_timeout_seconds {
            parts.push(Self::format_timeout(seconds));
        }
        if self.arguments["reset"] == true {
            parts.push("reset".into());
        }
        if let Some(result) = &self.result {
            if let Some(uri) = result["artifact"]["uri"].as_str() {
                let id = uri.strip_prefix("artifact://").unwrap_or(uri);
                parts.push(format!("Artifact: {}", pp_core::text::display_text(id)));
            } else if let Some(artifact) =
                result.get("artifact_id").filter(|value| !value.is_null())
            {
                let artifact = artifact
                    .as_str()
                    .map_or_else(|| artifact.to_string(), str::to_owned);
                parts.push(format!(
                    "Artifact: {}",
                    pp_core::text::display_text(&artifact)
                ));
            }
        }
        let footer_warning = if self
            .result
            .as_ref()
            .is_some_and(|result| result["kernel_restarted"] == true)
        {
            "Kernel restarted".to_owned()
        } else {
            String::new()
        };
        self.apply_footer(parts.join(" · "), footer_warning)
    }

    pub(super) fn is_file_read(&self) -> bool {
        self.tool.as_deref() == Some("read")
    }

    pub(super) fn is_edit(&self) -> bool {
        self.tool.as_deref() == Some("edit")
    }

    /// True only while this entry is still an unadopted argument preview in `Transcript::argument_previews`.
    pub(super) fn is_argument_preview(&self) -> bool {
        self.unadopted_preview
    }

    /// Only `edit` cards use the boxed file header; `write` consistently uses the standard tool header
    /// across streaming, running, and completed states.
    pub(super) fn has_file_header(&self) -> bool {
        self.is_edit()
    }

    pub(super) fn is_grep(&self) -> bool {
        self.tool.as_deref() == Some("rg")
    }

    pub(super) fn is_search(&self) -> bool {
        matches!(self.tool.as_deref(), Some("rg" | "glob" | "web_search"))
    }

    pub(super) fn is_wait_card(&self) -> bool {
        self.tool.as_deref() == Some("wait")
            && (self.result.is_none()
                || self
                    .result
                    .as_ref()
                    .is_some_and(|r| r["jobs"].is_array() || r["ok"] == false))
    }

    pub(super) fn awaits_subagent_injection(&self) -> bool {
        self.tool.as_deref() == Some("wait")
            && self.result.as_ref().is_some_and(|result| {
                result["cancelled"] != true
                    && result["jobs"].as_array().is_some_and(|jobs| {
                        jobs.iter().any(|job| {
                            job["type"] == "task"
                                && job["delivered"] == false
                                && job["injected"] != true
                        })
                    })
            })
    }

    pub(super) fn edit_path(&self) -> &str {
        self.preview
            .as_deref()
            .map(preview::PreviewState::path)
            .filter(|path| !path.is_empty())
            .or_else(|| self.arguments["path"].as_str())
            .or_else(|| pp_tools::edit_path(&self.arguments))
            .unwrap_or_default()
    }

    /// File card title shared across streaming, running, and committed `edit` cards.
    pub(super) fn file_header(&self) -> Line<'static> {
        let tool = self.tool.as_deref().unwrap_or_default();
        let style = card::surface_style(
            card::CardSurface::from_file_tool(tool),
            palette::tool_accent(tool),
        );
        let meta = style.fg(palette::edit_meta());
        let label = if tool == "write" { "Write" } else { "Edit" };
        let path = display_path(self.cwd.as_deref(), self.edit_path());
        let icons = crate::theme::current_icons();
        let [icon, title] = card::classic_title_spans(tool, format!("{label}: "), style);
        let mut spans = vec![
            icon,
            title,
            Span::styled(palette::file_icon(path, icons), meta),
            Span::styled(pp_core::text::display_text(path).into_owned(), style),
        ];
        if let EntryBody::Diff(FileDiff::Text { added, removed, .. }) = &self.body {
            spans.extend([
                Span::styled(" ⟨", meta),
                Span::styled(format!("+{added}"), style.fg(palette::edit_added())),
                Span::styled("/", meta),
                Span::styled(format!("-{removed}"), style.fg(palette::edit_removed())),
                Span::styled("⟩ ", meta),
            ]);
        } else if self.status != EntryStatus::Complete {
            spans.push(Span::styled(
                if self.status == EntryStatus::Failed {
                    " · failed "
                } else {
                    " · running "
                },
                if self.status == EntryStatus::Failed {
                    style.fg(palette::edit_removed())
                } else {
                    meta
                },
            ));
        } else {
            spans.push(Span::styled(" ", style));
        }
        Line::from(spans)
    }

    pub(super) fn read_path_parts(&self) -> (String, String) {
        let path = self
            .result
            .as_ref()
            .and_then(|r| r["source"].as_str())
            .or_else(|| self.arguments["path"].as_str())
            .unwrap_or_default();
        let path = display_path(self.cwd.as_deref(), path);
        let start = self.arguments["offset"].as_u64().unwrap_or(1);
        let count = self
            .result
            .as_ref()
            .and_then(|r| r["lines_read"].as_u64())
            .or_else(|| self.arguments["limit"].as_u64());
        let range = if let Some(ranges) = self.result.as_ref().and_then(|r| r["ranges"].as_array())
        {
            let ranges = ranges
                .iter()
                .filter_map(|r| Some(format!("{}-{}", r["start"].as_u64()?, r["end"].as_u64()?)))
                .collect::<Vec<_>>()
                .join(",");
            if ranges.is_empty() {
                String::new()
            } else {
                format!(":{ranges}")
            }
        } else {
            match count {
                Some(count) if count > 0 => format!(":{start}-{}", start.saturating_add(count - 1)),
                _ if start > 1 => format!(":{start}"),
                _ => String::new(),
            }
        };
        let image = self
            .result
            .as_ref()
            .filter(|r| r["kind"] == "image")
            .map(|r| {
                format!(
                    " · {} · {}×{} · {} bytes",
                    r["mime_type"].as_str().unwrap_or("image"),
                    r["width"],
                    r["height"],
                    r["bytes"]
                )
            })
            .unwrap_or_default();
        let status = match self.status {
            EntryStatus::Running => " · running",
            EntryStatus::Complete => "",
            EntryStatus::Failed => " · failed",
        };
        let truncated = if self
            .result
            .as_ref()
            .is_some_and(|result| result["truncated"] == true)
        {
            " · truncated"
        } else {
            ""
        };
        (
            pp_core::text::display_text(path).into_owned(),
            format!("{range}{image}{status}{truncated}"),
        )
    }

    fn read_path_spans(&self) -> Vec<Span<'static>> {
        let (path, meta) = self.read_path_parts();
        vec![
            Span::styled(path, Style::default().fg(palette::read_summary_path())),
            Span::styled(meta, Style::default().fg(palette::activity())),
        ]
    }

    pub(super) fn read_summary(entries: &[Self]) -> Vec<Line<'static>> {
        // While reads in the group are still unfinished, the group head follows that entry's clock frame.
        let status_entry = entries
            .iter()
            .find(|entry| entry.status == EntryStatus::Running)
            .unwrap_or(&entries[0]);
        let icons = crate::theme::current_icons();
        let meta = Style::default().fg(palette::read_summary_meta());
        let [icon, title] = card::classic_title_spans("read", "Read", Style::default());
        let mut header = vec![Span::raw("  "), icon, title];
        if entries.len() == 1 {
            header.push(Span::styled(" · ", meta));
            header.extend(entries[0].read_path_spans());
        } else {
            header.push(Span::styled(format!(" ({})", entries.len()), meta));
        }
        let (status, color) = match status_entry.status {
            EntryStatus::Running => (status_entry.read_clock, palette::accent()),
            EntryStatus::Complete => (palette::done_icon(icons), palette::added()),
            EntryStatus::Failed => (palette::fail_icon(icons), palette::removed()),
        };
        header.push(Span::styled(
            format!(" {status}"),
            Style::default().fg(color),
        ));
        let mut rows = Vec::with_capacity(entries.len() + 1);
        rows.push(Line::from(header));
        if entries.len() > 1 {
            let ascii = icons == pp_config::config::IconMode::Ascii;
            for (index, entry) in entries.iter().enumerate() {
                let branch = match (ascii, index + 1 == entries.len()) {
                    (true, true) => "    `- ",
                    (true, false) => "    |- ",
                    (false, true) => "    └─ ",
                    (false, false) => "    ├─ ",
                };
                let mut spans = vec![Span::styled(branch, meta)];
                spans.extend(entry.read_path_spans());
                rows.push(Line::from(spans));
            }
        }
        rows
    }
}
