//! Subagent identity, scheduling, result delivery and persistent lifecycle.
mod binding;
pub(crate) mod catalog;
mod dispatch;
mod followup;
mod gc;
mod lifecycle;
#[cfg(test)]
mod lifecycle_cases;
mod observe;
mod results;
mod task_tool;
#[cfg(test)]
mod tests;
mod uri;
mod worker;
mod workspace;

pub(crate) use gc::{has_session_data, is_events_log_name, remove_session_data};
pub use observe::HubAgent;
pub use observe::ObservedRecord;
pub(crate) use observe::events_log_path;
pub use observe::{
    ArgumentPreview, EventCursor, EventPage, HubEvent, HubSnapshot, ObservedEntry, OverviewPage,
    SubagentCounts,
};

use pp_config::config::TaskSettings;

use crate::agent::Agent;
use crate::agent::input::InputQueue;
use anyhow::{Context, Result};
use async_openai::types::chat::FunctionObject;
use pp_core::cancellation::CancellationToken;
use pp_core::model::ThinkLevel;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64},
        mpsc,
    },
    time::Duration,
};

#[cfg(test)]
use anyhow::bail;
#[cfg(test)]
use pp_config::config::ModelRole;
#[cfg(test)]
use pp_core::events::AgentEvent;
#[cfg(test)]
use pp_core::plan::WorkMode;
#[cfg(test)]
use std::thread;
#[cfg(test)]
use std::time::Instant;

#[derive(Clone, Serialize, Deserialize)]
pub struct Spec {
    #[serde(default)]
    pub model_role: Option<pp_config::config::ModelRole>,
    #[serde(default)]
    pub role_route: Option<pp_config::config::RoleRoute>,
    pub definition: String,
    pub prompt: String,
    pub context: String,
    pub model: String,
    pub thinking: ThinkLevel,
    pub tools: Vec<String>,
    pub spawns: Vec<String>,
    pub output_schema: Option<Value>,
    pub cwd: PathBuf,
    pub depth: usize,
    pub readonly: bool,
    pub isolated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<usize>,
    #[serde(default, deserialize_with = "persisted_cost")]
    pub cost: Option<pp_config::models::ModelCost>,
}

/// Reads the rate persisted in the registry. Older versions serialized an omitted `cacheWrite` as `null`,
/// which the config file strictly rejects, but registries already written must still be recoverable:
/// only `cacheWrite: null` is treated as omitted here, and every other field is still strictly validated by `ModelCost`.
fn persisted_cost<'de, D>(deserializer: D) -> Result<Option<pp_config::models::ModelCost>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    let Some(mut value) = Option::<Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    if let Some(object) = value.as_object_mut()
        && object.get("cacheWrite").is_some_and(Value::is_null)
    {
        object.remove("cacheWrite");
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(D::Error::custom)
}

/// Each settled subagent request is added to the run cost.
///
/// Pricing goes only through [`pp_config::models::ModelCost::calculate`]: an unknown cache, a missing rate or a
/// non-finite amount keeps the whole segment unknown instead of filling in zero.
fn accumulate_cost(
    total: Option<f64>,
    price: Option<pp_config::models::ModelCost>,
    usage: pp_core::context::TokenUsage,
) -> Option<f64> {
    let cost = price?.calculate(usage)?.total();
    let total = total? + cost;
    total.is_finite().then_some(total)
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub name: String,
    pub parent: String,
    pub generation: u64,
    pub status: String,
    pub spec: Spec,
    pub session_file: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered_ms: Option<u64>,
    pub updated_ms: u64,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub agent_id: String,
    pub owner: String,
    pub status: String,
    pub task: String,
    pub result: Option<Value>,
    pub consumed: bool,
    pub duration_ms: u64,
    #[serde(default)]
    pub started_ms: u64,
    pub requests: usize,
    pub tokens: u64,
    #[serde(default)]
    pub cost: Option<f64>,
}

impl Run {
    /// The sequence number assigned when this run was registered.
    pub fn number(&self) -> u64 {
        self.id
            .strip_prefix('r')
            .and_then(|rest| rest.parse().ok())
            .unwrap_or(0)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Disk {
    version: u32,
    agents: BTreeMap<String, Record>,
    runs: BTreeMap<String, Run>,
    next_id: u64,
}
struct Live {
    sender: mpsc::Sender<Work>,
    input: InputQueue,
    cancellation: CancellationToken,
    /// Record generation published by this worker; only it may remove its own Live slot.
    generation: u64,
}
struct State {
    disk: Disk,
    live: BTreeMap<String, Live>,
    workers: usize,
    retiring: BTreeMap<String, u64>,
    stopping: bool,
}
type Validator = dyn Fn(&mut Spec) -> Result<()> + Send + Sync;
type Factory = dyn Fn(&Record, Binding) -> Result<Agent> + Send + Sync;
pub(crate) fn is_read_only_child_tool(name: &str, mcp: impl FnOnce(&str) -> bool) -> bool {
    matches!(
        name,
        "read" | "rg" | "glob" | "web_search" | "ast_grep" | "find" | "lsp"
    ) || mcp(name)
}

#[derive(Default)]
struct McpTools {
    all: Vec<String>,
    read_only: Vec<String>,
}

struct CustomRolesCache {
    cwd: PathBuf,
    plugin_sources: Vec<(String, PathBuf, PathBuf)>,
    fingerprint: catalog::CustomRolesFingerprint,
    definitions: Vec<catalog::Definition>,
}

struct Inner {
    // In-process observation revision: drives incremental UI refresh only, never persisted.
    revision: AtomicU64,
    // One whole-line append lock plus optional pending delta buffer per agent; the worker holds its own Arc.
    appends: Mutex<BTreeMap<String, Arc<Mutex<observe::AppendState>>>>,
    observe_errors: Mutex<BTreeMap<String, String>>,
    /// Retains retryable handles after an isolated child Registry cleanup fails and propagates a typed error to the parent agent.
    lsp_cleanup: Mutex<Vec<pp_lsp::Cleanup>>,
    cleanup_errors: Mutex<Vec<anyhow::Error>>,
    output_previews: Mutex<BTreeMap<String, observe::ObservedRecord>>,
    /// Command display snapshots are kept independently of the main output.
    shell_previews: Mutex<BTreeMap<String, observe::ObservedRecord>>,
    model_progress: Mutex<BTreeMap<String, observe::ModelProgress>>,
    runtime_models: Mutex<Option<crate::model_control::Binding>>,
    model_roles: Mutex<pp_config::config::ModelRoles>,
    accounting: Mutex<Option<pp_config::task_status::Ledger>>,
    state: Mutex<State>,
    stopping: AtomicBool,
    changed: Condvar,
    settings: TaskSettings,
    semaphore: Arc<worker::ConcurrencyPool>,
    dir: Mutex<PathBuf>,
    user: PathBuf,
    plugin_agent_sources: Mutex<Vec<(String, PathBuf, PathBuf)>>,
    custom_roles_cache: Mutex<Option<CustomRolesCache>>,
    factory: Mutex<Option<Arc<Factory>>>,
    validate: Arc<Validator>,
    write_lock: Mutex<Option<Arc<Mutex<()>>>>,
    mcp_tools: Mutex<McpTools>,
    plan_mode: bool,
}
#[derive(Clone)]
pub struct Binding {
    inner: Arc<Inner>,
    pub owner: String,
    pub depth: usize,
    pub spawns: Vec<String>,
    pub model: String,
    pub thinking: ThinkLevel,
    pub cwd: PathBuf,
    pub readonly: bool,
}
struct Work {
    accounting: Option<pp_config::task_status::Ledger>,
    run: String,
    task: String,
    cancellation: CancellationToken,
}

/// Idle poll period of a persistent worker: it checks the idle TTL and also reports late LSP diagnostics promptly.
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(50);

pub(super) const TASK_DISABLED_ERROR: &str =
    "subagent task tool is disabled (task.max_concurrency is 0)";

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let parent = path.parent().context("missing persist directory")?;
    fs::create_dir_all(parent)?;
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    // The Registry is saved inside the shared scheduling lock, serializing small JSON writes in memory before atomic persist.
    let bytes = serde_json::to_vec(value)?;
    pp_config::atomic::atomic_write_private(path, &bytes)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}
impl Inner {
    fn directory(&self) -> PathBuf {
        lock(&self.dir).clone()
    }
    fn save(&self, state: &State) -> Result<()> {
        atomic_json(&self.directory().join("registry.json"), &state.disk)?;
        self.bump_revision();
        Ok(())
    }
}
pub(crate) struct RootOptions {
    pub dir: PathBuf,
    pub user: PathBuf,
    pub cwd: PathBuf,
    pub model: String,
    pub thinking: ThinkLevel,
    pub settings: TaskSettings,
    pub plan_mode: bool,
}

#[cfg(test)]
pub(crate) use pp_tools::validate_output;
pub(crate) use pp_tools::validate_schema;

pub(super) fn function(
    name: &str,
    description: &str,
    properties: Value,
    required: &[&str],
) -> FunctionObject {
    FunctionObject {
        name: name.into(),
        description: Some(description.into()),
        parameters: Some(
            json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
        ),
        ..Default::default()
    }
}

impl pp_tools::SubagentHost for Binding {
    fn definitions(&self, mode: pp_core::plan::WorkMode) -> Vec<FunctionObject> {
        self.definitions(mode)
    }

    fn pending(&self) -> bool {
        self.pending()
    }

    fn plan_mode(&self) -> bool {
        self.plan_mode()
    }

    fn is_root(&self) -> bool {
        self.depth == 0
    }

    fn bind_session(&self, dir: &Path, id: &str) {
        self.bind_session(dir, id);
    }

    fn execute_task(
        &self,
        arguments: &str,
        plan: bool,
        cancellation: &CancellationToken,
    ) -> Result<Value> {
        self.execute("task", arguments, plan, cancellation)
    }

    fn uri(
        &self,
        tool: &str,
        path: &str,
        content: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<Value> {
        self.uri(tool, path, content, cancellation)
    }

    fn read_agent_result(
        &self,
        source: &str,
        cancellation: &CancellationToken,
    ) -> Result<(Value, Option<Value>)> {
        self.read_agent_result(source, cancellation)
    }

    fn wait_jobs(&self, ids: &[String]) -> Result<Vec<pp_workspace::WaitJob>> {
        self.wait_jobs(ids)
    }

    fn acknowledge(&self, ids: &[String]) -> Result<()> {
        self.acknowledge(ids)
    }

    fn check_lsp_cleanup(&self) -> Result<()> {
        self.check_lsp_cleanup()
    }

    fn cancel_runs(&self, ids: &[String]) -> Result<()> {
        self.cancel_runs(ids)
    }

    fn reap_runs(&self, ids: &[String]) -> Result<()> {
        self.reap_runs(ids)
    }

    fn shutdown(&self) -> Result<()> {
        self.shutdown()
    }
}
