use super::specs::{
    BASH_DISPLAY_INTRO, BASH_DISPLAY_ROWS, BASH_DISPLAY_TITLE, COMMANDS, CommandCategory,
    CommandSpec, SHELL_COMMAND_DESCRIPTION, SHELL_COMMAND_USAGE, bash_display_label,
};
use super::{FileCommands, simplify};

pub const HELP_USAGE_COLUMN: usize = 28;

fn spec_order(name: &str) -> usize {
    match name {
        "/new" => 0,
        "/resume" => 1,
        "/tree" => 2,
        "/compact" => 3,
        "/context" => 4,
        "/btw" => 5,
        "/copy" => 6,
        "/rename" => 7,
        "/dump" => 8,
        "/init" => 9,
        "/quit" => 10,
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
