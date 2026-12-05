use super::*;

#[test]
fn explicit_stats_prompts_reach_the_model() {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    let models = fixture_models(&server);
    for args in [
        &["--ephemeral", "--", "stats"][..],
        &["-p", "stats"],
        &["-p", "--ephemeral", "stats"],
    ] {
        let cli = Cli::start_with_mode(home.path(), None, fixture_settings(), &models, args);
        let (request, body) = receive(&server);
        slash_assert_message(
            body["messages"].as_array().unwrap().last().unwrap(),
            "user",
            "stats",
        );
        final_reply(request, "Stats prompt received.");
        let output = cli.finish();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"Stats prompt received.\n");
    }
}

#[test]
fn initial_prompt_precedes_stdin_in_the_same_session() {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    let prompt = "Explain the project layout.";
    let follow_up = "Where are the tests?";
    let mut cli = Cli::start_with_mode(
        home.path(),
        None,
        fixture_settings(),
        &fixture_models(&server),
        &[prompt],
    );
    cli.input(&format!("{follow_up}\n"));
    let (request, body) = receive(&server);
    slash_assert_message(
        body["messages"].as_array().unwrap().last().unwrap(),
        "user",
        prompt,
    );
    final_reply(request, "Layout explained.");
    let (request, body) = receive(&server);
    let messages = body["messages"].as_array().unwrap();
    slash_assert_message(
        &messages[messages.len() - 2],
        "assistant",
        "Layout explained.",
    );
    slash_assert_message(messages.last().unwrap(), "user", follow_up);
    final_reply(request, "Tests located.");
    let output = cli.finish();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"Layout explained.\nTests located.\n");
}

#[test]
fn slash_local_commands_and_unavailable_help_never_request_models() {
    let a = server();
    let b = server();
    let dir = tempfile::tempdir().unwrap();
    let models = json!({"providers": {
        "a": slash_provider(&a, "a", "completion", json!({
            "primary": { "model": "vendor-a"}})),
        "gateway": slash_provider(&b, "gateway", "response", json!({
            "team/secondary": { "model": "vendor-b"}}))}})
    .to_string();
    let mut cli = Cli::start_with(
        dir.path(),
        None,
        r#"{"default_model":"a/primary"}"#,
        &models,
    );
    cli.input("/help\n/model\n/bogus\n/model missing/nope\n/quit\n");
    let output = cli.finish();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    for command in ["/help", "/model", "/new", "/quit"] {
        assert!(stderr.contains(command), "{stderr}");
    }
    for value in [
        "a/primary",
        "vendor-a",
        "completion",
        "gateway/team/secondary",
        "vendor-b",
        "response",
        "model not found; use /model to list configured models",
    ] {
        assert!(stderr.contains(value), "{stderr}");
    }
    // Unknown commands are silently ignored and write nothing to stderr.
    assert!(!stderr.contains("unknown command"), "{stderr}");
    let listing = stderr.find("a/primary").unwrap();
    assert!(listing < stderr.find("gateway/team/secondary").unwrap());
    assert!(
        stderr
            .lines()
            .any(|line| line.contains('*') && line.contains("a/primary"))
    );
    assert!(!stderr.contains("a-key"));
    assert!(!stderr.contains("gateway-key"));
    no_more(&a);
    no_more(&b);

    let unavailable = tempfile::tempdir().unwrap();
    std::fs::write(
        config_path(unavailable.path(), "hooks.yml"),
        "Stop:\n  - hooks:\n      - type: command\n        command: check-completion\n",
    )
    .unwrap();
    let mut cli = Cli::start_with(unavailable.path(), None, "{}", "{}");
    cli.input("/help\n/hooks disable 1\n/setting hooks\n/quit\n");
    let output = cli.finish();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    for command in ["/help", "/hooks", "/model", "/new", "/quit"] {
        assert!(stderr.contains(command), "{stderr}");
    }
    assert!(
        stderr.contains("Stop\n  1. [disabled] [user] check-completion\n"),
        "{stderr}"
    );
    no_more(&a);
    no_more(&b);
}
