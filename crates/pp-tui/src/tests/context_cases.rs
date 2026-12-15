use super::*;
use crate::context_panel::Panel;
use pp_core::{context::TokenUsage, model::ThinkLevel};
use pp_runtime::agent::context_diagnosis::{
    CategoryKey, CategorySummary, ContextReport, DiagnosticItem,
};
use std::sync::Arc;

#[test]
fn manual_compaction_keeps_context_visible_without_a_title_or_provider_usage() {
    let (mut app, _requests, _events) = plan_app();
    app.conversation
        .finish_run_with_timing("Completed", Some(Duration::from_secs(75)), None);
    app.input.insert_str("/compact");
    app.handle(key(KeyCode::Enter), &mut false);
    app.receive_event_for_test(WorkerEvent::Progress(AgentEvent::CompactionFinished {
        before_tokens: 20_000,
        after_tokens: 5_000,
    }));
    app.receive_event_for_test(WorkerEvent::Progress(AgentEvent::ContextUpdated {
        usage: pp_core::context::ContextUsage {
            estimated_tokens: 5_000,
            context_window: Some(40_000),
            last_request: None,
            session_output_tokens: 0,
            auto_compact: false,
            threshold_percent: 80,
        },
    }));
    app.receive_event_for_test(WorkerEvent::Compacted(Ok(CompactionOutcome::Compacted {
        before_tokens: 20_000,
        after_tokens: 5_000,
    })));
    let screen = draw(&mut app, 120, 24);
    assert!(screen.contains("12.5%/40K"), "{screen}");
    assert!(screen.contains("1m15s"), "{screen}");
    assert_eq!(screen.matches("~20000 → ~5000").count(), 1, "{screen}");
}

#[test]
fn manual_compaction_cancel_and_error_keep_the_draft_and_clear_progress() {
    for (outcome, expected) in [
        (Ok(CompactionOutcome::Cancelled), "compaction cancelled"),
        (
            Err(anyhow::anyhow!("summary unavailable")),
            "summary unavailable",
        ),
    ] {
        let (mut app, requests, _events) = plan_app();
        app.input.insert_str("/compact");
        app.handle(key(KeyCode::Enter), &mut false);
        let WorkerCommand::Compact { cancellation, .. } = requests.try_recv().unwrap() else {
            panic!("expected a compaction request");
        };
        app.input.insert_str("next question");
        if matches!(outcome, Ok(CompactionOutcome::Cancelled)) {
            app.handle(key(KeyCode::Esc), &mut false);
            assert!(cancellation.is_cancelled());
            assert!(matches!(app.state, State::Cancelling));
            assert!(app.secondary_status.is_none());
            assert!(draw(&mut app, 100, 24).contains("Cancelling"));
        }
        app.receive_event_for_test(WorkerEvent::Compacted(outcome));
        let screen = draw(&mut app, 100, 24);
        assert!(matches!(app.state, State::Ready));
        assert_eq!(app.raw_input_text(), "next question");
        assert!(
            screen.contains("/compact") && screen.contains(expected),
            "{screen}"
        );
        assert!(!app.conversation.has_live_activity());
        assert!(!screen.contains("✻ Completed"), "{screen}");
    }
}

fn arc_item(
    kind_label: &str,
    title: &str,
    subtitle: &str,
    tokens: u64,
    bytes: u64,
    preview: &str,
) -> Arc<DiagnosticItem> {
    Arc::new(DiagnosticItem {
        kind_label: kind_label.into(),
        title: title.into(),
        subtitle: subtitle.into(),
        tokens,
        bytes,
        preview: preview.into(),
    })
}

fn sample_empty_report() -> ContextReport {
    ContextReport {
        model_reference: "test/demo".into(),
        model_name: "demo-model".into(),
        protocol: "response",
        work_mode: "execute",
        think_level: ThinkLevel::Medium,
        empty_session: true,
        active_tokens: 0,
        context_window: Some(500_000),
        auto_compact: true,
        threshold_percent: 85,
        last_request: None,
        session_output_tokens: 0,
        thinking_tokens: 0,
        thinking_in_context: true,
        thinking_turns: 0,
        categories: CategoryKey::ALL
            .into_iter()
            .map(|key| CategorySummary {
                key,
                name: key.label(),
                tokens: 0,
                bytes: 0,
                item_count: 0,
                in_context: true,
                items: Vec::new(),
            })
            .collect(),
    }
}

fn sample_report() -> ContextReport {
    let mut report = sample_empty_report();
    report.empty_session = false;
    report.active_tokens = 25_000;
    report.last_request = Some(TokenUsage {
        input_tokens: 24_100,
        output_tokens: 450,
        cached_tokens: Some(12_000),
        cache_write_tokens: Some(1_200),
        reasoning_tokens: Some(1_200),
    });
    report.session_output_tokens = 2_300;
    report.thinking_tokens = 1_200;
    report.thinking_turns = 1;

    report.categories[0] = CategorySummary {
        key: CategoryKey::System,
        name: "System Prompt",
        tokens: 2_500,
        bytes: 7_500,
        item_count: 2,
        in_context: true,
        items: vec![
            arc_item(
                "Base",
                "Base System Prompt (bundled)",
                "bundled",
                1_800,
                5_400,
                "Base body",
            ),
            arc_item(
                "Runtime",
                "Runtime Tool & Environment Rules",
                "prompts/runtime.md",
                700,
                2_100,
                "Runtime rules",
            ),
        ],
    };
    report.categories[1] = CategorySummary {
        key: CategoryKey::InstructionFiles,
        name: "Instruction Files",
        tokens: 53,
        bytes: 159,
        item_count: 1,
        in_context: true,
        items: vec![arc_item(
            "AGENTS.md",
            "AGENTS.md",
            "sent in session",
            53,
            159,
            "Keep tests fast.",
        )],
    };
    report.categories[2] = CategorySummary {
        key: CategoryKey::Skills,
        name: "Skills",
        tokens: 467,
        bytes: 1_401,
        item_count: 1,
        in_context: true,
        items: vec![arc_item(
            "Skill",
            "rust",
            "skill://rust",
            467,
            1_401,
            "Rust skill",
        )],
    };
    report.categories[3] = CategorySummary {
        key: CategoryKey::BuiltInTools,
        name: "Built-in Tools",
        tokens: 4_700,
        bytes: 14_100,
        item_count: 2,
        in_context: true,
        items: vec![
            arc_item(
                "Built-in",
                "read",
                "Read files",
                1_200,
                3_600,
                "{\"name\":\"read\"}",
            ),
            arc_item(
                "Built-in",
                "bash",
                "Run shell",
                3_500,
                10_500,
                "{\"name\":\"bash\"}",
            ),
        ],
    };
    report.categories[4] = CategorySummary {
        key: CategoryKey::CustomTools,
        name: "Custom Tools",
        tokens: 2_500,
        bytes: 7_500,
        item_count: 1,
        in_context: true,
        items: vec![arc_item(
            "MCP",
            "docs / search",
            "mcp__docs__search",
            2_500,
            7_500,
            "{\"name\":\"mcp__docs__search\"}",
        )],
    };
    report.categories[5] = CategorySummary {
        key: CategoryKey::UserMessages,
        name: "User / Developer Messages",
        tokens: 3_300,
        bytes: 9_900,
        item_count: 1,
        in_context: true,
        items: vec![arc_item(
            "User",
            "#1 User",
            "Check code",
            3_300,
            9_900,
            "Check code",
        )],
    };
    report.categories[6] = CategorySummary {
        key: CategoryKey::AssistantMessages,
        name: "Assistant Messages",
        tokens: 1_500,
        bytes: 4_500,
        item_count: 1,
        in_context: true,
        items: vec![arc_item(
            "Assistant",
            "#2 Assistant",
            "Done",
            1_500,
            4_500,
            "Done",
        )],
    };
    report.categories[7] = CategorySummary {
        key: CategoryKey::Thinking,
        name: "Assistant Thinking",
        tokens: 1_200,
        bytes: 3_600,
        item_count: 1,
        in_context: true,
        items: vec![arc_item(
            "Thinking",
            "#3 Reasoning (turn 1)",
            "Analyzed workspace",
            1_200,
            3_600,
            "Analyzed workspace",
        )],
    };
    report.categories[8] = CategorySummary {
        key: CategoryKey::ToolCalls,
        name: "Tool Calls",
        tokens: 800,
        bytes: 2_400,
        item_count: 1,
        in_context: true,
        items: vec![arc_item(
            "Tool Call",
            "#4 read(src/main.rs)",
            "call_1",
            800,
            2_400,
            "read",
        )],
    };
    report.categories[9] = CategorySummary {
        key: CategoryKey::ToolOutput,
        name: "Tool Output",
        tokens: 7_980,
        bytes: 23_940,
        item_count: 1,
        in_context: true,
        items: vec![arc_item(
            "Tool Output",
            "#5 read",
            "src/main.rs",
            7_980,
            23_940,
            "fn main() {}",
        )],
    };
    report
}

#[test]
fn app_context_command_states_and_compaction_policy_sync() {
    {
        for (state, command) in [(State::Running, "/context"), (State::Cancelling, "/ctx")] {
            let original_state = std::mem::discriminant(&state);
            let mut app = App::new(Err(anyhow::anyhow!("no cfg"))).unwrap();
            let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
            let cancellation = CancellationToken::new();
            app.commands = Some(cmd_tx);
            app.state = state;
            app.active_cancellation = Some(cancellation.clone());
            app.insert_input(command.into());
            let mut dirty = false;
            app.handle(key(KeyCode::Enter), &mut dirty);
            assert!(app.context_panel.is_some());
            assert!(!app.has_pending());
            assert!(cmd_rx.try_recv().is_err());

            // A late diagnostics reply must not overwrite the main task state.
            app.receive_event_for_test(WorkerEvent::ContextInspected(Ok(sample_report())));
            app.handle(key(KeyCode::Char('r')), &mut dirty);
            assert!(cmd_rx.try_recv().is_err());
            app.handle(key(KeyCode::Esc), &mut dirty);
            assert!(app.context_panel.is_none());
            assert_eq!(std::mem::discriminant(&app.state), original_state);
            assert!(!cancellation.is_cancelled());
            assert!(app.active_cancellation.is_some());
        }
    }

    {
        let mut app = App::new(Err(anyhow::anyhow!("no cfg"))).unwrap();
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        app.commands = Some(cmd_tx);
        app.state = State::Ready;
        app.insert_input("/context".into());
        let mut dirty = false;
        assert!(!app.handle(key(KeyCode::Enter), &mut dirty));
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::InspectContext)
        ));
        assert!(app.needs_alternate());
        assert!(matches!(app.state, State::InspectingContext));

        app.receive_event_for_test(WorkerEvent::ContextInspected(Ok(sample_report())));
        assert!(matches!(app.state, State::Ready));

        let mut terminal = Terminal::new(TestBackend::new(110, 28)).unwrap();
        terminal
            .draw(|frame| app.draw(frame, &StatusContext::default()))
            .unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Context · test/demo"));
        assert!(rendered.contains("Custom Tools"));
        assert!(rendered.contains("Assistant Thinking"));

        assert!(!app.handle(key(KeyCode::Esc), &mut dirty));
        assert!(!app.needs_alternate());
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("settings.yml");
        std::fs::write(&settings_path, "auto_compact_threshold_percent: 80\n").unwrap();

        let mut app = App::new(Err(anyhow::anyhow!("no cfg"))).unwrap();
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        app.commands = Some(cmd_tx);
        app.settings_path = Some(settings_path.clone());
        app.usage = Some(pp_core::context::ContextUsage {
            estimated_tokens: 10_000,
            context_window: Some(100_000),
            last_request: None,
            session_output_tokens: 0,
            auto_compact: true,
            threshold_percent: 80,
        });
        let mut panel = Panel::new();
        panel.set_report(sample_empty_report());
        app.context_panel = Some(panel);

        app.settings_worker
            .save(
                &settings_path,
                pp_config::config::SettingPatch::AutoCompactThresholdPercent(90),
            )
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !app.receive_settings() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::UpdateCompactionPolicy {
                auto_compact: true,
                threshold_percent: 90,
            })
        ));
        let usage = app.usage.unwrap();
        assert!(usage.auto_compact);
        assert_eq!(usage.threshold_percent, 90);

        let mut terminal = Terminal::new(TestBackend::new(120, 26)).unwrap();
        terminal
            .draw(|frame| app.draw(frame, &StatusContext::default()))
            .unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Auto-Compact Buffer  50K  10.0%"));
        assert!(rendered.contains("Free Space  450K  90.0%"));
    }
}
