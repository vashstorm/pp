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
pub enum HooksDeclaration {
    Path(String),
    Paths(Vec<String>),
    Inline(Value),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum McpDeclaration {
    Path(String),
    Paths(Vec<String>),
    Inline(Value),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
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
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceManifest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub plugins: Vec<MarketplaceEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceEntry {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    pub source: MarketplaceSource,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum MarketplaceSource {
    RelativePath(String),
    Descriptor(MarketplaceSourceDescriptor),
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
                } else {
                    desc.source.clone()
                }
            }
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

/// Discovered component names and counts inside a plugin directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginComponents {
    pub skills: Vec<String>,
    pub commands: Vec<String>,
    pub agents: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub hook_events: Vec<String>,
    pub hook_count: usize,
}

/// Human-readable summary presented before confirming an installation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginInstallSummary {
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub skills_count: usize,
    pub commands_count: usize,
    pub agents_count: usize,
    pub hook_commands: Vec<(String, String)>,
    pub mcp_servers: Vec<String>,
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
    let value = parse_json_strict(&text, "marketplace.json")?;
    let manifest: MarketplaceManifest =
        serde_json::from_value(value).context("invalid .claude-plugin/marketplace.json fields")?;
    validate_plugin_name(&manifest.name)?;
    for entry in &manifest.plugins {
        validate_plugin_name(&entry.name)?;
    }
    Ok(manifest)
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

    let mut loaded = LoadedPlugin {
        name: manifest.name,
        version: manifest.version,
        description: manifest.description,
        marketplace,
        origin: PluginOrigin::Installed,
        root: canonical_root,
        enabled,
        skill_dirs,
        command_paths,
        agent_paths,
        hook_sources,
        mcp_sources,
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

    PluginComponents {
        skills,
        commands,
        agents,
        mcp_servers,
        hook_events,
        hook_count,
    }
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
        version: loaded.version.clone(),
        description: loaded.description.clone(),
        skills_count: loaded.components.skills.len(),
        commands_count: loaded.components.commands.len(),
        agents_count: loaded.components.agents.len(),
        hook_commands,
        mcp_servers: loaded.components.mcp_servers.clone(),
    }
}
