//! `/plugins` slash command parser and usage text.

use anyhow::{Result, bail, ensure};

const PLUGIN_USAGE: &str = "usage: /plugins [discover|installed|marketplaces|errors|list|install <target>|uninstall <name>|enable <name>|disable <name>|update [name]|reload|marketplace <add <source>|list [name]|update [name]|auto-update <name> <on|off>|remove <name>>]";

pub const SUBCOMMANDS: &[(&str, &str, bool)] = &[
    (
        "discover",
        "Browse and install plugins from marketplaces",
        false,
    ),
    ("list", "Open interactive plugins manager", false),
    ("installed", "Open installed plugins tab", false),
    ("marketplaces", "Open marketplaces management tab", false),
    ("errors", "Open plugin & marketplace errors tab", false),
    ("enable", "Enable a plugin and its components", true),
    ("disable", "Disable a plugin and its components", true),
    (
        "install",
        "Install a plugin from git, marketplace, or path",
        true,
    ),
    ("uninstall", "Uninstall an installed plugin", true),
    ("update", "Update installed plugin(s)", true),
    ("reload", "Reload plugins and marketplaces from disk", false),
    (
        "marketplace",
        "Manage plugin marketplaces (add|list|update|auto-update|remove)",
        true,
    ),
];

pub const MARKETPLACE_SUBCOMMANDS: &[(&str, &str, Option<&str>)] = &[
    ("add", "Add a plugin marketplace source", Some("<source>")),
    ("list", "List marketplaces or inspect one", Some("[name]")),
    ("update", "Update marketplace catalog(s)", Some("[name]")),
    (
        "auto-update",
        "Toggle marketplace auto-update",
        Some("<name> <on|off>"),
    ),
    ("remove", "Remove a configured marketplace", Some("<name>")),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginTabArg {
    Discover,
    Installed,
    Marketplaces,
    Errors,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginCommand {
    List,
    OpenTab(PluginTabArg),
    Install { target: String, yes: bool },
    Uninstall(String),
    Enable(String),
    Disable(String),
    Update(Option<String>),
    Reload,
    SyncOfficial { force: bool },
    MarketplaceAdd(String),
    MarketplaceList(Option<String>),
    MarketplaceUpdate(Option<String>),
    MarketplaceAutoUpdate { name: String, enabled: bool },
    MarketplaceRemove(String),
}

impl PluginCommand {
    pub fn parse(argument: &str) -> Result<Self> {
        let words: Vec<&str> = argument.split_whitespace().collect();
        Self::parse_tokens(&words)
    }

    /// Parses pre-split CLI `argv` tokens without losing argument boundaries.
    pub fn parse_args(args: &[String]) -> Result<Self> {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        Self::parse_tokens(&words)
    }

    fn parse_tokens(words: &[&str]) -> Result<Self> {
        match words {
            [] | ["list"] => Ok(Self::List),
            ["discover"] => Ok(Self::OpenTab(PluginTabArg::Discover)),
            ["installed"] => Ok(Self::OpenTab(PluginTabArg::Installed)),
            ["marketplaces"] => Ok(Self::OpenTab(PluginTabArg::Marketplaces)),
            ["errors"] => Ok(Self::OpenTab(PluginTabArg::Errors)),
            ["reload"] => Ok(Self::Reload),
            ["update"] => Ok(Self::Update(None)),
            ["update", name] => Ok(Self::Update(Some((*name).to_owned()))),
            ["install", rest @ ..] if !rest.is_empty() => {
                let mut target: Option<&str> = None;
                let mut yes = false;
                for token in rest {
                    if *token == "--yes" || *token == "-y" {
                        yes = true;
                    } else if target.is_none() && !token.starts_with('-') {
                        target = Some(token);
                    } else {
                        bail!("{PLUGIN_USAGE}");
                    }
                }
                let target = target.ok_or_else(|| anyhow::anyhow!("{PLUGIN_USAGE}"))?;
                Ok(Self::Install {
                    target: target.to_owned(),
                    yes,
                })
            }
            ["uninstall" | "remove", name] => {
                ensure!(!name.starts_with('-'), "{PLUGIN_USAGE}");
                Ok(Self::Uninstall((*name).to_owned()))
            }
            ["enable", name] => {
                ensure!(!name.starts_with('-'), "{PLUGIN_USAGE}");
                Ok(Self::Enable((*name).to_owned()))
            }
            ["disable", name] => {
                ensure!(!name.starts_with('-'), "{PLUGIN_USAGE}");
                Ok(Self::Disable((*name).to_owned()))
            }
            ["marketplace", "add", source] => {
                ensure!(!source.starts_with('-'), "{PLUGIN_USAGE}");
                Ok(Self::MarketplaceAdd((*source).to_owned()))
            }
            ["marketplace", "list"] => Ok(Self::MarketplaceList(None)),
            ["marketplace", "list", name] => Ok(Self::MarketplaceList(Some((*name).to_owned()))),
            ["marketplace", "update"] => Ok(Self::MarketplaceUpdate(None)),
            ["marketplace", "update", name] => {
                Ok(Self::MarketplaceUpdate(Some((*name).to_owned())))
            }
            ["marketplace", "auto-update", name, flag] => {
                ensure!(!name.starts_with('-'), "{PLUGIN_USAGE}");
                let enabled = match flag.to_ascii_lowercase().as_str() {
                    "on" | "enable" | "enabled" | "true" => true,
                    "off" | "disable" | "disabled" | "false" => false,
                    _ => bail!("{PLUGIN_USAGE}"),
                };
                Ok(Self::MarketplaceAutoUpdate {
                    name: (*name).to_owned(),
                    enabled,
                })
            }
            ["marketplace", "remove" | "rm", name] => {
                ensure!(!name.starts_with('-'), "{PLUGIN_USAGE}");
                Ok(Self::MarketplaceRemove((*name).to_owned()))
            }
            _ => bail!("{PLUGIN_USAGE}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PluginCommand;

    #[test]
    fn parse_args_preserves_argv_boundaries() {
        let cmd = PluginCommand::parse_args(&["install".to_owned(), "evil@mkt --yes".to_owned()])
            .unwrap();
        assert_eq!(
            cmd,
            PluginCommand::Install {
                target: "evil@mkt --yes".to_owned(),
                yes: false,
            }
        );
        let spaced = PluginCommand::parse_args(&[
            "install".to_owned(),
            "/path/with spaces/plugin".to_owned(),
        ])
        .unwrap();
        assert_eq!(
            spaced,
            PluginCommand::Install {
                target: "/path/with spaces/plugin".to_owned(),
                yes: false,
            }
        );
    }
}
