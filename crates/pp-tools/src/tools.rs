use crate::ports::{
    HookHalt, PlanSubmitGate, SubagentHost, ToolHookCall, validate_output, yield_definition,
};
use anyhow::{Context, Result, bail, ensure};
use async_openai::types::chat::FunctionObject;
use pp_config::config::EditMode;
use pp_config::config::ToolLimits;
use pp_core::cancellation::CancellationToken;
use pp_core::cancellation::Cancelled;
use pp_core::cancellation::CleanupError;
use pp_core::events::AgentEvent;
use pp_core::plan::PlanDocument;
use pp_core::plan::WorkMode;
use pp_core::plan::WorkflowState;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

#[cfg(test)]
use pp_core::events::OutputStream;
#[cfg(test)]
use pp_core::plan::PlanStatus;
#[cfg(test)]
use std::io::{self, Read};

mod access;
mod ast;
mod exploration;
pub use exploration::ExplorationRequest;
mod candidates;
mod find;
pub use access::edit_path;
mod dispatch;
mod edit;
mod glob;
mod hashline;
mod instructions;
mod lifecycle;
pub mod permission;
use lifecycle::{finalize_tool_execution, tool_metric_name};
mod lsp;
mod mcp_proxy;
mod plan;
mod rg;
pub use plan::PlanChange;
pub mod plan_catalog;
pub mod read;
mod replace;
use pp_workspace::{diff, output, save};
mod shell_fields;
use shell_fields::ModelProjection;
mod stream;
#[cfg(test)]
use pp_workspace::stream_text::StreamText;
use stream::emit_background_snapshot;
#[cfg(test)]
use stream::{PIPE_CHUNK_SIZE, drain_pipe};
pub mod todo;
mod todo_route;
pub mod wait;
pub mod web_search;

#[cfg(test)]
const OUTPUT_LIMIT: usize = 65_536;

/// Per-call budget for syncing already-started clients after a commit: same cap as the inline
/// diagnostics wait; with auto diagnostics on the managed worker re-syncs with the background budget, otherwise this is the only bounded sync.
const POST_SAVE_SYNC: Duration = Duration::from_millis(500);
/// The `write` target was created externally after the baseline read: refuse the write instead of replacing it unconditionally.
const WRITE_NEW_CONFLICT: &str = "File appeared after the write started; write refused instead of overwriting it. Read the file and use edit.";

pub struct Tools {
    ast_enabled: bool,
    ast_preview: RefCell<Option<ast::Preview>>,
    find_settings: pp_config::config::FindSettings,
    rerank: Option<find::Ranker>,
    exploration: exploration::State,
    pub artifacts: output::Store,
    pub ask_handler: Option<pp_core::interaction::SharedAskHandler>,
    pub permission: permission::Gate,
    pub mcp: std::sync::Arc<pp_mcp::McpManager>,
    /// Subagents share the parent manager: dispatch goes through proxy calls, so the parent connection survives a subagent cancel.
    pub mcp_shared: bool,
    pub mcp_readonly: bool,
    mcp_settings: pp_config::config::McpSettings,
    pub lsp: Option<pp_lsp::Registry>,
    /// Held only by the owner of the root/standalone Registry; a subagent borrowing the parent Registry keeps `None`
    /// and does not stop the parent process on Drop.
    lsp_cleanup: Option<pp_lsp::Cleanup>,
    /// Forced read-only: a readonly subagent only gets the restricted action table, and the execution layer rejects write actions too.
    pub lsp_readonly: bool,
    /// Per-Agent owner for save-linked and late diagnostics; subagents must create their own and never share the inbox.
    pub lsp_owner: pp_lsp::writethrough::Owner,
    pub subagent: Option<std::sync::Arc<dyn SubagentHost>>,
    pub allowed_tools: Option<crate::AllowedTools>,
    pub yield_schema: Option<Value>,
    pub yielded: RefCell<Option<Value>>,
    pub skills: pp_config::skills::SharedSkills,
    cwd: PathBuf,
    edit_mode: EditMode,
    workspace: save::Workspace,
    plan_store: save::PlanStore,
    cache_home: Option<PathBuf>,
    pub write_lock: std::sync::Arc<std::sync::Mutex<()>>,
    web_cache: RefCell<read::WebCache>,
    read_dedup: RefCell<read::ReadDedupCache>,
    snapshots: RefCell<hashline::Store>,
    project_instructions: RefCell<Option<crate::project_instructions::State>>,
    background_tasks: pp_bash::TaskManager,
    eval: pp_eval::Session,
    eval_enabled: bool,
    eval_interpreter: Option<String>,
    eval_js_runtime: Option<String>,
    eval_py_available: bool,
    eval_js_available: Option<pp_eval::JsRuntimeKind>,
    wait_state: RefCell<wait::State>,
    pub limits: ToolLimits,
    host_defaults: pp_workspace::host_defaults::HostDefaults,
    sandbox: std::sync::Arc<pp_sandbox::Sandbox>,
    web_search: pp_config::config::WebSearchSettings,
    /// Monotonic revision of the definition inputs that are not captured by the permission/sandbox
    /// snapshot, the work mode or the MCP tool table: every setter that can change `all_definitions`
    /// (or the prompt built from it) bumps it, so consumers compare one number instead of rebuilding
    /// the whole tool table on every turn.
    definitions_revision: u64,
}

/// Complete identity of the definitions `all_definitions(mode)` would produce.
///
/// Consumers (the instruction refresh of the agent loop) compare this key instead of rebuilding and
/// deep-comparing the tool table. It deliberately contains only cheap, always-current inputs: the local
/// revision covers edit mode, limits, allowed tools, eval/web/MCP settings, LSP state, ask/subagent/yield
/// wiring and an explicitly replaced MCP manager; the MCP revision covers the remote tool table; the
/// permission and sandbox snapshots are read from their live authority on every comparison so a preset
/// or sandbox change can never be missed. Role schemas, skills and project bodies are not part of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionsRevision {
    pub local: u64,
    pub mcp: u64,
    pub mode: WorkMode,
    pub permission: pp_config::config::PermissionMode,
    pub sandbox_mode: Option<pp_config::config::SandboxMode>,
    pub sandbox: pp_sandbox::SandboxStatus,
}

/// Separates a tool's serialized result from a process cleanup failure that
/// must stop the agent rather than be treated as an ordinary command failure.
pub struct ToolExecution {
    pub output: String,
    pub images: Vec<read::ToolImage>,
    pub stop_error: Option<anyhow::Error>,
    /// Outcome of the dedicated plan tools for this single call; the caller
    /// applies it to the shared workflow state at the batch commit boundary.
    pub plan_change: Option<PlanChange>,
    /// Hook context collected by this call, appended to the batch's trailing developer message in production order.
    pub hook_context: Vec<String>,
    /// A pre denial already consumed this context; once post stops or fails the batch, no further call runs.
    pub hook_halt: Option<HookHalt>,
    /// Outcome of one todo call (standalone list or plan projection); the
    /// caller installs it on the workflow at the batch commit boundary via
    /// `apply_todo_change`. `None` for every non-todo tool and for `view`.
    pub todo_change: Option<todo::TodoChange>,
}

/// Per-call tool authorization, borrowed from the agent's current workflow
/// for every batch. The execution-layer gate inside `execute` is
/// authoritative; hidden tool schemas never are.
#[derive(Clone, Copy)]
pub enum ToolPolicy<'a> {
    /// Normal execution with the full toolset; the borrowed workflow state
    /// classifies todo calls as standalone lists or bound plan projections.
    Execute { workflow: &'a WorkflowState },
    /// Independent plan review: read-only investigation tools only; no ask,
    /// no plan writes or shell. MCP requires explicit read-only authorization.
    Review,
    /// Plan mode: whitelisted research tools plus the dedicated plan tools.
    Plan {
        document: &'a PlanDocument,
        /// Set once this batch has successfully submitted the plan; every
        /// later call in the batch is refused with a per-call result.
        sealed: bool,
        /// Running input queue for the plan-submit boundary; `None` only in
        /// isolated tool unit tests.
        input: Option<&'a dyn PlanSubmitGate>,
    },
}

/// In-process research tools; also used by the independent reviewer.
pub(super) const PLAN_SEARCH_TOOLS: &[&str] = &["glob", "web_search", "ast_grep", "find"];
/// Plan-mode-only tools that mutate the review boundary.
const PLAN_WRITE_TOOLS: &[&str] = &["plan_submit"];
/// Research tools Plan mode keeps from the ordinary Execute list.
pub(super) const PLAN_BASE_TOOLS: &[&str] = &["read", "rg"];

pub(super) fn is_plan_tool(name: &str) -> bool {
    PLAN_WRITE_TOOLS.contains(&name)
}

struct ReadArgs {
    path: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    path: String,
    content: String,
}

/// Commit baseline for `write`: only an actually readable target allows an exact comparison before commit.
///
/// An unreadable target (permissions, racing replacement) has no comparable baseline: keep the existing
/// atomic-replace boundary and mark the diff as `Unavailable`, never fabricating empty content as a baseline.
enum WriteBaseline {
    Existing(Vec<u8>),
    Missing,
    Unavailable,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BashArgs {
    command: String,
    #[serde(default)]
    mode: BashMode,
    #[serde(default, deserialize_with = "deserialize_bash_timeout")]
    timeout_seconds: Option<u64>,
    sandbox_permissions: Option<BashPermissions>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BashPermissions {
    #[serde(default)]
    writable: Vec<std::path::PathBuf>,
    #[serde(default)]
    read: Vec<std::path::PathBuf>,
    #[serde(default)]
    network: bool,
}

fn deserialize_bash_timeout<'de, D>(deserializer: D) -> std::result::Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    u64::deserialize(deserializer).map(Some)
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum BashMode {
    #[default]
    Foreground,
    Background,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BashTaskArgs {
    task_id: String,
    action: BashTaskAction,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum BashTaskAction {
    Status,
    Stop,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EvalArgs {
    #[serde(default)]
    language: Option<EvalLanguage>,
    code: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default, deserialize_with = "deserialize_bash_timeout")]
    timeout_seconds: Option<u64>,
    #[serde(default)]
    reset: bool,
}
impl EvalArgs {
    /// Normalize `eval` arguments: ignore `null`, restore stringified numbers/booleans, still validate every other field strictly.
    fn parse(arguments: &str) -> Result<Self> {
        let input: Value = serde_json::from_str(arguments).context("invalid eval arguments")?;
        let Value::Object(input) = input else {
            anyhow::bail!("invalid eval arguments: expected a JSON object");
        };
        let mut map = serde_json::Map::new();
        for (key, value) in input {
            if value.is_null() {
                continue;
            }
            let value = match key.as_str() {
                "timeout_seconds" => coerce_json_number(value),
                "reset" => coerce_json_bool(value),
                _ => value,
            };
            map.insert(key, value);
        }
        serde_json::from_value(Value::Object(map)).context("invalid eval arguments")
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum EvalLanguage {
    #[serde(alias = "python", alias = "python3")]
    Py,
    #[serde(alias = "javascript")]
    Js,
}

const PLAN_WRITE_DESC: &str = concat!(
    "Save the complete Markdown plan using path and content. On the first save choose ",
    "<plan-drafts-dir>/<descriptive-kebab-case-name>.md inside the Plan drafts directory from the ",
    "system instructions (`~/.pp/plans/<hash_id>/drafts/`). For later saves, reuse the exact path ",
    "returned by write. Only this plan may be written in Plan mode. The display title derives from ",
    "the file name (use H2/H3 headings; omit H1). The runtime registers the plan, refuses name ",
    "collisions and external changes, and returns path. ",
    "Renaming is only possible through /plan-list.",
);
const PLAN_SUBMIT_DESC: &str = concat!(
    "Submit the current plan for user review and approval. The submitted draft stays in ",
    "`~/.pp/plans/<hash_id>/drafts/`; only the local review actions authorize execution, and ",
    "completed plans are archived to `done/`. After a successful submission no further tools run ",
    "in this batch; the user reviews the plan before any execution starts. Never ask the user to ",
    "approve in chat; only plan_submit requests review.",
);
// Reject stale handles from old tool results before they can be interpreted as local paths.
const LEGACY_PIPE_URI: &str = "pipe://";
const LEGACY_PIPE_ERROR: &str = "Temporary pipe output is no longer available.";

const COMMON_READ_DESC: &str = concat!(
    "Read local text/images, static URLs, and tool URIs (skill:// and artifact://<id>). ",
    "Pass only `path` (put inclusive ranges in `path`, never offset/limit): `file:20-60`, `:20` (from line 20), `:20+40` (40 lines), `:-30` (last 30), `:5-10,20-30`; append `:raw` for verbatim text without prefixes (`:20:raw` is one line; URL selectors go before `?`/`#`). ",
    "Use `next_path` to continue paginated reads. Skills return in full by default (`/<path>` for resources, `/.` for root listing). ",
    "PNG/JPEG/WebP/GIF (first frame) images are sent visually (<=20 MiB, <=32M px, no selectors). ",
    "Artifacts/URLs/skills/raw have no edit snapshot. ",
);
const AGENT_READ_DESC: &str = "Use `agent://<id>` (or `agent://<id>/<run_id>`) for subagent results (paginate with `next_path`), `history://[<id>]` for event logs, and `proc://<run_id>` for run status. ";
const HASHLINE_READ_SUFFIX: &str = "Editable local non-raw UTF-8 text starts with `[path#TAG]` and `N:text` lines; copy header into edit and re-read after every edit.";
const REPLACE_READ_SUFFIX: &str =
    "Local text preserves source newlines verbatim for edit `oldText`.";
const HASHLINE_EDIT_DESC: &str = concat!(
    r#"Atomically edit one UTF-8 file (no symlinks). Pass `input`: `[path#TAG]` from read/rg (optional `*** Begin Patch`/`*** End Patch`) with `PUT N.=M:` (replace), `PUT <N:` / `PUT >N:` (insert), or `CUT N.=M` (delete). "#,
    r#"Prefix every PUT body row with `+` (blank row `+`). Targets original snapshot; no overlaps/no-ops; only displayed lines editable. Example: {"input":"[demo.txt#A1B2]\nPUT 1.=1:\n+edited"}"#,
);
const REPLACE_EDIT_DESC: &str = concat!(
    r#"Atomically edit an existing UTF-8 file (no symlinks) using non-overlapping `oldText` -> `newText` replacements matched against last read. "#,
    r#"Each `oldText` must be unique (include surrounding context), or set `replaceAll: true` to replace every occurrence. "#,
    r#"Pass top-level `oldText` + `newText` for one edit (e.g. {"path":"demo.txt","oldText":"old","newText":"new"}), or `edits`: [{"oldText":"...","newText":"..."}] (real JSON array, not a string) for multiple edits."#,
);
const WRITE_DESC: &str = "Atomically create or overwrite a UTF-8 file (creating parent dirs; no symlinks). Prefer `edit` for partial changes.";
const AGENT_WRITE_SUFFIX: &str = " Also accepts `agent://<id>` (`content` = follow-up message) and `proc://<run_id>/kill` (cancels a running subagent).";
const BASH_TASK_DESC: &str = concat!(
    "Manage persistent background services started by `bash(mode=\"background\")` only (never finite builds/tests). ",
    "`status` inspects cumulative output and the `artifact://` URI; `stop` terminates and cleans up idempotently. Verify readiness with real requests before stopping.",
);

pub(super) fn sandbox_net_note(status: &pp_sandbox::SandboxStatus) -> &'static str {
    if status.network {
        "network access is enabled"
    } else if status.backend == "bubblewrap" {
        "network access is isolated (no outbound or host network access)"
    } else {
        "outbound network is blocked (loopback allowed)"
    }
}

fn sandbox_exec_note(status: &pp_sandbox::SandboxStatus) -> String {
    let read_note = match status.read_scope {
        pp_config::config::SandboxReadScope::Workspace => {
            "non-workspace $HOME reads require approval (use read/rg/glob or bash sandbox_permissions.read), "
        }
        pp_config::config::SandboxReadScope::Unrestricted => "",
    };
    match status.effective {
        pp_sandbox::EffectiveMode::Off => "No filesystem sandbox.".into(),
        pp_sandbox::EffectiveMode::WorkspaceWrite => format!(
            "Sandboxed (workspace-write; writes restricted to workspace/tmp, protected dirs .git/.agents/.pp read-only, {read_note}credential paths unreadable, {}).",
            sandbox_net_note(status)
        ),
        pp_sandbox::EffectiveMode::ReadOnly => format!(
            "Sandboxed (read-only; workspace is read-only, {read_note}credential paths unreadable, {}).",
            sandbox_net_note(status)
        ),
    }
}

fn tool_def(name: &str, description: impl Into<String>, parameters: Value) -> FunctionObject {
    FunctionObject {
        name: name.into(),
        description: Some(description.into()),
        parameters: Some(parameters),
        ..Default::default()
    }
}

fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn read_definition(
    edit_mode: EditMode,
    limits: ToolLimits,
    include_agent_uri: bool,
    sandbox_active: bool,
    eval_available: bool,
) -> FunctionObject {
    let suffix = match edit_mode {
        EditMode::Hashline => HASHLINE_READ_SUFFIX,
        EditMode::Replace => REPLACE_READ_SUFFIX,
    };
    let agent_desc = if include_agent_uri {
        AGENT_READ_DESC
    } else {
        ""
    };
    let sandbox_note = if sandbox_active {
        " Protected credential paths are unreadable by sandbox policy."
    } else {
        ""
    };
    let eval_note = if eval_available {
        " For inspecting 3+ files or filtering large files/logs/JSON/`artifact://`, prefer `eval` to process in memory and print compact results."
    } else {
        ""
    };
    let limits_note = format!(
        "Default page cap: {} bytes / {} lines. ",
        limits.read_max_bytes, limits.read_max_lines
    );
    tool_def(
        "read",
        format!("{COMMON_READ_DESC}{limits_note}{agent_desc}{suffix}{sandbox_note}{eval_note}"),
        object_schema(json!({"path": {"type": "string"}}), &["path"]),
    )
}

fn edit_definition(edit_mode: EditMode) -> FunctionObject {
    match edit_mode {
        EditMode::Hashline => tool_def(
            "edit",
            HASHLINE_EDIT_DESC,
            object_schema(json!({"input": {"type": "string"}}), &["input"]),
        ),
        EditMode::Replace => tool_def(
            "edit",
            REPLACE_EDIT_DESC,
            object_schema(
                json!({
                    "path": {"type": "string"},
                    "oldText": {"type": "string", "minLength": 1, "description": "Single edit target (omit `edits`)."},
                    "newText": {"type": "string", "description": "Single edit replacement (with top-level `oldText`)."},
                    "replaceAll": {"type": "boolean", "description": "Replace every occurrence of `oldText` (default false)."},
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "description": "Batch of non-overlapping edits (omit top-level `oldText`/`newText`).",
                        "items": {
                            "type": "object",
                            "properties": {
                                "oldText": {"type": "string", "minLength": 1},
                                "newText": {"type": "string"},
                                "replaceAll": {"type": "boolean", "description": "Replace every occurrence of this item's `oldText` (default false)."}
                            },
                            "required": ["oldText", "newText"],
                            "additionalProperties": false
                        }
                    }
                }),
                &["path"],
            ),
        ),
    }
}

fn write_definition(include_agent_uri: bool) -> FunctionObject {
    let desc = if include_agent_uri {
        format!("{WRITE_DESC}{AGENT_WRITE_SUFFIX}")
    } else {
        WRITE_DESC.into()
    };
    tool_def(
        "write",
        desc,
        object_schema(
            json!({"path": {"type": "string"}, "content": {"type": "string"}}),
            &["path", "content"],
        ),
    )
}

fn bash_definition(
    limits: ToolLimits,
    sandbox: &pp_sandbox::SandboxStatus,
    include_sandbox_permissions: bool,
    eval_available: bool,
) -> FunctionObject {
    let default_timeout = limits.bash_timeout_seconds;
    let max_timeout = limits.bash_max_timeout_seconds;
    let sandbox_note = sandbox_exec_note(sandbox);
    let eval_note = if eval_available {
        " For Python/JS scripts, JSON/CSV/log/data processing, or batching multi-tool lookups, use `eval` instead of `bash`."
    } else {
        ""
    };
    let description = format!(
        concat!(
            "Run an embedded Bash-compatible shell in cwd (no rc/profiles/job control or independent PID: `$$` fails, `$!` works for simple external jobs, `exec` ends the logical shell, `ulimit` constrains external children only). ",
            "Finite commands (tests, builds, checks) MUST use foreground mode (default timeout {default_timeout}s; allowed 1-{max_timeout}s; 0 invalid). ",
            "Use `mode: \"background\"` ONLY for persistent services (returns `task_id`, managed via `bash_task`). ",
            "{sandbox_note} ",
            "Merged stdout/stderr returns bounded preview + `artifact://<id>` overflow. Non-zero pipeline stages are reported separately. Run tests/builds bare without piping to head/tail/grep.{eval_note}"
        ),
        default_timeout = default_timeout,
        max_timeout = max_timeout,
        sandbox_note = sandbox_note,
        eval_note = eval_note,
    );
    let timeout_desc = format!(
        "Foreground timeout in seconds (1-{max_timeout}, default {default_timeout}; ignored in background)."
    );
    let mut properties = json!({
        "command": {"type": "string"},
        "mode": {"type": "string", "enum": ["foreground", "background"]},
        "timeout_seconds": {
            "type": "integer",
            "minimum": 1,
            "maximum": max_timeout,
            "description": timeout_desc
        }
    });
    if include_sandbox_permissions {
        properties["sandbox_permissions"] = json!({
            "type": "object",
            "additionalProperties": false,
            "description": "Request permission before starting this command when it requires additional writable directories, out-of-workspace/session read paths, or outbound network. Normal commands omit this field. A sandbox failure does not retry the command.",
            "properties": {
                "writable": {"type": "array", "items": {"type": "string", "description": "An existing absolute directory path"}},
                "read": {"type": "array", "items": {"type": "string", "description": "An existing absolute file or directory path outside the workspace (or in protected sessions) to request read-only access"}},
                "network": {"type": "boolean", "description": "Allow outbound network for the command and its subprocesses"}
            }
        });
    }
    tool_def("bash", description, object_schema(properties, &["command"]))
}

fn bash_task_definition() -> FunctionObject {
    tool_def(
        "bash_task",
        BASH_TASK_DESC,
        object_schema(
            json!({
                "task_id": {"type": "string", "minLength": 1},
                "action": {"type": "string", "enum": ["status", "stop"]}
            }),
            &["task_id", "action"],
        ),
    )
}

fn eval_definition(
    limits: ToolLimits,
    sandbox: &pp_sandbox::SandboxStatus,
    py_available: bool,
    js_runtime: Option<pp_eval::JsRuntimeKind>,
) -> FunctionObject {
    let default_timeout = limits.eval_timeout_seconds;
    let max_timeout = limits.eval_max_timeout_seconds;
    let sandbox_note = sandbox_exec_note(sandbox);
    let mut languages = Vec::with_capacity(2);
    let mut kernel_parts = Vec::with_capacity(2);
    let mut feature_parts = Vec::with_capacity(2);
    if py_available {
        languages.push("py");
        kernel_parts.push("Python 3.9+ (`py`)".to_owned());
        feature_parts.push(
            "`py`: magics (`%load`/`%pip`/`%cd`/`%pwd`/`%ls`/`%env`/`%time`/`%who`), `!cmd`, `%%bash`, matplotlib/PIL images",
        );
    }
    if let Some(js_kind) = js_runtime {
        languages.push("js");
        kernel_parts.push(format!("JavaScript (`js`, {})", js_kind.display_name()));
        feature_parts.push(match js_kind {
            pp_eval::JsRuntimeKind::Bun => {
                "`js`: ES2024+ with `Bun`, `node:*`, `require`, dynamic `import()`, `{type:\"image\", mimeType, data}`"
            }
            pp_eval::JsRuntimeKind::Node => {
                "`js`: ES2024+ with `node:*`, `require`, dynamic `import()`, `{type:\"image\", mimeType, data}`"
            }
        });
    }
    let kernels = kernel_parts.join(" and ");
    let features = feature_parts.join("; ");
    let description = format!(
        concat!(
            "Persistent stateful {kernels} REPL with host-tool bridge (state persists per language until `reset: true` or `/new`). ",
            "PREFER `eval` to batch multi-file reads/searches/tool calls, parse/filter/aggregate large files, logs, JSON/YAML/CSV/SQLite, or `artifact://` outputs in memory, and print ONLY compact results (replaces `python -c`/`node -e`/`bun -e`/`jq`/`awk` and avoids multi-turn raw dumps). ",
            "Supports top-level `await`, trailing expression echo, direct local file I/O (within sandbox), {features} (max 4 images/cell). ",
            "Bridge helpers (pause compute timeout, follow normal permissions, cannot call `eval`/`yield`/`plan_*`): ",
            "`read(path)` -> str (supports `artifact://`, `agent://`, `skill://`, URLs), `rg(pattern, path?)` -> object (`content`, `details`), `glob(pattern, path?)` -> object (`content`), `write(path, content)`, `sh(cmd)` -> str, `tool.<name>(...)` -> object (any allowed tool e.g. `edit`/`lsp`/`mcp_call`), `env(k?, v?)`. ",
            "Prefer `write()`/`tool.edit()` over raw file writes for project text files. ",
            "{sandbox_note} Default timeout {default_timeout}s (1-{max_timeout}s)."
        ),
        kernels = kernels,
        features = features,
        default_timeout = default_timeout,
        max_timeout = max_timeout,
        sandbox_note = sandbox_note,
    );
    let timeout_desc =
        format!("Active compute timeout in seconds (1-{max_timeout}, default {default_timeout}).");
    tool_def(
        "eval",
        description,
        object_schema(
            json!({
                "language": {
                    "type": "string",
                    "enum": languages,
                    "description": "Kernel language (each language keeps independent persistent state)."
                },
                "code": {
                    "type": "string",
                    "description": "Code to execute in the persistent kernel; filter/aggregate in memory and print only compact results."
                },
                "title": {"type": "string", "description": "Optional short label for this cell."},
                "timeout_seconds": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": max_timeout,
                    "description": timeout_desc
                },
                "reset": {"type": "boolean", "description": "Reset the kernel state for the selected language before running this cell."}
            }),
            &["language", "code"],
        ),
    )
}

pub(super) struct ExecuteCall<'a, 'f, 'k> {
    pub(super) name: &'a str,
    pub(super) arguments: &'a str,
    pub(super) call_id: &'a str,
    pub(super) policy: ToolPolicy<'a>,
    pub(super) cancellation: &'a CancellationToken,
    pub(super) emit: &'a mut dyn FnMut(AgentEvent),
    pub(super) web: &'a mut web_search::WebHandler<'f>,
    pub(super) wait_keepalive: Option<&'a mut wait::KeepaliveHandler<'k>>,
    pub(super) nested_hook_context: Vec<String>,
    pub(super) nested_hook_halt: Option<HookHalt>,
}

impl Tools {
    /// Definitions contributed by the subagent binding for `mode`; the single source shared by
    /// `all_definitions` and the agent's instruction refresh key.
    pub fn subagent_definitions(&self, mode: WorkMode) -> Vec<FunctionObject> {
        self.subagent
            .as_ref()
            .map(|binding| binding.definitions(mode))
            .unwrap_or_default()
    }

    /// Current identity of the definition inputs for `mode`; equal keys mean `all_definitions(mode)`
    /// would return the same tool table without having to build it.
    pub fn definitions_revision(&self, mode: WorkMode) -> DefinitionsRevision {
        let (permission, sandbox_mode) = self.permission.snapshot_with_sandbox();
        DefinitionsRevision {
            local: self.definitions_revision,
            mcp: self.mcp.tools_revision(),
            mode,
            permission,
            sandbox_mode,
            sandbox: self.sandbox.view(sandbox_mode).status(),
        }
    }

    /// Explicit invalidation for callers that cannot go through a setter; prefer the setters.
    pub fn invalidate_definitions(&mut self) {
        self.touch_definitions();
    }

    /// Records a change of a definition input; every setter that can change `all_definitions` calls it.
    fn touch_definitions(&mut self) {
        self.definitions_revision += 1;
    }

    pub fn all_definitions(&self, mode: WorkMode) -> Vec<FunctionObject> {
        let mut definitions = self.mode_definitions(mode);
        self.append_mcp_definitions(&mut definitions, self.mcp_access());
        if self.subagent.is_some() {
            definitions.extend(self.subagent_definitions(mode));
            if mode == WorkMode::Plan {
                definitions.push(wait::definition(WorkMode::Plan));
            }
        }
        if self.yield_schema.is_some() {
            definitions.push(yield_definition());
        }
        if let Some(allowed) = &self.allowed_tools {
            definitions.retain(|d| allowed.allows(&d.name) || d.name == "yield");
        }
        definitions
    }

    fn append_mcp_definitions(
        &self,
        definitions: &mut Vec<FunctionObject>,
        access: pp_mcp::Access,
    ) {
        if self.uses_mcp_proxy(access) {
            let servers = self.mcp.available_servers(access, |name| {
                self.allowed_tools
                    .as_ref()
                    .is_none_or(|allowed| allowed.allows(name))
            });
            definitions.push(mcp_proxy::search_definition(&servers));
            definitions.push(mcp_proxy::call_definition());
        } else {
            definitions.extend(self.mcp.definitions(access));
        }
    }

    fn mode_definitions(&self, mode: WorkMode) -> Vec<FunctionObject> {
        let include_agent_uri = self
            .allowed_tools
            .as_ref()
            .is_none_or(crate::AllowedTools::enables_subagents);
        let (permissions, sandbox_mode) = self.permission.snapshot_with_sandbox();
        let sandbox_status = self.sandbox.view(sandbox_mode).status();
        let sandbox_active = sandbox_status.effective != pp_sandbox::EffectiveMode::Off;
        let include_sandbox_permissions =
            sandbox_active && permissions != pp_config::config::PermissionMode::FullAccess;
        let eval_in_mode = self.eval_available()
            && mode == WorkMode::Execute
            && self
                .allowed_tools
                .as_ref()
                .is_none_or(|allowed| allowed.allows("eval"));
        let mut base = Self::definitions_for_context(
            self.edit_mode,
            self.limits,
            include_agent_uri,
            &sandbox_status,
            include_sandbox_permissions,
            eval_in_mode,
        );
        if eval_in_mode {
            let insert_at = base
                .iter()
                .position(|definition| definition.name == "bash")
                .unwrap_or(base.len());
            base.insert(
                insert_at,
                eval_definition(
                    self.limits,
                    &sandbox_status,
                    self.eval_py_available,
                    self.eval_js_available,
                ),
            );
        }
        let mut definitions = match mode {
            WorkMode::Execute => base,
            // Plan and Review share the read-only search tools.
            WorkMode::Plan => base
                .into_iter()
                .filter(|definition| {
                    PLAN_BASE_TOOLS.contains(&definition.name.as_str())
                        || definition.name == "write"
                })
                .collect(),
        };
        if self.ask_handler.is_some() {
            definitions.push(pp_core::interaction::definition());
        }
        if self.ast_enabled {
            definitions.push(ast::search_definition());
            definitions.push(ast::edit_definition(mode));
        }
        if self.find_settings.enabled {
            definitions.push(find::definition());
        }
        if self.exploration_enabled() {
            definitions.extend(exploration::definitions());
        }
        definitions.push(glob::definition(sandbox_active));
        definitions.push(rg::definition(self.edit_mode, sandbox_active));
        if self.web_search.enabled {
            definitions.push(web_search::definition(&sandbox_status));
        }
        let lsp_readonly = match mode {
            WorkMode::Execute => self.lsp_readonly,
            WorkMode::Plan => true,
        };
        if mode == WorkMode::Plan {
            if let Some(write) = definitions.iter_mut().find(|tool| tool.name == "write") {
                write.description = Some(PLAN_WRITE_DESC.into());
            }
            definitions.extend(Self::plan_definitions());
        }
        if let Some(definition) = self.lsp_definition(lsp_readonly) {
            definitions.push(definition);
        }
        definitions
    }

    /// Read-only definitions for the independent plan reviewer: a subset of
    /// the Plan list without ask or the plan-writing tools.
    pub fn review_definitions(&self) -> Vec<FunctionObject> {
        let mut definitions: Vec<FunctionObject> = self
            .mode_definitions(WorkMode::Plan)
            .into_iter()
            .filter(|definition| {
                let name = definition.name.as_str();
                PLAN_BASE_TOOLS.contains(&name)
                    || PLAN_SEARCH_TOOLS.contains(&name)
                    || name == "lsp"
            })
            .collect();
        self.append_mcp_definitions(&mut definitions, pp_mcp::Access::ReadOnly);
        if let Some(allowed) = &self.allowed_tools {
            definitions.retain(|d| allowed.allows(&d.name));
        }
        definitions
    }

    fn plan_definitions() -> Vec<FunctionObject> {
        vec![tool_def(
            "plan_submit",
            PLAN_SUBMIT_DESC,
            object_schema(json!({}), &[]),
        )]
    }

    pub fn definitions(edit_mode: EditMode, limits: ToolLimits) -> Vec<FunctionObject> {
        let sandbox = pp_sandbox::Sandbox::disabled().status();
        Self::definitions_for_context(edit_mode, limits, true, &sandbox, false, false)
    }

    fn definitions_for_context(
        edit_mode: EditMode,
        limits: ToolLimits,
        include_agent_uri: bool,
        sandbox: &pp_sandbox::SandboxStatus,
        include_sandbox_permissions: bool,
        eval_available: bool,
    ) -> Vec<FunctionObject> {
        let sandbox_active = sandbox.effective != pp_sandbox::EffectiveMode::Off;
        vec![
            read_definition(
                edit_mode,
                limits,
                include_agent_uri,
                sandbox_active,
                eval_available,
            ),
            edit_definition(edit_mode),
            write_definition(include_agent_uri),
            bash_definition(limits, sandbox, include_sandbox_permissions, eval_available),
            bash_task_definition(),
            todo::definition(),
            wait::definition(WorkMode::Execute),
        ]
    }

    pub fn execute(
        &self,
        name: &str,
        arguments: &str,
        call_id: &str,
        policy: ToolPolicy<'_>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> ToolExecution {
        self.execute_with_fetch(
            name,
            arguments,
            call_id,
            policy,
            None,
            cancellation,
            emit,
            &mut |_, _| anyhow::bail!("HTTP fetch handler unavailable"),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn execute_with_fetch(
        &self,
        name: &str,
        arguments: &str,
        call_id: &str,
        policy: ToolPolicy<'_>,
        hook: Option<&dyn ToolHookCall>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
        fetch: &mut read::Fetch<'_>,
    ) -> ToolExecution {
        self.execute_with_web(
            name,
            arguments,
            call_id,
            policy,
            hook,
            cancellation,
            emit,
            &mut |action, token| match action {
                web_search::WebAction::Read(url) => {
                    fetch(url, token).map(web_search::WebOutcome::Read)
                }
                web_search::WebAction::Search { .. } => {
                    anyhow::bail!("web search handler unavailable")
                }
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn execute_with_web(
        &self,
        name: &str,
        arguments: &str,
        call_id: &str,
        policy: ToolPolicy<'_>,
        hook: Option<&dyn ToolHookCall>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
        web: &mut web_search::WebHandler<'_>,
    ) -> ToolExecution {
        self.execute_with_web_and_keepalive(
            name,
            arguments,
            call_id,
            policy,
            hook,
            cancellation,
            emit,
            web,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn execute_with_web_and_keepalive<'f, 'k>(
        &self,
        name: &str,
        arguments: &str,
        call_id: &str,
        policy: ToolPolicy<'_>,
        hook: Option<&dyn ToolHookCall>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
        web: &mut web_search::WebHandler<'f>,
        wait_keepalive: Option<&mut wait::KeepaliveHandler<'k>>,
    ) -> ToolExecution {
        let mut call = ExecuteCall {
            name,
            arguments,
            call_id,
            policy,
            cancellation,
            emit,
            web,
            wait_keepalive,
            nested_hook_context: Vec::new(),
            nested_hook_halt: None,
        };
        let started = Instant::now();
        let pid = std::process::id();
        let tool = tool_metric_name(call.name);
        tracing::info!(event = "tool_started", pid, tool);
        (call.emit)(AgentEvent::ToolStarted {
            id: call.call_id.to_owned(),
            name: call.name.to_owned(),
            arguments: call.arguments.to_owned(),
        });
        // The cancellation check runs after ToolStarted and before any argument
        // parsing, file access or process creation.
        let mut images = Vec::new();
        let (mut value, stop_error, plan_change, todo_change) =
            self.run_checked(&mut call, hook, &mut images);
        let (mut hook_context, mut hook_halt, serialized) = finalize_tool_execution(
            &mut call,
            hook,
            lifecycle::FinalizeMeta {
                pid,
                tool,
                started,
                has_stop_error: stop_error.is_some(),
                artifacts: &self.artifacts,
                output_settings: self.limits.output,
            },
            &mut value,
        );
        if !call.nested_hook_context.is_empty() {
            hook_context.extend(call.nested_hook_context);
        }
        if hook_halt.is_none() {
            hook_halt = call.nested_hook_halt;
        }
        ToolExecution {
            output: serialized,
            images,
            stop_error,
            plan_change,
            todo_change,
            hook_context,
            hook_halt,
        }
    }

    fn run_checked(
        &self,
        call: &mut ExecuteCall<'_, '_, '_>,
        hook: Option<&dyn ToolHookCall>,
        images: &mut Vec<read::ToolImage>,
    ) -> (
        Value,
        Option<anyhow::Error>,
        Option<PlanChange>,
        Option<todo::TodoChange>,
    ) {
        // A hook deny takes effect before the approval gate and argument parsing; even YOLO cannot bypass it.
        let denied_by_hook = hook.and_then(|hook| hook.deny_reason());
        let hook_ask = hook.and_then(|hook| hook.ask_reason());
        if call.cancellation.is_cancelled() {
            return (
                json!({"ok":false,"cancelled":true,"error":"Not executed: task cancelled."}),
                None,
                None,
                None,
            );
        }
        if let Some(reason) = denied_by_hook {
            return (
                json!({"ok":false,"error": format!("Not executed: {reason}")}),
                None,
                None,
                None,
            );
        }
        match self.execute_inner(call, hook, hook_ask, images) {
            Ok((result, change, todo)) => {
                if call.name == "task" {
                    self.reserve_task_results(&result);
                }
                (result, None, change, todo)
            }
            Err(error) => {
                let cleanup_failure = error.chain().any(|cause| cause.is::<CleanupError>());
                let cancelled = error.chain().any(|cause| cause.is::<Cancelled>());
                let message = format!("{error:#}");
                if cleanup_failure {
                    // A tool that could not be stopped is a real failure;
                    // keep the typed error so the agent can report it.
                    (json!({"ok":false,"error":message}), Some(error), None, None)
                } else if cancelled {
                    (
                        json!({"ok":false,"cancelled":true,"error":"Tool cancelled; side effects may have occurred."}),
                        None,
                        None,
                        None,
                    )
                } else {
                    (json!({"ok":false,"error":message}), None, None, None)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

/// Traversal pruning: regular entries pass directly under a traversal root disjoint from every
/// denied root, otherwise they take the lexical fast path; symlinks and entries without a file
/// type use the resolved result so a link into a denied root is not wrongly allowed by a lexical
/// prefix (`follow_links(false)` already guarantees directory links are not crossed).
fn sandbox_denied_entry(
    policy: Option<&pp_sandbox::Policy>,
    can_contain_denied: bool,
    entry: &ignore::DirEntry,
) -> bool {
    let Some(policy) = policy else {
        return false;
    };
    match entry.file_type() {
        Some(kind) if !kind.is_symlink() => {
            can_contain_denied && policy.is_read_denied(entry.path())
        }
        _ => policy.is_read_denied_resolved(entry.path()),
    }
}

fn lexically_clean_abs(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Restore string booleans (`"true"`/`"false"`) to JSON booleans; other values pass through unchanged.
fn coerce_json_bool(value: Value) -> Value {
    match &value {
        Value::String(text) if text.trim().eq_ignore_ascii_case("true") => Value::Bool(true),
        Value::String(text) if text.trim().eq_ignore_ascii_case("false") => Value::Bool(false),
        _ => value,
    }
}

/// Restore numeric strings (`"40"`) to JSON numbers; other values pass through for the later type check to reject.
fn coerce_json_number(value: Value) -> Value {
    match &value {
        Value::String(text) => serde_json::from_str::<serde_json::Number>(text.trim())
            .map(Value::Number)
            .unwrap_or(value),
        _ => value,
    }
}
