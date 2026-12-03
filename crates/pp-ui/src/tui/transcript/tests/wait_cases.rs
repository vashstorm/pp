use super::*;
use crate::tui::themes;
use pp_config::config::{IconMode, Theme, ToolStyle};

fn wait_snapshot(count: usize, milliseconds: u64) -> Value {
    json!({"ok":true,"jobs":(0..count).map(|i|json!({"id":format!("bg-{i}"),"type":"bash","label":format!("work-{i}"),"status":"running","duration_ms":milliseconds,"delivered":false})).collect::<Vec<_>>(),"results":[],"background_results":[],"pending":true,"timed_out":false,"interrupted":false})
}

#[test]
fn wait_card_updates_freeze_and_native_history() {
    scenario_wait_card_updates_caps_expands_and_freezes_only_final_summary();
    scenario_wait_card_updates_background_original_and_marks_timeout_and_interruption();
    scenario_wait_card_native_history_never_freezes_partial_running_state();
}

fn scenario_wait_card_updates_caps_expands_and_freezes_only_final_summary() {
    let mut transcript = Transcript::new();
    transcript.begin_run();
    tool(&mut transcript, "wait", "wait", json!({}));
    for (style, left, right) in [(ToolStyle::Classic2, 2, 4), (ToolStyle::Classic, 1, 1)] {
        themes::set_active_appearance(Theme::Default, IconMode::Nerd, style);
        transcript.invalidate_theme();
        let text = screen(&render(&mut transcript, 100, 30));
        for (row, start, end) in [(0, '╭', '╮'), (2, '│', '│'), (3, '╰', '╯')] {
            let line = text.lines().nth(row).unwrap();
            assert!(
                line.starts_with(&format!("{}{start}", " ".repeat(left)))
                    && line.ends_with(&format!("{end}{}", " ".repeat(right))),
                "{style:?} row {row}: {line:?}"
            );
        }
        assert!(text.contains("Preparing wait"), "{text}");
    }
    for (ms, clock) in [
        (0, "\u{f1456}"),
        (120, "\u{f144b}"),
        (360, "\u{f144d}"),
        (720, "\u{f1450}"),
        (1080, "\u{f1453}"),
        (1320, "\u{f1455}"),
        (1440, "\u{f1456}"),
    ] {
        transcript.progress(AgentEvent::ToolOutputSnapshot {
            id: "wait".into(),
            output: wait_snapshot(10, ms).to_string(),
        });
        let text = entry_text(&mut transcript.entries[0], 100);
        assert!(
            text.contains("10 running") && text.contains("0/10 settled"),
            "{text}"
        );
        assert!(
            text.contains("2 more jobs") && !text.contains("work-9"),
            "{text}"
        );
        assert!(text.contains(&format!("{clock} [bash] bg-0")), "{text}");
        assert!(text.contains("╭") && text.contains("╰"));
    }
    // The completion of a long-running job must not freeze the animations of the jobs still running.
    let mut mixed = wait_snapshot(10, 1080);
    mixed["jobs"][0]["status"] = json!("completed");
    mixed["jobs"][0]["duration_ms"] = json!(10_000_000);
    transcript.progress(AgentEvent::ToolOutputSnapshot {
        id: "wait".into(),
        output: mixed.to_string(),
    });
    let text = entry_text(&mut transcript.entries[0], 100);
    assert!(
        text.contains("\u{f00c} [bash] bg-0") && text.contains("\u{f1453} [bash] bg-1"),
        "{text}"
    );
    transcript.toggle_tool_output();
    assert!(entry_text(&mut transcript.entries[0], 100).contains("work-9"));
    let mut result = wait_snapshot(10, 2000);
    for job in result["jobs"].as_array_mut().unwrap() {
        job["status"] = json!("exited");
    }
    result["pending"] = json!(false);
    result["jobs"][1]["type"] = json!("task");
    result["jobs"][1]["status"] = json!("completed");
    result["results"] = json!([{"run":{"id":"bg-1","result":{"output":"agent-report","error":"agent-error","output_path":"/tmp/agent-result.json"}}}]);
    result["background_results"] =
        json!([{"task_id":"bg-0","status":"exited","ok":true,"output":"finished-line"}]);
    transcript.progress(AgentEvent::ToolFinished {
        id: "wait".into(),
        result: result.clone(),
    });
    let frozen = entry_text(&mut transcript.entries[0], 100);
    assert!(
        frozen.contains("10/10 settled") && frozen.contains("0 running"),
        "{frozen}"
    );
    assert!(!frozen.contains("Result ") && !frozen.contains("finished-line"));
    assert!(!frozen.contains("agent-report") && !frozen.contains("agent-error"));
    assert!(!frozen.contains("/tmp/agent-result.json"));
    assert!(!frozen.contains(palette::WAITING_CLOCK_FRAMES));
    transcript.tick(Instant::now() + Duration::from_secs(20));
    assert_eq!(entry_text(&mut transcript.entries[0], 100), frozen);
    let replay = vec![
        ReplayRecord::Event(AgentEvent::ToolStarted {
            id: "wait".into(),
            name: "wait".into(),
            arguments: "{}".into(),
        }),
        ReplayRecord::Event(AgentEvent::ToolFinished {
            id: "wait".into(),
            result,
        }),
    ];
    let mut restored = Transcript::new();
    restored.replay(replay);
    let text = entry_text(&mut restored.entries[0], 100);
    assert!(text.contains("10/10 settled"), "{text}");
    assert!(!text.contains("Result ") && !text.contains("finished-line"));
    assert!(!text.contains("agent-report") && !text.contains("agent-error"));
    assert!(!text.contains("/tmp/agent-result.json"));
    restored.toggle_tool_output();
    assert_eq!(entry_text(&mut restored.entries[0], 100), frozen);
}

fn scenario_wait_card_updates_background_original_and_marks_timeout_and_interruption() {
    let mut transcript = Transcript::new();
    transcript.begin_run();
    tool(
        &mut transcript,
        "bg",
        "bash",
        json!({"command":"run-work","mode":"background"}),
    );
    transcript.progress(AgentEvent::ToolFinished {
        id: "bg".into(),
        result: json!({"ok":true,"task_id":"bg-0","status":"running","output":"start"}),
    });
    tool(&mut transcript, "wait", "wait", json!({}));
    let mut result = wait_snapshot(1, 1000);
    result["jobs"][0]["status"] = json!("failed");
    result["background_results"] = json!([{"ok":false,"task_id":"bg-0","status":"failed","exit_code":7,"output":"final-output","error":"failed command"}]);
    transcript.progress(AgentEvent::ToolFinished {
        id: "wait".into(),
        result,
    });
    assert_eq!(transcript.entries[0].status, EntryStatus::Failed);
    assert!(entry_text(&mut transcript.entries[0], 100).contains("final-output"));
    let text = entry_text(&mut transcript.entries[1], 100);
    assert!(
        text.contains("1 failed")
            && text.contains("1/1 settled")
            && text.contains("\u{f00d} [bash] bg-0"),
        "{text}"
    );
    assert!(!text.contains("Result ") && !text.contains("final-output"));
    assert!(!text.contains("failed command"));
    for (field, notice) in [
        ("timed_out", "timed out"),
        ("interrupted", "interrupted by steering"),
    ] {
        tool(&mut transcript, field, "wait", json!({}));
        let mut result = wait_snapshot(1, 1000);
        result[field] = json!(true);
        transcript.progress(AgentEvent::ToolFinished {
            id: field.into(),
            result,
        });
        let last = transcript.entries.last_mut().unwrap();
        assert!(entry_text(last, 100).contains(notice));
        for width in [1, 7, 8, 24] {
            last.layout = None;
            last.ensure_layout(width);
            for line in last.layout.as_ref().unwrap().iter() {
                assert!(last.line(line).width() <= usize::from(width));
            }
        }
    }
}

fn scenario_wait_card_native_history_never_freezes_partial_running_state() {
    let mut transcript = Transcript::new();
    transcript.begin_run();
    tool(&mut transcript, "wait", "wait", json!({}));
    let mut result = wait_snapshot(3, 1000);
    result["jobs"][0]["type"] = json!("task");
    result["jobs"][0]["id"] = json!("r1");
    result["jobs"][0]["label"] = json!(
        "Survey task\nwith a very long multi-line description that must be truncated in a narrow window"
    );
    for settled in 0..=3 {
        for job in result["jobs"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .take(settled)
        {
            job["status"] = if job["type"] == "task" {
                json!("completed")
            } else {
                json!("exited")
            };
        }
        transcript.progress(AgentEvent::ToolOutputSnapshot {
            id: "wait".into(),
            output: result.to_string(),
        });
        if settled == 1 {
            let text = entry_text(&mut transcript.entries[0], 100);
            assert!(
                text.contains("[task] r1 · injected")
                    && text.contains("[bash] bg-1 · running")
                    && text.contains("1/3 settled"),
                "{text}"
            );
        }
        assert_eq!(transcript.entries.len(), 1);
        assert!(transcript.next_native_batch(100, 1, false).is_none());
    }
    result["pending"] = json!(false);
    transcript.progress(AgentEvent::ToolFinished {
        id: "wait".into(),
        result,
    });
    assert!(transcript.next_native_batch(100, 1, false).is_none());
    transcript.progress(AgentEvent::SubagentResultsInjected {
        run_ids: vec!["r1".into()],
    });
    let narrow = entry_text(&mut transcript.entries[0], 48);
    assert!(
        narrow
            .lines()
            .any(|line| line.contains("[task] r1 · injected")
                && line.contains("Survey")
                && line.contains('…')),
        "{narrow}"
    );
    assert!(!narrow.contains("truncated"), "{narrow}");
    let history = retire_native(&mut transcript, 100, 1, false);
    assert!(
        history.lines().any(|line| line.starts_with(" ╭")),
        "{history}"
    );
    assert_eq!(history.matches("Wait ·").count(), 1, "{history}");
    assert!(
        history.contains("0 running") && history.contains("3/3 settled"),
        "{history}"
    );
    assert!(!history.contains("· running ·"), "{history}");
    assert!(
        history
            .lines()
            .any(|line| line.contains("[task] r1 · injected")
                && line
                    .split_whitespace()
                    .collect::<String>()
                    .contains("Surveytaskwithaverylong")),
        "{history}"
    );

    // Keep-alive suffix shows only when keepalive_pings > 0 and wraps safely in narrow widths.
    let mut ka_transcript = Transcript::new();
    ka_transcript.begin_run();
    tool(&mut ka_transcript, "wait-ka", "wait", json!({}));
    let mut ka_snapshot = wait_snapshot(1, 1000);
    ka_snapshot["keepalive_pings"] = json!(2);
    ka_transcript.progress(AgentEvent::ToolOutputSnapshot {
        id: "wait-ka".into(),
        output: ka_snapshot.to_string(),
    });
    assert!(entry_text(&mut ka_transcript.entries[0], 100).contains("keep-alive ×2"));
    ka_snapshot["pending"] = json!(false);
    ka_snapshot["jobs"][0]["status"] = json!("exited");
    ka_transcript.progress(AgentEvent::ToolFinished {
        id: "wait-ka".into(),
        result: ka_snapshot,
    });
    assert!(entry_text(&mut ka_transcript.entries[0], 100).contains("keep-alive ×2"));
    for width in [8, 24] {
        ka_transcript.entries[0].layout = None;
        ka_transcript.entries[0].ensure_layout(width);
        for line in ka_transcript.entries[0].layout.as_ref().unwrap().iter() {
            assert!(ka_transcript.entries[0].line(line).width() <= usize::from(width));
        }
    }
}
