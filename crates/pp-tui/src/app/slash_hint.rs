//! Slash command argument completion candidates, contextual argument hints, and menu action
//! application.

use crate::{App, MenuAction, MenuItem, PendingKind, ThinkLevel, commands, editor};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlashArgumentHint {
    /// Inline ghost placeholder rendered after the cursor when waiting for the current slot.
    pub(crate) placeholder: String,
    /// Concise usage string for the active command or subcommand.
    pub(crate) usage: String,
}

pub(crate) struct SlashArgumentCandidates {
    pub(crate) items: Vec<MenuItem<MenuAction>>,
    pub(crate) label_hints: Vec<Option<String>>,
    pub(crate) preferred: usize,
    /// When true and `items` is empty, fall back to `@` file completion.
    pub(crate) allow_file_fallback: bool,
}

impl SlashArgumentCandidates {
    fn empty(allow_file_fallback: bool) -> Self {
        Self {
            items: Vec::new(),
            label_hints: Vec::new(),
            preferred: 0,
            allow_file_fallback,
        }
    }

    fn from_items(items: Vec<MenuItem<MenuAction>>, preferred: usize) -> Self {
        Self {
            items,
            label_hints: Vec::new(),
            preferred,
            allow_file_fallback: false,
        }
    }
}

impl App {
    /// Computes contextual inline placeholder and usage text when the single-line draft starts
    /// with a known slash command followed by whitespace.
    pub(crate) fn slash_argument_hint(&self) -> Option<SlashArgumentHint> {
        if self.shell_mode
            || self.queue_menu
            || !self.completion_input_focused()
            || self.plan_panel.is_some()
            || self.input.lines().len() != 1
        {
            return None;
        }
        let line = self.input.lines()[0].trim_start();
        if !line.starts_with('/') {
            return None;
        }
        let (cmd, rest) = line.split_once(char::is_whitespace)?;
        let words: Vec<&str> = rest.split_whitespace().collect();
        let trailing_space =
            rest.is_empty() || rest.chars().last().is_some_and(char::is_whitespace);

        match cmd {
            "/btw" => Some(SlashArgumentHint {
                placeholder: if words.is_empty() {
                    "<question>".into()
                } else {
                    String::new()
                },
                usage: "/btw <question>".into(),
            }),
            "/compact" => Some(SlashArgumentHint {
                placeholder: if words.is_empty() {
                    "[focus]".into()
                } else {
                    String::new()
                },
                usage: "/compact [focus]".into(),
            }),
            "/rename" => Some(SlashArgumentHint {
                placeholder: if words.is_empty() {
                    "[name]".into()
                } else {
                    String::new()
                },
                usage: "/rename [name]".into(),
            }),
            "/simplify" => Some(SlashArgumentHint {
                placeholder: if words.is_empty() {
                    "[focus]".into()
                } else {
                    String::new()
                },
                usage: "/simplify [focus]".into(),
            }),
            "/plan" => Some(SlashArgumentHint {
                placeholder: if words.is_empty() {
                    "[view|prompt]".into()
                } else {
                    String::new()
                },
                usage: "/plan [view|prompt]".into(),
            }),
            "/dump" => Some(SlashArgumentHint {
                placeholder: if words.is_empty() {
                    "<all|result>".into()
                } else {
                    String::new()
                },
                usage: "/dump <all|result>".into(),
            }),
            "/copy" => Some(SlashArgumentHint {
                placeholder: if words.is_empty() {
                    "[response|code]".into()
                } else {
                    String::new()
                },
                usage: "/copy [response|code]".into(),
            }),
            "/help" => Some(SlashArgumentHint {
                placeholder: if words.is_empty() {
                    "[command]".into()
                } else {
                    String::new()
                },
                usage: "/help [command]".into(),
            }),
            "/effort" | "/think" => Some(SlashArgumentHint {
                placeholder: if words.is_empty() {
                    "[none|low|medium|high|xhigh|max]".into()
                } else {
                    String::new()
                },
                usage: "/effort [none|low|medium|high|xhigh|max]".into(),
            }),
            "/sandbox" => Some(SlashArgumentHint {
                placeholder: if words.is_empty() {
                    "[auto|workspace-write|read-only|off]".into()
                } else {
                    String::new()
                },
                usage: "/sandbox [auto|workspace-write|read-only|off]".into(),
            }),
            "/setting" | "/settings" | "/config" => Some(SlashArgumentHint {
                placeholder: if words.is_empty() {
                    "[general|roles|themes|skills|hooks]".into()
                } else {
                    String::new()
                },
                usage: "/setting [general|roles|themes|skills|hooks]".into(),
            }),
            "/themes" | "/theme" => Some(themes_argument_hint(&words, trailing_space)),
            "/mcp" => Some(mcp_argument_hint(&words, trailing_space)),
            "/hooks" => Some(hooks_argument_hint(&words, trailing_space)),
            "/skills" => Some(skills_argument_hint(&words, trailing_space)),
            "/permissions" => Some(permissions_argument_hint(&words, trailing_space)),
            "/plugins" | "/plugin" => Some(plugins_argument_hint(&words, trailing_space)),
            "/stats" => Some(stats_argument_hint(&words, trailing_space)),
            #[cfg(debug_assertions)]
            "/test-web-search" => Some(test_web_search_argument_hint(&words, trailing_space)),
            _ => {
                if let Some(file) = self.file_commands.entries.iter().find(|f| f.name == cmd) {
                    let hint = file.effective_argument_hint()?;
                    return Some(SlashArgumentHint {
                        placeholder: if words.is_empty() {
                            hint.to_string()
                        } else {
                            String::new()
                        },
                        usage: format!("{} {hint}", file.name),
                    });
                }
                let raw = cmd.strip_prefix('/')?;
                let skill = self.invocable_skills.iter().find(|skill| {
                    skill.name == raw
                        || skill
                            .plugin_name
                            .as_deref()
                            .is_some_and(|plugin| raw == format!("{plugin}:{}", skill.name))
                })?;
                let hint = skill.argument_hint.as_deref()?;
                Some(SlashArgumentHint {
                    placeholder: if words.is_empty() {
                        hint.to_owned()
                    } else {
                        String::new()
                    },
                    usage: format!("{cmd} {hint}"),
                })
            }
        }
    }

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
        let mut label_hints = Vec::new();
        for (index, (name, description, _)) in commands::PLUGIN_SUBCOMMANDS.iter().enumerate() {
            if name.starts_with(prefix) {
                items.push(MenuItem {
                    value: MenuAction::PluginSubcommand(index),
                    label: (*name).into(),
                    description: (*description).into(),
                    icon: None,
                    current: false,
                });
                label_hints.push(commands::plugin_subcommand_arg_hint(name).map(str::to_owned));
            }
        }
        SlashArgumentCandidates {
            items,
            label_hints,
            preferred: 0,
            allow_file_fallback: false,
        }
    }

    fn plugin_marketplace_candidates(
        &self,
        rest: &[&str],
        trailing_space: bool,
    ) -> SlashArgumentCandidates {
        if rest.is_empty() || (rest.len() == 1 && !trailing_space) {
            let prefix = rest.first().copied().unwrap_or("");
            let mut items = Vec::new();
            let mut label_hints = Vec::new();
            for (index, (name, description, hint)) in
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
                    label_hints.push(hint.map(str::to_owned));
                }
            }
            return SlashArgumentCandidates {
                items,
                label_hints,
                preferred: 0,
                allow_file_fallback: false,
            };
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
        let mut label_hints = Vec::new();
        for (index, (name, description, arg)) in pp_mcp::SUBCOMMANDS.iter().enumerate() {
            if name.starts_with(prefix) {
                items.push(MenuItem {
                    value: MenuAction::McpSubcommand(index),
                    label: (*name).into(),
                    description: (*description).into(),
                    icon: None,
                    current: false,
                });
                label_hints.push((*arg).then(|| "<name>".to_owned()));
            }
        }
        SlashArgumentCandidates {
            items,
            label_hints,
            preferred: 0,
            allow_file_fallback: false,
        }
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
                        label_hints: vec![Some("<cmd...>".into())],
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
        let mut label_hints = Vec::new();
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
                label_hints.push(None);
            }
        }
        for (index, (name, description, hint)) in
            commands::PERMISSION_SUBCOMMANDS.iter().enumerate()
        {
            if name.starts_with(&query) {
                items.push(MenuItem {
                    value: MenuAction::PermissionSubcommand(index),
                    label: (*name).into(),
                    description: (*description).into(),
                    icon: None,
                    current: false,
                });
                label_hints.push(hint.map(str::to_owned));
            }
        }
        SlashArgumentCandidates {
            items,
            label_hints,
            preferred: 0,
            allow_file_fallback: false,
        }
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
        let items = super::super::settings::Tab::ALL
            .into_iter()
            .filter(|tab| tab.slug().starts_with(&prefix))
            .map(|tab| MenuItem {
                value: MenuAction::SettingTab(tab),
                label: tab.slug().into(),
                description: format!("Open {} tab in Settings TUI", tab.label()),
                icon: None,
                current: tab == super::super::settings::Tab::General,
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
            let mut label_hints = Vec::new();
            for (index, (name, description, hint)) in commands::HOOK_SUBCOMMANDS.iter().enumerate()
            {
                if name.starts_with(prefix) {
                    items.push(MenuItem {
                        value: MenuAction::HookSubcommand(index),
                        label: (*name).into(),
                        description: (*description).into(),
                        icon: None,
                        current: false,
                    });
                    label_hints.push(hint.map(str::to_owned));
                }
            }
            return SlashArgumentCandidates {
                items,
                label_hints,
                preferred: 0,
                allow_file_fallback: false,
            };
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
            let mut label_hints = Vec::new();
            for (index, (name, description, hint)) in commands::SKILL_SUBCOMMANDS.iter().enumerate()
            {
                if name.starts_with(prefix) {
                    items.push(MenuItem {
                        value: MenuAction::SkillSubcommand(index),
                        label: (*name).into(),
                        description: (*description).into(),
                        icon: None,
                        current: false,
                    });
                    label_hints.push(hint.map(str::to_owned));
                }
            }
            return SlashArgumentCandidates {
                items,
                label_hints,
                preferred: 0,
                allow_file_fallback: false,
            };
        }
        let sub = words[0];
        if sub == "sources" {
            if (words.len() == 1 && trailing_space) || (words.len() == 2 && !trailing_space) {
                let prefix = words.get(1).copied().unwrap_or("");
                let mut items = Vec::new();
                let mut label_hints = Vec::new();
                for (index, (name, description, hint)) in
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
                        label_hints.push(hint.map(str::to_owned));
                    }
                }
                return SlashArgumentCandidates {
                    items,
                    label_hints,
                    preferred: 0,
                    allow_file_fallback: false,
                };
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
        let mut label_hints = Vec::new();
        for (index, (flag, description, hint)) in commands::STATS_OPTIONS.iter().enumerate() {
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
                label_hints.push(hint.map(str::to_owned));
            }
        }
        SlashArgumentCandidates {
            items,
            label_hints,
            preferred: 0,
            allow_file_fallback: false,
        }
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
            label_hints: Vec::new(),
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
        SlashArgumentCandidates {
            items,
            label_hints: Vec::new(),
            preferred: 0,
            allow_file_fallback: false,
        }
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
                label_hints: vec![Some("<PROVIDER>".into())],
                preferred: 0,
                allow_file_fallback: true,
            };
        }
        SlashArgumentCandidates::empty(true)
    }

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

fn themes_argument_hint(words: &[&str], trailing_space: bool) -> SlashArgumentHint {
    use pp_config::config::{IconMode, Theme, ToolStyle};

    let mut has_icon = false;
    let mut has_theme = false;
    let mut has_tools = false;
    let inspect = if trailing_space {
        words
    } else {
        &words[..words.len().saturating_sub(1)]
    };
    for word in inspect {
        if IconMode::parse(word).is_some() {
            has_icon = true;
        } else if Theme::parse(word).is_some() {
            has_theme = true;
        } else if ToolStyle::parse(word).is_some() {
            has_tools = true;
        }
    }
    let placeholder = if trailing_space {
        let mut parts = Vec::new();
        if !has_icon {
            parts.push("[nerd|unicode|ascii]");
        }
        if !has_theme {
            parts.push("[THEME]");
        }
        if !has_tools {
            parts.push("[TOOL_STYLE]");
        }
        parts.join(" ")
    } else {
        String::new()
    };
    SlashArgumentHint {
        placeholder,
        usage: "/themes [nerd|unicode|ascii] [THEME] [TOOL_STYLE]".into(),
    }
}

fn mcp_argument_hint(words: &[&str], trailing_space: bool) -> SlashArgumentHint {
    match (words, trailing_space) {
        ([], _) => SlashArgumentHint {
            placeholder: "[list|enable|disable|reconnect|reload|help]".into(),
            usage: "/mcp [list|enable <name>|disable <name>|reconnect <name>|reload|help]".into(),
        },
        (["enable"], true) => SlashArgumentHint {
            placeholder: "<name>".into(),
            usage: "/mcp enable <name>".into(),
        },
        (["enable", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/mcp enable <name>".into(),
        },
        (["disable"], true) => SlashArgumentHint {
            placeholder: "<name>".into(),
            usage: "/mcp disable <name>".into(),
        },
        (["disable", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/mcp disable <name>".into(),
        },
        (["reconnect"], true) => SlashArgumentHint {
            placeholder: "<name>".into(),
            usage: "/mcp reconnect <name>".into(),
        },
        (["reconnect", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/mcp reconnect <name>".into(),
        },
        _ => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/mcp [list|enable <name>|disable <name>|reconnect <name>|reload|help]".into(),
        },
    }
}

fn hooks_argument_hint(words: &[&str], trailing_space: bool) -> SlashArgumentHint {
    match (words, trailing_space) {
        ([], _) => SlashArgumentHint {
            placeholder: "[list|enable|disable]".into(),
            usage: "/hooks [list|enable ID|disable ID]".into(),
        },
        (["enable"], true) => SlashArgumentHint {
            placeholder: "<ID>".into(),
            usage: "/hooks enable <ID>".into(),
        },
        (["enable", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/hooks enable <ID>".into(),
        },
        (["disable"], true) => SlashArgumentHint {
            placeholder: "<ID>".into(),
            usage: "/hooks disable <ID>".into(),
        },
        (["disable", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/hooks disable <ID>".into(),
        },
        _ => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/hooks [list|enable ID|disable ID]".into(),
        },
    }
}

fn skills_argument_hint(words: &[&str], trailing_space: bool) -> SlashArgumentHint {
    match (words, trailing_space) {
        ([], _) => SlashArgumentHint {
            placeholder: "[enable|disable|sources]".into(),
            usage: "/skills [enable NAME|disable NAME|sources [enable|disable claude|codex]]"
                .into(),
        },
        (["enable"], true) => SlashArgumentHint {
            placeholder: "<NAME>".into(),
            usage: "/skills enable <NAME>".into(),
        },
        (["enable", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/skills enable <NAME>".into(),
        },
        (["disable"], true) => SlashArgumentHint {
            placeholder: "<NAME>".into(),
            usage: "/skills disable <NAME>".into(),
        },
        (["disable", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/skills disable <NAME>".into(),
        },
        (["sources"], true) => SlashArgumentHint {
            placeholder: "[enable|disable]".into(),
            usage: "/skills sources [enable|disable claude|codex]".into(),
        },
        (["sources", "enable"], true) => SlashArgumentHint {
            placeholder: "<claude|codex>".into(),
            usage: "/skills sources enable <claude|codex>".into(),
        },
        (["sources", "disable"], true) => SlashArgumentHint {
            placeholder: "<claude|codex>".into(),
            usage: "/skills sources disable <claude|codex>".into(),
        },
        (["sources", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/skills sources [enable|disable claude|codex]".into(),
        },
        _ => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/skills [enable NAME|disable NAME|sources [enable|disable claude|codex]]"
                .into(),
        },
    }
}

fn permissions_argument_hint(words: &[&str], trailing_space: bool) -> SlashArgumentHint {
    match (words, trailing_space) {
        ([], _) => SlashArgumentHint {
            placeholder: "[mode|rules|allow|prompt|deny|revoke]".into(),
            usage: "/permissions [plan|manual|acceptEdits|auto|fullAccess|rules|allow|prompt|deny|revoke]".into(),
        },
        ([sub @ ("allow" | "prompt" | "deny")], true) => SlashArgumentHint {
            placeholder: "[--prefix] <cmd...>".into(),
            usage: format!("/permissions {sub} [--prefix] <cmd...>"),
        },
        ([sub @ ("allow" | "prompt" | "deny"), "--prefix"], true) => SlashArgumentHint {
            placeholder: "<cmd...>".into(),
            usage: format!("/permissions {sub} --prefix <cmd...>"),
        },
        ([sub @ ("allow" | "prompt" | "deny"), ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: format!("/permissions {sub} [--prefix] <cmd...>"),
        },
        (["revoke"], true) => SlashArgumentHint {
            placeholder: "<index|rule>".into(),
            usage: "/permissions revoke <index|rule>".into(),
        },
        (["revoke", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/permissions revoke <index|rule>".into(),
        },
        _ => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/permissions [plan|manual|acceptEdits|auto|fullAccess|rules|allow|prompt|deny|revoke]".into(),
        },
    }
}

fn plugins_argument_hint(words: &[&str], trailing_space: bool) -> SlashArgumentHint {
    match (words, trailing_space) {
        ([], _) => SlashArgumentHint {
            placeholder: "[subcommand]".into(),
            usage: "/plugins [discover|list|install TARGET|uninstall NAME|enable NAME|disable NAME|update [NAME]|reload|marketplace ...]".into(),
        },
        (["install"], true) => SlashArgumentHint {
            placeholder: "<target>".into(),
            usage: "/plugins install <target>".into(),
        },
        (["install", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/plugins install <target>".into(),
        },
        ([sub @ ("enable" | "disable" | "uninstall" | "remove")], true) => SlashArgumentHint {
            placeholder: "<name>".into(),
            usage: format!("/plugins {sub} <name>"),
        },
        ([sub @ ("enable" | "disable" | "uninstall" | "remove"), ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: format!("/plugins {sub} <name>"),
        },
        (["update"], true) => SlashArgumentHint {
            placeholder: "[name]".into(),
            usage: "/plugins update [name]".into(),
        },
        (["update", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/plugins update [name]".into(),
        },
        (["marketplace"], true) => SlashArgumentHint {
            placeholder: "<add|list|update|auto-update|remove>".into(),
            usage: "/plugins marketplace <add|list|update|auto-update|remove>".into(),
        },
        (["marketplace", "add"], true) => SlashArgumentHint {
            placeholder: "<source>".into(),
            usage: "/plugins marketplace add <source>".into(),
        },
        (["marketplace", "add", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/plugins marketplace add <source>".into(),
        },
        (["marketplace", sub @ ("list" | "update")], true) => SlashArgumentHint {
            placeholder: "[name]".into(),
            usage: format!("/plugins marketplace {sub} [name]"),
        },
        (["marketplace", sub @ ("list" | "update"), ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: format!("/plugins marketplace {sub} [name]"),
        },
        (["marketplace", sub @ ("remove" | "rm")], true) => SlashArgumentHint {
            placeholder: "<name>".into(),
            usage: format!("/plugins marketplace {sub} <name>"),
        },
        (["marketplace", sub @ ("remove" | "rm"), ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: format!("/plugins marketplace {sub} <name>"),
        },
        (["marketplace", "auto-update"], true) => SlashArgumentHint {
            placeholder: "<name> <on|off>".into(),
            usage: "/plugins marketplace auto-update <name> <on|off>".into(),
        },
        (["marketplace", "auto-update", _], true) => SlashArgumentHint {
            placeholder: "<on|off>".into(),
            usage: "/plugins marketplace auto-update <name> <on|off>".into(),
        },
        (["marketplace", "auto-update", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/plugins marketplace auto-update <name> <on|off>".into(),
        },
        (["marketplace", ..], _) => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/plugins marketplace <add|list|update|auto-update|remove>".into(),
        },
        _ => SlashArgumentHint {
            placeholder: String::new(),
            usage: "/plugins [discover|list|install TARGET|uninstall NAME|enable NAME|disable NAME|update [NAME]|reload|marketplace ...]".into(),
        },
    }
}

fn stats_argument_hint(words: &[&str], trailing_space: bool) -> SlashArgumentHint {
    let usage = "/stats [--host IP] [--port PORT] [--no-open]".to_owned();
    if !trailing_space {
        return SlashArgumentHint {
            placeholder: String::new(),
            usage,
        };
    }
    if words.last().copied() == Some("--host") {
        return SlashArgumentHint {
            placeholder: "<IP>".into(),
            usage,
        };
    }
    if words.last().copied() == Some("--port") {
        return SlashArgumentHint {
            placeholder: "<PORT>".into(),
            usage,
        };
    }
    let has_host = words
        .iter()
        .any(|word| *word == "--host" || word.starts_with("--host="));
    let has_port = words
        .iter()
        .any(|word| *word == "--port" || word.starts_with("--port="));
    let has_no_open = words.contains(&"--no-open");
    let mut parts = Vec::new();
    if !has_host {
        parts.push("[--host IP]");
    }
    if !has_port {
        parts.push("[--port PORT]");
    }
    if !has_no_open {
        parts.push("[--no-open]");
    }
    SlashArgumentHint {
        placeholder: parts.join(" "),
        usage,
    }
}

#[cfg(debug_assertions)]
fn test_web_search_argument_hint(words: &[&str], trailing_space: bool) -> SlashArgumentHint {
    let usage = "/test-web-search [--provider PROVIDER] [QUERY]".to_owned();
    if !trailing_space {
        return SlashArgumentHint {
            placeholder: String::new(),
            usage,
        };
    }
    if words.last().copied() == Some("--provider") {
        return SlashArgumentHint {
            placeholder: "<PROVIDER>".into(),
            usage,
        };
    }
    let has_provider = words
        .iter()
        .any(|word| *word == "--provider" || word.starts_with("--provider="));
    let has_query = if has_provider {
        // Count tokens after skipping `--provider <val>` or `--provider=<val>`.
        let mut idx = 0;
        let mut query_words = 0;
        while idx < words.len() {
            if words[idx] == "--provider" {
                idx += 2;
            } else if words[idx].starts_with("--provider=") {
                idx += 1;
            } else {
                query_words += 1;
                idx += 1;
            }
        }
        query_words > 0
    } else {
        !words.is_empty()
    };
    let placeholder = if has_query {
        String::new()
    } else if has_provider {
        "[QUERY]".into()
    } else {
        "[--provider PROVIDER] [QUERY]".into()
    };
    SlashArgumentHint { placeholder, usage }
}
