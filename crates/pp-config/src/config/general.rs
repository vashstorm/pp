use std::path::Path;

use anyhow::{Context, Result};
use serde_yaml::Value;

use super::{
    EditMode, SandboxMode, Settings, StatsStyle, WebSearchProvider,
    update_settings_fields_returning,
};

/// Runtime parameter patch editable from the `General` page of the `/setting` panel.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingPatch {
    Edit(EditMode),
    SandboxMode(SandboxMode),
    ReadMaxLines(usize),
    ReadMaxBytes(usize),
    BashTimeoutSeconds(u64),
    RgContextBefore(usize),
    RgContextAfter(usize),
    AutoCompact(bool),
    AutoCompactThresholdPercent(u8),
    RequestTimeoutSeconds(u64),
    RateLimitRetryBudgetSeconds(u64),
    CacheKeepaliveEnabled(bool),
    CacheKeepaliveIntervalSeconds(u64),
    CacheKeepaliveMinTokens(u64),
    CacheKeepaliveMaxPings(u32),
    LspEnabled(bool),
    LspLazy(bool),
    LspDiagnosticsOnWrite(bool),
    LspDiagnosticsOnEdit(bool),
    LspDiagnosticsDeduplicate(bool),
    LspRequestTimeout(u64),
    WebSearchEnabled(bool),
    WebSearchProvider(WebSearchProvider),
    WebSearchKeyless(bool),
    WebSearchTimeoutSeconds(u64),
    TaskMaxConcurrency(usize),
    TaskMaxRecursionDepth(usize),
    TaskIdleTtlMs(u64),
    TaskRequestBudget(usize),
    TuiMaxFps(u16),
    TuiEditor(Option<String>),
    CostCurrency(String),
    CostExchangeRate(f64),
    StatsStyle(StatsStyle),
    Debug(bool),
    LogRetentionDays(u32),
}

impl SettingPatch {
    fn apply(self, mut settings: Settings) -> Result<(&'static str, Value)> {
        macro_rules! section_patch {
            ($sec:ident, $key:literal, $field:ident, $value:expr) => {{
                settings.$sec.$field = $value;
                serialize_section($key, &settings.$sec)?
            }};
        }
        let pair = match self {
            Self::Edit(value) => (
                "edit",
                serde_yaml::to_value(value).context("Failed to serialize edit")?,
            ),
            Self::SandboxMode(value) => {
                settings.tools.sandbox.mode = value;
                serialize_section("tools", &settings.tools)?
            }
            Self::ReadMaxLines(value) => ("read_max_lines", Value::Number(value.into())),
            Self::ReadMaxBytes(value) => ("read_max_bytes", Value::Number(value.into())),
            Self::BashTimeoutSeconds(value) => {
                ("bash_timeout_seconds", Value::Number(value.into()))
            }
            Self::RgContextBefore(value) => section_patch!(rg, "rg", context_before, value),
            Self::RgContextAfter(value) => section_patch!(rg, "rg", context_after, value),
            Self::AutoCompact(value) => ("auto_compact", Value::Bool(value)),
            Self::AutoCompactThresholdPercent(value) => (
                "auto_compact_threshold_percent",
                Value::Number(value.into()),
            ),
            Self::RequestTimeoutSeconds(value) => {
                ("request_timeout_seconds", Value::Number(value.into()))
            }
            Self::RateLimitRetryBudgetSeconds(value) => (
                "rate_limit_retry_budget_seconds",
                Value::Number(value.into()),
            ),
            Self::CacheKeepaliveEnabled(value) => {
                section_patch!(cache_keepalive, "cache_keepalive", enabled, value)
            }
            Self::CacheKeepaliveIntervalSeconds(value) => {
                section_patch!(cache_keepalive, "cache_keepalive", interval_seconds, value)
            }
            Self::CacheKeepaliveMinTokens(value) => {
                section_patch!(cache_keepalive, "cache_keepalive", min_tokens, value)
            }
            Self::CacheKeepaliveMaxPings(value) => {
                section_patch!(cache_keepalive, "cache_keepalive", max_pings, value)
            }
            Self::LspEnabled(value) => section_patch!(lsp, "lsp", enabled, value),
            Self::LspLazy(value) => section_patch!(lsp, "lsp", lazy, value),
            Self::LspDiagnosticsOnWrite(value) => {
                section_patch!(lsp, "lsp", diagnostics_on_write, value)
            }
            Self::LspDiagnosticsOnEdit(value) => {
                section_patch!(lsp, "lsp", diagnostics_on_edit, value)
            }
            Self::LspDiagnosticsDeduplicate(value) => {
                section_patch!(lsp, "lsp", diagnostics_deduplicate, value)
            }
            Self::LspRequestTimeout(value) => section_patch!(lsp, "lsp", request_timeout, value),
            Self::WebSearchEnabled(value) => {
                section_patch!(web_search, "webSearch", enabled, value)
            }
            Self::WebSearchProvider(value) => {
                section_patch!(web_search, "webSearch", provider, value)
            }
            Self::WebSearchKeyless(value) => {
                section_patch!(web_search, "webSearch", keyless, value)
            }
            Self::WebSearchTimeoutSeconds(value) => {
                section_patch!(web_search, "webSearch", timeout_seconds, value)
            }
            Self::TaskMaxConcurrency(value) => {
                section_patch!(task, "task", max_concurrency, value)
            }
            Self::TaskMaxRecursionDepth(value) => {
                section_patch!(task, "task", max_recursion_depth, value)
            }
            Self::TaskIdleTtlMs(value) => section_patch!(task, "task", idle_ttl_ms, value),
            Self::TaskRequestBudget(value) => section_patch!(task, "task", request_budget, value),
            Self::TuiMaxFps(value) => section_patch!(tui, "tui", max_fps, value),
            Self::TuiEditor(value) => section_patch!(tui, "tui", editor, value),
            Self::CostCurrency(value) => section_patch!(cost, "cost", currency, value),
            Self::CostExchangeRate(value) => section_patch!(cost, "cost", exchange_rate, value),
            Self::StatsStyle(value) => section_patch!(stats, "stats", style, value),
            Self::Debug(value) => ("debug", Value::Bool(value)),
            Self::LogRetentionDays(value) => ("log_retention_days", Value::Number(value.into())),
        };
        Ok(pair)
    }
}

fn serialize_section<T: serde::Serialize>(
    name: &'static str,
    value: &T,
) -> Result<(&'static str, Value)> {
    Ok((
        name,
        serde_yaml::to_value(value)
            .with_context(|| format!("Failed to serialize {name} settings"))?,
    ))
}

/// Updates one general setting with strict YAML validation and an atomic write, returning the committed `Settings`.
pub fn update_general_setting(path: &Path, patch: SettingPatch) -> Result<Settings> {
    update_settings_fields_returning(path, |settings| Ok(vec![patch.apply(settings)?]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::read_settings;

    #[test]
    fn general_patches_apply_and_reject_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.yml");
        std::fs::write(
            &path,
            "# keep header comment\ntui:\n  theme: tokyonight\n  max_fps: 60\n",
        )
        .unwrap();

        let saved = update_general_setting(
            &path,
            SettingPatch::SandboxMode(SandboxMode::WorkspaceWrite),
        )
        .unwrap();
        assert_eq!(saved.tools.sandbox.mode, SandboxMode::WorkspaceWrite);
        assert_eq!(saved.tui.theme, crate::config::Theme::TokyoNight);

        let saved = update_general_setting(&path, SettingPatch::LspRequestTimeout(30)).unwrap();
        assert_eq!(saved.lsp.request_timeout, 30);

        let saved = update_general_setting(&path, SettingPatch::TaskMaxConcurrency(0)).unwrap();
        assert_eq!(saved.task.max_concurrency, 0);

        let saved = update_general_setting(&path, SettingPatch::TaskMaxConcurrency(8)).unwrap();
        assert_eq!(saved.task.max_concurrency, 8);

        let saved =
            update_general_setting(&path, SettingPatch::CostCurrency("CNY".into())).unwrap();
        assert_eq!(saved.cost.currency, "CNY");

        let saved = update_general_setting(&path, SettingPatch::CostExchangeRate(7.25)).unwrap();
        assert!((saved.cost.exchange_rate - 7.25).abs() < f64::EPSILON);

        let saved = update_general_setting(&path, SettingPatch::Edit(EditMode::Hashline)).unwrap();
        assert_eq!(saved.edit, EditMode::Hashline);

        let saved = update_general_setting(&path, SettingPatch::TuiMaxFps(120)).unwrap();
        assert_eq!(saved.tui.max_fps, 120);
        assert_eq!(saved.tui.theme, crate::config::Theme::TokyoNight);

        let saved =
            update_general_setting(&path, SettingPatch::TuiEditor(Some("nvim -u NONE".into())))
                .unwrap();
        assert_eq!(saved.tui.editor.as_deref(), Some("nvim -u NONE"));
        assert_eq!(saved.tui.theme, crate::config::Theme::TokyoNight);

        let saved = update_general_setting(&path, SettingPatch::TuiEditor(None)).unwrap();
        assert_eq!(saved.tui.editor, None);
        assert_eq!(saved.tui.max_fps, 120);

        let saved = update_general_setting(&path, SettingPatch::Debug(true)).unwrap();
        assert!(saved.debug);

        let saved = update_general_setting(&path, SettingPatch::LogRetentionDays(14)).unwrap();
        assert_eq!(saved.log_retention_days, 14);

        let reloaded = read_settings(&path).unwrap();
        assert_eq!(reloaded, saved);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# keep header comment\n"));

        std::fs::write(&path, "debug: false\n").unwrap();
        for patch in [
            SettingPatch::TuiMaxFps(0),
            SettingPatch::TuiMaxFps(59),
            SettingPatch::TuiMaxFps(121),
            SettingPatch::TuiEditor(Some("   ".into())),
            SettingPatch::TuiEditor(Some("vim\0".into())),
            SettingPatch::AutoCompactThresholdPercent(0),
            SettingPatch::AutoCompactThresholdPercent(100),
            SettingPatch::RequestTimeoutSeconds(0),
            SettingPatch::CacheKeepaliveIntervalSeconds(0),
            SettingPatch::CacheKeepaliveIntervalSeconds(3601),
            SettingPatch::CacheKeepaliveMinTokens(0),
            SettingPatch::CacheKeepaliveMaxPings(0),
            SettingPatch::CacheKeepaliveMaxPings(61),
            SettingPatch::ReadMaxLines(0),
            SettingPatch::ReadMaxBytes(0),
            SettingPatch::BashTimeoutSeconds(0),
            SettingPatch::LspRequestTimeout(4),
            SettingPatch::LspRequestTimeout(301),
            SettingPatch::TaskMaxConcurrency(33),
            SettingPatch::TaskMaxRecursionDepth(9),
            SettingPatch::CostCurrency("GBP".into()),
            SettingPatch::CostExchangeRate(0.0),
            SettingPatch::CostExchangeRate(-1.5),
            SettingPatch::CostExchangeRate(f64::NAN),
            SettingPatch::LogRetentionDays(0),
            SettingPatch::LogRetentionDays(pp_core::logging::MAX_RETENTION_DAYS + 1),
        ] {
            assert!(
                update_general_setting(&path, patch.clone()).is_err(),
                "expected {patch:?} to be rejected"
            );
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "debug: false\n");
    }
}
