# pp-lsp Guidelines

See the [workspace root guidelines](../../AGENTS.md) for general conventions; run all commands below from the workspace root.

## Responsibilities & Dependencies

LSP (Language Server Protocol) client registry, stdio JSON-RPC transport, adapters, diagnostics orchestration, save coordination (`writethrough`), read-only virtual preview, and the `lsp` tool. Depends on `pp-core`, `pp-config`, and `pp-workspace`; must not depend on `pp-stats`, `pp-llm`, `pp-mcp`, `pp-bash`, `pp-tools`, `pp-runtime`, `pp-cli`, or `pp-tui*`.

| Source | Responsibility |
|---|---|
| `src/lib.rs` | Crate entry point, module boundaries, and public/crate re-exports |
| `src/registry.rs`, `src/registry/*` | `Registry` (lazy discovery and config snapshot caching), project trust verification, client lifecycle/reaping, `Cleanup`, and `ClientState` |
| `src/tool.rs`, `src/tool/*` | `LspToolHost` port trait, `lsp` tool schema, action-level access gating, and execution of all 14 actions |
| `src/client.rs`, `src/client/*` | Managed stdio client lifecycle, document synchronization, saves, and diagnostics collection |
| `src/transport.rs`, `src/transport/*` | JSON-RPC framing transport, dispatching, and subprocess management |
| `src/edits.rs`, `src/edits/*` | Read-only edit suggestion validation and virtual preview (does not commit files) |
| `src/diagnostics.rs`, `src/writethrough.rs` | Diagnostics collection/rendering, `Owner`/`Coordinator`/`Ticket` save coordination, and late delivery |
| `src/config.rs`, `src/config/*`, `src/defaults.json` | Shallow merging of server definitions and built-in defaults table |
| `src/uri.rs`, `src/position.rs`, `src/format_options.rs`, `src/types.rs`, `src/adapters.rs` | URI conversion, UTF-16 position conversion, formatting options, and protocol DTOs |

## Key Constraints

- `LspToolHost` is the sole port trait between `pp-lsp` and the tool host, implemented by `Tools`; the `lsp` tool never applies `workspace/applyEdit` or executes server commands—it only returns edit suggestions. `pp_lsp::tool::resolve_read_targets` extracts the local target paths involved in each action (including `~/` expansion and static glob prefixes) without introducing a dependency on `pp-sandbox`, allowing `pp-tools` to pre-validate sandbox read boundaries and permission approvals.
- Lazy discovery: `Registry::new` only records the discovery inputs (`cwd`, user `lsp.json` path, `LspSettings`) without reading from disk or calling `stat`. Only on the first query (`lsp` tool, save coordination, diagnostics, or status) does it synchronously read and shallow-merge the three configuration layers (built-in / user / project) and run local discovery (marker probing and executable resolution), caching the result on the instance keyed by that triple; repeated queries on the same `Registry` reuse the same snapshot without re-running discovery. `reload` (`reload_config`) re-reads from disk, recomputes discovery, and replaces the server-name-to-identity index; `lazy=true` only means not pre-warming server processes and is unrelated to discovery timing. Changes to either path must cover: construction performs no disk reads, the first query picks up the latest files, and the snapshot remains unchanged until `reload`.
- Parsing and field validation results for the built-in `defaults.json` (a compile-time constant) are cached in a process-level `OnceLock` that holds no `cwd`, settings, or other business state; user/project layer merging and local discovery remain per-`Registry`-instance and must never store discovery results depending on `cwd` or file contents in a global cache.
- `lsp.json` ignores unknown configuration fields. Entries in the server map continue to validate known fields, and the contents of `initOptions` and `settings` are forwarded to the corresponding server.
- When started from a subdirectory of a Rust project, lazy discovery walks up parent directories to find the nearest Rust project marker and launches/initializes `rust-analyzer` with that directory. Config lookup locations and tool paths remain relative to the session startup directory.
- Rust semantic queries and diagnostics wait preferentially for `experimental/serverStatus` to report workspace readiness, falling back to the status RPC on older servers. Waiting shares the budget of the current call and does not hold the document operation lock. When the workspace is not ready, empty navigation results or empty diagnostics must not be treated as valid results.
- The background idle reaper thread does not read configuration when no clients have been started (avoiding premature lazy discovery triggered by background scans); timeout and reclamation semantics remain unchanged.
- There is a single source of truth for diagnostics freshness: `Diagnostics::fresh_snapshot` requires cached `seq > 0` (not invalidated by save sync, etc.) and `epoch` equal to the current generation (not advanced by `workspace/diagnostic/refresh`). Push reuse, `unchanged` reports, and quick-fix context for `code_actions` may only add version conditions on top of it and must not maintain separate epoch rules.
- A single-file read failure during save sync (`client/save.rs`) does not fail the entire batch: first clear `pending_write`, invalidate diagnostics for that URI, and record the known change kind in `didChangeWatchedFiles`, then return it as a warning and continue with the remaining files in the batch; `edits/sync.rs` merges these warnings into the `sync_saved` report. Transport, cancellation, and notification errors still propagate unchanged.
- Test fixture paths reference `../../tests/fixtures` two levels up from this crate's manifest; do not copy fixtures.
- Report DTOs (`ReportStatus`, etc.) come from `pp_core::lsp_report`; the configuration type `LspSettings` comes from `pp_config::config`.
- Save coordination waits at most `INLINE_WAIT` (500 ms, `src/writethrough.rs`) inline for diagnostics; after the inline timeout the same job continues in the background without re-sending the diagnostic request. Normal saves write to disk as-is and then synchronize real text and versions. Plan/Review/read-only subagents may obtain suggestions while edits remain subject to normal tool gating; queries are in the Read tier and `reload` is in the Write tier. Server processes themselves are not a filesystem sandbox.

## Entrypoints & Verification

- Crate check: `cargo check --locked -p pp-lsp --all-targets`.
- Unit tests: `cargo nextest run --locked -p pp-lsp --lib`.
- Pure in-memory diagnostics cache, workspace checkout, and tool-gating cases belong in L1; the malformed/missing assertions from the former `lsp_diagnostics_malformed_pull_never_clean` are fully covered by the stronger `lsp_client_pull_malformed_unchanged_and_issues_transitions`, so the former test was removed in full.
- End-to-end LSP scenarios are covered by `lsp_` cases in root `cli_agent`; see [tests/AGENTS.md](../../tests/AGENTS.md).
