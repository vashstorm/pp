# pp-sandbox Guidelines

See the [workspace root guidelines](../../AGENTS.md) for general conventions; run all commands below from the workspace root.

## Responsibilities & Dependencies

macOS Seatbelt (`sandbox-exec`) and Linux Bubblewrap (`bwrap`) sandbox policy resolution, platform probing, command-line wrapper generation, and path read/write guards. Depends on `pp-config` and `anyhow`; must not depend on `pp-core`, `pp-workspace`, `pp-bash`, `pp-eval`, `pp-tools`, `pp-runtime`, `pp-cli`, or `pp-tui*`.

| Source | Responsibility |
|---|---|
| `src/lib.rs` | `Sandbox`, `Policy`, `EffectiveMode`, `SandboxStatus`, `DenialMetadata`, `ProbeResult`, `ReadAccessCheck` |
| `src/guard.rs` | Path canonicalization (including `/tmp` → `/private/tmp`, lexical normalization, and dangling symlink resolution) and the 5-tier read/write guards |
| `src/seatbelt.rs` | macOS Seatbelt platform probing, static SBPL template assembly, and `-D` parameter wiring (including `home_deny_root` `file-read-data` restriction and `home_allow_read`) |
| `src/bwrap.rs` | Linux Bubblewrap platform probing and mount assembly (including `--perms 0111 --tmpfs $HOME` and selective `--ro-bind-try` allowances) |

## Key Constraints

- Read the sandbox view and immutable policy per invocation; command authorization may additionally allow validated write scopes, outbound network, and human-approved read scopes (`session_reads` only overlays approved `~/.pp/agent/sessions/**` read scopes onto the sandbox policy for that call, while `home_allow_read` allows ordinary `$HOME` paths and **never** writes into `allow_read` to avoid punching through the `deny_read` credential zone). The 5-tier read precedence is `allow_read` > `deny_read` (sessions return `NeedsSessionApproval`; credentials return `ImmutableDenied`) > `home_deny_root` + `home_allow_read` (`NeedsOutsideApproval`) > `Allowed`; `SandboxReadScope::Unrestricted` or `without_home_restriction()` only lifts the default `$HOME` restriction and never weakens `deny_read`. See [pp-permission](../pp-permission/AGENTS.md) for out-of-workspace approvals and persistent rules.

- This crate stays strictly synchronous: no Tokio runtime, no owned traits, and no global statics.
- The read guard has two entrypoints: single-path `Policy::check_read` always normalizes; traversal pruning `Policy::is_read_denied` first takes a component-level lexical fast path for paths that are already absolute and contain no `..`—if the path is neither an ancestor nor a descendant of any denied root (including system aliases such as macOS `/tmp` ↔ `/private/tmp`), it allows immediately without calling `canonicalize`; all other cases fall back to `normalize_path` so the denied set never shrinks. `is_read_denied_resolved` always normalizes and is used during traversal only for symlink entries (and entries whose `file_type` cannot be obtained), because lexical paths cannot foresee link targets.
- Platform probing runs at most once when needed: `Sandbox::new` does not call `seatbelt::probe_platform()` when `mode = off`, leaving `SandboxState.probe` unprobed (`status()` still reports `effective=off` with no downgrade reason, and `policy()` is `None`); the first transition to an enabled mode via `set_mode_override`/`update_settings_mode` runs the probe once, preserving fail-closed semantics for explicit `workspace-write`/`read-only`. `Sandbox::disabled()` and `with_probe_for_test` remain the existing placeholder/injection entrypoints.
- SBPL templates contain only fixed literals and `(param "...")` references; all paths are passed via `-D K=V` parameters to prevent escape injection.
- `auto` degrades to off with a recorded reason when the platform probe fails (macOS: missing binary or nested sandbox; Linux: missing `bwrap`, old `bwrap`, or unavailable unprivileged user namespaces); explicit `workspace-write`/`read-only` must fail closed with an error when unavailable.
- On other platforms (neither macOS nor Linux), `probe_platform()` always reports unavailable and `auto` is equivalent to `off`.

## Entrypoints & Verification

- Crate check: `cargo check --locked -p pp-sandbox --all-targets`.
- Unit tests: `cargo nextest run --locked -p pp-sandbox --lib`.
