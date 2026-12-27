use super::{hooks, simplify};

pub const PLAN_SUBCOMMANDS: &[(&str, &str)] = &[("view", "Inspect the current plan")];

pub const SKILL_SUBCOMMANDS: &[(&str, &str, Option<&str>)] = &[
    ("enable", "Enable a skill by name", Some("<NAME>")),
    ("disable", "Disable a skill by name", Some("<NAME>")),
    (
        "sources",
        "Inspect or toggle skill discovery sources",
        Some("[enable|disable claude|codex]"),
    ),
];

pub const SKILL_SOURCE_ACTIONS: &[(&str, &str, Option<&str>)] = &[
    ("enable", "Enable a skill source", Some("<claude|codex>")),
    ("disable", "Disable a skill source", Some("<claude|codex>")),
];

pub const STATS_OPTIONS: &[(&str, &str, Option<&str>)] = &[
    ("--host", "Bind address for the stats server", Some("<IP>")),
    ("--port", "Port for the stats server", Some("<PORT>")),
    (
        "--no-open",
        "Start the stats server without opening a browser",
        None,
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandCategory {
    Session,
    Model,
    Workflow,
    Config,
    #[cfg(debug_assertions)]
    Debug,
}

impl CommandCategory {
    pub const ALL: &[Self] = &[
        Self::Session,
        Self::Model,
        Self::Workflow,
        Self::Config,
        #[cfg(debug_assertions)]
        Self::Debug,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Session => "Session & History",
            Self::Model => "Models & Thinking",
            Self::Workflow => "Workflow & Execution",
            Self::Config => "Settings & Extensions",
            #[cfg(debug_assertions)]
            Self::Debug => "Debug Scenarios",
        }
    }
}

pub struct CommandSpec {
    pub name: &'static str,
    pub display_label: Option<&'static str>,
    pub aliases: &'static [&'static str],
    pub category: CommandCategory,
    pub arg_hint: Option<&'static str>,
    pub usage: &'static str,
    pub description: &'static str,
}

impl CommandSpec {
    pub const fn menu_label(&self) -> &'static str {
        match self.display_label {
            Some(label) => label,
            None => self.name,
        }
    }

    pub fn usage_args(&self) -> Option<&'static str> {
        self.usage.split_once(' ').map(|(_, args)| args)
    }

    pub fn requires_argument(&self) -> bool {
        self.usage_args().is_some_and(|args| args.starts_with('<'))
    }
}

pub fn find_spec(name: &str) -> Option<&'static CommandSpec> {
    let canonical = match name {
        "/models" => "/model",
        "/think" => "/effort",
        other => other,
    };
    COMMANDS
        .iter()
        .find(|spec| spec.name == canonical || spec.aliases.contains(&canonical))
}

pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "/mcp",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: Some("[subcommand]"),
        usage: "/mcp [list|enable <name>|disable <name>|reconnect <name>|reload|help]",
        description: "Manage MCP servers and connection state",
    },
    CommandSpec {
        name: "/setting",
        display_label: Some("/setting (config)"),
        aliases: &["/settings", "/config"],
        category: CommandCategory::Config,
        arg_hint: Some("[tab]"),
        usage: "/setting [general|roles|themes|skills|hooks]",
        description: "Open Settings TUI (/config, /settings)",
    },
    CommandSpec {
        name: "/setup",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: None,
        usage: "/setup",
        description: "Open the guided appearance setup",
    },
    CommandSpec {
        name: "/permissions",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Workflow,
        arg_hint: Some("[mode|rule]"),
        usage: "/permissions [plan|manual|acceptEdits|auto|fullAccess|rules|allow|prompt|deny|revoke]",
        description: "View or switch permissions, or manage saved rules",
    },
    CommandSpec {
        name: "/sandbox",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: Some("[mode]"),
        usage: "/sandbox [auto|workspace-write|read-only|off]",
        description: "Show sandbox status or override mode for this session",
    },
    CommandSpec {
        name: "/agents",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Model,
        arg_hint: None,
        usage: "/agents",
        description: "Configure model and effort for each model role (TUI)",
    },
    CommandSpec {
        name: "/tasks",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Workflow,
        arg_hint: None,
        usage: "/tasks",
        description: "View, follow up, and control subagents",
    },
    CommandSpec {
        name: "/help",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: Some("[command]"),
        usage: "/help [command]",
        description: "Show available commands or usage for one command",
    },
    CommandSpec {
        name: "/tips",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: None,
        usage: "/tips",
        description: "Show startup tips without recording session history",
    },
    CommandSpec {
        name: "/doctor",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: None,
        usage: "/doctor",
        description: "Check configuration, auth, sandbox, runtimes, and extensions",
    },
    CommandSpec {
        name: "/stats",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: Some("[options]"),
        usage: "/stats [--host IP] [--port PORT] [--no-open]",
        description: "Open the local statistics page (same as pp stats)",
    },
    CommandSpec {
        name: "/login",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: None,
        usage: "/login",
        description: "Log in to a subscription provider (TUI)",
    },
    CommandSpec {
        name: "/logout",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: None,
        usage: "/logout",
        description: "Remove saved subscription authorization (TUI)",
    },
    CommandSpec {
        name: "/model",
        display_label: None,
        aliases: &["/models"],
        category: CommandCategory::Model,
        arg_hint: Some("[provider/model]"),
        usage: "/model [provider/model]",
        description: "Select a model at the next safe boundary (/models)",
    },
    CommandSpec {
        name: "/new",
        display_label: Some("/new (clear)"),
        aliases: &["/clear"],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/new",
        description: "Reset the session, keeping the current model (/clear)",
    },
    CommandSpec {
        name: "/init",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/init",
        description: "Create or update project AGENTS.md using the current model",
    },
    CommandSpec {
        name: "/compact",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: Some("[focus]"),
        usage: "/compact [focus]",
        description: "Summarize older context, preserving recent exchanges and optional focus details",
    },
    CommandSpec {
        name: "/btw",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: Some("<question>"),
        usage: "/btw <question>",
        description: "Ask a side question without adding it to conversation history",
    },
    CommandSpec {
        name: "/copy",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: Some("[code]"),
        usage: "/copy [code]",
        description: "Copy the latest assistant response or fenced code blocks to clipboard",
    },
    CommandSpec {
        name: "/context",
        display_label: None,
        aliases: &["/ctx"],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/context",
        description: "Inspect session context usage breakdown and largest items (TUI)",
    },
    CommandSpec {
        name: "/dump",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: Some("<all|result>"),
        usage: "/dump <all|result>",
        description: "Dump session transcripts/request JSONL or main conclusion Markdown to /tmp",
    },
    CommandSpec {
        name: "/resume",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/resume",
        description: "List saved sessions and resume a conversation",
    },
    CommandSpec {
        name: "/rename",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: Some("[name]"),
        usage: "/rename [name]",
        description: "Show or set a custom name for the current session",
    },
    CommandSpec {
        name: "/effort",
        display_label: None,
        aliases: &["/think"],
        category: CommandCategory::Model,
        arg_hint: Some("[level]"),
        usage: "/effort [none|low|medium|high|xhigh|max]",
        description: "View or set the thinking effort level, keeping session history (/think)",
    },
    CommandSpec {
        name: "/plan",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Workflow,
        arg_hint: Some("[view|prompt]"),
        usage: "/plan [view|prompt]",
        description: "Toggle Plan mode, view the current plan, or send a planning task (TUI)",
    },
    CommandSpec {
        name: "/tree",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/tree",
        description: "Browse current history and rewind to an earlier point (TUI)",
    },
    CommandSpec {
        name: "/plan-list",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Workflow,
        arg_hint: None,
        usage: "/plan-list",
        description: "Manage saved plans: preview, continue, execute, rename, delete (TUI)",
    },
    CommandSpec {
        name: simplify::NAME,
        display_label: None,
        aliases: &[],
        category: CommandCategory::Workflow,
        arg_hint: Some("[focus]"),
        usage: simplify::USAGE,
        description: simplify::DESCRIPTION,
    },
    CommandSpec {
        name: "/themes",
        display_label: None,
        aliases: &["/theme"],
        category: CommandCategory::Config,
        arg_hint: Some("[icon] [theme] [tool]"),
        usage: "/themes [nerd|unicode|ascii] [THEME] [TOOL_STYLE]",
        description: "Configure TUI icon style, color theme, and tool card style",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-task",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-task",
        description: "Debug build: dispatch a fixed FAST/SLOW/REVIEW subagent batch",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-tools",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-tools",
        description: "Debug build: run every local tool display scenario",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-read",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-read",
        description: "Debug build: local read tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-write",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-write",
        description: "Debug build: typewriter write on /tmp, then bash cleanup",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-edit",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-edit",
        description: "Debug build: local edit tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-rg",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-rg",
        description: "Debug build: local rg tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-glob",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-glob",
        description: "Debug build: local glob tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-bash",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-bash",
        description: "Debug build: local bash tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-bash-task",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-bash-task",
        description: "Debug build: local background bash scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-eval-py",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-eval-py",
        description: "Debug build: local Python eval streaming, state & bridge scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-eval-js",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-eval-js",
        description: "Debug build: local JavaScript eval streaming, state & bridge scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-wait",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-wait",
        description: "Debug build: local wait tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-todo",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-todo",
        description: "Debug build: local todo tool scenarios",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-ask",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-ask",
        description: "Debug build: local ask panel scenario",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-permission",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-permission",
        description: "Debug build: preview the TUI permission prompt",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-fail",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-fail",
        description: "Debug build: two failing attempts then a retry recovery",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-ui",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: None,
        usage: "/test-ui",
        description: "Debug build: slow mock thinking and Markdown stream",
    },
    #[cfg(debug_assertions)]
    CommandSpec {
        name: "/test-web-search",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Debug,
        arg_hint: Some("[--provider P] [query]"),
        usage: "/test-web-search [--provider PROVIDER] [QUERY]",
        description: "Debug build: run a live web_search with current settings",
    },
    CommandSpec {
        name: "/skills",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: Some("[enable|disable|sources]"),
        usage: "/skills [enable NAME|disable NAME|sources [enable|disable claude|codex]]",
        description: "Manage skill sources and per-item toggles",
    },
    CommandSpec {
        name: "/plugins",
        display_label: None,
        aliases: &["/plugin"],
        category: CommandCategory::Config,
        arg_hint: Some("[subcommand]"),
        usage: "/plugins [discover|list|install TARGET|uninstall NAME|enable NAME|disable NAME|update [NAME]|reload|marketplace ...]",
        description: "Manage installed plugins and marketplaces",
    },
    CommandSpec {
        name: "/hooks",
        display_label: None,
        aliases: &[],
        category: CommandCategory::Config,
        arg_hint: Some("[list|enable|disable]"),
        usage: hooks::USAGE,
        description: "List lifecycle hooks and enable or disable native hooks",
    },
    CommandSpec {
        name: "/quit",
        display_label: Some("/quit (exit)"),
        aliases: &["/exit"],
        category: CommandCategory::Session,
        arg_hint: None,
        usage: "/quit",
        description: "Exit pp (/exit)",
    },
];

pub const SHELL_COMMAND_USAGE: &str = "!command";
pub const SHELL_COMMAND_DESCRIPTION: &str =
    "Run a local shell command without sending it to the model";
pub const BASH_DISPLAY_TITLE: &str = "Bash Command Display";
pub const BASH_DISPLAY_INTRO: &str = "Effect badges show possible side effects inferred from command syntax. Enter commands using normal Bash syntax.";
pub const BASH_DISPLAY_ROWS: &[(&str, &str)] = &[
    (
        "✎",
        "Possible file or state change. The read-only git branch --show-current can also show this badge.",
    ),
    ("⇅", "Possible network access (e.g. curl or git fetch)"),
    ("× (effect)", "Potentially destructive command (e.g. rm)"),
    ("⇪", "Privilege or permission change (e.g. sudo or chmod)"),
    ("⇉", "Docker operation (e.g. docker run)"),
    (
        "◆",
        "Possible credential access (e.g. reading a .env file with source)",
    ),
    ("▶", "Command is running"),
    ("× (status)", "Command or pipeline stage failed"),
    ("exit N", "Nonzero exit code"),
    ("45ms / 1.20s", "Elapsed command time"),
    ("↻ N", "The number of loop iterations"),
    ("and", "&& runs the next command only on success"),
    ("or", "|| runs the next command only on failure"),
    ("not", "! inverts the exit status or test result"),
    ("spawn", "& runs the command in the background"),
    ("may fail", "|| true or || : supplies a successful fallback"),
    ("→", "| pipes stdout to the next command"),
    ("→&", "2>&1 | pipes stdout and stderr to the next command"),
    ("⇡ first 10", "| head -n 10 keeps the first 10 lines"),
    ("⇣ last 10", "| tail -n 10 keeps the last 10 lines"),
    (
        "+err",
        "2>&1 sends stderr to the same destination as stdout",
    ),
    (
        "> / >> / <",
        "Redirect stdout to a file, append to a file, or read stdin from a file",
    ),
    (
        "󱙍 / 󱒼 / 󰖁",
        ">/dev/null, 2>/dev/null, and &>/dev/null discard stdout, stderr, or both",
    ),
    (
        "⟵ … ↓",
        "<<EOF reads a here-document shown below the command",
    ),
    (
        "‹…› / ⟦… ↓⟧",
        "A highlighted argument shown inline or below the command",
    ),
    ("«EOF»", "The delimiter of a here-document"),
    (
        "timed / ⏱ 5s",
        "time measures runtime, and timeout 5 limits it",
    ),
    ("print(…)", "echo or printf writes output"),
    ("cwd DIR", "cd DIR changes the working directory"),
    (
        "is_file(…) / is_dir(…)",
        "test -f or test -d checks for a regular file or directory",
    ),
    (
        "== / != / < / <= / > / >=",
        "Numeric test operators -eq, -ne, -lt, -le, -gt, and -ge",
    ),
    (
        "f\"{name}\" / capture(…)",
        "Variable interpolation such as \"$name\" or command substitution with $(…)",
    ),
];

pub fn bash_display_label(
    display: &'static str,
    icons: pp_config::config::IconMode,
) -> &'static str {
    if display == "󱙍 / 󱒼 / 󰖁" {
        match icons {
            pp_config::config::IconMode::Nerd => display,
            pp_config::config::IconMode::Unicode => "⊘out / ⊘err / ⊘all",
            pp_config::config::IconMode::Ascii => ">/null / 2>/null / &>/null",
        }
    } else {
        display
    }
}
