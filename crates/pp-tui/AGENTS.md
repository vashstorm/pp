# pp-tui Development Guidelines

For general conventions, see the [workspace root guidelines](../../AGENTS.md); run all commands below from the workspace root.

## Responsibilities & Dependencies

TUI application shell and event loop: assembles the `App` state machine, main/alternate screen and input-box layout/drawing, worker-thread command/event bridging, local input history thread, image attachments/terminal image probing, clipboard/resource bindings, desktop notifications, debug mock scenarios, and `App`-level integration unit tests. Depends on `pp-cli`, `pp-tui-render`, `pp-tui-panels`, and required core/runtime crates (`pp-core`, `pp-bash`, `pp-config`, `pp-mcp`, `pp-lsp`, `pp-tools`, `pp-runtime`, `pp-sandbox`, `pp-permission`, `pp-mock-ai`); must not depend on `pp-llm` or `pp-stats`. `[dev-dependencies]` enables the `test-support` feature on `pp-runtime`, `pp-workspace`, `pp-tui-render`, and `pp-tui-panels`; `pp-workspace` is dev-only there (no direct reference) and serves solely as that feature carrier for in-process `Tools::new`.

| Source | Responsibility |
|---|---|
| `src/lib.rs` | Sole public entrypoint `tui::run`, `App`, and core state type definitions (`State`, `MenuAction`, etc.) |
| `src/surface_loop.rs` | Terminal surface guard, zero-buffer `CaptureBackend`, `MainLayout`, frame drawing, and poll-timeout helpers |
| `src/app.rs`, `src/app/` | Cross-file `impl App`: `init` (`worker`), `state`, `draw`, `handle` (`escape`/`overlay_io`/`plan_keys`/`modals`/`keys`), `receive` (`ask`/`model`/`panels`/`plan`/`progress`/`run`), `input`, `slash_hint` (`actions`/`candidates`), `navigation`, `panels`, `submit`, `auth`, `history`, `hub`, `mcp_tip`, `permissions`, `resources`, `roles`, `session_panel`, `settings`, `themes` |
| `src/worker_bridge.rs` | `WorkerCommand` / `WorkerEvent` protocol, snapshot publishing, and ACK helpers |
| `src/history.rs` | Dedicated `pp-history` thread exclusively owning `history.db` |
| `src/images.rs`, `src/image_terminal.rs`, `src/resources.rs`, `src/attachment_edit.rs` | Image attachments, terminal capability probing, resource bindings, and placeholder edit protection |
| `src/desktop_notifications.rs` | Desktop notifications and focus reporting |
| `src/mock_test.rs`, `src/web_search_test.rs` | `#[cfg(debug_assertions)]`-only `/test-*` debug runner entrypoints |
| `src/tests.rs`, `src/tests/` | `App`-level unit and panel integration tests (including 25 scenario files such as `auth_cases`, `context_cases`, `slash_hint_cases`) |

## Key Constraints

- A dedicated worker thread runs `Agent::run` and sends events back to the main loop over a bounded `std::sync::mpsc::sync_channel` of capacity 256; **network calls and blocking I/O must never run inside the TUI draw/event loop**.
- The input resource state shares a bounded [image cache](../pp-workspace/AGENTS.md) across its background attachment jobs. Never encode or hash images in the event loop.
- `Worker::new` in `history.rs` creates only the channel and thread and returns immediately; `Store::open` happens inside the worker so the first frame never waits on `history.db`. Open failures uniformly report `Input history is unavailable; recall is limited to this run.`; on exit, `App::drop` sends `Shutdown` and joins the thread.
- Input recall uses the [runtime history limit](../pp-runtime/AGENTS.md) across all projects. Apply it to local submissions and late page replies, keeping image snapshots aligned with their text even when persistence is unavailable.
- Permission mode switching (`Shift + Tab` and `/permissions`) is independent of task/queue/panel state; `/permissions rules` and `revoke` execute on a dedicated `"pp-permissions"` thread; the `/setting` `General` tab reads/writes via the `"pp-settings"` thread and immediately synchronizes settings such as `FrameClock`.
- `/stats` reuses `pp_cli::stats::Worker`, with the main loop polling the `replies` and `warnings` channels separately; `/plugins` and `/mcp` changes hot-reload synchronously on the worker, while MCP teardown on exit remains owned by root `main`.
- On `/plan`'s `ExecutionPrepared`, the UI adopts the workflow/replay/usage/todo snapshots before sending ACK; `Ctrl + G` suspends the TUI (`surface::suspend`), launches the external editor for either the saved plan file or the main input draft, and re-imports revisions upon return.
- Transient notices and the double-`Esc` hint are right-aligned on the bottom input border. They expire without clearing `show_welcome` or displacing top-border metrics and queue status. `Ctrl + C` is progressive (close overlay → cancel active run & arm force-quit → clear draft/shell mode → double-tap exit within 1.5s), and `Ctrl + D` exits cleanly when idle with an empty draft.
- `/doctor` runs read-only diagnostics on a `"pp-doctor"` OS thread and works even in `State::Unavailable`; main-input `Ctrl + W` / `Alt + Backspace` / `Alt + B` / `Alt + F` support word editing with attachment-boundary protection; `App::submit_initial_command` runs before the first frame along the same submission path as pressing Enter; unknown slash commands emit a suggestion toast/error and preserve the draft.
- Main and Plan share the conversation stream. Review coalesces arguments in its own stream without changing main usage or speed. Clear transient previews before painting the exit frame.
- All `/test-*` debug entrypoints are uniformly gated behind `#[cfg(debug_assertions)]`.

## Verification Entrypoints

- Check and unit tests: `cargo check --locked -p pp-tui --all-targets`, `cargo nextest run --locked -p pp-tui --lib`.
- End-to-end verification of real PTY terminal state, streaming rendering, cancellation, panels, and drafts belongs to root `cli_agent`'s `tui::` cases; see [tests/AGENTS.md](../../tests/AGENTS.md).
