use super::streaming::{LiveCli, Pipe};
use super::*;
use serde_json::json;

#[test]
fn line_mode_btw_rename_copy_and_compact_focus_roundtrip() {
    let server = TestServer::start().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let models = json!({
        "providers": {"fixture": {
            "protocol": "completion",
            "api_key": "fixture-key",
            "base_url": format!("http://{}/v1", server.addr()),
            "models": {"primary": {"model": "fixture-model", "context_window": 30000}},
        }}
    })
    .to_string();
    let mut cli = LiveCli::new(Cli::start_with(
        workspace.path(),
        None,
        fixture_settings(),
        &models,
    ));

    // 1. Establish initial turn with enough body so compacting it shrinks context.
    let first_turn = format!("remember port 9443 {}\n", "x".repeat(4000));
    cli.input(&first_turn);
    let (request, _body) = receive_at(&server, "/v1/chat/completions");
    final_reply(request, "Noted port 9443.");
    cli.wait_for(Pipe::Stdout, "Noted port 9443.");

    // 2. /btw answers on stdout with tool_choice=none and never enters the main history.
    cli.input("/btw what port did I save?\n");
    let (btw_req, btw_body) = receive_at(&server, "/v1/chat/completions");
    assert_eq!(btw_body["tool_choice"], "none");
    assert!(btw_body.to_string().contains("remember port 9443"));
    assert!(btw_body.to_string().contains("what port did I save?"));
    final_reply(btw_req, "Side answer: 9443.");
    cli.wait_for(Pipe::Stdout, "Side answer: 9443.");

    // 3. /rename persists custom title and /rename without args shows it.
    cli.input("/rename port-check-session\n");
    cli.wait_for(Pipe::Stderr, "Session renamed to: port-check-session");
    cli.input("/rename\n");
    cli.wait_for(Pipe::Stderr, "Session name: port-check-session");

    // 4. /copy explains that clipboard copy requires an interactive terminal.
    cli.input("/copy\n");
    cli.wait_for(Pipe::Stderr, "/copy requires an interactive terminal");

    // 5. Next normal turn must NOT contain the /btw side question or answer.
    let long_turn = format!("follow up payload {}\n", "a".repeat(2000));
    cli.input(&long_turn);
    let (next_req, next_body) = receive_at(&server, "/v1/chat/completions");
    let next_text = next_body.to_string();
    assert!(!next_text.contains("what port did I save?"));
    assert!(!next_text.contains("Side answer: 9443."));
    final_reply(next_req, "Follow-up acknowledged.");
    cli.wait_for(Pipe::Stdout, "Follow-up acknowledged.");

    // 6. /compact with focus forwards focus instructions to the compaction summary request.
    cli.input("/compact keep port 9443 intact\n");
    let (compact_req, compact_body) = receive_at(&server, "/v1/chat/completions");
    let compact_text = compact_body.to_string();
    assert!(compact_text.contains("Additional Focus Instructions"));
    assert!(compact_text.contains("keep port 9443 intact"));
    final_reply(compact_req, "Compacted summary keeping port 9443.");
    cli.wait_for(Pipe::Stderr, "Context compacted:");

    cli.input("/quit\n");
    let output = cli.finish();
    assert!(output.status.success());

    // Confirm the persisted session journal contains the `pp.title` record.
    let sessions_dir = workspace.path().join(".pp/agent/sessions");
    let session_file = std::fs::read_dir(&sessions_dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("zst"))
        .expect("saved session file");
    let entries = records(&session_file);
    assert!(entries.iter().any(|entry| {
        entry["customType"] == json!("pp.title")
            && entry["data"]["title"] == json!("port-check-session")
    }));
}
