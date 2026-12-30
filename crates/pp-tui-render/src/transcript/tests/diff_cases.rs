use super::*;

fn arguments(transcript: &mut Transcript, tool: &str, index: u32, text: &str) {
    transcript.progress(AgentEvent::ToolArgumentsDelta {
        tool: tool.into(),
        index,
        text: text.into(),
    });
}

fn preview_rows(raw: &str) -> Vec<String> {
    super::super::preview::layout(raw, "edit", 200, false, false)
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// Build JSON arguments with the given number of lines, one locatable marker per line.
fn numbered_lines(count: usize, key: &str) -> String {
    let lines = (1..=count)
        .map(|index| format!("line-{index:02}"))
        .collect::<Vec<_>>()
        .join("\\n");
    format!(r#"{{"{key}":"{lines}"}}"#)
}

#[test]
fn edit_write_preview_lifecycle_and_protocol_rows() {
    scenario_edit_arguments_preview_lifecycle_folding_and_limits();
    scenario_write_arguments_preview_streams_path_and_content_without_byte_limit();
    scenario_edit_preview_omits_protocol_rows_and_matches_committed_diff_height();
}

fn scenario_edit_arguments_preview_lifecycle_folding_and_limits() {
    let mut transcript = Transcript::new();
    transcript.begin_run();
    for text in [
        r#"{"path":"demo.rs","edits":[{"oldText":"old","newText":"hel"#,
        "lo中",
    ] {
        arguments(&mut transcript, "edit", 0, text);
    }
    let text = screen(&render(&mut transcript, 100, 15));
    assert!(
        text.contains("Edit:")
            && text.contains("demo.rs")
            && text.contains("running")
            && text.contains("+   │hello中")
            && !text.contains("preview")
            && !text.contains("not saved"),
        "{text}"
    );
    assert!(transcript.next_native_batch(100, 1, false).is_none());
    assert!(transcript.next_native_batch(100, 1, true).is_none());
    transcript.progress(AgentEvent::ModelAttemptFailed {
        attempt: 1,
        model: String::new(),
        error: String::new(),
    });
    let text = screen(&render(&mut transcript, 100, 15));
    assert!(
        !text.contains("hello中") && !text.contains("demo.rs"),
        "{text}"
    );
    transcript.progress(AgentEvent::ToolArgumentsDelta {
        tool: "edit".into(),
        index: 0,
        text: format!("{{\"input\":\"{}", "中".repeat(40_000)),
    });
    let index = transcript.argument_previews[&0];
    assert!(
        transcript.entries[index]
            .preview
            .as_deref()
            .unwrap()
            .raw()
            .len()
            <= 64 * 1024
    );
    let before = transcript.entries[index]
        .preview
        .as_deref()
        .unwrap()
        .raw()
        .to_owned();
    arguments(&mut transcript, "edit", 0, "SHOULD-NOT-APPEND");
    assert_eq!(
        transcript.entries[index].preview.as_deref().unwrap().raw(),
        before
    );
    let truncated_screen = screen(&render(&mut transcript, 100, 15));
    assert!(
        truncated_screen.contains("… truncated") && !truncated_screen.contains("preview"),
        "{truncated_screen}"
    );
    transcript.finish_run("Cancelled", Duration::ZERO, chrono::Local::now());
    let text = screen(&render(&mut transcript, 100, 15));
    assert!(!text.contains("truncated"), "{text}");
    // AssistantFinished preserves streamed cards for in-place ToolStarted adoption; a new turn
    // (AssistantStarted) or finish_run clears any unadopted ones.
    transcript.begin_run();
    arguments(
        &mut transcript,
        "edit",
        1,
        r#"{"path":"discard.rs","edits":[{"newText":"draft"#,
    );
    transcript.progress(AgentEvent::AssistantFinished {
        text: String::new(),
    });
    assert!(transcript.argument_previews.contains_key(&1));
    transcript.progress(AgentEvent::AssistantStarted);
    assert!(transcript.argument_previews.is_empty());

    let rows = preview_rows(&numbered_lines(16, "newText"));
    assert_eq!(rows.len(), 16);
    assert!(!rows.iter().any(|row| row.contains("more lines")));
    assert_eq!(
        (rows[0].as_str(), rows[15].as_str()),
        ("+   │line-01", "+   │line-16")
    );
    let rows = preview_rows(&numbered_lines(17, "newText"));
    assert_eq!(rows.len(), 17);
    assert_eq!(
        (rows[0].as_str(), rows[1].as_str(), rows[16].as_str()),
        (
            "… more lines (Ctrl + O to expand)",
            "+   │line-02",
            "+   │line-17"
        )
    );
    let raw = format!(
        r#"{{"path":"demo.rs",{},"#,
        numbered_lines(16, "newText")
            .trim_start_matches('{')
            .trim_end_matches('}')
    );
    let rows = preview_rows(&raw);
    assert_eq!(rows.len(), 16);
    assert_eq!(
        (rows[0].as_str(), rows[15].as_str()),
        ("+   │line-01", "+   │line-16")
    );
    let expanded =
        super::super::preview::layout(&numbered_lines(17, "newText"), "edit", 200, true, false);
    assert_eq!(expanded.len(), 17);

    for count in [2, 3, 16, 17, 5000] {
        let mut t = Transcript::new();
        t.begin_run();
        arguments(&mut t, "write", 0, &numbered_lines(count, "content"));
        let idx = t.argument_previews[&0];
        let entry = &mut t.entries[idx];
        entry.ensure_layout(100);
        let raw = entry.preview.as_deref().unwrap().raw().to_owned();
        let rows = super::super::preview::layout(&raw, "write", 100, false, false).len();
        assert_eq!(rows, if count <= 16 { count } else { 17 }, "{count}");
        assert_eq!(entry.layout.as_ref().unwrap().height, rows + 1, "{count}");
    }
}

#[test]
fn write_preview_rows_and_diff_folding() {
    scenario_write_preview_rows_wrapping_and_scroll_parity();
    scenario_diff_preview_folding_and_unavailable_fallback();
}

fn scenario_write_preview_rows_wrapping_and_scroll_parity() {
    use crate::tool_display::{self, write_body};
    for width in [8, 32, 100] {
        for content in [
            String::new(),
            "first\nsecond\n".into(),
            "中\te\u{301}🙂".repeat(100),
            (0..50).map(|i| format!("line-{i}\n")).collect(),
        ] {
            for expanded in [false, true] {
                let args = json!({"path":"demo.txt","content":content});
                let preview = super::super::preview::layout(
                    &args.to_string(),
                    "write",
                    width,
                    expanded,
                    false,
                );
                for running in [false, true] {
                    let rows = tool_display::body(
                        tool_display::View {
                            name: "write",
                            text: "",
                            arguments: &args,
                            result: None,
                            running,
                            failed: false,
                            expanded,
                            context: DisplayContext::default(),
                        },
                        width,
                        Style::default(),
                    );
                    assert_eq!(
                        preview.iter().map(ToString::to_string).collect::<Vec<_>>(),
                        rows.iter().map(ToString::to_string).collect::<Vec<_>>(),
                        "width={width}, expanded={expanded}, running={running}"
                    );
                    assert!(expanded || rows.len() <= 17);
                }
            }
        }
    }

    for count in [0, 2, 3, 16, 17, 50] {
        let content = (0..count)
            .map(|i| format!("line-{i}\n"))
            .collect::<String>();
        let args = json!({"content":content});
        let expected = if count <= 16 { count } else { 17 };
        assert_eq!(
            super::super::preview::layout(&args.to_string(), "write", 100, false, false).len(),
            expected
        );
        for running in [false, true] {
            let rows = tool_display::body(
                tool_display::View {
                    name: "write",
                    text: "",
                    arguments: &args,
                    result: None,
                    running,
                    failed: false,
                    expanded: false,
                    context: DisplayContext::default(),
                },
                100,
                Style::default(),
            );
            assert_eq!(rows.len(), expected, "running={running}, count={count}");
        }
    }

    for content in [
        format!("first\n{}\n\nlast\n", "0123456789abcdef".repeat(1024)),
        format!("first\n{}\n\nlast\n", "中\te\u{301}🙂".repeat(1024)),
    ] {
        for width in [1, 7, 32, 100] {
            let style = Style::default().fg(palette::edit_added());
            let expanded = write_body(&content, width, true, style);
            let tail = write_body(&content, width, false, style);
            assert_eq!(tail.len(), 17);
            assert_eq!(tail[1..], expanded[expanded.len() - 16..]);
        }
    }

    let mut transcript = Transcript::new();
    transcript.append("You", "older message");
    transcript.append("You", "earlier message");
    let width = 32;
    let height = 24;
    let body_width = usize::from(width - 2);
    let old_row = "a".repeat(body_width);
    arguments(
        &mut transcript,
        "write",
        0,
        r#"{"path":"demo.txt","content":""#,
    );
    arguments(&mut transcript, "write", 0, &old_row.repeat(1024));
    let before = screen(&render(&mut transcript, width, height));
    assert!(before.contains("earlier message"));
    let total = transcript.total;
    let offset = transcript.offset;
    assert!(offset > 0);
    for index in 0..3 {
        let row = format!("{index}:{}", "b".repeat(body_width - 2));
        arguments(&mut transcript, "write", 0, &row);
        let after = screen(&render(&mut transcript, width, height));
        assert!(after.contains(&row), "{after}");
        assert_eq!(
            after
                .lines()
                .position(|line| line.contains("earlier message")),
            before
                .lines()
                .position(|line| line.contains("earlier message"))
        );
        assert_eq!(transcript.total, total);
        assert_eq!(transcript.offset, offset);
        assert_eq!(
            after.lines().filter(|line| line.contains(&old_row)).count(),
            15 - index
        );
    }
}

fn scenario_edit_preview_omits_protocol_rows_and_matches_committed_diff_height() {
    use pp_core::events::{DiffHunk, DiffLine};
    for width in [20, 100] {
        for count in [1, 2, 3, 16, 17, 80] {
            let mut transcript = Transcript::new();
            let lines: Vec<_> = (0..count).map(|i| format!("new-line-{i}\n")).collect();
            let patch = format!(
                "*** Begin Patch\n[demo.rs#ABCD]\n{}\n*** End Patch",
                lines
                    .iter()
                    .enumerate()
                    .map(|(i, line)| format!("PUT >{}:\n+{}", i + 1, line.trim_end_matches('\n')))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            arguments(
                &mut transcript,
                "edit",
                0,
                &json!({"input":patch}).to_string(),
            );
            let index = transcript.argument_previews[&0];
            let entry = &mut transcript.entries[index];
            let text = entry_text(entry, width);
            let preview_height = entry.layout.as_ref().unwrap().height;
            if width == 100 {
                // The title and the bottom border take one line each; a short body is not padded to the cap.
                assert_eq!(preview_height, if count <= 16 { count } else { 17 } + 2);
            }
            assert!(!text.contains("PUT ") && !text.contains("ABCD"), "{text}");
            assert!(entry.file_header().to_string().contains("demo.rs"));
            transcript.progress(AgentEvent::AssistantFinished {
                text: String::new(),
            });
            tool(&mut transcript, "edit", "edit", json!({"input":patch}));
            transcript.progress(AgentEvent::FileChanged {
                id: "edit".into(),
                path: "demo.rs".into(),
                diff: FileDiff::Text {
                    created: false,
                    deleted: false,
                    added: count,
                    removed: 0,
                    hunks: vec![DiffHunk {
                        lines: lines
                            .into_iter()
                            .enumerate()
                            .map(|(i, text)| DiffLine {
                                kind: DiffLineKind::Added,
                                old_line: None,
                                new_line: Some(i + 1),
                                text,
                            })
                            .collect(),
                    }],
                },
            });
            transcript.progress(AgentEvent::ToolFinished {
                id: "edit".into(),
                result: json!({"ok":true}),
            });
            let entry = transcript.entries.last_mut().unwrap();
            entry.ensure_layout(width);
            assert_eq!(
                preview_height,
                entry.layout.as_ref().unwrap().height,
                "width={width}, count={count}"
            );
        }
    }
}

fn scenario_write_arguments_preview_streams_path_and_content_without_byte_limit() {
    let mut transcript = Transcript::new();
    transcript.begin_run();
    arguments(
        &mut transcript,
        "write",
        0,
        r#"{"path":"demo.txt","content":"first\nsecond"#,
    );
    arguments(&mut transcript, "write", 0, "-中\"}");
    let text = screen(&render(&mut transcript, 100, 15));
    for needle in ["Write · demo.txt", "running", "first", "second-中"] {
        assert!(text.contains(needle), "{needle}: {text}");
    }
    assert!(
        !text.contains("preview") && !text.contains("not saved"),
        "{text}"
    );
    assert!(transcript.next_native_batch(100, 1, false).is_none());
    assert!(transcript.next_native_batch(100, 1, true).is_none());
    // The `write` card has no byte limit: it is neither truncated nor marked when it exceeds the 64 KiB of `edit`.
    arguments(
        &mut transcript,
        "write",
        1,
        r#"{"path":"big.txt","content":""#,
    );
    arguments(&mut transcript, "write", 1, &"中".repeat(40_000));
    let index = transcript.argument_previews[&1];
    assert!(
        transcript.entries[index]
            .preview
            .as_deref()
            .unwrap()
            .raw()
            .len()
            > 64 * 1024
    );
    let entry = &mut transcript.entries[index];
    entry.ensure_layout(100);
    let raw = entry.preview.as_deref().unwrap().raw().to_owned();
    let rows = super::super::preview::layout(&raw, "write", 100, false, false)
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 17);
    assert!(rows[0].contains("Ctrl + O to expand"));
    let text = screen(&render(&mut transcript, 100, 60));
    assert!(!text.contains("truncated"), "{text}");
    assert!(text.contains("Ctrl + O to expand"), "{text}");
    // The path stays in the title and the body is still held in full.
    assert!(text.contains("big.txt"), "{text}");
    assert!(raw.contains(r#""path":"big.txt""#));
    transcript.finish_run("Completed", Duration::ZERO, chrono::Local::now());
    assert!(transcript.argument_previews.is_empty());
    let text = screen(&render(&mut transcript, 100, 15));
    assert!(!text.contains("big.txt"), "{text}");
}

#[test]
fn committed_diff_and_edit_card_layout() {
    scenario_committed_diff_survives_result_and_replay_without_reconstructing_old_logs();
    scenario_edit_card_reference_layout_colors_inline_changes_and_narrow_widths();
}

fn scenario_committed_diff_survives_result_and_replay_without_reconstructing_old_logs() {
    let mut transcript = Transcript::new();
    transcript.progress(AgentEvent::ToolStarted {
        id: "edit-1".into(),
        name: "edit".into(),
        arguments: r#"{"path":"demo.txt"}"#.into(),
    });
    transcript.progress(AgentEvent::FileChanged {
        id: "edit-1".into(),
        path: "demo.txt".into(),
        diff: FileDiff::Text {
            deleted: false,
            created: false,
            added: 1,
            removed: 1,
            hunks: vec![pp_core::events::DiffHunk {
                lines: vec![
                    pp_core::events::DiffLine {
                        kind: DiffLineKind::Removed,
                        old_line: Some(1),
                        new_line: None,
                        text: "old\r\n".into(),
                    },
                    pp_core::events::DiffLine {
                        kind: DiffLineKind::Added,
                        old_line: None,
                        new_line: Some(1),
                        text: "old\n".into(),
                    },
                ],
            }],
        },
    });
    transcript.progress(AgentEvent::ToolFinished { id: "edit-1".into(), result: serde_json::json!({"ok":true,"edits_applied":1,"bytes_written":4,"warning":"directory sync warning"}) });
    let buffer = render(&mut transcript, 100, 15);
    let text = screen(&buffer);
    assert!(text.contains("+1/-1"), "{text}");
    assert!(text.contains("CRLF") && text.contains("LF"), "{text}");
    assert!(text.contains("directory sync warning"), "{text}");
    assert!(
        buffer
            .content
            .iter()
            .any(|cell| cell.symbol() == "o" && cell.fg == palette::edit_removed())
    );
    assert!(
        buffer
            .content
            .iter()
            .any(|cell| cell.symbol() == "o" && cell.fg == palette::edit_added())
    );
    let mut old = Transcript::new();
    old.replay(vec![
        ReplayRecord::Event(AgentEvent::ToolStarted {
            id: "old".into(),
            name: "write".into(),
            arguments: r#"{"path":"old.txt","content":"not a real committed diff"}"#.into(),
        }),
        ReplayRecord::Event(AgentEvent::ToolFinished {
            id: "old".into(),
            result: serde_json::json!({"ok":true,"bytes_written":28}),
        }),
    ]);
    let old_screen = screen(&render(&mut old, 100, 12));
    assert!(
        old_screen.contains("not a real committed diff"),
        "{old_screen}"
    );
    assert!(!old_screen.contains("+28 -0"));
}

fn scenario_edit_card_reference_layout_colors_inline_changes_and_narrow_widths() {
    use pp_core::events::DiffHunk;
    use pp_core::events::DiffLine;
    let mut transcript = Transcript::new();
    tool(
        &mut transcript,
        "edit",
        "edit",
        json!({"path":"src/agent/read_tests.rs"}),
    );
    transcript.progress(AgentEvent::FileChanged {
            id: "edit".into(),
            path: "src/agent/read_tests.rs".into(),
            diff: FileDiff::Text { deleted: false, created: false, added: 2, removed: 1,
            hunks: vec![DiffHunk { lines: vec![
                DiffLine { kind: DiffLineKind::Context, old_line: Some(162), new_line: Some(162), text: "        let document = crate::plan::PlanDocument::new().unwrap();\n".into() },
                DiffLine { kind: DiffLineKind::Added, old_line: None, new_line: Some(163), text: "        let execute_workflow = crate::plan::WorkflowState::default();\n".into() },
                DiffLine { kind: DiffLineKind::Context, old_line: Some(163), new_line: Some(164), text: "        for workflow in [\"execute\", \"plan\", \"review\"] {\n".into() },
                DiffLine { kind: DiffLineKind::Removed, old_line: Some(165), new_line: None, text: "                \"execute\" => crate::tools::ToolPolicy::Execute,\n".into() },
                DiffLine { kind: DiffLineKind::Added, old_line: None, new_line: Some(166), text: "                \"execute\" => crate::tools::ToolPolicy::Execute { workflow: &execute_workflow },\n".into() },
            ] }], },
        });
    transcript.progress(AgentEvent::ToolFinished {
        id: "edit".into(),
        result: json!({"ok":true}),
    });
    let buffer = render(&mut transcript, 130, 12);
    let text = screen(&buffer);
    let rows: Vec<_> = text.lines().collect();
    assert!(
        rows[0].starts_with("╭─") && rows[0].ends_with('╮'),
        "{text}"
    );
    assert!(
        rows[0].contains("Edit:") && rows[0].contains("src/agent/read_tests.rs ⟨+2/-1⟩"),
        "{text}"
    );
    assert!(rows[1].contains("162│        let document"), "{text}");
    assert!(
        rows[2].contains("+163│········let execute_workflow"),
        "{text}"
    );
    assert!(rows[4].contains("-165│"), "{text}");
    assert!(rows[6].starts_with('╰') && rows[6].ends_with('╯'), "{text}");
    let theme = palette::classic_tool_theme("edit");
    assert_eq!(buffer[(0, 0)].fg, theme.border);
    assert_eq!(buffer[(2, 0)].fg, theme.icon);
    assert_eq!(buffer[(4, 0)].fg, theme.title);
    assert_eq!(buffer[(14, 1)].fg, palette::edit_keyword());
    assert_eq!(buffer[(6, 2)].fg, palette::edit_meta());
    assert_eq!(buffer[(6, 2)].bg, theme.bg);
    let highlighted: String = (0..130)
        .filter(|&x| buffer[(x, 5)].bg == palette::edit_added())
        .map(|x| buffer[(x, 5)].symbol())
        .collect();
    assert_eq!(highlighted, " { workflow: &execute_workflow }");
    assert!(!text.contains(" · ok"));
    for width in [1, 2, 3, 4, 8, 20, 60, 130] {
        let buffer = render(&mut transcript, width, 100);
        if width >= 8 {
            let top = (0..buffer.area.height)
                .find(|&y| buffer[(0, y)].symbol() == "╭")
                .unwrap();
            assert_eq!(buffer[(width - 1, top)].symbol(), "╮");
            assert_eq!(buffer[(width - 1, top + 1)].symbol(), "│");
        }
    }
}

fn scenario_diff_preview_folding_and_unavailable_fallback() {
    let make_line = |number, text| pp_core::events::DiffLine {
        kind: DiffLineKind::Added,
        old_line: None,
        new_line: Some(number),
        text,
    };
    let diff = FileDiff::Text {
        deleted: false,
        created: false,
        added: 9,
        removed: 0,
        hunks: (1..=9)
            .map(|i| pp_core::events::DiffHunk {
                lines: vec![make_line(i, format!("hunk-{i}\n"))],
            })
            .collect(),
    };
    let collapsed = diff_layout_styled(&diff, 100, false, None)
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(collapsed.contains("hunk-8") && !collapsed.contains("hunk-9"));
    assert!(
        diff_layout_styled(&diff, 100, true, None)
            .iter()
            .any(|row| row.to_string().contains("hunk-9"))
    );
    let diff = FileDiff::Text {
        deleted: false,
        created: false,
        added: 1,
        removed: 0,
        hunks: vec![pp_core::events::DiffHunk {
            lines: vec![make_line(1, format!("{}tail\n", "x".repeat(2000)))],
        }],
    };
    let rows = diff_layout_styled(&diff, 30, false, None);
    let marker = rows
        .iter()
        .position(|row| row.to_string().contains("more lines"))
        .unwrap();
    assert_eq!(marker, 17);
    assert!(!rows.iter().any(|row| row.to_string().contains("tail")));
    assert!(
        diff_layout_styled(&diff, 30, true, None)
            .iter()
            .any(|row| row.to_string().contains("tail"))
    );

    let mut transcript = Transcript::new();
    let content = (0..20)
        .map(|i| format!("saved-{i:02}\n"))
        .collect::<String>();
    tool(
        &mut transcript,
        "write",
        "write",
        json!({"path":"missing-on-disk","content":content}),
    );
    transcript.progress(AgentEvent::FileChanged {
        id: "write".into(),
        path: "missing-on-disk".into(),
        diff: FileDiff::Unavailable {
            reason: "Previous content is not UTF-8; text diff unavailable.".into(),
        },
    });
    transcript.progress(AgentEvent::ToolFinished {
        id: "write".into(),
        result: json!({"ok":true,"bytes_written":content.len(),"warning":"directory sync warning"}),
    });
    let collapsed = screen(&render(&mut transcript, 100, 20));
    assert!(collapsed.contains("saved-04") && collapsed.contains("saved-19"));
    assert!(!collapsed.contains("saved-03"));
    assert!(collapsed.contains("directory sync warning"));
    assert!(matches!(
        transcript.entries[0].body,
        EntryBody::Diff(FileDiff::Unavailable { .. })
    ));
    let mut full = Vec::new();
    transcript
        .write_full_for_test(&mut full, &render(&mut Transcript::new(), 100, 20))
        .unwrap();
    let mut parser = crate::test_terminal_parser(80, 100, 0);
    parser.process(&full);
    let expanded = parser.screen().contents();
    assert!(expanded.contains("saved-00") && expanded.contains("saved-19"));
}

#[test]
fn builtin_preview_fields_are_scoped_and_visible_before_completion() {
    let cases = [
        ("read", r#"{"path":"src/lib.rs"#, "src/lib.rs"),
        (
            "edit",
            r#"{"path":"demo.rs","edits":[{"newText":"edit-marker"#,
            "edit-marker",
        ),
        (
            "write",
            r#"{"path":"out.txt","content":"write-marker"#,
            "write-marker",
        ),
        (
            "bash",
            r#"{"":{"command":"HIDDEN"},"nested":{"command":"HIDDEN"},"command":"echo \u001b[31mhello"#,
            "hello",
        ),
        ("bash_task", r#"{"action":"stop","task_id":"bg-12"#, "bg-12"),
        (
            "eval",
            r#"{"language":"py","title":"Check","code":"print(\"hello\")"#,
            "print(\"hello\")",
        ),
        ("rg", r#"{"pattern":"Option","path":"src"#, "Option"),
        ("glob", r#"{"pattern":"*.rs"#, "*.rs"),
        ("ast_grep", r#"{"pattern":"foo($A)"#, "foo($A)"),
        (
            "ast_edit",
            r#"{"action":"preview","ops":[{"replacement":"foo($B)"#,
            "AST Edit",
        ),
        ("find", r#"{"query":"search-target"#, "search-target"),
        ("web_search", r#"{"query":"history"#, "history"),
        (
            "lsp",
            r#"{"action":"definition","file":"main.rs"#,
            "main.rs",
        ),
        (
            "task",
            r#"{"tasks":[{"role":"fast","task":"Inspect files"#,
            "Inspect files",
        ),
        ("wait", r#"{"run_ids":["r7"#, "Preparing wait"),
        ("checkpoint", r#"{"goal":"find callers"#, "find callers"),
        ("rewind", r#"{"report":"found callers"#, "found callers"),
        ("plan_submit", "{}", "Plan submit"),
        ("yield", r#"{"data":{"secret":"HIDDEN"#, "Yield"),
        ("mcp_search", r#"{"query":"lookup"#, "lookup"),
        (
            "mcp_call",
            r#"{"arguments":{"tool":"HIDDEN"},"server":"mem","tool":"authorized-target"#,
            "mem/authorized-target",
        ),
    ];
    for (tool, raw, expected) in cases {
        let mut t = Transcript::new();
        t.begin_run();
        // Split escape sequences and object keys across transport events.
        for chunk in raw.as_bytes().chunks(2) {
            arguments(&mut t, tool, 0, std::str::from_utf8(chunk).unwrap());
        }
        let view = screen(&render(&mut t, 100, 12));
        assert!(
            view.contains(expected)
                && !view.contains("HIDDEN")
                && !view.contains('\x1b')
                && !view.contains("Generating")
                && !view.contains("not saved"),
            "{tool}: {view}"
        );
        assert!(t.next_native_batch(100, 1, true).is_none());
        t.fail();
        assert!(t.argument_previews.is_empty());
    }
    // `ask` and `todo` stay hidden while streaming, matching their running cards.
    for (tool, raw) in [
        (
            "ask",
            r#"{"questions":[{"options":[{"label":"Review now"}]}]}"#,
        ),
        ("todo", r#"{"op":"init","list":[{"items":["first"]}]}"#),
    ] {
        let mut t = Transcript::new();
        t.begin_run();
        arguments(&mut t, tool, 0, raw);
        let view = screen(&render(&mut t, 100, 12));
        assert!(view.trim().is_empty(), "{tool}: {view}");
        assert!(t.next_native_batch(100, 1, true).is_none());
        t.fail();
        assert!(t.argument_previews.is_empty());
    }
    let mut t = Transcript::new();
    t.begin_run();
    arguments(&mut t, "bash", 0, r#"{"command":"printf \uD83D"#);
    arguments(&mut t, "bash", 0, r#"\uDE42"#);
    // A surrogate pair must survive a split stream.
    assert!(screen(&render(&mut t, 100, 12)).contains("printf 🙂"));
    arguments(&mut t, "mcp__external__tool", 1, r#"{"command":"HIDDEN"#);
    assert!(!t.argument_previews.contains_key(&1));
}

#[test]
fn streaming_cards_match_started_cards_and_adopt_in_place_across_styles() {
    use crate::theme;
    use pp_config::config::{IconMode, Theme, ToolStyle};

    let cases = [
        ("bash", json!({"command": "cargo test --locked"})),
        (
            "eval",
            json!({"language": "py", "title": "Inspect", "code": "print(1 + 2)"}),
        ),
        (
            "read",
            json!({"path": "src/lib.rs", "offset": 1, "limit": 20}),
        ),
        ("rg", json!({"pattern": "ToolStyle", "path": "crates"})),
        ("glob", json!({"pattern": "*.rs", "path": "src"})),
        ("web_search", json!({"query": "rust traits"})),
        (
            "write",
            json!({"path": "out.txt", "content": "alpha\nbeta\n"}),
        ),
        (
            "task",
            json!({"tasks": [{"name": "Scout", "role": "fast", "task": "Check files"}]}),
        ),
        (
            "lsp",
            json!({"action": "definition", "file": "src/main.rs"}),
        ),
        ("mcp_call", json!({"server": "memory", "tool": "search"})),
    ];

    for style in ToolStyle::ALL {
        theme::set_active_appearance(Theme::Default, IconMode::Nerd, style);
        for (name, args) in &cases {
            let raw = args.to_string();
            let mut streamed = Transcript::new();
            streamed.begin_run();
            arguments(&mut streamed, name, 0, &raw);
            let before_start = screen(&render(&mut streamed, 90, 16));
            assert!(
                !before_start.contains("preview")
                    && !before_start.contains("not saved")
                    && !before_start.contains("Generating"),
                "{style:?} {name}: {before_start}"
            );

            // In-place adoption on ToolStarted keeps entry count = 1 and renders identically.
            streamed.progress(AgentEvent::AssistantFinished {
                text: String::new(),
            });
            streamed.progress(AgentEvent::ToolStarted {
                id: "call-1".into(),
                name: (*name).into(),
                arguments: raw.clone(),
            });
            assert_eq!(streamed.entries.len(), 1, "{style:?} {name}");
            assert!(streamed.argument_previews.is_empty(), "{style:?} {name}");
            let after_start = screen(&render(&mut streamed, 90, 16));
            assert_eq!(before_start, after_start, "{style:?} {name}");
        }
    }
    theme::set_active_appearance(Theme::Default, IconMode::Nerd, ToolStyle::Classic);

    // An adopted `edit` retains its diff body across ToolStarted until FileChanged arrives,
    // and updates cleanly if a PreToolUse hook rewrites its arguments.
    let mut edit = Transcript::new();
    edit.begin_run();
    let initial =
        json!({"path": "demo.rs", "edits": [{"oldText": "old", "newText": "new"}]}).to_string();
    arguments(&mut edit, "edit", 0, &initial);
    let rewritten =
        json!({"path": "demo.rs", "edits": [{"oldText": "old", "newText": "rewritten"}]})
            .to_string();
    edit.progress(AgentEvent::ToolStarted {
        id: "edit-1".into(),
        name: "edit".into(),
        arguments: rewritten,
    });
    assert_eq!(edit.entries.len(), 1);
    assert!(edit.argument_previews.is_empty());
    let running_screen = screen(&render(&mut edit, 90, 12));
    assert!(
        running_screen.contains("+   │rewritten") && !running_screen.contains("+   │new"),
        "{running_screen}"
    );
    // Clear previews must never drop an already-adopted running edit card.
    edit.clear_argument_previews();
    assert_eq!(edit.entries.len(), 1);
    edit.progress(AgentEvent::ToolFinished {
        id: "edit-1".into(),
        result: json!({"ok": false, "error": "edit failed"}),
    });
    let failed_screen = screen(&render(&mut edit, 90, 12));
    assert!(
        failed_screen.contains("edit failed") && !failed_screen.contains("+   │rewritten"),
        "{failed_screen}"
    );

    // `bash_task` reusing an existing background shell card discards its temporary preview.
    let mut bg = Transcript::new();
    bg.begin_run();
    tool(
        &mut bg,
        "bg-start",
        "bash",
        json!({"command": "sleep 5", "mode": "background"}),
    );
    bg.progress(AgentEvent::ToolFinished {
        id: "bg-start".into(),
        result: json!({"ok": true, "task_id": "bg-1", "status": "running", "output": "started"}),
    });
    arguments(
        &mut bg,
        "bash_task",
        0,
        r#"{"action":"status","task_id":"bg-1"}"#,
    );
    assert_eq!(bg.entries.len(), 2);
    tool(
        &mut bg,
        "bg-poll",
        "bash_task",
        json!({"action": "status", "task_id": "bg-1"}),
    );
    assert_eq!(bg.entries.len(), 1);
    assert!(bg.argument_previews.is_empty());
}
