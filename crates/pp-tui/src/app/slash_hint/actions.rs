//! Slash command argument menu action application and input token replacement.

use crate::{App, MenuAction, PendingKind, commands, editor};

impl App {
    /// Handles newly added slash argument `MenuAction` variants; returns `Some(should_exit)` if
    /// handled.
    pub(crate) fn apply_slash_arg_menu_action(
        &mut self,
        action: MenuAction,
        confirm: bool,
    ) -> Option<bool> {
        match action {
            MenuAction::PermissionSubcommand(index) => {
                let (name, _, hint) = commands::PERMISSION_SUBCOMMANDS[index];
                let needs_arg = hint.is_some();
                self.replace_input_line(format!(
                    "/permissions {name}{}",
                    if needs_arg { " " } else { "" }
                ));
                Some(confirm && !needs_arg && self.submit(PendingKind::Steering))
            }
            MenuAction::PermissionPrefixFlag => {
                let sub = self.input.lines()[0]
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("allow")
                    .to_owned();
                self.replace_input_line(format!("/permissions {sub} --prefix "));
                Some(false)
            }
            MenuAction::HookSubcommand(index) => {
                let (name, _, hint) = commands::HOOK_SUBCOMMANDS[index];
                let needs_arg = hint.is_some();
                self.replace_input_line(format!(
                    "/hooks {name}{}",
                    if needs_arg { " " } else { "" }
                ));
                Some(confirm && !needs_arg && self.submit(PendingKind::Steering))
            }
            MenuAction::HookNumber(number) => {
                let action = self.input.lines()[0]
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("enable")
                    .to_owned();
                self.replace_input_line(format!("/hooks {action} {number}"));
                Some(confirm && self.submit(PendingKind::Steering))
            }
            MenuAction::SkillSubcommand(index) => {
                let (name, _, hint) = commands::SKILL_SUBCOMMANDS[index];
                let needs_arg = hint.is_some() && name != "sources";
                self.replace_input_line(format!(
                    "/skills {name}{}",
                    if needs_arg { " " } else { "" }
                ));
                Some(confirm && !needs_arg && self.submit(PendingKind::Steering))
            }
            MenuAction::SkillSourceAction(index) => {
                let (name, _, _) = commands::SKILL_SOURCE_ACTIONS[index];
                self.replace_input_line(format!("/skills sources {name} "));
                Some(false)
            }
            MenuAction::SkillSource(source) => {
                let action = self.input.lines()[0]
                    .split_whitespace()
                    .nth(2)
                    .unwrap_or("enable")
                    .to_owned();
                self.replace_input_line(format!("/skills sources {action} {}", source.name()));
                Some(confirm && self.submit(PendingKind::Steering))
            }
            MenuAction::SkillTarget(index) => {
                if let Some(skill) = self.invocable_skills.get(index) {
                    let action = self.input.lines()[0]
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("enable")
                        .to_owned();
                    let name = skill.name.clone();
                    self.replace_input_line(format!("/skills {action} {name}"));
                    return Some(confirm && self.submit(PendingKind::Steering));
                }
                Some(false)
            }
            MenuAction::PluginMarketplaceSubcommand(index) => {
                let (name, _, hint) = commands::PLUGIN_MARKETPLACE_SUBCOMMANDS[index];
                let required_arg = hint.is_some_and(|h| h.starts_with('<'));
                self.replace_input_line(format!(
                    "/plugins marketplace {name}{}",
                    if required_arg { " " } else { "" }
                ));
                Some(confirm && !required_arg && self.submit(PendingKind::Steering))
            }
            MenuAction::PluginMarketplaceName(index) => {
                let name = self
                    .plugins
                    .lock()
                    .ok()
                    .and_then(|guard| guard.marketplaces().keys().nth(index).cloned());
                if let Some(name) = name {
                    let sub = self.input.lines()[0]
                        .split_whitespace()
                        .nth(2)
                        .unwrap_or("list")
                        .to_owned();
                    let needs_flag = sub == "auto-update";
                    self.replace_input_line(format!(
                        "/plugins marketplace {sub} {name}{}",
                        if needs_flag { " " } else { "" }
                    ));
                    return Some(confirm && !needs_flag && self.submit(PendingKind::Steering));
                }
                Some(false)
            }
            MenuAction::PluginAutoUpdateFlag(enabled) => {
                let words: Vec<String> = self.input.lines()[0]
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect();
                let name = words.get(3).map(String::as_str).unwrap_or("");
                let flag = if enabled { "on" } else { "off" };
                self.replace_input_line(format!("/plugins marketplace auto-update {name} {flag}"));
                Some(confirm && self.submit(PendingKind::Steering))
            }
            MenuAction::StatsOption(index) => {
                let (flag, _, hint) = commands::STATS_OPTIONS[index];
                let needs_value = hint.is_some();
                let next = replace_last_token(&self.input.lines()[0], "/stats", flag, needs_value);
                self.replace_input_line(next);
                Some(confirm && !needs_value && self.submit(PendingKind::Steering))
            }
            MenuAction::PlanSubcommand(index) => {
                let (name, _) = commands::PLAN_SUBCOMMANDS[index];
                self.replace_input_line(format!("/plan {name}"));
                Some(confirm && self.submit(PendingKind::Steering))
            }
            MenuAction::HelpCommand(index) => {
                let name = crate::COMMANDS[index]
                    .name
                    .strip_prefix('/')
                    .unwrap_or(crate::COMMANDS[index].name);
                self.replace_input_line(format!("/help {name}"));
                Some(confirm && self.submit(PendingKind::Steering))
            }
            MenuAction::HelpFileCommand(index) => {
                if let Some(file) = self.file_commands.entries.get(index) {
                    let name = file.name.strip_prefix('/').unwrap_or(&file.name).to_owned();
                    self.replace_input_line(format!("/help {name}"));
                    return Some(confirm && self.submit(PendingKind::Steering));
                }
                Some(false)
            }
            MenuAction::HelpSkill(index) => {
                if let Some(skill) = self.invocable_skills.get(index) {
                    let name = skill.name.clone();
                    self.replace_input_line(format!("/help {name}"));
                    return Some(confirm && self.submit(PendingKind::Steering));
                }
                Some(false)
            }
            #[cfg(debug_assertions)]
            MenuAction::WebSearchOption => {
                self.replace_input_line("/test-web-search --provider ".into());
                Some(false)
            }
            #[cfg(debug_assertions)]
            MenuAction::WebSearchProvider(provider) => {
                let next = replace_last_token(
                    &self.input.lines()[0],
                    "/test-web-search",
                    provider.as_str(),
                    false,
                );
                self.replace_input_line(next);
                Some(confirm && self.submit(PendingKind::Steering))
            }
            _ => None,
        }
    }

    fn replace_input_line(&mut self, text: String) {
        self.input = editor();
        self.input.insert_str(text);
        self.refresh_candidates(true);
    }
}

fn replace_last_token(line: &str, command: &str, token: &str, trailing_space: bool) -> String {
    let mut words: Vec<&str> = line.split_whitespace().skip(1).collect();
    let ends_with_space = line.chars().last().is_some_and(char::is_whitespace);
    if !ends_with_space && !words.is_empty() {
        words.pop();
    }
    words.push(token);
    let mut out = format!("{command} {}", words.join(" "));
    if trailing_space {
        out.push(' ');
    }
    out
}
