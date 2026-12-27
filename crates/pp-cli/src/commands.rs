#[cfg(debug_assertions)]
use pp_mock_ai::MockTest;
mod copy;
mod help;
pub mod hooks;
mod permissions;
mod plugin;
mod simplify;
mod specs;
mod templates;
pub use copy::{CopyMode, extract_code_blocks, select_copy_payload};
pub(crate) use help::help;
pub use help::{
    HELP_USAGE_COLUMN, category_specs, help_for, help_topic_missing_message, is_builtin_command,
    suggest_command,
};
pub use hooks::SUBCOMMANDS as HOOK_SUBCOMMANDS;
pub use permissions::{PermissionCommand, SUBCOMMANDS as PERMISSION_SUBCOMMANDS};
pub use plugin::{
    MARKETPLACE_SUBCOMMANDS as PLUGIN_MARKETPLACE_SUBCOMMANDS, PluginCommand, PluginTabArg,
    SUBCOMMANDS as PLUGIN_SUBCOMMANDS, subcommand_arg_hint as plugin_subcommand_arg_hint,
};
pub use specs::{
    BASH_DISPLAY_INTRO, BASH_DISPLAY_ROWS, BASH_DISPLAY_TITLE, COMMANDS, CommandCategory,
    CommandSpec, PLAN_SUBCOMMANDS, SHELL_COMMAND_DESCRIPTION, SHELL_COMMAND_USAGE,
    SKILL_SOURCE_ACTIONS, SKILL_SUBCOMMANDS, STATS_OPTIONS, bash_display_label, find_spec,
};
pub use templates::{FileCommand, FileCommands};

use anyhow::{Context, Result, bail, ensure};
use pp_core::model::ThinkLevel;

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
    Mcp(Option<pp_mcp::Action>),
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
                [] => return Ok(Some(Command::Mcp(None))),
                ["help"] => Action::Help,
                ["list"] => Action::List,
                ["reload"] => Action::Reload,
                ["enable", name] => Action::Enable((*name).into()),
                ["disable", name] => Action::Disable((*name).into()),
                ["reconnect", name] => Action::Reconnect((*name).into()),
                _ => bail!(
                    "usage: /mcp [list|enable <name>|disable <name>|reconnect <name>|reload|help]"
                ),
            };
            return Ok(Some(Command::Mcp(Some(action))));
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
