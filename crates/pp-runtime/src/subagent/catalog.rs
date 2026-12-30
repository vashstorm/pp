use anyhow::{Context, Result, ensure};
use pp_config::config::{ModelRole, TaskSettings};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};

/// Deserializes an optional tool list from either a YAML sequence (`["Read", "Grep"]`)
/// or a comma-separated string (`"Write, Edit, NotebookEdit"`).
fn deserialize_tool_list<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawToolList {
        Seq(Vec<String>),
        Comma(String),
    }

    let Some(raw) = Option::<RawToolList>::deserialize(deserializer)? else {
        return Ok(None);
    };
    let items = match raw {
        RawToolList::Seq(seq) => seq
            .into_iter()
            .map(|item| item.trim().to_owned())
            .filter(|item| !item.is_empty())
            .collect(),
        RawToolList::Comma(text) => text
            .split(',')
            .map(|item| item.trim().to_owned())
            .filter(|item| !item.is_empty())
            .collect(),
    };
    Ok(Some(items))
}

/// Normalizes third-party / title-case agent tool names into `pp` native tool names.
/// Returns `None` for third-party-only tools (`NotebookEdit`, `WebFetch`, etc.) that do not exist in `pp`.
pub(super) fn normalize_tool_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("mcp__") {
        return Some(trimmed.to_owned());
    }
    let mapped = match trimmed.to_ascii_lowercase().as_str() {
        "read" => "read",
        "grep" | "rg" => "rg",
        "glob" => "glob",
        "ast_grep" => "ast_grep",
        "ast_edit" => "ast_edit",
        "find" => "find",
        "edit" | "multiedit" => "edit",
        "write" => "write",
        "bash" => "bash",
        "bashtask" | "bash_task" => "bash_task",
        "eval" => "eval",
        "websearch" | "web_search" => "web_search",
        "lsp" => "lsp",
        "wait" => "wait",
        "ask" | "askuserquestion" => "ask",
        "todo" | "todowrite" => "todo",
        "task" | "agent" => "task",
        _ => return None,
    };
    Some(mapped.to_owned())
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Definition {
    pub name: String,
    pub description: String,
    #[serde(default, deserialize_with = "deserialize_tool_list")]
    pub tools: Option<Vec<String>>,
    #[serde(
        default,
        alias = "disallowedTools",
        alias = "disallowed_tools",
        deserialize_with = "deserialize_tool_list"
    )]
    pub disallowed_tools: Option<Vec<String>>,
    #[serde(default)]
    pub readonly: bool,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default, alias = "effort")]
    pub thinking: Option<pp_core::model::ThinkLevel>,
    #[serde(default, alias = "maxTurns", alias = "max_turns")]
    pub max_turns: Option<usize>,
    #[serde(default)]
    pub spawns: Option<Vec<String>>,
    #[serde(default)]
    pub blocking: bool,
    #[serde(default)]
    pub output: Option<Value>,
    #[serde(skip)]
    pub prompt: String,
    #[serde(skip)]
    pub source: String,
    #[serde(skip)]
    pub plugin_name: Option<String>,
}

impl Definition {
    fn parse(markdown: &str) -> Result<Self> {
        let (meta, body) =
            pp_config::yaml::split_frontmatter(markdown)?.context("missing frontmatter")?;
        let mut definition: Self = pp_config::yaml::parse(meta, "agent definition")?;
        ensure!(
            !definition.name.is_empty()
                && definition
                    .name
                    .bytes()
                    .all(|b| { b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-') }),
            "invalid role name"
        );
        ensure!(
            !definition.description.trim().is_empty(),
            "role description must not be empty"
        );
        if let Some(max_turns) = definition.max_turns {
            ensure!(max_turns > 0, "maxTurns must be at least 1");
        }
        let trimmed = body.trim();
        definition.prompt = if trimmed.contains("\r\n") {
            trimmed.replace("\r\n", "\n")
        } else {
            trimmed.to_owned()
        };
        Ok(definition)
    }
}

static BUILTINS: LazyLock<BTreeMap<ModelRole, Definition>> = LazyLock::new(|| {
    ModelRole::ALL
        .into_iter()
        .map(|role| {
            let markdown = match role {
                ModelRole::Default => include_str!("../prompts/system.md"),
                ModelRole::Plan => include_str!("../prompts/roles/plan.md"),
                ModelRole::Fast => include_str!("../prompts/roles/fast.md"),
                ModelRole::Slow => include_str!("../prompts/roles/slow.md"),
                ModelRole::Vision => include_str!("../prompts/roles/vision.md"),
                ModelRole::Review => include_str!("../prompts/roles/review.md"),
                ModelRole::Explorer => include_str!("../prompts/roles/explorer.md"),
            };
            let definition = Definition::parse(markdown).expect("valid bundled role Markdown");
            assert_eq!(definition.name, role.name().to_ascii_lowercase());
            (role, definition)
        })
        .collect()
});

pub(crate) fn builtin(role: ModelRole) -> &'static Definition {
    &BUILTINS[&role]
}

pub(crate) fn workflow_instructions(
    workflow: &pp_core::plan::WorkflowState,
    plan_root: &Path,
) -> String {
    workflow.instructions(&builtin(ModelRole::Plan).prompt, plan_root)
}

pub(super) fn task_roles() -> impl Iterator<Item = (ModelRole, &'static Definition)> {
    BUILTINS.iter().filter_map(|(&role, definition)| {
        (!matches!(role, ModelRole::Default | ModelRole::Plan)).then_some((role, definition))
    })
}

/// Stat-only fingerprint of custom role markdown files across project, plugin and user roots.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct CustomRolesFingerprint {
    files: Vec<(PathBuf, u64, u64, u64, u64, u32)>,
}

pub(super) fn fingerprint_sources(
    cwd: &Path,
    user: &Path,
    plugin_sources: &[(String, PathBuf, PathBuf)],
) -> CustomRolesFingerprint {
    use std::os::unix::fs::MetadataExt;

    let project = cwd
        .ancestors()
        .map(|p| p.join(".pp/agents"))
        .find(|p| p.is_dir());
    let mut files = Vec::new();
    let roots = project
        .into_iter()
        .chain(plugin_sources.iter().map(|(_, _, path)| path.clone()))
        .chain(std::iter::once(user.join("agents")));
    for entry in roots {
        let mut candidates: Vec<PathBuf> =
            if entry.is_file() && entry.extension().is_some_and(|e| e == "md") {
                vec![entry]
            } else {
                fs::read_dir(&entry)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e == "md"))
                    .collect()
            };
        candidates.sort();
        for path in candidates {
            let meta = fs::metadata(&path).ok();
            let (dev, ino, len, sec, nsec) = meta
                .map(|m| {
                    let (sec, nsec) = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
                    (m.dev(), m.ino(), m.len(), sec, nsec)
                })
                .unwrap_or((0, 0, 0, 0, 0));
            files.push((path, dev, ino, len, sec, nsec));
        }
    }
    CustomRolesFingerprint { files }
}

pub(super) fn discover(
    cwd: &Path,
    user: &Path,
    plugin_sources: &[(String, PathBuf, PathBuf)],
    settings: &TaskSettings,
) -> Vec<Definition> {
    let mut found = BTreeMap::new();
    let project = cwd
        .ancestors()
        .map(|p| p.join(".pp/agents"))
        .find(|p| p.is_dir());
    let roots: Vec<(Option<(&str, &Path)>, PathBuf)> =
        project
            .into_iter()
            .map(|path| (None, path))
            .chain(plugin_sources.iter().map(|(plugin, root, path)| {
                (Some((plugin.as_str(), root.as_path())), path.clone())
            }))
            .chain(std::iter::once((None, user.join("agents"))))
            .collect();
    for (plugin_ctx, entry) in roots {
        let mut files: Vec<PathBuf> =
            if entry.is_file() && entry.extension().is_some_and(|e| e == "md") {
                vec![entry]
            } else {
                let mut dir_files: Vec<_> = fs::read_dir(&entry)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e == "md"))
                    .collect();
                dir_files.sort();
                dir_files
            };
        files.sort();
        for path in files {
            let parsed = (|| -> Result<Definition> {
                let mut def = Definition::parse(&fs::read_to_string(&path)?)?;
                ensure!(
                    !ModelRole::ALL
                        .iter()
                        .any(|role| def.name.eq_ignore_ascii_case(role.name())),
                    "custom role name is reserved"
                );
                def.source = path.display().to_string();
                if let Some((plugin_name, plugin_root)) = plugin_ctx {
                    def.plugin_name = Some(plugin_name.to_owned());
                    def.prompt = pp_config::plugins::expand_plugin_vars(&def.prompt, plugin_root);
                }
                Ok(def)
            })();
            match parsed {
                Ok(def) => {
                    found.entry(def.name.clone()).or_insert(def);
                }
                Err(error) => {
                    tracing::warn!(path = %path.display(), error = %error, "skipping invalid subagent definition")
                }
            }
        }
    }
    found
        .into_values()
        .filter(|d| !settings.disabled_agents.contains(&d.name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_markdown_parses_and_rejects_frontmatter() {
        let markdown = "---\r\nname: scout\r\ndescription: Investigate\r\nreadonly: true\r\nmode: execute\r\n---\r\n\r\nReview.\r\n---\r\nKeep this in the prompt.";
        let role = Definition::parse(markdown).unwrap();
        assert!(role.readonly);
        assert!(role.tools.is_none());
        assert_eq!(role.prompt, "Review.\n---\nKeep this in the prompt.");

        let role = Definition::parse(
            "---\nname: old\ndescription: Legacy\ntools: []\nmodel: fixture/old\nthinking: low\nspawns: []\nblocking: true\noutput: {type: object}\n---\nBody.",
        ).unwrap();
        assert!(!role.readonly);
        assert_eq!(role.tools, Some(vec![]));
        assert_eq!(role.model.as_deref(), Some("fixture/old"));
        assert_eq!(role.thinking, Some(pp_core::model::ThinkLevel::Low));
        assert!(role.blocking);
        assert_eq!(role.output.unwrap()["type"], "object");
        let role = Definition::parse(
            "---\nname: external-reviewer\ndescription: Finish reviewer\ndisallowedTools: Write, Edit, NotebookEdit\nmodel: inherit\neffort: medium\nmaxTurns: 12\n---\nReview.",
        )
        .unwrap();
        assert_eq!(
            role.disallowed_tools.as_deref(),
            Some(
                &[
                    "Write".to_owned(),
                    "Edit".to_owned(),
                    "NotebookEdit".to_owned()
                ][..]
            )
        );
        assert_eq!(role.model.as_deref(), Some("inherit"));
        assert_eq!(role.thinking, Some(pp_core::model::ThinkLevel::Medium));
        assert_eq!(role.max_turns, Some(12));
    }

    #[test]
    fn role_markdown_rejects_invalid_frontmatter() {
        for markdown in [
            "---\nname: scout\n---\nBody",
            "---\nname: scout\ndescription: Scout\nreadonly: \"true\"\n---\nBody",
            "---\nname: scout\ndescription: Scout\nreadonly: true\nreadonly: false\n---\nBody",
            "---\nname: scout\ndescription: Scout\n---not-a-delimiter\nBody",
        ] {
            assert!(Definition::parse(markdown).is_err(), "{markdown}");
        }
    }
}
