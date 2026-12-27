# pp-mcp Guidelines

See the [workspace root guidelines](../../AGENTS.md) for general conventions; run all commands below from the workspace root.

## Responsibilities & Dependencies

MCP (Model Context Protocol) client, config discovery, connection lifecycle, and tool proxy domain. Depends on `pp-core` and `pp-config`; must not depend on `pp-stats`, `pp-llm`, `pp-runtime`, `pp-cli`, or `pp-tui*`.

| Source | Responsibility |
|---|---|
| `src/lib.rs` | Config types, `Access`, `McpManager`/`State`, and shared server types |
| `src/config.rs` | `~/.pp/agent/mcp.json` reading/validation, enabled plugin `.mcp.json`/inline `mcpServers`, and Claude/Codex config discovery |
| `src/client.rs` | Stdio JSON-RPC client and process-group reclamation |
| `src/remote.rs`, `src/remote_tests.rs` | Streamable HTTP and legacy SSE transports (internally owns a current-thread Tokio runtime) |
| `src/connect.rs`, `src/connect_status.rs` | Startup background connection, blocking connection, and `ConnectSnapshot` progress snapshot: startup chunks config order into batches of at most 4 servers for parallel discovery while preserving config order for commits, progress, and the tool table; explicit `connect_enabled` runs two-phase discover→commit serially |
| `src/inspection.rs` | Bounded display metadata from the negotiated protocol, advertised capabilities and tool schemas. Server annotations are hints only and never affect permissions or read-only filtering. |
| `src/call.rs`, `src/view.rs` | Tool invocation (including read-only subagent proxy), tool table, list snapshot, and search/resolution APIs for the fixed dual-tool proxy (`available_tool_count`/`available_servers`/`search_tools`/`resolve_tool_name`/`ToolSummary`) |
| `src/command.rs`, `src/manage.rs`, `src/lifecycle.rs` | `/mcp` subcommand table, `View` rendering, management entrypoints, and shutdown teardown |

## Key Constraints

- Protocol semantics, config source precedence (`pp → plugin:<name> → Claude → Codex`, where `plugin:*` allows stdio/HTTP/SSE and extra fields while preserving expanded values such as `${CLAUDE_PLUGIN_ROOT}`), lock ordering (`control` serializes config and connection mutations; `state` protects in-memory state only; lock order is strictly `state → server`), non-blocking startup connection, tool-level filtering for read-only access (reusing existing connections), and `shutdown()`/`Drop` teardown contracts remain unchanged; production processes share `SharedPlugins` via `McpManager::new_with_plugins`.
- Shutdown cancels `connect_token` first and releases `control` before joining the worker thread (the worker acquires `control` on startup, so joining while holding it would deadlock), resetting unstarted targets to `not connected` so `/mcp reconnect` can retry them.
- `call` resolves the tool and access under `state`, clones the server handle and that server's shared definition snapshot, releases `state`, then blocks on the `server` lock; lazy rebuild after cancellation completes under the `server` lock by comparing against the pre-release definition snapshot without re-acquiring `state`. Read-only subagents share the same manager; `Tools.mcp_shared` routes dispatch through `proxy_call` (worker thread + fresh transport token) so cancelling a subagent does not disrupt the parent connection.
- Plugin MCP servers (`plugin:*` source) cannot be independently enabled or disabled: `enabledServers`/`disabledServers` have no effect on them, and `save_enabled` (`/mcp enable|disable`) rejects them directly; they can only be toggled via `/plugins`.
- `pp`'s `mcp.json` silently ignores unknown fields and preserves them when saving enable/disable state. External definitions from Claude/Codex validate supported fields and transport types according to import rules.
- Unit tests and embedded scenarios must only use `McpManager::empty()` or `new_isolated(path, cwd)`: when a dependency crate is compiled outside test mode, `cfg(test)` is inactive, so no unit test may read Claude/Codex sources under `HOME` or spawn real server processes.
- Startup connection: `run_connect` splits config order into chunks of at most 4 servers, uses `std::thread::scope` within each chunk to run `discover_server` in parallel (registering `ConnectionSlot` before spawning, without publishing anything), and after joining calls `commit_discovered_server` in config order (checking duplicate names and the 256-tool cap and writing to the tool table), so duplicate-name and cap decisions depend solely on config order. Within a chunk, statuses are first marked `connecting` as a group while unstarted chunks stay `pending`, and `await_connect` still returns only after all chunks finish. `Cancelled`/`CleanupError` stops uncommitted clients in the same chunk and does not launch subsequent chunks; explicit `connect_enabled`, `/mcp reconnect|reload`, and the test entrypoint `connect()` remain serial discover→commit.
- Tool table revision: `State.tools_revision` is monotonically increasing; only connection commits, `/mcp` management mutations (`disable`/`reload`), and `shutdown` call `publish_tools_change()`, and no read-only query (`definitions`/`view`/`tools_revision`) ever increments it. `McpManager::tools_revision()` lets upper layers decide whether rebuilding the tool table is worthwhile. It does not reflect availability flips caused by `client.stopped` (that transition occurs while holding the `server` lock, and incrementing would violate the `state → server` lock order); this is a known boundary, and the execution layer still rejects calls based on live availability.
- `tests/fixtures/mcp_barrier_server.sh` is the sole handshake barrier fixture (`MCP_BARRIER_DIR`'s `$$.pid`/`$$.ready`/`release`, `MCP_INIT_DELAY_SECONDS`, `MCP_TOOLS`, `MCP_BARRIER_INVALID_SCHEMA`); `connect.rs`'s `parallel_connect` tests reference it without copying to prove intra-chunk parallelism, config-order capping, and cancellation cleanup.
- `remote_tests.rs` references the root fixture `../../../tests/fixtures/mcp_remote.rs`; do not copy fixtures.
- Limits: at most 32 servers, 256 tools, and 1 MiB per message; errors and logs must never leak response bodies, command arguments, environment values, or credentials.
- Sanitize warnings/text directly with `pp_core::text::display_text`.

## Entrypoints & Verification

- Crate check: `cargo check --locked -p pp-mcp --all-targets`.
- Unit tests: `cargo nextest run --locked -p pp-mcp --lib`.
- End-to-end behavior is covered by `mcp_` cases in root `cli_agent`; see [tests/AGENTS.md](../../tests/AGENTS.md).
