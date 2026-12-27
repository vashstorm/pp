use super::*;

fn preview(tools: &Tools, lang: &str, path: &str) -> Value {
    execute(
        tools,
        "ast_edit",
        json!({"action":"preview","paths":[path],"language":lang,"ops":[{"pattern":"old($X)","replacement":"new_call($X)"}]}),
    )
}
fn apply(tools: &Tools, p: &Value) -> Value {
    execute(
        tools,
        "ast_edit",
        json!({"action":"apply","preview_id":p["preview_id"]}),
    )
}
#[test]
fn structural_search_and_preview_nine_languages() {
    let dir = tempfile::tempdir().unwrap();
    let tools = Tools::new(dir.path().to_owned(), EditMode::Replace).unwrap();
    for (lang, ext, source) in [
        ("rust", "rs", "fn f(){ old(a); } // old(b)"),
        ("python", "py", "old(a) # old(b)"),
        ("go", "go", "package p\nfunc f(){ old(a) }"),
        ("javascript", "js", "old(a); 'old(b)'"),
        ("typescript", "ts", "const x: number = old(a);"),
        ("tsx", "tsx", "const el = <div>{old(a)}</div>;"),
        ("java", "java", "class A { void f(){ old(a); } }"),
        ("cpp", "cpp", "void f(){ old(a); }"),
        ("c", "c", "void f(){ old(a); }"),
    ] {
        let path = format!("test.{ext}");
        let file = dir.path().join(&path);
        fs::write(&file, source).unwrap();
        let hits = execute(
            &tools,
            "ast_grep",
            json!({"paths":[path],"pattern":"old($X)"}),
        );
        assert_eq!(hits["matches"][0]["captures"]["X"], "a", "{lang}: {hits}");
        let result = preview(&tools, lang, &path);
        assert_eq!(result["match_count"], 1, "{lang}: {result}");
        assert_eq!(fs::read_to_string(&file).unwrap(), source);
        let written = apply(&tools, &result);
        assert_eq!(written["ok"], true, "{lang}: {written}");
        assert_eq!(
            fs::read_to_string(file).unwrap(),
            source.replacen("old(a)", "new_call(a)", 1)
        );
    }
}
#[test]
fn batch_staleness_and_single_manual_prompt() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let dir = tempfile::tempdir().unwrap();
    let mut tools = Tools::new(dir.path().to_owned(), EditMode::Replace).unwrap();
    tools.set_permission(permission::Gate::for_process(dir.path(), None, false));
    let n = Arc::new(AtomicUsize::new(0));
    let prompts = n.clone();
    tools.permission.set_handler(Box::new(move |req, _| {
        assert!(req.reason.contains("a.py") && req.reason.contains("b.py"));
        prompts.fetch_add(1, Ordering::Relaxed);
        Ok(permission::PermissionDecision::Approve)
    }));
    let a = dir.path().join("a.py");
    let b = dir.path().join("b.py");
    fs::write(&a, "old(a)").unwrap();
    fs::write(&b, "old(b)").unwrap();
    let p = preview(&tools, "python", ".");
    assert_eq!(p["match_count"], 2, "{p}");
    fs::write(&b, "old(c)").unwrap();
    assert_eq!(apply(&tools, &p)["ok"], false);
    assert_eq!(fs::read_to_string(&a).unwrap(), "old(a)");
    let fresh = preview(&tools, "python", ".");
    let result = apply(&tools, &fresh);
    assert_eq!(
        result["applied"].as_array().map(Vec::len),
        Some(2),
        "{result}"
    );
    assert_eq!(fs::read_to_string(b).unwrap(), "new_call(c)");
    assert_eq!(apply(&tools, &fresh)["ok"], false);
    assert_eq!(n.load(Ordering::Relaxed), 1);
}
#[test]
fn find_reorders_real_candidates_and_falls_back_on_unknown_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut tools = Tools::new(dir.path().to_owned(), EditMode::Replace).unwrap();
    for path in ["a.rs", "b.rs"] {
        fs::write(dir.path().join(path), "fn cleanup(){}").unwrap();
    }
    let q = json!({"query":"cancel jobs","keywords":["cleanup"]});
    tools.find_settings.rerank = true;
    tools.set_find_ranker(|_, _| Ok("[1,0]".into()));
    let ranked = execute(&tools, "find", q.clone());
    assert_eq!(ranked["results"][0]["path"], "b.rs", "{ranked}");
    tools.set_find_ranker(|_, _| Ok("[1,2]".into()));
    let local = execute(&tools, "find", q);
    assert_eq!(local["ranking"], "local");
    assert_eq!(local["results"][0]["path"], "a.rs");
    assert_eq!(execute(&tools, "find", json!({"args":["."]}))["ok"], false);
}

#[test]
fn preview_rejects_overlaps_unknown_variables_symlinks_and_plan_writes() {
    let dir = tempfile::tempdir().unwrap();
    let tools = Tools::new(dir.path().to_owned(), EditMode::Replace).unwrap();
    let original = "old(old(x))";
    let file = dir.path().join("src.py");
    fs::write(&file, original).unwrap();
    assert_eq!(preview(&tools, "python", "src.py")["ok"], false);
    let unbound = execute(
        &tools,
        "ast_edit",
        json!({"action":"preview","language":"python","paths":["src.py"],"ops":[{"pattern":"old($A)","replacement":"new_call($B)"}]}),
    );
    assert_eq!(unbound["ok"], false);
    std::os::unix::fs::symlink(&file, dir.path().join("link.py")).unwrap();
    let forbidden = execute(
        &tools,
        "ast_grep",
        json!({"pattern":"old($A)","paths":["link.py"]}),
    );
    assert_eq!(forbidden["ok"], false);
    fs::write(&file, "old(x)").unwrap();
    let doc = plan_document();
    let plan = |args: Value| {
        let out = tools.execute(
            "ast_edit",
            &args.to_string(),
            "plan",
            ToolPolicy::Plan {
                document: &doc,
                sealed: false,
                input: None,
            },
            &Default::default(),
            &mut |_| {},
        );
        serde_json::from_str::<Value>(&out.output).unwrap()
    };
    let p = plan(
        json!({"action":"preview","language":"python","paths":["src.py"],"ops":[{"pattern":"old($X)","replacement":"new_call($X)"}]}),
    );
    assert!(p["preview_id"].is_string(), "{p}");
    assert_eq!(
        plan(json!({"action":"apply","preview_id":p["preview_id"]}))["ok"],
        false
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "old(x)");
}

#[test]
fn preview_reports_partial_writes_on_concurrent_change() {
    verify_partial(false);
    verify_partial(true);
}

fn verify_partial(cancel: bool) {
    let dir = tempfile::tempdir().unwrap();
    let tools = Tools::new(dir.path().to_owned(), EditMode::Replace).unwrap();
    for name in ["a.py", "b.py", "c.py"] {
        fs::write(dir.path().join(name), "old(x)").unwrap();
    }
    let p = preview(&tools, "python", ".");
    let args = json!({"action":"apply","preview_id":p["preview_id"]});
    let token = CancellationToken::new();
    let out = tools.execute(
        "ast_edit",
        &args.to_string(),
        "edit",
        ToolPolicy::Execute {
            workflow: &WorkflowState::default(),
        },
        &token,
        &mut |event| {
            if matches!(event, AgentEvent::FileChanged { .. }) {
                if cancel {
                    token.cancel()
                } else {
                    fs::write(dir.path().join("b.py"), "concurrent").unwrap();
                }
            }
        },
    );
    let result: Value = serde_json::from_str(&out.output).unwrap();
    assert_eq!(result["applied"][0]["path"], "a.py");
    if cancel {
        assert_eq!(result["cancelled"], true);
        assert_eq!(result["pending"], json!(["b.py", "c.py"]));
        assert_eq!(
            fs::read_to_string(dir.path().join("b.py")).unwrap(),
            "old(x)"
        );
    } else {
        assert_eq!(result["failed"], json!(["b.py"]));
        assert_eq!(result["pending"], json!(["c.py"]));
        assert_eq!(
            fs::read_to_string(dir.path().join("b.py")).unwrap(),
            "concurrent"
        );
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("c.py")).unwrap(),
        "old(x)"
    );
}

#[test]
fn code_tools_respect_configuration_pairing_and_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
    let config: pp_config::config::ToolsSettings = serde_json::from_value(
        json!({"ast":{"enabled":false},"find":{"enabled":false},"checkpoint":{"enabled":false}}),
    )
    .unwrap();
    tools.configure_code_tools(&config, true);
    for name in ["ast_grep", "find", "ast_edit", "checkpoint", "rewind"] {
        assert!(
            !tools
                .all_definitions(WorkMode::Execute)
                .iter()
                .any(|d| d.name == name)
        );
    }
    assert_eq!(
        execute(&tools, "find", json!({"query":"worker"}))["ok"],
        false
    );
    tools.configure_code_tools(&Default::default(), true);
    let review = tools.review_definitions();
    for name in ["ast_grep", "find"] {
        assert!(review.iter().any(|d| d.name == name));
    }
    for name in ["ast_edit", "checkpoint", "rewind"] {
        assert!(!review.iter().any(|d| d.name == name));
    }
    tools.set_allowed_tools(Some(
        crate::AllowedTools::parse_cli(&["checkpoint".to_owned()]).unwrap(),
    ));
    assert!(
        !tools
            .all_definitions(WorkMode::Execute)
            .iter()
            .any(|d| d.name == "checkpoint")
    );
    assert_eq!(
        execute(&tools, "checkpoint", json!({"goal":"check"}))["ok"],
        false
    );
}

#[test]
fn code_tools_preview_denial_and_revalidation_are_batch_wide() {
    for deny in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
        tools.set_permission(permission::Gate::for_process(dir.path(), None, false));
        let a = dir.path().join("a.py");
        let b = dir.path().join("b.py");
        fs::write(&a, "old(a)").unwrap();
        fs::write(&b, "old(b)").unwrap();
        let target = b.clone();
        tools.permission.set_handler(Box::new(move |_, _| {
            if deny {
                return Ok(permission::PermissionDecision::Deny);
            }
            fs::write(&target, "race").unwrap();
            Ok(permission::PermissionDecision::Approve)
        }));
        let p = preview(&tools, "python", ".");
        assert!(p["preview_id"].is_string(), "{p}");
        assert_eq!(apply(&tools, &p)["ok"], false);
        assert_eq!(fs::read_to_string(a).unwrap(), "old(a)");
        assert_eq!(
            fs::read_to_string(b).unwrap(),
            if deny { "old(b)" } else { "race" }
        );
    }
}

#[test]
fn code_tools_filter_denied_sources_before_search_preview_and_ranking() {
    use pp_config::config::{PermissionMode, SandboxMode, SandboxSettings};
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let cwd = root.path().canonicalize().unwrap();
    let hidden = cwd.join("blocked.py");
    fs::write(&hidden, "old(secret_marker)").unwrap();
    fs::write(cwd.join("allowed.py"), "old(allowed)").unwrap();
    let mut tools = Tools::new(cwd.clone(), EditMode::Replace).unwrap();
    tools.set_sandbox(std::sync::Arc::new(
        pp_sandbox::Sandbox::with_probe_for_test(
            SandboxSettings {
                mode: SandboxMode::WorkspaceWrite,
                deny_read: vec![hidden.display().to_string()],
                ..Default::default()
            },
            &cwd,
            Some(home.path()),
            Some(Path::new("/tmp")),
            pp_sandbox::ProbeResult::Available,
        ),
    ));
    tools.set_permission(permission::Gate::for_process(
        home.path(),
        Some(PermissionMode::AcceptEdits),
        true,
    ));
    tools.find_settings.rerank = true;
    tools.set_find_ranker(|prompt, _| {
        assert!(prompt.contains("allowed.py"));
        assert!(!prompt.contains("secret_marker") && !prompt.contains("blocked.py"));
        Ok("[0]".into())
    });
    let ranked = execute(&tools, "find", json!({"query":"old"}));
    assert_eq!(ranked["ranking"], "fast", "{ranked}");
    let hits = execute(&tools, "ast_grep", json!({"pattern":"old($X)"}));
    assert_eq!(hits["matches"].as_array().map(Vec::len), Some(1));
    let p = preview(&tools, "python", ".");
    assert_eq!(p["match_count"], 1);
    assert_eq!(apply(&tools, &p)["ok"], true);
    assert_eq!(fs::read_to_string(hidden).unwrap(), "old(secret_marker)");
}
