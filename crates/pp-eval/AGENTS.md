# pp-eval Guidelines

See the [workspace root guidelines](../../AGENTS.md) for general conventions; run all commands below from the workspace root.

## Responsibilities & Dependencies

Persistent, stateful Python and JavaScript REPL kernel host and runtime probing: Python interpreter and JavaScript runtime discovery (preferring Bun, falling back to Node.js >= 18 when unavailable), environment variable sanitization (filtering provider API keys), `runner.py`/`runner.js` caching and protected control FD isolation, process-group supervision, `SIGINT` soft interrupt with `SIGTERM`/`SIGKILL` escalation cleanup, duplex NDJSON callback bridge (`tool_call` ↔ `tool_result`), streaming output, and image capture. Depends on `pp-core`, `pp-config`, `pp-workspace`, and `pp-sandbox`; must not depend on `pp-stats`, `pp-llm`, `pp-mcp`, `pp-lsp`, `pp-bash`, `pp-tools`, `pp-runtime`, `pp-cli`, or `pp-tui*`.

| Source | Responsibility |
|---|---|
| `src/lib.rs` | Public contracts (`Session`, `Language`, `CellRequest`, `CellOutcome`, `CapturedImage`, `PythonRuntime`, `probe_python`, `JsRuntime`, `JsRuntimeKind`, `probe_js`) |
| `src/runtime.rs` | Environment variable filtering, Python interpreter path resolution (explicit config, venv, `~/.pp/agent/python-env`, `PATH`), and lightweight probe cache |
| `src/js_runtime.rs` | JavaScript runtime probing (explicit `eval.js_runtime`, Bun preferred, Node.js >= 18 fallback) and lightweight probe cache |
| `src/kernel.rs`, `src/kernel/*` | Python/JS subprocess lifecycle, process-group supervision, protected control FDs (Python `dup`, JS fd 3/4 + `poll` draining), NDJSON frame protocol/loop, callback bridge dispatch, interrupt escalation, and output aggregation |
| `src/runner.py` | Zero-dependency Python 3.9+ REPL kernel embedded in the binary, FD isolation, AST/magic-command rewriting, rich image extraction, and prelude helpers |
| `src/runner.js` | Zero-dependency JavaScript REPL kernel (Bun / Node.js) embedded in the binary, control FD 3/4 isolation, `node:vm` persistent context, top-level `await`/binding persistence, image extraction, and prelude helpers |

## Key Constraints

- This crate stays strictly synchronous (std OS threads + `mpsc` + `libc`) and does not introduce a Tokio runtime.
- The control channel is strictly isolated from user output: `runner.py` `dup`s the original control `stdin`/`stdout` onto private descriptors and redirects `fd 0` to `/dev/null` and `fd 1`/`fd 2` to capture pipes; the JS kernel maps the control channel to `fd 3`/`fd 4` (`PP_EVAL_CTRL_IN_FD`/`PP_EVAL_CTRL_OUT_FD`) in `pre_exec`, connects `fd 0` to `/dev/null`, and drains `fd 1`/`fd 2` preferentially on a single host `libc::poll` thread. User code or spawned child processes must never pollute the NDJSON frame channel.
- Timeouts and cancellations first send `SIGINT` + an `interrupt` frame to preserve kernel variables; only when the grace period expires without exiting does cleanup escalate to process-group `SIGTERM`/`SIGKILL`, surfacing `CleanupError` if reclamation fails.
- Environment sanitization must strip common LLM and search provider keys and never pass them through to Python/JS subprocesses.
- Sandbox: `Session` maintains `KernelState` independently per language, wraps the kernel process with the current `pp_sandbox::Policy` on startup or policy switch, records `sandbox_fingerprint` as `(EffectiveMode, Policy::fingerprint())`, and automatically restarts the corresponding kernel whenever mode/network/`read_scope`/`allow_read`/overlay changes; errors caused by sandbox denials attach `sandbox` metadata to the result.

## Entrypoints & Verification

- Crate check: `cargo check --locked -p pp-eval --all-targets`.
- Unit tests: `cargo nextest run --locked -p pp-eval --lib`.
