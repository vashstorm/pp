use crate::{
    App, COMMANDS, CancellationToken, EFFORT_HINT, Level, MenuAction, MenuItem, PendingKind,
    SelectionMenu, State, ThinkLevel, WorkerCommand, editor, files, key_hint, platform_text,
};

const COMMAND_PREFIX_RANK: u8 = 1;

impl App {
    /// Completion follows main input box focus and is never gated on background task state.
    pub(crate) fn completion_input_focused(&self) -> bool {
        !self.has_input_modal()
            && self.btw_panel.is_none()
            && self
                .mcp_panel
                .as_ref()
                .is_none_or(|panel| panel.allows_input())
            && self
                .plugin_panel
                .as_ref()
                .is_none_or(|panel| panel.allows_input())
            && self.plan_panel.as_ref().is_none_or(|panel| {
                panel.input_focused()
                    && !matches!(self.state, State::PreparingExecution | State::ChangingPlan)
            })
    }

    pub(crate) fn refresh_candidates(&mut self, edited: bool) {
        // A regular edit cancels the pending page request; a late page is still cached, so
        // loaded content is never lost.
        if edited {
            self.history_waiting_up = false;
        }
        if let Some(panel) = &mut self.model_panel {
            panel.refresh(
                &self.choices,
                self.current_model
                    .as_ref()
                    .map(|choice| choice.reference.as_str()),
                self.default_model_reference.as_deref(),
                &self.favorite_models,
                &self.model_usage,
                self.pending_think
                    .map_or(self.think_level, |(_, level)| level),
                self.default_think_level,
                edited,
            );
            return;
        }
        if self.queue_menu {
            self.refresh_pending_menu();
            return;
        }
        if self.shell_mode {
            self.file_query = None;
            self.menu = None;
            return;
        }
        if edited {
            self.menu_dismissed = false;
        }
        if !self.completion_input_focused() || self.menu_dismissed {
            self.file_query = None;
            self.menu = None;
            return;
        }
        // Completion only edits the draft; whether execution is allowed is still decided by the
        // submission entry point from the current state. Plan discussion input is a body and
        // completes only resources; regular command completion requires a single-line draft.
        let input = if self.plan_panel.is_none() && self.input.lines().len() == 1 {
            self.input.lines()[0].trim_start()
        } else {
            ""
        };
        let argument = input.split_once(char::is_whitespace);
        if let Some(("/model" | "/models", query)) = argument {
            let query = query.to_owned();
            self.open_model_panel(&query, false);
            return;
        }
        let mut preferred = 0;
        let items = match argument {
            Some(("/plugins" | "/plugin", argument)) => {
                let words: Vec<_> = argument.split_whitespace().collect();
                if words.len() > 1 || argument.ends_with(char::is_whitespace) && !words.is_empty() {
                    let action = words[0];
                    let prefix = words.get(1).copied().unwrap_or("");
                    let guard = self.plugins.lock().ok();
                    guard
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
                                                entry.origin
                                                    == pp_config::plugins::PluginOrigin::Installed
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
                                        (
                                            pp_config::plugins::PluginOrigin::Installed,
                                            Some(mkt),
                                        ) => {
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
                        .unwrap_or_default()
                } else {
                    crate::commands::PLUGIN_SUBCOMMANDS
                        .iter()
                        .enumerate()
                        .filter(|(_, (name, _, _))| name.starts_with(argument.trim()))
                        .map(|(index, (name, description, arg))| MenuItem {
                            value: MenuAction::PluginSubcommand(index),
                            label: (*name).into(),
                            description: format!(
                                "{description}{}",
                                if *arg { " · <name>" } else { "" }
                            ),
                            icon: None,
                            current: false,
                        })
                        .collect()
                }
            }
            Some(("/mcp", argument)) => {
                let words: Vec<_> = argument.split_whitespace().collect();
                if words.len() > 1 || argument.ends_with(char::is_whitespace) && !words.is_empty() {
                    let action = words[0];
                    let prefix = words.get(1).copied().unwrap_or("");
                    self.mcp_view
                        .entries
                        .iter()
                        .enumerate()
                        .filter(|(_, entry)| {
                            entry.name.starts_with(prefix)
                                && match action {
                                    "enable" => entry.status == "disabled",
                                    "disable" => entry.status != "disabled",
                                    "reconnect" => entry.status != "disabled",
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
                        .collect()
                } else {
                    pp_mcp::SUBCOMMANDS
                        .iter()
                        .enumerate()
                        .filter(|(_, (name, _, _))| name.starts_with(argument.trim()))
                        .map(|(index, (name, description, arg))| MenuItem {
                            value: MenuAction::McpSubcommand(index),
                            label: (*name).into(),
                            description: format!(
                                "{description}{}",
                                if *arg { " · <name>" } else { "" }
                            ),
                            icon: None,
                            current: false,
                        })
                        .collect()
                }
            }
            Some(("/effort" | "/think", argument)) => {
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
                preferred = items.iter().position(|item| item.current).unwrap_or(0);
                items
            }
            Some(("/permissions", argument)) => {
                use pp_config::config::PermissionMode;
                let query = argument.trim().to_ascii_lowercase();
                let full_access_unlocked = self.permission.full_access_unlocked();
                PermissionMode::ALL
                    .into_iter()
                    .filter(|mode| {
                        (*mode != PermissionMode::FullAccess || full_access_unlocked)
                            && (mode.as_str().to_ascii_lowercase().starts_with(&query)
                                || mode.title().to_ascii_lowercase().starts_with(&query))
                    })
                    .map(|mode| MenuItem {
                        value: MenuAction::PermissionMode(mode),
                        label: format!("{} ({})", mode.title(), mode.as_str()),
                        description: mode.description().into(),
                        icon: None,
                        current: self.permission_mode == Some(mode),
                    })
                    .collect()
            }
            Some(("/sandbox", argument)) => {
                use pp_config::config::SandboxMode;
                let prefix = argument.trim().to_ascii_lowercase();
                SandboxMode::ALL
                    .into_iter()
                    .filter(|mode| mode.as_str().starts_with(&prefix))
                    .map(|mode| MenuItem {
                        value: MenuAction::SandboxMode(mode),
                        label: mode.as_str().into(),
                        description: match mode {
                            SandboxMode::Auto => {
                                "Enable workspace-write when sandbox backend is available"
                            }
                            SandboxMode::WorkspaceWrite => "Allow writes only in cwd and temp",
                            SandboxMode::ReadOnly => "Block writes across workspace",
                            SandboxMode::Off => "Disable sandbox for this session",
                        }
                        .into(),
                        icon: None,
                        current: false,
                    })
                    .collect()
            }
            Some(("/dump", argument)) => {
                if argument.split_whitespace().count() > 1 {
                    Vec::new()
                } else {
                    let prefix = argument.trim().to_ascii_lowercase();
                    pp_runtime::agent::DumpMode::ALL
                        .into_iter()
                        .filter(|mode| mode.as_str().starts_with(&prefix))
                        .map(|mode| MenuItem {
                            value: MenuAction::DumpMode(mode),
                            label: mode.as_str().into(),
                            description: mode.description().into(),
                            icon: None,
                            current: false,
                        })
                        .collect()
                }
            }
            Some(("/copy", argument)) => {
                if argument.split_whitespace().count() > 1 {
                    Vec::new()
                } else {
                    let prefix = argument.trim().to_ascii_lowercase();
                    crate::commands::CopyMode::ALL
                        .into_iter()
                        .filter(|mode| mode.as_str().starts_with(&prefix))
                        .map(|mode| MenuItem {
                            value: MenuAction::CopyMode(mode),
                            label: mode.as_str().into(),
                            description: mode.description().into(),
                            icon: None,
                            current: false,
                        })
                        .collect()
                }
            }
            Some(("/settings" | "/setting" | "/config", argument)) => {
                if argument.split_whitespace().count() > 1 {
                    Vec::new()
                } else {
                    let prefix = argument.trim().to_ascii_lowercase();
                    super::super::settings::Tab::ALL
                        .into_iter()
                        .filter(|tab| tab.slug().starts_with(&prefix))
                        .map(|tab| MenuItem {
                            value: MenuAction::SettingTab(tab),
                            label: tab.slug().into(),
                            description: format!("Open {} tab in Settings TUI", tab.label()),
                            icon: None,
                            current: tab == super::super::settings::Tab::General,
                        })
                        .collect()
                }
            }
            Some(("/themes" | "/theme", argument)) => {
                use pp_config::config::{IconMode, Theme, ToolStyle};

                let words: Vec<_> = argument.split_whitespace().collect();
                let trailing_space = argument.chars().last().is_some_and(char::is_whitespace);
                let (prefix, has_icon, has_theme, has_tools) = if trailing_space || words.is_empty()
                {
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
                preferred = items.iter().position(|item| item.current).unwrap_or(0);
                items
            }
            None if input.trim().starts_with('/') => {
                let query = input.trim()[1..].to_lowercase();
                let mut matches: Vec<_> =
                    COMMANDS
                        .iter()
                        .enumerate()
                        .map(|(index, spec)| {
                            (
                                spec.name,
                                spec.aliases,
                                MenuItem {
                                    value: MenuAction::Command(index),
                                    label: spec.menu_label().into(),
                                    description: spec.description.into(),
                                    icon: None,
                                    current: false,
                                },
                            )
                        })
                        .chain(self.file_commands.entries.iter().enumerate().map(
                            |(index, command)| {
                                let description = match &command.plugin_name {
                                    Some(plugin) => {
                                        format!("{} [plugin:{plugin}]", command.description)
                                    }
                                    None => command.description.clone(),
                                };
                                (
                                    command.name.as_str(),
                                    &[][..],
                                    MenuItem {
                                        value: MenuAction::FileCommand(index),
                                        label: command.name.clone(),
                                        description,
                                        icon: None,
                                        current: false,
                                    },
                                )
                            },
                        ))
                        .chain(self.invocable_skills.iter().enumerate().filter_map(
                            |(index, skill)| {
                                let shadowed_by_builtin = COMMANDS.iter().any(|spec| {
                                    std::iter::once(spec.name)
                                        .chain(spec.aliases.iter().copied())
                                        .any(|name| {
                                            name.strip_prefix('/').unwrap_or(name) == skill.name
                                        })
                                });
                                let shadowed_by_file_cmd = self
                                    .file_commands
                                    .entries
                                    .iter()
                                    .any(|cmd| cmd.name.trim_start_matches('/') == skill.name);
                                if shadowed_by_builtin || shadowed_by_file_cmd {
                                    return None;
                                }
                                let mut desc = String::new();
                                if let Some(hint) = &skill.argument_hint {
                                    desc.push_str(hint);
                                    desc.push_str(" — ");
                                }
                                desc.push_str(&skill.description);
                                if let Some(plugin) = &skill.plugin_name {
                                    desc.push_str(&format!(" [plugin:{plugin}]"));
                                }
                                Some((
                                    skill.name.as_str(),
                                    &[][..],
                                    MenuItem {
                                        value: MenuAction::SkillCommand(index),
                                        label: format!("/{}", skill.name),
                                        description: desc,
                                        icon: None,
                                        current: false,
                                    },
                                ))
                            },
                        ))
                        .filter_map(|(name, aliases, item)| {
                            command_with_aliases_match_rank(name, aliases, &query)
                                .map(|rank| (rank, item))
                        })
                        .collect();
                matches.sort_by_key(|(rank, _)| *rank);
                let prefix_count =
                    matches.partition_point(|(rank, _)| *rank <= COMMAND_PREFIX_RANK);
                if prefix_count > 0 {
                    matches.truncate(prefix_count);
                }
                matches.into_iter().map(|(_, item)| item).collect()
            }
            _ => {
                if self.model_picker_draft.is_some() {
                    self.file_query = None;
                    self.menu = None;
                    return;
                }
                let query = files::query(&self.input);
                let root = query
                    .as_ref()
                    .map_or_else(String::new, |q| files::scan_root(&q.prefix));
                if query.is_some() && (self.file_query.is_none() || root != self.file_scan_root) {
                    self.file_directory = root.clone();
                    self.file_paths.clear();
                    self.menu = None;
                    if !self.files_pending {
                        self.file_scan_root = root.clone();
                        match self.file_worker.requests.send(self.file_scan_root.clone()) {
                            Ok(()) => self.files_pending = true,
                            Err(_) => self.notify(
                                Level::Error,
                                "File picker unavailable; restart pp.".into(),
                            ),
                        }
                    }
                }
                if self
                    .file_query
                    .as_ref()
                    .zip(query.as_ref())
                    .is_some_and(|(old, new)| old.row != new.row || old.start != new.start)
                {
                    self.file_directory = root;
                }
                let changed = self.file_query != query;
                self.file_query = query;
                self.refresh_file_menu(changed);
                return;
            }
        };
        self.file_query = None;
        if items.is_empty() {
            self.menu = None;
        } else if edited || self.menu.as_ref().is_none_or(|menu| menu.items() != items) {
            let menu = SelectionMenu::new(items, preferred).with_input_anchor();
            let menu = if menu
                .items()
                .iter()
                .any(|item| matches!(item.value, MenuAction::ThemeColor(_)))
            {
                menu.with_scrollbar()
            } else {
                menu
            };
            let menu = if matches!(
                menu.items().first().map(|item| item.value),
                Some(
                    MenuAction::McpSubcommand(_)
                        | MenuAction::McpServer(_)
                        | MenuAction::PluginSubcommand(_)
                        | MenuAction::PluginName(_)
                        | MenuAction::PluginInstallTarget(_)
                )
            ) {
                menu.with_accent(super::super::themes::palette().menu_file_selected)
            } else {
                menu
            };
            self.menu = Some(
                if matches!(
                    menu.items().first().map(|item| item.value),
                    Some(MenuAction::Effort(_))
                ) {
                    menu.with_hint(key_hint::line(EFFORT_HINT))
                } else {
                    menu
                },
            );
        }
    }

    pub(crate) fn refresh_file_menu(&mut self, changed: bool) {
        let Some(query) = &self.file_query else {
            self.menu = None;
            return;
        };
        if !changed && self.menu.is_some() {
            return;
        }
        let prefix = query
            .prefix
            .strip_prefix(&self.file_directory)
            .unwrap_or(&query.prefix);
        let entries = files::entries(&self.file_paths, &self.file_directory, prefix);
        let mut items =
            Vec::with_capacity(entries.len() + usize::from(!self.file_directory.is_empty()));
        if !self.file_directory.is_empty() {
            items.push(MenuItem {
                value: MenuAction::FileParent,
                label: "../".into(),
                description: format!("Parent of {}", self.file_directory),
                icon: None,
                current: false,
            });
        }
        items.extend(entries.into_iter().map(|entry| MenuItem {
            value: if entry.directory {
                MenuAction::FileDirectory(entry.index)
            } else {
                MenuAction::File(entry.index)
            },
            label: entry.path[self.file_directory.len()..].into(),
            description: entry.path.into(),
            icon: None,
            current: false,
        }));
        if items.is_empty() {
            self.menu = None;
        } else if changed || self.menu.as_ref().is_none_or(|menu| menu.items() != items) {
            self.menu = Some(
                SelectionMenu::new(items, usize::from(!self.file_directory.is_empty()))
                    .with_file_style(),
            );
        }
    }

    pub(crate) fn complete_input(&mut self) {
        let Some(menu) = &self.menu else {
            return;
        };
        let mut candidates = menu
            .items()
            .iter()
            .filter(|item| item.value != MenuAction::FileParent);
        let Some(first) = candidates.next() else {
            return;
        };
        let Some(second) = candidates.next() else {
            self.apply_menu_action(first.value, false);
            return;
        };
        let mut prefix = completion_text(first);
        for item in std::iter::once(second).chain(candidates) {
            let shared_bytes = prefix
                .chars()
                .zip(completion_text(item).chars())
                .take_while(|(left, right)| left == right)
                .map(|(character, _)| character.len_utf8())
                .sum();
            prefix = &prefix[..shared_bytes];
        }
        if let Some(query) = &self.file_query {
            if files::query(&self.input).as_ref() == Some(query)
                && prefix.len() > query.prefix.len()
                && prefix.starts_with(&query.prefix)
            {
                files::insert_prefix(&mut self.input, query, prefix);
                self.refresh_candidates(true);
            }
        } else {
            let line = &self.input.lines()[0];
            let typed = line.rsplit(char::is_whitespace).next().unwrap_or(line);
            if prefix
                .to_lowercase()
                .strip_prefix(&typed.to_lowercase())
                .is_some_and(|suffix| !suffix.is_empty())
            {
                let completed = format!("{}{prefix}", &line[..line.len() - typed.len()]);
                self.input = editor();
                self.input.insert_str(completed);
                self.refresh_candidates(true);
            }
        }
    }

    pub(crate) fn complete_file_directory(&mut self) {
        files::insert(
            &mut self.input,
            self.file_query.as_ref().expect("checked current query"),
            &self.file_directory,
        );
        self.file_query = files::query(&self.input);
        if files::scan_root(&self.file_directory) != self.file_scan_root {
            self.refresh_candidates(false);
        } else {
            self.refresh_file_menu(true);
        }
    }

    pub(crate) fn at_input_prefix(&self) -> bool {
        let ratatui_textarea::DataCursor(row, column) = self.input.cursor();
        row == 0
            && !self.input.is_selecting()
            && self.input.lines()[0]
                .chars()
                .take(column)
                .all(char::is_whitespace)
    }

    pub(crate) fn insert_input(&mut self, mut text: String) {
        if !self.shell_mode && self.at_input_prefix() {
            let trimmed = text.trim_start_matches(|ch: char| ch.is_whitespace() && ch != '\n');
            if trimmed.starts_with('!') {
                // Consume the prefix before handing off to the editor, so undo and redo never
                // re-insert the mode switch key.
                text.remove(text.len() - trimmed.len());
                self.shell_mode = true;
            }
        }
        self.input.insert_str(text);
    }

    pub(crate) fn raw_input_text(&self) -> String {
        self.input.lines().join("\n")
    }

    pub(crate) fn input_text(&self) -> String {
        let text = self.raw_input_text();
        if self.shell_mode {
            format!("!{text}")
        } else {
            text
        }
    }

    pub(crate) fn clear_input(&mut self) {
        self.resources.cancel();
        self.resources.set_images(Vec::new());
        self.input = editor();
        self.shell_mode = false;
        self.history_index = None;
        self.history_draft = None;
        self.refresh_candidates(true);
    }

    pub(crate) fn remember_input(&mut self) {
        let text = self.input_text();
        self.remember_text(text);
        self.history_index = None;
        self.history_draft = None;
        self.history_waiting_up = false;
    }

    pub(crate) fn navigate_history(&mut self, previous: bool) {
        // Repeated Up during a request collapses into one pending navigation without sending
        // the same page twice.
        if previous && self.history_waiting_up {
            return;
        }
        let index = match (self.history_index, previous) {
            (None, true) if !self.input_history.is_empty() => {
                self.resources.history_draft = Some(self.resources.snapshot_draft());
                self.history_draft = Some((self.input.clone(), self.shell_mode));
                self.input_history.len() - 1
            }
            (None, true) => {
                // While the initial page is still in flight (or older pages remain), wait for it
                // before completing this Up.
                if self.history_page_pending.is_some() || self.history_has_more {
                    self.wait_for_history_page();
                }
                return;
            }
            (Some(0), true) => {
                // Reached the oldest loaded entry: request an older page and suspend this Up.
                if self.history_has_more || self.history_page_pending.is_some() {
                    self.wait_for_history_page();
                }
                return;
            }
            (Some(index), true) => index - 1,
            (Some(index), false) if index + 1 < self.input_history.len() => {
                // Down cancels the pending navigation, but pages already returned stay cached.
                self.history_waiting_up = false;
                index + 1
            }
            (Some(_), false) => {
                self.history_waiting_up = false;
                let draft = self.resources.history_draft.take().unwrap_or_default();
                self.resources.restore_draft(draft);
                (self.input, self.shell_mode) = self
                    .history_draft
                    .take()
                    .unwrap_or_else(|| (editor(), false));
                self.history_index = None;
                self.file_query = None;
                self.menu = None;
                self.menu_dismissed = true;
                return;
            }
            _ => {
                if !previous {
                    self.history_waiting_up = false;
                }
                return;
            }
        };
        self.show_history(index);
    }

    pub(crate) fn send(&mut self, command: WorkerCommand, state: State) -> bool {
        if self
            .commands
            .as_ref()
            .is_some_and(|sender| sender.send(command).is_ok())
        {
            self.escape_tap.reset();
            self.state = state;
            self.refresh_candidates(false);
            true
        } else {
            self.fail_worker();
            false
        }
    }

    pub(crate) fn close_pending_menu(&mut self) {
        self.queue_menu = false;
        self.queue_menu_revision = None;
        self.menu = None;
        self.menu_dismissed = true;
    }

    pub(crate) fn refresh_pending_menu(&mut self) {
        self.refresh_queue();
        let Some(snapshot) = &self.queue_snapshot else {
            return;
        };
        if self.queue_menu_revision == Some(snapshot.revision) && self.menu.is_some() {
            return;
        }
        self.queue_menu_revision = Some(snapshot.revision);
        let selected = self.menu.as_ref().and_then(|menu| {
            menu.selected_index()
                .map(|index| (menu.items()[index].value, index))
        });
        let items: Vec<_> = snapshot
            .items
            .iter()
            .filter(|item| item.kind == PendingKind::Steering)
            .chain(
                snapshot
                    .items
                    .iter()
                    .filter(|item| item.kind == PendingKind::FollowUp),
            )
            .map(|item| MenuItem {
                value: MenuAction::PendingInput(item.id),
                label: format!(
                    "{} #{}",
                    if item.kind == PendingKind::Steering {
                        "Steer"
                    } else {
                        "Queued"
                    },
                    item.id
                ),
                description: pp_core::text::display_text(&item.preview).replace('\t', " "),
                icon: None,
                current: false,
            })
            .collect();
        if items.is_empty() {
            self.close_pending_menu();
        } else if self.menu.as_ref().is_none_or(|menu| menu.items() != items) {
            let preferred = selected
                .and_then(|(value, index)| {
                    items
                        .iter()
                        .position(|item| item.value == value)
                        .or(Some(index.min(items.len() - 1)))
                })
                .unwrap_or(0);
            self.menu = Some(
                SelectionMenu::new(items, preferred).with_hint(key_hint::line(platform_text(
                    "`Enter` recall · `⌥ + R` resume queue · `Esc` close",
                    "`Enter` recall · `Ctrl + R` resume queue · `Esc` close",
                ))),
            );
        }
    }

    pub(crate) fn toggle_pending_menu(&mut self) {
        if self.queue_menu {
            self.close_pending_menu();
        } else if self.has_pending() {
            self.queue_menu = true;
            self.file_query = None;
            self.menu = None;
            self.refresh_pending_menu();
        } else {
            self.notify(Level::Normal, "No pending messages.".into());
        }
    }

    pub(crate) fn recall_pending(&mut self, id: u64) {
        if !self.input.lines().iter().all(String::is_empty) {
            self.notify(
                Level::Error,
                "Clear the draft before recalling a pending message.".into(),
            );
            return;
        }
        match self.input_queue.recall(id) {
            Ok(Some(message)) => {
                self.close_pending_menu();
                self.clear_input();
                let source = self.resources.restore_input(
                    message
                        .prepared
                        .map(|input| input.images)
                        .unwrap_or_default(),
                    message.source,
                );
                self.input.insert_str(source);
                self.refresh_candidates(true);
                if !self.has_pending() {
                    self.queue_paused = false;
                }
            }
            Ok(None) => {
                self.refresh_pending_menu();
                self.notify(Level::Normal, "Message is already being applied.".into());
            }
            Err(error) => self.notify(Level::Error, error.to_string()),
        }
    }

    pub(crate) fn resume_queue(&mut self) {
        if !matches!(self.state, State::Ready) || !self.has_pending() {
            return;
        }
        // Plan/Ready suspends automatic dispatch; resuming the queue is an explicit continue, and
        // the backend demotes Ready to Draft.
        if !self.queue_paused && !self.plan_awaiting_review() {
            return;
        }
        self.close_pending_menu();
        self.queue_paused = false;
        self.dispatch_next(true);
    }

    pub(crate) fn refresh_queue(&mut self) -> bool {
        let revision = self
            .queue_snapshot
            .as_ref()
            .map(|snapshot| snapshot.revision);
        match self.input_queue.snapshot_since(revision) {
            Ok(Some(snapshot)) => {
                self.queue_snapshot = Some(snapshot);
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.queue_paused = true;
                self.notify(Level::Error, error.to_string());
                false
            }
        }
    }

    pub(crate) fn has_pending(&mut self) -> bool {
        self.refresh_queue();
        self.queue_snapshot
            .as_ref()
            .is_some_and(|snapshot| !snapshot.items.is_empty())
    }

    /// Dispatches the next pending message; returns whether it really dispatched (state left
    /// Ready). Plan/Ready rejects automatic dispatch, while an explicit submit/resume still
    /// dispatches (the backend demotes to Draft first).
    pub(crate) fn dispatch_next(&mut self, explicit: bool) -> bool {
        if !matches!(self.state, State::Ready)
            || self.queue_paused
            || self.mcp_panel.is_some()
            || self.btw_panel.is_some()
            || self.plugin_panel.is_some()
            || self.ask_panel.is_some()
            || self.active_settings_tab().is_some()
            || self.skills_pending
            || self.session_panel.is_some()
            || self.tree_panel.is_some()
            || self.context_panel.is_some()
            || self.help_panel.is_some()
            || self.plan_list_panel.is_some()
            || self.plan_panel.is_some()
            || self.plan_leave_confirmation.is_some()
            || self.model_panel.is_some()
        {
            return false;
        }
        if !explicit && self.plan_awaiting_review() {
            return false;
        }
        let message = match self.input_queue.claim_next() {
            Ok(Some(message)) => message,
            Ok(None) => return false,
            Err(error) => {
                self.queue_paused = true;
                self.notify(Level::Error, error.to_string());
                return false;
            }
        };
        self.resources.ready = message.prepared.clone();
        let dispatched = self.send_task(Some(message.prompt().to_owned()));
        if dispatched {
            self.append("You", &message.into_display());
        } else {
            if let Err(error) = self.input_queue.restore_front([message].into()) {
                self.notify(Level::Error, error.to_string());
            }
            self.queue_paused = true;
        }
        self.refresh_queue();
        !matches!(self.state, State::Ready)
    }

    pub(crate) fn send_plan_discussion(&mut self, prompt: String) -> bool {
        self.queue_paused = false;
        if !self.send_task(Some(prompt)) {
            return false;
        }
        self.reopen_plan_after_discussion = true;
        self.plan_panel = None;
        self.plan_list_panel = None;
        self.plan_list_pending = None;
        true
    }

    pub(crate) fn send_task(&mut self, prompt: Option<String>) -> bool {
        if let Err(error) = self.input_queue.begin_run() {
            self.queue_paused = true;
            self.notify(Level::Error, error.to_string());
            return false;
        }
        let cancellation = CancellationToken::new();
        let command = match prompt {
            Some(prompt) => {
                if let Some(prepared) = self.resources.ready.take() {
                    WorkerCommand::RunInput {
                        prepared,
                        cancellation: cancellation.clone(),
                        input: self.input_queue.clone(),
                    }
                } else {
                    WorkerCommand::Run {
                        prompt,
                        cancellation: cancellation.clone(),
                        input: self.input_queue.clone(),
                    }
                }
            }
            None => WorkerCommand::Continue {
                cancellation: cancellation.clone(),
                input: self.input_queue.clone(),
            },
        };
        if self.send(command, State::Running) {
            self.active_cancellation = Some(cancellation);
            self.conversation.begin_run();
            // Startup connect hints serve only the startup phase; once the first task begins they
            // no longer take conversation height.
            self.dismiss_mcp_tip();
            true
        } else {
            let _ = self.input_queue.close();
            false
        }
    }

    pub(crate) fn send_submission(&mut self, command: WorkerCommand, state: State) -> bool {
        if self.send(command, state) {
            self.remember_input();
            true
        } else {
            false
        }
    }

    pub(crate) fn send_shell(&mut self, command: String) {
        let cancellation = CancellationToken::new();
        let call_id = format!("local-shell-{}", self.next_shell_id);
        if self.send_submission(
            WorkerCommand::Shell {
                command,
                call_id,
                cancellation: cancellation.clone(),
            },
            State::RunningShell,
        ) {
            self.next_shell_id += 1;
            self.active_cancellation = Some(cancellation);
            self.clear_input();
            self.show_welcome = false;
            self.history_browser = false;
            self.conversation.follow();
            self.secondary_status = Some("Running shell...".into());
        }
    }

    /// Manual compaction entry point: the command itself does not enter the conversation and
    /// never fakes a regular task; it reuses slash-command submission semantics (clearing the
    /// initial input on success), and drafts typed during compaction are unaffected.
    pub(crate) fn send_compaction(&mut self, focus: Option<String>) {
        let cancellation = CancellationToken::new();
        if self.send_submission(
            WorkerCommand::Compact {
                focus,
                cancellation: cancellation.clone(),
            },
            State::Compacting,
        ) {
            self.active_cancellation = Some(cancellation);
            self.clear_input();
            self.secondary_status = Some("Compacting context...".into());
        }
    }

    /// Ephemeral `/btw` side-question entry point: opens the read-only BTW overlay and streams
    /// the answer without touching the main conversation or session journal.
    pub(crate) fn send_btw(&mut self, question: String) {
        let cancellation = CancellationToken::new();
        if self.send_submission(
            WorkerCommand::Btw {
                question: question.clone(),
                cancellation: cancellation.clone(),
            },
            State::AskingBtw,
        ) {
            self.active_cancellation = Some(cancellation);
            self.btw_panel = Some(crate::btw::Panel::loading(question));
            self.menu = None;
            self.clear_input();
            self.secondary_status = Some("Asking side question...".into());
        }
    }

    pub(crate) fn start_clipboard_copy(&mut self, text: String, summary: String) {
        self.clipboard_copy_reply = Some(crate::resources::copy_text_async(text, summary));
    }
}

fn completion_text(item: &MenuItem<MenuAction>) -> &str {
    match item.value {
        MenuAction::Command(index) => COMMANDS[index].name,
        MenuAction::File(_) | MenuAction::FileDirectory(_) => &item.description,
        MenuAction::Effort(level) => level.as_str(),
        MenuAction::SandboxMode(mode) => mode.as_str(),
        MenuAction::DumpMode(mode) => mode.as_str(),
        MenuAction::CopyMode(mode) => mode.as_str(),
        MenuAction::PermissionMode(mode) => mode.as_str(),
        MenuAction::SettingTab(tab) => tab.slug(),
        MenuAction::ThemeIcon(mode) => mode.as_str(),
        MenuAction::ThemeColor(theme) => theme.as_str(),
        MenuAction::ThemeTool(style) => style.as_str(),
        _ => &item.label,
    }
}

fn command_with_aliases_match_rank(name: &str, aliases: &[&str], query: &str) -> Option<u8> {
    std::iter::once(name)
        .chain(aliases.iter().copied())
        .filter_map(|candidate| command_match_rank(candidate, query))
        .min()
}

fn command_match_rank(name: &str, query: &str) -> Option<u8> {
    let name = name.strip_prefix('/').unwrap_or(name).to_lowercase();
    if name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(COMMAND_PREFIX_RANK)
    } else if name.contains(query) {
        Some(2)
    } else {
        let mut chars = name.chars();
        query
            .chars()
            .all(|expected| chars.any(|ch| ch == expected))
            .then_some(3)
    }
}
