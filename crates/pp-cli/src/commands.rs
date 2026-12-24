#[cfg(debug_assertions)]
use pp_mock_ai::MockTest;
mod copy;
pub mod hooks;
mod permissions;
mod plugin;
mod simplify;
mod templates;
pub use copy::{CopyMode, extract_code_blocks, select_copy_payload};
pub use hooks::SUBCOMMANDS as HOOK_SUBCOMMANDS;
pub use permissions::{PermissionCommand, SUBCOMMANDS as PERMISSION_SUBCOMMANDS};
pub use plugin::{
    MARKETPLACE_SUBCOMMANDS as PLUGIN_MARKETPLACE_SUBCOMMANDS, PluginCommand, PluginTabArg,
    SUBCOMMANDS as PLUGIN_SUBCOMMANDS, subcommand_arg_hint as plugin_subcommand_arg_hint,
};
pub use templates::{FileCommand, FileCommands};

pub const PLAN_SUBCOMMANDS: &[(&str, &str)] = &[("view", "Inspect the current plan")];

pub const SKILL_SUBCOMMANDS: &[(&str, &str, Option<&str>)] = &[
    ("enable", "Enable a skill by name", Some("<NAME>")),
    ("disable", "Disable a skill by name", Some("<NAME>")),
    (
        "sources",
        "Inspect or toggle skill discovery sources",
        Some("[enable|disable claude|codex]"),
    ),
];

pub const SKILL_SOURCE_ACTIONS: &[(&str, &str, Option<&str>)] = &[
    ("enable", "Enable a skill source", Some("<claude|codex>")),
    ("disable", "Disable a skill source", Some("<claude|codex>")),
];

pub const STATS_OPTIONS: &[(&str, &str, Option<&str>)] = &[
    ("--host", "Bind address for the stats server", Some("<IP>")),
    ("--port", "Port for the stats server", Some("<PORT>")),
    (
        "--no-open",
        "Start the stats server without opening a browser",
        None,
    ),
];

use anyhow::{Context, Result, bail, ensure};
use pp_core::model::ThinkLevel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandCategory {
    Session,
    Model,
    Workflow,
    Config,
    #[cfg(debug_assertions)]
    Debug,
}

impl CommandCategory {
    pub const ALL: &[Self] = &[
        Self::Session,
        Self::Model,
        Self::Workflow,
        Self::Config,
        #[cfg(debug_assertions)]
        Self::Debug,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Session => "Session & History",
            Self::Model => "Models & Thinking",
            Self::Workflow => "Workflow & Execution",
            Self::Config => "Settings & Extensions",
            #[cfg(debug_assertions)]
            Self::Debug => "Debug Scenarios",
        }
    }
}

pub struct CommandSpec {
    pub name: &'static str,
    pub display_label: Option<&'static str>,
    pub aliases: &'static [&'static str],
    pub category: CommandCategory,
    pub arg_hint: Option<&'static str>,
    pub usage: &'static str,
    pub description: &'static str,
}

impl CommandSpec {
    pub const fn menu_label(&self) -> &'static str {
        match self.display_label {
            Some(label) => label,
            None => self.name,
        }
    }

    pub fn usage_args(&self) -> Option<&'static str> {
        self.usage.split_once(' ').map(|(_, args)| args)
    }

    pub fn requires_argument(&self) -> bool {
        self.usage_args().is_some_and(|args| args.starts_with('<'))
    }
}

pub fn find_spec(name: &str) -> Option<&'static CommandSpec> {
    let canonical = match name {
        "/models" => "/model",
        "/think" => "/effort",
        other => other,
    };
    COMMANDS
        .iter()
        .find(|spec| spec.name == canonical || spec.aliases.contains(&canonical))
}

pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "/mcp",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: Some("[subcommand]"),
        usage: "/mcp [list|enable <name>|disable <name>|reconnect <name>|reload|help]",
        description: "Manage MCP servers and connection state",
    },
    CommandSpec {
        name: "/setting",
        display_label: Some("/setting (config)"),
        aliases: &["/settings", "/config"],
        category: CommandCategory::Config,
        arg_hint: Some("[tab]"),
        usage: "/setting [general|roles|themes|skills|hooks]",
        description: "Open Settings TUI (/config, /settings)",
    },
    CommandSpec {
        name: "/setup",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: None,
        usage: "/setup",
        description: "Open the guided appearance setup",
    },
    CommandSpec {
        name: "/permissions",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Workflow,
        arg_hint: Some("[mode|rule]"),
        usage: "/permissions [plan|manual|acceptEdits|auto|fullAccess|rules|allow|prompt|deny|revoke]",
        description: "View or switch permissions, or manage saved rules",
    },
    CommandSpec {
        name: "/sandbox",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: Some("[mode]"),
        usage: "/sandbox [auto|workspace-write|read-only|off]",
        description: "Show sandbox status or override mode for this session",
    },
    CommandSpec {
        name: "/agents",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Model,
        arg_hint: None,
        usage: "/agents",
        description: "Configure model and effort for each model role (TUI)",
    },
    CommandSpec {
        name: "/tasks",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Workflow,
        arg_hint: None,
        usage: "/tasks",
        description: "View, follow up, and control subagents",
    },
    CommandSpec {
        name: "/help",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: Some("[command]"),
        usage: "/help [command]",
        description: "Show available commands or usage for one command",
    },
    CommandSpec {
        name: "/tips",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: None,
        usage: "/tips",
        description: "Show startup tips without recording session history",
    },
    CommandSpec {
        name: "/doctor",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: None,
        usage: "/doctor",
        description: "Check configuration, auth, sandbox, runtimes, and extensions",
    },
    CommandSpec {
        name: "/stats",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: Some("[options]"),
        usage: "/stats [--host IP] [--port PORT] [--no-open]",
        description: "Open the local statistics page (same as pp stats)",
    },
    CommandSpec {
        name: "/login",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: None,
        usage: "/login",
        description: "Log in to a subscription provider (TUI)",
    },
    CommandSpec {
        name: "/logout",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: None,
        usage: "/logout",
        description: "Remove saved subscription authorization (TUI)",
    },
    CommandSpec {
        name: "/model",
        display_label: None,
        aliases: &["/models"],
        category: CommandCategory::Model,
        arg_hint: Some("[provider/model]"),
        usage: "/model [provider/model]",
        description: "Select a model at the next safe boundary (/models)",
    },
    CommandSpec {
        name: "/new",
        display_label: Some("/new (clear)"),
        aliases: &["/clear"],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/new",
        description: "Reset the session, keeping the current model (/clear)",
    },
    CommandSpec {
        name: "/init",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/init",
        description: "Create or update project AGENTS.md using the current model",
    },
    CommandSpec {
        name: "/compact",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: Some("[focus]"),
        usage: "/compact [focus]",
        description: "Summarize older context, preserving recent exchanges and optional focus details",
    },
    CommandSpec {
        name: "/btw",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: Some("<question>"),
        usage: "/btw <question>",
        description: "Ask a side question without adding it to conversation history",
    },
    CommandSpec {
        name: "/copy",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: Some("[code]"),
        usage: "/copy [code]",
        description: "Copy the latest assistant response or fenced code blocks to clipboard",
    },
    CommandSpec {
        name: "/context",
        display_label: None,
        aliases: &["/ctx"],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/context",
        description: "Inspect session context usage breakdown and largest items (TUI)",
    },
    CommandSpec {
        name: "/dump",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: Some("<all|result>"),
        usage: "/dump <all|result>",
        description: "Dump session transcripts/request JSONL or main conclusion Markdown to /tmp",
    },
    CommandSpec {
        name: "/resume",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/resume",
        description: "List saved sessions and resume a conversation",
    },
    CommandSpec {
        name: "/rename",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: Some("[name]"),
        usage: "/rename [name]",
        description: "Show or set a custom name for the current session",
    },
    CommandSpec {
        name: "/effort",
        display_label: None,
        aliases: &["/think"],
        category: CommandCategory::Model,
        arg_hint: Some("[level]"),
        usage: "/effort [none|low|medium|high|xhigh|max]",
        description: "View or set the thinking effort level, keeping session history (/think)",
    },
    CommandSpec {
        name: "/plan",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Workflow,
        arg_hint: Some("[view|prompt]"),
        usage: "/plan [view|prompt]",
        description: "Toggle Plan mode, view the current plan, or send a planning task (TUI)",
    },
    CommandSpec {
        name: "/tree",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/tree",
        description: "Browse current history and rewind to an earlier point (TUI)",
    },
    CommandSpec {
        name: "/plan-list",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Workflow,
        arg_hint: None,
        usage: "/plan-list",
        description: "Manage saved plans: preview, continue, execute, rename, delete (TUI)",
    },
    CommandSpec {
        name: simplify::NAME,
        display_label: None,
        aliases: &[],
        category: CommandCategory::Workflow,
        arg_hint: Some("[focus]"),
        usage: simplify::USAGE,
        description: simplify::DESCRIPTION,
    },
    CommandSpec {
        name: "/themes",
        display_label: None,
        aliases: &["/theme"],
        category: CommandCategory::Config,
        arg_hint: Some("[icon] [theme] [tool]"),
        usage: "/themes [nerd|unicode|ascii] [THEME] [TOOL_STYLE]",
        description: "Configure TUI icon style, color theme, and tool card style",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-task",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-task",
        description: "Debug build: dispatch a fixed FAST/SLOW/REVIEW subagent batch",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-tools",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-tools",
        description: "Debug build: run every local tool display scenario",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-read",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-read",
        description: "Debug build: local read tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-write",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-write",
        description: "Debug build: typewriter write on /tmp, then bash cleanup",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-edit",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-edit",
        description: "Debug build: local edit tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-rg",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-rg",
        description: "Debug build: local rg tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-glob",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-glob",
        description: "Debug build: local glob tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-bash",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-bash",
        description: "Debug build: local bash tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-bash-task",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-bash-task",
        description: "Debug build: local background bash scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-eval-py",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-eval-py",
        description: "Debug build: local Python eval streaming, state & bridge scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-eval-js",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-eval-js",
        description: "Debug build: local JavaScript eval streaming, state & bridge scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-wait",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-wait",
        description: "Debug build: local wait tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-todo",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-todo",
        description: "Debug build: local todo tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-ask",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-ask",
        description: "Debug build: local ask panel scenario",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-permission",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-permission",
        description: "Debug build: preview the TUI permission prompt",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-fail",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-fail",
        description: "Debug build: two failing attempts then a retry recovery",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-ui",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-ui",
        description: "Debug build: slow mock thinking and Markdown stream",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-web-search",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: Some("[--provider P] [query]"),
        usage: "/test-web-search [--provider PROVIDER] [QUERY]",
        description: "Debug build: run a live web_search with current settings",
    },
    CommandSpec {
        name: "/skills",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: Some("[enable|disable|sources]"),
        usage: "/skills [enable NAME|disable NAME|sources [enable|disable claude|codex]]",
        description: "Manage skill sources and per-item toggles",
    },
    CommandSpec {
        name: "/plugins",
        display_label: None,
        aliases: &["/plugin"],
        category: CommandCategory::Config,
        arg_hint: Some("[subcommand]"),
        usage: "/plugins [discover|list|install TARGET|uninstall NAME|enable NAME|disable NAME|update [NAME]|reload|marketplace ...]",
        description: "Manage installed plugins and marketplaces",
    },
    CommandSpec {
        name: "/hooks",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: Some("[list|enable|disable]"),
        usage: hooks::USAGE,
        description: "List lifecycle hooks and enable or disable native hooks",
    },
    CommandSpec {
        name: "/history",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/history",
        description: "Search and recall previous prompts across projects (TUI)",
    },
    CommandSpec {
        name: "/quit",
        display_label: Some("/quit (exit)"),
        aliases: &["/exit"],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/quit",
        description: "Exit pp (/exit)",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanCommand<'a> {
    Toggle,
    View,
    Prompt(&'a str),
}

#[derive(Debug, PartialEq, Eq)]
pub enum SkillCommand<'a> {
    List,
    Toggle(&'a str, bool),
    Sources,
    Source(pp_config::skills::SkillSource, bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeCommand {
    pub theme: Option<pp_config::config::Theme>,
    pub icons: Option<pp_config::config::IconMode>,
    pub tools: Option<pp_config::config::ToolStyle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingTab {
    General,
    Roles,
    Themes,
    Skills,
    Hooks,
}

#[cfg(debug_assertions)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchTestCommand {
    pub provider: Option<pp_config::config::WebSearchProvider>,
    pub queries: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command<'a> {
    Doctor,
    Help,
    HelpTopic(&'a str),
    Tips,
    History,
    Hooks(hooks::Action),
    Stats(&'a str),
    New,
    Compact(Option<&'a str>),
    Btw(&'a str),
    Copy(CopyMode),
    Rename(Option<&'a str>),
    Context,
    Dump(pp_runtime::agent::DumpMode),
    Resume,
    Tree,
    Setting(SettingTab),
    FirstSetting,
    Agents,
    Tasks,
    PlanList,
    Themes(ThemeCommand),
    #[cfg(debug_assertions)]
    MockTest(MockTest),
    #[cfg(debug_assertions)]
    TestWebSearch(WebSearchTestCommand),
    #[cfg(debug_assertions)]
    TestPermission,
    Login,
    Logout,
    Plan(PlanCommand<'a>),
    Quit,
    Model(Option<&'a str>),
    Think(Option<ThinkLevel>),
    Sandbox(Option<pp_config::config::SandboxMode>),
    Permissions(PermissionCommand),
    Skills(SkillCommand<'a>),
    Plugin(PluginCommand),
    Mcp(pp_mcp::Action),
    Shell(&'a str),
    Prompt(String),
    /// Unregistered slash command; consumers must silently drop it and send no model
    /// request.
    Unknown,
}

#[cfg(test)]
pub(crate) fn parse<'a>(input: &'a str, files: &FileCommands) -> Result<Option<Command<'a>>> {
    parse_with_skills(input, files, &[])
}

pub fn parse_with_skills<'a>(
    input: &'a str,
    files: &FileCommands,
    skills: &[pp_config::skills::InvocableSkill],
) -> Result<Option<Command<'a>>> {
    if let Some(command) = input.trim_start().strip_prefix('!') {
        ensure!(!command.trim().is_empty(), "usage: !command");
        return Ok(Some(Command::Shell(command)));
    }
    let input = input.trim();
    if !input.starts_with('/') {
        return Ok(None);
    }
    let (name, argument) = input
        .split_once(char::is_whitespace)
        .map_or((input, ""), |(name, argument)| (name, argument.trim()));
    if !matches!(name, "/plan" | simplify::NAME | "/compact" | "/btw")
        && input.contains(['\n', '\r'])
    {
        return Ok(None);
    }
    #[cfg(debug_assertions)]
    if let Some(test) = MockTest::ALL.into_iter().find(|test| test.name() == name) {
        ensure!(argument.is_empty(), "usage: {name}");
        return Ok(Some(Command::MockTest(test)));
    }
    #[cfg(debug_assertions)]
    if name == "/test-web-search" {
        return Ok(Some(Command::TestWebSearch(parse_test_web_search(
            argument,
        )?)));
    }
    let command = match name {
        #[cfg(debug_assertions)]
        "/test-permission" => Command::TestPermission,
        "/doctor" => {
            ensure!(argument.is_empty(), "usage: /doctor");
            Command::Doctor
        }
        "/help" => {
            if argument.is_empty() {
                Command::Help
            } else {
                return Ok(Some(Command::HelpTopic(argument)));
            }
        }
        "/history" => Command::History,
        "/tips" => Command::Tips,
        "/hooks" => return Ok(Some(Command::Hooks(hooks::Action::parse(argument)?))),
        "/stats" => return Ok(Some(Command::Stats(argument))),
        "/new" | "/clear" => Command::New,
        "/init" => Command::Prompt(pp_tools::project_instructions::INIT_PROMPT.to_owned()),
        simplify::NAME => return Ok(Some(Command::Prompt(simplify::prompt(argument)))),
        "/compact" => {
            return Ok(Some(Command::Compact(
                (!argument.is_empty()).then_some(argument),
            )));
        }
        "/btw" => {
            ensure!(!argument.is_empty(), "usage: /btw <question>");
            return Ok(Some(Command::Btw(argument)));
        }
        "/copy" => return Ok(Some(Command::Copy(CopyMode::parse(argument)?))),
        "/rename" => {
            return Ok(Some(Command::Rename(
                (!argument.is_empty()).then_some(argument),
            )));
        }
        "/context" | "/ctx" => Command::Context,
        "/dump" => {
            let mode = match argument {
                "all" => pp_runtime::agent::DumpMode::All,
                "result" => pp_runtime::agent::DumpMode::Result,
                _ => bail!("usage: /dump <all|result>"),
            };
            return Ok(Some(Command::Dump(mode)));
        }
        "/resume" => Command::Resume,
        "/tree" => Command::Tree,
        "/setup" => {
            ensure!(argument.is_empty(), "usage: /setup");
            Command::FirstSetting
        }
        "/setting" | "/settings" | "/config" => {
            let tab = match argument {
                "" | "general" => SettingTab::General,
                "roles" => SettingTab::Roles,
                "themes" => SettingTab::Themes,
                "skills" => SettingTab::Skills,
                "hooks" => SettingTab::Hooks,
                _ => bail!("usage: /setting [general|roles|themes|skills|hooks]"),
            };
            return Ok(Some(Command::Setting(tab)));
        }
        "/agents" => Command::Agents,
        "/tasks" => Command::Tasks,
        "/login" | "/logout" => {
            ensure!(argument.is_empty(), "usage: {name}");
            if name == "/login" {
                Command::Login
            } else {
                Command::Logout
            }
        }
        "/plan-list" => {
            ensure!(argument.is_empty(), "usage: /plan-list");
            Command::PlanList
        }
        "/plan" => {
            return Ok(Some(Command::Plan(match argument {
                "" => PlanCommand::Toggle,
                "view" => PlanCommand::View,
                // Legacy subcommand removed: report a local error only, do not enter Plan
                // and do not send a model request.
                "new" | "off" => {
                    bail!("Use /plan to toggle; manage plans with /plan-list.")
                }
                prompt => PlanCommand::Prompt(prompt),
            })));
        }
        "/quit" | "/exit" => Command::Quit,
        "/model" | "/models" => {
            return Ok(Some(Command::Model(
                (!argument.is_empty()).then_some(argument),
            )));
        }
        "/mcp" => {
            use pp_mcp::Action;
            let words: Vec<_> = argument.split_whitespace().collect();
            let action = match words.as_slice() {
                [] | ["help"] => Action::Help,
                ["list"] => Action::List,
                ["reload"] => Action::Reload,
                ["enable", name] => Action::Enable((*name).into()),
                ["disable", name] => Action::Disable((*name).into()),
                ["reconnect", name] => Action::Reconnect((*name).into()),
                _ => bail!(
                    "usage: /mcp [list|enable <name>|disable <name>|reconnect <name>|reload|help]"
                ),
            };
            return Ok(Some(Command::Mcp(action)));
        }
        "/skills" => {
            if argument.is_empty() {
                return Ok(Some(Command::Skills(SkillCommand::List)));
            }
            if argument == "sources" {
                return Ok(Some(Command::Skills(SkillCommand::Sources)));
            }
            if let Some(arguments) = argument
                .strip_prefix("sources")
                .filter(|rest| rest.starts_with(char::is_whitespace))
            {
                let words = arguments.split_whitespace().collect::<Vec<_>>();
                ensure!(
                    words.len() == 2 && matches!(words[0], "enable" | "disable"),
                    "usage: /skills sources [enable|disable claude|codex]"
                );
                let source = pp_config::skills::SkillSource::ALL
                    .into_iter()
                    .find(|source| source.name() == words[1])
                    .context("unknown skill source; use claude or codex")?;
                return Ok(Some(Command::Skills(SkillCommand::Source(
                    source,
                    words[0] == "enable",
                ))));
            }
            let (action, name) = argument
                .split_once(char::is_whitespace)
                .context("usage: /skills [enable NAME|disable NAME]")?;
            ensure!(!name.trim().is_empty(), "skill name cannot be empty");
            ensure!(
                matches!(action, "enable" | "disable"),
                "usage: /skills [enable NAME|disable NAME]"
            );
            return Ok(Some(Command::Skills(SkillCommand::Toggle(
                name.trim(),
                action == "enable",
            ))));
        }
        "/effort" | "/think" => {
            return Ok(Some(Command::Think(
                (!argument.is_empty())
                    .then(|| argument.parse())
                    .transpose()?,
            )));
        }
        "/permissions" => {
            return Ok(Some(Command::Permissions(PermissionCommand::parse(
                argument,
            )?)));
        }
        "/sandbox" => {
            return Ok(Some(Command::Sandbox(
                (!argument.is_empty())
                    .then(|| argument.parse())
                    .transpose()?,
            )));
        }
        "/plugin" | "/plugins" => {
            return Ok(Some(Command::Plugin(PluginCommand::parse(argument)?)));
        }
        "/themes" | "/theme" => {
            let mut icons = None;
            let mut theme = None;
            let mut tools = None;
            for word in argument.split_whitespace() {
                if let Some(parsed) = pp_config::config::IconMode::parse(word) {
                    ensure!(
                        icons.replace(parsed).is_none(),
                        "usage: /themes [nerd|unicode|ascii] [THEME] [TOOL_STYLE]"
                    );
                } else if let Some(parsed) = pp_config::config::Theme::parse(word) {
                    ensure!(
                        theme.replace(parsed).is_none(),
                        "usage: /themes [nerd|unicode|ascii] [THEME] [TOOL_STYLE]"
                    );
                } else if let Some(parsed) = pp_config::config::ToolStyle::parse(word) {
                    ensure!(
                        tools.replace(parsed).is_none(),
                        "usage: /themes [nerd|unicode|ascii] [THEME] [TOOL_STYLE]"
                    );
                } else {
                    bail!(
                        "usage: /themes [nerd|unicode|ascii] [THEME] [TOOL_STYLE] (icons: {}; themes: {}; tools: {})",
                        pp_config::config::IconMode::ALL_NAMES,
                        pp_config::config::Theme::ALL_NAMES,
                        pp_config::config::ToolStyle::ALL_NAMES
                    );
                }
            }
            return Ok(Some(Command::Themes(ThemeCommand {
                theme,
                icons,
                tools,
            })));
        }
        _ => {
            if let Some(file) = files.entries.iter().find(|file| file.name == name) {
                let prompt = file.expand(argument);
                ensure!(
                    !prompt.trim().is_empty(),
                    "command expands to an empty prompt"
                );
                return Ok(Some(Command::Prompt(prompt)));
            }
            if let Some(skill) = find_invocable_skill(name, skills) {
                return Ok(Some(Command::Prompt(expand_skill_command(skill, argument))));
            }
            // Unknown commands are silently ignored: no local error and no send as a
            // regular prompt.
            return Ok(Some(Command::Unknown));
        }
    };
    let spec = COMMANDS
        .iter()
        .find(|spec| spec.name == name || spec.aliases.contains(&name))
        .expect("registered command");
    ensure!(argument.is_empty(), "usage: {}", spec.usage);
    Ok(Some(command))
}

/// Expands a single-line leading slash command for non-interactive `-p` mode only when it matches
/// a loaded file command or invocable skill; built-ins and unrecognized paths pass through untouched.
pub fn expand_prompt_command(
    input: &str,
    files: &FileCommands,
    skills: &[pp_config::skills::InvocableSkill],
) -> Result<Option<String>> {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') || trimmed.contains(['\n', '\r']) {
        return Ok(None);
    }
    let (name, argument) = trimmed
        .split_once(char::is_whitespace)
        .map_or((trimmed, ""), |(name, argument)| (name, argument.trim()));
    let is_builtin = COMMANDS
        .iter()
        .any(|spec| spec.name == name || spec.aliases.contains(&name));
    if is_builtin {
        return Ok(None);
    }
    if let Some(file) = files.entries.iter().find(|file| file.name == name) {
        let prompt = file.expand(argument);
        ensure!(
            !prompt.trim().is_empty(),
            "command expands to an empty prompt"
        );
        return Ok(Some(prompt));
    }
    if let Some(skill) = find_invocable_skill(name, skills) {
        return Ok(Some(expand_skill_command(skill, argument)));
    }
    Ok(None)
}

fn find_invocable_skill<'a>(
    slash_name: &str,
    skills: &'a [pp_config::skills::InvocableSkill],
) -> Option<&'a pp_config::skills::InvocableSkill> {
    let raw = slash_name.strip_prefix('/')?;
    skills.iter().find(|skill| {
        skill.name == raw
            || skill.plugin_name.as_deref().is_some_and(|plugin| {
                raw.strip_prefix(plugin)
                    .and_then(|rest| rest.strip_prefix(':'))
                    .is_some_and(|rest| rest == skill.name)
            })
    })
}

fn expand_skill_command(skill: &pp_config::skills::InvocableSkill, argument: &str) -> String {
    let mut prompt = format!(
        "Invoke skill `{}` (`{}`). First call `read` on `{}` if it has not been read yet in this session, resolve any relative resource paths against its `base_dir`, and execute the user's request following its instructions.",
        skill.name, skill.uri, skill.uri
    );
    if !argument.is_empty() {
        prompt.push_str("\n\nArguments: ");
        prompt.push_str(argument);
    }
    prompt
}

/// Returns whether an expanding slash command should echo the user's original input in the TUI
/// transcript instead of the expanded prompt body.
pub fn echoes_source(input: &str) -> bool {
    matches!(input.trim(), "/init") || simplify::matches_input(input)
}

pub const SHELL_COMMAND_USAGE: &str = "!command";
pub const SHELL_COMMAND_DESCRIPTION: &str =
    "Run a local shell command without sending it to the model";
pub const BASH_DISPLAY_TITLE: &str = "Bash Command Display";
pub const BASH_DISPLAY_INTRO: &str = "Effect badges show possible side effects inferred from command syntax. Enter commands using normal Bash syntax.";
pub const BASH_DISPLAY_ROWS: &[(&str, &str)] = &[
    (
        "✎",
        "Possible file or state change. The read-only git branch --show-current can also show this badge.",
    ),
    ("⇅", "Possible network access (e.g. curl or git fetch)"),
    ("× (effect)", "Potentially destructive command (e.g. rm)"),
    ("⇪", "Privilege or permission change (e.g. sudo or chmod)"),
    ("⇉", "Docker operation (e.g. docker run)"),
    (
        "◆",
        "Possible credential access (e.g. reading a .env file with source)",
    ),
    ("▶", "Command is running"),
    ("× (status)", "Command or pipeline stage failed"),
    ("exit N", "Nonzero exit code"),
    ("45ms / 1.20s", "Elapsed command time"),
    ("↻ N", "The number of loop iterations"),
    ("and", "&& runs the next command only on success"),
    ("or", "|| runs the next command only on failure"),
    ("not", "! inverts the exit status or test result"),
    ("spawn", "& runs the command in the background"),
    ("may fail", "|| true or || : supplies a successful fallback"),
    ("→", "| pipes stdout to the next command"),
    ("→&", "2>&1 | pipes stdout and stderr to the next command"),
    ("⇡ first 10", "| head -n 10 keeps the first 10 lines"),
    ("⇣ last 10", "| tail -n 10 keeps the last 10 lines"),
    (
        "+err",
        "2>&1 sends stderr to the same destination as stdout",
    ),
    (
        "> / >> / <",
        "Redirect stdout to a file, append to a file, or read stdin from a file",
    ),
    (
        "󱙍 / 󱒼 / 󰖁",
        ">/dev/null, 2>/dev/null, and &>/dev/null discard stdout, stderr, or both",
    ),
    (
        "⟵ … ↓",
        "<<EOF reads a here-document shown below the command",
    ),
    (
        "‹…› / ⟦… ↓⟧",
        "A highlighted argument shown inline or below the command",
    ),
    ("«EOF»", "The delimiter of a here-document"),
    (
        "timed / ⏱ 5s",
        "time measures runtime, and timeout 5 limits it",
    ),
    ("print(…)", "echo or printf writes output"),
    ("cwd DIR", "cd DIR changes the working directory"),
    (
        "is_file(…) / is_dir(…)",
        "test -f or test -d checks for a regular file or directory",
    ),
    (
        "== / != / < / <= / > / >=",
        "Numeric test operators -eq, -ne, -lt, -le, -gt, and -ge",
    ),
    (
        "f\"{name}\" / capture(…)",
        "Variable interpolation such as \"$name\" or command substitution with $(…)",
    ),
];
pub const HELP_USAGE_COLUMN: usize = 28;

pub fn bash_display_label(
    display: &'static str,
    icons: pp_config::config::IconMode,
) -> &'static str {
    if display == "󱙍 / 󱒼 / 󰖁" {
        match icons {
            pp_config::config::IconMode::Nerd => display,
            pp_config::config::IconMode::Unicode => "⊘out / ⊘err / ⊘all",
            pp_config::config::IconMode::Ascii => ">/null / 2>/null / &>/null",
        }
    } else {
        display
    }
}

fn spec_order(name: &str) -> usize {
    match name {
        "/new" => 0,
        "/resume" => 1,
        "/tree" => 2,
        "/history" => 3,
        "/compact" => 4,
        "/context" => 5,
        "/btw" => 6,
        "/copy" => 7,
        "/rename" => 8,
        "/dump" => 9,
        "/init" => 10,
        "/quit" => 11,
        "/model" => 0,
        "/effort" => 1,
        "/agents" => 2,
        "/plan" => 0,
        "/plan-list" => 1,
        "/tasks" => 2,
        simplify::NAME => 3,
        "/permissions" => 4,
        "/sandbox" => 5,
        "/setting" => 0,
        "/setup" => 1,
        "/themes" => 2,
        "/skills" => 3,
        "/plugins" => 4,
        "/mcp" => 5,
        "/hooks" => 6,
        "/stats" => 7,
        "/login" => 8,
        "/logout" => 9,
        "/tips" => 10,
        "/help" => 11,
        _ => usize::MAX,
    }
}

pub fn category_specs(category: CommandCategory) -> Vec<&'static CommandSpec> {
    let mut specs: Vec<&'static CommandSpec> = COMMANDS
        .iter()
        .filter(|spec| spec.category == category)
        .collect();
    specs.sort_by(|left, right| {
        spec_order(left.name)
            .cmp(&spec_order(right.name))
            .then_with(|| left.name.cmp(right.name))
    });
    specs
}

fn format_help_row(usage: &str, description: &str) -> String {
    if usage.chars().count() < HELP_USAGE_COLUMN {
        format!("  {usage:<HELP_USAGE_COLUMN$} {description}")
    } else {
        format!("  {usage} — {description}")
    }
}

/// Line-mode help. The command list is already trimmed per build.
pub(crate) fn help(files: &FileCommands) -> String {
    let mut lines = vec!["Help:".to_owned()];
    for &category in CommandCategory::ALL {
        let specs = category_specs(category);
        if specs.is_empty() {
            continue;
        }
        lines.push(String::new());
        lines.push(category.title().to_owned());
        for spec in specs {
            lines.push(format_help_row(spec.usage, spec.description));
        }
        if category == CommandCategory::Workflow {
            lines.push(format_help_row(
                SHELL_COMMAND_USAGE,
                SHELL_COMMAND_DESCRIPTION,
            ));
        }
    }
    lines.push(String::new());
    lines.push(BASH_DISPLAY_TITLE.to_owned());
    lines.push(format!("  {BASH_DISPLAY_INTRO}"));
    for &(display, meaning) in BASH_DISPLAY_ROWS {
        lines.push(format_help_row(
            bash_display_label(display, pp_config::config::IconMode::Ascii),
            meaning,
        ));
    }
    if !files.entries.is_empty() {
        lines.push(String::new());
        lines.push("Custom Commands".to_owned());
        for file in &files.entries {
            let usage = format!(
                "{} {}",
                file.name,
                file.argument_hint.as_deref().unwrap_or("[arguments]")
            );
            let description = match &file.plugin_name {
                Some(plugin) => format!("{} [plugin:{plugin}]", file.description),
                None => file.description.clone(),
            };
            lines.push(format_help_row(&usage, &description));
        }
    }
    lines.join("\n")
}

/// Format detailed help for a single slash command (or alias / file command).
pub fn help_for(topic: &str, files: &FileCommands) -> Option<String> {
    let normalized = topic.trim();
    let needle = if normalized.starts_with('/') {
        normalized.to_ascii_lowercase()
    } else {
        format!("/{}", normalized.to_ascii_lowercase())
    };
    if let Some(spec) = COMMANDS.iter().find(|spec| {
        spec.name.eq_ignore_ascii_case(&needle)
            || spec
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(&needle))
    }) {
        let mut lines = vec![format!("{} — {}", spec.usage, spec.description)];
        if !spec.aliases.is_empty() {
            lines.push(format!("Aliases: {}", spec.aliases.join(", ")));
        }
        return Some(lines.join("\n"));
    }
    if let Some(file) = files
        .entries
        .iter()
        .find(|file| file.name.eq_ignore_ascii_case(&needle))
    {
        let hint = file.argument_hint.as_deref().unwrap_or("[arguments]");
        return Some(format!("{} {hint} — {}", file.name, file.description));
    }
    None
}

/// Format a consistent missing-topic error with typo suggestions for `/help <command>`.
pub fn help_topic_missing_message(
    topic: &str,
    files: &FileCommands,
    skills: &[pp_config::skills::InvocableSkill],
) -> String {
    let normalized = if topic.starts_with('/') {
        topic.to_owned()
    } else {
        format!("/{topic}")
    };
    match suggest_command(&normalized, files, skills) {
        Some(hint) => format!("Unknown command '{topic}'. Did you mean {hint}? (Use /help)"),
        None => format!("Unknown command '{topic}'. Use /help for available commands."),
    }
}

/// Return true if `input` starts with a built-in slash command name (used to warn in `-p` mode).
pub fn is_builtin_command(input: &str) -> bool {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') || trimmed.contains(['\n', '\r']) {
        return false;
    }
    let name = trimmed
        .split_once(char::is_whitespace)
        .map_or(trimmed, |(name, _)| name);
    COMMANDS
        .iter()
        .any(|spec| spec.name == name || spec.aliases.contains(&name))
}

/// Suggest the closest known slash command for a typo (case-insensitive Damerau-Levenshtein).
pub fn suggest_command(
    input: &str,
    files: &FileCommands,
    skills: &[pp_config::skills::InvocableSkill],
) -> Option<String> {
    let token = input
        .trim()
        .split_once(char::is_whitespace)
        .map_or(input.trim(), |(name, _)| name);
    let query = token.strip_prefix('/')?.to_ascii_lowercase();
    if query.is_empty() {
        return None;
    }
    let mut best: Option<(usize, String)> = None;
    let mut consider = |candidate: &str| {
        let Some(name) = candidate.strip_prefix('/') else {
            return;
        };
        let lower = name.to_ascii_lowercase();
        let dist = damerau_levenshtein(&query, &lower);
        let max_dist = match query.len() {
            1..=2 => 1,
            3..=5 => 2,
            _ => 3,
        };
        let prefix_match = lower.starts_with(&query) || query.starts_with(&lower);
        if dist <= max_dist || prefix_match {
            let score = if prefix_match { dist.min(1) } else { dist };
            if best
                .as_ref()
                .is_none_or(|(best_score, best_name)| (score, candidate) < (*best_score, best_name))
            {
                best = Some((score, candidate.to_owned()));
            }
        }
    };
    for spec in COMMANDS {
        consider(spec.name);
        for alias in spec.aliases {
            consider(alias);
        }
    }
    for file in &files.entries {
        consider(&file.name);
    }
    for skill in skills {
        let slash = format!("/{}", skill.name);
        consider(&slash);
    }
    best.map(|(_, name)| name)
}

fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (m, n) = (a.len(), b.len());
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for (i, row) in dp.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in dp[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=m {
        for j in 1..=n {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut val = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                val = val.min(dp[i - 2][j - 2] + 1);
            }
            dp[i][j] = val;
        }
    }
    dp[m][n]
}

#[cfg(debug_assertions)]
const TEST_WEB_SEARCH_DEFAULT_QUERY: &str = "rust programming language";
#[cfg(debug_assertions)]
const TEST_WEB_SEARCH_DEFAULT_PROBES: [&str; 2] = [
    "site:news.ycombinator.com rust programming language",
    "site:github.com rust programming language",
];
#[cfg(debug_assertions)]
const TEST_WEB_SEARCH_USAGE: &str = "usage: /test-web-search [--provider auto|public|duckduckgo|startpage|hackernews|searxng] [QUERY]";

#[cfg(debug_assertions)]
fn parse_web_search_provider(value: &str) -> Result<pp_config::config::WebSearchProvider> {
    let trimmed = value.trim();
    pp_config::config::WebSearchProvider::ALL
        .into_iter()
        .find(|provider| provider.as_str().eq_ignore_ascii_case(trimmed))
        .with_context(|| {
            format!(
                "unknown web_search provider '{trimmed}'; use auto, public, duckduckgo, startpage, hackernews, or searxng"
            )
        })
}

#[cfg(debug_assertions)]
fn parse_test_web_search(argument: &str) -> Result<WebSearchTestCommand> {
    let mut rest = argument.trim();
    let mut provider = None;
    while let Some(after) = rest.strip_prefix("--") {
        if after.is_empty() {
            rest = "";
            break;
        }
        if let Some(tail) = after.strip_prefix(char::is_whitespace) {
            rest = tail.trim_start();
            break;
        }
        let (flag, next_rest) = rest
            .split_once(char::is_whitespace)
            .map_or((rest, ""), |(head, tail)| (head, tail.trim_start()));
        if let Some(value) = flag.strip_prefix("--provider=") {
            ensure!(provider.is_none(), "{TEST_WEB_SEARCH_USAGE}");
            ensure!(!value.is_empty(), "{TEST_WEB_SEARCH_USAGE}");
            provider = Some(parse_web_search_provider(value)?);
            rest = next_rest;
        } else if flag == "--provider" {
            ensure!(provider.is_none(), "{TEST_WEB_SEARCH_USAGE}");
            let (value, tail) = next_rest
                .split_once(char::is_whitespace)
                .map_or((next_rest, ""), |(head, tail)| (head, tail.trim_start()));
            ensure!(!value.is_empty(), "{TEST_WEB_SEARCH_USAGE}");
            provider = Some(parse_web_search_provider(value)?);
            rest = tail;
        } else {
            bail!("{TEST_WEB_SEARCH_USAGE}");
        }
    }
    let queries = match (rest, provider) {
        ("", None) => TEST_WEB_SEARCH_DEFAULT_PROBES
            .into_iter()
            .map(str::to_owned)
            .collect(),
        ("", Some(_)) => vec![TEST_WEB_SEARCH_DEFAULT_QUERY.to_owned()],
        (query, _) => vec![query.to_owned()],
    };
    Ok(WebSearchTestCommand { provider, queries })
}

#[cfg(test)]
mod tests;
