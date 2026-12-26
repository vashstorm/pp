use super::*;

#[test]
fn bash_background_stream_colors_and_reference_card() {
    scenario_bash_background_snapshot_and_stream_colors();
    scenario_bash_card_and_thinking_match_reference_and_keep_full_output();
}

fn scenario_bash_background_snapshot_and_stream_colors() {
    for name in ["bash", "bash_task"] {
        for count in [0_usize, 3, 20] {
            let mut transcript = Transcript::new();
            tool(
                &mut transcript,
                "snapshot",
                name,
                json!({"mode":"background"}),
            );
            let output = (0..count)
                .map(|i| format!("snapshot-{i:02}\n"))
                .collect::<String>();
            transcript.progress(AgentEvent::ToolFinished {
                id: "snapshot".into(),
                result: json!({"ok":true,"task_id":"bg-1","status":"running","stdout":output,"stderr":""}),
            });
            let rendered = screen(&render(&mut transcript, 100, 30));
            assert!(
                rendered
                    .lines()
                    .next()
                    .unwrap()
                    .contains("Task bg-1: running")
            );
            assert_eq!(rendered.matches("Task bg-1: running").count(), 1);
            let entry = &transcript.entries[0];
            assert_eq!(entry.text, output.trim_end_matches('\n'));
            assert_eq!(
                entry.layout.as_ref().unwrap().height,
                4 + count.min(10) + usize::from(count > 10)
            );
        }
    }

    let mut transcript = Transcript::new();
    tool(
        &mut transcript,
        "b",
        "bash",
        json!({"command":"cargo check"}),
    );
    for (stream, text) in [
        (OutputStream::Stdout, "checking crate\n"),
        (OutputStream::Stderr, "compiler diagnostic\n"),
    ] {
        transcript.progress(AgentEvent::ToolOutput {
            id: "b".into(),
            stream,
            text: text.into(),
        });
    }
    let live = render(&mut transcript, 80, 20);
    let text = screen(&live);
    assert!(text.lines().next().unwrap().contains(" Bash ─"));
    let row = text
        .lines()
        .position(|line| line.contains("compiler diagnostic"))
        .unwrap() as u16;
    assert_eq!(live[(2, row)].fg, palette::removed());
    transcript.progress(AgentEvent::ToolFinished {
        id: "b".into(),
        result: json!({"ok":false,"exit_code":1,"stdout":"checking crate\n","stderr":"compiler diagnostic\n"}),
    });
    let failed = render(&mut transcript, 80, 20);
    let text = screen(&failed);
    assert!(text.lines().next().unwrap().contains(" Bash ─"));
    assert!(text.contains("Exit: 1"), "{text}");
    assert_eq!(failed[(0, 0)].fg, palette::removed());
    let output_row = text
        .lines()
        .position(|line| line.contains(" Output "))
        .unwrap() as u16;
    assert_eq!(failed[(3, output_row)].fg, palette::text());
    for (needle, color) in [
        ("checking crate", palette::muted()),
        ("compiler diagnostic", palette::removed()),
    ] {
        let row = text.lines().position(|line| line.contains(needle)).unwrap() as u16;
        assert_eq!(failed[(2, row)].fg, color);
    }
    assert_eq!(text.matches("compiler diagnostic").count(), 1);
}

#[test]
fn bash_footer_shows_only_timing() {
    scenario_bash_footer_timing_and_failure_border();
    scenario_bash_footer_hides_pipeline_failures_in_live_replayed_and_background_results();
}

fn scenario_bash_footer_timing_and_failure_border() {
    for (seconds, expected) in [
        (0, "Timeout: none"),
        (1, "Timeout: 1s"),
        (3600, "Timeout: 3600s"),
        (7200, "Timeout: 7200s"),
    ] {
        let mut transcript = Transcript::new();
        transcript.set_bash_timeout(37);
        tool(
            &mut transcript,
            "b",
            "bash",
            json!({"command":"sleep 10","timeout_seconds":seconds}),
        );
        let live = screen(&render(&mut transcript, 100, 20));
        assert!(live.contains(expected), "{live}");
        assert!(!live.contains("Timeout: 37s"), "{live}");
        transcript.progress(AgentEvent::ToolFinished {
            id: "b".into(),
            result: json!({"ok":true,"exit_code":0,"output":"done"}),
        });
        let text = screen(&render(&mut transcript, 100, 20));
        assert!(text.contains(expected), "{text}");
    }

    for (result, border) in [
        (
            json!({"ok":true,"exit_code":0,"stdout":"done"}),
            palette::classic_tool_theme("bash").border,
        ),
        (
            json!({"ok":true,"exit_code":100,"stdout":"failed","artifact_id":227}),
            palette::removed(),
        ),
        (
            json!({"ok":false,"exit_code":null,"timed_out":true}),
            palette::removed(),
        ),
        (
            json!({"ok":false,"exit_code":null,"cancelled":true}),
            palette::removed(),
        ),
    ] {
        let mut transcript = Transcript::new();
        transcript.set_bash_timeout(300);
        assert_eq!(transcript.fresh().bash_timeout_seconds, 300);
        tool(
            &mut transcript,
            "b",
            "bash",
            json!({"command":"cargo nextest run --locked"}),
        );
        let live = screen(&render(&mut transcript, 100, 20));
        assert!(live.contains("╰─ Wall: 0s · Timeout: 300s"), "{live}");
        let started = transcript.entries[0].started.unwrap();
        assert!(transcript.tick(started + Duration::from_secs(8)));
        let live = screen(&render(&mut transcript, 100, 20));
        assert!(live.contains("Wall: 8s · Timeout: 300s"), "{live}");
        assert!(!transcript.tick(started + Duration::from_millis(8500)));
        transcript.progress(AgentEvent::ToolFinished {
            id: "b".into(),
            result,
        });
        let buffer = render(&mut transcript, 100, 20);
        let text = screen(&buffer);
        let row = text
            .lines()
            .position(|line| line.contains("Wall:"))
            .unwrap() as u16;
        let footer = text.lines().nth(usize::from(row)).unwrap();
        let (wall, rest) = footer.split_once(" · ").expect("timing fields");
        assert!(
            wall.starts_with("╰─ Exit: ")
                || wall.starts_with("╰─ Wall: ")
                || wall.starts_with("╰─ Timed out")
                || wall.starts_with("╰─ Cancelled"),
            "{footer}"
        );
        assert!(rest.contains("Timeout: 300s"), "{footer}");
        assert_eq!(buffer[(0, row)].symbol(), "╰");
        assert_eq!(buffer[(99, row)].symbol(), "╯");
        for y in 0..=row {
            assert_eq!(buffer[(0, y)].fg, border);
            assert_eq!(buffer[(99, y)].fg, border);
        }
    }
}

fn scenario_bash_footer_hides_pipeline_failures_in_live_replayed_and_background_results() {
    let failures = json!({"count":1,"stages":[{"pipeline":1,"stage":1,"status":7}]});
    let mut transcript = Transcript::new();
    tool(
        &mut transcript,
        "p",
        "bash",
        json!({"command":"work | tail -n 1"}),
    );
    transcript.progress(AgentEvent::ToolOutputSnapshot {
        id: "p".into(),
        output: "live-output".into(),
    });
    let text = screen(&render(&mut transcript, 120, 20));
    assert!(text.contains("live-output"), "{text}");
    assert!(!text.contains("Non-zero pipeline stages"), "{text}");

    let finish = AgentEvent::ToolFinished {
        id: "p".into(),
        result: json!({
            "ok":true,"exit_code":0,"output":"final-output","pipeline_failures":failures
        }),
    };
    transcript.progress(finish.clone());
    let text = screen(&render(&mut transcript, 120, 20));
    assert!(
        text.contains("final-output") && !text.contains("live-output"),
        "{text}"
    );
    assert!(!text.contains("Non-zero pipeline stages"), "{text}");
    assert_eq!(transcript.entries[0].status, EntryStatus::Complete);

    let mut restored = Transcript::new();
    let now = Instant::now();
    restored.progress_recorded(
        AgentEvent::ToolStarted {
            id: "p".into(),
            name: "bash".into(),
            arguments: json!({"command":"work | tail -n 1"}).to_string(),
        },
        Some(1_000),
        2_000,
        now,
    );
    restored.progress_recorded(finish, Some(1_500), 2_000, now);
    let text = screen(&render(&mut restored, 120, 20));
    assert!(
        text.contains("final-output") && text.contains("Timeout:"),
        "{text}"
    );
    assert!(!text.contains("Non-zero pipeline stages"), "{text}");

    let mut bg = Transcript::new();
    tool(
        &mut bg,
        "bg",
        "bash",
        json!({"command":"service | tail -n 1","mode":"background"}),
    );
    bg.progress(AgentEvent::ToolFinished {
        id: "bg".into(),
        result: json!({"ok":true,"task_id":"task-1","status":"running","exit_code":null}),
    });
    let text = screen(&render(&mut bg, 120, 20));
    assert!(text.contains("Task task-1: running"), "{text}");
    assert!(!text.contains("Non-zero pipeline stages"), "{text}");

    tool(&mut bg, "wait", "wait", json!({}));
    bg.progress(AgentEvent::ToolFinished {
        id: "wait".into(),
        result: json!({
            "ok": true,
            "background_results": [{
                "task_id":"task-1","status":"exited","exit_code":0,"output":"last",
                "pipeline_failures":failures,
            }],
        }),
    });
    let text = screen(&render(&mut bg, 120, 20));
    assert!(
        text.contains("Task task-1: exited") && text.contains("last"),
        "{text}"
    );
    assert!(!text.contains("Non-zero pipeline stages"), "{text}");
}

fn scenario_bash_card_and_thinking_match_reference_and_keep_full_output() {
    let mut long_command = Transcript::new();
    tool(
        &mut long_command,
        "command",
        "bash",
        json!({"command":(0..30).map(|i|format!("command-{i:02}")).collect::<Vec<_>>().join("\n")}),
    );
    let command_buffer = render(&mut long_command, 100, 30);
    let command = screen(&command_buffer);
    assert_eq!(command_buffer[(2, 1)].symbol(), "…");
    assert!(command.contains("command-29"));
    assert!(!command.contains("command-00"));
    let mut transcript = Transcript::new();
    tool(&mut transcript, "b", "bash", json!({"command":"git diff"}));
    let output: String = (0..24).map(|i| format!("line-{i:02}\n")).collect();
    transcript.progress(AgentEvent::ToolFinished {
        id: "b".into(),
        result: json!({"ok":true,"stdout":output,"exit_code":0}),
    });
    transcript.progress(AgentEvent::ThinkingDelta {
        text: "Check the diff 😀".into(),
    });
    let buffer = render(&mut transcript, 100, 30);
    let text = screen(&buffer);
    assert_eq!(buffer[(2, 1)].symbol(), "$");
    for expected in [
        "╭─",
        "$ git diff",
        "├─ Output ─",
        "14 earlier lines, showing 10 of 24",
        "Ctrl + O to expand",
        "line-14",
        "line-23",
        "Wall:",
        "Timeout: 60s",
        "╰─",
        "Check the diff 😀",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert!(!text.contains("line-00"));
    let theme = palette::classic_tool_theme("bash");
    assert_eq!(buffer[(0, 0)].fg, theme.border);
    assert_eq!(buffer[(2, 1)].fg, theme.title);
    assert_eq!(buffer[(4, 1)].fg, palette::tool_command());
    assert!(text.lines().next().unwrap().contains("\u{ebca} Bash ─"));
    assert_eq!(buffer[(3, 0)].fg, theme.icon);
    assert_eq!(buffer[(5, 0)].fg, theme.title);
    assert_eq!(buffer[(2, 1)].bg, theme.bg);
    let think_row = text
        .lines()
        .position(|line| line.contains("Check the diff"))
        .unwrap() as u16;
    assert_eq!(buffer[(0, think_row)].symbol(), " ");
    assert_eq!(buffer[(2, think_row)].fg, muted_text());
    assert_eq!(buffer[(2, think_row)].bg, assistant_background());
    transcript.toggle_tool_output();
    let expanded_buffer = render(&mut transcript, 100, 40);
    assert_eq!(expanded_buffer[(2, 1)].symbol(), "$");
    let expanded = screen(&expanded_buffer);
    assert!(expanded.contains("line-00"));
    assert!(!expanded.contains("earlier lines"));
    transcript.toggle_tool_output();
    render(&mut transcript, 5, 2);
    let snapshot = render(&mut transcript, 100, 30);
    let mut replay = Vec::new();
    transcript
        .write_full_for_test(&mut replay, &snapshot)
        .unwrap();
    let mut parser = crate::test_terminal_parser(80, 100, 0);
    parser.process(&replay);
    assert!(parser.screen().contents().contains("line-00"));
    for width in [1, 2, 3, 4, 10] {
        render(&mut transcript, width, 8);
    }

    // Redirect badges produced by pp-bash adapt to Unicode and ASCII without leaking PUA glyphs.
    use pp_core::shell_display::{
        ShellPresentation, ShellRow, ShellSegment, ShellState, ShellStyle, VERSION,
    };
    let mut redirect = Transcript::new();
    tool(
        &mut redirect,
        "r1",
        "bash",
        json!({"command": "echo hi >/dev/null 2>/dev/null; echo x &>/dev/null"}),
    );
    let shell = ShellPresentation {
        version: VERSION,
        revision: 1,
        running: false,
        rows: vec![ShellRow {
            depth: 0,
            node: Some(0),
            state: ShellState::Ok,
            block: false,
            meta: String::new(),
            effects: String::new(),
            segments: vec![
                ShellSegment {
                    text: "echo hi".into(),
                    style: ShellStyle::Command,
                    node: Some(0),
                    state: ShellState::Ok,
                    language: None,
                },
                ShellSegment {
                    text: " 󱙍".into(),
                    style: ShellStyle::Badge,
                    node: Some(0),
                    state: ShellState::Ok,
                    language: None,
                },
                ShellSegment {
                    text: " 󱒼".into(),
                    style: ShellStyle::Badge,
                    node: Some(0),
                    state: ShellState::Ok,
                    language: None,
                },
                ShellSegment {
                    text: " 󰖁".into(),
                    style: ShellStyle::Badge,
                    node: Some(0),
                    state: ShellState::Ok,
                    language: None,
                },
            ],
        }],
    };
    redirect.progress(AgentEvent::ToolFinished {
        id: "r1".into(),
        result: json!({"ok": true, "stdout": "", "exit_code": 0, "shell": shell}),
    });
    let prev = crate::theme::current();
    for (mode, expected) in [
        (
            pp_config::config::IconMode::Unicode,
            ["⊘out", "⊘err", "⊘all"],
        ),
        (
            pp_config::config::IconMode::Ascii,
            [">/null", "2>/null", "&>/null"],
        ),
    ] {
        crate::theme::set_active(prev.0, mode);
        redirect.invalidate_theme();
        let text = screen(&render(&mut redirect, 100, 12));
        for needle in expected {
            assert!(
                text.contains(needle),
                "{mode:?} missing {needle:?}:\n{text}"
            );
        }
        assert!(
            !text
                .chars()
                .any(|ch| ('\u{e000}'..='\u{f8ff}').contains(&ch)
                    || ('\u{f0000}'..='\u{10fffd}').contains(&ch)),
            "{mode:?} leaked PUA glyph:\n{text}"
        );
    }
    crate::theme::set_active(prev.0, prev.1);
}

/// User-typed `!command` runs reuse the `bash` tool but must stay visually distinct from AI calls.
#[test]
fn manual_shell_card_is_distinct_from_ai_bash_card() {
    use crate::theme;
    use pp_config::config::{IconMode, Theme, ToolStyle};

    let card = |id: &str| {
        let mut transcript = Transcript::new();
        tool(&mut transcript, id, "bash", json!({"command":"echo hi"}));
        transcript.progress(AgentEvent::ToolFinished {
            id: id.into(),
            result: json!({"ok":true,"exit_code":0,"stdout":"hi\n","stderr":""}),
        });
        let buffer = render(&mut transcript, 80, 12);
        (screen(&buffer), buffer)
    };
    let manual_id = format!("{}1", pp_core::events::MANUAL_SHELL_CALL_PREFIX);
    for style in [ToolStyle::Classic, ToolStyle::Rail, ToolStyle::Badge] {
        theme::set_active_appearance(Theme::Default, IconMode::Unicode, style);
        let (ai, ai_buffer) = card("call_1");
        let (manual, manual_buffer) = card(&manual_id);
        assert!(
            ai.contains("Bash") && !ai.contains("User shell"),
            "{style:?}\n{ai}"
        );
        assert!(
            manual.contains("User shell") && !manual.contains("Bash"),
            "{style:?}\n{manual}"
        );
        let accent_cells = |buffer: &Buffer| {
            buffer
                .content()
                .iter()
                .map(|cell| cell.fg)
                .collect::<std::collections::HashSet<_>>()
        };
        assert_ne!(
            accent_cells(&ai_buffer),
            accent_cells(&manual_buffer),
            "{style:?}: manual card must not reuse the AI bash colors"
        );
        if style == ToolStyle::Classic {
            assert!(ai.contains("$ echo hi"), "{ai}");
            assert!(
                manual.contains("! echo hi") && !manual.contains("$ echo"),
                "{manual}"
            );
            assert_ne!(ai_buffer[(0, 0)].fg, manual_buffer[(0, 0)].fg);
        }
    }
    theme::set_active_appearance(Theme::Default, IconMode::Nerd, ToolStyle::Classic);
}
