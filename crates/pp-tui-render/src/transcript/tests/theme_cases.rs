use super::*;

#[test]
fn thinking_markdown_highlighting_and_theme_styles() {
    scenario_streaming_backgrounds_roles_and_thinking_styles();
    scenario_classic_tool_titles_reserve_columns_for_icons();
    scenario_thinking_turns_markdown_highlights_and_streaming_deltas();
}

fn scenario_streaming_backgrounds_roles_and_thinking_styles() {
    for kind in [EntryKind::Rg, EntryKind::Data] {
        let mut transcript = Transcript::new();
        let tool = kind == EntryKind::Rg;
        let mut entry = TranscriptEntry::new(
            kind,
            "title".into(),
            "  body 😀\n\n    code".into(),
            tool.then(|| "tool".into()),
        );
        entry.status = EntryStatus::Failed;
        transcript.entries.push(entry);
        let buffer = render(&mut transcript, 60, 8);
        assert_eq!(buffer[(0, 0)].symbol(), "│");
        let theme = palette::classic_tool_theme("tool");
        assert_eq!(
            buffer[(0, 0)].fg,
            if tool { theme.border } else { kind.color() }
        );
        assert_eq!(
            buffer[(2, 0)].fg,
            if tool { theme.icon } else { kind.color() }
        );
        assert!(buffer[(2, 0)].modifier.contains(Modifier::BOLD));
        assert_eq!(buffer[(4, 1)].fg, palette::text());
        if tool {
            assert!(buffer[(4, 1)].modifier.contains(Modifier::DIM));
        }
        assert!(screen(&buffer).contains("  body 😀"));
        assert!(screen(&buffer).contains("    code"));
    }

    {
        let mut transcript = Transcript::new();
        transcript.append("You", "user input");
        transcript.append("Assistant", "assistant output");

        let buffer = render(&mut transcript, 60, 8);
        let text = screen(&buffer);
        assert_eq!(transcript.entries[0].kind, EntryKind::User);
        assert_eq!(transcript.entries[1].kind, EntryKind::Assistant);
        assert_eq!(buffer[(0, 0)].symbol(), " ");
        assert_eq!(buffer[(0, 0)].bg, user_background());
        assert_eq!(buffer[(2, 0)].bg, user_background());
        assert_eq!(buffer[(2, 1)].symbol(), "u");
        assert_eq!(buffer[(2, 1)].bg, user_background());
        assert_eq!(buffer[(0, 2)].symbol(), " ");
        assert_eq!(buffer[(0, 2)].bg, user_background());
        assert_eq!(buffer[(0, 4)].bg, assistant_background());
        assert_eq!(buffer[(2, 4)].bg, assistant_background());
        assert_ne!(user_background(), assistant_background());
        assert!(text.contains("user input"));
        assert!(text.contains("assistant output"));
        assert!(!text.contains("You"));
        assert!(!text.contains("Assistant"));
    }

    {
        let mut transcript = Transcript::new();
        transcript.append("Assistant", "answer");
        transcript.progress(AgentEvent::ThinkingDelta {
            text: "reasoning".into(),
        });

        let buffer = render(&mut transcript, 60, 4);
        assert_eq!(buffer[(2, 0)].fg, palette::md_text());
        assert_eq!(buffer[(2, 0)].bg, assistant_background());
        assert_eq!(buffer[(2, 2)].fg, muted_text());
        assert_eq!(buffer[(2, 2)].bg, assistant_background());
    }
}

fn scenario_classic_tool_titles_reserve_columns_for_icons() {
    use crate::theme;
    use pp_config::config::{IconMode, Theme, ToolStyle};

    let cases = [
        ("read", "Read"),
        ("edit", "Edit"),
        ("write", "Write"),
        ("bash", "Bash"),
        ("bash_task", "Bash task"),
        ("eval", "Python"),
        ("rg", "Grep"),
        ("find", "Find"),
        ("glob", "Glob"),
        ("web_search", "Web Search"),
        ("ask", "Ask"),
        ("task", "Task"),
        ("wait", "Wait"),
        ("lsp", "LSP"),
        ("todo", "Todo"),
        ("plan_search", "Plan search"),
        ("plan_find", "Plan find"),
        ("plan_submit", "Plan submit"),
        ("mcp__fixture__tool", "fixture/tool"),
        ("unknown_tool", "Unknown_tool"),
    ];
    let mut nerd_icons = std::collections::HashSet::new();
    let mut unicode_icons = std::collections::HashSet::new();
    for (name, label) in cases {
        let nerd_icon = match name {
            "bash" => "\u{ebca}",
            "eval" => "\u{f0320}",
            _ => palette::tool_icon_for(name, IconMode::Nerd),
        };
        if name != "find" {
            assert!(
                nerd_icons.insert(nerd_icon),
                "tool icons must be distinct: {name}"
            );
        }
        assert!(
            nerd_icon.chars().next().is_some_and(|glyph| {
                ('\u{e000}'..='\u{f8ff}').contains(&glyph)
                    || ('\u{f0000}'..='\u{ffffd}').contains(&glyph)
            }),
            "the icon must use a Nerd Font private use area glyph: {name}"
        );
        let unicode_icon = if name == "eval" {
            "π"
        } else {
            palette::tool_icon_for(name, IconMode::Unicode)
        };
        if name != "find" {
            assert!(
                unicode_icons.insert(unicode_icon),
                "unicode tool icons must be distinct: {name}"
            );
        }
        assert!(
            !unicode_icon.chars().any(|glyph| {
                ('\u{e000}'..='\u{f8ff}').contains(&glyph)
                    || ('\u{f0000}'..='\u{10fffd}').contains(&glyph)
            }),
            "unicode icon must not use a PUA glyph: {name}"
        );
        assert_eq!(Line::raw(unicode_icon).width(), 1, "{name}");
        let ascii_icon = if name == "eval" {
            "P"
        } else {
            palette::tool_icon_for(name, IconMode::Ascii)
        };
        for style in [ToolStyle::Classic, ToolStyle::Classic2] {
            for (icons, icon, spaces) in [
                (IconMode::Nerd, nerd_icon, " "),
                (IconMode::Unicode, unicode_icon, " "),
                (IconMode::Ascii, ascii_icon, ""),
            ] {
                theme::set_active_appearance(Theme::Default, icons, style);
                let mut transcript = Transcript::new();
                tool(
                    &mut transcript,
                    "call",
                    name,
                    json!({"path":"file", "command":"true", "language":"py"}),
                );
                let is_mcp = name.starts_with("mcp__");
                for result in [None, Some(json!({"ok":false,"error":"fixture error"}))] {
                    if let Some(result) = result {
                        transcript.progress(AgentEvent::ToolFinished {
                            id: "call".into(),
                            result,
                        });
                    } else if matches!(name, "ask" | "todo") {
                        // These tools do not expose a running card in the transcript.
                        continue;
                    }
                    let (icon, icon_color) = if is_mcp {
                        if transcript.entries[0].status == EntryStatus::Failed {
                            (palette::fail_icon(icons), palette::removed())
                        } else {
                            (palette::waiting_clock(0), palette::accent())
                        }
                    } else {
                        (icon, palette::classic_tool_theme(name).icon)
                    };
                    let title = format!("{icon}{spaces}{label}");
                    for width in [80, 24] {
                        let buffer = render(&mut transcript, width, 20);
                        let text = screen(&buffer);
                        let (row, column) = text
                            .lines()
                            .enumerate()
                            .find_map(|(row, line)| {
                                let prefix = if is_mcp {
                                    line.trim_start()
                                } else {
                                    line.trim_start_matches([' ', '|', '│', '╭', '─'])
                                };
                                prefix.starts_with(&title).then(|| {
                                    let width =
                                        Line::raw(&line[..line.len() - prefix.len()]).width();
                                    (row as u16, width as u16)
                                })
                            })
                            .unwrap_or_else(|| {
                                panic!("{style:?} {icons:?} {name} at {width} columns:\n{text}")
                            });
                        let theme = palette::classic_tool_theme(name);
                        let name_column =
                            column + Line::raw(format!("{icon}{spaces}")).width() as u16;
                        assert_eq!(
                            (buffer[(column, row)].fg, buffer[(name_column, row)].fg),
                            (
                                icon_color,
                                if is_mcp {
                                    palette::mcp_server()
                                } else {
                                    theme.title
                                }
                            ),
                            "{style:?} {icons:?} {name} at {width} columns"
                        );
                        assert_eq!(
                            buffer[(name_column, row)].bg,
                            if is_mcp || name == "rg" {
                                Color::Reset
                            } else {
                                theme.bg
                            },
                            "{name}"
                        );
                    }
                }
            }
        }
    }
    theme::set_active_appearance(Theme::Default, IconMode::Nerd, ToolStyle::Classic);
}

fn scenario_thinking_turns_markdown_highlights_and_streaming_deltas() {
    {
        let mut transcript = Transcript::new();
        for _ in 0..2 {
            transcript.progress(AgentEvent::AssistantStarted);
            transcript.progress(AgentEvent::ThinkingDelta {
                text: "think".into(),
            });
            transcript.progress(AgentEvent::ThinkingDelta {
                text: " more".into(),
            });
            transcript.progress(AgentEvent::AssistantFinished {
                text: String::new(),
            });
        }
        assert_eq!(transcript.entries.len(), 2);
        assert_eq!(transcript.entries[0].text, "think more");
        transcript.progress(AgentEvent::AssistantStarted);
        transcript.progress(AgentEvent::ThinkingDelta {
            text: "partial thinking".into(),
        });
        delta(&mut transcript, "answer", false);
        transcript.fail();
        let text = screen(&render(&mut transcript, 80, 20));
        assert!(text.contains("partial thinking"));
        assert!(text.contains("answer"));
        assert!(!text.contains("stream failed"));
    }

    {
        let mut transcript = Transcript::new();
        transcript.progress(AgentEvent::AssistantStarted);
        transcript.progress(AgentEvent::ThinkingDelta {
            text: "plain intro\n\n**bold** and `code`\n\n```rust\nlet x = 1;\n```\n\n| left | right |\n| --- | --- |\n| a | b |\n".into(),
        });
        let buffer = render(&mut transcript, 80, 30);
        let text = screen(&buffer);
        let cell_of = |needle: &str| -> (u16, u16) {
            for (row, line) in text.lines().enumerate() {
                if let Some(column) = line.find(needle) {
                    return (column as u16, row as u16);
                }
            }
            panic!("missing {needle} in:\n{text}");
        };
        // Plain text keeps the gray tone plus the dark assistant background.
        let plain = cell_of("plain");
        assert_eq!(buffer[plain].fg, muted_text());
        assert_eq!(buffer[plain].bg, assistant_background());
        // Bold adds the BOLD modifier on top of the purple semantic highlight.
        let bold = cell_of("bold");
        assert_eq!(buffer[bold].fg, palette::md_strong());
        assert!(buffer[bold].modifier.contains(Modifier::BOLD));
        // Inline code uses its own green semantic highlight.
        let code = cell_of("code");
        assert_eq!(buffer[code].fg, palette::md_code());
        assert_eq!(buffer[code].bg, assistant_background());
        // A fenced code block is highlighted by syntect semantics, with `let` in the keyword color. The line-level gray
        // tone of the thinking body is overridden by the semantic span, matching the bold/inline-code convention.
        let block = cell_of("let x = 1;");
        assert_eq!(buffer[block].fg, palette::syntax_keyword());
        // The table renders real separators instead of the raw pipe characters.
        assert!(text.contains('│'));
        assert!(text.contains("═╪═"));
        assert!(!text.contains("**"));
        assert!(!text.contains('`'));
        assert!(!text.contains("---"));
    }

    {
        let mut transcript = Transcript::new();
        transcript.progress(AgentEvent::AssistantStarted);
        transcript.progress(AgentEvent::ThinkingDelta {
            text: "**bo".into(),
        });
        // Trigger the layout cache first, then complete the marker to verify that the new chunk invalidates the old parse.
        assert!(screen(&render(&mut transcript, 80, 10)).contains("**bo"));
        transcript.progress(AgentEvent::ThinkingDelta {
            text: "ld**".into(),
        });
        let text = screen(&render(&mut transcript, 80, 10));
        assert!(!text.contains('*'), "{text}");
        transcript.progress(AgentEvent::ThinkingDelta {
            text: " tail".into(),
        });
        let buffer = render(&mut transcript, 80, 10);
        let text = screen(&buffer);
        let (row, line) = text
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("bold"))
            .expect("bold rendered");
        let column = line.find("bold").expect("bold rendered") as u16;
        let row = row as u16;
        assert_eq!(buffer[(column, row)].fg, palette::md_strong());
        assert!(buffer[(column, row)].modifier.contains(Modifier::BOLD));
        assert!(text.contains("tail"));
    }
}
