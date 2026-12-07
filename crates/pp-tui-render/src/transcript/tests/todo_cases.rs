use super::*;

#[test]
fn tui_todo_snapshots_and_reminders_avoid_duplicate_cards() {
    scenario_tui_todo_snapshots_and_tool_results_avoid_duplicate_cards();
    scenario_tui_todo_success_hidden_and_reminder_replays_as_note();
}

fn scenario_tui_todo_snapshots_and_tool_results_avoid_duplicate_cards() {
    {
        let mut transcript = Transcript::new();
        for status in [
            pp_core::plan::PlanStatus::Draft,
            pp_core::plan::PlanStatus::Completed,
        ] {
            transcript.progress(todo_snapshot_event(3, todo_phases(), status));
        }
        transcript.progress(AgentEvent::TodoStateUpdated {
            state: pp_core::events::TodoState {
                phases: todo_phases(),
                plan: None,
            },
        });
        assert!(transcript.entries.is_empty());
        transcript.replay(vec![ReplayRecord::Event(todo_snapshot_event(
            1,
            todo_phases(),
            pp_core::plan::PlanStatus::Executed,
        ))]);
        assert!(transcript.entries.is_empty());
    }

    {
        let mut transcript = Transcript::new();
        tool(&mut transcript, "todo-1", "todo", json!({"task":"A"}));
        assert!(entry_text(&mut transcript.entries[0], 100).is_empty());
        // The op cannot be inferred at start, so the title stays Todo.
        transcript.progress(AgentEvent::ToolFinished {
                id: "todo-1".into(),
                result: json!({
                    "ok": false,
                    "op": "done",
                    "error": "Plan tasks changed; re-plan before completing.",
                    "content": "Errors: Plan tasks changed; re-plan before completing.\nOverall: 0/2 done, 2 open.",
                    "phases": todo_phases(),
                }),
            });
        // The title is corrected to the real operation from the result.
        assert_eq!(
            transcript.entries[0].title,
            format!("{} Todo · done", palette::tool_icon("todo"))
        );
        let text = entry_text(&mut transcript.entries[0], 100);
        assert!(text.contains("Plan tasks changed"), "{text}");
        assert!(!text.contains("I. Write"), "{text}");
        assert!(!text.contains("Beta"), "{text}");
    }

    {
        let mut transcript = Transcript::new();
        // Neither an empty checklist nor a success result in the legacy format shows a body in history.
        tool(&mut transcript, "todo-1", "todo", json!({"op":"view"}));
        assert!(entry_text(&mut transcript.entries[0], 100).is_empty());
        transcript.progress(AgentEvent::ToolFinished {
            id: "todo-1".into(),
            result: json!({"ok":true,"op":"view","content":"Todo list is empty.","phases":[]}),
        });
        let text = entry_text(&mut transcript.entries[0], 100);
        assert!(text.is_empty(), "{text}");

        // A legacy format without phases must not treat the history body as the current authority.
        tool(&mut transcript, "todo-2", "todo", json!({"op":"view"}));
        transcript.progress(AgentEvent::ToolFinished {
            id: "todo-2".into(),
            result: json!({"ok":true,"op":"view","content":"fallback body"}),
        });
        let text = entry_text(&mut transcript.entries[1], 100);
        assert!(text.is_empty(), "{text}");

        transcript.toggle_tool_output();
        transcript.display.full = true;
        assert!(screen(&render(&mut transcript, 100, 20)).trim().is_empty());
        assert_eq!(transcript.total, 0);

        // content is entirely missing: fall back to the error diagnostic.
        tool(&mut transcript, "todo-3", "todo", json!({"op":"done"}));
        transcript.progress(AgentEvent::ToolFinished {
            id: "todo-3".into(),
            result: json!({"ok":false,"error":"todo failed clearly"}),
        });
        let text = entry_text(&mut transcript.entries[2], 100);
        assert!(text.contains("todo failed clearly"), "{text}");
    }
}

fn scenario_tui_todo_success_hidden_and_reminder_replays_as_note() {
    {
        let mut transcript = Transcript::new();
        let records = || {
            let mut records = answer("Before todo");
            records.extend([
                ReplayRecord::Event(AgentEvent::ToolStarted {
                    id: "done".into(),
                    name: "todo".into(),
                    arguments: json!({"op":"done","task":"Alpha"}).to_string(),
                }),
                ReplayRecord::Event(AgentEvent::ToolFinished {
                    id: "done".into(),
                    result: json!({"ok":true,"op":"done","content":"Overall: 1/1 done."}),
                }),
            ]);
            records.extend(answer("After todo"));
            records
        };
        let mut tree = Transcript::new();
        let blocks = [TreeBlock {
            entries: tree.append_tree_node(records(), ""),
            label: Line::raw("Todo exchange"),
        }];
        let text = screen(&tree_render(
            &mut tree,
            &blocks,
            &[0],
            Some(0),
            false,
            100,
            20,
        ));
        assert!(text.contains("After todo"), "{text}");
        assert!(!text.contains("Todo · done"), "{text}");
        assert!(transcript.replay(records()).is_none());
        let text = screen(&render(&mut transcript, 100, 20));
        assert!(
            text.contains("Before todo") && text.contains("After todo"),
            "{text}"
        );
        assert!(!text.contains("Todo · done"), "{text}");
        let text = retire_native(&mut transcript, 100, 1, true);
        assert!(text.contains("Before todo"), "{text}");
        assert!(!text.contains("Todo · done"), "{text}");
        assert!(!text.contains("Overall:"), "{text}");
    }

    {
        use pp_core::todo::TodoItem;
        use pp_core::todo::TodoStatus;
        let mut transcript = Transcript::new();
        transcript.progress(AgentEvent::TodoReminder {
            todos: vec![
                TodoItem {
                    content: "left".into(),
                    status: TodoStatus::InProgress,
                    blocker: None,
                },
                TodoItem {
                    content: "stuck".into(),
                    status: TodoStatus::Blocked,
                    blocker: Some("wait".into()),
                },
                TodoItem {
                    content: "fin".into(),
                    status: TodoStatus::Completed,
                    blocker: None,
                },
                TodoItem {
                    content: "gone".into(),
                    status: TodoStatus::Abandoned,
                    blocker: None,
                },
            ],
            attempt: 2,
            max_attempts: 3,
        });
        let text = entry_text(&mut transcript.entries[0], 100);
        assert!(
            text.contains("Todo reminder 2/3: 2 incomplete todo item(s):"),
            "{text}"
        );
        assert!(text.contains("- left"), "{text}");
        assert!(text.contains("- stuck"), "{text}");
        assert!(!text.contains("fin"), "{text}");
        assert!(!text.contains("gone"), "{text}");
    }

    {
        use pp_core::todo::TodoItem;
        use pp_core::todo::TodoStatus;
        let mut transcript = Transcript::new();
        let error = transcript.replay(vec![
            ReplayRecord::User("go".into()),
            ReplayRecord::Event(AgentEvent::TodoReminder {
                todos: vec![TodoItem {
                    content: "again".into(),
                    status: TodoStatus::Pending,
                    blocker: None,
                }],
                attempt: 1,
                max_attempts: 3,
            }),
        ]);
        assert!(error.is_none());
        let text = screen(&render(&mut transcript, 100, 30));
        assert!(text.contains("Todo reminder 1/3"), "{text}");
        assert!(text.contains("again"), "{text}");
    }
}
