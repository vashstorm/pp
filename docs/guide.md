# pp User Guide

[← Back to Project Home](../README.md) · [简体中文指南](guide.zh-CN.md)

This guide covers everything you need to install, configure, automate, extend, and operate `pp` in depth. For a brief introduction, see the [README](../README.md).

## Contents

- **[Getting Started](#getting-started)**: [Installation & Building](#installation-and-building) · [CLI Invocation & Modes](#cli-invocation-and-modes)
- **[Configuration](#configuration)**: [Local Databases](#local-databases) · [Subscription Authentication](#subscription-authentication) · [Model Catalog](#model-catalog-modelsyml) · [Provider Transport](#provider-transport-settings) · [Application Settings](#application-settings-settingsyml) · [Model Roles](#model-roles) · [Validation & Model Selection](#validation-and-model-selection)
- **[Interactive Experience](#interactive-experience)**: [Commands & Shortcuts](#commands-and-shortcuts) · [Terminal Interaction](#terminal-interaction) · [Todo List](#todo-list) · [Plan Mode](#plan-mode) · [Ask Panel](#ask-panel)
- **[Tools & Security](#tools--security)**: [Tools, Permissions & Sandboxing](#tools-permissions-and-sandboxing) · [Built-in Tools](#built-in-tools) · [Bash Artifacts](#bash-artifacts) · [Subagents](#subagents)
- **[Extensibility](#extensibility)**: [System Prompts](#system-prompts) · [Project Instructions (AGENTS.md)](#project-instructions-agentsmd) · [Markdown Prompt Commands](#markdown-prompt-commands) · [Skills](#skills) · [Plugins](#plugins) · [Lifecycle Hooks](#lifecycle-hooks) · [MCP Tools](#mcp-tools) · [Language Servers (LSP)](#language-servers-lsp)
- **[Sessions & Context](#sessions--context)**: [Context Usage & Compaction](#context-usage-and-compaction) · [Session Tree & Esc](#session-tree-and-esc) · [Session Persistence & Resume](#session-persistence-and-resume)
- **[Operations](#operations)**: [HTTP Protocols](#http-protocols) · [Request Statistics](#request-statistics) · [Diagnostic Logs](#diagnostic-logs) · [Data Cleanup](#data-cleanup)
- **[Engineering](#engineering)**: [Development & Verification](#development-and-verification) · [References](#references)

---

## Getting Started

Install `pp` and learn how each invocation starts and exits.

### Installation and Building

`pp` supports macOS (Apple Silicon / x86_64) and Linux (x86_64 / ARM64) and requires `bash` on `PATH`. In-process `rg` and `glob` searches require no external tools. The TUI defaults to Nerd Font icons (with built-in `unicode` and `ascii` fallbacks via `/themes` or `/setup`). On macOS, enable Option as Alt/Meta in your terminal to use `⌥` shortcuts.

#### Release Packages

| Platform | Installation |
| --- | --- |
| macOS | Open the `.dmg` and run `Install pp.command`. Installs `pp` to `~/.local/bin` as the current user without `sudo`. |
| Fedora | `sudo dnf install ./PACKAGE.rpm` |
| Ubuntu | `sudo apt install ./PACKAGE.deb` |

#### Building from Source

Building from source requires a stable Rust toolchain supporting **Edition 2024**, GNU Make, `bash`, and a C toolchain (`Xcode Command Line Tools` on macOS; `gcc`/glibc toolchain on Linux, plus `bubblewrap` for Linux sandboxing). Both `make install*` targets use `uv` to regenerate `dist/index.html` and the chapter pages from `docs/guide.md` and `docs/guide.zh-CN.md` before installation. Keep the shared `guide.css` and `guide.js` files alongside the HTML pages when deploying the guide. `make` (default `install-dev`) and `make install-dev` also require `jq`.

```sh
make                    # Default: same as make install-dev
make install            # Keep release binary at target/release/pp and copy it to ~/.local/bin/pp (same as make install-release)
make install-dev        # Build dev binary and install to ~/.local/bin/pp (cargo build, no release packaging)
```

For manual Cargo builds:

```sh
cargo build --locked            # Debug build -> ./target/debug/pp
cargo build --release --locked  # Release build -> ./target/release/pp
```

- All profiles (`dev`, `test`, `release`) use the default LLVM backend (no Cranelift or nightly flags).
- The `dev` profile uses optimization level `1` (keeps TUI frame rendering responsive), enables incremental compilation, disables debug info, and strips symbols. Cargo still disables incremental compilation for registry dependencies. The `test` profile inherits `dev` so builds and tests share compiled dependencies; `release` disables incremental compilation and uses fat LTO. Incremental caches increase `target/debug` disk usage; to opt out temporarily, run `CARGO_PROFILE_DEV_INCREMENTAL=false cargo build --locked`.
- Cargo chooses build parallelism based on the available CPUs. To reduce memory use, run `cargo build --locked -j 4` or set `CARGO_BUILD_JOBS=4`.
- Release packaging sets `PCRE2_SYS_STATIC=1` to link PCRE2 statically.
- Ensure `~/.local/bin` is on your `PATH`:

```sh
export PATH="$HOME/.local/bin:$PATH"
pp --version
```

Starting an agent session or running `pp init-config` creates any missing `settings.yml` and `models.yml` in `~/.pp/agent/`. When both configuration files are absent and no providers are signed in, the new `settings.yml` records `tui.first_setting_pending`, and the next plain TUI launch opens the interactive appearance wizard (`/setup`); you can preview and save choices or press `Esc` to skip, then configure a model via `/login` or `models.yml`.

### CLI Invocation and Modes

`pp` automatically chooses its interaction mode based on flags and attached terminals:

| Invocation | Startup Behavior | After Completion |
| --- | --- | --- |
| `pp` | New lazy session (no model request until input) | Enters TUI if stdin & stdout are TTYs; otherwise line mode |
| `pp "prompt"` | Submits the prompt immediately on startup | Continues interactively (line mode exits on stdin EOF) |
| `pp -p "prompt"` | Runs a single non-interactive task (reads piped stdin too) | Exits with semantic exit code |
| `pp -r` | Opens full-screen Resume picker (requires TTY; incompatible with `-p`) | Resumes selected session interactively |
| `pp -r ID` | Restores the specified session without submitting a model request | Waits for input interactively |
| `pp -p -r ID "text"` | Resumes exact `SESSION_ID` and sends one new prompt | Exits |
| `pp -c [ID]` | Continues latest modified session (or exact `ID`) by sending saved history | Continues interactively |
| `pp -p "text" -c [ID]` | Sends a new prompt in the most recently modified session or the specified session | Exits |
| `pp /COMMAND [args]` | Runs a slash command immediately after startup (options after `/COMMAND` belong to that command) | Keeps TUI interactive, or exits on stdin EOF in line mode |
| `pp -- stats` | Uses `--` so a subcommand name is sent as a prompt | Interactive prompt `"stats"` |

#### Subcommands

When the first positional argument matches one of the subcommands below, `pp` runs it directly (no model configuration required):

- `pp stats [--host IP] [--port PORT] [--no-open]` — Start the local usage and trace web dashboard (default `127.0.0.1:3848`).
- `pp gc [DAYS]` — Clean expired sessions, logs, stats, and idle locks older than `DAYS` (default `90`, valid `1..=36500`), and recompress multi-frame session journals.
- `pp doctor [--json]` — Run offline read-only diagnostics for configuration, authentication, sandbox, runtimes, and workspace integrations; `--json` prints the machine-readable report. Both formats exit with code `1` if the report contains errors.
- `pp init-config` — Create missing `~/.pp/agent/settings.yml` and `models.yml`.
- `pp plugins ...` (alias `pp plugin ...`) — Install, enable, disable, update, list, or manage plugins and marketplaces.

Only `--yolo` may precede or immediately follow a subcommand name (subcommands ignore it); other agent startup flags before a subcommand produce a usage error.

#### Startup Flags & Non-Interactive Automation (`-p`)

- `-C`, `--cd <DIR>` sets the working directory and takes precedence over the saved session directory on resume. Relative `-o` and `--output-schema` paths resolve from the directory where you launched `pp`.
- `--model <[provider/]model[:effort]>`: Fuzzy-select model and optional effort for this run only (leaves the saved model preference unchanged).
- `--effort <none|low|medium|high|xhigh|max>`: Override reasoning effort for this run without saving.
- `--permission-mode <plan|manual|acceptEdits|auto|fullAccess>`: Set the permission preset for this run (`plan` is TUI-only; conflicts with `--sandbox` and `--yolo`).
- `--yolo`: Equivalent to `--permission-mode fullAccess` (conflicts with `--sandbox`).
- `--sandbox <auto|workspace-write|read-only|off>`: Override `tools.sandbox.mode` for this run.
- `--allowed-tools` (alias `--allowed_tools`) replaces the default tool list and pre-approves the listed tools for this run. `-p` defaults to `Read, Grep, Glob`. Separate names with commas or repeat the flag. `*` (alias `all`) includes MCP tools but excludes subagents. Add `Task` explicitly to enable delegation, e.g. `--allowed-tools 'Read,Grep,Glob,Task'`. `Task` also enables `wait`. Use `mcp__*` or `mcp__<server>__*` for MCP tools and `Bash(prefix:*)` or `Bash(exact)` for AST-checked commands. Use `none` alone to disable all tools.
- `--disallowed-tools` (alias `--disallowed_tools`): Comma-separated tools or `Bash(...)` patterns to deny (takes precedence over `--allowed-tools`).
- `--mode <text|json|stream-json>`: Output format under `-p`. `text` prints assistant prose to stdout and errors/status to stderr; `json` prints a single terminal `result` JSON object to stdout; `stream-json` streams real-time JSONL events (`init` through terminal `result`, including `status: "error"` on failure) to stdout while keeping logs and errors on stderr.
- `--ephemeral` (alias `--no-session-persistence`) skips session journals and session locks. With `-r` or `-c`, it reads the saved session without updating it. [Request statistics](#request-statistics) and normal diagnostic logging remain active.
- `--max-turns <N>` limits main-agent request rounds per task. Failed rounds count toward the limit. Transport retries within a round share that round.
- `--timeout <DURATION>`: Wall-clock deadline for `-p` runs (e.g., `30`, `500ms`, `30s`, `2m`).
- `--output-schema <JSON_OR_FILE>` checks the final assistant text against a JSON Schema and allows up to two correction retries. Supply a JSON object inline or in a file up to 1 MiB.
- `-o`, `--output-file <PATH>` atomically writes the final assistant text on success in all three `-p` output modes. With `json` or `stream-json`, the file contains the text from `result.text` and stdout still carries the structured output.
- `--no-hooks` / `--no-plugins`: Disable lifecycle hooks or installed plugins for this run.
- `--system-prompt`, `--system-prompt-template`, `--append-system-prompt`: Override or extend the base system prompt (mutually exclusive with `-r`/`-c`).
- Short flags also have long forms: `-p`/`--print` (alias `--prompt`), `-r`/`--resume`, `-c`/`--continue`, `-v`/`-V`/`--version`.

`--mode json|stream-json`, `--timeout`, `--output-schema`, and `-o` require `-p`. `--max-turns` must be at least `1`. Piped input must be UTF-8 and at most 16 MiB. If you also supply a prompt, `pp` appends the piped text after a blank line.

**Exit codes**: `0` success, `1` runtime/config error, `2` CLI usage error, `3` `--max-turns` exceeded, `124` `--timeout` exceeded, `130` `SIGINT`, `143` `SIGTERM`.

---

## Configuration

`pp` reads `settings.yml` and `models.yml` only from `~/.pp/agent/`. It does not read provider credentials from environment variables. Project `.pp/` directories can supply [system prompts](#system-prompts), [commands](#markdown-prompt-commands), [skills](#skills), [subagent roles](#subagents), [hooks](#lifecycle-hooks), and [LSP configuration](#language-servers-lsp). [Project instructions](#project-instructions-agentsmd) live in `AGENTS.md` files in the directory tree.

The main files in `~/.pp/agent/` are listed below.

- `settings.yml` — Declarative application settings (editable manually or via `/setting`). Optional; defaults apply when omitted. Unknown keys are silently ignored, while YAML syntax, duplicate keys, and known field values are strictly validated.
- `models.yml` — Manual provider and model definitions, plus `provider_transport`.
- `agent.db` — Authoritative SQLite store for default model, favorites, 7 model roles, global default effort, model request counts, subscription credentials, discovered models, and refresh times.
- `history.db` — Authoritative SQLite store for shared TUI input history (latest 200 entries across projects), session pins, and derived session search index.
- `permission.toml` — Codex-style persistent global tool/filesystem/Bash/sandbox approvals.
- `mcp.json`, `lsp.json`, `hooks.yml` — MCP server, LSP server, and user lifecycle hook configurations.

Settings updates acquire `settings.lock` before reading, re-read and compare the file text before committing, and perform atomic replacement to avoid cross-process races.

### Local Databases

- `agent.db` and `history.db` enforce directory mode `0700` and file mode `0600` (including `-wal` and `-shm` sidecars) with WAL enabled.
- Symlinks, non-regular files, world/group-accessible file permissions, or corrupted headers are rejected cleanly with `Agent database unavailable.` or `History database unavailable.` without overwriting or wiping data; a too-open parent directory is tightened to `0700` instead. A newer schema version reports `Agent database schema version is not supported.` / `History database schema version is not supported.`, and a structurally incomplete `history.db` reports `History database is corrupt.`
- To import an existing `models-sub.yml`, run [`./scripts/migrate-subscriptions.sh`](../scripts/migrate-subscriptions.sh) from the repository root. It imports only matching signed-in providers without an existing catalog, uses the file modification time for missing timestamps, and preserves the source. Normal operation never reads or writes this file.
- On first upgrade from legacy versions, `pp` transactionally migrates `default_model`, `favorite_models`, `model_roles`, `think_level` (from `settings.yml`) and `auth.yml` into `agent.db`, then removes those keys and deletes `auth.yml`. Never run old and new `pp` binaries concurrently during migration.
- **Never delete `history.db` to rebuild the session index**: while the session catalog and full-text index can be rebuilt from `~/.pp/agent/sessions/*.zst`, your 200-entry input recall history and session pins live exclusively in `history.db` and would be permanently lost.

### Subscription Authentication

Even without `models.yml`, you can launch `pp` in TUI mode and run `/login` (and `/logout` to remove local credentials and discovered subscription models):

| Source | Auth Flow | Protocol |
| --- | --- | --- |
| `openai-codex` | ChatGPT / Codex device code | `response` |
| `github-copilot` | GitHub device code (`read:user`) | Per-model `response` or `completion` |
| `kimi-code` | Kimi Code device code | `completion` (non-thinking) |
| `glm` | Zhipu Coding Plan API key (masked input) | `completion` (non-thinking) |
| `zai` | Z.AI Coding Plan API key (masked input) | `completion` (non-thinking) |
| `command-code` | Command Code Studio API key (masked input) | Per-model `response` or `completion` |
| `opencode-zen` | OpenCode Zen API key (masked input) | Per-model `response` or `completion` |
| `opencode-go` | OpenCode Go API key (masked input) | `response` |

- For device-code providers, `/login` opens the authorization URL in your browser (press `F2` to reopen, `Esc` to cancel). Credentials are stored in plaintext inside `agent.db` (`0600`); `pp` does not use OS keychains or read external CLI credential files.
- While pp runs, a single background worker refreshes signed-in providers one at a time. Each provider is due when its last successful discovery was more than five hours ago or its current authorization has no cached models. Each successful update appears immediately in the model and role pickers without interrupting active requests. If discovery fails, pp keeps the previous list and waits more than five hours before retrying in the same process. Use `/login` to retry immediately.
- `/model` reloads `models.yml` and the subscription models in `agent.db` every time it opens (`models.yml` takes precedence for identical `provider/model` references).
- You can also reference subscription auth manually in `models.yml` via `auth: <source>` (mutually exclusive with `api_key` and `base_url`):

```yaml
providers:
  my-codex:
    auth: openai-codex
    models:
      main:
        model: your-model-id
```

### Model Catalog (`models.yml`)

```yaml
providers:
  openai: # Global provider ID (must not contain '/')
    # protocol defaults to "response" (Responses API); set "completion" for Chat Completions
    api_key: your-api-key
    base_url: https://api.openai.com/v1
    models:
      primary: # Model ID within this provider (may contain '/')
        model: gpt-5.4 # Wire model name sent to the provider
        context_window: 200000 # Optional positive integer overriding the built-in window
        thinking:
          efforts: [low, medium, high, xhigh]
          defaultLevel: high
        cost: # Optional USD per 1M tokens (overrides built-in price table)
          input: 2.0
          cacheRead: 0.2
          cacheWrite: 2.5
          output: 8.0
  gateway:
    protocol: completion
    api_key: another-key
    base_url: https://example.com/custom/v1
    models:
      fast:
        model: vendor/model-name
```

- For API-key providers, `base_url` defaults to `https://api.openai.com/v1`. `pp` trims trailing `/` and appends `/responses` or `/chat/completions` without auto-inserting `/v1`. HTTP and HTTPS URLs are allowed. Omit userinfo, query strings, and fragments.
- `pp` uses the configured or subscription-discovered `context_window` when available. Otherwise it looks up the last segment of the wire model name in its built-in table (case-insensitive, exact match). For example, `gpt-5.4` defaults to 400,000 tokens. Unknown models have no assumed window.
- Both `providers` and each provider's `models` are ordered maps. The startup default model is the enabled `DEFAULT` role, then the default model saved in `agent.db`, then the first model in the catalog.
- **Security warning**: `models.yml` stores API keys in plaintext. Set `chmod 600 ~/.pp/agent/models.yml` and never commit it or expose it to tools.

### Provider Transport Settings

Add a top-level `provider_transport` section in `~/.pp/agent/models.yml` keyed by provider ID (applies to both manual and subscription models):

```yaml
provider_transport:
  openai:
    websocket: true
  command-code:
    max_request_bytes: 29360128
```

- `websocket` (default `false`): Uses a WebSocket connection at the same origin as HTTP for ordinary agent Responses requests, sending full input on turn 1 and incremental `previous_response_id` continuations while keeping `store: false`. Falls back to HTTP if the handshake is unsupported; Chat Completions, compaction summaries, plan reviews, titles, and keepalives always use HTTP.
- `max_request_bytes`: Optional positive integer JSON byte cap for ordinary agent requests. When exceeded, oldest complete turns' images are omitted in batches down to ~80% of the cap while preserving the last two complete turns and current input. On HTTP `413`, `pp` can retry once if there are older images left to omit and the turn budget allows it. This also works without a configured cap.
- Encoded images share an in-memory cache (up to 32 entries / 64 MiB). Transport events and resets appear in diagnostic logs as `model_transport` and `transport_reset`.

### Application Settings (`settings.yml`)

```yaml
# ~/.pp/agent/settings.yml (omit to use defaults; common options editable in /setting)
debug: false                         # Write prompt-debug & debug logs under ~/.pp/logs/
log_retention_days: 7                # 1..=36500 days
edit: replace                        # replace | hashline

stats:
  style: default                     # default | modern | folio | cyberpunk

tui:
  max_fps: 60                        # 60..=120, applies immediately via /setting
  theme: default                     # 20 built-in themes (see /themes)
  icons: nerd                        # nerd | unicode | ascii
  tool_style: classic                # classic | classic2 | rail | slab | badge | hanging | ledger
  desktop_notifications: background  # background | always | off (restart to apply)
  # editor: "code --wait"            # External editor for Ctrl+G in Plan; defaults to $VISUAL/$EDITOR, then vi or nano

cost:
  currency: USD                      # USD | EUR | JPY | KRW | CNY | BRL
  exchange_rate: 1.0                 # Positive finite multiplier against 1 USD

skill_dirs:
  - ~/.pp/agent/skills
  - ~/.pp/skills
skill_sources: []                    # claude | codex
disabled_skills: []
disabled_hooks: []                   # IDs of user/project hooks disabled via /hooks

auto_compact: true                   # Requires a known context window
auto_compact_threshold_percent: 80   # 1..=99
auto_prune: true
auto_prune_threshold_percent: 60     # 1..=99
request_timeout_seconds: 300         # Connection + idle read timeout (does not cap total generation)
rate_limit_retry_budget_seconds: 1022 # Cumulative backoff budget per model (0 disables retries)

cache_keepalive:
  enabled: true
  interval_seconds: 240              # 1..=3600
  min_tokens: 4096
  max_pings: 6                       # 1..=60

read_max_bytes: 65536
read_max_lines: 2000
bash_timeout_seconds: 60
bash_max_timeout_seconds: 600

eval:
  enabled: true
  # interpreter: ~/.venv/bin/python
  # js_runtime: ~/.bun/bin/bun
  timeout_seconds: 30
  max_timeout_seconds: 600

webSearch:
  enabled: true
  provider: auto                     # auto | public | duckduckgo | startpage | hackernews | searxng
  keyless: true
  timeoutSeconds: 60                 # 1..=300 seconds
  # searxng:                        # endpoint required; optional token, basicUsername+basicPassword, engines, categories, language, safesearch (0-2)
  #   endpoint: http://127.0.0.1:8080

rg:
  contextBefore: 1
  contextAfter: 3

lsp:
  enabled: true
  lazy: true
  diagnosticsOnWrite: true
  diagnosticsOnEdit: false
  diagnosticsDeduplicate: true
  requestTimeout: 10                 # 5..=300 seconds

mcp:
  proxy: auto                        # auto | always | never (fixed mcp_search + mcp_call proxy)
  proxyThreshold: 12                 # Positive integer; auto switches to the proxy above this many MCP tools

task:
  max_concurrency: 4                 # 0..=32 (0 disables task tool)
  max_recursion_depth: 2
  idle_ttl_ms: 420000
  request_budget: 200
  # token_budget: 50000
  # cost_budget_usd: 1.25
  # disabled_agents: ["reviewer"]   # Custom role names to hide from task
  # agent_models:                   # Custom role -> model reference overrides
  #   reviewer: openai/primary

tools:
  ast:
    enabled: true
  find:
    enabled: true
    rerank: false
  checkpoint:
    enabled: true
  artifactSpillThreshold: 51200
  artifactHeadBytes: 20480
  outputMaxColumns: 768
  artifactMaxBytes: 16777216
  sandbox:
    mode: auto                       # auto | workspace-write | read-only | off
    readScope: workspace             # workspace | unrestricted
    network: false
    # writable: ["~/extra-dir"]
    # protect: [".env"]
    # denyRead: ["~/secrets"]
    # allowRead: ["~/.pp/agent/skills"]
  # permission:
  #   write: prompt
```

### Model Roles

Open `/agents` (or `/setting roles`) in the TUI to configure the seven built-in roles stored in `agent.db`:

| Role | Purpose |
| --- | --- |
| `DEFAULT` | Default primary/fallback model for new Execute sessions |
| `PLAN` | Model used when entering or creating Plan sessions |
| `FAST` | Fast subagent role (`role: "fast"`) and background task title generation |
| `SLOW` | Deep-reasoning subagent role (`role: "slow"`) |
| `VISION` | Vision-capable subagent role (`role: "vision"`) |
| `REVIEW` | Independent read-only review role (`role: "review"`, Plan review, and `auto` permission reviews) |
| `EXPLORER` | Fast read-only codebase exploration role (`role: "explorer"`, limited to `read`, `rg`, `glob`, `ast_grep`, `find`, `lsp`, `web_search`, and read-only MCP) |

- Each role holds a primary model + effort and an optional fallback model + effort (which may be the same model with a different effort).
- In `/agents`, press `Tab` or `Enter` to move from the sidebar to the role list. `Space` toggles enabled state, `Enter` picks a model, `f` sets fallback, `t`/`e` adjusts effort, `x` clears a row, `Delete` removes the role assignment, `Backspace` clears the main session's manual model override.
- Changes apply immediately when idle, or at the next safe tool-batch/request boundary while running (within the current `pp` process).
- **Bounded retries & fallback**: Model failures retry from the safe request boundary without repeating completed tools. Backoff doubles from `2s` to `512s`, bounded by `rate_limit_retry_budget_seconds` (default `1022s`). An integer `Retry-After` shortens (never extends) the delay. Non-final models in a role with a fallback are capped at 4 attempts (3 retries) before switching to the fallback (which gets an independent 10-attempt allowance and retry budget). A successful fallback stays active for the rest of the current task and reverts to primary on the next independent task.

### Validation and Model Selection

- `thinking.efforts` is a strict per-model allowlist (`low`, `medium`, `high`, `xhigh`, `max`; `none` is not implicitly added when non-empty). `thinking.defaultLevel` supports all six levels (`default` aliases `none`) and must be inside `efforts` if `efforts` is non-empty.
- For a new Execute session without overrides, the enabled `DEFAULT` role's supported effort takes priority. Otherwise `pp` uses the model's `defaultLevel`, then the global default in `agent.db` if supported, then the lowest allowed level (`none < low < medium < high < xhigh < max`). `--model` without an effort suffix uses this model/global fallback directly. An explicit `--effort` applies after `--model`.
- `--model [provider/]model[:effort]` matches case-insensitively across exact → prefix → substring → subsequence, breaking ties by favorites in `agent.db`, then catalog order.
- A fresh interactive session can open with configuration errors so you can inspect them and use `/login`, `/model`, or `/help`. Invalid configuration stops `pp -p` and can prevent a saved session from loading. Keep `agent.db` intact when troubleshooting.

---

## Interactive Experience

Slash commands, keyboard shortcuts, and the terminal surfaces used in every session.

### Commands and Shortcuts

#### Slash Commands

The table shows where each built-in command works. In `-p` mode, `pp` rejects built-in slash commands with a usage error, expands matching [Markdown commands](#markdown-prompt-commands) and [invocable skills](#skills), and sends unmatched slash text as a plain prompt.

| Command | Purpose | Mode |
| --- | --- | --- |
| `/doctor` | Run offline read-only environment and config diagnostics (also `pp doctor [--json]`) | TUI / Line |
| `/help [command]`, `/tips` | Show full command help (with argument completion), topic usage, or grouped commands & shortcuts (`Ctrl + F` searches in TUI) | TUI / Line |
| `/setting [general\|roles\|themes\|skills\|hooks]` | Open unified Settings TUI (`/config`, `/settings` aliases) | TUI (partial Line) |
| `/setup` | Open full-screen appearance wizard (icons, theme, tool cards) | TUI |
| `/themes [icon] [theme] [tool_style]` | Select or apply icon style, color theme (20 choices), and tool card style (`/theme` alias) | TUI / Line |
| `/agents`, `/tasks` | Open Roles settings tab, or open Agent Hub (`⌥/Alt + A`); line mode prints a notice for `/agents` and a task summary table for `/tasks` | TUI / Line |
| `/model [provider/model]`, `/models` | Open the TUI picker or list models in line mode. Supply a reference to switch models while keeping history. | TUI / Line |
| `/effort [none\|low\|medium\|high\|xhigh\|max]` | View or switch thinking effort (`/think` alias) | TUI / Line |
| `/login`, `/logout` | Manage subscription credentials | TUI |
| `/new`, `/clear` | Start a new session, keeping model and effort | TUI / Line |
| `/init` | Create or update the current project's `AGENTS.md` | TUI / Line |
| `/simplify [focus]` | Review changed code for reuse/quality/efficiency (parallel subagents when available) and apply fixes | TUI / Line |
| `/plan [view\|prompt]` | Toggle Plan mode, inspect current plan (`Ctrl + G` for external editor), or start planning | TUI |
| `/plan-list` | Manage saved plans (preview, continue, execute, rename, delete) | TUI |
| `/compact [focus]` | Summarize older context with optional focus instructions | TUI / Line |
| `/btw <question>` | Ask a side question using current context without modifying history | TUI / Line |
| `/context` (`/ctx`) | Inspect 25×16 context grid and 10-category breakdown (`r` refreshes); line mode prints a token summary | TUI / Line |
| `/copy [code]` | Copy latest assistant response or its fenced code blocks to clipboard | TUI |
| `/dump <all\|result>` | Dump main transcript JSONL, LLM request JSON, and per-subagent JSONL (`all`) or latest conclusion Markdown (`result`) to `/tmp` | TUI / Line |
| `/resume` | Open Resume session picker (`pp -r` from CLI) | TUI |
| `/rename [name]` | Show or set custom display name for current session | TUI / Line |
| `/tree` | Browse and rewind current effective history (does not roll back files) | TUI |
| `/permissions [...]` | Inspect/set permission mode (`plan\|manual\|acceptEdits\|auto\|fullAccess`; line mode rejects `plan`) or manage `permission.toml` (`rules\|allow\|prompt\|deny\|revoke`) | TUI / Line |
| `/sandbox [auto\|workspace-write\|read-only\|off]` | Inspect active sandbox or override mode for this session | TUI / Line |
| `/mcp [list\|enable\|disable\|reconnect\|reload\|help]` | Open the interactive MCP manager in TUI or manage servers without restarting | TUI / Line |
| `/hooks [list\|enable ID\|disable ID]` | Inspect and toggle user/project lifecycle hooks | TUI / Line |
| `/skills [sources\|enable\|disable]` | Manage skill directories, Claude/Codex sources, and per-skill toggles | TUI / Line |
| `/plugins [...]` | Manage plugins & marketplaces (`list\|discover\|installed\|marketplaces\|errors\|install\|uninstall\|enable\|disable\|update\|reload\|marketplace`) | TUI / Line |
| `/stats [--host IP] [--port PORT] [--no-open]` | Start/open local stats dashboard in background | TUI / Line |
| `/quit`, `/exit` | Cleanly stop managed background processes and exit | TUI / Line |

In dev/test builds (`#[cfg(debug_assertions)]`), 18 self-test commands (`/test-task`, `/test-tools`, `/test-read`, `/test-write`, `/test-edit`, `/test-rg`, `/test-glob`, `/test-bash`, `/test-bash-task`, `/test-eval-py`, `/test-eval-js`, `/test-wait`, `/test-todo`, `/test-ask`, `/test-permission`, `/test-fail`, `/test-ui`, `/test-web-search`) are compiled in. Sixteen run against an embedded loopback mock AI server in isolated temp workspaces; `/test-permission` only previews the TUI permission prompt (TUI-only), and `/test-web-search [--provider PROVIDER] [QUERY]` runs a live `web_search` with the current settings, bypassing the model. They are compiled out of release builds.

#### Local Shell Escape (`!command`)

Type `!command` in Execute mode (when idle) to run a local non-interactive bash command under the active sandbox policy without sending output to the model or session journal. Manual runs render as distinct `User shell` cards with a `!` command prompt (separate from model-run `bash` cards). In the TUI, the first `!` activates shell mode (without appearing in the editor); `Esc` or `Backspace` on an empty editor exits shell mode; `Esc` while running cancels the command.

#### Keyboard Shortcuts

| Action | macOS | Linux |
| --- | --- | --- |
| Send / steer running task | `Enter` | `Enter` |
| Complete a single match or cycle through multiple matches | `Tab` | `Tab` |
| Insert the Tab selection into the draft | `Space` / `Enter` | `Space` / `Enter` |
| Queue independent follow-up task | `⌥ + Enter` | `Alt + Enter` |
| Insert newline | `Shift + Enter` / `Ctrl + J` | `Shift + Enter` / `Ctrl + J` |
| Open model menu | `⌥ + P` | `Ctrl + P` |
| Toggle Agent Hub | `⌥ + A` | `Alt + A` |
| Toggle favorite in model menu | `Ctrl + F` | `Ctrl + F` |
| Save highlighted model as default | `Ctrl + S` | `Ctrl + S` |
| Save highlighted effort as global default | `⌥ + S` | `Ctrl + S` |
| Cycle permission modes | `Shift + Tab` | `Shift + Tab` |
| Cycle allowed reasoning levels | `F2` | `F2` |
| Expand / collapse tool outputs (except `read`/`ask`) | `Ctrl + O` | `Ctrl + O` |
| Expand / collapse fixed TODO area | `⌥ + T` | `Ctrl + T` |
| Page expanded TODO list | `⌥ + PgUp/PgDn` | `Ctrl + PgUp/PgDn` |
| View / recall pending steering & queued inputs | `⌥ + Q` | `Ctrl + Q` |
| Line start / end / kill to end / undo edit | `Ctrl + A` / `Ctrl + E` / `Ctrl + K` / `Ctrl + U` | `Ctrl + A` / `Ctrl + E` / `Ctrl + K` / `Ctrl + U` |
| Delete previous word / move by word | `Ctrl + W`, `⌥ + Backspace` / `⌥ + B`, `⌥ + F` | `Ctrl + W`, `Alt + Backspace` / `Alt + B`, `Alt + F` |
| Recall input history at the first or last line | `↑` / `↓` | `↑` / `↓` |
| Edit current draft in external editor | `Ctrl + G` | `Ctrl + G` |
| Resume paused queue after cancel/failure | `⌥ + R` | `Alt + R` |
| Cancel task; double-Esc when idle & empty opens `/tree` | `Esc` | `Esc` |
| View help | `F1` | `F1` |
| Progressive exit (overlay → cancel → clear draft → confirm quit) | `Ctrl + C` (twice when idle) | `Ctrl + C` (twice when idle) |
| Exit when idle and input is empty | `Ctrl + D` | `Ctrl + D` |

- **Terminal extended keys**: `pp` requests both the Kitty keyboard protocol (`CSI > 1u`) and xterm `modifyOtherKeys` mode 2 (`CSI > 4;2m`), and translates tmux's `CSI 27;mod;code~` sequence so `Shift + Enter` works cleanly. Inside tmux, add `set -s extended-keys on` (and `set -as terminal-overrides 'xterm*:Eneks=\E[>1u'` when needed for Ghostty). In iTerm2, keep *Apps can change how keys are reported* enabled.

When a slash command, argument, or `@` path has multiple matches, the first `Tab` highlights the first match. Each subsequent `Tab` moves down one row and wraps to the top after the last match. Press `Space` or `Enter` to insert the selection without running a command or sending a message. For example, type `/l`, press `Tab` twice to select `/logout`, then press `Enter` to fill in the command. A second `Enter` runs it. For an ambiguous command name such as `/l`, you can also accept the initial highlight with `Space` or `Enter` before pressing `Tab`.

#### `@` File References & Image Attachments

- Typing `@` opens an interactive directory/file picker above the input box (`Enter`/`→` enters a directory or inserts a file path, `←` goes up, `Tab` skips `../` when cycling and only `Space` or `Enter` accepts the Tab selection, `Esc` dismisses). Paths with spaces are JSON-quoted (`@"docs/my file.md"`). Text files and directory listings are read on submit; `@@name` sends a literal `@name`.
- Press `Ctrl + V` (or drag/paste an image path, or `@image-path`) to attach PNG/JPEG/WebP/GIF images (up to 20 MiB, 32 MP, auto-scaled if a side exceeds 8000 px; first frame for GIF).
- Images appear as atomic orange tokens (`#1`, `#2`, ...) with thumbnails above the input and hover previews (using Kitty / iTerm2 / Sixel graphics protocols, or Unicode half-blocks as fallback). Input recall (`↑`) restores pasted image snapshots across restarts.

### Terminal Interaction

#### Main Screen, Status Bar & Menus

- Normal conversation streams on the main screen and commits completed items incrementally to native terminal scrollback. Scrolling up enters a temporary alternate view (`PgUp`/`PgDn`, mouse wheel) with a `Jump to bottom` pill showing `Esc` and the count of new rows; `Esc` returns to live output.
- When idle with an empty editor and no higher-priority notice, the input box shows inline placeholder hints beside the cursor (`/` commands · `@` files · `!` shell, collapsing to `F1` help on narrow terminals). Typing slash commands displays inline argument hints and prompt-aligned completion menus.
- Temporary notices and double-keypress hints appear at the right end of the bottom input border and disappear automatically. Long notices are truncated to fit the terminal width.
- The status bar below the input displays: active `provider/model`, thinking effort (`off`, `low`, `med`, `hig`, `xhi`, `max`), permission shield & mode, `Plan` indicator when in Plan mode, working directory, and Git branch/dirty/ahead-behind status (refreshed every 2s).
- Above the input (right-aligned) are real-time telemetry metrics: throughput (`tok/s`, flame icon above `180 tok/s`), short task title, context usage (`81.6%/500K`, or `<tokens>/?` when the context window is unknown), latest input and cumulative session output tokens, cache read/write, session cost, elapsed timer, running/completed subagent counts, and a `→ model · pending next request` hint while a model or effort switch is queued. Pending Steering/FollowUp items show as `Steering: N · Queued: M` (plus `Paused · ⌥ + R resume` when paused).
- **Model Picker (`/model` or `⌥/Ctrl + P`)**: Upward overlay (max 15 rows) with live case-insensitive filtering, favorites (`Ctrl + F`) sorted first followed by usage count from `agent.db`, default toggle (`Ctrl + S`), and in-place effort selection when a model supports multiple levels.
- **Steering & Queueing**: Submitting with `Enter` while busy adds a **Steering** message applied at the next safe tool-batch/turn boundary. `⌥/Alt + Enter` queues an independent **FollowUp** task. View or recall pending items with `⌥/Ctrl + Q`; resume a paused queue after cancellation/failure with `⌥/Alt + R`.

#### Desktop Notifications

Configured via `tui.desktop_notifications` (`background` default, `always`, or `off`; restart to apply). Triggers on task completion/failure, plan ready for review, `ask` waiting for input, and permission prompts.
- **macOS**: Allow notifications for the sending terminal/Script Editor in System Settings → Notifications.
- **Linux**: Requires a desktop notification daemon and `notify-send` (`libnotify-bin` on Ubuntu, `libnotify` on Fedora). In tmux, enable `set -g focus-events on`.

#### Live tool previews

While a model streams built-in tool arguments, the activity line shows the tool name, bytes received for that call and elapsed time. Selected fields stream directly into the tool's regular card across all tool styles and transition in-place when execution starts. The tool still needs a complete call and the usual permission checks. A question becomes interactive only when the answer panel opens.

Main chat, Plan, Review and subagent details show their own live cards. Long previews follow the last 16 screen lines by default. Non-`write` argument streams retain up to 64 KiB per call. For MCP proxy calls, only the server and tool names appear. Dynamic MCP tools have no argument preview. Providers that send only a completed call skip streaming and render when the tool starts.

Token speed includes argument bytes. When bytes continue arriving without visible text, the activity line can show `Receiving model output`. After 15 seconds without new output, it shows `waiting for response`.

#### Tool Output Folding (`Ctrl + O`)

`Ctrl + O` toggles expanded vs collapsed previews globally for existing and future tool cards (except `read`, which never displays file bodies, and `ask`). Folding affects only the display. Tool-specific limits and [artifact previews](#bash-artifacts) still apply to results sent to the model.

| Tool | Collapsed Preview | Expanded (`Ctrl + O`) |
| --- | --- | --- |
| `read` (`AGENTS.md` / `skill://`) | Path/range summary, status, and errors only (grouped `Read (N)`) | Body remains hidden |
| `rg` | Match lines & context (6-line budget per card) | Full returned text (width-clipped) |
| `glob` / `find` / `web_search` | First 8 lines + remaining count | All returned lines (width-clipped) |
| `bash` / `bash_task` | Last `min(10, max(6, H - 20))` screen lines | Full retained output |
| `eval` | Last `min(10, max(6, H - 20))` screen lines, where `H` is terminal height | Full retained output |
| `task` | Dispatch status, count, and first 4 subagents | Full subagent details & URIs |
| `edit` | Up to 16 screen lines (live preview or up to 8 hunks) | Full preview / committed diff |
| `ast_edit` (preview) | First 16 lines + remaining count | Full diff preview (width-clipped) |
| `write` | Trailing 16 screen lines | Full written content |
| `ast_grep` / `checkpoint` / `rewind` | First 4 text lines or 6-line JSON summary | `Args` + full output (or up to 200-line JSON tree) |
| MCP | First 4 text lines or 8-line JSON summary | First 12 text lines or 200-line JSON tree |
| `lsp` | Content preview: first 4 lines; diagnostics card: 10 rows | Full output |

#### Todo List

The `todo` model tool (`init`, `start`, `done`, `rm`, `drop`, `block`, `unblock`, `append`, `view`) renders a fixed tree above the input box (`⌥ + T` on macOS / `Ctrl + T` elsewhere to expand up to 1/3 screen height; `⌥/Ctrl + PgUp/PgDn` to page). Multiple tasks may be active simultaneously. If Execute finishes with `pending` or `in_progress` items (and is not blocked or waiting on `ask`), `pp` automatically injects bounded completion reminders (up to 3 per run).

#### Plan Mode

New sessions default to **EXEC**. In the TUI, use `/plan` to toggle **PLAN** mode or `/plan <prompt>` to start planning. You can also launch `pp --permission-mode plan` in an interactive terminal.
- **Allowed tools**: `read`, `rg`, `glob`, `ast_grep`, preview-only `ast_edit`, `find`, `checkpoint`, `rewind`, `web_search`, `ask`, `write` (only under `~/.pp/plans/<hash_id>/drafts/<kebab-case>.md`), `plan_submit`, read-only `lsp`, `task` and `wait` for read-only subagents, and connected MCP servers (`read_only_tools` follow Read approval; others follow Write approval). `bash`, `edit`, `eval`, and `todo` are blocked.
- **Review UI**: When the model calls `plan_submit`, a split view opens with a left **TOC**, scrollable **Markdown body**, and 5 **Actions**:
  1. **Execute in a new session** — Fresh session containing only the approved plan and execution rules.
  2. **Execute with context** — Keeps current conversation and appends the approved plan.
  3. **Compact context and execute** — Compacts conversation first, then executes the approved plan.
  4. **Review Plan** — Dispatches an independent read-only review using the `REVIEW` role.
  5. **Save draft and leave Plan mode** — Saves draft status and exits to **EXEC**.
  `Tab` moves focus between TOC, body, actions, and the follow-up input; `1`–`5` pick an action directly; `←/→` switches between the **Plan** and **Review** tabs once a review report exists.
- Use `Ctrl + G` to edit the plan in your external editor (`tui.editor`, then `$VISUAL`/`$EDITOR`, then `vi` or `nano`).
- **Execution tracking & archiving**: During execution, `pp` locks the approved task list, syncs checkbox state (`[ ]` → `[x]`) back to the draft file, and automatically moves the plan from `drafts/` to `done/` when all tasks complete cleanly.
- **`/plan-list`**: Full-screen manager for the current project's `drafts/` and `done/` plans (`All / Drafts / Done` tabs via `←/→` or `Tab`, `/` search, `F5` refresh, `Enter` preview/actions, `c` continue draft, `e` open with execute intent (drafts only; `done/` plans are read-only), `n` new plan, `r` rename, `d` delete, `y` copy path via OSC 52).

#### Ask Panel

Models can invoke the structured `ask` tool (TUI-only) to ask single-choice or multi-choice questions with optional descriptions, Markdown previews, recommended options, and an automatic `Other (type your own)` free-text input. Use `↑/↓` to navigate options, `Space` to select/toggle, `Enter` to confirm/advance, `Tab`/`←/→` to switch questions/Review, and `Esc` to cancel the task.

---

## Tools & Security

Approval presets, OS sandboxing, the built-in tool set, and subagent delegation.

### Tools, Permissions and Sandboxing

#### Permission Modes

Startup defaults to **Manual** (`manual`) with the sandbox mode from `tools.sandbox.mode` or `--sandbox`. Explicitly selecting a permission preset with `--permission-mode`, `--yolo`, `Shift + Tab`, or `/permissions <MODE>` sets the sandbox preset shown below, subject to [sandbox overrides](#os-sandboxing-toolssandbox). Switching to a different preset clears session grants.

| Mode (Status Label) | Permissions & Sandbox |
| --- | --- |
| `plan` (amber) | Read-only workspace sandbox + Plan workflow (TUI only); writes allowed only under `~/.pp/plans/`. |
| `manual` (blue) | `workspace-write` when explicitly selected. Ordinary workspace reads are allowed. Writes, edits, commands outside the read-only set and restricted reads require approval unless already authorized. |
| `acceptEdits` (`accept edits`, green) | `workspace-write` (`network = false` by default). Workspace reads/writes and sandboxed commands are auto-allowed; protected dirs (`.git`, `.agents`, `.pp`), external paths, and network access prompt for approval. |
| `auto` (amber) | `workspace-write` (`network = false` by default), plus an independent tool-less `REVIEW` model that evaluates boundary crossings (`.git`/`.agents`, external paths, network, high-impact commands) and returns `pass` or `deny` (`deny`/error requires manual approval and fails closed if unavailable; critical commands and hook `ask` always prompt manually). |
| `fullAccess` (`full access`, red) | Unlocked **only** via `--yolo` or `--permission-mode fullAccess`. Disables `pp` sandboxing, path guards, and tool prompts (OS user permissions still apply; Hook `ask` still prompts). |

- **Persistent rules (`~/.pp/agent/permission.toml`)**: Codex-style TOML storing `[default.filesystem]`, `[default.network]`, `[default.tools]`, `[[rules]]` (exact command match by default; `--prefix` for prefix match), and `[[sandbox]]`. Managed via approval cards (`Allow once`, `Allow for this session`, `Always allow globally`, `Deny`) or `/permissions [rules|allow|prompt|deny|revoke]`. Script interpreters (`python*`, `node*`, `ruby`, `perl`, `bun`, `deno`, `uv`, etc.) and relative/path executables cannot be auto-remembered as persistent Bash rules; commands > 2048 chars truncate in prompts and disallow remembering; commands > 4096 chars force manual approval even in `auto` mode.

#### OS Sandboxing (`tools.sandbox`)

`tools.sandbox` in `settings.yml` supplies the defaults. Use `/sandbox` to inspect the effective mode. `/sandbox <mode>` overrides it for the session until a permission mode change clears the override. A startup `--sandbox` setting survives permission changes. Entering Plan tightens `auto` and `workspace-write` to `read-only`, while an explicit `--sandbox off` stays off. Plan's tool restrictions still apply.
- `mode`: `auto` (enables `workspace-write` on macOS/Linux when supported, otherwise degrades with a notice), `workspace-write` (fail-closed if unavailable), `read-only` (fail-closed), or `off`.
- `readScope` defaults to `workspace`, which restricts reads in `$HOME` outside the workspace and allowed paths. `unrestricted` relaxes that rule. Both scopes still protect credentials and require separate approval for specific paths under `~/.pp/agent/sessions/`.
- `network`: `false` (default) or `true`.
- `writable`, `protect`, `denyRead`, `allowRead`: Custom path lists.

**Platform backends**:
- **macOS Seatbelt (`/usr/bin/sandbox-exec`)**: Under `workspace-write`, grants write access to cwd, `/tmp`/`/private/tmp`, `~/.pp/cache`, standard package caches, and `writable`; under `read-only`, cwd writes are denied and only `writable` sub-paths are re-allowed. Blocks writes to `.git`/worktree gitdir, `.agents`, `.pp`, `.mcp.json`, `.claude/.mcp.json`, and `protect` (`~/.pp/agent/permission.toml` and `permission.lock` stay write-protected unconditionally); denies reads to credentials (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.pp/agent`, Keychains, etc., while allowing `~/.pp/agent/{python-env,skills,commands,hooks,cache}` and `allowRead`). With `network: false`, blocks outbound IP except `localhost:*` and standard Unix sockets. Docker sockets are always blocked, regardless of `network`.
- **Linux Bubblewrap (`bwrap >= 0.5` with `--perms`)**: Read-only `/` mount, dropped capabilities (`--cap-drop ALL`, `--die-with-parent`), `--tmpfs $HOME` under `readScope: workspace`, `/dev/null` overlays on denied files and Docker sockets, and `--unshare-net` when `network: false`. Note that on Linux `protect` and `denyRead` only cover paths already existing on disk.

### Built-in Tools

| Tool | Modes | Key Parameters & Behavior |
| --- | --- | --- |
| `read` | All | Accepts `path`. Supports inline selectors (`src/main.rs:20-60`, `:20+40`, `:-30`, `:5-10,20-30`, `:raw`), static HTTP/HTTPS URLs (HTML extracted to text, session-cached up to 4 items / 8 MiB), images (PNG/JPEG/WebP/GIF sent as visual input), `skill://` and `artifact://` URIs, and—when subagents are enabled—`agent://<id>[/<run_id>]`, `history://[<id>]`, and `proc://<run_id>`. Pagination returns `next_path`. |
| `edit` | Execute | `replace` mode (default): `{path, oldText, newText, replaceAll?}` or `{path, edits: [...]}` with exact LF, normalized Unicode/whitespace, and uniform-indent fallback matching. `hashline` mode (`edit: hashline`): `{input: "[path#TAG]\nPUT N.=M:\n+..."}` with `PUT`/`CUT` verified against `[path#TAG]` snapshots from `read`/`rg`. Atomic temp-file write + rename; rejects symlinks. |
| `write` | Execute / Plan (`~/.pp/plans/`) | `{path, content}`. Creates missing parent dirs and atomically writes UTF-8 files inside workspace or `/tmp` (or approved absolute paths). Rejects symlinks. When subagents are enabled, also accepts `agent://<id>` (follow-up message) and `proc://<run_id>/kill` (cancel a running subagent). |
| `rg` | Execute / Plan / Review / Explorer | In-process regex/literal search (`pattern`, `path`, `case`, `-i`, `-F`, `-w`, `-t`, `-g`/`glob`, `context`/`-C`/`-A`/`-B`, `output_mode`: `content`\|`files_with_matches`\|`count`, `skip`, `head_limit`, `max_output_tokens`, `max_count`, `gitignore`). Defaults: `rg: {contextBefore: 1, contextAfter: 3}`. |
| `glob` | Execute / Plan / Review / Explorer | `{pattern, path?, hidden?, gitignore?, limit?}`. `path` accepts one literal directory. Sorted by mtime, capped at 200 paths / 50 KiB / 5s cooperative scan. |
| `ast_grep` | Execute / Plan / Review / Explorer | Tree-sitter structural search (`pattern`, `language?`, `paths?`, `skip?`, `limit?`) with `$NAME` / `$$$ARGS` captures across 9 languages. See [Code search, structural edits and investigation snapshots](#code-search-structural-edits-and-investigation-snapshots). |
| `ast_edit` | Execute (preview + apply) / Plan (preview only) | Two-phase structural refactoring (`action: "preview"\|"apply"`, up to 16 `ops` rules, batch approval on `apply`, atomic per-file saves). |
| `find` | Execute / Plan / Review / Explorer | Ranked literal workspace code search (`query`, `keywords?`, `paths?`) with optional `FAST`-model reranking (`tools.find.rerank: true`). |
| `checkpoint` & `rewind` | Execute / Plan (Main agent) | Task-scoped in-memory investigation snapshot (`checkpoint({goal})`) and context rewind (`rewind({report})`) that preserves reports, steering messages, and file-change notes. |
| `bash` & `bash_task` | Execute | Foreground `bash({command, timeout_seconds?})` uses `bash_timeout_seconds` (default 60s) unless overridden, up to `bash_max_timeout_seconds` (default 600s). Background `bash({command, mode: "background"})` returns `task_id` (`bg-1`) managed via `bash_task({task_id, action: "status"\|"stop"})` and reaped when the user task ends. Sets per-command `TMPDIR` to `.pp-tmp-*` and `XDG_CACHE_HOME` to `~/.pp/cache`. Optional `sandbox_permissions: {writable, read, network}` requests extra write dirs, out-of-workspace read paths, or outbound network in one approval prompt. |
| `wait` | Execute / Plan | Use `run_ids` for subagents and, in Execute only, `task_ids` for background Bash. `wait({})` waits for all owned work with undelivered results. Plan exposes `wait` only when subagents are enabled. The fixed 120-minute timeout reaps unfinished targets. |
| `eval` | Execute | Persistent stateful kernels across turns for Python 3.9+ (`language: "py"`) and JavaScript (`language: "js"`, Bun preferred, Node.js >= 18 fallback). Supports top-level `await`, trailing expression echo, image capture (`matplotlib`/`PIL`, JS `{type:"image", mimeType, data}`), Python magics (`%load`, `%pip`, `%cd`, `%env`, `!cmd`, `%%bash`), `reset: true`, and an in-process duplex NDJSON bridge (`tool.<name>(...)`, `read`, `write`, `rg`, `glob`, `sh`, `env`) subject to full permission/`AGENTS.md`/hook gates. |
| `web_search` | Execute / Plan / Review / Read-only subagents | HTTP search subject to sandbox network permissions (`query`, `recency?` (`day`, `week`, `month`, `year`), `limit?` 1–30, `provider?`). In `auto` mode: `site:news.ycombinator.com` → Hacker News (Algolia); configured `webSearch.searxng` → SearXNG; fallback `public` → Startpage + DuckDuckGo concurrently. Supports `site:`, `after:`, `before:`, `inurl:`, `intitle:`, `filetype:`, quotes, `-term`, `OR`. |
| `lsp` | Read actions: All; `reload`: Execute | Semantic navigation, diagnostics, and virtual edit previews. Read-only sessions also reject workspace-wide `diagnostics` (`file: "*"`). See [Language Servers (LSP)](#language-servers-lsp). |
| `todo` | Execute (full) / approved-plan execution (restricted to the locked plan tasks) | Manages the task checklist (`init`, `start`, `done`, `rm`, `drop`, `block`, `unblock`, `append`, `view`). |
| `ask` | Execute / Plan (TUI only) | Presents structured interactive choices to the user. |

#### Code search, structural edits and investigation snapshots

`tools.ast`, `tools.find`, and `tools.checkpoint` default to enabled in `settings.yml` (`tools.find.rerank` defaults to `false`). In non-interactive `-p` mode the default allowlist remains `Read, Grep, Glob`; explicitly include both `checkpoint` and `rewind` to enable investigation snapshots.

```yaml
tools:
  ast:
    enabled: true
  find:
    enabled: true
    rerank: false
  checkpoint:
    enabled: true
```

Example model calls in separate turns, using the ID returned by the preview.

```text
checkpoint({"goal":"Locate cleanup handlers"})
find({"query":"Where are cancelled jobs cleaned up?","keywords":["cleanup","cancel"],"paths":["src"]})
ast_grep({"pattern":"legacy_cleanup($JOB)","language":"rust","paths":["src"]})
ast_edit({"action":"preview","language":"rust","paths":["src"],"ops":[{"pattern":"legacy_cleanup($JOB)","replacement":"cleanup($JOB)"}]})
ast_edit({"action":"apply","preview_id":"<returned preview_id>"})
rewind({"report":"Migrated the cleanup calls. Tests are pending."})
```

- `ast_grep` matches syntax nodes. Use `$NAME` for a capture and `$$$ARGS` for a list. Languages are `rust`, `go`, `python`, `javascript`, `typescript`, `tsx`, `java`, `c` and `cpp`. Omit the language for extension detection. Results include paths, 1-based lines and captures. Use `skip` and `limit` for paging.
- `find` ranks literal matches from permitted workspace files. Include identifiers as keywords when the question and the source use different vocabulary. Filename searches still use `glob`. Both search tools accept up to 32 relative file or directory paths, ignore symlinks and bound scans to 2,000 files, 2 MiB per file and a soft 10-second deadline. A truncated or empty search cannot establish absence.
- To rerank candidates, set `tools.find.rerank: true` and enable the FAST role. This allows one extra model request per nonempty search, sending the query and up to 24 candidate paths and excerpts to that provider. The candidate request is capped at 6,000 JSON bytes with an 8-second timeout. Missing FAST, errors or invalid rankings fall back to local order. Inspect `ranking` and `fallback_reason`.
- `ast_edit` previews up to 16 rules against the same original files. Inspect the diff before applying. Only the latest preview in the current task is usable. Plan allows preview only. Apply checks every target and requests one batch approval when needed. Stale targets, overlaps and incomplete scans require another preview. Each file saves atomically. If a later write fails, check `applied`, `failed` and `pending` before retrying. The batch is limited to 50 changed files, 1,000 matches and 16 MiB of combined source and result bytes.
- `checkpoint` and `rewind` run alone in separate tool batches on the main agent. One in-memory snapshot per task survives automatic compaction within its 32 MiB budget. Rewind retains the report, accepted steering messages and known file changes. Files, running work and usage remain unchanged. Recheck external effects such as Bash and MCP calls. The snapshot expires at task end or restart. A successful rewind is preserved on session restore. Conversation trimming does not erase the underlying journal.

#### Bash Artifacts

Foreground and background `bash` commands merge stdout/stderr and return up to `tools.artifactSpillThreshold` bytes (default 50 KiB, splitting head via `artifactHeadBytes` 20 KiB and rolling tail) with columns capped at `tools.outputMaxColumns` (default 768). When output overflows or wraps, `pp` writes the normalized log to `~/.pp/agent/sessions/<session-id>/<n>.bash.log` (capped at `tools.artifactMaxBytes`, default 16 MiB) and attaches a recovery notice with `artifact://<id>`.

- Inspect artifacts with built-in `read` (`artifact://3:raw:100-160`, `artifact://3:-30`) or built-in `rg` (`rg({path: "artifact://3", pattern: "FAILED"})`). Never pass `artifact://` URIs to system shell commands (`cat`, `grep`).
- Running background tasks return a per-call snapshot (`snapshot_version`) on `read`/`rg`. Artifacts are shared across the root session and subagents and cleaned up when the session is deleted or reaped by `pp gc`.
- For `mcp__*`, `mcp_call`, `lsp`, `web_search`, `find`, `ast_grep`, and `ast_edit`, non-image results larger than `min(tools.artifactSpillThreshold, 32 KiB)` also spill to `artifact://`. The model receives a head/tail preview plus the `preview_id` when present.

### Subagents

`pp` supports parallel asynchronous delegation, follow-up steering, parked session resume, structured results, and optional Git worktree isolation. Only the Main agent can dispatch subagents (`task` tool is withheld from children to prevent recursion). Configure built-in roles with `/agents`, set `task.max_concurrency` (`0..=32`, default `4`) in `settings.yml` or `/setting`, and inspect/control live runs in Agent Hub (`/tasks` or `⌥/Alt + A`).

See the [Subagent Guide](subagents.md) for full Hub controls, custom role Markdown files (`.pp/agents/*.md`, `~/.pp/agent/agents/*.md`), and the wait/result protocol.

---

## Extensibility

Layer your own prompts, project instructions, commands, skills, plugins, hooks, and external tool servers onto `pp`.

### System Prompts

`pp` loads a base system prompt and an optional append prompt from startup `cwd/.pp/` or `~/.pp/agent/` (never searching parent directories or other agents' directories):

**Base prompt priority (first match wins, not merged)**:
1. `--system-prompt TEXT_OR_FILE` or `--system-prompt-template PATH`
2. `cwd/.pp/SYSTEM.md`
3. `cwd/.pp/SYSTEM_TEMPLATE.md`
4. `~/.pp/agent/SYSTEM.md`
5. `~/.pp/agent/SYSTEM_TEMPLATE.md`
6. Built-in default prompt

**Append prompt priority (first match wins)**:
1. `--append-system-prompt TEXT_OR_FILE`
2. `cwd/.pp/APPEND_SYSTEM.md`
3. `~/.pp/agent/APPEND_SYSTEM.md`

**Final assembly order**: Base Instructions → Runtime Tool Policy & Limits → Layered `AGENTS.md` & `<skills>` → User Append → Plan/Review Workflow.

`SYSTEM_TEMPLATE.md` (and `--system-prompt-template`) uses Handlebars (strict variable checking, HTML escaping disabled) with these variables:

| Variable | Value |
| --- | --- |
| `cwd` | Current session working directory |
| `date` | Local date (`YYYY-MM-DD`) |
| `model` | Wire model ID sent to the provider |
| `os`, `arch` | Runtime OS and CPU architecture (e.g. `macos`, `aarch64`) |
| `edit_mode` | `replace` or `hashline` |
| `work_mode` | `execute`, `plan`, or `review` |
| `tools` | Array of active tool names for this request |
| `sandbox_active` | Whether an OS sandbox is in effect |
| `sandbox_mode` | Effective sandbox mode: `off`, `workspace-write`, or `read-only` |
| `sandbox_platform` | `macOS Seatbelt`, `Linux Bubblewrap`, or `OS` |
| `sandbox_network` | Whether the sandbox policy allows outbound network |
| `sandbox_network_isolated` | Whether the backend isolates the network namespace (Bubblewrap) |

### Project Instructions (`AGENTS.md`)

- `pp` discovers UTF-8 `AGENTS.md` files from the nearest Git worktree root down to `cwd` before the first request (non-Git projects root at `cwd`).
- Additional directory `AGENTS.md` files are loaded on demand whenever local `read`, `edit`, or `write` touches files in those directories (even if `.gitignore` ignores them).
- **Pre-edit safety gate**: In Execute mode, `edit`, local `write`, and `ast_edit` apply are blocked before writing if any applicable `AGENTS.md` for the target path has not yet been sent in the model request that generated the tool call (or if the file changed on disk). Once loaded into the next turn's prompt, the model re-evaluates with the rules visible.
- Run `/init` in interactive mode to generate or refresh the current project's `AGENTS.md`.

### Markdown Prompt Commands

Place UTF-8 `.md` files in `~/.pp/agent/commands/` or `<cwd>/.pp/commands/` to add custom `/command` shortcuts:

```markdown
---
description: Review source
---
Review $1. Focus: $@[2:].
```

- **Placeholders**: `$1`, `$2`, ... (1-based positional arguments), `$@` / `$ARGUMENTS` (all arguments joined by single space), `$@[start]`, `$@[start:]`, `$@[start:length]`. If no placeholder exists and arguments are passed, arguments are appended after a blank line.
- Arguments split on spaces/tabs with single/double quote grouping.
- Enabled plugins can ship their own `commands/*.md`; plugin command bodies expand `${PP_PLUGIN_ROOT}` / `${CLAUDE_PLUGIN_ROOT}` to the plugin directory.
- Built-in commands take precedence over file commands, followed by invocable skills. `pp` loads file commands at startup and reloads them after plugin changes. Use `pp /command args` interactively or `pp -p '/command args'` for a single task.

### Skills

`pp` discovers `SKILL.md` directories recursively from `skill_dirs` (default `~/.pp/agent/skills` and `~/.pp/skills`) plus `<cwd>/.pp/skills/`, enabled plugins, and optional `skill_sources` (`claude`: `~/.claude/skills`; `codex`: `~/.agents/skills`, `~/.codex/skills`). Setting `skill_dirs` replaces the default list. Relative entries resolve from `~/.pp/agent/`.

```markdown
---
name: rust
description: Rust development and verification guidelines
---
Read relevant implementations before editing and run targeted checks.
```

- **Model usage**: Only enabled skill names, descriptions, and `skill://<name>` URIs are listed in the system prompt. Models load full `SKILL.md` content or sibling files (`skill://rust/references/guide.md`, `skill://rust/.` directory listing) via `read`. Skill reads bypass ordinary `read_max_lines`/`read_max_bytes` limits.
- **Direct invocation**: Unless `user-invocable: false` is set in frontmatter, enabled skills can also be invoked as `/skill-name [args]`; plugin skills are also reachable as `/<plugin>:<name>`. Skill text expands `${PP_SKILL_DIR}` / `${CLAUDE_SKILL_DIR}` (plus the plugin root variables) to the skill directory when read.
- **Management (`/skills` or `/setting skills`)**: Toggle individual skills, enable/disable `claude`/`codex` sources, or rescan (`r`). Line mode supports `/skills enable <name>`, `/skills disable <name>`, and `/skills sources [enable|disable claude|codex]`.

### Plugins

`pp` supports third-party-compatible plugins bundling skills, slash commands, custom subagent roles, lifecycle hooks, and MCP server definitions under `~/.pp/plugins/` (supporting marketplaces, Git URLs, and local directories).

#### CLI & TUI Management

- **CLI**: `pp plugins` (alias `pp plugin`) supports `list`, `install <target> [--yes]` (`--yes` is required when stdin is not a terminal), `uninstall <name>` (alias `remove`), `enable <name>`, `disable <name>`, `update [name]`, `reload`, and `marketplace <add <source>|list [name]|update [name]|auto-update <name> <on|off>|remove <name>>`.
- **Interactive TUI**: `/plugins [discover|installed|marketplaces|errors|...]` opens the Plugins manager to browse marketplaces, inspect security summaries (hooks, MCP servers, components) before installing, toggle plugins live, and view load diagnostics.
- **Startup flag**: Pass `--no-plugins` to skip loading all plugins for a single run.

### Lifecycle Hooks

Configure external command hooks in `~/.pp/agent/hooks.yml`, `<cwd>/.pp/hooks.yml`, or enabled plugins (executed in User → Project → Plugin order):

```yaml
# ~/.pp/agent/hooks.yml or <cwd>/.pp/hooks.yml
PreToolUse:
  - matcher: '^(bash|write|edit)$'
    hooks:
      - type: command
        command: '/absolute/path/check-tool.sh'
        timeout: 30
Stop:
  - hooks:
      - type: command
        command: '/absolute/path/check-completion.sh'
```

- **Supported events**: `SessionStart` (matches `startup|resume|clear`), `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, and `Stop` (max 8 continuations per task). All 6 run for root Execute mode; writable subagents run the 3 tool events. Plan, Review, read-only subagents, `!cmd`, titles, and compaction do not run hooks.
- **Protocol**: Hook receives JSON on stdin (`session_id`, `transcript_path`, `cwd`, `permission_mode`, `hook_event_name`, plus event fields). Exit `0` parses optional JSON decision on stdout (`continue`, `stopReason`, `decision`, `reason`, `hookSpecificOutput.{permissionDecision, updatedInput, additionalContext, updatedToolOutput}`); exit `2` blocks/rejects with stderr feedback on `SessionStart`, `UserPromptSubmit`, `PreToolUse`, and `Stop` (on `PostToolUse` / `PostToolUseFailure` it cannot undo side effects, so stderr is only prepended as model feedback); other failures follow `onFailure` (`block` or `continue`).
- **Management**: Toggle user/project hooks via `/hooks` (or `/setting hooks`) or `/hooks enable|disable <ID>`; pass `--no-hooks` to disable hooks for one run.

### MCP Tools

Configure user-level MCP servers in `~/.pp/agent/mcp.json` (plus auto-discovery from `~/.claude.json`, `~/.claude/mcp.json`, `~/.claude/.mcp.json`, and `~/.codex/config.toml` for stdio servers):

```json
{
  "mcpServers": {
    "codebase-memory-mcp": {
      "command": "/absolute/path/to/codebase-memory-mcp"
    },
    "context7": {
      "type": "http",
      "url": "https://mcp.context7.com/mcp",
      "headers": { "Context7-API-Key": "YOUR_API_KEY" },
      "env_headers": { "Context7-API-Key": "CONTEXT7_API_KEY" },
      "timeout": 30000
    },
    "exa": {
      "type": "http",
      "url": "https://mcp.exa.ai/mcp?tools=web_search_exa,web_fetch_exa",
      "read_only_tools": ["web_search_exa", "web_fetch_exa"],
      "timeout": 30000
    }
  },
  "enabledServers": [],
  "disabledServers": []
}
```

- **Transports**: `stdio` (default), `http` (Streamable HTTP), and `sse` (legacy HTTP+SSE). `env_headers` resolves environment variables at startup/`/mcp reload` without writing secrets back to JSON.
- **Permissions**: Tools listed in `read_only_tools` use Read-level approval and are exposed to Review / read-only subagents; all other MCP tools use Write-level approval and are restricted to Execute / Plan.
- **Tool proxy**: When more than `mcp.proxyThreshold` (default `12`) MCP tools are available—or `mcp.proxy: always`—`pp` hides every `mcp__*` schema and exposes only the fixed `mcp_search` + `mcp_call` pair (`mcp.proxy: never` always exposes full schemas). `mcp_call` resolves the canonical `mcp__*` name and passes the same allowlist, mode, read-only, and approval gates.
- **Browsing in the TUI** — Open `/mcp` or `/mcp list`. Use `↑/↓` or `j/k` to select a server, press `Enter`, then choose `View tools`. Press `Enter` on a tool to inspect its full name, behavior hints, description and parameters. Use `PgUp/PgDn` to scroll and `Esc` to go back one level. Behavior hints come from the server and do not change approval rules.
- **Shortcuts** — Filter servers with `/` or `Ctrl+F`, reconnect with `c`, and reload with `r`. `Space` enables or disables a non-plugin server globally. Manage plugin servers via `/plugins`. Use `/mcp help` to see all commands. In line mode, `/mcp` still shows help.
- **Limits & management**: Up to 32 servers, 256 tools, 1 MiB message size. Manage live with `/mcp [list|enable <name>|disable <name>|reconnect <name>|reload]`. Connections persist across `/new`, `/resume`, `/tree`, and Plan transitions within the `pp` process.

### Language Servers (LSP)

Configure LSP servers in `~/.pp/agent/lsp.json` and `<cwd>/.pp/lsp.json` (shallow-merged over built-in defaults) and behavior in `settings.yml` under `lsp:`:

```json
{
  "servers": {
    "rust-analyzer": {
      "command": "rust-analyzer",
      "args": [],
      "fileTypes": [".rs"],
      "rootMarkers": ["Cargo.toml"]
    }
  }
}
```

- **Server discovery** — `pp` ships 53 server definitions. Install the language server executables separately. Discovery checks for a matching project marker and a resolvable executable. `lsp.json` can add, override, or disable servers. Project settings take precedence over user settings, which override the built-in defaults. Server fields include `disabled`, `isLinter`, `initOptions`, `settings`, `capabilities`, `warmupTimeoutMs`, and `workspaceReadyTimings`. The top level accepts `idleTimeoutMs`. Unknown fields in a server entry are ignored.
- **Actions**: `symbols` (file outline or workspace search with `file: "*"`), `definition`, `type_definition`, `implementation`, `references`, `hover`, `diagnostics` (file or bounded glob up to 20 files), `rename`, `rename_file`, `code_actions`, `format`, `status`, `capabilities`, `reload`.
- **Virtual previews**: `rename`, `rename_file`, `code_actions`, and `format` return diffs/edits as suggestions without writing files; the AI reads files and applies edits using `edit`/`write`/`bash`.
- **Diagnostics on save** — `diagnosticsOnWrite` defaults to `true` for `write`. `diagnosticsOnEdit` defaults to `false` and covers `edit` and applied `ast_edit` changes. When enabled, `pp` waits up to 500 ms for inline diagnostics and injects late reports (`LSP diagnostics (late)`) before the next normal request.

---

## Sessions & Context

How `pp` tracks context usage, compacts history, branches conversations, and resumes saved sessions.

### Context Usage and Compaction

- **Token estimation**: Empty sessions start at 0. Active sessions estimate context size as `ceil(utf8_json_bytes / 3) + 4096 * images` across system instructions, schemas, messages, and native reasoning items.
- **Automatic pruning and compaction** — With a known context window, `pp` checks usage before each normal request. It adjusts the estimate using the last reported input token count when that count is reliable. At the `auto_prune` threshold (default 60%), `pp` trims older bulky tool outputs. At the `auto_compact` threshold (default 80%), it summarizes older history and keeps recent exchanges intact. Compaction takes priority when both thresholds are met. The retained suffix has a budget of `min(16384, context_window / 5)` and includes at least the last full exchange.
- **Manual compaction**: Run `/compact [focus]` in TUI or line mode to compact older turns with optional focus instructions.
- **Side questions & dumps**: `/btw <question>` asks a read-only question using the current context without modifying session history or the journal (the request is still logged and counted in `stats.db`); `/dump all` writes the main transcript JSONL, the LLM request JSON, and one JSONL per subagent to `/tmp`, while `/dump result` writes the latest conclusion Markdown.

### Session Tree and Esc

- Press `Esc` once while a task is running to cancel it gracefully (reaping managed subprocesses and preserving completed tool results and your input draft).
- When idle with an empty input box, double-tap `Esc` within 500ms (or run `/tree`) to browse the current effective conversation tree (`↑/↓` steps nodes, `←/→` jumps user turns, `f` filters, `Enter` rewinds, `Esc` closes).
- Rewinding branches the logical session leaf without rolling back files on disk and pre-fills the rewound user prompt if the editor was empty.

### Session Persistence and Resume

- Sessions auto-save as Zstandard streams at `~/.pp/agent/sessions/<ID>.zst` (`0600`), written per record while live and optionally recompressed into single frames by `pp gc`. Active sessions hold an exclusive non-blocking lock at `~/.pp/run/sessions/<ID>.lock`.
- **Resume (`/resume` or `pp -r`)**: Incremental sync into `history.db` enables instant literal substring search across titles, previews, IDs, paths, and all user prompts (including earlier branches). Press `Ctrl + P` to pin/unpin sessions, `Tab`/`←/→` to toggle current directory vs all projects, `Delete` to delete inactive sessions.
- **CLI restore** — `-r ID` and `-c [ID]` restore the saved working directory unless you pass `-C`. A saved Plan session requires the TUI. A restore failure stops startup even in interactive mode.
- **Compaction retention**: The first compaction appends a checkpoint; every subsequent compaction rewrites the journal to retain only conversations since the previous compaction plus the latest summary.
- **Cross-model/protocol switching**: Switching models preserves compatible history; cross-provider Responses switches convert readable text and tool calls cleanly while stripping non-portable encrypted reasoning items.

---

## Operations

Wire protocols, request metrics, diagnostic logs, and data cleanup.

### HTTP Protocols

`pp` streams both OpenAI-compatible protocols via `async-openai`:
- **`response` (default)**: `POST /responses` with `instructions`, `input`, `tools`, `stream: true`, `store: false`, `include: ["reasoning.encrypted_content"]`.
- **`completion`**: `POST /chat/completions` with `messages`, `tools`, `stream: true`, `stream_options.include_usage: true`.

Both protocols validate the tool call batch before executing tools or committing assistant history. `request_timeout_seconds` defaults to 300 seconds for connection and idle reads. `rate_limit_retry_budget_seconds` defaults to 1,022 seconds of cumulative backoff for retryable failures. If the provider reports a context overflow, `pp` attempts emergency pruning and then compaction as needed, skipping exponential backoff for that error.

#### Responses Troubleshooting

Models that always require reasoning reject `reasoning.effort: "none"`. Exclude `none` in `thinking.efforts` and set `thinking.defaultLevel` in `models.yml`, or run `/effort low` in the active session.

For streaming errors, pp shows sanitized diagnostics for the codes and reasons below. Unrecognized values produce a generic message. Neither case exposes raw payloads or secrets.

- `response.failed` and `error` codes include `invalid_request`, `invalid_request_error`, `server_error`, `rate_limit_exceeded`, `invalid_prompt`, and `context_length_exceeded`.
- `response.incomplete` reasons include `max_output_tokens` and `content_filter`.

### Request Statistics

Run `pp stats` to start the server and open `http://127.0.0.1:3848` in your browser. In an interactive session, use `/stats` to start the same server in the background.

```sh
pp stats
pp stats --host 192.168.1.20 --port 4000 --no-open
```

**The server has no authentication.** Use the second command to bind to a LAN address only on a trusted network.

- **Recorded data** — `pp` records token usage, cache hits, TTFT, throughput, cost, tool calls, and hook activity in `~/.pp/stats/stats.db` (`0600`). A new session's first request snapshot can include prompts, tool definitions, and skill metadata. Treat the database and dashboard as sensitive. Assistant responses and raw tool arguments are excluded from the activity records.
- **Dashboard pages.** The dashboard includes Overview, Models, Providers, Costs, Requests, Errors, Traces, Tools, Hooks, and Projects. Frustration is a placeholder.
- **Display style.** Choose `default`, `modern`, `folio`, or `cyberpunk` independently of the light or dark theme. The dashboard saves your choice as `stats.style` in `settings.yml`.

### Diagnostic Logs

- All modes except `pp gc`, `pp init-config`, and `pp doctor` append JSON Lines to `~/.pp/logs/pp.yyyy-mm-dd.number.log` (10 MiB volume rotation, `0600`, flock-synchronized across processes).
- Automatically pruned after `log_retention_days` (default 7 days) on startup, day rollover, or setting update.
- Credentials and bearer tokens are redacted; failed AI responses capture bounded sanitized chunks (up to 64 KiB) for protocol troubleshooting.
- **Debug logs (`debug: true` in `settings.yml`)**: For sessions with persistence enabled, also writes full initial assembled prompts to `~/.pp/logs/prompt-debug.<SESSION_ID>` and per-request harness state snapshots to `~/.pp/logs/debug.yyyy-mm-dd.xxxx`. Treat `prompt-debug.*` as sensitive data.

### Data Cleanup

```sh
pp gc           # Remove data older than 90 days (default)
pp gc 7         # Remove data older than 7 days (1..=36500)
```

`pp gc` removes expired sessions (skipping locked active sessions) along with their subagent logs, `artifact://` files, `history.db` index entries (preserving your 200-entry input recall history!), expired `stats.db` rows (followed by `VACUUM`), old logs (`pp.*`, `debug.*`, `prompt-debug.*`), and idle session locks. Retained multi-frame `.zst` session and subagent journals are recompressed into single-frame Zstd streams while preserving their original mtime. Residual data for session IDs whose journal no longer exists (linked stats snapshots, index rows, artifacts, locks) is swept as orphans; when stdout or stderr is redirected, `pp gc` prints totals by category. `Orphans:` and `Recompressed:` appear only for nonzero counts.

---

## Engineering

Workspace layout, verification commands, and related projects.

### Development and Verification

The workspace splits `pp` into a root assembly/integration crate plus 18 focused library crates (`pp-core`, `pp-config`, `pp-stats`, `pp-llm`, `pp-workspace`, `pp-sandbox`, `pp-mcp`, `pp-lsp`, `pp-bash`, `pp-eval`, `pp-permission`, `pp-tools`, `pp-runtime`, `pp-mock-ai`, `pp-cli`, `pp-tui-render`, `pp-tui-panels`, `pp-tui`) and dev-only `pp-test-support`. Always pass `--locked` and `--workspace` for workspace-wide builds and checks.

```sh
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Tests use `cargo-nextest` (`cargo install cargo-nextest --locked`) organized into 4 layers and convenient profiles. Always keep `TMPDIR` outside any Git worktree so test temp workspaces do not inherit the repo's `AGENTS.md` or `Cargo.toml`:

```sh
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile quick        # L1 unit + core L3/L4 smoke
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile unit         # L1 pure in-memory unit tests
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile integration  # L2 crate integration tests
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile e2e-cli      # L3 headless CLI binary E2E
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile e2e-pty      # L4 real PTY / TUI E2E
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace                        # Full L1-L4 suite
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile no_pty        # Everything except PTY cases
```

`--profile no_pty` excludes `cli_agent::tui::` cases and `lsp::lsp_roundtrip_plan_readonly_denies_mutations_and_server_apply_edit` for environments that cannot allocate a pseudo-terminal. On Linux, replace `$(getconf DARWIN_USER_TEMP_DIR)` with `/tmp`.

### References

- [Pi](https://github.com/badlogic/pi-mono) · [Pi Agent Loop](https://github.com/badlogic/pi-mono/blob/main/packages/agent/README.md) · [async-openai](https://github.com/64bit/async-openai)
- `pp` only implements the OpenAI-compatible Responses and Chat Completions protocols described above; proprietary provider extensions and upstream session files are not supported.
