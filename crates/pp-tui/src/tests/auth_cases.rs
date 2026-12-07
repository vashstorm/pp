use super::*;
use crate::auth::{Action, Reply, Request, Worker};
use pp_config::auth::Provider;

#[test]
fn auth_first_login_bootstraps_agent_without_restarting_ui_or_losing_draft() {
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("agent");
    std::fs::create_dir(&global).unwrap();
    let token = pp_core::cancellation::CancellationToken::new();
    pp_config::auth::service::commit_login(
        &global,
        Provider::Zai,
        pp_config::auth::Credential::api_key("fixture-private".into()),
        &token,
    )
    .unwrap();
    let store = pp_config::auth::Store::load(&global.join("agent.db")).unwrap();
    let mut catalog = pp_config::auth::models::Catalog::default();
    catalog.providers.insert(
        "zai".into(),
        pp_config::auth::models::Entry {
            auth: Provider::Zai,
            generation: store.credentials[&Provider::Zai].generation.clone(),
            protocol: Provider::Zai.protocol(),
            models: std::collections::BTreeMap::from([(
                "remote".into(),
                pp_config::auth::models::Model {
                    protocol: None,
                    model: "remote".into(),
                    context_window: None,
                    efforts: None,
                },
            )]),
        },
    );
    catalog.save(&global.join("models-sub.yml")).unwrap();
    let factory = pp_runtime::agent::Bootstrap {
        dir: global,
        cwd: dir.path().into(),
        skills: pp_config::skills::Skills::default().shared(),
        plugins: pp_config::plugins::PluginRegistry::empty().shared(),
        prompt: pp_runtime::system_prompt::Snapshot::bundled(),
        permission: std::sync::Arc::new(pp_permission::Gate::new()),
        sandbox_override: None,
        sandbox: Default::default(),
        mcp: std::sync::Arc::new(pp_mcp::McpManager::empty()),
        models: Default::default(),
        allowed_tools: None,
        subagents_enabled: true,
        hooks_enabled: true,
        ephemeral: false,
        max_turns: None,
        output_schema: None,
    };
    let mut app = App::new(Err(anyhow::anyhow!("No models configured"))).unwrap();
    app.bootstrap = Some(factory);
    let (worker, requests, replies) = Worker::fixture();
    app.auth_worker = worker;
    app.input.insert_str("existing draft");
    assert!(app.open_auth(false));
    assert!(matches!(requests.recv().unwrap().0, Request::List));
    replies
        .send(Reply::Listed(Ok(vec![Provider::Zai])))
        .ok()
        .unwrap();
    app.receive();
    replies
        .send(Reply::Updated(Ok(pp_config::auth::service::Update {
            logged: vec![Provider::Zai],
            message: "Discovered 1 model".into(),
        })))
        .ok()
        .unwrap();
    app.receive();
    let factory = match requests.recv().unwrap().0 {
        Request::Bootstrap(factory) => factory,
        _ => panic!("the first authorization must initialize the Agent"),
    };
    replies
        .send(Reply::Bootstrapped(factory.build().map(Box::new)))
        .ok()
        .unwrap();
    app.receive();
    assert!(matches!(app.state, State::Ready));
    assert_eq!(app.current_model.as_ref().unwrap().reference, "zai/remote");
    assert_eq!(app.input.lines(), &["existing draft"]);
    app.apply_auth_action(Action::Close);
    assert!(app.auth_panel.is_none());
    assert!(app.input_history.is_empty());
}
