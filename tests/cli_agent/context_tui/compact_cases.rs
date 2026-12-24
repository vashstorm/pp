// Manual compaction is a local command with live progress and a single result.
// Only the summary and recent native history carry over to the next model request.
#[test]
fn context_tui_compact_success_keeps_dialogue_drops_usage_and_survives_narrow_resize() {
    let protocol = "response";
        let fixture = server();
        let (_home, mut pty) = context_tui_start(&fixture, protocol, 40000, 80);
        assert!(context_tui_metrics_hidden(pty.parser.screen()));
        context_tui_fill_three_exchanges(&mut pty, &fixture, protocol);
        let before = context_tui_ctx_tokens(pty.parser.screen());
        pty.input("/compact\r");
        let (request, body) = pty.request_at(&fixture, api_path(protocol));
        context_tui_assert_summary_body(&body, protocol, "context-old-one", "context-recent-keep");
        pty.wait_for("local command and live compaction progress", |screen| {
            let text = screen.contents();
            text.split_once("Compacting context").is_some_and(|(above, _)| above.contains("/compact"))
                && live_activity_labels(&text).any(|label| label.starts_with("Compacting context"))
                && text.matches("Compacting context").count() == 1
        });
        pty.input("/model ");
        // Models may still be completed while the summary request is in flight; confirm the busy check still applies.
        pty.model_search("");
        pty.text("fixture/primary");
        pty.input("\r");
        pty.model_search("");
        pty.text("Compacting context...");
        if protocol == "completion" {
            reply(
                request,
                json!({"role": "assistant", "content": CONTEXT_TUI_SUMMARY}),
            );
        } else {
            response_final(request, CONTEXT_TUI_SUMMARY);
        }
        pty.model_search("");
        pty.text("fixture/primary");
        pty.input("\x1b");
        pty.draft("");
        pty.text("Context compacted:");
        pty.wait_for("the post-compaction usage snapshot is published", |screen| {
            context_tui_ctx_tokens(screen) < before
        });
        let after = context_tui_ctx_tokens(pty.parser.screen());
        let result = pty.parser.screen().contents();
        assert_eq!(result.matches("/compact").count(), 1, "{result}");
        assert_eq!(result.matches("Context compacted:").count(), 1, "{result}");
        assert!(!result.contains("Compacting context"), "{result}");
        assert!(!result.contains("✻ Completed"), "{result}");
        assert!(!result.contains(CONTEXT_TUI_SUMMARY), "{result}");
        assert!(!result.contains(CONTEXT_TUI_INSTRUCTION), "{result}");
        assert!(
            after < before,
            "the post-compaction estimate must drop: before {before} after {after}"
        );
        // The old conversation stays in the Transcript: paging up reveals the earliest old marker.
        let mut paged = false;
        for _ in 0..80 {
            if pty.parser.screen().contents().contains("context-old-one") {
                paged = true;
                break;
            }
            if !resume_history_page(&mut pty, "\x1b[5~") {
                break;
            }
        }
        assert!(paged, "compaction must not clear the old conversation: {}", pty.diagnostics());
        // Paging through the old conversation must not expose the private summary.
        let visible = pty.parser.screen().contents();
        assert!(!visible.contains(CONTEXT_TUI_SUMMARY), "{visible}");
        assert!(!visible.contains(CONTEXT_TUI_INSTRUCTION), "{visible}");
        for _ in 0..80 {
            if !resume_history_page(&mut pty, "\x1b[6~") {
                break;
            }
        }
        // The next ordinary request: one summary wrapper plus the native recent suffix, no large old prefix.
        pty.input("context-after-question\r");
        let (request, body) = pty.request_at(&fixture, api_path(protocol));
        let text = serde_json::to_string(&body).unwrap();
        assert!(!body["input"].as_array().unwrap().iter().any(|item| {
            item["role"] == "user" && slash_message_text(item).contains("/compact")
        }), "the local command must not enter the next request");
        assert_eq!(text.matches("[Context summary]").count(), 1);
        assert!(text.contains(CONTEXT_TUI_SUMMARY));
        assert!(text.contains("context-recent-keep"));
        assert!(!text.contains("context-old-one"), "the old prefix text must not come back");
        assert!(text.contains("context-after-question"));
        assert!(text.contains("noted context-recent-keep"));
        if protocol == "completion" {
            final_reply(request, "context after answer");
        } else {
            response_final(request, "context after answer");
        }
        pty.text("context after answer");
        pty.ready();
        // Narrow resize: the context fields are kept first and no width overflows or panics.
        // The first bytes after a resize may still belong to the previous frame, so require the target layout as the redraw fence.
        for width in [60, 30] {
            pty.resize(30, width);
            pty.wait_for("the narrow redraw keeps the context fields", |screen| {
                screen
                    .contents()
                    .lines()
                    .nth(26)
                    .is_some_and(|line| line.contains("\u{e62a} "))
            });
        }
        pty.input("\x03\x03");
        pty.finish();
        no_more(&fixture);
}

