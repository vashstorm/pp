mod integration {
    use super::super::*;
    use pp_config::config::{
        SandboxMode, SandboxSettings, SearxngSettings, WebSearchProvider, WebSearchSettings,
    };
    use pp_llm::web_search::{SearchSource, WebSearchResponse};
    use pp_sandbox::{ProbeResult, Sandbox};
    use std::sync::Arc;

    fn ok_response(provider: &str, label: &str) -> WebSearchResponse {
        WebSearchResponse {
            provider: provider.to_owned(),
            provider_label: label.to_owned(),
            answer: None,
            sources: vec![SearchSource {
                title: "Rust Docs".into(),
                url: "https://doc.rust-lang.org/".into(),
                snippet: Some("Official documentation".into()),
                published_date: None,
                age_seconds: None,
                author: None,
            }],
            notes: Vec::new(),
            failures: Vec::new(),
            formatted_text:
                "[1] Rust Docs\n    https://doc.rust-lang.org/\n    Official documentation".into(),
        }
    }

    #[test]
    fn web_search_is_exposed_in_every_mode_and_enforces_sandbox_network_policy() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::new(dir.path().to_path_buf(), EditMode::Replace).unwrap();

        for defs in [
            tools.all_definitions(WorkMode::Execute),
            tools.all_definitions(WorkMode::Plan),
            tools.review_definitions(),
        ] {
            assert!(defs.iter().any(|d| d.name == "web_search"));
        }

        let document = PlanDocument::new().unwrap();
        let workflow = WorkflowState::default();
        let run_with = |policy: ToolPolicy<'_>| {
            let mut called = false;
            let exec = tools.execute_with_web(
                "web_search",
                &json!({"query": "rust 1.88"}).to_string(),
                "ws-call",
                policy,
                None,
                &CancellationToken::new(),
                &mut |_| {},
                &mut |action, _| match action {
                    web_search::WebAction::Search {
                        request,
                        allow_external,
                        ..
                    } => {
                        called = true;
                        assert_eq!(request.query, "rust 1.88");
                        assert!(allow_external);
                        Ok(web_search::WebOutcome::Search(ok_response(
                            "public",
                            "Public Web",
                        )))
                    }
                    web_search::WebAction::Read(_) => unreachable!(),
                },
            );
            assert!(called);
            let val: Value = serde_json::from_str(&exec.output).unwrap();
            assert_eq!(val["ok"], true, "{val}");
            assert_eq!(val["provider"], "public");
            assert_eq!(val["details"]["source_count"], 1);
        };

        run_with(ToolPolicy::Execute {
            workflow: &workflow,
        });
        run_with(ToolPolicy::Plan {
            document: &document,
            sealed: false,
            input: None,
        });
        run_with(ToolPolicy::Review);

        // With webSearch.enabled off, none of the three modes exposes it and execution rejects it.
        tools.configure_web_search(WebSearchSettings {
            enabled: false,
            ..Default::default()
        });
        for defs in [
            tools.all_definitions(WorkMode::Execute),
            tools.all_definitions(WorkMode::Plan),
            tools.review_definitions(),
        ] {
            assert!(!defs.iter().any(|d| d.name == "web_search"));
        }
        let disabled = tools.execute(
            "web_search",
            &json!({"query": "rust"}).to_string(),
            "ws-disabled",
            ToolPolicy::Execute {
                workflow: &workflow,
            },
            &CancellationToken::new(),
            &mut |_| {},
        );
        let val: Value = serde_json::from_str(&disabled.output).unwrap();
        assert_eq!(val["ok"], false);
        assert!(
            val["error"]
                .as_str()
                .is_some_and(|e| e.contains("disabled")),
            "{val}"
        );

        // Sandbox network policy gates the provider; loopback SearXNG stays reachable.
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let mut tools = Tools::new(dir.path().to_path_buf(), EditMode::Replace).unwrap();
        tools
            .permission
            .select(Some(pp_config::config::PermissionMode::AcceptEdits))
            .unwrap();
        tools.set_sandbox(Arc::new(Sandbox::with_probe_for_test(
            SandboxSettings {
                mode: SandboxMode::ReadOnly,
                network: false,
                ..Default::default()
            },
            dir.path(),
            Some(home.path()),
            Some(Path::new("/tmp")),
            ProbeResult::Available,
        )));
        let workflow = WorkflowState::default();

        // With no local SearXNG by default, it is rejected until the offline sandbox is authorized.
        let denied = tools.execute_with_web(
            "web_search",
            &json!({"query": "rust"}).to_string(),
            "sbx-deny",
            ToolPolicy::Execute {
                workflow: &workflow,
            },
            None,
            &CancellationToken::new(),
            &mut |_| {},
            &mut |_, _| unreachable!("runner must not be called when sandbox blocks network"),
        );
        let val: Value = serde_json::from_str(&denied.output).unwrap();
        assert_eq!(val["ok"], false);
        assert!(
            val["error"]
                .as_str()
                .is_some_and(|e| e.contains("requires permission")),
            "{val}"
        );

        // After configuring a local loopback SearXNG it passes under the macOS loopback-allow semantics and receives allow_external_network=false.
        tools.configure_web_search(WebSearchSettings {
            provider: WebSearchProvider::Auto,
            searxng: Some(SearxngSettings {
                endpoint: "http://127.0.0.1:8080".into(),
                token: None,
                basic_username: None,
                basic_password: None,
                engines: None,
                categories: None,
                language: None,
                safesearch: None,
            }),
            ..Default::default()
        });
        let mut observed_external = None;
        let allowed = tools.execute_with_web(
            "web_search",
            &json!({"query": "rust"}).to_string(),
            "sbx-loopback",
            ToolPolicy::Execute {
                workflow: &workflow,
            },
            None,
            &CancellationToken::new(),
            &mut |_| {},
            &mut |action, _| match action {
                web_search::WebAction::Search { allow_external, .. } => {
                    observed_external = Some(allow_external);
                    Ok(web_search::WebOutcome::Search(ok_response(
                        "searxng", "SearXNG",
                    )))
                }
                web_search::WebAction::Read(_) => unreachable!(),
            },
        );
        let val: Value = serde_json::from_str(&allowed.output).unwrap();
        assert_eq!(val["ok"], true, "{val}");
        assert_eq!(observed_external, Some(false));

        // Explicitly requesting an external engine is still rejected by the sandbox.
        let explicit_ext = tools.execute_with_web(
            "web_search",
            &json!({"query": "rust", "provider": "duckduckgo"}).to_string(),
            "sbx-ext",
            ToolPolicy::Execute {
                workflow: &workflow,
            },
            None,
            &CancellationToken::new(),
            &mut |_| {},
            &mut |_, _| unreachable!(),
        );
        let val: Value = serde_json::from_str(&explicit_ext.output).unwrap();
        assert_eq!(val["ok"], false);

        // Once networking is approved, web_search passes under the offline sandbox and receives allow_external=true
        let mut approved_tools = Tools::new(dir.path().to_path_buf(), EditMode::Replace).unwrap();
        approved_tools.set_sandbox(Arc::new(Sandbox::with_probe_for_test(
            SandboxSettings {
                mode: SandboxMode::WorkspaceWrite,
                network: false,
                ..Default::default()
            },
            dir.path(),
            Some(home.path()),
            Some(Path::new("/tmp")),
            ProbeResult::Available,
        )));
        approved_tools.permission = pp_permission::Gate::for_process(
            home.path(),
            Some(pp_config::config::PermissionMode::AcceptEdits),
            false,
        );
        approved_tools.permission.set_handler(Box::new(|req, _| {
            assert!(req.reason.contains("Internet access"));
            Ok(pp_permission::PermissionDecision::Approve)
        }));
        let ok_search = approved_tools.execute_with_web(
            "web_search",
            &json!({"query": "rust", "provider": "duckduckgo"}).to_string(),
            "sbx-approved",
            ToolPolicy::Execute {
                workflow: &workflow,
            },
            None,
            &CancellationToken::new(),
            &mut |_| {},
            &mut |action, _| match action {
                web_search::WebAction::Search { allow_external, .. } => {
                    assert!(allow_external);
                    Ok(web_search::WebOutcome::Search(ok_response(
                        "duckduckgo",
                        "DuckDuckGo",
                    )))
                }
                web_search::WebAction::Read(_) => unreachable!(),
            },
        );
        let val: Value = serde_json::from_str(&ok_search.output).unwrap();
        assert_eq!(val["ok"], true, "{val}");

        // With the sandbox explicitly enabled but unavailable on the platform, external search must fail closed.
        let unavailable = Sandbox::with_probe_for_test(
            SandboxSettings {
                mode: SandboxMode::ReadOnly,
                network: false,
                ..Default::default()
            },
            dir.path(),
            Some(home.path()),
            Some(Path::new("/tmp")),
            ProbeResult::Unavailable {
                reason: "nested".into(),
            },
        );
        assert!(
            web_search::sandbox_network_decision(
                unavailable.view(None),
                &WebSearchSettings::default(),
                None
            )
            .is_err()
        );
    }
}
