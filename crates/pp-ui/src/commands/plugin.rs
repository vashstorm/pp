//! `/plugins` slash command parser and usage text.

use anyhow::{Result, bail, ensure};

pub(crate) const PLUGIN_USAGE: &str = "usage: /plugins [list|install <target>|uninstall <name>|enable <name>|disable <name>|update [name]|reload|marketplace <add <source>|list [name]|update [name]|remove <name>>]";

pub(crate) const SUBCOMMANDS: &[(&str, &str, bool)] = &[
    ("list", "Open interactive plugins manager", false),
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
        "Manage plugin marketplaces (add|list|update|remove)",
        true,
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PluginCommand {
    List,
    Install { target: String, yes: bool },
    Uninstall(String),
    Enable(String),
    Disable(String),
    Update(Option<String>),
    Reload,
    MarketplaceAdd(String),
    MarketplaceList(Option<String>),
    MarketplaceUpdate(Option<String>),
    MarketplaceRemove(String),
}

impl PluginCommand {
    pub(crate) fn parse(argument: &str) -> Result<Self> {
        let words: Vec<&str> = argument.split_whitespace().collect();
        match words.as_slice() {
            [] | ["list"] => Ok(Self::List),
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
            ["marketplace", "remove" | "rm", name] => {
                ensure!(!name.starts_with('-'), "{PLUGIN_USAGE}");
                Ok(Self::MarketplaceRemove((*name).to_owned()))
            }
            _ => bail!("{PLUGIN_USAGE}"),
        }
    }
}
