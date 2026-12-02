use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

/// MCP tool proxy mode:
/// - `auto` (default): switch to the fixed two-tool proxy `mcp_search` + `mcp_call` once the available MCP tools exceed `proxyThreshold` (default 12), so a large MCP schema neither bloats the context nor breaks the cache;
/// - `always`: always use the fixed two-tool proxy whenever available MCP tools exist;
/// - `never`: always expose every `mcp__*` tool schema directly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpProxyMode {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpSettings {
    pub proxy: McpProxyMode,
    pub proxy_threshold: usize,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            proxy: McpProxyMode::Auto,
            proxy_threshold: 12,
        }
    }
}

impl McpSettings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.proxy_threshold > 0,
            "mcp.proxyThreshold must be positive"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OutputSettings {
    pub artifact_spill_threshold: usize,
    pub artifact_head_bytes: usize,
    pub output_max_columns: usize,
    pub artifact_max_bytes: usize,
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self {
            artifact_spill_threshold: 50 * 1024,
            artifact_head_bytes: 20 * 1024,
            output_max_columns: 768,
            artifact_max_bytes: 16 * 1024 * 1024,
        }
    }
}

impl OutputSettings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.artifact_spill_threshold > 0,
            "artifactSpillThreshold must be positive"
        );
        Ok(())
    }
}

/// Selects both the tool permission policy and the sandbox boundary (in-process state, no longer persisted to the configuration file).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PermissionMode {
    #[serde(rename = "plan")]
    Plan,
    #[default]
    #[serde(rename = "manual")]
    Manual,
    #[serde(rename = "acceptEdits")]
    AcceptEdits,
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "fullAccess")]
    FullAccess,
}

impl PermissionMode {
    pub const ALL: [Self; 5] = [
        Self::Manual,
        Self::AcceptEdits,
        Self::Auto,
        Self::FullAccess,
        Self::Plan,
    ];
    pub const OPTIONS: &str = "plan, manual, acceptEdits, auto, fullAccess";

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Manual => "manual",
            Self::AcceptEdits => "acceptEdits",
            Self::Auto => "auto",
            Self::FullAccess => "fullAccess",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Plan => "Plan",
            Self::Manual => "Manual",
            Self::AcceptEdits => "Accept Edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full Access",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Plan => "Plan",
            Self::Manual => "Manual",
            Self::AcceptEdits => "Edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Plan => {
                "Read workspace files and write plans only under ~/.pp/plans; enters Plan mode"
            }
            Self::Manual => {
                "Read workspace files freely; prompt for permission on file writes and shell execution"
            }
            Self::AcceptEdits => {
                "Read and write workspace files and run sandboxed commands; prompt for protected or external targets"
            }
            Self::Auto => {
                "Read and write workspace files; review out-of-workspace actions via the review model and prompt if denied"
            }
            Self::FullAccess => {
                "Unrestricted access enforced only by operating system user permissions"
            }
        }
    }

    /// Cycle through permission modes according to Shift+Tab rules:
    /// `manual -> acceptEdits -> auto (-> fullAccess when unlocked) -> plan -> manual`.
    /// When `include_plan` is false (e.g. while a task is running), `plan` is skipped.
    pub const fn next_in_cycle(self, allow_full_access: bool, include_plan: bool) -> Self {
        match self {
            Self::Manual => Self::AcceptEdits,
            Self::AcceptEdits => Self::Auto,
            Self::Auto => {
                if allow_full_access {
                    Self::FullAccess
                } else if include_plan {
                    Self::Plan
                } else {
                    Self::Manual
                }
            }
            Self::FullAccess => {
                if include_plan {
                    Self::Plan
                } else {
                    Self::Manual
                }
            }
            Self::Plan => Self::Manual,
        }
    }

    pub const fn next(self) -> Self {
        self.next_in_cycle(true, true)
    }
}

impl std::str::FromStr for PermissionMode {
    type Err = anyhow::Error;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let normalized = raw.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "plan" => Ok(Self::Plan),
            "manual" => Ok(Self::Manual),
            "acceptedits" => Ok(Self::AcceptEdits),
            "auto" => Ok(Self::Auto),
            "fullaccess" => Ok(Self::FullAccess),
            _ => Err(anyhow::anyhow!("expected one of {}", Self::OPTIONS)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionPolicy {
    Allow,
    Prompt,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskSettings {
    pub max_concurrency: usize,
    pub max_recursion_depth: usize,
    pub idle_ttl_ms: u64,
    pub request_budget: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_budget_usd: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub disabled_agents: Vec<String>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub agent_models: std::collections::BTreeMap<String, String>,
}
impl Default for TaskSettings {
    fn default() -> Self {
        Self {
            max_concurrency: 4,
            max_recursion_depth: 2,
            idle_ttl_ms: 420_000,
            request_budget: 200,
            token_budget: None,
            cost_budget_usd: None,
            disabled_agents: vec![],
            agent_models: std::collections::BTreeMap::new(),
        }
    }
}

/// The `lsp:` section of `settings.yml`; field names keep oh-my-pi's camelCase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LspSettings {
    /// Master switch: when false there is no discovery, no warm-up, no automatic hooks, no late diagnostics and no exposed tools.
    pub enabled: bool,
    /// When true the server starts on the first real action; when false the TUI session warms it up in the background.
    pub lazy: bool,
    pub diagnostics_on_write: bool,
    pub diagnostics_on_edit: bool,
    pub diagnostics_deduplicate: bool,
    /// Wait budget for a single RPC in seconds, 5..=300.
    pub request_timeout: u64,
}

impl Default for LspSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            lazy: true,
            diagnostics_on_write: true,
            diagnostics_on_edit: false,
            diagnostics_deduplicate: true,
            request_timeout: 10,
        }
    }
}

impl LspSettings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (5..=300).contains(&self.request_timeout),
            "lsp.requestTimeout must be between 5 and 300"
        );
        Ok(())
    }

    pub fn request_budget(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.request_timeout)
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EditMode {
    #[default]
    Replace,
    Hashline,
}

impl EditMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::Hashline => "hashline",
        }
    }
}

/// The `cost` section of `settings.yml` defines the display currency and the exchange amount for 1 USD.
/// Icons are derived from `currency`; the configuration no longer accepts hand-written icons.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CostDisplay {
    pub currency: String,
    pub exchange_rate: f64,
}

impl CostDisplay {
    /// Supported display currencies and their Nerd Font / Unicode / ASCII icons:
    /// United States `f01c1` (`$` / `$`), Europe `f01ad` (`€` / `E`), Japan `f07bc` (`¥` / `Y`), Korea `f07bd` (`₩` / `W`), China `f07ba` (`¥` / `Y`), Brazil `f0b85` (`$` / `$`).
    const CURRENCY_ICONS: [(&'static str, char, char, char); 6] = [
        ("USD", '\u{f01c1}', '$', '$'),
        ("EUR", '\u{f01ad}', '€', 'E'),
        ("JPY", '\u{f07bc}', '¥', 'Y'),
        ("KRW", '\u{f07bd}', '₩', 'W'),
        ("CNY", '\u{f07ba}', '¥', 'Y'),
        ("BRL", '\u{f0b85}', '$', '$'),
    ];

    /// Nerd Font icon for the currency; unsupported currencies return `None` (configuration validation already rejects that value).
    pub fn icon(&self) -> Option<char> {
        self.icon_for(super::IconMode::Nerd)
    }

    /// Standard single-width Unicode icon for the currency; unsupported currencies return `None`.
    pub fn unicode_icon(&self) -> Option<char> {
        self.icon_for(super::IconMode::Unicode)
    }

    /// Plain ASCII icon for the currency; unsupported currencies return `None`.
    pub fn ascii_icon(&self) -> Option<char> {
        self.icon_for(super::IconMode::Ascii)
    }

    /// Currency icon for the requested icon mode; unsupported currencies return `None`.
    pub fn icon_for(&self, icons: super::IconMode) -> Option<char> {
        Self::CURRENCY_ICONS
            .iter()
            .find_map(|(code, nerd, unicode, ascii)| {
                (*code == self.currency).then_some(match icons {
                    super::IconMode::Nerd => *nerd,
                    super::IconMode::Unicode => *unicode,
                    super::IconMode::Ascii => *ascii,
                })
            })
    }

    pub fn currency_codes() -> impl Iterator<Item = &'static str> {
        Self::CURRENCY_ICONS.iter().map(|(code, _, _, _)| *code)
    }
}

impl Default for CostDisplay {
    fn default() -> Self {
        Self {
            currency: "USD".into(),
            exchange_rate: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadDisplaySettings {
    #[serde(default, rename = "toolResultPreview")]
    pub(crate) tool_result_preview: bool,
}

pub fn default_eval_enabled() -> bool {
    true
}

pub fn default_eval_timeout_seconds() -> u64 {
    30
}

pub fn default_eval_max_timeout_seconds() -> u64 {
    600
}

/// The `eval:` section of `settings.yml`, controlling the availability and timeout window of the persistent Python / JavaScript kernels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EvalSettings {
    #[serde(default = "default_eval_enabled")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interpreter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub js_runtime: Option<String>,
    #[serde(default = "default_eval_timeout_seconds")]
    pub timeout_seconds: u64,
    #[serde(default = "default_eval_max_timeout_seconds")]
    pub max_timeout_seconds: u64,
}

impl Default for EvalSettings {
    fn default() -> Self {
        Self {
            enabled: default_eval_enabled(),
            interpreter: None,
            js_runtime: None,
            timeout_seconds: default_eval_timeout_seconds(),
            max_timeout_seconds: default_eval_max_timeout_seconds(),
        }
    }
}

impl EvalSettings {
    pub fn validate(&self) -> Result<()> {
        if let Some(interpreter) = &self.interpreter {
            ensure!(
                !interpreter.trim().is_empty(),
                "eval.interpreter must not be blank"
            );
        }
        if let Some(js_runtime) = &self.js_runtime {
            ensure!(
                !js_runtime.trim().is_empty(),
                "eval.js_runtime must not be blank"
            );
        }
        ensure!(
            self.timeout_seconds > 0,
            "eval.timeout_seconds must be greater than zero"
        );
        ensure!(
            self.max_timeout_seconds > 0,
            "eval.max_timeout_seconds must be greater than zero"
        );
        ensure!(
            self.timeout_seconds <= self.max_timeout_seconds,
            "eval.timeout_seconds must not exceed eval.max_timeout_seconds"
        );
        ensure!(
            std::time::Instant::now()
                .checked_add(std::time::Duration::from_secs(self.max_timeout_seconds))
                .is_some(),
            "eval.max_timeout_seconds is too large"
        );
        Ok(())
    }
}

pub fn default_cache_keepalive_enabled() -> bool {
    true
}

pub fn default_cache_keepalive_interval_seconds() -> u64 {
    240
}

pub fn default_cache_keepalive_min_tokens() -> u64 {
    4096
}

pub fn default_cache_keepalive_max_pings() -> u32 {
    6
}

/// The `cache_keepalive:` section of `settings.yml`, controlling prompt prefix cache
/// keep-alive pings while the `wait` tool blocks on subagents or background Bash tasks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheKeepaliveSettings {
    #[serde(default = "default_cache_keepalive_enabled")]
    pub enabled: bool,
    #[serde(default = "default_cache_keepalive_interval_seconds")]
    pub interval_seconds: u64,
    #[serde(default = "default_cache_keepalive_min_tokens")]
    pub min_tokens: u64,
    #[serde(default = "default_cache_keepalive_max_pings")]
    pub max_pings: u32,
}

impl Default for CacheKeepaliveSettings {
    fn default() -> Self {
        Self {
            enabled: default_cache_keepalive_enabled(),
            interval_seconds: default_cache_keepalive_interval_seconds(),
            min_tokens: default_cache_keepalive_min_tokens(),
            max_pings: default_cache_keepalive_max_pings(),
        }
    }
}

impl CacheKeepaliveSettings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=3600).contains(&self.interval_seconds),
            "cache_keepalive.interval_seconds must be between 1 and 3600"
        );
        ensure!(
            self.min_tokens > 0,
            "cache_keepalive.min_tokens must be greater than zero"
        );
        ensure!(
            (1..=60).contains(&self.max_pings),
            "cache_keepalive.max_pings must be between 1 and 60"
        );
        Ok(())
    }
}
