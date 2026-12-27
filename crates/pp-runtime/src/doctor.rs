//! Read-only local environment and configuration diagnostics (`pp doctor` / `/doctor`).
//!
//! Strictly synchronous, offline, and secret-free: never makes network requests, never writes
//! config or database files, and never starts persistent MCP, LSP, or REPL subprocesses.

mod env;
mod ext;

use std::path::Path;

use pp_config::config::{PermissionMode, Settings};
use pp_core::text::display_text;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Error,
    Info,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CheckItem {
    pub name: String,
    pub status: CheckStatus,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Section {
    pub title: String,
    pub items: Vec<CheckItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
    pub sections: Vec<Section>,
}

impl Report {
    pub fn has_errors(&self) -> bool {
        self.sections
            .iter()
            .flat_map(|s| s.items.iter())
            .any(|item| item.status == CheckStatus::Error)
    }

    /// Returns `(ok_count, warn_count, error_count)`. `Info` items are intentionally excluded.
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut ok = 0;
        let mut warn = 0;
        let mut err = 0;
        for item in self.sections.iter().flat_map(|s| s.items.iter()) {
            match item.status {
                CheckStatus::Ok => ok += 1,
                CheckStatus::Warn => warn += 1,
                CheckStatus::Error => err += 1,
                CheckStatus::Info => {}
            }
        }
        (ok, warn, err)
    }

    pub fn to_json_pretty(&self) -> anyhow::Result<String> {
        serde_json::to_string_pretty(self).map_err(Into::into)
    }

    pub fn format_text(&self, ascii: bool) -> String {
        let (ok, warn, err) = self.counts();
        let mut out = String::new();
        out.push_str(&format!(
            "pp doctor — {ok} ok, {warn} warning{}, {err} error{}\n",
            if warn == 1 { "" } else { "s" },
            if err == 1 { "" } else { "s" },
        ));
        out.push_str(&format!("cwd: {}\n", self.cwd));
        if let Some(dir) = &self.config_dir {
            out.push_str(&format!("config: {dir}\n"));
        }
        for section in &self.sections {
            out.push('\n');
            out.push_str(&section.title);
            out.push('\n');
            for item in &section.items {
                let marker = match (item.status, ascii) {
                    (CheckStatus::Ok, false) => "✓",
                    (CheckStatus::Ok, true) => "OK",
                    (CheckStatus::Warn, false) => "!",
                    (CheckStatus::Warn, true) => "WARN",
                    (CheckStatus::Error, false) => "✗",
                    (CheckStatus::Error, true) => "ERR",
                    (CheckStatus::Info, false) => "·",
                    (CheckStatus::Info, true) => "INFO",
                };
                out.push_str(&format!("  [{marker}] {}: {}\n", item.name, item.summary));
                if let Some(hint) = &item.hint {
                    let arrow = if ascii { "->" } else { "↳" };
                    out.push_str(&format!("      {arrow} {hint}\n"));
                }
            }
        }
        out
    }
}

/// Optional live snapshot supplied by an active CLI/TUI session so diagnostics reflect runtime state.
#[derive(Clone, Default)]
pub struct RuntimeContext {
    pub model_count: Option<usize>,
    pub current_model: Option<String>,
    pub effort: Option<String>,
    pub model_error: Option<String>,
    pub sandbox_status: Option<pp_sandbox::SandboxStatus>,
    pub permission_mode: Option<PermissionMode>,
    pub mcp_view: Option<pp_mcp::View>,
    pub lsp_summary: Option<std::result::Result<pp_lsp::LspDiscoverySummary, String>>,
    pub skill_count: Option<usize>,
    pub skill_diagnostics: Vec<String>,
    pub plugin_count: Option<usize>,
    pub plugin_enabled: Option<usize>,
    pub plugin_diagnostics: Vec<String>,
    pub hook_count: Option<usize>,
    pub hook_enabled: Option<usize>,
    pub hook_error: Option<String>,
    pub configured_editor: Option<String>,
}

pub struct Input<'a> {
    pub cwd: &'a Path,
    pub config_dir: Option<&'a Path>,
    pub runtime: Option<&'a RuntimeContext>,
}

pub fn collect(input: Input<'_>) -> Report {
    let cwd = input.cwd;
    let config_dir = input.config_dir;
    let runtime = input.runtime;

    let mut config_items = Vec::new();
    let mut loaded_settings: Option<Settings> = None;

    match config_dir {
        Some(dir) => {
            env::check_config_dir(dir, &mut config_items);
            loaded_settings = env::check_settings(dir, &mut config_items);
            env::check_models(dir, loaded_settings.as_ref(), runtime, &mut config_items);
            env::check_agent_db(dir, &mut config_items);
            env::check_history_db(dir, &mut config_items);
        }
        None => {
            config_items.push(CheckItem {
                name: "Config directory".into(),
                status: CheckStatus::Error,
                summary: "Unable to resolve ~/.pp/agent (HOME is missing or relative).".into(),
                hint: Some("Set HOME to an absolute directory path.".into()),
            });
            if let Some(err) = runtime.and_then(|rt| rt.model_error.as_deref()) {
                config_items.push(CheckItem {
                    name: "Models".into(),
                    status: CheckStatus::Warn,
                    summary: clean_error(err),
                    hint: Some("Run `/login` in TUI or configure ~/.pp/agent/models.yml.".into()),
                });
            }
        }
    }

    let mut auth_items = Vec::new();
    env::check_auth(config_dir, &mut auth_items);

    let mut security_items = Vec::new();
    env::check_sandbox(cwd, loaded_settings.as_ref(), runtime, &mut security_items);
    env::check_permissions(config_dir, runtime, &mut security_items);

    let mut runtime_items = Vec::new();
    env::check_bash(&mut runtime_items);
    env::check_eval(cwd, loaded_settings.as_ref(), &mut runtime_items);
    env::check_editor(loaded_settings.as_ref(), runtime, &mut runtime_items);

    let mut ext_items = Vec::new();
    ext::check_mcp(config_dir, runtime, &mut ext_items);
    ext::check_lsp(
        cwd,
        config_dir,
        loaded_settings.as_ref(),
        runtime,
        &mut ext_items,
    );
    ext::check_skills(
        loaded_settings.as_ref(),
        config_dir,
        cwd,
        runtime,
        &mut ext_items,
    );
    ext::check_plugins(config_dir, runtime, &mut ext_items);
    ext::check_hooks(config_dir, cwd, runtime, &mut ext_items);

    Report {
        cwd: cwd.display().to_string(),
        config_dir: config_dir.map(|d| d.display().to_string()),
        sections: vec![
            Section {
                title: "Configuration & Storage".into(),
                items: config_items,
            },
            Section {
                title: "Authentication".into(),
                items: auth_items,
            },
            Section {
                title: "Sandbox & Permissions".into(),
                items: security_items,
            },
            Section {
                title: "Shell & Runtimes".into(),
                items: runtime_items,
            },
            Section {
                title: "Extensions & Integrations".into(),
                items: ext_items,
            },
        ],
    }
}

pub(super) fn clean_error(text: impl AsRef<str>) -> String {
    let raw = display_text(text.as_ref());
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" | ")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::env::find_on_path;
    use super::*;

    #[test]
    fn doctor_empty_dir_reports_actionable_warnings_without_creating_files() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("agent");
        let report = collect(Input {
            cwd: dir.path(),
            config_dir: Some(&config_dir),
            runtime: None,
        });
        assert!(!config_dir.exists(), "doctor must stay read-only");
        assert!(!report.has_errors() || find_on_path("bash").is_none());
        let text = report.format_text(true);
        assert!(text.contains("pp doctor"), "{text}");
        assert!(text.contains("pp init-config"), "{text}");
        assert!(text.contains("/login"), "{text}");
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"sections\""), "{json}");
    }

    #[test]
    fn doctor_corrupt_settings_reports_error_without_leaking_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("agent");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("settings.yml"),
            "invalid: [unclosed secret-token-xyz",
        )
        .unwrap();
        let report = collect(Input {
            cwd: dir.path(),
            config_dir: Some(&config_dir),
            runtime: None,
        });
        assert!(report.has_errors());
        let text = report.format_text(false);
        assert!(!text.contains("secret-token-xyz"), "{text}");
    }
}
