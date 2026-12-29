use crate::config::{HookEvent, HooksSettings};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use super::super::{LoadedPlugin, PluginOrigin, PluginRecord};
use super::{
    HooksDeclaration, LspDeclaration, McpDeclaration, PathOrPaths, PluginComponents,
    PluginHookSource, PluginInstallSummary, PluginLspSource, PluginMcpSource, expand_json_vars,
    expand_plugin_vars, parse_json_strict, read_plugin_manifest, resolve_contained_path,
};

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

/// Parses a plugin `hooks.json` object (supports both `{"hooks": {...}}` wrapper and direct event keys).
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
    let (yaml, _) = crate::yaml::split_frontmatter(&text).ok()??;
    let value: serde_yaml::Value = serde_yaml::from_str(yaml).ok()?;
    let name = value.get("name")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn push_unique_name(target: &mut Vec<String>, seen: &mut BTreeSet<String>, name: String) {
    if seen.insert(name.clone()) {
        target.push(name);
    }
}

const MAX_SKILL_SCAN_DEPTH: usize = 16;

fn collect_skill_names(dir: &Path, seen: &mut BTreeSet<String>, out: &mut Vec<String>) {
    let mut visited = std::collections::HashSet::new();
    collect_skill_names_inner(dir, 0, &mut visited, seen, out);
}

fn collect_skill_names_inner(
    dir: &Path,
    depth: usize,
    visited: &mut std::collections::HashSet<PathBuf>,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<String>,
) {
    if depth > MAX_SKILL_SCAN_DEPTH || !dir.is_dir() {
        return;
    }
    let Ok(canonical) = fs::canonicalize(dir) else {
        return;
    };
    if !visited.insert(canonical) {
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
            collect_skill_names_inner(&path, depth + 1, visited, seen, out);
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
