use anyhow::{Result, bail};
use pp_config::config::{PermissionMode, PermissionPolicy};
use pp_permission::BashRule;
use pp_runtime::agent::Agent;

const USAGE: &str = "usage: /permissions [plan|manual|acceptEdits|auto|fullAccess|rules|allow [--prefix] <cmd...>|prompt [--prefix] <cmd...>|deny [--prefix] <cmd...>|revoke <index|rule>]";

pub const SUBCOMMANDS: &[(&str, &str, Option<&str>)] = &[
    ("rules", "List saved permission rules", None),
    (
        "allow",
        "Save an allow rule for a bash command",
        Some("[--prefix] <cmd...>"),
    ),
    (
        "prompt",
        "Save a prompt rule for a bash command",
        Some("[--prefix] <cmd...>"),
    ),
    (
        "deny",
        "Save a deny rule for a bash command",
        Some("[--prefix] <cmd...>"),
    ),
    (
        "revoke",
        "Revoke a saved permission rule",
        Some("<index|rule>"),
    ),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionCommand {
    Status,
    Select(PermissionMode),
    Rules,
    AddBashRule(BashRule),
    Revoke(String),
}

fn parse_bash_rule(words: &[&str], policy: PermissionPolicy) -> Result<BashRule> {
    if words.first() == Some(&"--prefix") {
        let prefix = &words[1..];
        if prefix.is_empty() {
            bail!("{USAGE}");
        }
        return Ok(BashRule::prefix(
            prefix.iter().map(|s| (*s).to_owned()).collect(),
            policy,
        ));
    }
    if words.is_empty() {
        bail!("{USAGE}");
    }
    Ok(BashRule::exact(
        words.iter().map(|s| (*s).to_owned()).collect(),
        policy,
    ))
}

impl PermissionCommand {
    pub fn parse(argument: &str) -> Result<Self> {
        let words = argument.split_whitespace().collect::<Vec<_>>();
        Ok(match words.as_slice() {
            [] => Self::Status,
            ["rules"] => Self::Rules,
            ["allow", args @ ..] if !args.is_empty() => {
                Self::AddBashRule(parse_bash_rule(args, PermissionPolicy::Allow)?)
            }
            ["prompt", args @ ..] if !args.is_empty() => {
                Self::AddBashRule(parse_bash_rule(args, PermissionPolicy::Prompt)?)
            }
            ["deny", args @ ..] if !args.is_empty() => {
                Self::AddBashRule(parse_bash_rule(args, PermissionPolicy::Deny)?)
            }
            ["revoke", target @ ..] if !target.is_empty() => Self::Revoke(target.join(" ")),
            [mode] => Self::Select(mode.parse()?),
            _ => bail!("{USAGE}"),
        })
    }

    pub fn select_mode(
        mode: PermissionMode,
        permission: &pp_permission::Gate,
        sandbox: &pp_sandbox::Sandbox,
    ) -> Result<()> {
        permission.select(Some(mode))?;
        sandbox.set_mode_override(None);
        Ok(())
    }

    pub fn status_with(permission: &pp_permission::Gate, sandbox: &pp_sandbox::Sandbox) -> String {
        let mode = permission.snapshot();
        format!(
            "Permission mode: {} ({})\n{}",
            mode.title(),
            mode.as_str(),
            sandbox.view(permission.sandbox_mode()).status().summary()
        )
    }

    fn apply_with(
        self,
        permission: &pp_permission::Gate,
        sandbox: &pp_sandbox::Sandbox,
    ) -> Result<Option<String>> {
        match self {
            Self::Select(mode) => {
                Self::select_mode(mode, permission, sandbox)?;
                Ok(Some(Self::status_with(permission, sandbox)))
            }
            Self::Status => Ok(Some(Self::status_with(permission, sandbox))),
            Self::Rules => permission.list_rules().map(Some),
            Self::AddBashRule(rule) => {
                let pattern = rule.display_pattern();
                permission.save_bash_rule(rule)?;
                Ok(Some(format!("Saved bash permission rule: {pattern}")))
            }
            Self::Revoke(target) => {
                permission.revoke_rule(&target)?;
                Ok(Some("Saved permission revoked.".into()))
            }
        }
    }

    pub fn apply(self, agent: &mut Agent) -> Result<Option<String>> {
        if matches!(self, Self::Select(PermissionMode::Plan)) {
            bail!("plan mode requires the TUI; run pp in a terminal.");
        }
        let changed = matches!(self, Self::Select(_));
        let permission = agent.permission_gate();
        let sandbox = agent.sandbox();
        let output = self.apply_with(&permission, &sandbox)?;
        if changed {
            agent.sync_permission_mode()?;
        }
        Ok(output)
    }
}
