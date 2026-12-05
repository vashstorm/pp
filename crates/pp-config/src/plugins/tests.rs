use super::*;
use crate::config::{self, HookEvent};
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;

fn create_impeccable_fixture(root: &Path) -> PathBuf {
    let mkt = root.join("impeccable-repo");
    fs::create_dir_all(mkt.join(".claude-plugin")).unwrap();
    fs::write(
        mkt.join(".claude-plugin/marketplace.json"),
        json!({
            "name": "impeccable-mkt",
            "description": "Design skills marketplace",
            "plugins": [
                {
                    "name": "impeccable",
                    "description": "Frontend design workflow",
                    "version": "1.2.0",
                    "source": "./plugin"
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let plugin = mkt.join("plugin");
    fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
    fs::write(
        plugin.join(".claude-plugin/plugin.json"),
        json!({
            "name": "impeccable",
            "version": "1.2.0",
            "description": "Frontend design workflow"
        })
        .to_string(),
    )
    .unwrap();

    fs::create_dir_all(plugin.join("skills/impeccable/scripts")).unwrap();
    fs::write(
        plugin.join("skills/impeccable/SKILL.md"),
        "---\nname: impeccable\ndescription: Design craft\nuser-invocable: true\nargument-hint: \"[polish|audit] [target]\"\n---\n# Impeccable\n",
    )
    .unwrap();
    let script = plugin.join("skills/impeccable/scripts/impeccable");
    fs::write(&script, "#!/bin/sh\necho ok\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    fs::create_dir_all(plugin.join("agents")).unwrap();
    fs::write(
        plugin.join("agents/impeccable-finish-reviewer.md"),
        "---\nname: impeccable-finish-reviewer\ndescription: Read-only reviewer\ndisallowedTools: Write, Edit\nmodel: inherit\n---\nReview.\n",
    )
    .unwrap();

    fs::create_dir_all(plugin.join("hooks")).unwrap();
    fs::write(
        plugin.join("hooks/hooks.json"),
        json!({
            "hooks": {
                "SessionStart": [{
                    "hooks": [{
                        "type": "command",
                        "command": "\"${CLAUDE_PLUGIN_ROOT}/skills/impeccable/scripts/impeccable\" hook",
                        "timeout": 5,
                        "statusMessage": "Preparing design session"
                    }]
                }],
                "PostToolUse": [{
                    "matcher": "Edit|Write",
                    "hooks": [{
                        "type": "command",
                        "command": "\"${CLAUDE_PLUGIN_ROOT}/skills/impeccable/scripts/impeccable\" hook",
                        "statusMessage": "Checking UI changes"
                    }]
                }],
                "PreCompact": [{
                    "hooks": [{
                        "type": "command",
                        "command": "/bin/true"
                    }]
                }]
            }
        })
        .to_string(),
    )
    .unwrap();

    fs::write(
        plugin.join(".mcp.json"),
        json!({
            "mcpServers": {
                "preview": {
                    "command": "${CLAUDE_PLUGIN_ROOT}/skills/impeccable/scripts/impeccable",
                    "args": ["mcp"]
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    mkt
}

#[test]
fn plugin_manifest_hooks_and_path_containment() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_impeccable_fixture(dir.path());
    let plugin_dir = fixture.join("plugin");

    let loaded = manifest::inspect_plugin_dir(&plugin_dir, None, true).unwrap();
    assert_eq!(loaded.name, "impeccable");
    assert_eq!(loaded.skill_dirs.len(), 1);
    assert_eq!(loaded.agent_paths.len(), 1);
    assert_eq!(loaded.hook_sources.len(), 1);
    assert_eq!(loaded.mcp_sources.len(), 1);
    assert_eq!(loaded.components.skills, vec!["impeccable"]);
    assert_eq!(loaded.components.agents, vec!["impeccable-finish-reviewer"]);
    assert_eq!(loaded.components.mcp_servers, vec!["preview"]);
    assert_eq!(
        loaded.components.hook_events,
        vec!["SessionStart", "PostToolUse"]
    );
    assert_eq!(loaded.components.hook_count, 2);

    let hooks = match &loaded.hook_sources[0] {
        PluginHookSource::File(path) => read_plugin_hooks_json(path).unwrap(),
        PluginHookSource::Inline(_) => panic!("expected file hook source"),
    };
    assert_eq!(hooks.groups(HookEvent::SessionStart).len(), 1);
    assert_eq!(
        hooks.groups(HookEvent::SessionStart)[0].hooks[0]
            .status_message
            .as_deref(),
        Some("Preparing design session")
    );
    assert_eq!(hooks.groups(HookEvent::PostToolUse).len(), 1);

    // Path traversal in manifest must be rejected via diagnostics and not loaded.
    fs::write(
        plugin_dir.join(".claude-plugin/plugin.json"),
        json!({
            "name": "impeccable",
            "skills": ["../outside"]
        })
        .to_string(),
    )
    .unwrap();
    let traversed = manifest::inspect_plugin_dir(&plugin_dir, None, true).unwrap();
    assert!(
        traversed
            .diagnostics
            .iter()
            .any(|msg| msg.contains("must stay within"))
    );

    // Duplicate keys in hooks.json are rejected.
    let dup = dir.path().join("dup.json");
    fs::write(&dup, r#"{"hooks":{},"hooks":{}}"#).unwrap();
    assert!(read_plugin_hooks_json(&dup).is_err());
}

#[test]
fn plugin_lifecycle_and_skills_integration() {
    let home = tempfile::tempdir().unwrap();
    let global_dir = home.path().join(".pp/agent");
    let plugins_dir = home.path().join(".pp/plugins");
    let workspace = tempfile::tempdir().unwrap();
    let fixture = create_impeccable_fixture(home.path());
    let token = CancellationToken::new();

    let mut registry = PluginRegistry::from_dir(&plugins_dir);
    let mkt_name = registry
        .marketplace_add(fixture.to_str().unwrap(), &token)
        .unwrap();
    assert_eq!(mkt_name, "impeccable-mkt");
    assert_eq!(
        registry
            .list_marketplace_plugins(&mkt_name)
            .unwrap()
            .plugins
            .len(),
        1
    );
    assert_eq!(registry.marketplace_plugins().len(), 1);
    assert!(!registry.marketplace_plugins()[0].installed);

    let staged = registry
        .prepare_install("impeccable@impeccable-mkt", &token)
        .unwrap();
    assert_eq!(staged.summary.name, "impeccable");
    assert_eq!(staged.summary.skills_count, 1);
    assert_eq!(staged.summary.agents_count, 1);
    assert_eq!(staged.summary.hook_commands.len(), 2);
    assert_eq!(staged.summary.mcp_servers, vec!["preview"]);

    let installed = registry.commit_install(staged, &token).unwrap();
    assert!(installed.enabled);
    assert_eq!(installed.origin, PluginOrigin::Installed);
    assert_eq!(registry.marketplace_plugins().len(), 1);
    assert!(registry.marketplace_plugins()[0].installed);
    assert_eq!(
        fs::metadata(plugins_dir.join("plugins.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let script_mode = fs::metadata(installed.root.join("skills/impeccable/scripts/impeccable"))
        .unwrap()
        .permissions()
        .mode();
    assert_ne!(script_mode & 0o111, 0, "executable bit must be preserved");

    // Project skill + plugin skill + user-invocable flag.
    let project_skill = workspace.path().join(".pp/skills/proj-only/SKILL.md");
    fs::create_dir_all(project_skill.parent().unwrap()).unwrap();
    fs::write(
        &project_skill,
        "---\nname: proj-only\ndescription: Background rule\nuser-invocable: false\n---\nBody\n",
    )
    .unwrap();

    let settings = config::Settings::default();
    let skills = crate::skills::Skills::from_settings_with_context(
        &settings,
        &global_dir,
        Some(workspace.path()),
        Some(&registry),
    );
    assert_eq!(skills.entries.len(), 2);
    let invocable = skills.invocable_skills();
    assert_eq!(invocable.len(), 1);
    assert_eq!(invocable[0].name, "impeccable");
    assert_eq!(invocable[0].plugin_name.as_deref(), Some("impeccable"));
    assert_eq!(
        invocable[0].argument_hint.as_deref(),
        Some("[polish|audit] [target]")
    );
    assert!(skills.resolve_uri("skill://impeccable:impeccable").is_ok());

    // `preview_with_plugins` keeps plugin skills when adjusting sources.
    let previewed = skills
        .preview_with_plugins(&crate::skills::Selection::default(), Some(&registry))
        .unwrap();
    assert!(
        previewed
            .entries
            .iter()
            .any(|entry| entry.name == "impeccable"
                && entry.plugin_name.as_deref() == Some("impeccable"))
    );

    // `clear_disabled_skills` restores individually disabled plugin skills.
    fs::create_dir_all(&global_dir).unwrap();
    fs::write(
        global_dir.join("settings.yml"),
        "disabled_skills:\n  - impeccable\n  - keep-disabled\n",
    )
    .unwrap();
    crate::skills::clear_disabled_skills(
        &global_dir.join("settings.yml"),
        &installed.components.skills,
    )
    .unwrap();
    let updated_settings = config::read_settings(&global_dir.join("settings.yml")).unwrap();
    assert_eq!(updated_settings.disabled_skills, vec!["keep-disabled"]);

    // Disable hides skill/hook/mcp/agent sources without deleting files.
    registry.set_enabled("impeccable", false, &token).unwrap();
    assert!(registry.skill_roots().is_empty());
    assert!(registry.hook_sources().is_empty());
    assert!(registry.mcp_sources().is_empty());
    assert!(registry.agent_sources().is_empty());

    // Re-enable & update from marketplace.
    registry.set_enabled("impeccable", true, &token).unwrap();
    fs::write(
        fixture.join("plugin/.claude-plugin/plugin.json"),
        json!({
            "name": "impeccable",
            "version": "1.3.0",
            "description": "Updated workflow"
        })
        .to_string(),
    )
    .unwrap();
    let updated = registry.update(Some("impeccable"), &token).unwrap();
    assert_eq!(updated, vec!["impeccable"]);
    assert_eq!(registry.entries()[0].version.as_deref(), Some("1.3.0"));

    // Uninstall removes registry entry and directory.
    let root = registry.entries()[0].root.clone();
    registry.uninstall("impeccable", &token).unwrap();
    assert!(registry.entries().is_empty());
    assert!(!root.exists());
}

#[test]
fn local_directory_plugins_autodiscover_and_toggle_enabled_state() {
    let home = tempfile::tempdir().unwrap();
    let plugins_dir = home.path().join(".pp/plugins");
    let local_plugin = plugins_dir.join("local-pack");
    fs::create_dir_all(local_plugin.join(".claude-plugin")).unwrap();
    fs::create_dir_all(local_plugin.join("commands")).unwrap();
    fs::create_dir_all(local_plugin.join("skills/hello")).unwrap();
    fs::write(
        local_plugin.join(".claude-plugin/plugin.json"),
        json!({
            "name": "local-pack",
            "version": "0.1.0",
            "description": "Directly placed local plugin"
        })
        .to_string(),
    )
    .unwrap();
    fs::write(local_plugin.join("commands/ping.md"), "Ping $ARGUMENTS").unwrap();
    fs::write(
        local_plugin.join("skills/hello/SKILL.md"),
        "---\nname: hello\ndescription: Say hello\n---\nHello\n",
    )
    .unwrap();

    let token = CancellationToken::new();
    let mut registry = PluginRegistry::from_dir(&plugins_dir);
    assert_eq!(registry.entries().len(), 1);
    let entry = registry.plugin("local-pack").unwrap();
    assert_eq!(entry.origin, PluginOrigin::LocalDirectory);
    assert!(entry.enabled);
    assert_eq!(entry.components.commands, vec!["/ping"]);
    assert_eq!(entry.components.skills, vec!["hello"]);

    registry.set_enabled("local-pack", false, &token).unwrap();
    let reloaded = PluginRegistry::from_dir(&plugins_dir);
    assert!(!reloaded.plugin("local-pack").unwrap().enabled);
    assert!(reloaded.skill_roots().is_empty());
    assert!(reloaded.command_roots().is_empty());

    // Uninstalling or updating a directly placed directory plugin refuses without deleting it.
    assert!(registry.uninstall("local-pack", &token).is_err());
    assert!(registry.update(Some("local-pack"), &token).is_err());
    assert!(local_plugin.is_dir());

    registry.set_enabled("local-pack", true, &token).unwrap();
    assert!(registry.plugin("local-pack").unwrap().enabled);
    assert_eq!(registry.skill_roots().len(), 1);
    assert_eq!(registry.command_roots().len(), 1);
}

#[test]
fn reload_if_changed_detects_external_install_and_toggle() {
    let home = tempfile::tempdir().unwrap();
    let plugins_dir = home.path().join(".pp/plugins");
    let src = home.path().join("ext-plugin");
    fs::create_dir_all(src.join(".claude-plugin")).unwrap();
    fs::write(
        src.join(".claude-plugin/plugin.json"),
        json!({"name": "ext-plug", "version": "1.0.0"}).to_string(),
    )
    .unwrap();

    let token = CancellationToken::new();
    let mut viewer = PluginRegistry::from_dir(&plugins_dir);
    assert!(viewer.entries().is_empty());
    assert!(!viewer.reload_if_changed().unwrap());

    // Simulate an external `pp plugins install` writing to disk while `viewer` is already loaded.
    let mut installer = PluginRegistry::from_dir(&plugins_dir);
    installer.install(src.to_str().unwrap(), &token).unwrap();

    assert!(viewer.reload_if_changed().unwrap());
    assert_eq!(viewer.entries().len(), 1);
    assert_eq!(viewer.entries()[0].name, "ext-plug");
    assert!(!viewer.reload_if_changed().unwrap());

    // Uninstalling from a stale registry still reloads and removes the externally installed plugin.
    let mut stale = PluginRegistry::from_dir(&plugins_dir);
    installer.set_enabled("ext-plug", false, &token).unwrap();
    assert!(viewer.reload_if_changed().unwrap());
    assert!(!viewer.plugin("ext-plug").unwrap().enabled);
    stale.uninstall("ext-plug", &token).unwrap();
    assert!(viewer.reload_if_changed().unwrap());
    assert!(viewer.entries().is_empty());
}

#[test]
fn expand_skill_and_plugin_vars_prefers_pp_and_keeps_compat_placeholders() {
    let skill_dir = Path::new("/tmp/plug/skills/demo");
    let plugin_root = Path::new("/tmp/plug");
    assert_eq!(
        expand_skill_vars(
            "${PP_SKILL_DIR}/a ${CLAUDE_SKILL_DIR}/b ${PP_PLUGIN_ROOT}/c ${CLAUDE_PLUGIN_ROOT}/d",
            skill_dir,
            Some(plugin_root),
        ),
        "/tmp/plug/skills/demo/a /tmp/plug/skills/demo/b /tmp/plug/c /tmp/plug/d"
    );
    assert_eq!(
        expand_skill_vars(
            "${PP_SKILL_DIR}/a ${PP_PLUGIN_ROOT}/untouched",
            skill_dir,
            None,
        ),
        "/tmp/plug/skills/demo/a ${PP_PLUGIN_ROOT}/untouched"
    );
}
