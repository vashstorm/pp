# pp-bash Guidelines

See the [workspace root guidelines](../../AGENTS.md) for general conventions; run all commands below from the workspace root.

## Responsibilities & Dependencies

Embedded Bash host (`brush-core`/`brush-builtins`), external process-group supervision, background task management (`TaskManager`/`BackgroundCleanup`), pipeline stage failure diagnostics, and AST command display (`display`). Depends on `pp-core`, `pp-config`, `pp-workspace`, and `pp-sandbox`; must not depend on `pp-stats`, `pp-llm`, `pp-mcp`, `pp-lsp`, `pp-tools`, `pp-runtime`, `pp-cli`, or `pp-tui*`.

| Source | Responsibility |
|---|---|
| `src/lib.rs` | Foreground `run`, `TaskManager`, `BackgroundCleanup`, and module boundaries |
| `src/host.rs` | Embedded brush interpreter host (internally owns a current-thread Tokio runtime) |
| `src/supervisor.rs`, `src/supervisor/*` | External subprocess process-group supervision, adaptive poll cells, monitor thread, and sandbox wrapping/file-open interception (`sandbox.rs`) |
| `src/observation.rs` | Interpreter command display events and bounded pipeline stage failure summaries |
| `src/display.rs`, `src/display/*` | Width-independent command display snapshots based on the brush AST (4096-node / 64-depth limits) |

## Key Constraints

- The embedded host is one of the Tokio boundaries (owning its own service thread only); upper layers remain synchronous.
- Pipeline stages are connected through brush's native pipes. Each Bash invocation's `pipeline_failures` records only the total count of observed non-zero stages and up to 32 detail entries, each containing the pipeline index, stage index, exit status, and optional signal.
- The process-group monitor uses adaptive polling (`supervisor/monitor.rs`): a 5ms baseline while unobserved child processes exist or TERM/KILL escalation is in progress, backing off exponentially up to a 50ms ceiling when no state changes occur; new registrations, child exits, explicit stops, interpreter exit, and lease releases reset immediately to the baseline, and a sleep cycle never crosses a grace/timeout deadline (preserving the 1s TERM-to-SIGKILL escalation window). On macOS, the wait step also registers tracked PIDs with `kqueue` (`EVFILT_PROC` `NOTE_EXIT` + `EVFILT_USER`) to wake `reap()` immediately upon process exit while preserving the same backoff ceiling, deadline clamping, `waitid(WNOWAIT)`, and `kill_deadline` state machine. Post-SIGKILL reclamation has an independent 1s `kill_deadline`: when it expires, only if external processes truly survived SIGKILL—some registered process has still not been observed to exit, or a registered process group still has live members in the kernel—does the monitor log a fixed diagnostic, write a cleanup error to unfinished `ProcessCell`s and wake their wakers, and abandon reclamation to enter the terminal state. If all registered processes have been observed to exit and no live members remain in their groups, all that remains is waiting for the interpreter to release group leases and reap the anchor—normal teardown—so the window is refreshed to keep waiting without reporting a cleanup error (blocking caller callbacks only delay interpreter progress and are not a kernel refusal to reap). Unreaped records keep their true observed/reaped status without fabricating exit codes, and `Supervisor::wait()` must never join indefinitely.
- Background tasks have no fixed execution timeout, but all of them must be reaped before the user task completes or cancels; `CleanupError` must propagate upward to stop the Agent.
- AST command display: `src/display.rs` and `src/display/` generate width-independent OMP 18.19.0–style semantic lines from the locked brush AST; `display/printer.rs` retains `Printer` fields plus `new`/`program`/`analyze`/`register`/`push` and `inline_command`/`items`/`arguments`/`has_redirections`, while `display/printer/{traversal,statements,documents,idioms}.rs` hold traversal, statement, document, and idiom methods (submodules use `impl Printer` blocks and `&mut Printer`, with private fields declared only in the parent file). `PipelineObserver`'s optional command callback (`src/observation.rs`) uses parse units, original syntax spans, and independent execution sequence numbers, and function registrations preserve their defining unit—never guess attribution from command text. Child process terminal states follow real wait/poll outcomes; cancellation or dropping observation handles never fabricates exit codes.
- Foreground commands reuse the 50ms host polling interval and emit `ToolShellSnapshot` by revision (a changed preview is published at most once every 50ms while running); background snapshots read from the same run, freezing a bounded `result.shell` and releasing execution state on completion. Pre-parsing during preparation produces display data only and the real interpreter registration reuses that unit; display failure or exceeding the 4096-node / 64-depth caps falls back to raw text without affecting execution. Variable inlining never reads the host environment, and complex control flow or mutable expressions are conservatively preserved.
- Vendored command/pipeline observation regressions keep their locked versions and patches; never upgrade dependencies during refactors or splits.
- Sandbox: foreground and background bash accept an optional `Arc<pp_sandbox::Policy>`, append the temporary directory `.pp-tmp-*` as a writable root per command, wrap external subprocesses via `Supervisor`, and filter in-process brush redirections/builtins/`source` file accesses; when a sandbox denial is hit, `HostOutcome` sets `sandbox_blocked`.

## Entrypoints & Verification

- Crate check: `cargo check --locked -p pp-bash --all-targets`.
- Unit tests: `cargo nextest run --locked -p pp-bash --lib`.
- End-to-end `Tools::execute` display stripping and pipeline integration regressions live in `pp-runtime` (and split-out `pp-tools`) and root `cli_agent`.
- Shell display tests: `cargo nextest list --locked --workspace -E 'test(shell_display)'` then run with the same filter; vendor command/pipeline observation regressions must also be run separately (copy the crate into a temporary standalone workspace while leaving the project manifest/lock untouched).
