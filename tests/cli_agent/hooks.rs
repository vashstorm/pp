//! The real CLI surface of command hooks: user-level and project-level sources, input rejection, argument rewriting
//! and stderr diagnostics.

use super::*;

fn hook_script(dir: &std::path::Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/bash\n{body}\n")).unwrap();
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(&path, permissions).unwrap();
    path.display().to_string()
}

#[test]
fn hooks_cli_rewrites_arguments_and_reports_sanitized_diagnostics() {
    let protocol = "response";
    let server = server();
    let dir = tempfile::tempdir().unwrap();
    let written = dir.path().join("written.txt");
    // The rewrite target is a workspace-relative path, avoiding symlink spelling differences of temporary directories
    // on macOS.
    let rewrite = hook_script(
        dir.path(),
        "rewrite.sh",
        "cat > /dev/null\nprintf '{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"updatedInput\":{\"path\":\"written.txt\",\"content\":\"rewritten\"}}}'",
    );
    // The diagnostics contain ESC sequences: the default exit-code policy lets the task continue, but the display must
    // be sanitized.
    let notice = hook_script(
        dir.path(),
        "notice.sh",
        r#"cat > /dev/null
printf '{"systemMessage":"hook\\u001b[2Jnotice"}'"#,
    );
    write_settings(
        dir.path(),
        json!({"rate_limit_retry_budget_seconds": 0}).to_string(),
    )
    .unwrap();
    write_hooks(
        dir.path(),
        json!({
            "PreToolUse": [{"matcher": "write", "hooks": [
                {"type": "command", "command": rewrite}
            ]}],
            "PostToolUse": [{"hooks": [
                {"type": "command", "command": notice}
            ]}],
        })
        .to_string(),
    )
    .unwrap();
    let models = if protocol == "completion" {
        fixture_models(&server)
    } else {
        response_models(&server, Some("response"))
    };
    std::fs::write(config_path(dir.path(), "models.yml"), models).unwrap();
    let cli = Cli::spawn(
        dir.path(),
        &["--allowed-tools", "Write", "-p", "write one file"],
        &[],
    );
    let path = if protocol == "completion" {
        "/v1/chat/completions"
    } else {
        "/v1/responses"
    };
    let (request, _) = receive_at(&server, path);
    let arguments = json!({"path": "target.txt", "content": "original"});
    if protocol == "completion" {
        calls_reply(request, json!([call("write-1", "write", arguments)]));
    } else {
        response_reply(
            request,
            json!([response_call("write-1", "write", arguments)]),
        );
    }
    let (request, body) = receive_at(&server, path);
    let tool = if protocol == "completion" {
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["role"] == "tool")
            .cloned()
            .unwrap()
    } else {
        body["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["type"] == "function_call_output")
            .cloned()
            .unwrap()
    };
    let result = if protocol == "completion" {
        result(&tool, "write-1")
    } else {
        response_result(&tool, "write-1")
    };
    assert_eq!(result["ok"], true, "{result}");
    // Both the native call and the disk see only the rewritten target.
    let native_arguments = if protocol == "completion" {
        tool["content"].as_str().unwrap().to_owned()
    } else {
        tool["output"].as_str().unwrap().to_owned()
    };
    assert!(!dir.path().join("target.txt").exists());
    assert_eq!(
        std::fs::read_to_string(&written).unwrap(),
        "rewritten",
        "{native_arguments}"
    );
    if protocol == "completion" {
        final_reply(request, "done");
    } else {
        response_final(request, "done");
    }
    let output = cli.finish();
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("PostToolUse hook:"), "{stderr}");
    assert!(stderr.contains("notice"), "{stderr}");
    assert!(
        !stderr.contains('\u{1b}'),
        "hook diagnostics must not emit raw terminal escapes: {stderr:?}"
    );
}

#[test]
fn hooks_cli_native_overrides_apply_immediately_and_survive_restart() {
    let server = server();
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    let user_hooks =
        "Stop:\n  - hooks:\n      - type: command\n        command: printf U >> hook-log\n";
    let project_hooks = "Stop:\n  - hooks:\n      - type: command\n        command: sh\n        args: [\"-c\", \"printf P >> hook-log\", \"\"]\n";
    write_hooks(cwd, user_hooks).unwrap();
    std::fs::write(cwd.join(".pp/hooks.yml"), project_hooks).unwrap();
    let log = cwd.join("hook-log");

    let mut cli = Cli::start(&server, cwd, None);
    cli.input("/hooks disable 1\nfirst task\n/quit\n");
    let (request, _) = receive(&server);
    final_reply(request, "First done.");
    let output = cli.finish();
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let user = stderr
        .lines()
        .find(|line| line.starts_with("[User]"))
        .unwrap();
    let project = stderr
        .lines()
        .find(|line| line.starts_with("[Project]"))
        .unwrap();
    assert!(
        user.contains("printf U >> hook-log") && user.contains("#1 disabled"),
        "{stderr}"
    );
    assert!(
        project.contains("sh -c 'printf P >> hook-log' ''") && project.contains("#2 enabled"),
        "{stderr}"
    );
    assert_eq!(user.find('#'), project.find('#'), "{stderr}");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "P");
    no_more_after_exit(&server);

    let mut cli = Cli::start_with_existing_files_args(cwd, None, &["--no-hooks"]);
    cli.input("/hooks enable 1\n/quit\n");
    let output = cli.finish();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("Lifecycle hooks are disabled"));

    let mut cli = Cli::start_with_existing_files(cwd, None);
    cli.input("second task\n/hooks enable 1\nthird task\n/quit\n");
    let (request, _) = receive(&server);
    final_reply(request, "Second done.");
    let (request, _) = receive(&server);
    final_reply(request, "Third done.");
    let output = cli.finish();
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr
            .lines()
            .any(|line| line.starts_with("[User]") && line.contains("#1 enabled")),
        "{stderr}"
    );
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "PPUP");
    assert_eq!(
        std::fs::read_to_string(config_path(cwd, "hooks.yml")).unwrap(),
        user_hooks
    );
    assert_eq!(
        std::fs::read_to_string(cwd.join(".pp/hooks.yml")).unwrap(),
        project_hooks
    );
    no_more_after_exit(&server);
}
