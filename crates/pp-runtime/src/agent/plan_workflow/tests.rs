use super::*;
use crate::agent::input::InputQueue;
use crate::agent::persistence::SessionJournal;
use crate::agent::plan_sync::sync_plan_todos;
use crate::agent::tests::{
    EXPLORATION, ORIGIN, PLAN_CONTENT, err_message, journal_workflow, plan_workflow,
    runtime_input_agent, seed_session, write_plan_file,
};
use pp_config::config::EditMode;
use pp_config::config::ModelCatalog;
use pp_core::plan;
use pp_core::plan::{ExecutionContext, PlanLocation, PlanStatus, ReviewToken};
use pp_tools::Tools;
use pp_tools::plan_catalog;
use serde_json::json;

mod handoff_cases;
mod progress_archive_cases;
mod reconcile_resume_cases;
mod revision_cases;
mod todo_sync_cases;

fn user_texts(agent: &Agent) -> Vec<String> {
    let native = serde_json::to_value(&agent.session).unwrap();
    let request = &native["request"];
    let entries = match request["messages"].as_array() {
        Some(messages) => messages.clone(),
        None => request["input"].as_array().unwrap().clone(),
    };
    entries
        .iter()
        .filter(|entry| entry["role"] == "user")
        .map(|entry| match &entry["content"] {
            serde_json::Value::String(text) => text.clone(),
            parts => parts
                .as_array()
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(|part| part["text"].as_str())
                        .collect::<String>()
                })
                .unwrap_or_default(),
        })
        .collect()
}

fn session_tool_count(agent: &Agent) -> usize {
    serde_json::to_value(&agent.session).unwrap()["request"]["tools"]
        .as_array()
        .unwrap()
        .len()
}

fn plan_path(agent: &Agent, id: &str) -> std::path::PathBuf {
    agent
        .tools
        .plan_dir()
        .join("drafts")
        .join(format!("{id}.md"))
}

// --- Automatic archival after a successful finish (stage 3) ---
const CANARY_FILE: &str = "create-canary.md";

/// Archive fixture for Execute + Executed + Drafts: the AI file name is already bound, the
/// registry already holds the Drafts identity and the initial body is already on disk.
fn archive_fixture(
    dir: &std::path::Path,
    protocol: &str,
    content: &str,
    approved_tasks: Option<Vec<String>>,
) -> Agent {
    let mut agent = runtime_input_agent(dir, protocol, "127.0.0.1:1", "");
    let mut workflow = plan_workflow(content, ORIGIN, PlanStatus::Executed);
    workflow.mode = WorkMode::Execute;
    {
        let document = workflow.plan.as_mut().expect("plan bound");
        document.file_name = Some(CANARY_FILE.to_owned());
        document.approved_tasks = approved_tasks;
    }
    agent.workflow = workflow;
    register_entry(
        &agent,
        agent.workflow.plan.as_ref().unwrap().id.as_str(),
        CANARY_FILE,
        PlanLocation::Drafts,
    );
    seed_session(&mut agent, EXPLORATION);
    write_plan_file(&agent, content);
    agent
}

fn archive_paths(agent: &Agent) -> (std::path::PathBuf, std::path::PathBuf) {
    (
        agent.tools.plan_dir().join("drafts").join(CANARY_FILE),
        agent.tools.plan_dir().join("done").join(CANARY_FILE),
    )
}

fn archive_skipped(agent: &mut Agent, content: &str) -> bool {
    write_plan_file(agent, content);
    !agent
        .archive_completed_plan(&mut |_event| {})
        .expect("skip is not an error")
}

fn archive_error(agent: &mut Agent, content: &str) -> String {
    write_plan_file(agent, content);
    err_message(agent.archive_completed_plan(&mut |_event| {}))
}

// --- Targeted regression for ID reconciliation (reconcile_plan_location) ---
fn register_entry(agent: &Agent, id: &str, file_name: &str, location: PlanLocation) {
    let workspace = agent.tools.plan_store().open_or_create().unwrap();
    let _lock = pp_tools::plan_catalog::PlanCatalogLock::acquire(&workspace).unwrap();
    let snapshot = pp_tools::plan_catalog::load_catalog(&workspace).unwrap();
    let mut catalog = snapshot.catalog;
    catalog
        .entries
        .push(pp_tools::plan_catalog::PlanCatalogEntry {
            id: id.to_owned(),
            file_name: file_name.to_owned(),
            location,
            deleted: false,
            deleted_file_identity: None,
        });
    pp_tools::plan_catalog::save_catalog(&workspace, snapshot.raw.as_deref(), &catalog).unwrap();
}

fn registered_entry(agent: &Agent, id: &str) -> (String, PlanLocation) {
    let workspace = agent.tools.plan_store().open_existing().unwrap().unwrap();
    let _lock = pp_tools::plan_catalog::PlanCatalogLock::acquire(&workspace).unwrap();
    let snapshot = pp_tools::plan_catalog::load_catalog(&workspace).unwrap();
    let entry = snapshot.catalog.active_by_id(id).expect("entry registered");
    (entry.file_name.clone(), entry.location)
}

// --- todo lifecycle sync (Step 4) ---
fn task_states(agent: &Agent) -> Vec<(String, pp_core::todo::TodoStatus, Option<String>)> {
    agent
        .workflow
        .todos
        .iter()
        .flat_map(|phase| phase.tasks.iter())
        .map(|task| (task.content.clone(), task.status, task.blocker.clone()))
        .collect()
}

/// Execute+Executed two-task fixture: the approval vector is frozen, the AI file name is
/// registered, runtime state is placed by hand (first active, second blocked with a reason)
/// and the on-disk body is unchecked. The session is not seeded: callers seed it as needed
/// (including trimming todo fields).
fn executed_todo_fixture(dir: &std::path::Path, protocol: &str) -> (Agent, String, String) {
    const FIRST: &str = "Create hello.txt and read back hello.";
    const SECOND: &str = "Verify the failure boundary.";
    let content = format!("# Create hello\n\n- [ ] {FIRST}\n- [ ] {SECOND}\n");
    let mut agent = runtime_input_agent(dir, protocol, "127.0.0.1:1", "");
    agent.workflow = plan_workflow(&content, ORIGIN, PlanStatus::Executed);
    agent.workflow.mode = WorkMode::Execute;
    let plan_id = agent.workflow.plan.as_ref().unwrap().id.clone();
    let file_name = format!("{plan_id}.md");
    {
        let document = agent.workflow.plan.as_mut().unwrap();
        document.file_name = Some(file_name.clone());
        document.approved_tasks = Some(vec![FIRST.to_owned(), SECOND.to_owned()]);
    }
    register_entry(&agent, &plan_id, &file_name, PlanLocation::Drafts);
    agent.workflow.todos = vec![pp_core::todo::TodoPhase {
        name: "Tasks".into(),
        tasks: vec![
            pp_core::todo::TodoItem {
                content: FIRST.into(),
                status: pp_core::todo::TodoStatus::InProgress,
                blocker: None,
            },
            pp_core::todo::TodoItem {
                content: SECOND.into(),
                status: pp_core::todo::TodoStatus::Blocked,
                blocker: Some("waiting on CI".into()),
            },
        ],
    }];
    agent.workflow.todo_plan_id = Some(plan_id);
    write_plan_file(&agent, &content);
    (agent, FIRST.to_owned(), SECOND.to_owned())
}

/// An agent journaled into the fixture's global sessions directory, as
/// production does, with its own working directory.
fn fixture_agent(cwd: &std::path::Path, sessions: &std::path::Path, protocol: &str) -> Agent {
    std::fs::create_dir_all(cwd).unwrap();
    let global = sessions.parent().unwrap();
    let settings = global.join("settings.yml");
    let models = global.join("models.yml");
    std::fs::write(&settings, "{}\n").unwrap();
    std::fs::write(
        &models,
        json!({"providers":{"fixture": { "api_key":"fixture-key", "protocol":protocol,
            "models":{"one": {"model":"one"}}
        }}})
        .to_string(),
    )
    .unwrap();
    Agent::new(
        ModelCatalog::from_files(&settings, &models).unwrap(),
        Tools::new(cwd.to_owned(), EditMode::Replace).unwrap(),
        sessions.to_owned(),
    )
    .unwrap()
}
