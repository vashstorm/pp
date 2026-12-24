use super::*;

#[test]
fn slash_builtin_commands_parse_and_validate_usage() {
    use pp_config::config::{IconMode, Theme, ToolStyle};
    use pp_config::skills::SkillSource;
    let files = FileCommands::default();
    for (input, expected) in [
        (" /plan \t", PlanCommand::Toggle),
        ("/plan view", PlanCommand::View),
        (
            "/plan  investigate login flow  ",
            PlanCommand::Prompt("investigate login flow"),
        ),
        ("/plan\tview logs", PlanCommand::Prompt("view logs")),
        (
            "/plan first line\nsecond line",
            PlanCommand::Prompt("first line\nsecond line"),
        ),
        ("/plan new task", PlanCommand::Prompt("new task")),
        ("/plan off switch", PlanCommand::Prompt("off switch")),
    ] {
        assert_eq!(parse(input, &files).unwrap(), Some(Command::Plan(expected)));
    }
    for input in ["/plan new", "/plan off", " /plan new ", "/plan\toff"] {
        assert_eq!(
            parse(input, &files).unwrap_err().to_string(),
            "Use /plan to toggle; manage plans with /plan-list."
        );
    }
    for (input, command) in [
        ("!printf x", "printf x"),
        (" \t! printf 'x' | cat  \n", " printf 'x' | cat  \n"),
        ("!printf one\nprintf two\n", "printf one\nprintf two\n"),
        ("!!echo", "!echo"),
    ] {
        assert_eq!(parse(input, &files).unwrap(), Some(Command::Shell(command)));
    }
    for input in ["!", "  ! \n\t"] {
        assert_eq!(
            parse(input, &files).unwrap_err().to_string(),
            "usage: !command"
        );
    }
    assert_eq!(parse("text !echo", &files).unwrap(), None);
    assert_eq!(parse("/help\nextra", &files).unwrap(), None);

    for (input, expected) in [
        ("/skills", Command::Skills(SkillCommand::List)),
        ("/skills sources", Command::Skills(SkillCommand::Sources)),
        (
            "/skills sources enable claude",
            Command::Skills(SkillCommand::Source(SkillSource::Claude, true)),
        ),
        (
            "/skills sources\tdisable codex",
            Command::Skills(SkillCommand::Source(SkillSource::Codex, false)),
        ),
        (
            "/skills disable rust",
            Command::Skills(SkillCommand::Toggle("rust", false)),
        ),
        (
            "/skills enable sources",
            Command::Skills(SkillCommand::Toggle("sources", true)),
        ),
        ("/setting", Command::Setting(SettingTab::General)),
        (" /settings ", Command::Setting(SettingTab::General)),
        ("/config", Command::Setting(SettingTab::General)),
        ("/setting general", Command::Setting(SettingTab::General)),
        ("/config roles", Command::Setting(SettingTab::Roles)),
        ("/settings themes", Command::Setting(SettingTab::Themes)),
        ("/setting skills", Command::Setting(SettingTab::Skills)),
        ("/setting hooks", Command::Setting(SettingTab::Hooks)),
        ("/agents", Command::Agents),
        ("/tasks", Command::Tasks),
        (
            "/themes",
            Command::Themes(ThemeCommand {
                theme: None,
                icons: None,
                tools: None,
            }),
        ),
        (
            "/theme ascii tokyonight",
            Command::Themes(ThemeCommand {
                theme: Some(Theme::TokyoNight),
                icons: Some(IconMode::Ascii),
                tools: None,
            }),
        ),
        (
            "/theme unicode tokyonight",
            Command::Themes(ThemeCommand {
                theme: Some(Theme::TokyoNight),
                icons: Some(IconMode::Unicode),
                tools: None,
            }),
        ),
        (
            "/themes dracula nerd",
            Command::Themes(ThemeCommand {
                theme: Some(Theme::Dracula),
                icons: Some(IconMode::Nerd),
                tools: None,
            }),
        ),
        (
            "/themes unicode dracula ledger",
            Command::Themes(ThemeCommand {
                theme: Some(Theme::Dracula),
                icons: Some(IconMode::Unicode),
                tools: Some(ToolStyle::Ledger),
            }),
        ),
        (
            "/themes rail",
            Command::Themes(ThemeCommand {
                theme: None,
                icons: None,
                tools: Some(ToolStyle::Rail),
            }),
        ),
        (
            "/themes ascii dracula ledger",
            Command::Themes(ThemeCommand {
                theme: Some(Theme::Dracula),
                icons: Some(IconMode::Ascii),
                tools: Some(ToolStyle::Ledger),
            }),
        ),
        (" /help \n", Command::Help),
        (" /tips ", Command::Tips),
        (" /hooks ", Command::Hooks(hooks::Action::List)),
        ("/hooks list", Command::Hooks(hooks::Action::List)),
        (
            "/hooks disable 2",
            Command::Hooks(hooks::Action::Set {
                number: 2.try_into().unwrap(),
                enabled: false,
            }),
        ),
        (" /stats ", Command::Stats("")),
        (
            "/stats --port 0 --no-open",
            Command::Stats("--port 0 --no-open"),
        ),
        ("\t/new ", Command::New),
        (" /compact ", Command::Compact(None)),
        (
            "/compact keep the failing test details",
            Command::Compact(Some("keep the failing test details")),
        ),
        (
            "/compact keep:\n- auth bug\n- migration plan",
            Command::Compact(Some("keep:\n- auth bug\n- migration plan")),
        ),
        (
            "/btw what port does the server use?",
            Command::Btw("what port does the server use?"),
        ),
        (
            "/btw explain:\nline 1\nline 2",
            Command::Btw("explain:\nline 1\nline 2"),
        ),
        (" /copy ", Command::Copy(CopyMode::Response)),
        ("/copy response", Command::Copy(CopyMode::Response)),
        ("/copy code", Command::Copy(CopyMode::Code)),
        (" /rename ", Command::Rename(None)),
        (
            "/rename auth-refactor",
            Command::Rename(Some("auth-refactor")),
        ),
        ("/context", Command::Context),
        (" /ctx ", Command::Context),
        (
            " /init ",
            Command::Prompt(pp_tools::project_instructions::INIT_PROMPT.to_owned()),
        ),
        (" /simplify \t", Command::Prompt(simplify::prompt(""))),
        (
            "/simplify  focus on memory efficiency ",
            Command::Prompt(simplify::prompt("focus on memory efficiency")),
        ),
        (
            "/simplify focus on:\n- allocations\n- error handling",
            Command::Prompt(simplify::prompt(
                "focus on:\n- allocations\n- error handling",
            )),
        ),
        ("/resume", Command::Resume),
        ("/tree", Command::Tree),
        ("/plan-list", Command::PlanList),
        (" /plan-list ", Command::PlanList),
        (" /resume ", Command::Resume),
        ("/new", Command::New),
        ("/clear", Command::New),
        ("/quit", Command::Quit),
        ("/exit", Command::Quit),
        ("/model", Command::Model(None)),
        ("/models", Command::Model(None)),
        ("/models fixture/one", Command::Model(Some("fixture/one"))),
        (
            " /model  gateway/team/model with spaces  ",
            Command::Model(Some("gateway/team/model with spaces")),
        ),
        ("/", Command::Unknown),
        ("/bogus", Command::Unknown),
        ("/Help", Command::Unknown),
        ("/modelx", Command::Unknown),
        ("/task-test", Command::Unknown),
        ("/roles", Command::Unknown),
        ("/Roles", Command::Unknown),
        ("/Agents", Command::Unknown),
        ("/subagents", Command::Unknown),
        ("/Config", Command::Unknown),
    ] {
        assert_eq!(parse(input, &files).unwrap(), Some(expected), "{input}");
    }
    for mcp in [
        "/mcp",
        "/mcp help",
        "/mcp list",
        "/mcp reload",
        "/mcp enable context7",
        "/mcp disable context7",
        "/mcp reconnect context7",
    ] {
        assert!(
            matches!(parse(mcp, &files).unwrap(), Some(Command::Mcp(_))),
            "{mcp}"
        );
    }
    for invalid in [
        "/skills sources enable",
        "/skills sources toggle claude",
        "/skills sources enable unknown",
        "/skills sources enable claude extra",
        "/settings unknown",
        "/config general extra",
        "/agents extra",
        "/tasks extra",
        "/themes unknown",
        "/themes ascii nerd",
        "/themes nord dracula",
        "/themes rail slab",
        "/themes ascii tokyonight rail extra",
        "/mcp add",
        "/mcp test x",
        "/mcp list x",
        "/mcp enable",
        "/mcp enable a b",
        "/hooks extra",
        "/hooks enable 0",
        "/hooks disable",
        "/hooks disable 1 extra",
    ] {
        assert!(parse(invalid, &files).is_err(), "{invalid}");
    }
    assert_eq!(
        parse("/setting unknown", &files).unwrap_err().to_string(),
        "usage: /setting [general|roles|themes|skills|hooks]"
    );
    for non_cmd in [
        "",
        "  ",
        "task",
        "/model\nother",
        "/resume\nsession-id",
        "/resume\r\nextra",
        "/help\r\ncode",
        "text /quit",
    ] {
        assert_eq!(parse(non_cmd, &files).unwrap(), None, "{non_cmd}");
    }
    for (command, usage) in [
        ("/tips", "/tips"),
        ("/new", "/new"),
        ("/clear", "/new"),
        ("/init", "/init"),
        ("/resume", "/resume"),
        ("/tree", "/tree"),
        ("/quit", "/quit"),
        ("/exit", "/quit"),
        ("/plan-list", "/plan-list"),
        #[cfg(debug_assertions)]
        ("/test-permission", "/test-permission"),
    ] {
        assert_eq!(
            parse(&format!("{command} extra"), &files)
                .unwrap_err()
                .to_string(),
            format!("usage: {usage}")
        );
    }
    for (bad, expected) in [
        ("/btw", "usage: /btw <question>"),
        ("/btw   ", "usage: /btw <question>"),
        ("/copy invalid", "usage: /copy [code]"),
        ("/copy code extra", "usage: /copy [code]"),
    ] {
        assert_eq!(parse(bad, &files).unwrap_err().to_string(), expected);
    }
    assert_eq!(
        parse("/help model", &files).unwrap(),
        Some(Command::HelpTopic("model"))
    );
    assert_eq!(parse("/doctor", &files).unwrap(), Some(Command::Doctor));
    assert!(parse("/doctor extra", &files).is_err());
    assert!(
        help_topic_missing_message("modle", &files, &[]).contains("Did you mean /model?"),
        "expected typo suggestion for /help modle"
    );
    assert_eq!(parse("/history", &files).unwrap(), Some(Command::History));
}

#[test]
fn copy_extract_code_blocks_and_payload_selection() {
    let markdown = "\
Here is the fix:

```rust
fn main() {
    println!(\"hello\");
}
```

And a nested fence example:

````markdown
```sh
echo inner
```
````

~~~python
print(42)
~~~
";
    let blocks = extract_code_blocks(markdown);
    assert_eq!(
        blocks,
        vec![
            "fn main() {\n    println!(\"hello\");\n}",
            "```sh\necho inner\n```",
            "print(42)",
        ]
    );
    let (joined, count) = select_copy_payload(CopyMode::Code, markdown).unwrap();
    assert_eq!(count, 3);
    assert!(joined.contains("println!(\"hello\");"));
    assert!(joined.contains("print(42)"));

    let (full, full_count) = select_copy_payload(CopyMode::Response, markdown).unwrap();
    assert_eq!(full_count, 0);
    assert_eq!(full, markdown);

    assert!(select_copy_payload(CopyMode::Code, "Plain answer with `inline` code only.").is_err());
}

/// The 16 embedded mock scenario command names: registered and parsed only in builds
/// with debug assertions.
const TEST_COMMAND_NAMES: [&str; 16] = [
    "/test-task",
    "/test-ui",
    "/test-tools",
    "/test-read",
    "/test-write",
    "/test-edit",
    "/test-rg",
    "/test-glob",
    "/test-bash",
    "/test-bash-task",
    "/test-eval-py",
    "/test-eval-js",
    "/test-wait",
    "/test-todo",
    "/test-ask",
    "/test-fail",
];

#[cfg(debug_assertions)]
#[test]
fn slash_debug_mock_and_web_search_commands_parse() {
    use pp_config::config::WebSearchProvider;

    let files = FileCommands::default();
    assert_eq!(MockTest::ALL.len(), TEST_COMMAND_NAMES.len());
    for test in MockTest::ALL {
        assert!(COMMANDS.iter().any(|spec| spec.name == test.name()));
        assert!(TEST_COMMAND_NAMES.contains(&test.name()));
        assert_eq!(
            parse(test.name(), &files).unwrap(),
            Some(Command::MockTest(test))
        );
        assert_eq!(
            parse(&format!("{} extra", test.name()), &files)
                .unwrap_err()
                .to_string(),
            format!("usage: {}", test.name())
        );
    }
    for (input, expected_provider, expected_queries) in [
        (
            "/test-web-search",
            None,
            vec![
                "site:news.ycombinator.com rust programming language",
                "site:github.com rust programming language",
            ],
        ),
        ("/test-web-search rust async", None, vec!["rust async"]),
        (
            "/test-web-search --provider duckduckgo",
            Some(WebSearchProvider::Duckduckgo),
            vec!["rust programming language"],
        ),
        (
            " /test-web-search --provider=SearXNG site:rust-lang.org ownership ",
            Some(WebSearchProvider::Searxng),
            vec!["site:rust-lang.org ownership"],
        ),
        (
            "/test-web-search -- --literal-query",
            None,
            vec!["--literal-query"],
        ),
    ] {
        assert_eq!(
            parse(input, &files).unwrap(),
            Some(Command::TestWebSearch(WebSearchTestCommand {
                provider: expected_provider,
                queries: expected_queries.into_iter().map(str::to_owned).collect(),
            })),
            "{input}"
        );
    }
    for invalid in [
        "/test-web-search --provider",
        "/test-web-search --provider=",
        "/test-web-search --provider brave rust",
        "/test-web-search --provider public --provider auto rust",
        "/test-web-search --unknown rust",
    ] {
        assert!(parse(invalid, &files).is_err(), "{invalid}");
    }
}

#[test]
fn slash_help_and_think_sandbox_dump_args() {
    let text = help(&FileCommands::default());
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.first().copied(), Some("Help:"));
    for title in [
        "Session & History",
        "Models & Thinking",
        "Workflow & Execution",
        "Settings & Extensions",
        "Bash Command Display",
    ] {
        assert!(lines.contains(&title), "missing section {title}\n{text}");
    }
    assert!(lines.iter().any(|line| {
        line.trim_start()
            .strip_prefix("and ")
            .is_some_and(|meaning| meaning.trim_start().starts_with("&& "))
    }));
    for name in TEST_COMMAND_NAMES
        .iter()
        .copied()
        .chain(["/test-web-search", "/test-permission"])
    {
        assert_eq!(
            lines
                .iter()
                .any(|line| line.starts_with("  ") && line[2..].starts_with(&format!("{name} "))),
            cfg!(debug_assertions),
            "{name}\n{text}"
        );
    }
    for name in [
        "/help",
        "/tips",
        "/setting",
        "/agents",
        "/tasks",
        "/simplify",
        "/plan-list",
        "/quit",
        "!command",
    ] {
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("  ") && line[2..].starts_with(&format!("{name} "))),
            "{name}\n{text}"
        );
    }
    for removed in ["/roles", "/Roles", "/subagents", "/config"] {
        assert!(
            !lines
                .iter()
                .any(|line| line.trim_start().starts_with(&format!("{removed} "))),
            "{removed}\n{text}"
        );
    }

    use pp_runtime::agent::DumpMode;
    let files = FileCommands::default();
    assert_eq!(parse("/think", &files).unwrap(), Some(Command::Think(None)));
    assert_eq!(
        parse("/effort ", &files).unwrap(),
        Some(Command::Think(None))
    );
    for name in ["/effort", "/think"] {
        for level in ["none", "default", "low", "medium", "high", "xhigh", "max"] {
            assert_eq!(
                parse(&format!(" {name} {level} "), &files).unwrap(),
                Some(Command::Think(Some(level.parse().unwrap())))
            );
        }
    }
    for input in [
        "/think HIGH",
        "/think low extra",
        "/think ultra",
        "/think null",
        "/effort HIGH",
        "/effort high extra",
    ] {
        assert!(parse(input, &files).is_err());
    }
    assert_eq!(parse("/pipes", &files).unwrap(), Some(Command::Unknown));
    assert_eq!(
        parse("/sandbox", &files).unwrap(),
        Some(Command::Sandbox(None))
    );
    for mode in ["auto", "workspace-write", "read-only", "off"] {
        assert_eq!(
            parse(&format!("/sandbox {mode}"), &files).unwrap(),
            Some(Command::Sandbox(Some(mode.parse().unwrap())))
        );
    }
    assert!(parse("/sandbox invalid", &files).is_err());
    assert!(parse("/sandbox off extra", &files).is_err());
    assert_eq!(
        parse("/dump all", &files).unwrap(),
        Some(Command::Dump(DumpMode::All))
    );
    assert_eq!(
        parse(" /dump  result ", &files).unwrap(),
        Some(Command::Dump(DumpMode::Result))
    );
    for invalid in ["/dump", "/dump invalid", "/dump all extra"] {
        assert_eq!(
            parse(invalid, &files).unwrap_err().to_string(),
            "usage: /dump <all|result>",
            "{invalid}"
        );
    }
}

#[test]
fn plugin_commands_skill_invocations_and_plugin_var_expansion() {
    use crate::commands::{PluginCommand, PluginTabArg, expand_prompt_command, parse_with_skills};
    use pp_config::plugins::PluginRegistry;
    use pp_config::skills::{InvocableSkill, Skills};

    let empty = FileCommands::default();
    assert_eq!(
        parse("/plugins", &empty).unwrap(),
        Some(Command::Plugin(PluginCommand::List))
    );
    assert_eq!(
        parse("/plugin", &empty).unwrap(),
        Some(Command::Plugin(PluginCommand::List))
    );
    assert_eq!(
        parse("/plugins discover", &empty).unwrap(),
        Some(Command::Plugin(PluginCommand::OpenTab(
            PluginTabArg::Discover
        )))
    );
    assert_eq!(
        parse("/plugins marketplaces", &empty).unwrap(),
        Some(Command::Plugin(PluginCommand::OpenTab(
            PluginTabArg::Marketplaces
        )))
    );
    assert_eq!(
        parse("/plugins marketplace auto-update official on", &empty).unwrap(),
        Some(Command::Plugin(PluginCommand::MarketplaceAutoUpdate {
            name: "official".into(),
            enabled: true,
        }))
    );
    assert_eq!(
        parse("/plugins install pbakaus/impeccable --yes", &empty).unwrap(),
        Some(Command::Plugin(PluginCommand::Install {
            target: "pbakaus/impeccable".into(),
            yes: true,
        }))
    );
    assert_eq!(
        parse("/plugin marketplace add /tmp/mkt", &empty).unwrap(),
        Some(Command::Plugin(PluginCommand::MarketplaceAdd(
            "/tmp/mkt".into()
        )))
    );
    assert!(parse("/plugins install", &empty).is_err());

    let temp = tempfile::tempdir().unwrap();
    let global_dir = temp.path().join("agent");
    let plugins_dir = temp.path().join("plugins");
    let cwd = temp.path().join("work");
    let plugin_src = temp.path().join("src-plugin");
    std::fs::create_dir_all(plugin_src.join(".claude-plugin")).unwrap();
    std::fs::create_dir_all(plugin_src.join("commands")).unwrap();
    std::fs::create_dir_all(plugin_src.join("skills/polish")).unwrap();
    std::fs::write(
        plugin_src.join(".claude-plugin/plugin.json"),
        r#"{"name":"impeccable","version":"1.0.0"}"#,
    )
    .unwrap();
    std::fs::write(
        plugin_src.join("commands/audit.md"),
        "---\ndescription: Run audit\n---\nRun ${CLAUDE_PLUGIN_ROOT}/bin/audit on $ARGUMENTS",
    )
    .unwrap();
    std::fs::write(
        plugin_src.join("skills/polish/SKILL.md"),
        "---\nname: polish\ndescription: Polish UI\nargument-hint: \"<target>\"\n---\nPolish body\n",
    )
    .unwrap();

    let mut reg = PluginRegistry::from_dir(&plugins_dir);
    let token = pp_core::cancellation::CancellationToken::new();
    let staged = reg
        .prepare_install(plugin_src.to_str().unwrap(), &token)
        .unwrap();
    reg.commit_install(staged, &token).unwrap();

    let files = FileCommands::from_sources(&global_dir, Some(&cwd), Some(&reg));
    let cmd = files
        .entries
        .iter()
        .find(|entry| entry.name == "/audit")
        .expect("plugin command loaded");
    assert_eq!(cmd.plugin_name.as_deref(), Some("impeccable"));
    assert!(help(&files).contains("Run audit [plugin:impeccable]"));
    let expanded = cmd.expand("button.tsx");
    assert!(
        !expanded.contains("${CLAUDE_PLUGIN_ROOT}")
            && expanded.contains("/bin/audit on button.tsx"),
        "{expanded}"
    );
    assert!(
        files
            .entries
            .iter()
            .any(|entry| entry.name == "/impeccable:audit")
    );

    let settings = pp_config::config::Settings::default();
    let loaded_skills =
        Skills::from_settings_with_context(&settings, &global_dir, Some(&cwd), Some(&reg));
    let invocable = loaded_skills.invocable_skills();
    assert_eq!(invocable.len(), 1);

    let parsed = parse_with_skills("/polish header", &files, &invocable).unwrap();
    match parsed {
        Some(Command::Prompt(prompt)) => {
            assert!(prompt.contains("skill://polish") && prompt.contains("Arguments: header"));
        }
        other => panic!("unexpected command: {other:?}"),
    }
    let namespaced = parse_with_skills("/impeccable:polish footer", &files, &invocable).unwrap();
    assert!(matches!(namespaced, Some(Command::Prompt(p)) if p.contains("Arguments: footer")));

    // FileCommand takes precedence over InvocableSkill with the same name.
    let shadowed_skills = vec![InvocableSkill {
        name: "audit".into(),
        description: "Skill audit".into(),
        uri: "skill://audit".into(),
        base_dir: temp.path().to_path_buf(),
        argument_hint: None,
        plugin_name: Some("impeccable".into()),
        plugin_root: None,
    }];
    match parse_with_skills("/audit target", &files, &shadowed_skills).unwrap() {
        Some(Command::Prompt(prompt)) => assert!(prompt.contains("/bin/audit on target")),
        other => panic!("expected file command precedence, got {other:?}"),
    }

    // `expand_prompt_command` expands known commands/skills and ignores built-ins/arbitrary paths.
    assert!(
        expand_prompt_command("/impeccable:polish nav", &files, &invocable)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        expand_prompt_command("/help", &files, &invocable).unwrap(),
        None
    );
    assert_eq!(
        expand_prompt_command("/simplify focus on reuse", &files, &invocable).unwrap(),
        None
    );
    assert_eq!(
        expand_prompt_command("/tmp/some/file.rs", &files, &invocable).unwrap(),
        None
    );

    // Built-in /simplify takes precedence over identically named file commands and skills,
    // appends optional focus text, and echoes the user's raw input in the TUI.
    let shadowed_files = FileCommands {
        entries: vec![FileCommand {
            name: "/simplify".into(),
            description: "Shadowed".into(),
            argument_hint: None,
            content: "Shadowed custom body".into(),
            plugin_name: None,
            plugin_root: None,
        }],
        diagnostics: Vec::new(),
    };
    let shadowed_simplify_skill = vec![InvocableSkill {
        name: "simplify".into(),
        description: "Shadowed skill".into(),
        uri: "skill://simplify".into(),
        base_dir: temp.path().to_path_buf(),
        argument_hint: None,
        plugin_name: None,
        plugin_root: None,
    }];
    let bare = parse_with_skills("/simplify", &shadowed_files, &shadowed_simplify_skill).unwrap();
    let focused = parse_with_skills(
        "/simplify focus on crates/pp-ui",
        &shadowed_files,
        &shadowed_simplify_skill,
    )
    .unwrap();
    match (bare, focused) {
        (Some(Command::Prompt(bare)), Some(Command::Prompt(focused))) => {
            assert!(!bare.contains("Shadowed"));
            assert!(!bare.contains("Additional User Focus"));
            assert!(focused.starts_with(&bare));
            assert!(focused.contains("focus on crates/pp-ui"));
            // Guard against accidental @-reference triggers inside the built-in prompt body.
            assert!(pp_runtime::user_input::references(&bare).is_empty());
        }
        other => panic!("expected built-in /simplify prompts, got {other:?}"),
    }
    for (input, expected) in [
        ("/init", true),
        (" /init ", true),
        ("/simplify", true),
        (" /simplify focus on tests", true),
        ("/simplify\nfocus line", true),
        ("/simplifyx", false),
        ("/audit", false),
        ("simplify", false),
    ] {
        assert_eq!(echoes_source(input), expected, "{input}");
    }
}

#[test]
fn command_specs_match_arg_hints_required_flags_and_alias_lookup() {
    for spec in COMMANDS {
        assert_eq!(
            spec.arg_hint.is_some(),
            spec.usage_args().is_some(),
            "{}: arg_hint must match whether usage accepts arguments",
            spec.name
        );
    }
    for (name, expected_required) in [
        ("/btw", true),
        ("/dump", true),
        ("/compact", false),
        ("/rename", false),
        ("/help", false),
        ("/permissions", false),
    ] {
        let spec = find_spec(name).unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(spec.requires_argument(), expected_required, "{name}");
    }
    for (alias, canonical) in [
        ("/models", "/model"),
        ("/think", "/effort"),
        ("/settings", "/setting"),
        ("/config", "/setting"),
        ("/theme", "/themes"),
        ("/plugin", "/plugins"),
    ] {
        assert_eq!(
            find_spec(alias).map(|spec| spec.name),
            Some(canonical),
            "{alias}"
        );
    }
    assert!(find_spec("/unknown-cmd").is_none());
}
