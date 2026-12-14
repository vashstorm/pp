# crates/pp-mock-ai

See the [workspace root guidelines](../../AGENTS.md) for general conventions; run all commands below from the workspace root.

## Responsibilities & Boundaries

`pp-mock-ai` is a local Responses mock server and embedded debug scenario crate (`/test-*`) enabled only in `debug_assertions` builds: it provides `MockServer`, `MockEndpoint`, `MockTest`, `run_test`, and the `src/mock_ai/scenarios/*.json` fixtures.

- All exports and runtime entrypoints are active only under `#[cfg(debug_assertions)]`; default release builds neither register commands nor start listeners, and exclude the runtime mock server implementation.
- `Instruction.status` (`400..=599`) in a mock script makes that request fail directly with that HTTP status code without sending SSE, and must not simultaneously carry body text, `think`, a non-null `response` echo, tools, usage, or `auto_continue`; a scenario-declared `retry_budget_seconds` overrides the default `0` retry budget so `/test-fail` can exercise automatic retry and recovery.
- The server implements Responses SSE only, with queues routed by URL run/lane; the first top-level `mock_script` or bare array is fully validated, and subsequent bodies are not parsed while the queue is not exhausted. `auto_continue` continues within the same response, and `response` only echoes data without executing or intercepting tools. HTTP is served by `MockServer`'s single OS service thread (current-thread Tokio runtime + `axum::serve`), while `MockEndpoint` holds only the port, cancellation token, and queue; `Drop` immediately cancels, joins the service thread, and clears the queue without waiting for connections to drain. Requests are routed by raw request-target (no normalization or decoding), script parsing runs inside `spawn_blocking` and does not commit results after shutdown; SSE generation is an async task, and the response body holds a `BusyGuard` until EOF or body drop.
- Scenario JSON files are embedded at compile time via `include_str!`; each run creates a fresh Agent/Tools/registry via `pp_runtime::agent::Agent::new_mock` with isolated workspace/config/sessions/locks under the system temp directory. It uses a fixed mock catalog/roles, empty skills/MCP, disabled LSP, and yolo approval, without reading real user agent/MCP definitions, modifying `HOME`/`cwd`, or writing real stats.
- Scenarios may optionally declare a fixed `/tmp` workspace via `workspace` (only an absolute directory under `/tmp` or `/private/tmp`; the temp root itself is rejected); it is recursively deleted on completion only if created by the current run, whereas pre-existing directories are left intact and deletion failures do not escalate to `CleanupError`. Out-of-workspace write assertions use `pp-mock-escape.txt` in the workspace's parent directory.
- `/test-task` uses four independent mock lanes with real task/wait and subagent tools; `/test-tools` uses a fresh Agent per run, covers `edit` sequentially for replace/hashline, and preserves expected tool failures; `/test-write` streams each turn's body in explicit chunks at 50 mock tokens/s and streams arguments according to `tokens_per_second`; `/test-ui` goes through the native client and SSE parser without synthesizing events.
- The runner forwards only real events, and `Prepared` supplies a temporary display snapshot; success verifies that all lanes are drained, while failure/cancellation skips success assertions. Teardown always stops subagents, background bash, and MCP/LSP first, then drops the Agent and releases queues and directories; `CleanupError` is never downgraded.

## Entrypoints & Verification

- Checks: `cargo check --locked -p pp-mock-ai --all-targets` and `cargo check --locked -p pp-mock-ai --all-targets --release`.
- Unit tests: `cargo nextest run --locked -p pp-mock-ai --lib`.
