//! System instruction source snapshots, template rendering and block-wise assembly.
use anyhow::{Context, Result, anyhow, ensure};
use handlebars::Handlebars;
use pp_config::config::EditMode;
use pp_config::config::ToolLimits;
use pp_tools::project_instructions;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, OnceLock};

const RUNTIME: &str = include_str!("prompts/runtime.md");
/// Registered template names: base (user template) and runtime are registered only once, when a snapshot is validated.
const BASE_TEMPLATE: &str = "base";
const RUNTIME_TEMPLATE: &str = "runtime";

/// Distinguishes a non-degradable prompt startup error from a model config error that interactive repair can fix.
#[derive(Debug)]
pub struct PromptFailure;
impl std::fmt::Display for PromptFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("system prompt initialization failed")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SourceKind {
    Bundled,
    Text,
    Template,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    kind: SourceKind,
    content: String,
    origin: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    version: u32,
    base: Source,
    append: Option<Source>,
    /// Registers the base and runtime templates once at validation; a Clone shares the same instance without re-parsing.
    #[serde(skip)]
    renderer: OnceLock<Arc<Handlebars<'static>>>,
}

impl Clone for Snapshot {
    fn clone(&self) -> Self {
        let renderer = OnceLock::new();
        if let Some(existing) = self.renderer.get() {
            let _ = renderer.set(Arc::clone(existing));
        }
        Self {
            version: self.version,
            base: self.base.clone(),
            append: self.append.clone(),
            renderer,
        }
    }
}

/// First public context of the user template; it does not include auto-generated instruction blocks.
#[derive(Serialize)]
pub(crate) struct RenderContext<'a> {
    pub cwd: String,
    pub date: String,
    pub model: &'a str,
    pub os: &'static str,
    pub arch: &'static str,
    pub edit_mode: &'static str,
    pub work_mode: &'a str,
    pub tools: Vec<String>,
    pub sandbox_active: bool,
    pub sandbox_mode: &'static str,
    pub sandbox_platform: &'static str,
    pub sandbox_network: bool,
    pub sandbox_network_isolated: bool,
}

impl<'a> RenderContext<'a> {
    pub fn new(
        cwd: &Path,
        model: &'a str,
        edit: EditMode,
        mode: &'a str,
        tools: Vec<String>,
    ) -> Self {
        Self {
            cwd: cwd.display().to_string(),
            date: chrono::Local::now().format("%Y-%m-%d").to_string(),
            model,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            edit_mode: match edit {
                EditMode::Replace => "replace",
                EditMode::Hashline => "hashline",
            },
            work_mode: mode,
            tools,
            sandbox_active: false,
            sandbox_mode: "off",
            sandbox_platform: "OS",
            sandbox_network: true,
            sandbox_network_isolated: false,
        }
    }

    pub fn with_date(mut self, date: impl Into<String>) -> Self {
        self.date = date.into();
        self
    }

    pub fn with_sandbox(mut self, status: &pp_sandbox::SandboxStatus) -> Self {
        self.sandbox_active = status.effective != pp_sandbox::EffectiveMode::Off;
        self.sandbox_mode = status.effective.as_str();
        self.sandbox_platform = match status.backend {
            "seatbelt" => "macOS Seatbelt",
            "bubblewrap" => "Linux Bubblewrap",
            _ => "OS",
        };
        self.sandbox_network = status.network;
        self.sandbox_network_isolated = status.backend == "bubblewrap";
        self
    }
}

#[derive(Default)]
pub(crate) struct Blocks(Vec<String>);
impl Blocks {
    pub fn push(&mut self, text: String) {
        if !text.trim().is_empty() {
            self.0.push(text);
        }
    }
    pub fn finish(self) -> String {
        self.0.join("\n\n")
    }
}

fn renderer() -> Handlebars<'static> {
    let mut renderer = Handlebars::new();
    renderer.set_strict_mode(true);
    renderer.register_escape_fn(handlebars::no_escape);
    renderer
}

/// Template errors keep only the origin, position and syntax reason: the full library error would include source snippets.
fn template_error(origin: &str, error: handlebars::TemplateError) -> anyhow::Error {
    let reason = match error.reason() {
        handlebars::TemplateErrorReason::InvalidSyntax(_) => "invalid Handlebars syntax".to_owned(),
        reason => reason.to_string(),
    };
    let position = error
        .pos()
        .map(|(line, column)| format!(" at line {line}, column {column}"))
        .unwrap_or_default();
    anyhow!("invalid system prompt template: {origin}{position}: {reason}")
}

#[derive(Clone, Debug)]
pub(crate) struct PromptParts {
    pub base_origin: String,
    pub base_kind: &'static str,
    pub base_text: String,
    pub runtime_text: String,
    pub append_origin: Option<String>,
    pub append_text: Option<String>,
}

impl Snapshot {
    pub fn bundled() -> Self {
        Self {
            version: 1,
            base: Source {
                kind: SourceKind::Bundled,
                content: crate::subagent::catalog::builtin(pp_config::config::ModelRole::Default)
                    .prompt
                    .clone(),
                origin: "bundled system prompt".into(),
            },
            append: None,
            renderer: OnceLock::new(),
        }
    }

    pub fn discover(
        cwd: &Path,
        global: &Path,
        text: Option<&str>,
        template: Option<&str>,
        append: Option<&str>,
    ) -> Result<Self> {
        ensure!(
            text.is_none() || template.is_none(),
            "--system-prompt and --system-prompt-template cannot be combined"
        );
        let mut snapshot = Self::bundled();
        if let Some(input) = text {
            snapshot.base = resolve_text(cwd, input, "--system-prompt")?;
        } else if let Some(path) = template {
            let path = cwd.join(path);
            snapshot.base = Source {
                kind: SourceKind::Template,
                content: project_instructions::read_file(&path)?.with_context(|| {
                    format!("system prompt template not found: {}", path.display())
                })?,
                origin: path.display().to_string(),
            };
        } else {
            'discovery: for dir in [cwd.join(".pp"), global.to_owned()] {
                for (name, kind) in [
                    ("SYSTEM.md", SourceKind::Text),
                    ("SYSTEM_TEMPLATE.md", SourceKind::Template),
                ] {
                    let path = dir.join(name);
                    if let Some(content) = project_instructions::read_file(&path)? {
                        snapshot.base = Source {
                            kind,
                            content,
                            origin: path.display().to_string(),
                        };
                        break 'discovery;
                    }
                }
            }
        }
        if matches!(snapshot.base.kind, SourceKind::Text) && snapshot.base.content.trim().is_empty()
        {
            snapshot.base.kind = SourceKind::Bundled;
            snapshot.base.content =
                crate::subagent::catalog::builtin(pp_config::config::ModelRole::Default)
                    .prompt
                    .clone();
        }
        if let Some(input) = append {
            snapshot.append = Some(resolve_text(cwd, input, "--append-system-prompt")?);
        } else {
            for dir in [cwd.join(".pp"), global.to_owned()] {
                let path = dir.join("APPEND_SYSTEM.md");
                if let Some(content) = project_instructions::read_file(&path)? {
                    snapshot.append = Some(Source {
                        kind: SourceKind::Text,
                        content,
                        origin: path.display().to_string(),
                    });
                    break;
                }
            }
        }
        snapshot.validate()?;
        Ok(snapshot)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1,
            "unsupported system prompt snapshot version"
        );
        // Templates are registered only here; `compose`/`inspect_parts` only render afterwards.
        self.renderer()?;
        if let Some(append) = &self.append {
            ensure!(
                matches!(append.kind, SourceKind::Text),
                "append prompt must be plain text: {}",
                append.origin
            );
        }
        Ok(())
    }

    /// Renderer with the base (when it is a template) and runtime templates registered: built and cached on first use.
    fn renderer(&self) -> Result<&Arc<Handlebars<'static>>> {
        if let Some(renderer) = self.renderer.get() {
            return Ok(renderer);
        }
        // Another thread may have written concurrently; both sides register identical content, so the existing result is fine.
        let _ = self.renderer.set(Arc::new(self.build_renderer()?));
        self.renderer
            .get()
            .context("system prompt renderer unavailable")
    }

    fn build_renderer(&self) -> Result<Handlebars<'static>> {
        let mut renderer = renderer();
        if matches!(self.base.kind, SourceKind::Template) {
            ensure!(
                !self.base.content.trim().is_empty(),
                "system prompt template must not be empty: {}",
                self.base.origin
            );
            renderer
                .register_template_string(BASE_TEMPLATE, &self.base.content)
                .map_err(|error| template_error(&self.base.origin, error))?;
        }
        renderer
            .register_template_string(RUNTIME_TEMPLATE, RUNTIME)
            .context("registering runtime prompt template")?;
        Ok(renderer)
    }

    fn render_base_and_runtime(
        &self,
        context: &RenderContext<'_>,
        limits: ToolLimits,
    ) -> Result<(String, String)> {
        let renderer = self.renderer()?;
        let base = match self.base.kind {
            SourceKind::Text | SourceKind::Bundled => self.base.content.clone(),
            SourceKind::Template => renderer.render(BASE_TEMPLATE, context).with_context(|| {
                format!("rendering system prompt template: {}", self.base.origin)
            })?,
        };
        let mut runtime = serde_json::to_value(context)?;
        for name in [
            "read",
            "edit",
            "write",
            "bash",
            "eval",
            "rg",
            "glob",
            "web_search",
            "task",
            "todo",
            "wait",
        ] {
            runtime[format!("has_{name}")] = context.tools.iter().any(|tool| tool == name).into();
        }
        runtime["has_mcp"] = context
            .tools
            .iter()
            .any(|tool| {
                tool.starts_with("mcp__") || matches!(tool.as_str(), "mcp_search" | "mcp_call")
            })
            .into();
        runtime["has_mcp_proxy"] = context.tools.iter().any(|tool| tool == "mcp_search").into();
        runtime["has_lsp"] = context.tools.iter().any(|tool| tool == "lsp").into();
        runtime["has_writes"] =
            (runtime["has_write"] == true || runtime["has_edit"] == true).into();
        runtime["has_task_todo"] =
            (runtime["has_task"] == true && runtime["has_todo"] == true).into();
        runtime["sandbox_read_only"] = (context.sandbox_mode == "read-only").into();
        runtime["hashline"] = (context.edit_mode == "hashline").into();
        runtime["read_max_bytes"] = limits.read_max_bytes.into();
        runtime["read_max_lines"] = limits.read_max_lines.into();
        runtime["bash_timeout_seconds"] = limits.bash_timeout_seconds.into();
        runtime["bash_max_timeout_seconds"] = limits.bash_max_timeout_seconds.into();
        runtime["eval_timeout_seconds"] = limits.eval_timeout_seconds.into();
        runtime["eval_max_timeout_seconds"] = limits.eval_max_timeout_seconds.into();
        let runtime_text = renderer
            .render(RUNTIME_TEMPLATE, &runtime)?
            .trim()
            .to_owned();
        Ok((base, runtime_text))
    }

    pub(crate) fn inspect_parts(
        &self,
        context: &RenderContext<'_>,
        limits: ToolLimits,
    ) -> Result<PromptParts> {
        let (base_text, runtime_text) = self.render_base_and_runtime(context, limits)?;
        let base_kind = match self.base.kind {
            SourceKind::Bundled => "bundled",
            SourceKind::Text => "text",
            SourceKind::Template => "template",
        };
        Ok(PromptParts {
            base_origin: self.base.origin.clone(),
            base_kind,
            base_text,
            runtime_text,
            append_origin: self.append.as_ref().map(|append| append.origin.clone()),
            append_text: self.append.as_ref().map(|append| append.content.clone()),
        })
    }

    pub(crate) fn compose(
        &self,
        context: &RenderContext<'_>,
        limits: ToolLimits,
        project: &str,
        skills: &str,
        workflow: &str,
    ) -> Result<String> {
        let (base, runtime_text) = self.render_base_and_runtime(context, limits)?;
        let mut blocks = Blocks::default();
        blocks.push(base);
        blocks.push(runtime_text);
        blocks.push(
            project_instructions::compose("", project, skills)
                .trim()
                .to_owned(),
        );
        if let Some(append) = &self.append {
            blocks.push(append.content.clone());
        }
        blocks.push(workflow.to_owned());
        Ok(blocks.finish())
    }
}

fn resolve_text(cwd: &Path, input: &str, flag: &str) -> Result<Source> {
    if !input.contains('\n') && !input.is_empty() {
        let path = cwd.join(input);
        match project_instructions::read_file(&path) {
            Ok(Some(content)) => {
                return Ok(Source {
                    kind: SourceKind::Text,
                    content,
                    origin: path.display().to_string(),
                });
            }
            Ok(None) => {}
            Err(error)
                if error.downcast_ref::<rustix::io::Errno>()
                    == Some(&rustix::io::Errno::NAMETOOLONG) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(Source {
        kind: SourceKind::Text,
        content: input.into(),
        origin: flag.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    fn write(root: &Path, name: &str, text: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn render(source: &Snapshot, cwd: &Path) -> Result<String> {
        source.compose(
            &RenderContext::new(
                cwd,
                "model<&>",
                EditMode::Replace,
                "execute",
                vec!["read".into(), "edit".into(), "bash".into()],
            ),
            ToolLimits::default(),
            "project {{unknown}}",
            "skill marker",
            "workflow marker",
        )
    }

    #[test]
    fn system_prompt_discovery_explicit_and_text_resolution() {
        {
            let project = tempfile::tempdir().unwrap();
            let global = tempfile::tempdir().unwrap();
            let candidates = [
                (project.path(), ".pp/SYSTEM.md", "project text"),
                (
                    project.path(),
                    ".pp/SYSTEM_TEMPLATE.md",
                    "project {{model}}",
                ),
                (global.path(), "SYSTEM.md", "global text"),
                (global.path(), "SYSTEM_TEMPLATE.md", "global {{model}}"),
            ];
            for (root, name, text) in candidates {
                write(root, name, text);
            }
            for (root, name, expected) in candidates {
                let source =
                    Snapshot::discover(project.path(), global.path(), None, None, None).unwrap();
                assert_eq!(source.base.content, expected);
                fs::remove_file(root.join(name)).unwrap();
            }
            write(project.path(), ".pp/SYSTEM.md", "ancestor");
            write(project.path(), "child/.codex/SYSTEM.md", "foreign");
            let child = project.path().join("child");
            assert!(matches!(
                Snapshot::discover(&child, global.path(), None, None, None)
                    .unwrap()
                    .base
                    .kind,
                SourceKind::Bundled
            ));
        }

        {
            let cwd = tempfile::tempdir().unwrap();
            let global = tempfile::tempdir().unwrap();
            write(cwd.path(), ".pp/SYSTEM.md", "project");
            write(cwd.path(), ".pp/SYSTEM_TEMPLATE.md", "{{#if broken}}");
            write(cwd.path(), ".pp/APPEND_SYSTEM.md", "project append");
            write(global.path(), "APPEND_SYSTEM.md", "global append");
            let load = |text, append| {
                Snapshot::discover(cwd.path(), global.path(), text, None, append).unwrap()
            };
            assert_eq!(load(None, None).append.unwrap().content, "project append");
            assert_eq!(load(Some("cli"), Some("cli append")).base.content, "cli");
            let source = load(Some(""), Some(""));
            let rendered = render(&source, cwd.path()).unwrap();
            assert!(rendered.starts_with("You are a coding assistant."));
            assert!(!rendered.contains("project append"));
            assert!(!rendered.contains("global append"));
            write(cwd.path(), ".pp/SYSTEM.md", " \n");
            assert!(matches!(load(None, None).base.kind, SourceKind::Bundled));
        }

        {
            let cwd = tempfile::tempdir().unwrap();
            let global = tempfile::tempdir().unwrap();
            write(cwd.path(), "literal.md", "text {{model}} <&>");
            write(
                cwd.path(),
                "template.md",
                "model={{model}};{{#each tools}}[{{this}}]{{/each}};mode={{work_mode}};{{#if tools}}enabled{{/if}}",
            );
            let literal = Snapshot::discover(
                cwd.path(),
                global.path(),
                Some("literal.md"),
                None,
                Some("append {{model}}"),
            )
            .unwrap();
            let result = render(&literal, cwd.path()).unwrap();
            assert!(result.starts_with("text {{model}} <&>"));
            assert!(result.contains("project {{unknown}}"));
            assert!(result.contains("append {{model}}"));
            let template =
                Snapshot::discover(cwd.path(), global.path(), None, Some("template.md"), None)
                    .unwrap();
            let result = render(&template, cwd.path()).unwrap();
            assert!(result.starts_with("model=model<&>;[read][edit][bash];mode=execute;enabled"));
            assert!(!result.contains("&lt;"));
            for input in [
                "missing.md".to_owned(),
                "a".repeat(10000),
                "multiline\n{{model}}".into(),
            ] {
                let source =
                    Snapshot::discover(cwd.path(), global.path(), Some(&input), None, None)
                        .unwrap();
                assert!(render(&source, cwd.path()).unwrap().starts_with(&input));
            }
        }
    }

    #[test]
    fn system_prompt_invalid_sources_and_snapshot_roundtrip() {
        {
            let cwd = tempfile::tempdir().unwrap();
            let global = tempfile::tempdir().unwrap();
            write(global.path(), "SYSTEM.md", "must not fall back");
            for text in ["", " \n", "secret-source-marker {{#if model}}"] {
                write(cwd.path(), ".pp/SYSTEM_TEMPLATE.md", text);
                let error =
                    Snapshot::discover(cwd.path(), global.path(), None, None, None).unwrap_err();
                assert!(format!("{error:#}").contains("SYSTEM_TEMPLATE.md"));
                assert!(!format!("{error:#}").contains("secret-source-marker"));
            }
            write(cwd.path(), ".pp/SYSTEM_TEMPLATE.md", "{{unknown}}");
            let source = Snapshot::discover(cwd.path(), global.path(), None, None, None).unwrap();
            let error = render(&source, cwd.path()).unwrap_err();
            assert!(format!("{error:#}").contains("SYSTEM_TEMPLATE.md"));
            assert!(
                Snapshot::discover(cwd.path(), global.path(), None, Some("missing.md"), None)
                    .is_err()
            );
            assert!(
                Snapshot::discover(
                    cwd.path(),
                    global.path(),
                    Some("text"),
                    Some("template.md"),
                    None
                )
                .is_err()
            );
            let path = cwd.path().join(".pp/SYSTEM.md");
            fs::write(&path, [0xff]).unwrap();
            assert!(Snapshot::discover(cwd.path(), global.path(), None, None, None).is_err());
            fs::remove_file(&path).unwrap();
            symlink(global.path().join("SYSTEM.md"), &path).unwrap();
            assert!(Snapshot::discover(cwd.path(), global.path(), None, None, None).is_err());
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
            assert!(Snapshot::discover(cwd.path(), global.path(), None, None, None).is_err());
            fs::remove_dir(&path).unwrap();
            assert!(
                std::process::Command::new("mkfifo")
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success()
            );
            assert!(Snapshot::discover(cwd.path(), global.path(), None, None, None).is_err());
        }

        {
            let cwd = tempfile::tempdir().unwrap();
            let global = tempfile::tempdir().unwrap();
            write(cwd.path(), ".pp/SYSTEM_TEMPLATE.md", "snapshot {{model}}");
            write(cwd.path(), ".pp/APPEND_SYSTEM.md", "snapshot append");
            let source = Snapshot::discover(cwd.path(), global.path(), None, None, None).unwrap();
            let mut saved = serde_json::to_value(source).unwrap();
            fs::remove_dir_all(cwd.path().join(".pp")).unwrap();
            let restored: Snapshot = serde_json::from_value(saved.clone()).unwrap();
            let result = render(&restored, cwd.path()).unwrap();
            assert!(result.starts_with("snapshot model<&>"));
            assert_eq!(result.matches("snapshot append").count(), 1);
            assert!(result.find("skill marker").unwrap() < result.find("snapshot append").unwrap());
            assert!(result.ends_with("workflow marker"));
            saved["version"] = 99.into();
            assert!(
                serde_json::from_value::<Snapshot>(saved.clone())
                    .unwrap()
                    .validate()
                    .is_err()
            );
            saved["version"] = 1.into();
            saved["unexpected"] = true.into();
            assert!(serde_json::from_value::<Snapshot>(saved).is_err());
        }
    }

    #[test]
    fn system_prompt_lsp_and_sandbox_guidance() {
        let cwd = tempfile::tempdir().unwrap();
        let compose = |tools: Vec<String>| {
            Snapshot::bundled()
                .compose(
                    &RenderContext::new(cwd.path(), "model", EditMode::Replace, "execute", tools),
                    ToolLimits::default(),
                    "",
                    "",
                    "",
                )
                .unwrap()
        };
        let enabled = compose(vec!["read".into(), "lsp".into()]);
        assert!(
            enabled.contains("Use lsp for semantic code navigation"),
            "{enabled}"
        );
        assert!(enabled.contains("not a filesystem sandbox"), "{enabled}");
        assert!(enabled.contains("file=\"*\""), "{enabled}");
        let disabled = compose(vec!["read".into()]);
        assert!(
            !disabled.contains("Use lsp for semantic code navigation"),
            "{disabled}"
        );
        assert!(!disabled.contains("not a filesystem sandbox"), "{disabled}");

        let off_ctx = RenderContext::new(
            cwd.path(),
            "model",
            EditMode::Replace,
            "execute",
            vec!["bash".into()],
        );
        let off = Snapshot::bundled()
            .compose(&off_ctx, ToolLimits::default(), "", "", "")
            .unwrap();
        assert!(off.contains("bash has no filesystem sandbox"), "{off}");

        let macos_status = pp_sandbox::SandboxStatus {
            configured: pp_config::config::SandboxMode::Auto,
            effective: pp_sandbox::EffectiveMode::WorkspaceWrite,
            read_scope: pp_config::config::SandboxReadScope::Workspace,
            degraded_reason: None,
            backend: "seatbelt",
            network: false,
            writable_summary: vec![],
            notes: vec![],
        };
        let macos_ctx = RenderContext::new(
            cwd.path(),
            "model",
            EditMode::Replace,
            "execute",
            vec!["bash".into()],
        )
        .with_sandbox(&macos_status);
        let macos_on = Snapshot::bundled()
            .compose(&macos_ctx, ToolLimits::default(), "", "", "")
            .unwrap();
        assert!(
            macos_on.contains("macOS Seatbelt workspace-write sandbox"),
            "{macos_on}"
        );
        assert!(
            macos_on.contains("outbound network is blocked (loopback allowed)"),
            "{macos_on}"
        );
        assert!(
            !macos_on.contains("bash has no filesystem sandbox"),
            "{macos_on}"
        );

        let linux_status = pp_sandbox::SandboxStatus {
            configured: pp_config::config::SandboxMode::Auto,
            effective: pp_sandbox::EffectiveMode::WorkspaceWrite,
            read_scope: pp_config::config::SandboxReadScope::Workspace,
            degraded_reason: None,
            backend: "bubblewrap",
            network: false,
            writable_summary: vec![],
            notes: vec![],
        };
        let linux_ctx = RenderContext::new(
            cwd.path(),
            "model",
            EditMode::Replace,
            "execute",
            vec!["bash".into()],
        )
        .with_sandbox(&linux_status);
        let linux_on = Snapshot::bundled()
            .compose(&linux_ctx, ToolLimits::default(), "", "", "")
            .unwrap();
        assert!(
            linux_on.contains("Linux Bubblewrap workspace-write sandbox"),
            "{linux_on}"
        );
        assert!(
            linux_on.contains("network access is isolated"),
            "{linux_on}"
        );

        let ro_status = pp_sandbox::SandboxStatus {
            configured: pp_config::config::SandboxMode::ReadOnly,
            effective: pp_sandbox::EffectiveMode::ReadOnly,
            read_scope: pp_config::config::SandboxReadScope::Workspace,
            degraded_reason: None,
            backend: "seatbelt",
            network: false,
            writable_summary: vec![],
            notes: vec![],
        };
        let ro_ctx = RenderContext::new(
            cwd.path(),
            "model",
            EditMode::Replace,
            "execute",
            vec!["bash".into(), "eval".into()],
        )
        .with_sandbox(&ro_status);
        let ro_on = Snapshot::bundled()
            .compose(&ro_ctx, ToolLimits::default(), "", "", "")
            .unwrap();
        assert!(
            ro_on.contains(
                "macOS Seatbelt read-only sandbox (same for eval): workspace is read-only"
            ),
            "{ro_on}"
        );
        assert!(ro_on.contains("<eval-first>"), "{ro_on}");
        assert!(!ro_on.contains("writes restricted to cwd/tmp"), "{ro_on}");
        assert!(!off.contains("<eval-first>"), "{off}");
    }
}
