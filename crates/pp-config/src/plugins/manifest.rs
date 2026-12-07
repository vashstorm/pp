//! Strict manifest parsing (`.claude-plugin/plugin.json`, `marketplace.json`, `hooks.json`, `.mcp.json`)
//! and plugin component discovery.

use crate::config::{HookEvent, HooksSettings};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

use super::{LoadedPlugin, PluginOrigin, PluginRecord};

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
    struct StrictValue(Value);

    impl<'de> Deserialize<'de> for StrictValue {
        fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            use serde::de::{self, MapAccess, SeqAccess, Visitor};
            use std::fmt;

            struct ValueVisitor;

            impl<'de> Visitor<'de> for ValueVisitor {
                type Value = StrictValue;

                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("a JSON value without duplicate keys")
                }

                fn visit_bool<E>(self, v: bool) -> std::result::Result<Self::Value, E> {
                    Ok(StrictValue(Value::Bool(v)))
                }

                fn visit_i64<E>(self, v: i64) -> std::result::Result<Self::Value, E> {
                    Ok(StrictValue(Value::Number(v.into())))
                }

                fn visit_u64<E>(self, v: u64) -> std::result::Result<Self::Value, E> {
                    Ok(StrictValue(Value::Number(v.into())))
                }

                fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Self::Value, E> {
                    serde_json::Number::from_f64(v)
                        .map(|n| StrictValue(Value::Number(n)))
                        .ok_or_else(|| E::custom("non-finite number"))
                }

                fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Self::Value, E> {
                    Ok(StrictValue(Value::String(v.to_owned())))
                }

                fn visit_string<E>(self, v: String) -> std::result::Result<Self::Value, E> {
                    Ok(StrictValue(Value::String(v)))
                }

                fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
                    Ok(StrictValue(Value::Null))
                }

                fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
                    Ok(StrictValue(Value::Null))
                }

                fn visit_some<D2: serde::Deserializer<'de>>(
                    self,
                    deserializer: D2,
                ) -> std::result::Result<Self::Value, D2::Error> {
                    StrictValue::deserialize(deserializer)
                }

                fn visit_seq<A: SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> std::result::Result<Self::Value, A::Error> {
                    let mut items = Vec::new();
                    while let Some(item) = seq.next_element::<StrictValue>()? {
                        items.push(item.0);
                    }
                    Ok(StrictValue(Value::Array(items)))
                }

                fn visit_map<A: MapAccess<'de>>(
                    self,
                    mut map: A,
                ) -> std::result::Result<Self::Value, A::Error> {
                    let mut entries = serde_json::Map::new();
                    while let Some(key) = map.next_key::<String>()? {
                        if entries.contains_key(&key) {
                            return Err(de::Error::custom("duplicate key"));
                        }
                        entries.insert(key, map.next_value::<StrictValue>()?.0);
                    }
                    Ok(StrictValue(Value::Object(entries)))
                }
            }

            deserializer.deserialize_any(ValueVisitor)
        }
    }

    serde_json::from_str::<StrictValue>(text)
        .map(|wrapped| wrapped.0)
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

pub(crate) fn inspect_plugin_dir(
    root: &Path,
    marketplace: Option<String>,
    enabled: bool,
) -> Result<LoadedPlugin> {
    let (canonical_root, manifest) = read_plugin_manifest(root)?;
    let mut diagnostics = Vec::new();

    let mut resolve_list = |declared: Option<&PathOrPaths>, default_rel: &str| -> Vec<PathBuf> {
        let mut seen_paths = BTreeSet::new();
        let mut out = Vec::new();
        let mut push_unique =
            |raw: &str, required: bool| match resolve_contained_path(&canonical_root, raw) {
                Ok(path) if path.exists() => {
                    if seen_paths.insert(path.clone()) {
                        out.push(path);
                    }
                }
                Ok(_) if required => {
                    diagnostics.push(format!(
                        "plugin `{}`: declared path `{raw}` does not exist",
                        manifest.name
                    ));
                }
                Ok(_) => {}
                Err(error) => diagnostics.push(format!("plugin `{}`: {error:#}", manifest.name)),
            };
        if let Some(paths) = declared {
            for raw in paths.as_slice() {
                push_unique(raw, true);
            }
        }
        push_unique(default_rel, false);
        out
    };

    let skill_dirs = resolve_list(manifest.skills.as_ref(), "skills");
    let command_paths = resolve_list(manifest.commands.as_ref(), "commands");
    let agent_paths = resolve_list(manifest.agents.as_ref(), "agents");

    let mut hook_sources = Vec::new();
    let mut seen_hook_files = BTreeSet::new();
    let mut inline_hooks = None;
    {
        let mut push_hook_file =
            |raw: &str, required: bool| match resolve_contained_path(&canonical_root, raw) {
                Ok(path) if path.is_file() => {
                    if seen_hook_files.insert(path.clone()) {
                        hook_sources.push(PluginHookSource::File(path));
                    }
                }
                Ok(_) if required => diagnostics.push(format!(
                    "plugin `{}`: hook file `{raw}` does not exist",
                    manifest.name
                )),
                Ok(_) => {}
                Err(error) => diagnostics.push(format!("plugin `{}`: {error:#}", manifest.name)),
            };
        match &manifest.hooks {
            Some(HooksDeclaration::Path(raw)) => push_hook_file(raw, true),
            Some(HooksDeclaration::Paths(list)) => {
                for raw in list {
                    push_hook_file(raw, true);
                }
            }
            Some(HooksDeclaration::Inline(value)) => {
                inline_hooks = Some(PluginHookSource::Inline(value.clone()));
            }
            None => {}
        }
        push_hook_file("hooks/hooks.json", false);
    }
    if let Some(inline) = inline_hooks {
        hook_sources.push(inline);
    }

    let mut mcp_sources = Vec::new();
    let mut seen_mcp_files = BTreeSet::new();
    let mut inline_mcp = None;
    {
        let mut push_mcp_file =
            |raw: &str, required: bool| match resolve_contained_path(&canonical_root, raw) {
                Ok(path) if path.is_file() => {
                    if seen_mcp_files.insert(path.clone()) {
                        mcp_sources.push(PluginMcpSource::File(path));
                    }
                }
                Ok(_) if required => diagnostics.push(format!(
                    "plugin `{}`: MCP config `{raw}` does not exist",
                    manifest.name
                )),
                Ok(_) => {}
                Err(error) => diagnostics.push(format!("plugin `{}`: {error:#}", manifest.name)),
            };
        match &manifest.mcp_servers {
            Some(McpDeclaration::Path(raw)) => push_mcp_file(raw, true),
            Some(McpDeclaration::Paths(list)) => {
                for raw in list {
                    push_mcp_file(raw, true);
                }
            }
            Some(McpDeclaration::Inline(value)) => {
                inline_mcp = Some(PluginMcpSource::Inline(value.clone()));
            }
            None => {}
        }
        push_mcp_file(".mcp.json", false);
    }
    if let Some(inline) = inline_mcp {
        mcp_sources.push(inline);
    }

    let mut lsp_sources = Vec::new();
    let mut seen_lsp_files = BTreeSet::new();
    let mut inline_lsp = None;
    {
        let mut push_lsp_file =
            |raw: &str, required: bool| match resolve_contained_path(&canonical_root, raw) {
                Ok(path) if path.is_file() => {
                    if seen_lsp_files.insert(path.clone()) {
                        lsp_sources.push(PluginLspSource::File(path));
                    }
                }
                Ok(_) if required => diagnostics.push(format!(
                    "plugin `{}`: LSP config `{raw}` does not exist",
                    manifest.name
                )),
                Ok(_) => {}
                Err(error) => diagnostics.push(format!("plugin `{}`: {error:#}", manifest.name)),
            };
        match &manifest.lsp_servers {
            Some(LspDeclaration::Path(raw)) => push_lsp_file(raw, true),
            Some(LspDeclaration::Paths(list)) => {
                for raw in list {
                    push_lsp_file(raw, true);
                }
            }
            Some(LspDeclaration::Inline(value)) => {
                inline_lsp = Some(PluginLspSource::Inline(value.clone()));
            }
            None => {}
        }
        push_lsp_file(".lsp.json", false);
    }
    if let Some(inline) = inline_lsp {
        lsp_sources.push(inline);
    }

    let mut loaded = LoadedPlugin {
        name: manifest.name,
        display_name: manifest.display_name,
        version: manifest.version,
        description: manifest.description,
        author: manifest.author.map(|a| a.name().to_owned()),
        homepage: manifest.homepage,
        marketplace,
        origin: PluginOrigin::Installed,
        root: canonical_root,
        enabled,
        skill_dirs,
        command_paths,
        agent_paths,
        hook_sources,
        mcp_sources,
        lsp_sources,
        components: PluginComponents::default(),
        diagnostics,
    };
    loaded.components = collect_components(&loaded);
    Ok(loaded)
}

pub(crate) fn load_installed_plugin(record: &PluginRecord) -> Result<LoadedPlugin> {
    let mut loaded = inspect_plugin_dir(
        &record.install_path,
        record.marketplace.clone(),
        record.enabled,
    )?;
    ensure!(
        loaded.name == record.name,
        "installed plugin manifest name `{}` does not match registered `{}`",
        loaded.name,
        record.name
    );
    if loaded.version.is_none() {
        loaded.version = record.version.clone();
    }
    Ok(loaded)
}

/// Parses a Claude Code `hooks.json` object (supports both `{"hooks": {...}}` wrapper and direct event keys).
pub fn parse_plugin_hooks_value(value: &Value) -> Result<HooksSettings> {
    let object = value
        .as_object()
        .context("plugin hooks JSON must be a JSON object")?;
    let has_event_key = HookEvent::ALL
        .iter()
        .any(|event| object.contains_key(event.as_str()));
    let target = if !has_event_key
        && let Some(inner) = object.get("hooks")
        && inner.is_object()
    {
        inner
    } else {
        value
    };
    let settings: HooksSettings =
        serde_json::from_value(target.clone()).context("invalid plugin hooks structure")?;
    settings.validate()?;
    Ok(settings)
}

/// Reads and strictly parses a plugin `hooks.json` file.
pub fn read_plugin_hooks_json(path: &Path) -> Result<HooksSettings> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("reading plugin hooks {}", path.display()))?;
    let value = parse_json_strict(&text, "hooks.json")
        .with_context(|| format!("loading plugin hooks {}", path.display()))?;
    parse_plugin_hooks_value(&value)
        .with_context(|| format!("validating plugin hooks {}", path.display()))
}

/// Extracts `mcpServers` entries from a plugin's `.mcp.json` or inline declaration, expanding plugin root variables.
pub fn extract_mcp_servers_map(
    source: &PluginMcpSource,
    plugin_root: &Path,
) -> Result<BTreeMap<String, Value>> {
    let raw = match source {
        PluginMcpSource::File(path) => {
            let text = fs::read_to_string(path)
                .with_context(|| format!("reading plugin MCP config {}", path.display()))?;
            parse_json_strict(&text, ".mcp.json")?
        }
        PluginMcpSource::Inline(value) => value.clone(),
    };
    let map = match raw {
        Value::Object(mut obj) => {
            if let Some(Value::Object(nested)) = obj.remove("mcpServers") {
                nested
            } else {
                obj
            }
        }
        _ => bail!("plugin MCP config must be a JSON object"),
    };
    let mut result = BTreeMap::new();
    for (name, mut server) in map.into_iter() {
        expand_json_vars(&mut server, plugin_root);
        result.insert(name, server);
    }
    Ok(result)
}

fn frontmatter_name(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut yaml = String::new();
    let mut closed = false;
    for line in lines {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    if !closed {
        return None;
    }
    let value: serde_yaml::Value = serde_yaml::from_str(&yaml).ok()?;
    let name = value.get("name")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn push_unique_name(target: &mut Vec<String>, seen: &mut BTreeSet<String>, name: String) {
    if seen.insert(name.clone()) {
        target.push(name);
    }
}

fn collect_skill_names(dir: &Path, seen: &mut BTreeSet<String>, out: &mut Vec<String>) {
    if !dir.is_dir() {
        return;
    }
    let skill_md = dir.join("SKILL.md");
    if skill_md.is_file() {
        if let Some(name) = frontmatter_name(&skill_md) {
            push_unique_name(out, seen, name);
        }
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    children.sort();
    for path in children {
        if path.is_dir() {
            collect_skill_names(&path, seen, out);
        }
    }
}

fn collect_md_files(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_file()
            && path.extension().is_some_and(|ext| ext == "md")
            && !path
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
        {
            files.push(path.clone());
        } else if path.is_dir()
            && let Ok(entries) = fs::read_dir(path)
        {
            let mut children: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|child| {
                    child.is_file()
                        && child.extension().is_some_and(|ext| ext == "md")
                        && !child
                            .file_name()
                            .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
                })
                .collect();
            children.sort();
            files.extend(children);
        }
    }
    files
}

fn collect_components(loaded: &LoadedPlugin) -> PluginComponents {
    let mut skills = Vec::new();
    let mut seen_skills = BTreeSet::new();
    for dir in &loaded.skill_dirs {
        collect_skill_names(dir, &mut seen_skills, &mut skills);
    }

    let mut commands = Vec::new();
    let mut seen_commands = BTreeSet::new();
    for path in collect_md_files(&loaded.command_paths) {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && !stem.is_empty()
        {
            push_unique_name(&mut commands, &mut seen_commands, format!("/{stem}"));
        }
    }

    let mut agents = Vec::new();
    let mut seen_agents = BTreeSet::new();
    for path in collect_md_files(&loaded.agent_paths) {
        let name = frontmatter_name(&path).or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
        if let Some(name) = name {
            push_unique_name(&mut agents, &mut seen_agents, name);
        }
    }

    let mut hook_events = Vec::new();
    let mut seen_events = BTreeSet::new();
    let mut hook_count = 0;
    for source in &loaded.hook_sources {
        let parsed = match source {
            PluginHookSource::File(path) => read_plugin_hooks_json(path),
            PluginHookSource::Inline(value) => parse_plugin_hooks_value(value),
        };
        if let Ok(settings) = parsed {
            for event in HookEvent::ALL {
                for group in settings.groups(event) {
                    if !group.hooks.is_empty() {
                        hook_count += group.hooks.len();
                        push_unique_name(
                            &mut hook_events,
                            &mut seen_events,
                            event.as_str().to_owned(),
                        );
                    }
                }
            }
        }
    }

    let mut mcp_servers = Vec::new();
    let mut seen_mcp = BTreeSet::new();
    for source in &loaded.mcp_sources {
        if let Ok(map) = extract_mcp_servers_map(source, &loaded.root) {
            for name in map.into_keys() {
                push_unique_name(&mut mcp_servers, &mut seen_mcp, name);
            }
        }
    }

    let mut lsp_servers = Vec::new();
    let mut seen_lsp = BTreeSet::new();
    for source in &loaded.lsp_sources {
        if let Ok(names) = extract_lsp_server_names(source) {
            for name in names {
                push_unique_name(&mut lsp_servers, &mut seen_lsp, name);
            }
        }
    }

    PluginComponents {
        skills,
        commands,
        agents,
        mcp_servers,
        lsp_servers,
        hook_events,
        hook_count,
    }
}

fn extract_lsp_server_names(source: &PluginLspSource) -> Result<Vec<String>> {
    let raw = match source {
        PluginLspSource::File(path) => {
            let text = fs::read_to_string(path)
                .with_context(|| format!("reading plugin LSP config {}", path.display()))?;
            parse_json_strict(&text, ".lsp.json")?
        }
        PluginLspSource::Inline(value) => value.clone(),
    };
    let map = match raw {
        Value::Object(mut obj) => {
            if let Some(Value::Object(nested)) = obj.remove("lspServers") {
                nested
            } else {
                obj
            }
        }
        _ => bail!("plugin LSP config must be a JSON object"),
    };
    Ok(map.into_iter().map(|(name, _)| name).collect())
}

pub(crate) fn summarize_plugin(loaded: &LoadedPlugin, display_root: &Path) -> PluginInstallSummary {
    let mut hook_commands = Vec::new();
    for source in &loaded.hook_sources {
        let parsed = match source {
            PluginHookSource::File(path) => read_plugin_hooks_json(path),
            PluginHookSource::Inline(value) => parse_plugin_hooks_value(value),
        };
        if let Ok(settings) = parsed {
            for event in HookEvent::ALL {
                for group in settings.groups(event) {
                    for hook in &group.hooks {
                        hook_commands.push((
                            event.as_str().to_owned(),
                            expand_plugin_vars(&hook.command, display_root),
                        ));
                    }
                }
            }
        }
    }
    PluginInstallSummary {
        name: loaded.name.clone(),
        marketplace: loaded.marketplace.clone(),
        version: loaded.version.clone(),
        description: loaded.description.clone(),
        skills_count: loaded.components.skills.len(),
        commands_count: loaded.components.commands.len(),
        agents_count: loaded.components.agents.len(),
        hook_commands,
        mcp_servers: loaded.components.mcp_servers.clone(),
        lsp_servers: loaded.components.lsp_servers.clone(),
    }
}
