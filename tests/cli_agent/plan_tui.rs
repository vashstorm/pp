// Real binary + loopback provider + PTY coverage. No production Agent mocks.

const PLAN_TUI_BODY: &str = "# Create canary\n\nCreate canary.txt with the exact bytes `approved bytes`.\n\n- [ ] Create canary.txt and read it back as approved bytes.\n- [ ] Verify the failure boundary without marking an unverified task complete.\n";

fn plan_start(server: &TestServer, home: &Path, project: &Path, protocol: &str) -> Pty {
    std::fs::write(
        config_path(home, "settings.yml"),
        r#"{"default_model":"fixture/primary","notification_timeout_seconds":1,"rate_limit_retry_budget_seconds":0}"#,
    )
    .unwrap();
    std::fs::write(
        config_path(home, "models.yml"),
        response_models(server, Some(protocol)),
    )
    .unwrap();
    let fake = project.join(".plan-fake-bin");
    if fake.is_dir() {
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_pp"));
        command.cwd(project);
        command.env("HOME", home);
        command.arg("--yolo");
        let mut paths = vec![fake];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        command.env("PATH", std::env::join_paths(paths).unwrap());
        Pty::spawn(command)
    } else {
        Pty::start_with_args(project, home, &["--yolo"])
    }
}

fn plan_start_with_role_models(server: &TestServer, home: &Path, project: &Path, protocol: &str) -> Pty {
    std::fs::write(
        config_path(home, "settings.yml"),
        r#"{"notification_timeout_seconds":1,"rate_limit_retry_budget_seconds":0,"model_roles":{"default":{"model":"fixture/primary","effort":"low"},"plan":{"model":"fixture/planner","effort":"high"}}}"#,
    ).unwrap();
    let mut models: Value = serde_json::from_str(&response_models(server, Some(protocol))).unwrap();
    models["providers"]["fixture"]["models"]["planner"] = json!({"model":"planner-model"});
    std::fs::write(config_path(home, "models.yml"), models.to_string()).unwrap();
    Pty::start_with_args(project, home, &[])
}

fn assert_plan_execute_route(body: &Value, protocol: &str) {
    assert_eq!(body["model"], "fixture-model");
    let effort = if protocol == "completion" {
        &body["reasoning_effort"]
    } else {
        &body["reasoning"]["effort"]
    };
    assert_eq!(effort, "low");
}

fn plan_call(protocol: &str, id: &str, name: &str, arguments: Value) -> Value {
    if protocol == "completion" {
        call(id, name, arguments)
    } else {
        response_call(id, name, arguments)
    }
}

fn plan_calls(request: CapturedRequest, protocol: &str, calls: Value) {
    if protocol == "completion" {
        calls_reply(request, calls);
    } else {
        response_reply(request, calls);
    }
}

fn plan_final(request: CapturedRequest, protocol: &str, text: &str) {
    if protocol == "completion" {
        final_reply(request, text);
    } else {
        response_final(request, text);
    }
}

fn plan_wait_mode(pty: &mut Pty, mode: &str) {
    let permission_label = mode.to_ascii_lowercase();
    pty.wait_for("authoritative workflow mode", |screen| {
        screen.contents().lines().last().is_some_and(|line| {
            line.contains(&format!(" · \u{ed25} {permission_label} · "))
                || line.contains(&format!(" · \u{f0132} {mode} · "))
        })
    });
}

fn plan_wait_execute(pty: &mut Pty) {
    pty.wait_for("execute mode hides the mode label", |screen| {
        screen.contents().lines().last().is_some_and(|line| {
            line.trim_start().starts_with("\u{f1d9} · ")
                && !line.contains('\u{f0132}')
                && !line.contains(" · \u{ed25} plan · ")
                && !line.contains(" · EXEC · ")
                && !line.contains(" · E · ")
        })
    });
}

fn plan_enter(pty: &mut Pty, server: &TestServer) {
    pty.ready();
    plan_wait_execute(pty);
    pty.input("/plan\r");
    plan_wait_mode(pty, "Plan");
    no_more(server);
}




fn plan_wait_review(pty: &mut Pty) {
    pty.wait_for("saved plan review panel", |screen| {
        let text = cancel_normalize(screen);
        !text.contains("Plan·r") && text.contains("Executewithcontext(")
    });
}

fn plan_dir(home: &Path, project: &Path) -> std::path::PathBuf {
    pp_core::plan::project_plans_dir_in(
        &home.canonicalize().unwrap(),
        &project.canonicalize().unwrap(),
    )
}

fn plan_path(home: &Path, project: &Path) -> std::path::PathBuf {
    let root = plan_dir(home, project);
    let files: Vec<_> = ["drafts", "done"]
        .into_iter()
        .flat_map(|location| {
            std::fs::read_dir(root.join(location))
                .into_iter()
                .flatten()
                .map(|entry| entry.unwrap().path())
        })
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name == "create-canary.md")
        })
        .collect();
    assert_eq!(files.len(), 1, "expected one saved plan: {files:?}");
    files.into_iter().next().unwrap()
}

fn plan_drive_ready(
    pty: &mut Pty,
    server: &TestServer,
    home: &Path,
    project: &Path,
    protocol: &str,
    task: &str,
    content: &str,
) {
    plan_drive_ready_with_mcp(pty, server, home, project, protocol, task, content, &[]);
}

#[allow(clippy::too_many_arguments)]
fn plan_drive_ready_with_mcp(
    pty: &mut Pty,
    server: &TestServer,
    home: &Path,
    project: &Path,
    protocol: &str,
    task: &str,
    content: &str,
    allowed_mcp: &[&str],
) {
    let draft_path = plan_dir(home, project)
        .join("drafts/create-canary.md")
        .to_string_lossy()
        .into_owned();
    pty.input(&format!("{task}\r"));
    let (request, body) = pty.request_at(server, api_path(protocol));
    let names: Vec<_> = body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| {
            tool[if protocol == "completion" {
                "function"
            } else {
                "unused"
            }]["name"]
                .as_str()
                .or_else(|| tool["name"].as_str())
                .unwrap()
        })
        .collect();
    assert!(
        names.iter().all(|name| matches!(
            *name,
            "read" | "ask" | "rg" | "glob" | "web_search" | "lsp" | "write" | "plan_submit" | "task" | "wait"
        ) || allowed_mcp.contains(name)),
        "{body}"
    );
    assert!(allowed_mcp.iter().all(|tool| names.contains(tool)), "{names:?}");
    assert!(names.contains(&"write"), "{body}");
    let write = body["tools"].as_array().unwrap().iter().find_map(|tool| {
        let definition = if protocol == "completion" { &tool["function"] } else { tool };
        (definition["name"] == "write").then_some(definition)
    }).unwrap();
    assert_eq!(write["parameters"]["required"], json!(["path", "content"]));
    assert_eq!(write["parameters"]["properties"].as_object().unwrap().len(), 2);
    plan_calls(
        request,
        protocol,
        json!([
            plan_call(
                protocol,
                "plan-write",
                "write",
                json!({"path":&draft_path,"content":content})
            ),
            plan_call(
                protocol,
                "plan-submit",
                "plan_submit",
                json!({"expected_revision":1})
            ),
            plan_call(
                protocol,
                "sealed-shell",
                "bash",
                json!({"command":"touch forbidden-after-submit"})
            ),
            plan_call(
                protocol,
                "sealed-write",
                "write",
                json!({"path":&draft_path,"content":"- [ ] wrong"})
            )
        ]),
    );
    plan_wait_review(pty);
    no_more(server);
}

fn plan_choose(pty: &mut Pty, action: usize) {
    assert!(action < 5);
    pty.input(&format!("{}\r", action + 1));
}




fn plan_journal(home: &Path, id: &str) -> Vec<Value> {
    records(&home.join(".pp/agent/sessions").join(format!("{id}.zst")))
}
// The plan_*_cases submodules are registered by cli_agent/tui.rs; this file keeps only the shared helpers.













































