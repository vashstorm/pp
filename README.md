<h1 align="center"><img src="docs/assets/logo.svg" alt="pp" width="40" height="40" align="middle" /> pp</h1>

<p align="center"><strong>English</strong> | <a href="README.zh-CN.md">简体中文</a></p>

<p align="center"><strong>paper plane · Your coding agent in the terminal</strong></p>
<p align="center">Rust · macOS / Linux · OpenAI-compatible Responses / Chat Completions</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#features">Features</a> ·
  <a href="#extensions">Extensions</a> ·
  <a href="#development">Development</a> ·
  <a href="docs/guide.md">Full Guide</a>
</p>

---

`pp` is a Pi-style terminal coding agent written in Rust. It lets models read projects, edit files, search code, run sandboxed shell commands or persistent Python/JavaScript kernels, and coordinate multi-turn workflows directly in your terminal.

> Looking for exhaustive configuration schemas, keyboard shortcuts, tool parameters, sandbox rules, or protocol details? See the **[Full User Guide](docs/guide.md)** ([简体中文指南](docs/guide.zh-CN.md)).

## Install

### Release packages

| Platform | Install command / steps |
| --- | --- |
| macOS | Open the `.dmg` and run `Install pp.command` (installs to `~/.local/bin` without `sudo`) |
| Fedora | `sudo dnf install ./PACKAGE.rpm` |
| Ubuntu | `sudo apt install ./PACKAGE.deb` |

### Build from source

Requires GNU Make, a stable Rust toolchain (Edition 2024), `bash` on `PATH`, and a C toolchain (`Xcode Command Line Tools` on macOS; `bubblewrap` recommended on Linux for sandboxing; `jq` for `make install-dev`).

```sh
make install            # Release build -> ~/.local/bin/pp (also: make install-release)
make install-dev        # Development build -> ~/.local/bin/pp
```

Ensure `~/.local/bin` is in your `PATH`, then verify:

```sh
pp --version
```

## Quick start

### 1. Configure a model

Start `pp` even without any config file, then use `/login` inside the TUI to authenticate with a subscription provider (ChatGPT/Codex, GitHub Copilot, Kimi Code, GLM, Z.AI, Command Code, OpenCode Zen, or OpenCode Go):

```sh
pp
```

Or configure an API key directly in `~/.pp/agent/models.yml`:

```yaml
providers:
  openai:
    api_key: your-api-key
    base_url: https://api.openai.com/v1
    protocol: response # "response" (default) or "completion"
    models:
      main:
        model: your-model-id
```

```sh
chmod 600 ~/.pp/agent/models.yml
```

Optional application preferences live in `~/.pp/agent/settings.yml` or can be edited interactively via `/setting` (`/config`). See [Configuration](docs/guide.md#configuration) for all settings, model roles, and transport options.

### 2. Run `pp`

`pp` launches the Ratatui TUI when attached to a terminal, or line mode when piped/redirected.

```sh
# Interactive TUI
pp

# Start interactively with an initial prompt or slash command
pp "Explain how this project is organized."
pp /stats --no-open

# Non-interactive single-shot task (-p) and piped stdin
pp -p 'Read the current project and summarize its architecture.'
git diff | pp -p 'Review this diff for bugs.'

# Resume a saved session or continue the latest one
pp -r [SESSION_ID]
pp -p -c 'Check the failing edge case too.'

# Ephemeral automated run with guardrails, scoped Bash, and JSON output
pp -C /path/to/repo -p --ephemeral --max-turns 5 --timeout 2m \
  --allowed-tools 'Read,Grep,Bash(git status:*),Bash(cargo nextest run:*)' \
  --mode json 'Run tests and report status.'

# Override model/effort for this run without saving
pp --model deepseek/deepseek-flash:high /commit

# Standalone subcommands (no model config required)
pp stats                # Start local usage & trace web dashboard (127.0.0.1:3848)
pp gc [DAYS]            # Clean expired sessions/logs/stats (default 90 days) and recompress journals
pp doctor               # Check configuration, auth, sandbox, and runtimes
pp plugins list         # Manage plugins and marketplaces
pp init-config          # Create missing settings.yml / models.yml
```

## Features

| Area | Highlights |
| --- | --- |
| **Terminal UI & Input** | Streaming Markdown + `syntect` highlighting, 20 themes, 7 tool-card styles, `@file` completion, `Ctrl + V` / `@image` attachments, `!cmd` shell escape, steering (`Enter`) & queued follow-ups (`⌥/Alt + Enter`), desktop notifications |
| **Built-in Tools** | In-process `read` (line ranges, images, static web pages, `skill://`, `artifact://`), `edit` (`replace` & `hashline` modes), `write`, `rg`, `glob`, structural search and previewed edits (`ast_grep`, `ast_edit`), behavior search (`find`), investigation snapshots (`checkpoint`, `rewind`), `bash`/`bash_task`/`wait` (with `artifact://` spill), persistent Python & JS `eval` kernels, keyless HTTP `web_search`, and `lsp` |
| **Planning & Subagents** | `/plan` & `/plan-list` for research, review, approval, and tracked execution under `~/.pp/plans/`; `/agents` for 7 model roles (`DEFAULT`, `FAST`, `SLOW`, `VISION`, `PLAN`, `REVIEW`, `EXPLORER`) + custom roles; `/tasks` Agent Hub |
| **Permissions & Sandbox** | `plan`, `manual` (default), `acceptEdits`, `auto` (reviewed by `REVIEW` model), and `fullAccess` (`--yolo`); `Shift + Tab` cycling; macOS Seatbelt & Linux Bubblewrap isolation; Codex-style `~/.pp/agent/permission.toml` |
| **Sessions & Context** | Auto-saved Zstd journals (`~/.pp/agent/sessions/`), `/resume` full-prompt search, `/tree` (or double-Esc) rewind, `/context` breakdown, `/compact`, `/btw` side questions, `/copy`, `/dump` |
| **Local Observability** | `pp stats` / `/stats` web dashboard (`default`, `modern`, `folio`, `cyberpunk` themes) tracking requests, tokens, cache hits, costs, errors, traces, tools, hooks, and projects |

## Extensions

| Extension | Location / Entry | Summary |
| --- | --- | --- |
| [Project instructions](docs/guide.md#project-instructions-agentsmd) | Ancestor & on-demand `AGENTS.md` | Layered repo rules refreshed per directory and enforced before local edits |
| [System prompts](docs/guide.md#system-prompts) | `.pp/` or `~/.pp/agent/` | Override with `SYSTEM.md` / `SYSTEM_TEMPLATE.md` or append with `APPEND_SYSTEM.md` |
| [Markdown commands](docs/guide.md#markdown-prompt-commands) | `~/.pp/agent/commands/*.md` | Custom `/command` templates with `$1` / `$@` / `$ARGUMENTS` expansion |
| [Skills](docs/guide.md#skills) | `~/.pp/agent/skills/`, `~/.pp/skills/`, `<cwd>/.pp/skills/` | On-demand `SKILL.md` loading via `skill://` URIs, `/skills` manager, Claude/Codex source inheritance |
| [Plugins](docs/guide.md#plugins) | `~/.pp/plugins/`, `pp plugins`, `/plugins` | Install marketplace, git, or local plugins bundling skills, commands, agents, hooks, and MCP servers |
| [Lifecycle hooks](docs/guide.md#lifecycle-hooks) | `~/.pp/agent/hooks.yml`, `.pp/hooks.yml` | External command hooks on `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `Stop` |
| [MCP tools](docs/guide.md#mcp-tools) | `~/.pp/agent/mcp.json`, `/mcp` | Stdio, Streamable HTTP, and legacy SSE servers (including Context7 & Exa); Claude/Codex config auto-discovery |
| [Language servers (LSP)](docs/guide.md#language-servers-lsp) | `~/.pp/agent/lsp.json`, `settings.yml` `lsp:` | Semantic navigation, diagnostics, and virtual edit previews via the `lsp` tool |

## Development

The repository is a Cargo workspace with the root `pp` package and 18 internal library crates (plus `pp-test-support` for dev tests). Use `--workspace` to build or test across all crates.

```sh
cargo check --locked --workspace --all-targets
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile quick   # macOS
TMPDIR=/tmp cargo nextest run --locked --workspace --profile quick                              # Linux
cargo nextest run --locked --workspace                                                          # Full L1-L4 suite
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

See [Development & Verification](docs/guide.md#development-and-verification) and [Subagents](docs/subagents.md) for workspace architecture, test layers, and contributor notes.

---

Inspired by [Pi](https://github.com/badlogic/pi-mono), with model API support provided by [async-openai](https://github.com/64bit/async-openai).
