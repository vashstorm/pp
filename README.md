<h1 align="center"><img src="docs/assets/logo.svg" alt="pp" width="40" height="40" align="middle" /> pp</h1>

<p align="center"><strong>English</strong> | <a href="README.zh-CN.md">Simplified Chinese</a></p>

<p align="center"><strong>paper plane · Your coding agent in the terminal</strong></p>
<p align="center">Rust · macOS / Linux · OpenAI-compatible Responses / Chat Completions</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#everyday-use">Everyday use</a> ·
  <a href="#extensions">Extensions</a> ·
  <a href="docs/guide.md">Full guide (Chinese)</a>
</p>

---

pp is a Pi-style terminal coding agent written in Rust. It lets models read projects, edit files, search code, and run commands across multiple turns, directly in your terminal.

## Install

Choose the package for your operating system and CPU architecture.

| Platform | Install the downloaded package |
| --- | --- |
| macOS | Open the `.dmg` and run `Install pp.command`. It installs `pp` to `~/.local/bin` as your current user, without `sudo`. |
| Fedora | Run `sudo dnf install ./PACKAGE.rpm` with the downloaded file name. |
| Ubuntu | Run `sudo apt install ./PACKAGE.deb` with the downloaded file name. |

To install from a source checkout, run one of these commands in the repository root. On macOS and Linux, both commands build with the native Rust toolchain and install the binary directly to `~/.local/bin/pp` without `sudo`.

```sh
make install            # Release build, also available as make install-release
make install-dev        # Development build
```

Source installation needs GNU Make, a stable Rust toolchain, `bash`, and a C toolchain. `make install-dev` also needs `jq` and reuses an up-to-date build from `cargo b` with the same Cargo configuration. On macOS, install the Xcode Command Line Tools. On Linux, install `bubblewrap` to use the command sandbox when the system allows unprivileged user namespaces. To build distribution packages with `make release` or `make dev`, install `rpm-build` on Fedora or `dpkg-dev` on Ubuntu.

Run `pp --version` to verify the installation. Both builds use the `pp` command and share `~/.pp/agent/`. If `command -v pp` points to an older copy, adjust your `PATH` so the installed copy takes precedence. At first launch, `pp` creates any missing `settings.yml` and `models.yml` in that directory. A fresh installation opens the appearance wizard on the first regular TUI launch. Save your choices or press Esc to skip, then use `/login` to configure a model.

If your shell cannot find the locally installed `pp`, add `export PATH="$HOME/.local/bin:$PATH"` to your shell startup file and open a new terminal.

TUI rendering defaults to a maximum of 60 FPS. Set `tui.max_fps` in `~/.pp/agent/settings.yml` to an integer from 1 to 120 and restart to change it. Input and cancellation are processed independently of rendering; streamed text is batched for display.

## Features

| Feature | Description |
| --- | --- |
| **Terminal interaction** | Streaming text, reasoning, and tool output in a TUI, one-shot tasks, or piped input |
| **Planning and execution** | Plan research, review, and explicit approval, with an ask panel for key decisions; `/plan-list` manages saved plans across drafts and done under `~/.pp/plans/<hash_id>/` |
| **Todo tracking** | Fixed progress above the input box, expandable task lists during execution, approved-plan checkbox synchronization, and bounded completion reminders |
| **Task control** | Add instructions while a task runs, queue follow-up tasks, and press Esc to cancel |
| **Sessions** | Automatic saving and restoration, session tree navigation, input recall across projects, and full-prompt `/resume` search |
| **Extensions on demand** | Layered project `AGENTS.md`, skills, Markdown prompt commands, and stdio and remote HTTP/SSE MCP tools |
| **Usage visibility** | Context estimates and compaction, plus local request, token, cost, and latency statistics |

Bash merges stdout/stderr and returns a bounded head/tail preview (50 KiB by default). Oversized or column-truncated output is saved as `artifact://<id>`; use `read` with line selectors or `rg` with that URI to inspect it. Background logs can be read while running, using a snapshot per call. The `wait` tool blocks until every selected background Bash task and subagent run has settled, updating one TUI card with live status, elapsed time, and settled-task progress. It accepts optional `task_ids` / `run_ids`; targets are frozen when the call starts. The fixed limit is 120 minutes: unfinished selected jobs and their descendants are stopped and reaped before timeout results return. Steering stays queued until the batch finishes; Esc cancels the parent task and its owned work. Legacy integer `timeout_ms` arguments are accepted but ignored, including `0`. Artifacts are shared by the root session and its subagents, survive resume, and are removed when the root session is deleted manually or by `pp gc`. Saved logs default to a 16 MiB cap and explicitly report omitted bytes or capture failures. See [Bash artifacts](docs/guide.md#bash-输出与-artifact-资源) for configuration and completeness limits.

Foreground Bash normally uses `bash_timeout_seconds` (default: 60 seconds). Optional `timeout_seconds` must be a positive integer no greater than `bash_max_timeout_seconds` (default: 600 seconds); 0 cannot disable the timeout. Keep simple commands short (10–30 seconds), allow 120–300 seconds for builds/tests/installs when needed, and use longer limits only for known long work. To allow work beyond 600 seconds, raise `bash_max_timeout_seconds` in `~/.pp/agent/settings.yml`; the default timeout must not exceed this cap. Diagnose timeouts before extending the limit or rerunning commands with side effects. Background mode ignores valid timeout values and keeps its existing lifecycle for persistent services only.

Model-facing Bash results also include a recovery notice with a concrete `read` example when an artifact is available, or explain when capture failed. Notices distinguish complete logs, growing snapshots, and incomplete head/tail samples.

`eval` provides persistent, stateful kernels for Python 3.9+ (`language: "py"`) and JavaScript (`language: "js"`, preferring Bun and falling back to Node.js >= 18) across turns in Execute mode (each language is exposed in the tool schema only when a working runtime is detected, and hidden automatically when `eval.enabled` is false). Both support top-level `await`, trailing expression echo, image capture (`matplotlib`/`PIL` in Python, `{type: "image", mimeType, data}` in JS), Python magics (`%load`, `%pip`, `%cd`, `%env`, `!cmd`, `%%bash`), and an in-process duplex NDJSON bridge (`tool.<name>(...)`, `read`, `write`, `rg`, `glob`, `sh`, `env`) that enforces the same permission, `AGENTS.md`, and hook gates as top-level calls. Configure `eval` (`enabled`, `interpreter`, `js_runtime`, `timeout_seconds`, `max_timeout_seconds`) in `~/.pp/agent/settings.yml`.

## Quick start

`rg` and `glob` run in process without external search programs. TUI icons default to Nerd Font, with built-in `unicode` and `ascii` modes for terminals without Nerd Fonts. On macOS, enable Alt/Meta in your terminal to use Option shortcuts.

### Configure a model

Start the terminal UI even without model configuration, then use `/login` to choose ChatGPT, GitHub Copilot, Kimi Code, GLM, Z.AI, Command Code, OpenCode Zen, or OpenCode Go:

```sh
pp
```

`/login` opens the authorization page in your browser. ChatGPT, Copilot, and Kimi use device authorization; GLM, Z.AI, Command Code, OpenCode Zen, and OpenCode Go use masked API key input. Credentials are stored in plain text in `~/.pp/agent/agent.db`, with directory mode `0700` and database file mode `0600`; no system keychain or encryption is provided. Discovered subscription models remain in `~/.pp/agent/models-sub.yml`, which keeps its existing format. Discovery failures keep the authorization and offer a retry without adding a guessed default model. Quit every running pp process before upgrading: on first start pp imports the old preference fields in `settings.yml` and `auth.yml` into `agent.db` exactly once, then removes the authorization and those fields from YAML.

Use `/model` (alias `/models`) to select a model. An idle session switches immediately; a running session switches after its current response and complete tool batch have been committed. It reloads both model files; `models.yml` takes priority for identical `provider/model` references. `/logout` removes a provider's credentials from `agent.db` and its subscription models. These authorization commands require the TUI; the old `pp auth` command and `auth.json` are no longer used. Kimi and GLM currently use non-thinking mode. See [subscription authentication](docs/guide.md#订阅认证) for details.

For a regular API key, use the configuration below.

Create `~/.pp/agent/models.yml` and replace the API key and actual model ID:

```yaml
providers:
  openai:
    api_key: your-api-key
    base_url: https://api.openai.com/v1
    protocol: response
    models:
      main:
        model: your-model-id
```

- `protocol`: `response` uses the Responses API (default); `completion` uses the Chat Completions API.
- `base_url`: the provider's API root. pp appends the endpoint for the selected protocol and does not add `/v1` automatically.
- Multiple providers and models are supported. Without a configured default, pp uses the first model in the file.
- Optional `provider_transport.<provider_id>` in `models.yml` enables Responses WebSocket continuations with `websocket: true` and limits ordinary agent requests with `max_request_bytes`. Both options are off by default and apply to subscription models too. See [transport settings](docs/guide.md#供应商传输设置).

<details>
<summary><strong>Optional: application settings, multiple models, and reasoning levels</strong></summary>

Create `~/.pp/agent/settings.yml`, or omit it to use the defaults (you can also edit application settings visually in the `/setting` or `/config` TUI). The default model, reasoning effort, favorites, and the seven model roles are managed in the TUI (`/model`, `/effort`, the menus' save shortcuts, Ctrl + F, `/agents` or `/setting roles`) and stored in `~/.pp/agent/agent.db`; they are not configured in YAML. The remaining settings stay declarative YAML.

```yaml
edit: replace
auto_compact: true
auto_compact_threshold_percent: 80
tui:
  theme: default      # default | tokyonight | catppuccin | dracula | nord | gruvbox | solarized-light | onedark | solarized-dark | monokai | rose-pine | rose-pine-dawn | kanagawa | everforest | gruvbox-light | catppuccin-latte | github-dark | github-light | ayu-dark | night-owl
  icons: nerd         # nerd | unicode | ascii
  tool_style: classic # classic | rail | slab | badge | hanging | ledger
  desktop_notifications: background # background | always | off
  # editor: nvim                    # optional external editor command (e.g. "code --wait"); empty uses $VISUAL/$EDITOR/vi
```

The TUI sends local desktop notifications for task completion or failure, plans ready for review, questions, and permission requests. By default, pp sends them only when the terminal reports that it has lost focus. Use `always` to include foreground sessions and terminals that do not report focus, or `off` to disable notifications. Changes take effect on restart.

On macOS, allow notifications from the sending app in System Settings under Notifications. This may be listed as Script Editor. On Linux, notifications require a desktop session with a notification service and `notify-send` (`libnotify-bin` on Ubuntu, `libnotify` on Fedora). If you use tmux, enable `set -g focus-events on` and reattach the client.

Model requests have no total time limit. `request_timeout_seconds` defaults to 300 seconds and limits connection setup and idle reads; incoming text, reasoning, and SSE heartbeats reset the idle timer. Explicitly configured values still apply.

In `/setting general`, select **Context & Model** to configure prompt cache keepalive during `wait`. You can toggle it and set the refresh interval, minimum prefix token count, and maximum pings. Changes are saved under `cache_keepalive` in `settings.yml` and take effect after restarting pp.

Automatic compaction is enabled only when the model has an explicit `context_window`. Reasoning levels must match the provider's capabilities. Use `thinking.efforts` and `thinking.defaultLevel` in the model configuration to restrict available levels and set a default.

See the [configuration guide (Chinese)](docs/guide.md#配置) for full examples and validation rules. Model and application settings are loaded only from `~/.pp/agent/`; project files with the same names and provider environment variables are not read. [System prompt overrides](docs/guide.md#系统提示词) can also be loaded from the startup directory's `.pp/`.

</details>

### 3. Run

```sh
chmod 600 ~/.pp/agent/models.yml
pp
```

pp enters the TUI when both stdin and stdout are terminals; otherwise, it uses line mode. Add the binary to your PATH to use `pp` as shown below.

```sh
# Start a conversation and keep it open for follow-up questions
pp "Explain how this project is organized."
# Run one task and exit
pp -p 'Read the current project and explain its structure without changing files.'
# Pipe stdin (standalone or appended after an explicit -p prompt)
git diff | pp -p 'Review this diff for bugs.'
# Resume a session by ID or continue the latest session non-interactively
pp -p -r <SESSION_ID> 'Summarize what changed.'
pp -p -c 'Check the failing edge case too.'
# One-off ephemeral run in a target workspace with turn/time guardrails, scoped Bash, JSON Schema validation, and file output
pp -C /path/to/repo -p --ephemeral --max-turns 5 --timeout 2m --effort high --no-hooks \
  --allowed-tools 'Read,Grep,Bash(git status:*),Bash(cargo nextest run:*)' --disallowed-tools 'Bash(cargo publish:*)' \
  --output-schema '{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]}' \
  -o summary.json --mode stream-json 'Run cargo nextest run --locked --workspace and report status.'
printf 'Explain how to build the current project\n' | pp
# Model shorthand: fuzzy provider/model[:effort] for this run only (favorites win ties, the default effort applies when omitted), then run a startup slash command
pp --model deepseek/deepseek-flash:high /commit
# Options after a startup slash command belong to that command, not to pp
pp /stats --host 127.0.0.1 --port 0 --no-open
```

The first positional argument selects a subcommand when it matches `stats`, `gc`, `init-config`, `plugins`, or the `plugin` alias. Subcommands accept and ignore `--yolo` before or immediately after their name. Other agent startup options before a subcommand cause a usage error. To send a subcommand name as a prompt, use `pp -- stats` in an interactive session or `pp -p stats` for a single run.

Non-interactive `-p` runs default to read-only tools (`Read, Grep, Glob`) with subagents disabled, and accept piped stdin (combined after any explicit prompt). Pass `--allowed-tools` (alias `--allowed_tools`, supporting comma-separated tool names, `mcp__*`, `*`, `Task` for subagents, and AST-checked `Bash(prefix:*)` / `Bash(exact)` rules) to expand and pre-approve capabilities for that run, and `--disallowed-tools` (alias `--disallowed_tools`) to subtract tools or `Bash(...)` patterns. `--mode stream-json` writes real-time JSONL events (`init` through terminal `result`, including `status: "error"` on failure) to `stdout` while keeping logs and errors on `stderr`; `--mode json` emits only the terminal `result` JSON object to `stdout`.

Automation flags for `-p` runs: `-C`/`--cd <DIR>` sets the working directory before agent initialization (while `-o`/`--output-file` and `--output-schema` file paths resolve relative to the caller's directory), `--ephemeral` (`--no-session-persistence`) disables session disk writes and locks (even when reading `-r`/`-c`), `--max-turns <N>` caps model requests, `--timeout <DURATION>` enforces a wall-clock deadline, `--output-schema` validates final assistant JSON (retrying up to 2 times), `-o`/`--output-file` atomically writes the final assistant text on success, `--effort` overrides reasoning effort without saving, and `--no-hooks` skips lifecycle hooks. Exit codes: `0` success, `1` runtime error, `2` CLI usage error, `3` `--max-turns` exceeded, `124` `--timeout`, `130` `SIGINT`, `143` `SIGTERM`.

> **Permissions and data** — Startup defaults to **Manual** (`manual`, reads workspace; writes require approval) with network disabled by default (`network = false`). Presets are no longer persisted in `settings.yml`; use `--permission-mode <plan|manual|acceptEdits|auto|fullAccess>` or `pp --yolo` to override for a run. `plan` enters Plan mode (reads workspace; writes only under `~/.pp/plans/`, TUI only). `acceptEdits` allows workspace reads and edits inside the sandbox; `auto` uses the same workspace access and consults your `REVIEW` role model automatically before protected/outside/network/unsafe operations, falling back to the approval dialog on `deny` or error. `fullAccess` (unlocked only when started with `--yolo` or `--permission-mode fullAccess`) disables `pp` sandboxing and interception so OS permissions apply. Command approvals default to exact arguments (use `--prefix` in `/permissions allow|prompt|deny` for prefixes), and global rules are saved in Codex-style `~/.pp/agent/permission.toml`. Press Shift + Tab to cycle permission modes in the TUI, or run `/permissions`. API keys in the model configuration are stored in plain text. Sessions and statistics may contain source code and conversations. [Full permissions guide (Chinese) →](docs/guide.md#工具执行与权限)

## Everyday use

The main TUI supports `@file`, `@directory/`, and `@image-path` references. Use `Ctrl + V` for clipboard images or text, or paste image paths. Images appear as atomic icon-and-number tokens with thumbnails and hover previews; deletion, undo, and persistent input recall preserve attachment bindings. Loaded images are frozen snapshots. Graphics protocols fall back to Unicode half-blocks when unavailable. See the [input guide (Chinese)](docs/guide.md#常用命令与快捷键).

Opening the model picker in the TUI clears the main input and focuses a separate search field above the list. The picker opens upward from the top of the main input as an overlay, covering TODO and other content without changing their layout. Closing it restores the covered content. The panel height is set from the total model count when opened and stays fixed while filtering. The panel uses at most 15 rows: 3 for search, up to 11 for the list, and 1 for hints. Longer lists show a scrollbar and support arrow keys, page keys, and mouse-wheel scrolling inside the panel. Search filters as you type, matching any part of `provider/model` or the actual model name, case-insensitively. Ctrl + F toggles the highlighted model's favorite status. Favorites show a solid gold Nerd Font star `` and always appear before other models; within each group, models are ordered by usage, with more logical requests first and equal counts keeping catalog order. Usage counts logical model API requests actually attempted since the upgrade: connection retries of one request count once, while opening the panel or switching models does not count. Favorites and usage are stored in `~/.pp/agent/agent.db` and persist across restarts. Ctrl + S saves the default model. Pressing Enter on a model with multiple supported thinking levels opens an effort selection step (Esc returns to the model list); models with only a single supported effort skip that step and select it automatically. When no models match, the panel shows a message, and Enter and Tab do nothing.

Use `/help` for full help and `/tips` for usage tips. The following slash commands work in interactive modes; content passed through `-p` is always sent as a regular prompt.

Completion stays available whenever the main input is editable, including during streaming, compaction, cancellation, and model changes. Slash commands, supported arguments, and file references can be completed without sending the draft. Tab reopens dismissed suggestions and fills in the full value when there is one match, or extends the typed prefix as far as all matches agree. Commands that require an idle session can only execute after the task finishes. Markdown parsing, syntax highlighting, and text layout run on a background thread; a plain-text preview may appear briefly before the styled result. Selecting another model keeps committed context and does not cancel the current request, repeat a completed task, or restart background work. Unsupported history rejects the switch and keeps the current model.

Use `/agents` (or `/setting roles`) to save role-specific models and effort. Every `task` item requires an explicit `role`. Choose an enabled built-in role (`fast`, `slow`, `vision`, `review`, or `explorer`) or the name of a loaded custom role from `.pp/agents/*.md` or `~/.pp/agent/agents/*.md`. For example, use `{"role":"api-auditor","task":"Review the API contract"}` for a custom role named `api-auditor`. Replace the former `agent` field with `role` in custom calls. DEFAULT and PLAN are reserved for the main session. REVIEW and EXPLORER are always read-only, and other roles can request `readonly: true`. Built-in roles use the configured model, effort, and fallback. Custom roles keep the model and thinking selected at dispatch. Changes to an enabled built-in role apply to its bound subagents at their next request boundary in the same pp process. Disabling or clearing a role leaves running subagents on the last model they applied. Changing only effort preserves the request prefix (`messages`/`input`, `tools`, `instructions`), while changing a model cold-starts prompt caching. See the [subagent guide](docs/subagents.md).

Only Main can dispatch subagents. Children, including restored ones and custom definitions with `spawns: ["*"]`, have no `task` tool or automatically generated delegation guidance and cannot delegate recursively. Subagent runs share a default concurrency limit of 4; set `task.max_concurrency` to `0`–`32` in `~/.pp/agent/settings.yml` or `/setting` (applies live in TUI; `0` disables the `task` tool and blocks subagent dispatch/follow-up while keeping historical records readable). Each run acquires a slot before initialization and holds it across model requests, tools, and waits until its result cleanup finishes; runs waiting for a slot stay queued. Main does not occupy a slot. See the [subagent guide](docs/subagents.md).

Open Agent Hub with `/tasks`. Configure model roles with `/agents`. Before `tok/s`, the TUI shows the running subagent count in gold and the completed subagent count in gray. Completion is based on each subagent's latest run. Each badge uses a one-, two-, or three-person icon according to its count and is hidden at zero.

Each role supports one fallback with its own thinking level. The primary and fallback may use the same model. In `/agents`, use ↑/↓ to select primary or fallback rows, Enter to pick a model, `f` to set a fallback, `x` to clear the selected row, and `t` (`e` also works) to adjust thinking. Clearing the primary disables the role while retaining its fallback; selecting a new primary keeps it disabled until you enable it. Delete/Backspace removes the whole role.

Model failures, including interrupted streams, retry from the current request boundary without repeating completed tools. Each model is bounded by `rate_limit_retry_budget_seconds` (default 1022 seconds). Retry delays double from 2 to 512 seconds, capped by the remaining budget. An integer `Retry-After` in seconds can shorten the delay, including to zero. It never extends the delay or resets the attempt count. When a role has a fallback configured, non-final models are capped at 4 sends (at most 3 retries) before switching, while only the final model uses the default cap of 10 sends; the fallback gets an independent allowance. A zero wait budget disables retries but still permits one fallback send. Cancellation and local configuration, persistence, or cleanup failures stop immediately. A successful fallback remains active for the current task; the next independent task restores the primary. Manual `/model` selection detaches the role fallback. Failed partial output remains visibly marked and is excluded from valid model history. Existing role settings migrate transactionally to `agent.db` schema v4.


All 13 `/test-*` commands use an embedded loopback-only Mock AI Server in dev/test builds (`#[cfg(debug_assertions)]`), independently of the `debug` setting. They run the real Responses client, Agent, tools, and subagents from compiled-in JSON scripts, without a configured provider or user model roles; even an empty HOME or invalid model/settings YAML does not block them. Every scenario has fresh system-temporary workspace/config/session/lock directories. They do not change the normal session, model, roles, working directory, or usage statistics. Expected tool failures continue; cancellation and setup/cleanup failures stop the command.

`/test-tools` runs read → write → edit-replace → edit-hashline → rg → glob → bash → bash-task → wait → todo → ask, with a fresh Agent per scenario; `/test-task` and `/test-ui` are separate. The TUI permits these commands while Ready or configuration-Unavailable, in Execute mode with no active/pending work; Esc cancels and preserves the current draft, then the normal display is restored. `/test-ask` uses the real TUI dialog (its noninteractive CLI failure is an expected result). Release builds do not register these commands or start the server: line mode silently ignores an unknown command, the TUI preserves its draft, and help/completion omit the names.

| Command | Purpose |
| --- | --- |
| `/setting [general\|roles\|themes\|skills\|hooks]` | Open the unified Settings TUI (shown as `/setting (config)` in completion; `General · Roles · Themes · Skills · Hooks` with icons and the active tab highlighted, switch tabs via `←/→` or click; `/config` and `/settings` aliases). Tabs sit below the Settings title. General shows a scrollable list with underlined section headings and indented rows with aligned setting and value columns. Opening or switching to a tab focuses its first sidebar item when the sidebar is visible. |
| `/setup` | Open the full-screen appearance wizard to preview the icon style, color theme, and tool cards. Review and save all three together. |
| `/agents`, `/tasks` | Open the Roles tab in the Setting TUI, or open Agent Hub (`⌥ + A / Alt + A`) |
| `/stats [--host IP] [--port PORT] [--no-open]` | Open the local statistics page, using the same server as `pp stats` |
| `/themes [nerd\|unicode\|ascii] [THEME] [TOOL_STYLE]` | Open the Themes tab (independently select, preview, and save icon style `nerd` / `unicode` / `ascii`, one of 20 built-in color themes, or one of 7 tool card styles `classic` / `classic2` / `rail` / `slab` / `badge` / `hanging` / `ledger`), or apply directly and save to `settings.yml` (`/theme` alias). `classic` and `classic2` use distinct colors for different tools, with separate colors for each title icon and name. |
| `/model` (`/models`), `/effort` | Switch models and reasoning levels while keeping history |
| `/init` | Create or update the current project's `AGENTS.md` |
| `/simplify [focus]` | Review changed code for reuse, quality, and efficiency (dispatching three parallel read-only subagents when `task` is available) and apply high-confidence fixes directly |
| `/plan [prompt]` | Toggle Plan mode standby; view the plan (`Ctrl + G` opens the external editor) or send a planning task immediately; execute after approval (TUI only) |
| `/plan-list` | Manage saved plans: preview, continue, execute, rename, delete (TUI only) |
| `/test-task` | Dev/test only: run three real FAST/SLOW/REVIEW subagents against independent local mock lanes; no user roles or provider required |
| `/test-tools`, `/test-read`, `/test-edit`, `/test-rg`, `/test-glob`, `/test-bash`, `/test-bash-task`, `/test-wait`, `/test-todo`, `/test-ask` | Dev/test only: all or one isolated real-tool scenario; edit covers replace and hashline; ask is interactive in the TUI |
| `/test-eval-py`, `/test-eval-js` | Dev/test only: isolated Python / JavaScript `eval` scenarios covering live streaming stdout/stderr, persistent kernel state, nested tool bridge, expected error, and `reset: true` |
| `/test-web-search [--provider PROVIDER] [QUERY]` | Run a live search using `webSearch` settings or the selected provider, without invoking an LLM. With no arguments, it runs two sample queries targeting `news.ycombinator.com` (tried first on Hacker News under `auto`) and `github.com`. Dev/test builds only. |
| `/test-permission` | Preview the permission prompt in an idle TUI, with or without a configured model. Enter or Esc closes the preview. Dev/test builds only. |
| `/test-write` | Dev/test only: typewriter reply at 12.5 mock tokens/s; the two writes of a 24/28-line `/tmp/pp-test-write/demo.txt` stream at 240 mock tokens/s so the write preview scrolls its tail, then an escape failure and bash cleanup |
| `/test-ui` | Dev/test only: native Responses SSE reasoning and Markdown/code chunks at 12.5 mock tokens/s |
| `/mcp [list\|enable <name>\|disable <name>\|reconnect <name>\|reload\|help]` | Manage MCP servers without restarting |
| `/hooks [list\|enable ID\|disable ID]` | Open Settings → Hooks in the TUI or list hooks in line mode. Toggle user and project hooks with Enter/Space or the numbered commands. Plugin hooks are managed through `/plugins`. |
| `/permissions [plan\|manual\|acceptEdits\|auto\|fullAccess\|rules\|allow\|prompt\|deny\|revoke]` | Inspect or switch the process permission mode, or manage global Codex-style rules saved in `~/.pp/agent/permission.toml` |
| `/sandbox [auto\|workspace-write\|read-only\|off]` | Inspect the active sandbox, or override its mode for this session |
| `/compact [focus]`, `/new` (`/clear`) | Compact older context (with optional focus instructions) or start a new session |
| `/btw <question>` | Ask a side question using current context without adding it to conversation history |
| `/copy [code]` | Copy the latest assistant response or its fenced code blocks to the clipboard (TUI) |
| `/rename [name]` | Show or set a custom display name for the current session |
| `/context` | Inspect session context grid and 10-category breakdown (`System Prompt`, `Instruction Files`, `Skills`, `Built-in Tools`, `Custom Tools`, `User / Developer Messages`, `Assistant Messages`, `Assistant Thinking`, `Tool Calls`, `Tool Output`) with in-place item expansion, `Auto-Compact Buffer`, and `Free Space` (TUI, alias `/ctx`). Available even before the first message or during a running task; `r` refreshes |
| `/resume`, `/tree` | Restore a session or navigate back through current history (TUI only) |
| `/skills`, `/quit` (`/exit`) | Manage skills or exit |

Enter `!command` to run a local, non-interactive bash command in the project directory. Output is shown locally, not sent to the model or saved in session history. Requires a configured agent and Execute mode; commands run under the active `bash` sandbox policy (or your user permissions when sandbox is off). Each command starts a fresh shell. In the TUI, the first `!` enters shell mode without appearing in the editor; subsequent `!` characters belong to the command. Esc leaves shell mode while editing; Backspace on an empty editor also leaves it. While a command is running, Esc cancels it; wait for cleanup before continuing.

<details>
<summary><strong>Common TUI shortcuts</strong></summary>

| Action | macOS | Linux |
| --- | --- | --- |
| Send / add instructions to the running task | Enter | Enter |
| Queue an independent follow-up task | ⌥ + Enter | Alt + Enter |
| Insert a newline | Shift + Enter / Ctrl + J | Shift + Enter / Ctrl + J |
| Open the model menu | ⌥ + P | Ctrl + P |
| Toggle Agent Hub | ⌥ + A | Alt + A |
| Toggle favorite for the highlighted model | Ctrl + F | Ctrl + F |
| Cycle permission modes | Shift + Tab | Shift + Tab |
| Cycle reasoning levels | F2 | F2 |
| Expand / collapse tool output | Ctrl + O | Ctrl + O |
| Expand / collapse the fixed TODO area | ⌥ + T | Ctrl + T |
| Page through expanded TODO tasks | ⌥ + PgUp/PgDn | Ctrl + PgUp/PgDn |
| View pending input | ⌥ + Q | Ctrl + Q |
| Resume the paused queue | ⌥ + R | Ctrl + R |
| Cancel the current task | Esc | Esc |
| Exit | Ctrl + C | Ctrl + C |

Type `@` for project file path completion. When idle with an empty input, press Esc twice to open the session tree. Navigating back through history does not roll back files. In the input box, `Shift + Enter` inserts a newline and outranks the completion and pending-input menus as well as send; `Ctrl + J` inserts a newline everywhere. pp requests both the Kitty keyboard protocol and xterm `modifyOtherKeys` mode 2 at startup and translates tmux's default `CSI 27;mod;code~` encoding, and terminals that ignore those requests simply fall back to `Ctrl + J`. Inside tmux set `set -s extended-keys on`, and when the outer terminal's terminfo has no `Eneks` (Ghostty) also `set -as terminal-overrides 'xterm*:Eneks=\E[>1u'`; keep iTerm2's *Apps can change how keys are reported* enabled. [Full interaction guide (Chinese) →](docs/guide.md#终端交互)

`read` accepts only `path` for local text, images, static web pages, and enabled `skill://` resources. The system lists skill names, descriptions, and URIs alongside selection instructions, including with custom base prompts: match the task and concrete subtasks, read applicable skills before other task tools, and briefly report their use after successful reads. This also applies to approved plans; selection remains model-driven, without automatic body injection. A bare skill URI reads the full `SKILL.md`; append `/<path>` for resources or `/.` for a directory listing. Skill text bypasses ordinary text limits and returns `path` and `base_dir`; explicit selectors still apply. Put exact ranges in the path: `src/main.rs:20-60`, `notes.md:-30`, or `file.rs:5-10,20-30`; use `next_path` to continue. `:raw` disables prefixes (and returns the original body for web pages). PNG/JPEG/WebP/GIF images reach the model as visual input; the read tool output shows metadata only. Images persist across resume and protocol switches. Web reads extract static HTML text without JavaScript, support cancellation, and use a bounded session cache. [Read behavior and limits (Chinese) →](docs/guide.md#工具执行与权限)

`rg` searches local files in process with regex, path globs, file ranges and file-based pagination across Execute, Plan and Review. It accepts `pattern`, `path`, `case`, `-i`, `gitignore`, `skip`, `context`, `-C`, `-A`, `-B`, `output_mode`, `max_output_tokens`, `head_limit` and the ripgrep-style `-F`, `-w`, `-t`, `-g`, `glob` and `max_count`. `-i: true` means `case: false`; contradictory values are rejected. The boolean `-n` flag is optional and accepted for compatibility. Content always includes line numbers. `context` and `-C` set both context sides (different values are rejected); `-A`/`-B` override after/before, including zero. Otherwise, `rg: {contextBefore: 1, contextAfter: 3}` in `settings.yml` supplies the defaults.

Arguments are normalized before validation to absorb common model drift: `null` values are dropped, `"true"`/`"false"` and numeric strings become booleans/numbers, dash-less flags (`A`, `C`, `i`, `t`, `g`, …) and aliases (`type`, `ignore_case`/`case_insensitive`, `mode`, `offset` → `skip`, `max_tokens`, `head`/`limit`/`max_lines`/`max_results` → `head_limit`) map to canonical names, and `-c`/`-l` select `count`/`files_with_matches`. Conflicting aliases are rejected. Unknown keys are ignored and reported in a notice plus `details.ignoredArguments`. `head_limit` caps output lines in `content` (entries in other modes, with an exact `skip` for the next page); `0` means unlimited, and `details.headLimitReached` reports truncation. When every requested path is missing, the error suggests same-name workspace files.

`-F: true` treats metacharacters literally and skips the lenient compile chain and the PCRE2 fallback; `\n` then means a backslash followed by `n`, and only a real newline enables multiline matching. `-w: true` requires whole-word matches and combines with `-F`. `-t` takes a file type or a list of them (`!name` excludes, `all` is valid, unknown types are rejected), and `-g` (plain-name alias `glob`) takes an override glob or list (`!` excludes, ranked above ignore files, and a pattern without `/` matches basenames at any depth); both filter directory traversal only, so files named explicitly in `path` are always searched. `max_count` caps matches per file like `rg -m`; `0` performs no search and returns `No matches found` with `details.fileCount: 0`.

The TUI displays the tool as **Grep**. The tool ID is `rg`. `settings.yml` uses the top-level `rg:` key (the former `grep:` key fails strict parsing now), and `tools.permission` entries use `rg`.

`max_output_tokens` is an optional positive integer (or `null` to keep the default). It budgets `content`, including notices, using the existing estimate of one token per three JSON-encoded bytes; structured metadata is excluded, so this is not an exact provider token count or a cap on the entire result. All three output modes retain the 50 KiB hard limit. Results stop at complete rendered lines and set `details.tokenLimitReached` and `details.truncated` when the token budget is reached. Very small budgets may return empty content; check the metadata. Count totals remain available in metadata, and only returned complete source lines gain Hashline edit eligibility. For example: `rg({"pattern":"Barrier","path":"src","max_output_tokens":2000})`.

`output_mode` defaults to `content`; `files_with_matches` returns paths only, and `count` returns per-file counts plus a total across all searched files. Single-line patterns count matching lines; multiline patterns count non-overlapping matches. Context options only affect `content`. All modes retain file-based `skip` pagination; count totals include files outside the displayed page and bypass content match limits. Existing scan limits still apply, and `details.countComplete: false` marks partial counts. Only `content` creates or updates Hashline edit snapshots; path and count modes leave existing snapshots untouched.

`glob` finds local paths in Execute, Plan and Review with required `pattern`, optional search directory `path` (defaults to cwd), and `hidden`, `gitignore` and `limit`. For example: `glob({"pattern":"**/*.rs","path":"src"})`. Put the glob expression in `pattern`; `path` accepts one literal directory, not a glob or a list of scopes. It includes hidden files and respects ignore rules by default. Bare `*.rs` searches recursively, while `src/*.rs` searches only direct children. Results are ranked by modification time and capped at 200 paths and 50 KiB; narrow the directory if the five-second cooperative scan times out or results are truncated. Cancellation and timeout are checked between filesystem operations. `glob` is read-only and skips credential paths blocked by the active sandbox when enabled.

`web_search` provides built-in, credential-free HTTP web search across Execute, Plan, Review, and read-only subagents without requiring external MCP servers or model token quotas. In `auto` mode, queries targeting `site:news.ycombinator.com` route to Hacker News (Algolia), configured SearXNG instances (`webSearch.searxng` in `settings.yml`) run next, and `public` runs Startpage + DuckDuckGo concurrently (5s soft deadline, deduplicated consensus ranking) as fallback. Queries support `site:`/`-site:`, `after:`/`before:`, `inurl:`, `intitle:`, `filetype:`, quotes, `-term`, `OR`, optional `recency` (`day`/`week`/`month`/`year`), `limit` (1–30), and `provider`. When `--sandbox` disables outbound network, external engines are blocked (macOS still allows loopback SearXNG endpoints; Linux bubblewrap isolates all network). Configure `webSearch` (`enabled`, `provider`, `keyless`, `timeoutSeconds`, `searxng`) in `~/.pp/agent/settings.yml` or toggle common options in `/setting`.

The TODO area stays directly above the input box, with gray tree connectors and no bottom footer. The title shows progress and the expand/collapse shortcut; narrow windows shorten status text first to retain the shortcut. The collapsed view keeps the phase rows of the visible tasks and shows three consecutive tasks when space permits, centering the active task whenever possible and filling from neighboring tasks at either end. Lists with fewer than three tasks show every item. Pending tasks are gray, active tasks are bold bright yellow, and completed tasks remain green without strikethrough. Larger three-column checkboxes use `[ ]` and `[]`; blocked tasks use a gold `[!]`. Expanded tasks connect beneath their phase, with wrapped text aligned to the task content; active phases are bright yellow and completed phases are green. Use ⌥ + T on macOS or Ctrl + T elsewhere to expand upward, up to one third of the terminal height. Expansion and state updates center the current task when possible; scroll inside the area with the mouse wheel or use the same modifier with PgUp/PgDn. Completion preserves the chosen expanded state; the collapsed view keeps the last three tasks and a green  Complete title. Lists containing abandoned tasks show Closed instead. Small windows show as many tasks as space permits, and empty lists take no space. Task checklists appear only in this fixed area; conversation history keeps operation status and errors. Ctrl + O does not affect TODO. Resume and tree navigation restore the final task state with the area collapsed.

Project instructions follow directory scope: the first request includes the `AGENTS.md` chain from the nearest Git worktree root to the startup directory. Additional directory rules are loaded on demand by local `read/edit/write` access and included in the next request. Local `edit/write` calls require the current applicable rules to have been included in the request that generated them; otherwise the batch is withheld and the model reconsiders with the updated rules. External Git projects keep separate scopes. Existing write permissions still apply; Bash and MCP are outside this check. [Layered AGENTS.md (Chinese) →](docs/guide.md#项目级-agentsmd)

Tool previews follow the ANSI policies of [Oh My Pi](https://github.com/can1357/oh-my-pi/tree/0b5c27ab24719c86a5986b95ee55f4e75bc1aaa0). Reads only show local path/range summaries, with a white dot and Read title, gray counts and tree branches, and gold paths on a dark gray-purple background. Grouped successful reads omit the `ok` suffix. Read bodies stay hidden in all views, including CLI output, Ctrl + O expansion, and session-tree previews. The legacy `read.toolResultPreview` setting is accepted but has no display effect. Automatically loaded `AGENTS.md` and `skill://` reads use the same summaries and grouping as other reads. Unchanged project instructions are reported once per session, changes produce a new card, and resume rebuilds summaries from recorded results without rereading files. Skill discovery summaries are not body-load cards. Ctrl + O toggles existing and future tool output except read and ask and reports the state. Search previews clip long rows, shell output keeps a bounded visual tail, and other tools have separate limits. Expanded rg and file lists remain width-clipped; MCP text still has a 12-line limit. These display limits do not change model-facing results. Session-tree previews retain complete output except for read bodies and TODO checklists. Normal conversation uses the main screen and commits completed content incrementally; terminal history keeps the display state at commit time. Exiting only finishes uncommitted content and does not replay the session or automatically expand tools. History browsing, Ctrl + O, and panels temporarily use the alternate screen; Esc returns to the conversation. A successful `/new` clears the screen and native scrollback; resume and tree rewind rebuild them from the effective history. [Preview limits (Chinese) →](docs/guide.md#工具输出折叠)

With `edit: hashline`, local reads and rg results provide a `[path#TAG]` file-version header and `N:text` lines. Submit one file through `edit({"input":"…"})` using `PUT` replacements/insertions or `CUT` deletions. Only displayed lines may be edited; stale or missing snapshots require a fresh read. Each successful edit or write invalidates that file's snapshot. The default `replace` mode is unchanged.


</details>

Sessions are saved automatically in `~/.pp/agent/sessions/`. `pp -r` opens the resume session picker directly in the TUI; pass a full ID to restore that session without the picker, or open the local statistics page:

```sh
pp -r [SESSION_ID]
pp stats
```

Within an interactive session, `/stats` starts the same server in the background and opens the page in your browser. It accepts `--host`, `--port`, and `--no-open`. Repeating the same command reuses the server; changing its options restarts it. The server stops when you exit pp. This command also works without model configuration.

`pp stats` automatically opens the statistics page in your default browser, served at [127.0.0.1:3848](http://127.0.0.1:3848) by default; piped or non-terminal contexts (scripts, CI, agent shells) only print the URL. Use `pp stats --no-open` to only start the server. To allow LAN access, explicitly bind a local LAN address with `pp stats --host 192.168.1.20`; replace the example with your own address. The server has no authentication, so anyone who can reach it can read statistics and request details; use it only on trusted networks. No model configuration, Node, or CDN is required at runtime. The Style dropdown shows the current style and lets you select `default`, `modern`, `folio`, or `cyberpunk`. Your choice is saved as `stats.style` in `~/.pp/agent/settings.yml`. `modern` applies a layered Precision Telemetry theme (Light/Dark) with refreshed cards, floating workspace shell, and coordinated chart palettes. `folio` uses a print-inspired layout with horizontal navigation, a ruled summary, and a token breakdown chart in light and dark themes. `cyberpunk` pairs a neon skyline and compact navigation rail with an activity chart. Select a request, token, or cost total to see its trend. Each active session is held exclusively by one pp process through `~/.pp/run/sessions/SESSION_ID.lock`, including while waiting for input. Run `pp gc [DAYS]` to remove saved sessions whose journals were last modified more than the given number of days ago (default 90), and to recompress retained multi-frame sessions and subagent logs into whole-file single Zstd frames. It skips sessions in use and removes expired sessions together with their subagent records, artifacts, search entries, and linked statistics. The command also prunes old logs, statistics, and unused locks. See [data cleanup](docs/guide.md#清理过期数据).

`/resume` uses compact single-line rows with relative times, stable title colors, alternating backgrounds, and a blue selection bar. Press Ctrl + P to pin or unpin the selected session. Pinned sessions stay first within the active search and folder scope; each group is sorted by latest update. Pins persist in `history.db` across restarts and session-index rebuilds.

All projects share the 200 most recent TUI inputs in `~/.pp/agent/history.db`. Press ↑ to recall them, even after restarting in a different directory. The first upgrade keeps the newest 200 entries across all projects. Authorization-panel input is excluded. Session journals are stored at `~/.pp/agent/sessions/<ID>.zst` as Zstandard streams (written per-record during live sessions and optionally recompressed into single multi-record frames by `pp gc`, with resumed sessions appending new single-record frames seamlessly); each logical record decodes to a newline-terminated JSONL line. `/resume` searches titles, previews, IDs, paths, and every user prompt in the session logs, including branches outside the active leaf; all query words must match literally, and short Chinese words work without being treated as query syntax. The session index can be rebuilt from the logs, but the input history cannot: never delete `history.db` to rebuild the index, because that permanently loses recalled input and session pins. Line mode and `-p` prompts are searchable from the logs and are not added to TUI input history. See [session persistence](docs/guide.md#会话持久化与恢复) for details. New session logs coalesce streamed display output into snapshots at commit, failure, or cancellation; forced termination can lose the current uncommitted output. Completed batches and ordinary failure/cancellation snapshots remain recoverable. Older binaries may not read newly saved sessions.

**Session retention**  Manual and automatic compaction keep the session ID. The first successful compaction appends a checkpoint. Each subsequent success rewrites the journal, retaining the conversation since the previous compaction and the latest compacted context. Earlier messages are no longer available through `/resume` or `/tree`. For older journals, counting starts with the first explicitly marked compaction.

## Extensions

The linked guides below are in Chinese.

| Extension | Location | Description |
| --- | --- | --- |
| [Project instructions](docs/guide.md#项目级-agentsmd) | Ancestor and on-demand directory `AGENTS.md` files | Refresh scoped rules; local edits require rules in the generating request |
| [Skills](docs/guide.md#技能支持) | `~/.pp/agent/skills/`, `~/.pp/skills/`, `<cwd>/.pp/skills/` | Load `SKILL.md` on demand, invoke directly via `/skill-name` (or `user-invocable: false` to hide), and manage with `/skills` |
| [Plugins](docs/guide.md) | `~/.pp/plugins/`, `pp plugins`, `/plugins`, `--no-plugins` | Install or drop third-party-compatible plugins (marketplaces, git, or local directories) bundling skills, slash commands, subagents, hooks, and MCP servers with interactive enable/disable |
| [System prompts](docs/guide.md#系统提示词) | `cwd/.pp/` or `~/.pp/agent/` | Replace base instructions with `SYSTEM.md` or `SYSTEM_TEMPLATE.md`, or append with `APPEND_SYSTEM.md` |
| [Prompt commands](docs/guide.md#markdown-提示词命令) | `~/.pp/agent/commands/*.md`, `<cwd>/.pp/commands/*.md` | Expand Markdown templates with `/command arguments` |
| [MCP tools](docs/guide.md#mcp-工具) | `~/.pp/agent/mcp.json`, `/mcp` | Connect stdio and remote HTTP/SSE servers; configure Context7 or [Exa search and page fetching](docs/guide.md#接入-exa), use connected tools in Plan and Execute, grant read-only access for Review and read-only subagents, and manage connections |
| [Language servers](docs/guide.md#lsp-语义导航与修改建议) | `~/.pp/agent/lsp.json`, `settings.yml` `lsp:` | Semantic navigation, diagnostics, and modification suggestions; the AI applies changes with edit/write/bash |

## Development

The repository is a Cargo workspace with thirteen packages (plus `pp-test-support` as a dev-only loopback HTTP crate). The root `pp` package keeps `src/main.rs` (startup arguments, logging, working-directory restore, mode dispatch, and exit code) plus the root `tests/`; it is the only default member and assembles the internal libraries below.

| Package | Responsibility |
| --- | --- |
| `pp-core` | Shared contracts: cancellation, context, events, plan, interaction queue, logging, SQLite opening, todo and LSP report types |
| `pp-config` | Settings and model YAML, model catalog, authentication with its HTTP client, agent store, and skills |
| `pp-stats` | Request snapshots, aggregation, and the statistics server with embedded assets and a saved style preference |
| `pp-llm` | Chat Completions and Responses requests, retry, streaming, parsing, and the shared HTTP response type |
| `pp-workspace` | Managed workspace safe saves, diffs, image decoding, bounded output/artifact store, host defaults, and shared tool value types |
| `pp-mcp` | MCP clients (stdio/HTTP/SSE), configuration discovery, background connections, lifecycle, and tool proxying |
| `pp-lsp` | LSP registry, stdio transport, diagnostics, writethrough, readonly edit preview, and the `lsp` tool |
| `pp-bash` | Embedded Bash host, external process supervision, background task manager, pipeline failure diagnostics, and AST shell display |
| `pp-tools` | Synchronous tool executor, built-in tools, layered project instructions, and port traits (`ToolHookCall`, `PlanSubmitGate`, `SubagentHost`) |
| `pp-runtime` | Agent loop, subagents, hooks wiring, sessions and history, model control, and prompts |
| `pp-mock-ai` | Debug-only local Responses mock server and built-in test scenarios (`/test-*`) |
| `pp-cli` | Line-mode & non-interactive CLI, slash commands, templates, plugin CLI, shortcuts, and tips |
| `pp-tui-render` | TUI rendering core: theme palettes, Markdown, tool cards, Transcript, scrollback, terminal surface, and status line |
| `pp-tui-panels` | Interactive TUI panels and dialogs (`ask`, permissions, `/tasks`, `/setting`, `/themes`, `/plan`, `/plugins`, `/context`, `/tree`, etc.) |
| `pp-tui` | TUI application shell, `App` event loop, worker bridge, input history, images, and notifications |
| `pp` (root) | Startup assembly and the root `cli_agent` integration tests |

`cargo run`, `cargo build`, and tests without a package selector apply only to the root default member. Use `--workspace` for full verification across every crate, and `-p <package>` for one library.

Install cargo-nextest with `cargo install cargo-nextest --locked` if needed. For full test coverage, run the default profile with `--workspace`. It covers all four test layers and runs up to half the logical CPU count in parallel, rounded down with a minimum of one. [Installation guide](https://nexte.st/docs/installation/)

```sh
cargo nextest run --locked --workspace context_
cargo nextest run --locked --workspace
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

See [development and validation (Chinese)](docs/guide.md#开发与验证) for targeted regression commands and test coverage limits.

---

Inspired by [Pi](https://github.com/badlogic/pi-mono), with model API support provided by [async-openai](https://github.com/64bit/async-openai).
