//! Slash command argument completion candidate builders.

use super::SlashArgumentCandidates;
use crate::{App, MenuAction, MenuItem, ThinkLevel, commands};

impl App {
    pub(crate) fn slash_argument_candidates(
        &self,
        cmd: &str,
        argument: &str,
    ) -> SlashArgumentCandidates {
        match cmd {
            "/plugins" | "/plugin" => self.plugin_candidates(argument),
            "/mcp" => self.mcp_candidates(argument),
            "/effort" | "/think" => self.effort_candidates(argument),
            "/permissions" => self.permission_candidates(argument),
            "/sandbox" => self.sandbox_candidates(argument),
            "/dump" => self.dump_candidates(argument),
            "/copy" => self.copy_candidates(argument),
            "/settings" | "/setting" | "/config" => self.setting_candidates(argument),
            "/themes" | "/theme" => self.theme_candidates(argument),
            "/hooks" => self.hook_candidates(argument),
            "/skills" => self.skill_candidates(argument),
            "/stats" => self.stats_candidates(argument),
            "/plan" => self.plan_candidates(argument),
            "/help" => self.help_candidates(argument),
            #[cfg(debug_assertions)]
            "/test-web-search" => self.web_search_candidates(argument),
            _ => SlashArgumentCandidates::empty(true),
        }
    }

    fn plugin_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        let words: Vec<_> = argument.split_whitespace().collect();
        let trailing_space = argument.chars().last().is_some_and(char::is_whitespace);
        if words.len() > 1 || trailing_space && !words.is_empty() {
            let action = words[0];
            if action == "marketplace" {
                return self.plugin_marketplace_candidates(&words[1..], trailing_space);
            }
            if words.len() > 2 || (words.len() == 2 && trailing_space) {
                return SlashArgumentCandidates::empty(false);
            }
            let prefix = words.get(1).copied().unwrap_or("");
            let guard = self.plugins.lock().ok();
            let items = guard
                .as_deref()
                .map(|reg| {
                    if action == "install" {
                        return reg
                            .marketplace_plugins()
                            .iter()
                            .enumerate()
                            .filter(|(_, entry)| {
                                !entry.installed
                                    && entry.unsupported_reason.is_none()
                                    && (entry.name.starts_with(prefix)
                                        || format!("{}@{}", entry.name, entry.marketplace)
                                            .starts_with(prefix))
                            })
                            .map(|(index, entry)| {
                                let detail = entry
                                    .install_count
                                    .map(pp_config::plugins::format_install_count)
                                    .or_else(|| entry.category.clone())
                                    .or_else(|| entry.version.clone())
                                    .unwrap_or_else(|| "available".to_owned());
                                MenuItem {
                                    value: MenuAction::PluginInstallTarget(index),
                                    label: format!("{}@{}", entry.name, entry.marketplace),
                                    description: detail,
                                    icon: None,
                                    current: false,
                                }
                            })
                            .collect();
                    }
                    reg.entries()
                        .iter()
                        .enumerate()
                        .filter(|(_, entry)| {
                            entry.name.starts_with(prefix)
                                && match action {
                                    "enable" => !entry.enabled,
                                    "disable" => entry.enabled,
                                    "uninstall" | "remove" | "update" => {
                                        entry.origin == pp_config::plugins::PluginOrigin::Installed
                                    }
                                    _ => false,
                                }
                        })
                        .map(|(index, entry)| {
                            let status = if entry.enabled { "enabled" } else { "disabled" };
                            let origin = match (&entry.origin, &entry.marketplace) {
                                (pp_config::plugins::PluginOrigin::LocalDirectory, _) => {
                                    "local".to_owned()
                                }
                                (pp_config::plugins::PluginOrigin::Installed, Some(mkt)) => {
                                    format!("@{mkt}")
                                }
                                (pp_config::plugins::PluginOrigin::Installed, None) => {
                                    "installed".to_owned()
                                }
                            };
                            MenuItem {
                                value: MenuAction::PluginName(index),
                                label: entry.name.clone(),
                                description: format!("{origin} · {status}"),
                                icon: None,
                                current: false,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            return SlashArgumentCandidates::from_items(items, 0);
        }
        let prefix = argument.trim();
        let mut items = Vec::new();
        for (index, (name, description, _)) in commands::PLUGIN_SUBCOMMANDS.iter().enumerate() {
            if name.starts_with(prefix) {
                items.push(MenuItem {
                    value: MenuAction::PluginSubcommand(index),
                    label: (*name).into(),
                    description: (*description).into(),
                    icon: None,
                    current: false,
                });
            }
        }
        SlashArgumentCandidates::from_items(items, 0)
    }

    fn plugin_marketplace_candidates(
        &self,
        rest: &[&str],
        trailing_space: bool,
    ) -> SlashArgumentCandidates {
        if rest.is_empty() || (rest.len() == 1 && !trailing_space) {
            let prefix = rest.first().copied().unwrap_or("");
            let mut items = Vec::new();
            for (index, (name, description, _)) in
                commands::PLUGIN_MARKETPLACE_SUBCOMMANDS.iter().enumerate()
            {
                if name.starts_with(prefix) {
                    items.push(MenuItem {
                        value: MenuAction::PluginMarketplaceSubcommand(index),
                        label: (*name).into(),
                        description: (*description).into(),
                        icon: None,
                        current: false,
                    });
                }
            }
            return SlashArgumentCandidates::from_items(items, 0);
        }
        let sub = rest[0];
        if (rest.len() == 1 && trailing_space) || (rest.len() == 2 && !trailing_space) {
            if matches!(sub, "list" | "update" | "auto-update" | "remove" | "rm") {
                let prefix = rest.get(1).copied().unwrap_or("");
                let guard = self.plugins.lock().ok();
                let items = guard
                    .as_deref()
                    .map(|reg| {
                        reg.marketplaces()
                            .iter()
                            .enumerate()
                            .filter(|(_, (name, _))| name.starts_with(prefix))
                            .map(|(index, (name, record))| {
                                let auto = if record.auto_update {
                                    "auto-update on"
                                } else {
                                    "auto-update off"
                                };
                                MenuItem {
                                    value: MenuAction::PluginMarketplaceName(index),
                                    label: name.clone(),
                                    description: auto.into(),
                                    icon: None,
                                    current: false,
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                return SlashArgumentCandidates::from_items(items, 0);
            }
            return SlashArgumentCandidates::empty(false);
        }
        if sub == "auto-update"
            && ((rest.len() == 2 && trailing_space) || (rest.len() == 3 && !trailing_space))
        {
            let prefix = rest.get(2).copied().unwrap_or("").to_ascii_lowercase();
            let items = [
                (true, "on", "Enable automatic marketplace updates"),
                (false, "off", "Disable automatic marketplace updates"),
            ]
            .into_iter()
            .filter(|(_, label, _)| label.starts_with(&prefix))
            .map(|(enabled, label, description)| MenuItem {
                value: MenuAction::PluginAutoUpdateFlag(enabled),
                label: label.into(),
                description: description.into(),
                icon: None,
                current: false,
            })
            .collect();
            return SlashArgumentCandidates::from_items(items, 0);
        }
        SlashArgumentCandidates::empty(false)
    }

    fn mcp_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        let words: Vec<_> = argument.split_whitespace().collect();
        let trailing_space = argument.chars().last().is_some_and(char::is_whitespace);
        if words.len() > 1 || trailing_space && !words.is_empty() {
            if words.len() > 2 || (words.len() == 2 && trailing_space) {
                return SlashArgumentCandidates::empty(false);
            }
            let action = words[0];
            let prefix = words.get(1).copied().unwrap_or("");
            let items = self
                .mcp_view
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| {
                    entry.name.starts_with(prefix)
                        && match action {
                            "enable" => entry.can_toggle() && entry.status == "disabled",
                            "disable" => entry.can_toggle() && entry.status != "disabled",
                            "reconnect" => entry.can_reconnect(),
                            _ => false,
                        }
                })
                .map(|(index, entry)| MenuItem {
                    value: MenuAction::McpServer(index),
                    label: entry.name.clone(),
                    description: format!("{} · {}", entry.source, entry.status),
                    icon: None,
                    current: false,
                })
                .collect();
            return SlashArgumentCandidates::from_items(items, 0);
        }
        let prefix = argument.trim();
        let mut items = Vec::new();
        for (index, &(name, description, _)) in pp_mcp::SUBCOMMANDS.iter().enumerate() {
            if !name.starts_with(prefix) {
                continue;
            }
            let description = match name {
                "reconnect" => "Reconnect a server",
                "enable" => "Turn a server on",
                "disable" => "Turn a server off",
                _ if prefix.is_empty() => continue,
                _ => description,
            };
            items.push(MenuItem {
                value: MenuAction::McpSubcommand(index),
                label: name.into(),
                description: description.into(),
                icon: None,
                current: false,
            });
        }
        items.sort_by_key(|item| item.label != "reconnect");
        SlashArgumentCandidates::from_items(items, 0)
    }

    fn effort_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        let thinking = self
            .current_model
            .as_ref()
            .map(|model| model.thinking)
            .unwrap_or_default();
        let default_level = thinking.effective_default(self.default_think_level);
        let items: Vec<_> = thinking
            .levels()
            .filter(|level| level.as_str().starts_with(argument.trim()))
            .map(|level| MenuItem {
                value: MenuAction::Effort(level),
                label: if level == default_level {
                    format!("{} (default)", level.label())
                } else {
                    level.label().into()
                },
                description: match level {
                    ThinkLevel::None => "Disable thinking",
                    ThinkLevel::Low => "Light thinking",
                    ThinkLevel::Medium => "Moderate thinking",
                    ThinkLevel::High => "Deep thinking",
                    ThinkLevel::Xhigh => "Extra-deep thinking",
                    ThinkLevel::Max => "Highest level the model supports",
                }
                .into(),
                icon: None,
                current: level == self.think_level,
            })
            .collect();
        let preferred = items.iter().position(|item| item.current).unwrap_or(0);
        SlashArgumentCandidates::from_items(items, preferred)
    }

    fn permission_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        use pp_config::config::PermissionMode;

        let words: Vec<_> = argument.split_whitespace().collect();
        let trailing_space = argument.chars().last().is_some_and(char::is_whitespace);
        if words.len() > 1 || (words.len() == 1 && trailing_space) {
            let sub = words[0];
            if matches!(sub, "allow" | "prompt" | "deny")
                && ((words.len() == 1 && trailing_space) || (words.len() == 2 && !trailing_space))
            {
                let prefix = words.get(1).copied().unwrap_or("");
                if "--prefix".starts_with(prefix) {
                    return SlashArgumentCandidates {
                        items: vec![MenuItem {
                            value: MenuAction::PermissionPrefixFlag,
                            label: "--prefix".into(),
                            description: "Match any command starting with these tokens".into(),
                            icon: None,
                            current: false,
                        }],
                        preferred: 0,
                        allow_file_fallback: false,
                    };
                }
            }
            return SlashArgumentCandidates::empty(false);
        }

        let query = argument.trim().to_ascii_lowercase();
        let full_access_unlocked = self.permission.full_access_unlocked();
        let mut items = Vec::new();
        for mode in PermissionMode::ALL {
            if (mode != PermissionMode::FullAccess || full_access_unlocked)
                && (mode.as_str().to_ascii_lowercase().starts_with(&query)
                    || mode.title().to_ascii_lowercase().starts_with(&query))
            {
                items.push(MenuItem {
                    value: MenuAction::PermissionMode(mode),
                    label: format!("{} ({})", mode.title(), mode.as_str()),
                    description: mode.description().into(),
                    icon: None,
                    current: self.permission_mode == Some(mode),
                });
            }
        }
        for (index, (name, description, _)) in commands::PERMISSION_SUBCOMMANDS.iter().enumerate() {
            if name.starts_with(&query) {
                items.push(MenuItem {
                    value: MenuAction::PermissionSubcommand(index),
                    label: (*name).into(),
                    description: (*description).into(),
                    icon: None,
                    current: false,
                });
            }
        }
        SlashArgumentCandidates::from_items(items, 0)
    }

    fn sandbox_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        use pp_config::config::SandboxMode;
        if argument.split_whitespace().count() > 1 {
            return SlashArgumentCandidates::empty(false);
        }
        let prefix = argument.trim().to_ascii_lowercase();
        let items = SandboxMode::ALL
            .into_iter()
            .filter(|mode| mode.as_str().starts_with(&prefix))
            .map(|mode| MenuItem {
                value: MenuAction::SandboxMode(mode),
                label: mode.as_str().into(),
                description: match mode {
                    SandboxMode::Auto => "Enable workspace-write when sandbox backend is available",
                    SandboxMode::WorkspaceWrite => "Allow writes only in cwd and temp",
                    SandboxMode::ReadOnly => "Block writes across workspace",
                    SandboxMode::Off => "Disable sandbox for this session",
                }
                .into(),
                icon: None,
                current: false,
            })
            .collect();
        SlashArgumentCandidates::from_items(items, 0)
    }

    fn dump_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        if argument.split_whitespace().count() > 1 {
            return SlashArgumentCandidates::empty(false);
        }
        let prefix = argument.trim().to_ascii_lowercase();
        let items = pp_runtime::agent::DumpMode::ALL
            .into_iter()
            .filter(|mode| mode.as_str().starts_with(&prefix))
            .map(|mode| MenuItem {
                value: MenuAction::DumpMode(mode),
                label: mode.as_str().into(),
                description: mode.description().into(),
                icon: None,
                current: false,
            })
            .collect();
        SlashArgumentCandidates::from_items(items, 0)
    }

    fn copy_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        if argument.split_whitespace().count() > 1 {
            return SlashArgumentCandidates::empty(false);
        }
        let prefix = argument.trim().to_ascii_lowercase();
        let items = commands::CopyMode::ALL
            .into_iter()
            .filter(|mode| mode.as_str().starts_with(&prefix))
            .map(|mode| MenuItem {
                value: MenuAction::CopyMode(mode),
                label: mode.as_str().into(),
                description: mode.description().into(),
                icon: None,
                current: false,
            })
            .collect();
        SlashArgumentCandidates::from_items(items, 0)
    }

    fn setting_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        if argument.split_whitespace().count() > 1 {
            return SlashArgumentCandidates::empty(false);
        }
        let prefix = argument.trim().to_ascii_lowercase();
        let items = crate::settings::Tab::ALL
            .into_iter()
            .filter(|tab| tab.slug().starts_with(&prefix))
            .map(|tab| MenuItem {
                value: MenuAction::SettingTab(tab),
                label: tab.slug().into(),
                description: format!("Open {} tab in Settings TUI", tab.label()),
                icon: None,
                current: tab == crate::settings::Tab::General,
            })
            .collect();
        SlashArgumentCandidates::from_items(items, 0)
    }

    fn theme_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        use pp_config::config::{IconMode, Theme, ToolStyle};

        let words: Vec<_> = argument.split_whitespace().collect();
        let trailing_space = argument.chars().last().is_some_and(char::is_whitespace);
        let (prefix, has_icon, has_theme, has_tools) = if trailing_space || words.is_empty() {
            (
                "",
                words.iter().any(|word| IconMode::parse(word).is_some()),
                words.iter().any(|word| Theme::parse(word).is_some()),
                words.iter().any(|word| ToolStyle::parse(word).is_some()),
            )
        } else {
            let prefix = words.last().copied().unwrap_or("");
            let prior = &words[..words.len() - 1];
            (
                prefix,
                prior.iter().any(|word| IconMode::parse(word).is_some()),
                prior.iter().any(|word| Theme::parse(word).is_some()),
                prior.iter().any(|word| ToolStyle::parse(word).is_some()),
            )
        };
        let prefix_lower = prefix.to_ascii_lowercase();
        let mut items = Vec::new();
        if !has_icon {
            items.extend(
                IconMode::ALL
                    .into_iter()
                    .filter(|mode| mode.as_str().starts_with(&prefix_lower))
                    .map(|mode| MenuItem {
                        value: MenuAction::ThemeIcon(mode),
                        label: mode.as_str().into(),
                        description: format!("{} · {}", mode.label(), mode.description()),
                        icon: None,
                        current: mode == self.icons,
                    }),
            );
        }
        if !has_theme {
            items.extend(
                Theme::ALL
                    .into_iter()
                    .filter(|theme| theme.as_str().starts_with(&prefix_lower))
                    .map(|theme| MenuItem {
                        value: MenuAction::ThemeColor(theme),
                        label: theme.as_str().into(),
                        description: format!("{} · {}", theme.label(), theme.description()),
                        icon: None,
                        current: theme == self.theme,
                    }),
            );
        }
        if !has_tools && (!prefix_lower.is_empty() || !has_icon || has_theme) {
            items.extend(
                ToolStyle::ALL
                    .into_iter()
                    .filter(|style| style.as_str().starts_with(&prefix_lower))
                    .map(|style| MenuItem {
                        value: MenuAction::ThemeTool(style),
                        label: style.as_str().into(),
                        description: format!("{} · {}", style.label(), style.description()),
                        icon: None,
                        current: style == self.tool_style,
                    }),
            );
        }
        let preferred = items.iter().position(|item| item.current).unwrap_or(0);
        SlashArgumentCandidates::from_items(items, preferred)
    }

    fn hook_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        let words: Vec<_> = argument.split_whitespace().collect();
        let trailing_space = argument.chars().last().is_some_and(char::is_whitespace);
        if words.is_empty() || (words.len() == 1 && !trailing_space) {
            let prefix = words.first().copied().unwrap_or("");
            let mut items = Vec::new();
            for (index, (name, description, _)) in commands::HOOK_SUBCOMMANDS.iter().enumerate() {
                if name.starts_with(prefix) {
                    items.push(MenuItem {
                        value: MenuAction::HookSubcommand(index),
                        label: (*name).into(),
                        description: (*description).into(),
                        icon: None,
                        current: false,
                    });
                }
            }
            return SlashArgumentCandidates::from_items(items, 0);
        }
        let action = words[0];
        if !matches!(action, "enable" | "disable")
            || words.len() > 2
            || (words.len() == 2 && trailing_space)
        {
            return SlashArgumentCandidates::empty(false);
        }
        let prefix = words.get(1).copied().unwrap_or("");
        let Ok(listing) = &self.hook_listing else {
            return SlashArgumentCandidates::empty(false);
        };
        let mut next_number = 1usize;
        let mut items = Vec::new();
        for group in &listing.groups {
            for entry in &group.entries {
                if entry.native.is_none() {
                    continue;
                }
                let number = next_number;
                next_number += 1;
                let number_str = number.to_string();
                let matches_action = match action {
                    "enable" => !entry.enabled,
                    "disable" => entry.enabled,
                    _ => false,
                };
                if matches_action && number_str.starts_with(prefix) {
                    let status = if entry.enabled { "enabled" } else { "disabled" };
                    items.push(MenuItem {
                        value: MenuAction::HookNumber(number),
                        label: number_str,
                        description: format!(
                            "{} · {} ({status})",
                            group.event.as_str(),
                            commands::hooks::single_line(&entry.command)
                        ),
                        icon: None,
                        current: false,
                    });
                }
            }
        }
        SlashArgumentCandidates::from_items(items, 0)
    }

    fn skill_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        let words: Vec<_> = argument.split_whitespace().collect();
        let trailing_space = argument.chars().last().is_some_and(char::is_whitespace);
        if words.is_empty() || (words.len() == 1 && !trailing_space) {
            let prefix = words.first().copied().unwrap_or("");
            let mut items = Vec::new();
            for (index, (name, description, _)) in commands::SKILL_SUBCOMMANDS.iter().enumerate() {
                if name.starts_with(prefix) {
                    items.push(MenuItem {
                        value: MenuAction::SkillSubcommand(index),
                        label: (*name).into(),
                        description: (*description).into(),
                        icon: None,
                        current: false,
                    });
                }
            }
            return SlashArgumentCandidates::from_items(items, 0);
        }
        let sub = words[0];
        if sub == "sources" {
            if (words.len() == 1 && trailing_space) || (words.len() == 2 && !trailing_space) {
                let prefix = words.get(1).copied().unwrap_or("");
                let mut items = Vec::new();
                for (index, (name, description, _)) in
                    commands::SKILL_SOURCE_ACTIONS.iter().enumerate()
                {
                    if name.starts_with(prefix) {
                        items.push(MenuItem {
                            value: MenuAction::SkillSourceAction(index),
                            label: (*name).into(),
                            description: (*description).into(),
                            icon: None,
                            current: false,
                        });
                    }
                }
                return SlashArgumentCandidates::from_items(items, 0);
            }
            if matches!(words[1], "enable" | "disable")
                && ((words.len() == 2 && trailing_space) || (words.len() == 3 && !trailing_space))
            {
                let prefix = words.get(2).copied().unwrap_or("");
                let items = pp_config::skills::SkillSource::ALL
                    .into_iter()
                    .filter(|source| source.name().starts_with(prefix))
                    .map(|source| MenuItem {
                        value: MenuAction::SkillSource(source),
                        label: source.name().into(),
                        description: format!("{} skills source", source.name()),
                        icon: None,
                        current: false,
                    })
                    .collect();
                return SlashArgumentCandidates::from_items(items, 0);
            }
            return SlashArgumentCandidates::empty(false);
        }
        if matches!(sub, "enable" | "disable")
            && ((words.len() == 1 && trailing_space) || (words.len() == 2 && !trailing_space))
        {
            let prefix = words.get(1).copied().unwrap_or("");
            let items = self
                .invocable_skills
                .iter()
                .enumerate()
                .filter(|(_, skill)| skill.name.starts_with(prefix))
                .map(|(index, skill)| MenuItem {
                    value: MenuAction::SkillTarget(index),
                    label: skill.name.clone(),
                    description: skill.description.clone(),
                    icon: None,
                    current: false,
                })
                .collect();
            return SlashArgumentCandidates::from_items(items, 0);
        }
        SlashArgumentCandidates::empty(false)
    }

    fn stats_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        let words: Vec<_> = argument.split_whitespace().collect();
        let trailing_space =
            argument.is_empty() || argument.chars().last().is_some_and(char::is_whitespace);
        let (prior, prefix) = if trailing_space {
            (words.as_slice(), "")
        } else {
            let last = words.last().copied().unwrap_or("");
            (&words[..words.len().saturating_sub(1)], last)
        };
        if matches!(prior.last().copied(), Some("--host" | "--port")) {
            return SlashArgumentCandidates::empty(false);
        }
        let has_host = prior
            .iter()
            .any(|word| *word == "--host" || word.starts_with("--host="));
        let has_port = prior
            .iter()
            .any(|word| *word == "--port" || word.starts_with("--port="));
        let has_no_open = prior.contains(&"--no-open");
        let mut items = Vec::new();
        for (index, (flag, description, _)) in commands::STATS_OPTIONS.iter().enumerate() {
            let used = match *flag {
                "--host" => has_host,
                "--port" => has_port,
                "--no-open" => has_no_open,
                _ => false,
            };
            if !used && flag.starts_with(prefix) {
                items.push(MenuItem {
                    value: MenuAction::StatsOption(index),
                    label: (*flag).into(),
                    description: (*description).into(),
                    icon: None,
                    current: false,
                });
            }
        }
        SlashArgumentCandidates::from_items(items, 0)
    }

    fn plan_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        let words: Vec<_> = argument.split_whitespace().collect();
        let trailing_space = argument.chars().last().is_some_and(char::is_whitespace);
        if words.len() > 1 || (words.len() == 1 && trailing_space) {
            return SlashArgumentCandidates::empty(true);
        }
        let prefix = words.first().copied().unwrap_or("");
        let items: Vec<_> = commands::PLAN_SUBCOMMANDS
            .iter()
            .enumerate()
            .filter(|(_, (name, _))| name.starts_with(prefix))
            .map(|(index, (name, description))| MenuItem {
                value: MenuAction::PlanSubcommand(index),
                label: (*name).into(),
                description: (*description).into(),
                icon: None,
                current: false,
            })
            .collect();
        SlashArgumentCandidates {
            items,
            preferred: 0,
            allow_file_fallback: true,
        }
    }

    fn help_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        if argument.split_whitespace().count() > 1 {
            return SlashArgumentCandidates::empty(false);
        }
        let query = argument
            .trim()
            .strip_prefix('/')
            .unwrap_or_else(|| argument.trim())
            .to_ascii_lowercase();
        let mut items = Vec::new();
        for (index, spec) in crate::COMMANDS.iter().enumerate() {
            let name = spec.name.strip_prefix('/').unwrap_or(spec.name);
            if query.is_empty()
                || name.to_ascii_lowercase().starts_with(&query)
                || spec.aliases.iter().any(|a| {
                    a.strip_prefix('/')
                        .unwrap_or(a)
                        .to_ascii_lowercase()
                        .starts_with(&query)
                })
            {
                items.push(MenuItem {
                    value: MenuAction::HelpCommand(index),
                    label: name.to_owned(),
                    description: spec.description.to_owned(),
                    icon: None,
                    current: false,
                });
            }
        }
        for (index, file) in self.file_commands.entries.iter().enumerate() {
            let name = file.name.strip_prefix('/').unwrap_or(&file.name);
            if query.is_empty() || name.to_ascii_lowercase().starts_with(&query) {
                items.push(MenuItem {
                    value: MenuAction::HelpFileCommand(index),
                    label: name.to_owned(),
                    description: file.description.clone(),
                    icon: None,
                    current: false,
                });
            }
        }
        for (index, skill) in self.invocable_skills.iter().enumerate() {
            if query.is_empty() || skill.name.to_ascii_lowercase().starts_with(&query) {
                items.push(MenuItem {
                    value: MenuAction::HelpSkill(index),
                    label: skill.name.clone(),
                    description: skill.description.clone(),
                    icon: None,
                    current: false,
                });
            }
        }
        SlashArgumentCandidates::from_items(items, 0)
    }

    #[cfg(debug_assertions)]
    fn web_search_candidates(&self, argument: &str) -> SlashArgumentCandidates {
        let words: Vec<_> = argument.split_whitespace().collect();
        let trailing_space =
            argument.is_empty() || argument.chars().last().is_some_and(char::is_whitespace);
        let (prior, prefix) = if trailing_space {
            (words.as_slice(), "")
        } else {
            let last = words.last().copied().unwrap_or("");
            (&words[..words.len().saturating_sub(1)], last)
        };
        if prior.last().copied() == Some("--provider") {
            let prefix_lower = prefix.to_ascii_lowercase();
            let items = pp_config::config::WebSearchProvider::ALL
                .into_iter()
                .filter(|provider| provider.as_str().starts_with(&prefix_lower))
                .map(|provider| MenuItem {
                    value: MenuAction::WebSearchProvider(provider),
                    label: provider.as_str().into(),
                    description: format!("Use {} web search provider", provider.as_str()),
                    icon: None,
                    current: false,
                })
                .collect();
            return SlashArgumentCandidates::from_items(items, 0);
        }
        let has_provider = prior
            .iter()
            .any(|word| *word == "--provider" || word.starts_with("--provider="));
        if !has_provider && prior.is_empty() && "--provider".starts_with(prefix) {
            return SlashArgumentCandidates {
                items: vec![MenuItem {
                    value: MenuAction::WebSearchOption,
                    label: "--provider".into(),
                    description: "Override the web_search provider for this probe".into(),
                    icon: None,
                    current: false,
                }],
                preferred: 0,
                allow_file_fallback: true,
            };
        }
        SlashArgumentCandidates::empty(true)
    }
}
