# pp-llm Guidelines

See the [workspace root guidelines](../../AGENTS.md) for general conventions; run all commands below from the workspace root.

## Responsibilities & Dependencies

Dual-protocol model request domain: streaming drivers, retries, parsing, and usage/stats correlation for Chat Completions and Responses, plus HTTP execution for web read and keyless web search. Depends on `pp-core`, `pp-config`, and `pp-stats`; must not depend on `pp-runtime`, `pp-cli`, or any `pp-tui*` crate. Role fallback, task-level routing, session history conversion, and tool execution belong to runtime.

| Source | Responsibility |
|---|---|
| `src/lib.rs` | `OpenAiClient`, request entrypoints, runtime lifecycle, and stats/journal correlation |
| `src/chat.rs` | Chat Completions driver |
| `src/responses.rs` | Responses driver |
| `src/keepalive.rs` | Silent KV-cache keep-alive requests during `wait` (`keepalive_completion`/`keepalive_response`, `KeepaliveOutcome`, early stop on first Codex stream event, and 50ms settlement polling) |
| `src/streaming.rs`, `src/streaming/tests.rs` | SSE reassembly and stream aggregation (implementation remains private) |
| `src/retry.rs` | Failure classification, `Retry-After`, wait budget, and retry logic |
| `src/parse.rs` | Response-to-turn conversion |
| `src/http.rs` | Public `HttpResponse { bytes, final_url, content_type }` and `MAX_INPUT_BYTES = 20 * 1024 * 1024` |
| `src/web_search/` | Keyless HTTP search dispatch, query syntax parsing and lenient post-filtering, and Startpage/DuckDuckGo/Public/HackerNews/SearXNG adapters |
| `src/tests.rs`, `src/tests/web_search_cases.rs` | Existing protocol/retry/parsing/web search unit tests |

## Key Constraints

- **Sync boundary**: `OpenAiClient` owns its own current-thread Tokio runtime while upper layers remain synchronous; do not add async upper layers, background runtimes, or Tokio task layers. This crate's runtime serves only model requests, web read, and web search; auth HTTP's runtime belongs to `pp-config::auth::http`, the embedded Bash host's runtime belongs to runtime's `tools/bash/host.rs`, the local stats server and mock AI server each own a runtime on their respective server thread, and `pp-test-support` test transport is likewise dev-only. Tokio must not spread beyond these boundaries.
- **Auth**: Call `pp_config::auth::http` directly; do not reintroduce `llm::auth`, forwarding functions, or compatibility re-exports. Auth HTTP's synchronous entrypoints and wire types are maintained by [config](../pp-config/AGENTS.md).
- **Retries**: Connection errors, provider HTTP errors, stream interruptions, and response parse errors share a per-model default cap of 10 sends (which callers may tighten per request via `*_with_max_attempts`, e.g., 4 sends for non-final models in a role with fallback) and the `rate_limit_retry_budget_seconds` wait budget; integer-second `Retry-After` takes precedence, otherwise exponential backoff runs at 2, 4, 8, 16, 32, 64, 128, 256, 512 seconds (default cumulative wait budget 1022 seconds). Cancellation, local config, journal, and cleanup errors stop immediately without retrying. Pure connection retries merge their counts, streaming failures are counted independently, and initial context is not captured twice. Primary and fallback models each receive an independent retry allowance without nesting.
- **Streaming & history boundaries**: Rebuild the stream aggregator on every attempt; incomplete responses never enter valid history and their tools are never executed; already-emitted output retains its failure marker. Partial output and valid history boundaries must never merge or drift across retries, cancellations, or protocol switches. Parsing entrypoints keep their existing signatures; streaming aggregation implementation remains private, and `retry`/`parse` expose only items actually used by runtime. Argument fragments for file tools (`edit`/`write`) are published as transient previews via `AgentEvent::ToolArgumentsDelta { tool, index, text }`: tool names enter the event only after passing the `preview_tool` allowlist (only `"edit"`/`"write"`), do not authorize tool execution, never enter valid history or the journal, and exist solely for temporary TUI display.
- **Cancellation**: Cancellation propagates via `CancellationToken`; after cancellation, partial output must never be treated as a complete turn, nor may session writes or tool execution continue. Stats semantics for post-send cancellation are handled by stats; this crate only reports via existing callback ordering.
- **Stats & journal ordering**: Preserve the existing ordering among the `on_request_sent` journal callback, usage accounting, and stats snapshots; do not shift call sites during refactors. Initial context is not captured twice; `HttpResponse` has a single type identity. Live cost estimates during generation are pushed only via `Ledger::progress` on `AgentEvent::ModelOutputProgress` (request body ÷3 for estimated input, received bytes ÷3 for estimated output), are never persisted to stats, and do not alter settlement timing.
- **Silent keep-alive boundary**: `keepalive.rs` executes a single attempt with zero retries, a 30-second total timeout, and a 50ms poll interval checking `is_settled` and cancellation; it emits no `AgentEvent`, does not trigger `record_model_usage`, and does not mutate `stats_key`; GitHub Copilot forces `x-initiator=agent`; `OpenaiCodex` disconnects early upon receiving the first output/reasoning stream event without marking the session ledger `incomplete` due to missing usage; stats persistence uses the caller-supplied `cache_keepalive` context, and 4xx responses (excluding 408/429) return `FatalFailure`.
- **Web read**: `OpenAiClient::fetch_read_url(&mut self, url: &str, cancellation: &CancellationToken) -> Result<pp_llm::http::HttpResponse>` uses a dedicated connection pool (`read_http`) so it does not pollute model request connections; cumulative reads exceeding `MAX_INPUT_BYTES` (20 MiB) must fail rather than truncating and pretending to succeed. Redirect, content-type, and final URL behavior follow the existing implementation.
- **Versioning**: Welcome screens, HTTP User-Agent, and MCP/LSP `clientInfo` use the workspace-inherited `CARGO_PKG_VERSION`; do not define separate versions in sub-crates.
- **Error redaction**: Provider error bodies, command arguments, environment values, and credentials must never appear in terminal errors or logs; bounded error context is permitted only when masked through existing `redacted_error`/logging redaction. When an OpenCode Go workspace regional restriction is detected, model errors use a fixed message, skip retries on the same model, and let runtime handle fallback according to existing policy. Local config, journal, and cleanup errors must never be converted into retryable model errors.
- **Protocols**: Request types, streaming events, and parsing for Chat and Responses remain one-to-one; a model's protocol is determined by config's `ModelCatalog`—never perform automatic protocol fallback inside the client. Chat usage cache reads support DeepSeek-style top-level `prompt_cache_hit_tokens`/`prompt_cache_miss_tokens` (which the SDK drops as unknown fields): when `prompt_tokens_details.cached_tokens` is absent, `ChatChunk::decode` folds it back into that field (`prompt_tokens` = hit + miss), while unreported values remain unknown rather than being zero-filled.
- **Role fallback is outside this crate**: Task-level fallback routing, restoring the primary model on the next task, cross-protocol switching, and transient request isolation all live in runtime; this crate solely executes the concrete model request it receives. See [pp-runtime/AGENTS.md](../pp-runtime/AGENTS.md) for those rules.

Shared test fixtures and request/retry scenarios live in `src/tests.rs`; web read and protocol parsing scenarios live in `src/tests/web_cases.rs` and `src/tests/protocol_cases.rs`, respectively.

## Entrypoints & Verification

- Crate check: `cargo check --locked -p pp-llm --all-targets`.
- Unit tests: `cargo nextest run --locked -p pp-llm --lib`, covering stream aggregation, parsing for both protocols, retry budget/`Retry-After`, cancellation, and web read limits.
- Streaming, protocol switching, and stats correlation against the real binary are tested in root `cli_agent` (`streaming_`, `model_switch`, and `stats_` cases)—see [tests/AGENTS.md](../../tests/AGENTS.md); see [AGENTS.md](../../AGENTS.md) for concurrency and full-suite rules.
