use super::*;

#[test]
fn mcp_preview_title_folding_and_read_group() {
    scenario_mcp_preview_title_colors_and_global_tool_folding();
    scenario_read_group_cache_and_status_clock_animation();
}

fn scenario_mcp_preview_title_colors_and_global_tool_folding() {
    for structured in [false, true] {
        let mut transcript = Transcript::new();
        tool(
            &mut transcript,
            "arch",
            if structured {
                "mcp_call"
            } else {
                "mcp__codebase__get_architecture"
            },
            if structured {
                json!({"tool":"mcp__codebase__get_architecture","arguments":{"scope":"src"}})
            } else {
                json!({"scope":"src"})
            },
        );
        let running = screen(&render(&mut transcript, 80, 8));
        assert!(running.contains("codebase/get_architecture"), "{running}");
        assert!(running.contains(r#"└─ scope="src""#), "{running}");
        assert!(!running.contains("mcp__codebase__"), "{running}");
        let data = json!({"total_nodes": 42, "clusters": [{
            "label": "Agent", "members": 12, "top_nodes": ["run", "save"],
            "detail": {"retained": "expanded detail"}
        }]});
        let result = if structured {
            json!({"ok": true, "result": {"structuredContent": data, "content": []}})
        } else {
            json!({"ok": true, "result": {"content": [{"type":"text", "text":data.to_string()}]}})
        };
        transcript.progress(AgentEvent::ToolFinished {
            id: "arch".into(),
            result: result.clone(),
        });
        let collapsed = screen(&render(&mut transcript, 110, 30));
        for expected in [
            "total_nodes: 42",
            "clusters: 1 item",
            "label: Agent",
            "members: 12",
            "Ctrl + O to expand",
        ] {
            assert!(collapsed.contains(expected), "{collapsed}");
        }
        assert!(!collapsed.contains("expanded detail"));
        transcript.toggle_tool_output();
        let expanded = screen(&render(&mut transcript, 110, 30));
        assert!(expanded.contains("expanded detail"), "{expanded}");
        assert!(expanded.contains(r#"└─ scope: "src""#), "{expanded}");
        assert!(expanded.contains("▾ Arguments"), "{expanded}");
        assert!(expanded.contains("▾ Result"), "{expanded}");
        assert!(expanded.contains("└─ retained:"), "{expanded}");
        assert!(!expanded.contains("mcp__codebase__"), "{expanded}");
        assert_eq!(transcript.entries[0].result.as_ref(), Some(&result));
        transcript.toggle_tool_output();
        assert_eq!(screen(&render(&mut transcript, 110, 30)), collapsed);
    }

    for (name, arguments, server) in [
        (
            "mcp__codebase-memory-mcp__search_graph",
            json!({}),
            "codebase-memory-mcp",
        ),
        (
            "mcp_call",
            json!({"tool": "mcp__codebase-memory-mcp__search_graph"}),
            "codebase-memory-mcp",
        ),
        (
            "mcp_call",
            json!({"server": "codebase-memory-mcp", "tool": "search_graph"}),
            "codebase-memory-mcp",
        ),
        ("mcp_call", json!({"tool": "search_graph"}), "?"),
    ] {
        let mut transcript = Transcript::new();
        tool(&mut transcript, "graph", name, arguments);
        transcript.progress(AgentEvent::ToolFinished {
            id: "graph".into(),
            result: json!({"ok": true, "result": {"content": []}}),
        });
        let buffer = render(&mut transcript, 90, 12);
        let text = screen(&buffer);
        assert!(text.contains("(no output)"), "{text}");
        let title = format!("{server}/search_graph");
        let row = (0..buffer.area.height)
            .find(|row| {
                let line: String = (0..buffer.area.width)
                    .map(|x| buffer[(x, *row)].symbol())
                    .collect();
                line.contains(&title)
            })
            .unwrap_or_else(|| panic!("Missing {title:?}:\n{text}"));
        let color_at = |needle: &str| {
            let line: String = (0..buffer.area.width)
                .map(|x| buffer[(x, row)].symbol())
                .collect();
            let start = line.find(needle).expect(needle);
            let column =
                u16::try_from(line[..start].chars().count()).expect("title row width is bounded");
            buffer[(column, row)].fg
        };
        let theme = palette::classic_tool_theme(name);
        assert_eq!(color_at("/"), palette::activity());
        assert_eq!(color_at(server), palette::mcp_server());
        assert_eq!(
            color_at("search_graph"),
            palette::classic_mcp_target_color(theme.title)
        );
    }

    {
        let mut transcript = Transcript::with_read_preview(true);
        for name in [
            "bash",
            "bash_task",
            "read",
            "rg",
            "find",
            "mcp__server__tool",
        ] {
            tool(&mut transcript, name, name, json!({}));
            transcript.entries.last_mut().unwrap().text = (0..20)
                .map(|i| format!("{name}-{i:02}"))
                .collect::<Vec<_>>()
                .join("\n");
        }
        transcript.toggle_tool_output();
        for entry in &mut transcript.entries {
            let name = entry.tool.clone().unwrap();
            assert_eq!(entry.expanded, name != "read");
            let text = entry_text(entry, 100);
            if name == "read" {
                assert!(!text.contains("read-00") && !text.contains("read-19"));
                continue;
            }
            assert!(text.contains(&format!("{name}-00")));
            assert_eq!(
                text.contains(&format!("{name}-19")),
                !name.starts_with("mcp__")
            );
        }
        tool(&mut transcript, "live", "bash", json!({"command":"live"}));
        transcript.progress(AgentEvent::ToolOutput {
            id: "live".into(),
            stream: OutputStream::Stdout,
            text: (0..20).map(|i| format!("live-{i:02}\n")).collect(),
        });
        assert!(entry_text(transcript.entries.last_mut().unwrap(), 100).contains("live-00"));
        transcript.toggle_tool_output();
        assert!(transcript.entries.iter().all(|entry| !entry.expanded));
        let text = entry_text(transcript.entries.last_mut().unwrap(), 100);
        assert!(!text.contains("live-00"));
        assert!(text.contains("10 earlier lines") && text.contains("live-19"));
        transcript.progress(AgentEvent::ToolOutput {
            id: "live".into(),
            stream: OutputStream::Stdout,
            text: "live-20\n".into(),
        });
        assert!(
            entry_text(transcript.entries.last_mut().unwrap(), 100).contains("11 earlier lines")
        );
        transcript.progress(AgentEvent::ToolFinished {
            id: "live".into(),
            result: json!({"ok":false,"error":"failed\n".repeat(20)}),
        });
        assert_eq!(
            transcript.entries.last().unwrap().status,
            EntryStatus::Failed
        );
        assert!(entry_text(transcript.entries.last_mut().unwrap(), 100).contains("to expand"));
    }
}

fn scenario_read_group_cache_and_status_clock_animation() {
    {
        let mut transcript = Transcript::new();
        for id in ["one", "two", "three"] {
            tool(&mut transcript, id, "read", json!({"path":id,"offset":20}));
        }
        let text = screen(&render(&mut transcript, 100, 30));
        assert!(
            text.contains("Read (3)") && text.contains("three:20 · running"),
            "{text}"
        );
        transcript.progress(AgentEvent::ToolFinished {
            id: "one".into(),
            result: json!({"ok":true,"content":"one-body","lines_read":2}),
        });
        let text = screen(&render(&mut transcript, 100, 30));
        assert!(
            text.contains("Read (3)") && text.contains("one:20-21") && !text.contains(" · ok"),
            "{text}"
        );
        transcript.progress(AgentEvent::ToolFinished {
            id: "two".into(),
            result: json!({"ok":false,"error":"second read failure"}),
        });
        let text = screen(&render(&mut transcript, 100, 30));
        for expected in [
            "one:20-21",
            "two:20 · failed",
            "second read failure",
            "three:20 · running",
        ] {
            assert!(text.contains(expected), "{expected}: {text}");
        }
        assert!(
            !text.contains("Read (3)") && !text.contains("Read (2)"),
            "{text}"
        );
        transcript.progress(AgentEvent::ToolFinished {
            id: "three".into(),
            result: json!({"ok":true,"content":"three-body","lines_read":3,"truncated":true}),
        });
        let text = screen(&render(&mut transcript, 100, 30));
        for expected in [
            "one:20-21",
            "second read failure",
            "three:20-22 · truncated",
        ] {
            assert!(text.contains(expected), "{expected}: {text}");
        }
        assert!(
            !text.contains("Read (3)") && !text.contains("Read (2)"),
            "{text}"
        );

        let mut transcript = Transcript::new();
        for id in ["first", "second"] {
            tool(&mut transcript, id, "read", json!({"path":id}));
            transcript.progress(AgentEvent::ToolOutput {
                id: id.into(),
                stream: OutputStream::Stdout,
                text: format!("{id}-partial-output"),
            });
        }
        assert!(screen(&render(&mut transcript, 100, 30)).contains("Read (2)"));
        transcript.fail();
        let text = screen(&render(&mut transcript, 100, 30));
        for expected in ["first · failed", "second · failed"] {
            assert!(text.contains(expected), "{expected}: {text}");
        }
        assert!(!text.contains("partial-output"), "{text}");
        assert!(
            !text.contains("Read (3)") && !text.contains("Read (2)"),
            "{text}"
        );
    }

    for paths in [vec!["one"], vec!["one", "two"], vec!["skill://rust"]] {
        let mut transcript = Transcript::new();
        let started = Instant::now();
        for path in &paths {
            tool(&mut transcript, path, "read", json!({"path":path}));
            transcript.entries.last_mut().unwrap().started = Some(started);
        }
        let initial = render(&mut transcript, 80, 20);
        let status_column = |buffer: &Buffer| {
            (0..buffer.area.width)
                .rfind(|&column| buffer[(column, 0)].symbol() != " ")
                .unwrap()
        };
        assert_eq!(initial[(2, 0)].symbol(), "\u{f0219}");
        assert_eq!(initial[(status_column(&initial), 0)].symbol(), "\u{f1456}");
        let count = if paths.len() > 1 {
            format!("Read ({})", paths.len())
        } else {
            "Read".into()
        };
        assert!(screen(&initial).contains(&count));
        assert!(!screen(&initial).contains("Read (1)"));
        transcript.tick(started + Duration::from_millis(120));
        let next = render(&mut transcript, 80, 20);
        assert_eq!(next[(status_column(&next), 0)].symbol(), "\u{f144b}");
        if paths.len() == 2 {
            transcript.progress(AgentEvent::ToolFinished {
                id: "one".into(),
                result: json!({"ok":true,"content":"body"}),
            });
            let partial = render(&mut transcript, 80, 20);
            assert_eq!(partial[(status_column(&partial), 0)].symbol(), "\u{f144b}");
        }
        transcript.progress(AgentEvent::ToolFinished {
            id: paths.last().unwrap().to_string(),
            result: json!({"ok":true,"content":"body"}),
        });
        let complete = render(&mut transcript, 80, 20);
        let status = &complete[(status_column(&complete), 0)];
        assert_eq!(status.symbol(), "\u{f00c}");
        assert_eq!(status.fg, palette::added());
        assert!(!screen(&complete).contains("Read (1)"));
        assert!(!transcript.tick(started + Duration::from_secs(2)));
        assert_eq!(screen(&complete), screen(&render(&mut transcript, 80, 20)));
    }
}

#[test]
fn read_summary_and_file_tool_paths() {
    scenario_read_summary_colors_wrapping_and_replay();
    scenario_file_tool_paths_are_shortened_and_preserve_arguments();
}

fn scenario_read_summary_colors_wrapping_and_replay() {
    let mut transcript = Transcript::new();
    let path = "dir/a:2 file.rs";
    tool(
        &mut transcript,
        "read",
        "read",
        json!({"path":path,"offset":3,"limit":2}),
    );
    transcript.progress(AgentEvent::ToolFinished {
        id: "read".into(),
        result: json!({"ok":true,"source":path,"lines_read":2,"truncated":true}),
    });
    let buffer = render(&mut transcript, 80, 10);
    let text = screen(&buffer);
    assert!(
        text.contains("Read · dir/a:2 file.rs:3-4 · truncated \u{f00c}"),
        "{text}"
    );
    assert!(!text.contains(" · ok"));
    let rows: Vec<_> = text.lines().map(str::trim_end).collect();
    assert_eq!(rows[1], "");
    assert_eq!(transcript.entries[0].layout.as_ref().unwrap().height, 1);
    let start = rows[0].find(path).unwrap();
    let start = Line::raw(&rows[0][..start]).width();
    for column in start..start + path.len() {
        assert_eq!(buffer[(column as u16, 0)].fg, palette::read_summary_path());
    }
    assert_eq!(
        buffer[((start + path.len()) as u16, 0)].fg,
        palette::activity()
    );

    let mut grouped = Transcript::new();
    grouped.append("Assistant", "before");
    let files = [
        ("src/tools.rs", 184, 707),
        ("src/agent/plan_workflow.rs", 1, 315),
        ("src/events.rs", 1, 170),
        ("src/agent.rs", 1430, 1600),
    ];
    for (p, s, e) in files {
        tool(&mut grouped, p, "read", json!({"path":p}));
        grouped.progress(AgentEvent::ToolFinished {
            id: p.into(),
            result: json!({"ok":true,"source":p,"ranges":[{"start":s,"end":e}],"content":"retained body"}),
        });
    }
    grouped.append("Assistant", "after");
    let buffer = render(&mut grouped, 80, 10);
    let text = screen(&buffer);
    assert_eq!(
        text.lines().take(9).map(str::trim_end).collect::<Vec<_>>(),
        [
            "  before",
            "",
            "  \u{f0219} Read (4) \u{f00c}",
            "    ├─ src/tools.rs:184-707",
            "    ├─ src/agent/plan_workflow.rs:1-315",
            "    ├─ src/events.rs:1-170",
            "    └─ src/agent.rs:1430-1600",
            "",
            "  after",
        ]
    );
    assert_eq!(grouped.entries[1].layout.as_ref().unwrap().height, 5);
    assert_eq!(buffer[(13, 2)].fg, palette::added());
    assert_eq!(buffer[(9, 2)].fg, palette::read_summary_meta());
    let read_bg = palette::classic_tool_theme("read").bg;
    for row in 1..8 {
        let expected_bg = if (2..7).contains(&row) {
            read_bg
        } else {
            Color::Reset
        };
        for col in 0..80 {
            assert_eq!(buffer[(col, row)].bg, expected_bg);
            assert!(!buffer[(col, row)].modifier.contains(Modifier::BOLD));
        }
        if (3..7).contains(&row) {
            assert_eq!(buffer[(4, row)].fg, palette::read_summary_meta());
            assert_eq!(buffer[(7, row)].fg, palette::read_summary_path());
        }
    }
    assert_eq!(buffer[(19, 3)].fg, palette::activity());
    let narrow = screen(&render(&mut grouped, 20, 20));
    assert!(narrow.contains("    │  n_workflow.rs"), "{narrow}");
    assert!(narrow.contains("    └─ src/agent.rs:"), "{narrow}");
    assert_eq!(grouped.entries.len(), 6);
    assert!(
        grouped
            .entries
            .iter()
            .filter(|entry| entry.tool.as_deref() == Some("read"))
            .all(|entry| entry.text == "retained body")
    );

    let mut replayed = Transcript::new();
    for (id, offset) in [("one", 1), ("two", 20)] {
        tool(
            &mut replayed,
            id,
            "read",
            json!({"path":id,"offset":offset}),
        );
        replayed.progress(AgentEvent::ToolFinished {
            id: id.into(),
            result: json!({"ok":true,"content":format!("{id}-body\n"),"lines_read":1}),
        });
    }
    let text = screen(&render(&mut replayed, 100, 15));
    assert!(
        text.contains("Read (2)") && text.contains("one:1-1") && text.contains("two:20-20"),
        "{text}"
    );
    assert!(!text.contains("one-body") && !text.contains("two-body"));
    assert_eq!(replayed.entries.len(), 2);
    replayed.append("Assistant", "read group boundary");
    tool(&mut replayed, "failed", "read", json!({"path":"missing"}));
    replayed.progress(AgentEvent::ToolFinished {
        id: "failed".into(),
        result: json!({"ok":false,"error":"read failure is visible"}),
    });
    let snapshot = render(&mut replayed, 100, 20);
    assert!(screen(&snapshot).contains("read failure is visible"));
    let mut output = Vec::new();
    replayed
        .write_full_for_test(&mut output, &snapshot)
        .unwrap();
    let mut parser = crate::test_terminal_parser(80, 100, 0);
    parser.process(&output);
    let full = parser.screen().contents();
    assert!(
        full.contains("one:1-1")
            && full.contains("two:20-20")
            && !full.contains("one-body")
            && !full.contains("two-body"),
        "{full}"
    );
}

#[test]
fn tool_preview_toggle_and_ask_card() {
    scenario_tool_preview_and_toggle_anchors_history();
    scenario_ask_card_lifecycle_and_details();
}

fn scenario_tool_preview_and_toggle_anchors_history() {
    for count in [3, 4] {
        let mut transcript = Transcript::with_read_preview(true);
        tool(&mut transcript, "read", "read", json!({"path":"file"}));
        transcript.progress(AgentEvent::ToolFinished {
            id: "read".into(),
            result: json!({"ok":true,"content":(0..count).map(|i|format!("line-{i:02}")).collect::<Vec<_>>().join("\n")}),
        });
        let text = entry_text(&mut transcript.entries[0], 80);
        assert!(!text.contains("to expand") && !text.contains("line-"));
    }
    let mut transcript = Transcript::with_read_preview(true);
    tool(&mut transcript, "long", "read", json!({}));
    transcript.entries[0].text = format!("{}\n{}", "中😀".repeat(9000), "tail\n");
    assert!(!entry_text(&mut transcript.entries[0], 10).contains("to expand"));
    let body = "unchanged\n".repeat(20);
    for label in ["You", "Assistant", "Help"] {
        transcript.append(label, &body);
    }
    transcript.progress(AgentEvent::ThinkingDelta { text: body.clone() });
    tool(
        &mut transcript,
        "ask",
        "ask",
        json!({"questions":[{"id":"q","question":body,"options":[]}]}),
    );
    let before: Vec<_> = transcript.entries[1..]
        .iter_mut()
        .map(|entry| entry_text(entry, 80))
        .collect();
    transcript.toggle_tool_output();
    transcript.toggle_tool_output();
    let after: Vec<_> = transcript.entries[1..]
        .iter_mut()
        .map(|entry| entry_text(entry, 80))
        .collect();
    assert_eq!(before, after);
    assert!(matches!(
        transcript.entries.last().unwrap().body,
        EntryBody::Ask(_)
    ));

    let mut anchored = Transcript::with_read_preview(true);
    for i in 0..3 {
        tool(
            &mut anchored,
            &format!("r{i}"),
            "custom",
            json!({"path":format!("file{i}")}),
        );
        anchored.progress(AgentEvent::ToolFinished {
            id: format!("r{i}"),
            result: json!({"ok":true,"content":(0..40).map(|j| format!("file{i}-{j:02}")).collect::<Vec<_>>().join("\n")}),
        });
    }
    render(&mut anchored, 100, 10);
    let first_height = anchored.entries[0].layout.as_ref().unwrap().height;
    anchored.follow_bottom = false;
    anchored.offset = first_height + 1;
    assert!(screen(&render(&mut anchored, 100, 10)).contains("Custom · file1"));
    anchored.toggle_tool_output();
    assert!(!anchored.follow_bottom);
    assert!(screen(&render(&mut anchored, 100, 10)).contains("Custom · file1"));
    anchored.offset += 30;
    anchored.toggle_tool_output();
    let start = anchored.entries[0].layout.as_ref().unwrap().height + 1;
    let end = start + anchored.entries[1].layout.as_ref().unwrap().height;
    assert!((start..=end).contains(&anchored.offset));
    let snapshot = render(&mut anchored, 100, 10);
    let mut output = Vec::new();
    anchored
        .write_full_for_test(&mut output, &snapshot)
        .unwrap();
    let mut parser = crate::test_terminal_parser(200, 100, 0);
    parser.process(&output);
    let text = parser.screen().contents();
    for i in 0..3 {
        assert!(text.contains(&format!("file{i}-39")), "{text}");
    }
    assert!(!text.contains("to expand"));
    assert!(!Transcript::with_read_preview(true).tools_expanded);
}

fn scenario_ask_card_lifecycle_and_details() {
    for outcome in ["answered", "cancelled", "interrupted", "invalid"] {
        let mut transcript = Transcript::new();
        transcript.append("Assistant", "previous-message");
        tool(
            &mut transcript,
            "ask-card",
            "ask",
            json!({"questions":[{
                "id":"db", "question":"Database question?",
                "options":[{"label":"SQLite","preview":"preview-detail"}]
            }]}),
        );
        for width in [80, 32, 80] {
            let text = screen(&render(&mut transcript, width, 30));
            assert!(text.contains("previous-message"));
            for hidden in [
                "Database question?",
                "SQLite",
                "preview-detail",
                "Ask · running",
            ] {
                assert!(
                    !text.contains(hidden),
                    "the ask card must stay hidden while waiting: {text}"
                );
            }
            assert!(transcript.has_running_ask("ask-card"));
            assert_eq!(transcript.entries[1].layout.as_ref().unwrap().height, 0);
        }
        let native = retire_native(&mut transcript, 80, 30, false);
        assert!(!native.contains("Database question?"));
        match outcome {
            "answered" => transcript.progress(AgentEvent::ToolFinished {
                id: "ask-card".into(),
                result: json!({"ok":true,"answers":[{
                    "id":"db","selected_options":["SQLite"],"custom_input":null
                }]}),
            }),
            "cancelled" => transcript.progress(AgentEvent::ToolFinished {
                id: "ask-card".into(),
                result: json!({"ok":false,"cancelled":true}),
            }),
            "invalid" => transcript.progress(AgentEvent::ToolFinished {
                id: "ask-card".into(),
                result: json!({"ok":true,"answers":[]}),
            }),
            _ => transcript.fail(),
        }
        let text = screen(&render(&mut transcript, 80, 30));
        assert!(
            text.lines().any(|line| line.trim_end().ends_with(" Ask")),
            "the ask card title must end at its label: {text}"
        );
        let expected = if outcome == "invalid" {
            "invalid ask response"
        } else {
            "Database question?"
        };
        assert!(
            text.contains(expected),
            "the record must be kept once it finishes: {text}"
        );
        transcript.append("Assistant", "after-ask");
        let native = retire_native(&mut transcript, 80, 1, true);
        assert_eq!(
            native.matches(expected).count(),
            1,
            "the history must be committed exactly once: {native}"
        );
        assert!(retire_native(&mut transcript, 80, 1, true).is_empty());
    }

    let args = pp_core::interaction::AskArgs::parse(
        &json!({"questions":[{
            "id":"db", "question":"Database question?", "options":[{
                "label":"SQLite", "description":"description-marker\u{1b}",
                "preview":"**Preview**\n\nline-one\n\nline-two\n\npreview-tail"
            }, {"label":"Postgres", "description":"other-description"}]
        }]})
        .to_string(),
    )
    .unwrap();
    let mut block = AskBlock::new(args);
    let text = block
        .layout(80)
        .iter()
        .map(Line::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "Database question?",
        "󰐽 SQLite",
        "description-marker",
        "Preview",
        "preview-tail",
        "other-description",
    ] {
        assert!(
            text.contains(expected),
            "the message must show the full details: {text}"
        );
    }
    assert!(!text.contains('\u{1b}'));
    assert!(
        !text.contains("**Preview**"),
        "the preview must render as Markdown"
    );
    assert!(block.finish(&json!({"ok":true,"answers":[{
        "id":"db", "selected_options":["SQLite"], "custom_input":null
    }]})));
    for width in [32, 80] {
        let text = block
            .layout(width)
            .iter()
            .map(Line::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "󰐾 SQLite",
            "description-marker",
            "preview-tail",
            "󰐽 Postgres",
            "other-description",
        ] {
            assert!(
                text.contains(expected),
                "the details must survive the answer and the resize: {text}"
            );
        }
    }
}

fn scenario_file_tool_paths_are_shortened_and_preserve_arguments() {
    for (path, expected) in [
        ("/project/AGENTS.md", "AGENTS.md"),
        ("/project/src/中文 file.rs", "src/中文 file.rs"),
        ("src/main.rs", "src/main.rs"),
        ("/project-other/main.rs", "/project-other/main.rs"),
        ("/external/main.rs", "/external/main.rs"),
        (
            "/project/../external/main.rs",
            "/project/../external/main.rs",
        ),
    ] {
        for name in ["read", "write", "edit"] {
            let mut transcript = Transcript::new().with_cwd(std::path::Path::new("/project"));
            let arguments = json!({"path": path});
            tool(&mut transcript, "file", name, arguments.clone());
            for finished in [false, true] {
                if finished {
                    transcript.progress(AgentEvent::ToolFinished {
                        id: "file".into(),
                        result: json!({"ok": true, "source": path, "content": "body", "bytes_written": 4}),
                    });
                }
                let entry = &mut transcript.entries[0];
                let header = if name == "read" {
                    TranscriptEntry::read_summary(std::slice::from_ref(entry))[0].to_string()
                } else if name == "edit" {
                    entry.file_header().to_string()
                } else {
                    entry_text(entry, 200)
                };
                assert!(header.contains(expected), "{name}: {header}");
                if expected != path {
                    assert!(!header.contains(path), "{name}: {header}");
                }
                assert_eq!(entry.arguments, arguments);
            }
        }
    }

    let mut transcript = Transcript::new().with_cwd(std::path::Path::new("/project"));
    tool(
        &mut transcript,
        "read",
        "read",
        json!({"path": "AGENTS.md"}),
    );
    transcript.progress(AgentEvent::ToolFinished {
        id: "read".into(),
        result: json!({"ok": true, "source": "/project/AGENTS.md", "content": "rules"}),
    });
    let header = TranscriptEntry::read_summary(&transcript.entries)[0].to_string();
    assert!(header.contains("AGENTS.md"));
    assert!(!header.contains("/project/"));
    tool(
        &mut transcript,
        "edit",
        "edit",
        json!({"input": "[/project/src/main.rs#ABCD]\nPUT 1.=1:\n+new"}),
    );
    let header = transcript.entries[1].file_header().to_string();
    assert!(header.contains("src/main.rs"));
    assert!(!header.contains("/project/"));
    for (index, name) in ["edit", "write"].into_iter().enumerate() {
        transcript.preview_arguments(
            index as u32,
            name,
            r#"{"path":"/project/src/预览.rs","content":"body"}"#,
        );
        let header = transcript.entries.last().unwrap().file_header().to_string();
        assert!(header.contains("src/预览.rs"));
        assert!(!header.contains("/project/"));
    }
    let mut fresh = transcript.fresh();
    tool(
        &mut fresh,
        "read",
        "read",
        json!({"path": "/project/AGENTS.md"}),
    );
    let header = TranscriptEntry::read_summary(&fresh.entries)[0].to_string();
    assert!(header.contains("AGENTS.md"));
    assert!(!header.contains("/project/"));
}
