//! Strict manifest parsing (`.claude-plugin/plugin.json`, `marketplace.json`, `hooks.json`, `.mcp.json`)
//! and plugin component discovery.

mod inspect;

pub use inspect::{extract_mcp_servers_map, parse_plugin_hooks_value, read_plugin_hooks_json};
pub(crate) use inspect::{inspect_plugin_dir, load_installed_plugin, summarize_plugin};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum PathOrPaths {
    One(String),
    Many(Vec<String>),
}

impl PathOrPaths {
    pub fn as_slice(&self) -> Vec<&str> {
        match self {
            Self::One(item) => vec![item.as_str()],
            Self::Many(items) => items.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum ComponentDeclaration {
    Path(String),
    Paths(Vec<String>),
    Inline(Value),
}

pub type HooksDeclaration = ComponentDeclaration;
pub type McpDeclaration = ComponentDeclaration;
pub type LspDeclaration = ComponentDeclaration;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum AuthorField {
    Name(String),
    Object {
        name: String,
        #[serde(default)]
        email: Option<String>,
        #[serde(default)]
        url: Option<String>,
    },
}

impl AuthorField {
    pub fn name(&self) -> &str {
        match self {
            Self::Name(name) => name,
            Self::Object { name, .. } => name,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceOwner {
    pub name: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceMetadata {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub plugin_root: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub author: Option<AuthorField>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub skills: Option<PathOrPaths>,
    #[serde(default)]
    pub commands: Option<PathOrPaths>,
    #[serde(default)]
    pub agents: Option<PathOrPaths>,
    #[serde(default)]
    pub hooks: Option<HooksDeclaration>,
    #[serde(default)]
    pub mcp_servers: Option<McpDeclaration>,
    #[serde(default)]
    pub lsp_servers: Option<LspDeclaration>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceManifest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub owner: Option<MarketplaceOwner>,
    #[serde(default)]
    pub metadata: Option<MarketplaceMetadata>,
    #[serde(default)]
    pub renames: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub plugins: Vec<MarketplaceEntry>,
}

impl MarketplaceManifest {
    pub fn effective_description(&self) -> Option<&str> {
        self.description
            .as_deref()
            .or_else(|| {
                self.metadata
                    .as_ref()
                    .and_then(|meta| meta.description.as_deref())
            })
            .filter(|text| !text.trim().is_empty())
    }

    pub fn plugin_root(&self) -> Option<&str> {
        self.metadata
            .as_ref()
            .and_then(|meta| meta.plugin_root.as_deref())
            .map(str::trim)
            .filter(|root| !root.is_empty())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceEntry {
    pub name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub author: Option<AuthorField>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub install_count: Option<u64>,
    #[serde(default)]
    pub strict: Option<bool>,
    pub source: MarketplaceSource,
    #[serde(default)]
    pub skills: Option<PathOrPaths>,
    #[serde(default)]
    pub commands: Option<PathOrPaths>,
    #[serde(default)]
    pub agents: Option<PathOrPaths>,
    #[serde(default)]
    pub hooks: Option<HooksDeclaration>,
    #[serde(default)]
    pub mcp_servers: Option<McpDeclaration>,
    #[serde(default)]
    pub lsp_servers: Option<LspDeclaration>,
}

impl MarketplaceEntry {
    pub fn has_components(&self) -> bool {
        self.skills.is_some()
            || self.commands.is_some()
            || self.agents.is_some()
            || self.hooks.is_some()
            || self.mcp_servers.is_some()
            || self.lsp_servers.is_some()
    }

    pub fn all_tags(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for tag in self.tags.iter().chain(&self.keywords) {
            let trimmed = tag.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                out.push(trimmed.to_owned());
            }
        }
        out
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum MarketplaceSource {
    RelativePath(String),
    Descriptor(Box<MarketplaceSourceDescriptor>),
}

impl MarketplaceSource {
    pub fn display(&self) -> String {
        match self {
            Self::RelativePath(path) => path.clone(),
            Self::Descriptor(desc) => {
                if let Some(repo) = &desc.repo {
                    match &desc.path {
                        Some(path) => format!("{repo} ({path})"),
                        None => repo.clone(),
                    }
                } else if let Some(url) = &desc.url {
                    match &desc.path {
                        Some(path) => format!("{url} ({path})"),
                        None => url.clone(),
                    }
                } else if let Some(path) = &desc.path {
                    format!("{}: {path}", desc.source)
                } else if let Some(pkg) = &desc.package {
                    format!("{}: {pkg}", desc.source)
                } else if let Some(cmd) = &desc.command {
                    format!("command: {cmd}")
                } else {
                    desc.source.clone()
                }
            }
        }
    }

    pub fn unsupported_reason(&self) -> Option<String> {
        match self {
            Self::RelativePath(_) => None,
            Self::Descriptor(desc) => match desc.source.as_str() {
                "github" | "url" | "git-subdir" | "directory" => None,
                "command" => {
                    Some("command-based plugin sources are not supported in pp".to_owned())
                }
                "npm" => Some("npm package plugin sources are not yet supported in pp".to_owned()),
                "pip" => Some("pip package plugin sources are not yet supported in pp".to_owned()),
                other => Some(format!("unsupported marketplace source `{other}`")),
            },
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct MarketplaceSourceDescriptor {
    pub source: String,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default, rename = "ref")]
    pub git_ref: Option<String>,
    #[serde(default)]
    pub sha: Option<String>,
    #[serde(default)]
    pub package: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub registry: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PluginHookSource {
    File(PathBuf),
    Inline(Value),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PluginMcpSource {
    File(PathBuf),
    Inline(Value),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PluginLspSource {
    File(PathBuf),
    Inline(Value),
}

/// Discovered component names and counts inside a plugin directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginComponents {
    pub skills: Vec<String>,
    pub commands: Vec<String>,
    pub agents: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub lsp_servers: Vec<String>,
    pub hook_events: Vec<String>,
    pub hook_count: usize,
}

/// Human-readable summary presented before confirming an installation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginInstallSummary {
    pub name: String,
    pub marketplace: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    pub skills_count: usize,
    pub commands_count: usize,
    pub agents_count: usize,
    pub hook_commands: Vec<(String, String)>,
    pub mcp_servers: Vec<String>,
    pub lsp_servers: Vec<String>,
}

pub(crate) fn validate_plugin_name(name: &str) -> Result<()> {
    let trimmed = name.trim();
    ensure!(
        !trimmed.is_empty()
            && trimmed == name
            && !matches!(name, "." | "..")
            && !name.starts_with('.')
            && !name.ends_with('.')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            && !name.contains(".."),
        "invalid plugin or marketplace name `{name}`"
    );
    Ok(())
}

/// Expands `${PP_PLUGIN_ROOT}` (and third-party `${CLAUDE_PLUGIN_ROOT}` compatibility placeholders) inside a string.
pub fn expand_plugin_vars(text: &str, plugin_root: &Path) -> String {
    let root = plugin_root.to_string_lossy();
    text.replace("${PP_PLUGIN_ROOT}", &root)
        .replace("${CLAUDE_PLUGIN_ROOT}", &root)
}

/// Expands `${PP_SKILL_DIR}` (and third-party `${CLAUDE_SKILL_DIR}` compatibility placeholders)
/// inside skill content, plus plugin root placeholders when the skill comes from a plugin.
pub fn expand_skill_vars(text: &str, skill_dir: &Path, plugin_root: Option<&Path>) -> String {
    let dir = skill_dir.to_string_lossy();
    let expanded = text
        .replace("${PP_SKILL_DIR}", &dir)
        .replace("${CLAUDE_SKILL_DIR}", &dir);
    match plugin_root {
        Some(root) => expand_plugin_vars(&expanded, root),
        None => expanded,
    }
}

fn expand_json_vars(value: &mut Value, plugin_root: &Path) {
    match value {
        Value::String(text) => *text = expand_plugin_vars(text, plugin_root),
        Value::Array(items) => {
            for item in items {
                expand_json_vars(item, plugin_root);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                expand_json_vars(item, plugin_root);
            }
        }
        _ => {}
    }
}

/// Strict JSON parser that rejects duplicate object keys so configuration tampering is caught early.
pub(crate) fn parse_json_strict(text: &str, label: &str) -> Result<Value> {
    pp_core::strict_json::parse_value(text)
        .map_err(|_| anyhow::anyhow!("Invalid {label}: check JSON syntax and duplicate keys"))
}

/// Resolves a manifest-relative subpath, ensuring it stays within `canonical_root`.
pub(crate) fn resolve_contained_path(canonical_root: &Path, raw: &str) -> Result<PathBuf> {
    ensure!(!raw.contains('\0'), "plugin path must not contain NUL");
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "plugin path must not be blank");
    let rel = Path::new(trimmed);
    ensure!(
        !rel.is_absolute()
            && !rel.components().any(|component| matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )),
        "plugin path `{raw}` must stay within the plugin root"
    );
    let candidate = canonical_root.join(rel);
    if candidate.exists() {
        let resolved = fs::canonicalize(&candidate)
            .with_context(|| format!("resolving plugin path {}", candidate.display()))?;
        ensure!(
            resolved.starts_with(canonical_root),
            "plugin path `{raw}` escapes the plugin root"
        );
        Ok(resolved)
    } else {
        Ok(candidate)
    }
}

pub(crate) fn read_plugin_manifest(root: &Path) -> Result<(PathBuf, PluginManifest)> {
    let canonical_root = fs::canonicalize(root)
        .with_context(|| format!("accessing plugin directory {}", root.display()))?;
    ensure!(
        canonical_root.is_dir(),
        "plugin root `{}` is not a directory",
        root.display()
    );
    let manifest_path = canonical_root.join(".claude-plugin/plugin.json");
    let text = fs::read_to_string(&manifest_path)
        .with_context(|| format!("reading {}", manifest_path.display()))?;
    let value = parse_json_strict(&text, "plugin.json")?;
    let manifest: PluginManifest =
        serde_json::from_value(value).context("invalid .claude-plugin/plugin.json fields")?;
    validate_plugin_name(&manifest.name)?;
    Ok((canonical_root, manifest))
}

pub(crate) fn read_marketplace_manifest(root: &Path) -> Result<MarketplaceManifest> {
    let manifest_path = root.join(".claude-plugin/marketplace.json");
    let text = fs::read_to_string(&manifest_path)
        .with_context(|| format!("reading {}", manifest_path.display()))?;
    parse_marketplace_manifest_str(&text)
}

pub(crate) fn parse_marketplace_manifest_str(text: &str) -> Result<MarketplaceManifest> {
    let value = parse_json_strict(text, "marketplace.json")?;
    let manifest: MarketplaceManifest =
        serde_json::from_value(value).context("invalid .claude-plugin/marketplace.json fields")?;
    validate_plugin_name(&manifest.name)?;
    for entry in &manifest.plugins {
        validate_plugin_name(&entry.name)?;
    }
    Ok(manifest)
}

fn has_default_component_dirs(plugin_dir: &Path) -> bool {
    plugin_dir.join("skills").is_dir()
        || plugin_dir.join("commands").is_dir()
        || plugin_dir.join("agents").is_dir()
        || plugin_dir.join("hooks/hooks.json").is_file()
        || plugin_dir.join(".mcp.json").is_file()
        || plugin_dir.join(".lsp.json").is_file()
}

fn merge_path_or_paths(existing: Option<&Value>, incoming: &PathOrPaths) -> Value {
    let mut merged = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(val) = existing
        && let Ok(parsed) = serde_json::from_value::<PathOrPaths>(val.clone())
    {
        for item in parsed.as_slice() {
            if seen.insert(item.to_owned()) {
                merged.push(item.to_owned());
            }
        }
    }
    for item in incoming.as_slice() {
        if seen.insert(item.to_owned()) {
            merged.push(item.to_owned());
        }
    }
    Value::Array(merged.into_iter().map(Value::String).collect())
}

/// Synthesizes or merges marketplace entry declarations into a staged plugin's `.claude-plugin/plugin.json`.
pub(crate) fn materialize_marketplace_manifest(
    plugin_dir: &Path,
    entry: &MarketplaceEntry,
) -> Result<()> {
    let manifest_dir = plugin_dir.join(".claude-plugin");
    let manifest_path = manifest_dir.join("plugin.json");
    let strict_false = entry.strict == Some(false);

    let mut obj = if manifest_path.is_file() {
        let text = fs::read_to_string(&manifest_path)
            .with_context(|| format!("reading {}", manifest_path.display()))?;
        let Value::Object(map) = parse_json_strict(&text, "plugin.json")? else {
            bail!("invalid .claude-plugin/plugin.json: expected JSON object");
        };
        map
    } else {
        ensure!(
            entry.strict != Some(true),
            "plugin `{}` requires .claude-plugin/plugin.json (strict: true)",
            entry.name
        );
        ensure!(
            strict_false || entry.has_components() || has_default_component_dirs(plugin_dir),
            "plugin `{}` does not contain .claude-plugin/plugin.json",
            entry.name
        );
        fs::create_dir_all(&manifest_dir)
            .with_context(|| format!("creating {}", manifest_dir.display()))?;
        serde_json::Map::new()
    };

    if !obj.contains_key("name") {
        obj.insert("name".to_owned(), Value::String(entry.name.clone()));
    }
    if let Some(display_name) = &entry.display_name
        && (!obj.contains_key("displayName") || strict_false)
    {
        obj.insert(
            "displayName".to_owned(),
            Value::String(display_name.clone()),
        );
    }
    if let Some(version) = &entry.version
        && (!obj.contains_key("version") || strict_false)
    {
        obj.insert("version".to_owned(), Value::String(version.clone()));
    }
    if let Some(description) = &entry.description
        && (!obj.contains_key("description") || strict_false)
    {
        obj.insert("description".to_owned(), Value::String(description.clone()));
    }
    if let Some(author) = &entry.author
        && (!obj.contains_key("author") || strict_false)
        && let Ok(val) = serde_json::to_value(author)
    {
        obj.insert("author".to_owned(), val);
    }
    if let Some(homepage) = &entry.homepage
        && (!obj.contains_key("homepage") || strict_false)
    {
        obj.insert("homepage".to_owned(), Value::String(homepage.clone()));
    }

    if let Some(skills) = &entry.skills {
        let value = if strict_false {
            serde_json::to_value(skills)?
        } else {
            merge_path_or_paths(obj.get("skills"), skills)
        };
        obj.insert("skills".to_owned(), value);
    }
    if let Some(commands) = &entry.commands {
        let value = if strict_false {
            serde_json::to_value(commands)?
        } else {
            merge_path_or_paths(obj.get("commands"), commands)
        };
        obj.insert("commands".to_owned(), value);
    }
    if let Some(agents) = &entry.agents {
        let value = if strict_false {
            serde_json::to_value(agents)?
        } else {
            merge_path_or_paths(obj.get("agents"), agents)
        };
        obj.insert("agents".to_owned(), value);
    }
    if let Some(hooks) = &entry.hooks
        && (!obj.contains_key("hooks") || strict_false)
    {
        obj.insert("hooks".to_owned(), serde_json::to_value(hooks)?);
    }
    if let Some(mcp_servers) = &entry.mcp_servers
        && (!obj.contains_key("mcpServers") || strict_false)
    {
        obj.insert("mcpServers".to_owned(), serde_json::to_value(mcp_servers)?);
    }
    if let Some(lsp_servers) = &entry.lsp_servers
        && (!obj.contains_key("lspServers") || strict_false)
    {
        obj.insert("lspServers".to_owned(), serde_json::to_value(lsp_servers)?);
    }

    let encoded = serde_json::to_vec_pretty(&Value::Object(obj))
        .context("serializing materialized plugin.json")?;
    fs::write(&manifest_path, [encoded, b"\n".to_vec()].concat())
        .with_context(|| format!("writing {}", manifest_path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_plugin_name;

    #[test]
    fn validate_plugin_name_rejects_dot_and_boundary_dots() {
        for bad in ["", ".", "..", ".hidden", "trail.", "a..b", "a/b", " spaced"] {
            assert!(
                validate_plugin_name(bad).is_err(),
                "expected err for `{bad}`"
            );
        }
        for good in ["demo", "my-plugin", "my_plugin", "v1.2.3"] {
            assert!(
                validate_plugin_name(good).is_ok(),
                "expected ok for `{good}`"
            );
        }
    }
}
