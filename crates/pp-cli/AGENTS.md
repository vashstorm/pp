# pp-cli Guidelines

See the [workspace root guidelines](../../AGENTS.md) for general conventions; run all commands below from the workspace root.

## Responsibilities & Dependencies

Non-TUI presentation and shared command layer: line-mode CLI, non-interactive `-p` output and cancellation guard, slash command table and parsing, template expansion, `plugin_cli`, `/stats` subprocess management, `tips`, and shortcut copy. Depends on `pp-core`, `pp-config`, `pp-workspace`, `pp-sandbox`, `pp-mcp`, `pp-lsp`, `pp-permission`, `pp-tools`, `pp-runtime`, and `pp-mock-ai`; must not depend on `pp-llm`, `pp-stats`, `pp-bash`, `pp-eval`, or any `pp-tui*` crate (and must not pull in `ratatui`/`syntect`/`pulldown-cmark`).

| Source | Responsibility |
|---|---|
| `src/cli.rs`, `src/cli/` | Line-mode stdin loop, event output, and `/command` dispatch; startup banner and LSP report in `cli/banner.rs`, event output and shell/compaction in `cli/events.rs`, structured `--mode json|stream-json` output and early-error fallback in `cli/json.rs`, non-interactive phase-2 infrastructure (`RunGuard` signal/timeout cancellation, piped stdin, `--output-schema` loading, and `-o` atomic writes) in `cli/non_interactive.rs`, MCP connection progress printing in `cli/mcp_status.rs`, and execution unit plus mock entrypoints in `cli/execution.rs` |
| `src/commands.rs`, `src/commands/` | Slash command parsing and expansion (`commands.rs`), static command specs and Bash display labels (`commands/specs.rs`), help rendering and typo suggestions (`commands/help.rs`), template discovery/expansion (`FileCommands`), and helpers for permissions/plugins/hooks/`/simplify` |
| `src/plugin_cli.rs` | Shared executor for `pp plugins` and `/plugins`, linked-resource restoration, and confirmation gates |
| `src/stats.rs` | `/stats` background subprocess, address handoff, browser launch, and exit reclamation |
| `src/tips.rs` | `/tips` copy and line-mode grouped layout |
| `src/shortcuts.rs` | Compile-time feature modifiers and static platform copy |

Export only entrypoints actually consumed by root `main`, `pp-tui-panels`, and `pp-tui`: `cli`, the command table and parser, `commands::FileCommands`, `plugin_cli`, `shortcuts`, `stats`, `tips`, and `format_wait`.

## Key Constraints

- Root `main` owns argument parsing, logging initialization, changing cwd before restore, entering interactive repair on config failure, rejecting Plan mode from CLI, explicit cleanup on exit, and exit codes; CLI must not override startup ordering.
- Line mode writes assistant text to stdout and sanitized AST previews, search counts, tool status, `read` errors, and bash output to stderr; `read` always hides body content, and errors are sanitized via `display_text`. Usage and compaction status are written only to stderr. CLI explicitly ignores `FileChanged`; `-p` does not scan or expand templates, does not parse slash commands, and adds no cancellation entrypoint (it only expands already-loaded file commands or invocable skills via `commands::expand_prompt_command`). `run_cli_execution` (`cli/execution.rs`) holds assistant text, thinking newlines, streaming tool output windows, buffered text, and the first stdout/stderr write error within a single `emit` closure; tool results, TODO, LSP, hook, and auto-review branches stay in the same function in event arrival order, writing exclusively through existing `cli_write`, without altering relative ordering.
- `cli/mcp_status.rs` waits for startup MCP connections to finish before starting a task: for each server it prints `MCP: <name> connected (<duration>) ✓` (or `failed (<duration>) ✗` with the indented reason on the next line), and once all finish, prints the runtime-provided summary status line once (not repeated on subsequent tasks in the same process), claimed once via `pp-mcp`'s `take_connect_services` cursor; write failures for status notices do not alter the task outcome.
- Unknown slash commands in line mode are silently ignored: no local error is emitted and nothing is sent to the model; other local errors (usage, unknown skill source, etc.) are reported as usual. Both line mode and `-p` reject switching into `plan`. Startup commands are inserted before the stdin loop via `run_line_mode(..., initial_command)`: they print no prompt, do not enter input history, and continue waiting on stdin once finished; parse errors or `Command::Unknown` on this synthesized line are fatal (`unknown command: …; use /help` with non-zero exit), without affecting silent-ignore semantics for real stdin lines.
- Slash command precedence is **built-in commands > file commands (`~/.pp/agent/commands/*.md`, `<cwd>/.pp/commands/*.md`, and plugin `commands/*.md`) > invocable skills (`InvocableSkill`, supporting `/<plugin>:<name>` namespaces)**; templates support positional/aggregate/slice arguments and single-pass `${CLAUDE_PLUGIN_ROOT}`/`${PP_PLUGIN_ROOT}` expansion.
- A bare `/mcp` parses with no explicit action. Line mode defaults to help and the TUI defaults to the server list.
- The command table is centrally registered in `src/commands/specs.rs` (re-exported from `src/commands.rs`, including `/setting`, `/agents`, `/themes`, `/skills`, `/plugins`, `/sandbox`, `/tasks`, `/mcp`, `/doctor`, `/help`, `/tips`, `/stats`, `/login`, `/logout`, `/model`, `/new`, `/init`, `/simplify`, `/compact`, `/context`, `/dump`, `/resume`, `/effort`, `/plan`, `/tree`, `/plan-list`, `/test-*`, `!/command`, and `/quit`). All `/test-*` registrations, parse branches, and dedicated types are uniformly compiled out via `#[cfg(debug_assertions)]`. `/help [command]` (`src/commands/help.rs`) returns single-command usage (with `help_topic_missing_message` reusing `suggest_command` for Damerau-Levenshtein typo suggestions), and line-mode `/help` renders Bash display labels using ASCII fallback via `bash_display_label`.
- `/init` and `/simplify [focus]` expand into fixed model tasks; `/hooks [list|enable ID|disable ID]` in line mode prints full commands to stderr and supports toggling by ID.
- `/stats [--host IP] [--port PORT] [--no-open]` runs a background thread reusing the current binary's `stats` subcommand without introducing a `pp-cli` → `pp-stats` dependency; `replies` and `warnings` channels are separate, exit closes the request channel and joins the thread, and the child process is reaped via RAII kill/wait.
- `src/shortcuts.rs` is the single source of truth for compile-time feature modifiers and static platform copy: P/Q as well as S for thinking level and skill saving use Option on macOS and Ctrl on other targets; resuming a paused queue uses Option + R on macOS and Alt + R elsewhere; saving default and favorite models uses Ctrl + S / Ctrl + F on all platforms, and toggling tool output uses Ctrl + O (with no Option alias).

## Verification Entrypoints

- Checks and unit tests: `cargo check --locked -p pp-cli --all-targets`, `cargo nextest run --locked -p pp-cli --lib`.
