# pp-tui-panels Development Guidelines

For general conventions, see the [workspace root guidelines](../../AGENTS.md); run all commands below from the workspace root.

## Responsibilities & Dependencies

TUI interactive panels and modals layer: hosts the state machines, keyboard/mouse input handling, and rendering logic for 21 fullscreen/overlay/inline interactive panels. Depends on `pp-cli`, `pp-tui-render`, `pp-core`, `pp-config`, `pp-mcp`, `pp-permission`, and `pp-runtime`; does not depend on `pp-tui` (never references `App` or `worker_bridge`), nor on `pp-llm`, `pp-stats`, or `pp-mock-ai`. `[features] test-support` is exclusively for enabling test fixtures in `pp-tui`'s `[dev-dependencies]`.

| Source | Responsibility |
|---|---|
| `src/ask.rs`, `src/ask/`, `src/permissions.rs`, `src/permissions/`, `src/dialog.rs` | Multi-question/multi-select/Review panel and tool approval modal (`permissions/reason.rs` command/path segment highlighting), unified behind the `dialog.rs` response interface |
| `src/subagents.rs`, `src/subagents/` | `/tasks` Agent Hub (`roster`/`inspector`/`activity`/`input`/`detail`/`projection`) and observation thread |
| `src/settings.rs`, `src/settings/`, `src/roles.rs`, `src/roles/`, `src/themes.rs`, `src/themes/`, `src/skills.rs`, `src/skills/` | Unified five-tab `/setting` (`General · Roles · Themes · Skills · Hooks`), `/agents`, `/themes` live preview and `/setup` wizard, and `/skills` |
| `src/plugins.rs`, `src/plugins/` | `/plugins` four-tab manager (`Discover / Installed / Marketplaces / Errors`) and two-stage install confirmation modal |
| `src/plan.rs`, `src/plan/`, `src/plan_list.rs`, `src/plan_list/`, `src/plan_leave.rs` | `/plan` body and five-action panel, `/plan-list` management view, and leave-Plan confirmation modal |
| `src/context_panel.rs`, `src/context_panel/` | `/context` (`/ctx`) proportion grid and 10-category context diagnostics panel |
| `src/auth.rs`, `src/model.rs`, `src/sessions.rs`, `src/tree.rs`, `src/files.rs`, `src/mcp.rs`, `src/help.rs`, `src/todo.rs`, `src/welcome.rs` | `/login`, `/model` search and effort selection, `/resume` list, `/tree` browser, `@` file picker, `/mcp`, `/help`/`/tips`, TODO bar, and home welcome view |

## Key Constraints

- Panels only render snapshots and maintain local UI state—**never read/write databases, touch the network, or invoke tools directly in the event loop**; persistence and background tasks are dispatched via dedicated workers or posted to workers by the `pp-tui` main loop.
- `/themes` and the `/setting` `Themes` tab render live previews using an offscreen `Transcript` and extended components from `pp-tui-render`; the `Color Theme` picker caps at 8 visible rows with scrolling and paging enabled, and the caller rolls back `Appearance` when leaving without saving; `/setup` records the first `Esc` as skipped on first launch and closes cleanly without saving when opened manually.
- `/mcp` provides an interactive server list (`↑/↓`/`j/k`, `Space` toggle, `c` reconnect, `r` reload, `/` or `Ctrl+F` filter) alongside the read-only help view; `/help` uses `Ctrl+F` for incremental filtering (keeping `/` free for main-input typing), `/tree` supports `/` and `Ctrl+F` filtering, and `/help`/`/tree`/`/mcp`/`/resume`/`history_search` share `filter::pop_word` (`Ctrl+W`/`Alt+Backspace`) and sanitized paste in search mode; `history_search.rs` renders the cross-project input history overlay backed by `pp-history` (with `Ctrl+R` cycling, relative ages from `created_at_ms`, and multi-line previews); `doctor.rs` renders the read-only `/doctor` diagnostics report; `files.rs` uses smart-case matching and direct deep-file search for non-empty queries not ending with `/`.
- `/agents` uses unified physical-row mapping across primary/fallback slots, and inside the effort selector `←/→` and `Tab/Shift+Tab` cycle effort tiers only without switching outer tabs; `/skills` and `/setting` follow consistent two-pane focus and keyboard navigation.
- Interaction details and display invariants for `/plan`, `ask`, `/permissions`, `/plugins`, `/context`, `/tasks`, `/tree`, `/welcome`, and `/help` align with [pp-tui Development Guidelines](../pp-tui/AGENTS.md) and [pp-runtime Development Guidelines](../pp-runtime/AGENTS.md).
- `Tree::fixture` in `tree.rs` is enabled only for tests in this crate's `[dev-dependencies]` via `pp-runtime/test-support`.

## Verification Entrypoints

- Check and unit tests: `cargo check --locked -p pp-tui-panels --all-targets`, `cargo nextest run --locked -p pp-tui-panels --lib`.
- Verify that `cargo nextest list --locked -p pp-tui-panels` collects the `tree::tests::*` fixture cases.
