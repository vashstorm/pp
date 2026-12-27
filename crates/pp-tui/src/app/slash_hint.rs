//! Slash command argument completion candidates, contextual argument hints, and menu action
//! application.

mod actions;
mod candidates;

use crate::{App, MenuAction, MenuItem};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlashArgumentHint {
    /// Inline ghost placeholder rendered after the cursor when waiting for the current slot.
    pub(crate) placeholder: String,
    /// Concise usage string for the active command or subcommand.
    pub(crate) usage: String,
}

pub(crate) struct SlashArgumentCandidates {
    pub(crate) items: Vec<MenuItem<MenuAction>>,
    pub(crate) preferred: usize,
    /// When true and `items` is empty, fall back to `@` file completion.
    pub(crate) allow_file_fallback: bool,
}

impl SlashArgumentCandidates {
    pub(super) fn empty(allow_file_fallback: bool) -> Self {
        Self {
            items: Vec::new(),
            preferred: 0,
            allow_file_fallback,
        }
    }

    pub(super) fn from_items(items: Vec<MenuItem<MenuAction>>, preferred: usize) -> Self {
        Self {
            items,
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
            placeholder: "[reconnect|enable|disable <server>]".into(),
            usage: "/mcp [list|enable <name>|disable <name>|reconnect <name>|reload|help]".into(),
        },
        ([action @ ("enable" | "disable" | "reconnect"), rest @ ..], _) => SlashArgumentHint {
            placeholder: if rest.is_empty() && trailing_space {
                "<server>".into()
            } else {
                String::new()
            },
            usage: format!("/mcp {action} <server>"),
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
