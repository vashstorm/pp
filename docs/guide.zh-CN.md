# pp 使用指南

[← 返回项目首页](../README.zh-CN.md) · [English Guide](guide.md)

本文档详细介绍 `pp` 的安装构建、启动模式、完整配置、日常交互、内置工具、权限与沙盒、扩展机制、会话与运维，以及开发验证流程。简明介绍见[项目首页](../README.zh-CN.md)。

## 目录

- **[快速开始](#快速开始)**：[安装与构建](#安装与构建) · [启动参数与运行模式](#启动参数与运行模式)
- **[配置](#配置)**：[本地数据库](#本地数据库) · [订阅认证](#订阅认证) · [模型目录](#模型目录modelsyml) · [供应商传输](#供应商传输设置) · [应用设置](#应用设置settingsyml) · [模型 Roles](#模型-roles) · [校验与模型选择](#校验与模型选择)
- **[交互体验](#交互体验)**：[常用命令与快捷键](#常用命令与快捷键) · [终端交互](#终端交互) · [Todo 任务清单](#todo-任务清单) · [Plan 模式](#plan-模式) · [ask 面板](#ask-面板)
- **[工具与安全](#工具与安全)**：[工具执行、权限与沙盒](#工具执行权限与沙盒) · [内置工具详解](#内置工具详解) · [Bash 输出与 artifact 资源](#bash-输出与-artifact-资源) · [子 Agent](#子-agent)
- **[扩展能力](#扩展能力)**：[系统提示词](#系统提示词) · [项目级 AGENTS.md](#项目级-agentsmd) · [Markdown 提示词命令](#markdown-提示词命令) · [技能支持](#技能支持) · [插件体系](#插件体系) · [生命周期 Hooks](#生命周期-hooks) · [MCP 工具](#mcp-工具) · [LSP 语义导航与修改建议](#lsp-语义导航与修改建议)
- **[会话与上下文](#会话与上下文)**：[上下文用量与压缩](#上下文用量与压缩) · [会话树与 Esc](#会话树与-esc) · [会话持久化与恢复](#会话持久化与恢复)
- **[运维与观测](#运维与观测)**：[HTTP 协议](#http-协议) · [请求统计](#请求统计) · [运行诊断日志](#运行诊断日志) · [清理过期数据](#清理过期数据)
- **[开发参考](#开发参考)**：[开发与验证](#开发与验证) · [参考](#参考)

---

## 快速开始

安装 `pp`，了解每种启动方式的启动与退出行为。

### 安装与构建

`pp` 支持 macOS（Apple Silicon / x86_64）和 Linux（x86_64 / ARM64），要求 PATH 中存在 `bash`。`rg` 和 `glob` 在进程内完成搜索，无需外部搜索程序。TUI 默认使用 Nerd Font 图标（无 Nerd Font 终端可通过 `/themes` 或 `/setup` 切换为 `unicode` 或 `ascii`）。macOS 使用 `⌥` 快捷键时，需在终端中将 Option 启用为 Alt/Meta。

#### 发行包安装

| 平台 | 安装方式 |
| --- | --- |
| macOS | 打开 `.dmg` 并运行 `Install pp.command`，以当前用户安装到 `~/.local/bin`，无需 `sudo`。 |
| Fedora | `sudo dnf install ./PACKAGE.rpm` |
| Ubuntu | `sudo apt install ./PACKAGE.deb` |

#### 源码构建安装

需要支持 **Rust Edition 2024** 的稳定版工具链、GNU Make、`bash` 与 C 工具链（macOS 需安装 Xcode Command Line Tools；Linux 推荐安装 `bubblewrap` 以支持命令行沙盒）。两个 `make install*` 目标都会在安装前使用 `uv`，从 `docs/guide.md` 和 `docs/guide.zh-CN.md` 重新生成指南首页 `dist/index.html` 和各章 HTML 文件。部署指南时，请将共享的 `guide.css` 和 `guide.js` 与 HTML 文件放在同一目录。默认 `make`（即 `make install-dev`）另需 `jq`。

```sh
make                    # 默认目标，等价于 make install-dev
make install            # 发布版保留在 target/release/pp，并复制到 ~/.local/bin/pp（等价于 make install-release）
make install-dev        # 开发版构建并安装到 ~/.local/bin/pp（cargo build，不走发布打包）
```

也可以手动执行 Cargo 构建：

```sh
cargo build --locked            # 调试版 -> ./target/debug/pp
cargo build --release --locked  # 发布版 -> ./target/release/pp
```

- `dev`、`test` 与 `release` 均使用默认 LLVM 后端，不依赖 Cranelift 或 nightly 参数。
- `dev` 使用优化级别 `1`（保证 TUI 帧渲染响应速度），开启增量编译，关闭调试信息并剥离符号。Cargo 对 registry 依赖仍关闭增量编译。`test` 继承 `dev` 设置，使构建与测试共享依赖编译产物；`release` 关闭增量编译并使用 fat LTO。增量缓存会增大 `target/debug` 磁盘占用；如需临时关闭，可执行 `CARGO_PROFILE_DEV_INCREMENTAL=false cargo build --locked`。
- Cargo 根据可用 CPU 自动选择编译并发度。内存紧张时，可执行 `cargo build --locked -j 4` 或设置 `CARGO_BUILD_JOBS=4`。
- 发布打包时设置 `PCRE2_SYS_STATIC=1`，静态链接 PCRE2。
- 将 `~/.local/bin` 加入 `PATH` 并验证：

```sh
export PATH="$HOME/.local/bin:$PATH"
pp --version
```

启动 Agent 会话或运行 `pp init-config` 时会在 `~/.pp/agent/` 自动补全缺失的 `settings.yml` 和 `models.yml`。仅当两个配置文件都不存在且没有已登录的服务商时，新建的 `settings.yml` 会写入 `tui.first_setting_pending`，随后首次普通 TUI 启动会打开全屏外观向导（`/setup`）；可以逐项预览并保存，或按 `Esc` 跳过，再通过 `/login` 或 `models.yml` 配置模型。

### 启动参数与运行模式

`pp` 根据启动参数及标准输入／输出是否连接终端自动分发模式：

| 启动命令 | 启动行为 | 结束后行为 |
| --- | --- | --- |
| `pp` | 创建惰性新会话（输入后才发请求） | 双 TTY 进入 TUI，否则进入行模式 |
| `pp "提示词"` | 启动后立即提交首条提示词 | 继续交互（行模式读到 stdin EOF 退出） |
| `pp -p "提示词"` | 执行单次非交互任务（同时读取管道 stdin） | 按语义退出码退出 |
| `pp -r` | 在 TUI 打开会话选择面板（非终端或与 `-p` 联用报错） | 选定会话后继续交互 |
| `pp -r ID` | 恢复指定会话，暂不向模型发送请求 | 等待用户输入 |
| `pp -p -r ID "文本"` | 精确恢复后非交互追加发送新提示词 | 退出 |
| `pp -c [ID]` | 续跑最近修改（或指定 `ID`）的会话并发送历史 | 继续交互 |
| `pp -p "文本" -c [ID]` | 在最近修改的会话或指定会话中发送新提示词 | 退出 |
| `pp /COMMAND [参数]` | 启动后立即执行斜杠命令（命令后的参数归该命令所有） | TUI 保持交互；行模式待 EOF 退出 |
| `pp -- stats` | 使用 `--` 将子命令名作为普通提示词发送 | 提交 `"stats"` 提示词 |

#### 独立子命令

首个位置参数匹配以下子命令时直接执行（无需模型配置）：

- `pp stats [--host IP] [--port PORT] [--no-open]` — 启动本地请求与耗时统计看板（默认 `127.0.0.1:3848`）。
- `pp gc [天数]` — 清理超过指定天数（默认 `90`，范围 `1..=36500`）的过期会话、日志、统计和闲置锁，并重压多帧会话日志。
- `pp doctor [--json]` — 执行离线只读的环境与配置自检（配置、认证、沙盒、运行时与工作区集成）；`--json` 输出机器可读报告。两种格式在报告含有错误时都以退出码 `1` 结束。
- `pp init-config` — 创建缺失的 `~/.pp/agent/settings.yml` 与 `models.yml`。
- `pp plugins ...`（别名 `pp plugin ...`）— 从命令行管理插件与插件市场。

子命令前或紧随其后只允许出现 `--yolo`（子命令会忽略它）；其他 Agent 启动选项放在子命令前会报用法错误。

#### 启动选项与非交互自动化（`-p`）

- `-C`、`--cd <DIR>` 指定工作目录，恢复会话时优先于会话保存的目录。`-o` 和 `--output-schema` 的相对路径始终从启动 `pp` 的目录解析。
- `--model <[provider/]model[:effort]>`：本次运行模糊指定模型及可选思考档位（不改动已保存的默认模型）。
- `--effort <none|low|medium|high|xhigh|max>`：本次运行临时覆盖思考档位，不落盘。
- `--permission-mode <plan|manual|acceptEdits|auto|fullAccess>`：指定本次运行的权限模式（`plan` 仅限 TUI；与 `--sandbox`、`--yolo` 互斥）。
- `--yolo`：等价于 `--permission-mode fullAccess`（与 `--sandbox` 互斥）。
- `--sandbox <auto|workspace-write|read-only|off>`：本次运行临时覆盖 `tools.sandbox.mode`。
- `--allowed-tools`（别名 `--allowed_tools`）替换默认工具列表，并为本次运行预授权所列工具。`-p` 默认仅开放 `Read, Grep, Glob`。工具名用逗号分隔，也可重复传入该选项。`*`（别名 `all`）包含 MCP 工具，但不启用子 Agent。要派发子任务，需显式加入 `Task`，例如 `--allowed-tools 'Read,Grep,Glob,Task'`。`Task` 同时启用 `wait`。MCP 工具可用 `mcp__*` 或 `mcp__<server>__*` 匹配，Bash 命令可用 `Bash(prefix:*)` 或 `Bash(exact)` 按 AST 校验。单独传入 `none` 可禁用全部工具。
- `--disallowed-tools`（别名 `--disallowed_tools`）：逗号分隔的禁用工具或 `Bash(...)` 规则（优先级高于 `--allowed-tools`）。
- `--mode <text|json|stream-json>`：`-p` 模式输出格式。`text` 向 stdout 输出助手正文、错误与状态走 stderr；`json` 结束时向 stdout 输出单条终态 `result` JSON；`stream-json` 实时向 stdout 输出 JSONL 事件流（从 `init` 到 `result`，失败时写 `status: "error"`），日志与错误走 stderr。
- `--ephemeral`（别名 `--no-session-persistence`）不写会话日志，也不获取会话锁。配合 `-r` 或 `-c` 时只读恢复已有会话。[请求统计](#请求统计)和常规诊断日志仍会记录。
- `--max-turns <N>` 限制每个任务中主 Agent 的模型请求轮数。失败的轮次也计入上限，同一轮内的传输重试不另计轮次。
- `--timeout <DURATION>`：为 `-p` 任务设定总墙钟超时（如 `30`、`500ms`、`30s`、`2m`）。
- `--output-schema <JSON_OR_FILE>` 按 JSON Schema 校验最终助手正文，最多自动纠错重试两次。可直接传入 JSON 对象，也可提供不超过 1 MiB 的文件。
- `-o`、`--output-file <PATH>` 适用于 `-p` 的三种输出模式。任务成功后，`pp` 会将最终助手正文原子写入文件。使用 `json` 或 `stream-json` 时，文件保存 `result.text` 的正文，标准输出仍提供结构化结果。
- `--no-hooks` / `--no-plugins`：本次运行禁用生命周期 Hooks 或已安装插件。
- `--system-prompt`、`--system-prompt-template`、`--append-system-prompt`：覆盖或追加基础系统提示词（与 `-r`/`-c` 互斥）。
- 短选项同时提供长形式：`-p`/`--print`（别名 `--prompt`）、`-r`/`--resume`、`-c`/`--continue`、`-v`/`-V`/`--version`。

`--mode json|stream-json`、`--timeout`、`--output-schema` 和 `-o` 必须配合 `-p` 使用。`--max-turns` 至少为 `1`。管道输入须为 UTF-8，最大 16 MiB。若同时提供提示词，`pp` 会在提示词后空一行，再附上管道内容。

**退出码**：`0` 成功、`1` 运行期或配置错误、`2` CLI 用法错误、`3` 超出 `--max-turns`、`124` `--timeout` 超时、`130` `SIGINT`、`143` `SIGTERM`。

---

## 配置

`pp` 只从 `~/.pp/agent/` 读取 `settings.yml` 和 `models.yml`，也不会从环境变量读取模型供应商凭证。项目的 `.pp/` 目录可提供[系统提示词](#系统提示词)、[命令](#markdown-提示词命令)、[技能](#技能支持)、[子 Agent 角色](#子-agent)、[生命周期 Hooks](#生命周期-hooks) 和 [LSP 配置](#lsp-语义导航与修改建议)。[项目指令](#项目级-agentsmd)保存在目录树各级的 `AGENTS.md` 中。

`~/.pp/agent/` 下的主要文件如下。

- `settings.yml` — 声明式应用设置（可手动编辑或在 `/setting` 面板修改）。可省略；未知键静默忽略，YAML 格式、重复键与已知字段值严格校验。
- `models.yml` — 手工维护的供应商与模型目录，以及 `provider_transport`。
- `agent.db` — 默认模型、收藏、七个模型 Role、全局默认 effort、模型请求次数、订阅凭证、订阅模型列表和刷新时间均保存在这个 SQLite 数据库中。
- `history.db` — 跨项目共享的最近 200 条 TUI 输入历史、会话置顶偏好与派生全文检索索引。
- `permission.toml` — Codex 风格的全局持久化工具、文件系统、Bash 与沙盒授权规则。
- `mcp.json`、`lsp.json`、`hooks.yml` — MCP 服务、LSP 服务与用户级生命周期 Hooks 配置。

所有设置写入在读取前取得 `settings.lock`，提交前重新读取并比对文件文本，再原子替换，防止多进程并发覆盖。

### 本地数据库

- `agent.db` 与 `history.db` 均强制目录权限 `0700`、文件（含 `-wal`、`-shm`）权限 `0600` 并启用 WAL。
- 拒绝符号链接、非普通文件、组或其他用户可读的文件权限及损坏内容，出现异常时明确报 `Agent database unavailable.` 或 `History database unavailable.` 并保留原文件，不覆盖或清空；父目录权限过宽时改为收紧到 `0700`。schema 版本更新时报 `Agent database schema version is not supported.` / `History database schema version is not supported.`，`history.db` 结构缺失时报 `History database is corrupt.`
- 如有旧的 `models-sub.yml`，请在仓库根目录运行 [`./scripts/migrate-subscriptions.sh`](../scripts/migrate-subscriptions.sh)。脚本只导入与当前登录匹配且数据库中尚未缓存的订阅，保留原文件。缺少刷新时间时采用文件修改时间。日常运行不再读写该文件。
- 从旧版首次升级时，将 `settings.yml` 的 `default_model`、`favorite_models`、`model_roles`、`think_level` 与旧 `auth.yml` 一次性事务迁移入 `agent.db`，随后从源文件清除这些字段并删除 `auth.yml`。迁移前请先退出所有旧版 `pp` 进程。
- **切勿删除 `history.db` 来重建会话索引**：会话目录与全文索引可从 `~/.pp/agent/sessions/*.zst` 重建，但最近 200 条输入召回历史和会话置顶状态仅保存在 `history.db` 中，删除会永久丢失。

### 订阅认证

即使还没有 `models.yml`，也可以直接启动 TUI 并通过 `/login` 登录（`/logout` 用于移除本地凭证与对应订阅模型）：

| 来源 | 登录方式 | 模型调用协议 |
| --- | --- | --- |
| `openai-codex` | ChatGPT / Codex 设备码授权 | `response` |
| `github-copilot` | GitHub 设备码授权（仅申请 `read:user`） | 按模型选择 `response` 或 `completion` |
| `kimi-code` | Kimi Code 设备码授权 | `completion`（当前非思考模式） |
| `glm` | 智谱 Coding Plan API Key（遮蔽输入） | `completion`（当前非思考模式） |
| `zai` | 国际版 Z.AI Coding Plan API Key（遮蔽输入） | `completion`（当前非思考模式） |
| `command-code` | Command Code Studio API Key（遮蔽输入） | 按模型选择 `response` 或 `completion` |
| `opencode-zen` | OpenCode Zen API Key（遮蔽输入） | 按模型选择 `response` 或 `completion` |
| `opencode-go` | OpenCode Go API Key（遮蔽输入） | `response` |

- 选择设备码授权时，`/login` 会自动打开浏览器授权页（可按 `F2` 重开，`Esc` 取消）。凭证以明文保存在 `agent.db`（`0600`）中，不接入系统钥匙串，也不读取其他 CLI 工具的凭证文件。
- pp 运行期间会在后台逐个刷新已登录服务商的模型列表。每个服务商单独计时，距上次成功刷新超过 5 小时，或当前授权还没有缓存时，就会自动获取列表。每次成功后，`/model` 和 `/agents` 立即显示新列表，正在执行的请求不受影响。刷新失败时保留原列表，同一进程会等到超过 5 小时后再尝试，也可通过 `/login` 立即重试。
- `/model` 每次打开都会重新加载 `models.yml` 和 `agent.db` 中的订阅模型（同名 `provider/model` 以 `models.yml` 为准）。
- 也可以在 `models.yml` 中使用 `auth: <来源>` 手动绑定订阅认证（与 `api_key`、`base_url` 互斥）：

```yaml
providers:
  my-codex:
    auth: openai-codex
    models:
      main:
        model: your-model-id
```

### 模型目录（`models.yml`）

```yaml
providers:
  openai: # 全局供应商别名（不能含 '/'）
    # 省略 protocol 时默认使用 "response"（Responses API）；设为 "completion" 使用 Chat Completions
    api_key: your-api-key
    base_url: https://api.openai.com/v1
    models:
      primary: # 供应商内模型别名（允许含 '/'）
        model: gpt-5.4 # 实际发送给供应商的模型 ID
        context_window: 200000 # 可选正整数，覆盖内置上下文窗口大小
        thinking:
          efforts: [low, medium, high, xhigh]
          defaultLevel: high
        cost: # 可选单价（USD／百万 Token，覆盖内置价格表）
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

- 使用 API 密钥时，`base_url` 默认为 `https://api.openai.com/v1`。`pp` 去除接口根地址末尾的 `/` 后按协议追加 `/responses` 或 `/chat/completions`，不会自动补 `/v1`。仅支持 HTTP/HTTPS（拒绝 userinfo、query 和 fragment）。
- `pp` 优先使用手动配置或订阅发现的 `context_window`。缺失时，取请求中模型名的最后一段，在内置表中忽略大小写做精确匹配。例如 `gpt-5.4` 的内置窗口为 400,000 个 Token。未匹配的模型保留未知状态。
- `providers` 和 `models` 均为有序映射。启动默认模型依次取：已启用的 `DEFAULT` Role → `agent.db` 中保存的默认模型 → 目录中的第一个模型。
- **安全提示**：`models.yml` 以明文保存 API Key，请务必设置 `chmod 600 ~/.pp/agent/models.yml`，切勿提交到版本库或交给工具读取。

### 供应商传输设置

在 `~/.pp/agent/models.yml` 顶层添加 `provider_transport`（以供应商 ID 为键，同时作用于手动模型和订阅模型）：

```yaml
provider_transport:
  openai:
    websocket: true
  command-code:
    max_request_bytes: 29360128
```

- `websocket`（默认 `false`）：普通 Agent 的 Responses 请求改用与 HTTP 同源的 WebSocket 连接，首轮发送完整输入，后续在状态匹配时复用 `previous_response_id` 增量续传（仍保持 `store: false`）。握手明确不支持时回退 HTTP；Chat Completions、摘要、计划审阅、标题和保活请求继续走 HTTP。
- `max_request_bytes`：可选正整数，按发送 JSON 字节计量。超限时从最早的完整交互开始批量省略图片降至约上限 80%，保留最近两轮完整交互与当前输入。若服务端返回 HTTP `413`，且仍有可省略的旧图片和剩余请求轮次，`pp` 会省略这些图片并重试一次。未配置上限时也适用。
- 编码图片共享进程内缓存（最多 32 项 / 64 MiB）；传输细节与重同步原因记入诊断日志的 `model_transport` 与 `transport_reset`。

### 应用设置（`settings.yml`）

```yaml
# ~/.pp/agent/settings.yml（可省略使用默认值；常用项可在 /setting 修改）
debug: false                         # 是否在 ~/.pp/logs/ 记录 prompt-debug 与 debug 日志
log_retention_days: 7                # 日志保留天数（1..=36500）
edit: replace                        # replace | hashline

stats:
  style: default                     # default | modern | folio | cyberpunk

tui:
  max_fps: 60                        # 60..=120（通过 /setting 修改立即生效）
  theme: default                     # 20 套内置主题（详见 /themes）
  icons: nerd                        # nerd | unicode | ascii
  tool_style: classic                # classic | classic2 | rail | slab | badge | hanging | ledger
  desktop_notifications: background  # background | always | off（修改后重启生效）
  # editor: "code --wait"            # Plan 模式 Ctrl+G 外部编辑器；留空按 $VISUAL/$EDITOR，再 vi 或 nano

cost:
  currency: USD                      # USD | EUR | JPY | KRW | CNY | BRL
  exchange_rate: 1.0                 # 相对 1 USD 的正有限倍率

skill_dirs:
  - ~/.pp/agent/skills
  - ~/.pp/skills
skill_sources: []                    # claude | codex
disabled_skills: []
disabled_hooks: []                   # 通过 /hooks 禁用的用户／项目 Hook ID

auto_compact: true                   # 需要已知的上下文窗口大小
auto_compact_threshold_percent: 80   # 1..=99
auto_prune: true
auto_prune_threshold_percent: 60     # 1..=99
request_timeout_seconds: 300         # 建连与连续无数据闲置超时（不限制总生成时间）
rate_limit_retry_budget_seconds: 1022 # 单模型累计退避等待预算（0 关闭重试）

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
  timeoutSeconds: 60                 # 1..=300 秒
  # searxng:                        # endpoint 必填；可选 token、basicUsername+basicPassword、engines、categories、language、safesearch（0-2）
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
  requestTimeout: 10                 # 5..=300 秒

mcp:
  proxy: auto                        # auto | always | never（固定 mcp_search + mcp_call 代理）
  proxyThreshold: 12                 # 正整数；auto 模式下 MCP 工具数超过该值时切换为代理

task:
  max_concurrency: 4                 # 0..=32（0 禁用 task 工具）
  max_recursion_depth: 2
  idle_ttl_ms: 420000
  request_budget: 200
  # token_budget: 50000
  # cost_budget_usd: 1.25
  # disabled_agents: ["reviewer"]   # 需要对 task 隐藏的自定义角色名
  # agent_models:                   # 自定义角色 -> 模型引用覆盖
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

### 模型 Roles

在 TUI 输入 `/agents`（或 `/setting roles`）配置七个保存在 `agent.db` 中的内置角色：

| Role | 用途 |
| --- | --- |
| `DEFAULT` | 新建 Execute 会话的默认主备模型 |
| `PLAN` | 进入或新建 Plan 会话时使用的模型 |
| `FAST` | 快速子 Agent 角色（`role: "fast"`）及后台任务短标题生成 |
| `SLOW` | 深度推理子 Agent 角色（`role: "slow"`） |
| `VISION` | 视觉能力子 Agent 角色（`role: "vision"`） |
| `REVIEW` | 独立只读审阅角色（`role: "review"`、Plan 审阅及 `auto` 权限模式自动判定） |
| `EXPLORER` | 快速只读探索角色（`role: "explorer"`，仅可用 `read`、`rg`、`glob`、`ast_grep`、`find`、`lsp`、`web_search` 与只读 MCP） |

- 每个角色可配置主模型＋effort 以及可选的备用（fallback）模型＋effort（主备可使用同一模型）。
- 在 `/agents` 中按 `Tab` 或 `Enter` 从侧栏进入角色列表。`Space` 切换启用状态、`Enter` 选模、`f` 设置备用模型、`t`/`e` 调整 effort、`x` 清除当前行、`Delete` 删除整项配置、`Backspace` 清除主会话的手动模型覆盖。
- 修改在空闲时立即生效，运行中则在下一安全工具批次／请求边界生效（覆盖当前 `pp` 进程）。
- **有界重试与 Fallback**：可重试错误从安全消息边界重发，不重跑已完成工具。退避时间从 `2s` 翻倍至 `512s`，受 `rate_limit_retry_budget_seconds`（默认 `1022s`）限制；`Retry-After` 仅能缩短当前等待。配置了 fallback 的角色，非最后一个模型最多尝试 4 次（含首次）后切到 fallback，fallback 拥有独立的 10 次尝试与等待预算。fallback 在本次任务剩余轮次保持激活，下一独立任务自动恢复主模型。

### 校验与模型选择

- `thinking.efforts` 是严格白名单（仅允许 `low`、`medium`、`high`、`xhigh`、`max`，非空时不隐式包含 `none`）。`thinking.defaultLevel` 支持全部六档（`default` 作为 `none` 别名），白名单非空时必须位于其中。
- 新建 Execute 会话且未指定覆盖选项时，优先使用已启用的 `DEFAULT` 角色中模型支持的 effort。其余情况依次取模型的 `defaultLevel`、模型支持的 `agent.db` 全局默认值、允许的最低档位（`none < low < medium < high < xhigh < max`）。使用 `--model` 且省略档位时，从模型的 `defaultLevel` 开始选择。显式指定的 `--effort` 在 `--model` 之后生效。
- `--model [provider/]model[:effort]` 忽略大小写按「精确 → 前缀 → 子串 → 子序列」顺序匹配，同档位内 `agent.db` 收藏模型优先，再按目录顺序。
- 新建交互会话时，即使模型配置有误，仍可进入界面查看错误并使用 `/login`、`/model` 或 `/help`。配置错误会导致 `pp -p` 失败，也可能阻止已保存的会话恢复。排查时请保留 `agent.db`。

---

## 交互体验

斜杠命令、快捷键，以及每次会话都会用到的终端界面。

### 常用命令与快捷键

#### 斜杠命令

下表列出内置命令适用的交互模式。`-p` 模式会拒绝内置斜杠命令并报用法错误，自动展开匹配的 [Markdown 命令](#markdown-提示词命令)和[可直接调用的技能](#技能支持)，将未匹配的斜杠文本作为普通提示词发送。

| 命令 | 用途 | 模式 |
| --- | --- | --- |
| `/doctor` | 执行离线只读的环境与配置自检（同 `pp doctor [--json]`） | TUI / 行模式 |
| `/help [command]`、`/tips` | 查看完整帮助（支持参数补全）、指定命令用法或分组命令与快捷键列表（TUI 内按 `Ctrl + F` 搜索） | TUI / 行模式 |
| `/setting [general\|roles\|themes\|skills\|hooks]` | 打开统一设置面板（别名 `/config`、`/settings`） | TUI（部分行模式） |
| `/setup` | 打开全屏外观向导（图标风格、配色主题、工具卡片） | 仅 TUI |
| `/themes [icon] [theme] [tool_style]` | 选择或直接保存图标、20 套配色主题与 7 种卡片样式（别名 `/theme`） | TUI / 行模式 |
| `/agents`、`/tasks` | 打开 Roles 配置页，或打开 Agent Hub（`⌥/Alt + A`）；行模式下 `/agents` 仅打印提示，`/tasks` 输出任务摘要表格 | TUI / 行模式 |
| `/model [provider/model]`、`/models` | 在 TUI 打开选择器，在行模式列出模型。指定模型引用可切换模型并保留历史。 | TUI / 行模式 |
| `/effort [none\|low\|medium\|high\|xhigh\|max]` | 查看或切换思考档位（别名 `/think`） | TUI / 行模式 |
| `/login`、`/logout` | 管理订阅服务商授权 | 仅 TUI |
| `/new`、`/clear` | 开启新会话，保留当前模型和思考档位 | TUI / 行模式 |
| `/init` | 使用当前模型创建或更新项目 `AGENTS.md` | TUI / 行模式 |
| `/simplify [focus]` | 从复用、质量与效率审查当前变更代码（可用时并行派发子 Agent）并直接修复 | TUI / 行模式 |
| `/plan [view\|prompt]` | 切换 Plan 模式、查看当前计划（支持 `Ctrl + G` 外部编辑）或发送规划任务 | 仅 TUI |
| `/plan-list` | 管理已保存计划（预览、继续、执行、重命名、删除） | 仅 TUI |
| `/compact [focus]` | 压缩较早上下文（支持可选聚焦保留说明） | TUI / 行模式 |
| `/btw <question>` | 基于当前上下文发起只读旁路提问，不写入主会话历史 | TUI / 行模式 |
| `/context`（`/ctx`） | 打开 25×16 占比网格与 10 项上下文明细面板（`r` 刷新）；行模式输出 Token 摘要 | TUI / 行模式 |
| `/copy [code]` | 复制最近一条助手回复或其中的代码块到剪贴板 | 仅 TUI |
| `/dump <all\|result>` | 将主会话 JSONL、LLM 请求 JSON 与每个子 Agent 的 JSONL（`all`）或最终结论 Markdown（`result`）导出到 `/tmp` | TUI / 行模式 |
| `/resume` | 打开会话恢复面板（CLI 可直接用 `pp -r`） | 仅 TUI |
| `/rename [name]` | 查看或设置当前会话的自定义名称 | TUI / 行模式 |
| `/tree` | 浏览当前有效历史并回退分支（不回滚磁盘文件） | 仅 TUI |
| `/permissions [...]` | 查看／切换权限模式（`plan\|manual\|acceptEdits\|auto\|fullAccess`；行模式拒绝 `plan`）或管理 `permission.toml`（`rules\|allow\|prompt\|deny\|revoke`） | TUI / 行模式 |
| `/sandbox [auto\|workspace-write\|read-only\|off]` | 查看沙盒生效状态或本次会话临时覆盖模式 | TUI / 行模式 |
| `/mcp [list\|enable\|disable\|reconnect\|reload\|help]` | 在 TUI 打开交互式 MCP 管理面板或无需重启动态管理服务 | TUI / 行模式 |
| `/hooks [list\|enable ID\|disable ID]` | 查看并逐条启停用户／项目级生命周期 Hooks | TUI / 行模式 |
| `/skills [sources\|enable\|disable]` | 管理技能目录、Claude/Codex 来源与逐项启停 | TUI / 行模式 |
| `/plugins [...]` | 管理插件与市场（`list\|discover\|installed\|marketplaces\|errors\|install\|uninstall\|enable\|disable\|update\|reload\|marketplace`） | TUI / 行模式 |
| `/stats [--host IP] [--port PORT] [--no-open]` | 后台启动并打开本地统计看板 | TUI / 行模式 |
| `/quit`、`/exit` | 停止受管理后台进程并正常退出 | TUI / 行模式 |

在 dev/test 构建（`#[cfg(debug_assertions)]`）中还编译进 18 个本地自检命令（`/test-task`、`/test-tools`、`/test-read`、`/test-write`、`/test-edit`、`/test-rg`、`/test-glob`、`/test-bash`、`/test-bash-task`、`/test-eval-py`、`/test-eval-js`、`/test-wait`、`/test-todo`、`/test-ask`、`/test-permission`、`/test-fail`、`/test-ui`、`/test-web-search`）。其中 16 个基于内嵌 loopback Mock AI 与隔离临时目录运行；`/test-permission` 仅预览 TUI 权限弹窗（仅 TUI），`/test-web-search [--provider PROVIDER] [QUERY]` 按当前配置执行真实 `web_search`、绕过模型。release 构建会自动排除。

#### 本地 Shell 模式（`!命令`）

在 Execute 模式且空闲时输入 `!命令`，可在项目目录下按当前沙盒策略执行本地非交互 bash 命令，输出不发送给模型也不写入会话日志。手动执行的命令会渲染为独立的 `User shell` 卡片（带 `!` 提示符与专属配色/图标），以区分模型发起的 `bash` 卡片。TUI 中输入首个 `!` 即进入 shell 模式（不显示在正文里）；编辑时按 `Esc` 或空框按 `Backspace` 退出；运行中按 `Esc` 取消并等待进程回收。

#### 快捷键一览

| 操作 | macOS | Linux |
| --- | --- | --- |
| 发送；运行中补充当前任务（Steering） | `Enter` | `Enter` |
| 只有一个候选时直接补全，多个候选时循环高亮 | `Tab` | `Tab` |
| 将 Tab 高亮的候选填入输入框，保留草稿 | `空格` / `Enter` | `空格` / `Enter` |
| 排队为独立后续任务（FollowUp） | `⌥ + Enter` | `Alt + Enter` |
| 插入换行 | `Shift + Enter` / `Ctrl + J` | `Shift + Enter` / `Ctrl + J` |
| 打开模型菜单 | `⌥ + P` | `Ctrl + P` |
| 打开／关闭 Agent Hub | `⌥ + A` | `Alt + A` |
| 在模型菜单中收藏／取消收藏高亮模型 | `Ctrl + F` | `Ctrl + F` |
| 保存菜单高亮模型为默认模型 | `Ctrl + S` | `Ctrl + S` |
| 保存菜单高亮思考档位为全局默认 | `⌥ + S` | `Ctrl + S` |
| 循环切换权限模式 | `Shift + Tab` | `Shift + Tab` |
| 循环切换允许的思考档位 | `F2` | `F2` |
| 全局展开／折叠工具输出（`read`/`ask` 除外） | `Ctrl + O` | `Ctrl + O` |
| 展开／收起固定 TODO 区 | `⌥ + T` | `Ctrl + T` |
| 翻页浏览展开的 TODO 区 | `⌥ + PgUp/PgDn` | `Ctrl + PgUp/PgDn` |
| 查看／取回待处理输入 | `⌥ + Q` | `Ctrl + Q` |
| 行首／行尾／删至行尾／撤销输入编辑 | `Ctrl + A` / `Ctrl + E` / `Ctrl + K` / `Ctrl + U` | `Ctrl + A` / `Ctrl + E` / `Ctrl + K` / `Ctrl + U` |
| 删除前一个词／按词移动 | `Ctrl + W`、`⌥ + Backspace` / `⌥ + B`、`⌥ + F` | `Ctrl + W`、`Alt + Backspace` / `Alt + B`、`Alt + F` |
| 浏览输入历史（光标在首行或末行时） | `↑` / `↓` | `↑` / `↓` |
| 在外部编辑器中编辑当前草稿 | `Ctrl + G` | `Ctrl + G` |
| 取消／失败后显式恢复暂停队列 | `⌥ + R` | `Alt + R` |
| 取消当前任务；空闲空输入双击打开 `/tree` | `Esc` | `Esc` |
| 查看帮助 | `F1` | `F1` |
| 渐进式退出（关浮层 → 取消任务 → 清空草稿 → 双击退出） | `Ctrl + C`（空闲时连按两次） | `Ctrl + C`（空闲时连按两次） |
| 空闲且输入框为空时直接退出 | `Ctrl + D` | `Ctrl + D` |

- **终端扩展按键配置**：`pp` 启动时同时请求 Kitty 键盘协议（`CSI > 1u`）与 xterm `modifyOtherKeys` mode 2（`CSI > 4;2m`），并将 tmux 的 `CSI 27;mod;code~` 翻译为 CSI-u。在 tmux 中需配置 `set -s extended-keys on`（外层终端如 Ghostty 缺少 `Eneks` terminfo 时另加 `set -as terminal-overrides 'xterm*:Eneks=\E[>1u'`）；iTerm2 需保持 *Apps can change how keys are reported* 开启。

输入斜杠命令、命令参数或 `@` 路径时，如果有多个候选，第一次按 `Tab` 高亮第一项，继续按会逐项下移，到末项后回到第一项。按空格或 `Enter` 只补全当前选项，不执行命令或发送消息。例如，输入 `/l` 后按两次 `Tab` 选中 `/logout`，按 `Enter` 将它填入输入框，再按一次 `Enter` 才执行。输入 `/l` 这类有多个匹配的命令前缀时，也可以直接按空格或 `Enter` 补全默认高亮项。

#### `@` 文件引用与图片附件

- 输入 `@` 会在输入框上方弹出层级目录文件浏览器（`Enter`/`→` 进入目录或插入路径，`←` 返回上级，`Tab` 循环选择时跳过 `../`，此时只用空格或 `Enter` 确认，`Esc` 关闭）。含空白的路径自动使用 JSON 引号（`@"docs/my file.md"`）；`@@name` 发送字面 `@name`。文本与目录在发送时读取。
- 使用 `Ctrl + V`（或直接拖入／粘贴图片路径、`@图片路径`）附加 PNG/JPEG/WebP/GIF 图片（单张最大 20 MiB、3200 万像素，单边超 8000 px 等比缩放，GIF 取首帧）。
- 图片显示为不可拆分的橙色 `#1`、`#2` 标记，上方带缩略图及悬停大图预览（支持 Kitty / iTerm2 / Sixel 协议，不支持时降级为 Unicode 半块字符）。输入历史（`↑`）跨项目与重启保留已粘贴的图片快照。

### 终端交互

#### 主屏幕、状态栏与浮层菜单

- 普通对话在主屏幕流式渲染，已完成条目随运行逐步提交到终端原生滚动历史。向上翻页（`PgUp`/`PgDn` 或滚轮）进入临时备用屏幕并显示带 `Esc` 提示与新行数计数的 `Jump to bottom` 浮标，按 `Esc` 返回实时输出。
- 空闲且输入框为空、无更高优先级提示时，输入框光标右侧会显示内联占位提示（`/` 命令 · `@` 文件 · `!` Shell，窄终端下收窄为 `F1` 帮助）。输入斜杠命令时会显示内联参数提示，并与提示符左对齐展开补全菜单。
- 操作反馈和再次按键的提示显示在输入框下沿右侧，短暂显示后自动消失。较长的提示会按终端宽度截断。
- 输入框下方的状态栏显示当前 `provider/model`、思考档位（`off`、`low`、`med`、`hig`、`xhi`、`max`）、权限盾牌与模式、Plan 模式标识、工作目录以及每两秒刷新的 Git 分支／变更统计。
- 输入框上沿右侧显示实时遥测指标：输出速度（`tok/s`，超过 `180 tok/s` 亮起火焰图标）、任务短标题、上下文用量（`81.6%/500K`；上下文窗口大小未知时显示 `<tokens>/?`）、最近输入／累计输出 Token、缓存读写、会话费用、耗时计时器、运行中／已完成子 Agent 计数，以及模型或档位待切换时的 `→ model · pending next request` 提示。待处理的 Steering／FollowUp 显示为 `Steering: N · Queued: M`（暂停时追加 `Paused · ⌥ + R resume`）。
- **模型选择浮层（`/model` 或 `⌥/Ctrl + P`）**：紧贴输入框向上展开（最多 15 行），支持实时不区分大小写筛选、收藏优先（`Ctrl + F`）并按 `agent.db` 请求次数降序排列、保存默认（`Ctrl + S`），多档位模型原地切换 effort 选择。
- **运行中补充与排队**：忙碌时 `Enter` 提交的 **Steering** 会在下一安全工具批次／请求边界生效；`⌥/Alt + Enter` 将消息排入独立 **FollowUp** 队列。通过 `⌥/Ctrl + Q` 查看或取回，取消／失败后通过 `⌥/Alt + R` 恢复队列。

#### 桌面通知

通过 `tui.desktop_notifications` 配置（`background` 默认、`always`、`off`，重启生效），在任务完成／失败、计划待审阅、`ask` 等待输入和权限审批时发送提醒。
- **macOS**：在「系统设置 → 通知」允许终端或「脚本编辑器」发送通知。
- **Linux**：需桌面通知守护进程与 `notify-send`（Ubuntu 安装 `libnotify-bin`，Fedora 安装 `libnotify`）；tmux 需开启 `set -g focus-events on`。

#### 工具参数实时预览

模型逐步生成内置工具参数时，活动行显示工具名、本次调用已接收的参数字节数和耗时。选定字段直接流式渲染在对应工具的正式卡片中（适配全部工具风格），并在工具开始执行时原地衔接，无需区分预览与正式态。工具仍须等参数完整并通过原有权限检查后才能执行。提问面板打开后才可以作答。

主对话、Plan、Review 和子代理详情页各自实时展示工具卡片。长内容默认跟随末尾 16 个屏幕行。除 `write` 外的参数流每次调用最多保留 64 KiB。调用 MCP 代理时只显示服务器和目标工具名。动态 MCP 工具不预览参数。如果服务端只返回完整调用，界面会在工具启动时直接渲染卡片。

Token speed 包含工具参数的字节。持续接收数据但暂时没有可显示的正文时，活动行可能显示 `Receiving model output`。连续 15 秒没有新输出时，才会提示 `waiting for response`。

#### 工具输出折叠（`Ctrl + O`）

`Ctrl + O` 全局切换已有及后续工具卡片的折叠／展开状态（`read` 始终隐藏正文、`ask` 不折叠）。折叠仅影响终端展示。发送给模型的结果仍受工具自身的输出限制和 [artifact 预览规则](#bash-输出与-artifact-资源)约束。

| 工具 | 折叠预览 | 展开（`Ctrl + O`） |
| --- | --- | --- |
| `read`（含 `AGENTS.md` / `skill://`） | 仅路径／范围摘要、状态与错误（连续合并为 `Read (N)`） | 仍隐藏正文 |
| `rg` | 命中与上下文（每卡片 6 行预算） | 全部返回文本（按列宽截断） |
| `glob` / `find` / `web_search` | 前 8 行与剩余计数 | 全部返回行（按列宽截断） |
| `bash` / `bash_task` | 最新 `min(10, max(6, H - 20))` 屏幕行 | 全部已保留输出 |
| `eval` | 最新 `min(10, max(6, H - 20))` 屏幕行，`H` 为终端高度 | 全部已保留输出 |
| `task` | 派发状态、数量及前 4 个子 Agent 摘要 | 全部子 Agent 详情与结果 URI |
| `edit` | 最多 16 屏幕行（实时参数预览或最多 8 个 hunk） | 完整预览或完整提交 diff |
| `ast_edit`（预览） | 前 16 行与剩余计数 | 完整差异预览（按列宽截断） |
| `write` | 末尾 16 屏幕行 | 完整写入正文 |
| `ast_grep` / `checkpoint` / `rewind` | 前 4 条文本行或 6 行 JSON 摘要 | `Args` 与完整输出（或最多 200 行 JSON 树） |
| MCP | 前 4 条文本行或 8 行 JSON 摘要 | 前 12 条文本行或 200 行 JSON 树 |
| `lsp` | 正文预览前 4 行；诊断卡片 10 行 | 完整返回内容 |

#### Todo 任务清单

`todo` 工具（`init`、`start`、`done`、`rm`、`drop`、`block`、`unblock`、`append`、`view`）在输入框上方固定显示树形任务进度（macOS 按 `⌥ + T`、Linux 按 `Ctrl + T` 向上展开至屏幕高度的 1/3，配合 `PgUp`/`PgDn` 翻页）。支持多个并行 `in_progress` 任务；Execute 结束时若仍有未完成项（且非阻塞或等待 `ask`），运行时会自动注入有上限（最多 3 次）的提醒。

#### Plan 模式

新会话默认使用 **EXEC** 模式。在 TUI 中用 `/plan` 切换 **PLAN** 模式，或用 `/plan <提示词>` 开始规划。也可在交互终端运行 `pp --permission-mode plan` 直接进入规划模式。
- **可用工具**：`read`、`rg`、`glob`、`ast_grep`、仅预览的 `ast_edit`、`find`、`checkpoint`、`rewind`、`web_search`、`ask`、`write`（仅限写入 `~/.pp/plans/<hash_id>/drafts/<kebab-case>.md`）、`plan_submit`、只读 `lsp`、用于派发和等待只读子 Agent 的 `task` 与 `wait` 与已连接 MCP 服务（`read_only_tools` 按 Read 审批，其余按 Write 审批）。禁止 `bash`、`edit`、`eval` 与 `todo`。
- **审阅界面**：模型调用 `plan_submit` 后打开分栏视图（左侧 **TOC** 目录、右侧可滚动 **Markdown 正文**与下方 5 项 **Actions**）：
  1. **Execute in a new session** — 仅带批准计划与执行规则开启全新会话。
  2. **Execute with context** — 保留当前对话历史并追加批准计划执行。
  3. **Compact context and execute** — 先压缩当前对话上下文，再执行批准计划。
  4. **Review Plan** — 使用 `REVIEW` 角色在独立只读上下文中审阅计划。
  5. **Save draft and leave Plan mode** — 保存草稿状态并退出回 **EXEC**。
  `Tab` 在 TOC、正文、操作区与追问输入框之间切换焦点；`1`–`5` 直接选择操作；产生审阅报告后 `←/→` 在 **Plan** 与 **Review** 页签间切换。
- 按 `Ctrl + G` 可使用外部编辑器（`tui.editor`，其次 `$VISUAL`/`$EDITOR`，再 `vi` 或 `nano`）直接修改计划文件。
- **执行同步与自动归档**：进入执行后锁定批准任务集合，自动将完成的 checkbox（`[ ]` → `[x]`）写回磁盘草稿；全部任务顺利勾选完成后，自动将该计划文件从 `drafts/` 原子归档至 `done/`。
- **`/plan-list`**：全屏计划管理器，管理当前项目下的 `drafts/` 与 `done/`（`←/→` 或 `Tab` 切换 `All / Drafts / Done` 页签、`/` 搜索、`F5` 刷新、`Enter` 预览与操作、`c` 继续草稿、`e` 以执行意图打开（仅草稿；`done/` 计划只读）、`n` 新建、`r` 重命名、`d` 删除、`y` 通过 OSC 52 复制路径）。

#### ask 面板

模型可通过 `ask` 工具（仅 TUI）向用户发起结构化单选／多选提问，支持选项说明、Markdown 预览、推荐项标记及自动提供的 `Other (type your own)` 自由文本输入。`↑/↓` 移动焦点、`Space` 选中／勾选、`Enter` 确认或下一步、`Tab`/`←/→` 切换题目与 Review、`Esc` 取消当前任务。

---

## 工具与安全

权限预设、操作系统沙盒、内置工具集与子 Agent 派发。

### 工具执行、权限与沙盒

#### 权限模式

启动时默认使用 **Manual**（`manual`），沙盒模式取自 `tools.sandbox.mode` 或 `--sandbox`。通过 `--permission-mode`、`--yolo`、`Shift + Tab` 或 `/permissions <模式>` 显式选择权限预设时，会应用下表的沙盒预设，实际模式还取决于[沙盒覆盖选项](#操作系统沙盒toolssandbox)。切换到其他权限模式会清除会话级授权。

| 模式（底栏标签） | 权限与沙盒行为 |
| --- | --- |
| `plan`（琥珀色） | 只读工作区沙盒＋Plan 工作流（仅 TUI），仅允许通过 Plan 工作流写入 `~/.pp/plans/`。 |
| `manual`（蓝色） | 显式选择时使用 `workspace-write`。普通工作区读取自动放行。写入、编辑、只读范围外的命令及受限读取在未获授权时需要审批。 |
| `acceptEdits`（`accept edits`，绿色） | `workspace-write`（默认 `network = false`）。自动放行工作区常规读写与沙盒内执行；修改受保护目录（`.git`、`.agents`、`.pp`）、越界路径或出站网络需人工审批。 |
| `auto`（琥珀色） | `workspace-write`（默认 `network = false`），并在越界或高影响操作时交由无工具的 `REVIEW` 角色模型自动判定 `pass` / `deny`（`deny` 或失败转人工确认，无法确认则拒绝；极高危命令与 Hook `ask` 强制人工确认）。 |
| `fullAccess`（`full access`，红色） | **仅**在启动时传入 `--yolo` 或 `--permission-mode fullAccess` 时解锁。关闭 `pp` 沙盒、路径拦截与常规工具审批，仅受系统用户权限与强制 Hook `ask` 约束。 |

- **持久规则（`~/.pp/agent/permission.toml`）**：采用 Codex 风格 TOML 存储 `[default.filesystem]`、`[default.network]`、`[default.tools]`、`[[rules]]`（Bash 默认精确匹配完整命令，加 `--prefix` 可保存前缀规则）与 `[[sandbox]]`。可在审批弹窗选择「仅本次」「本会话」「全局始终允许」「拒绝」，或通过 `/permissions [rules|allow|prompt|deny|revoke]` 管理。脚本解释器（`python*`、`node*`、`ruby`、`perl`、`bun`、`deno`、`uv` 等）与路径可执行文件禁止自动记住为持久规则；超 2048 字符的命令截断展示且禁止记住；超 4096 字符强制人工确认。

#### 操作系统沙盒（`tools.sandbox`）

`settings.yml` 中的 `tools.sandbox` 提供默认设置。用 `/sandbox` 查看实际生效的模式，或用 `/sandbox <模式>` 临时覆盖。切换权限模式会清除会话内的覆盖，但保留启动参数 `--sandbox`。进入 Plan 时，命令行指定的 `auto` 和 `workspace-write` 会收紧为 `read-only`，显式指定的 `--sandbox off` 仍保持关闭。Plan 的工具限制始终生效。
- `mode`：`auto`（macOS/Linux 支持时自动启用 `workspace-write`，否则降级并提示）、`workspace-write`（不可用时 fail-closed 拒绝）、`read-only`（fail-closed）或 `off`。
- `readScope` 默认为 `workspace`，限制读取 `$HOME` 中工作区和已放行路径以外的内容。`unrestricted` 放宽这项限制。两种设置都会保护凭据，读取 `~/.pp/agent/sessions/` 下的具体路径仍需单独授权。
- `network`：`false`（默认）或 `true`。
- `writable`、`protect`、`denyRead`、`allowRead`：自定义可写、保护、拒读与例外放行路径列表。

**双平台实现**：
- **macOS Seatbelt（`/usr/bin/sandbox-exec`）**：`workspace-write` 下开放工作区、`/tmp`/`/private/tmp`、`~/.pp/cache`、常见构建包缓存与 `writable` 写入；`read-only` 下拒绝写入工作区，仅重新放行 `writable` 中的子路径。保护 `.git`（含 worktree gitdir）、`.agents`、`.pp`、`.mcp.json`、`.claude/.mcp.json` 与 `protect` 防写入（`~/.pp/agent/permission.toml` 与 `permission.lock` 始终不可写）；拒读 SSH/AWS/GPG/Keychain/`~/.pp/agent` 等凭据（例外放行 `~/.pp/agent/{python-env,skills,commands,hooks,cache}` 与 `allowRead`）。`network: false` 阻断除 `localhost:*` 与常规 Unix socket 外的出站 IP；Docker socket 无论 `network` 取值始终封禁。
- **Linux Bubblewrap（`bwrap >= 0.5`）**：只读挂载 `/`、降权（`--cap-drop ALL`、`--die-with-parent`），`readScope: workspace` 下收紧 `$HOME` 并按需 `--ro-bind-try`/`--bind-try`，拒读文件与 Docker socket 映射为 `/dev/null`，`network: false` 使用 `--unshare-net` 完全隔离网络命名空间。注意 Linux 下 `protect` 与 `denyRead` 仅对磁盘已存在路径生效。

### 内置工具详解

| 工具 | 可用模式 | 核心参数与行为 |
| --- | --- | --- |
| `read` | 全部 | 仅接收 `path`。支持内联范围（`src/main.rs:20-60`、`:20+40`、`:-30`、`:5-10,20-30`、`:raw`）、静态 HTTP/HTTPS 网页（正文提取与单会话最多 4 项/8 MiB 缓存）、PNG/JPEG/WebP/GIF 图片（真实视觉输入）、`skill://` 与 `artifact://`，以及启用子 Agent 时的 `agent://<id>[/<run_id>]`、`history://[<id>]`、`proc://<run_id>`。分页截断返回 `next_path`。 |
| `edit` | Execute | `replace` 模式（默认）：`{path, oldText, newText, replaceAll?}` 或 `{path, edits: [...]}`，依次尝试精确 LF、Unicode/行尾归一化与统一缩进重对齐。`hashline` 模式（`edit: hashline`）：`{input: "[path#TAG]\nPUT N.=M:\n+..."}` 基于 `read`/`rg` 签发的版本头与行号精确 `PUT`/`CUT`。临时文件原子替换，拒绝符号链接。 |
| `write` | Execute / Plan（`~/.pp/plans/`） | `{path, content}`。自动创建缺失父目录并原子写入 UTF-8 文件（工作区、`/tmp` 或受批绝对路径），拒绝符号链接。启用子 Agent 时还接受 `agent://<id>`（追问消息）与 `proc://<run_id>/kill`（取消运行中的子 Agent）。 |
| `rg` | Execute / Plan / Review / Explorer | 进程内正则／字面搜索（`pattern`、`path`、`case`、`-i`、`-F`、`-w`、`-t`、`-g`/`glob`、`context`/`-C`/`-A`/`-B`、`output_mode`: `content`\|`files_with_matches`\|`count`、`skip`、`head_limit`、`max_output_tokens`、`max_count`、`gitignore`）。默认上下文为 `rg: {contextBefore: 1, contextAfter: 3}`。 |
| `glob` | Execute / Plan / Review / Explorer | `{pattern, path?, hidden?, gitignore?, limit?}`。`path` 仅接受单个字面目录，按修改时间排序，上限 200 项 / 50 KiB / 5 秒扫描。 |
| `ast_grep` | Execute / Plan / Review / Explorer | 基于 Tree-sitter 的结构化语法搜索（`pattern`、`language?`、`paths?`、`skip?`、`limit?`），支持 `$NAME` / `$$$ARGS` 捕获与 9 种语言。详见[代码搜索、结构化改写与探索快照](#代码搜索结构化改写与探索快照)。 |
| `ast_edit` | Execute（预览＋应用）/ Plan（仅预览） | 两阶段结构化改写（`action: "preview"\|"apply"`，单次最多 16 条 `ops` 规则，`apply` 按需整批审批并逐文件原子保存）。 |
| `find` | Execute / Plan / Review / Explorer | 工作区字面匹配排序搜索（`query`、`keywords?`、`paths?`），可选启用 `FAST` 角色重排（`tools.find.rerank: true`）。 |
| `checkpoint` & `rewind` | Execute / Plan（仅主 Agent） | 单任务内存探索快照（`checkpoint({goal})`）与上下文回退（`rewind({report})`），保留总结报告、已生效的补充指令和已知文件变更。 |
| `bash` & `bash_task` | Execute | 前台 `bash({command, timeout_seconds?})` 超时由 `bash_timeout_seconds` 控制（默认 60 秒），上限由 `bash_max_timeout_seconds` 控制（默认 600 秒）。后台 `bash({command, mode: "background"})` 返回 `task_id`（`bg-1`），用 `bash_task({task_id, action: "status"\|"stop"})` 管理并在当前用户任务结束时自动回收。自动为每条命令分配 `.pp-tmp-*` 作为 `TMPDIR`，`XDG_CACHE_HOME` 指向 `~/.pp/cache`。可选 `sandbox_permissions: {writable, read, network}`，在一次审批弹窗中申请额外可写目录、工作区外读取路径或出站网络。 |
| `wait` | Execute / Plan | `run_ids` 指定子 Agent 运行，`task_ids` 指定后台 Bash 任务（仅 Execute）。`wait({})` 等待当前 Agent 所有尚未交付结果的任务。Plan 仅在启用子 Agent 时提供 `wait`。固定超时为 120 分钟，到期终止并回收未完成的目标。 |
| `eval` | Execute | 跨轮次保留状态的 Python 3.9+（`language: "py"`）与 JavaScript（`language: "js"`，优先 Bun、回退 Node.js >= 18）持久内核。支持顶层 `await`、末尾表达式回显、图片自动捕获（`matplotlib`/`PIL` 与 JS `{type:"image", mimeType, data}`）、Python 魔术命令（`%load`/`%pip`/`%cd`/`%env`/`!cmd`/`%%bash`）、`reset: true`，以及经双工 NDJSON 回调桥调用宿主工具（`tool.<name>(...)` 与 `read`/`write`/`rg`/`glob`/`sh`/`env`），完整受权限、`AGENTS.md` 与 Hooks 门禁约束。 |
| `web_search` | Execute / Plan / Review / 只读子 Agent | 受沙盒网络权限约束的 HTTP 检索（`query`、`recency?`（`day`、`week`、`month`、`year`）、`limit?` 1–30、`provider?`）。`auto` 模式下 `site:news.ycombinator.com` 走 Hacker News（Algolia），配置了 `webSearch.searxng` 则走自建 SearXNG，默认兜底 `public` 并发聚合 Startpage 与 DuckDuckGo。支持 `site:`、`after:`、`before:`、`inurl:`、`intitle:`、`filetype:`、引号、`-term`、`OR`。 |
| `lsp` | 只读查询：全部；`reload`：Execute | 语义跳转、引用、诊断与虚拟修改建议；只读会话还会拒绝工作区级 `diagnostics`（`file: "*"`）。见 [LSP 语义导航与修改建议](#lsp-语义导航与修改建议)。 |
| `todo` | Execute（完整）/ 已批准计划执行（仅限锁定的计划任务） | 管理结构化任务清单（`init`、`start`、`done`、`rm`、`drop`、`block`、`unblock`、`append`、`view`）。 |
| `ask` | Execute / Plan（仅 TUI） | 向用户发起结构化交互选择。 |

#### 代码搜索、结构化改写与探索快照

`settings.yml` 中 `tools.ast`、`tools.find` 与 `tools.checkpoint` 默认开启（`tools.find.rerank` 默认 `false`）。非交互 `-p` 模式默认仍只开放 `Read, Grep, Glob`；使用探索快照时需要同时允许 `checkpoint` 和 `rewind`。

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

下面是模型分轮调用示例。应用时传入预览实际返回的标识。

```text
checkpoint({"goal":"Locate cleanup handlers"})
find({"query":"Where are cancelled jobs cleaned up?","keywords":["cleanup","cancel"],"paths":["src"]})
ast_grep({"pattern":"legacy_cleanup($JOB)","language":"rust","paths":["src"]})
ast_edit({"action":"preview","language":"rust","paths":["src"],"ops":[{"pattern":"legacy_cleanup($JOB)","replacement":"cleanup($JOB)"}]})
ast_edit({"action":"apply","preview_id":"<returned preview_id>"})
rewind({"report":"Migrated the cleanup calls. Tests are pending."})
```

- `ast_grep` 按语法节点匹配。用 `$NAME` 捕获单个节点，用 `$$$ARGS` 捕获列表。支持 `rust`、`go`、`python`、`javascript`、`typescript`、`tsx`、`java`、`c`、`cpp`，省略语言则按扩展名识别。返回路径、从 1 开始的行号和捕获内容。可用 `skip` 与 `limit` 分页。
- `find` 在有权读取的工作区文件中按字面匹配并排序。用中文提问时建议在 `keywords` 中提供代码中的英文标识符。按文件名查找仍用 `glob`。两个搜索工具最多接受 32 个相对文件或目录路径，跳过符号链接，扫描上限为 2,000 个文件、单文件 2 MiB，软时限为 10 秒。截断或零结果都不能证明相关实现不存在。
- 开启 `tools.find.rerank: true` 并启用 FAST 角色后，非空搜索可额外请求一次模型，将查询和最多 24 个候选路径及代码片段发送给该提供商。候选请求最多 6,000 个 JSON 字节，超时 8 秒。FAST 不可用、请求失败或排序无效时使用本地顺序，可查看 `ranking` 和 `fallback_reason`。
- `ast_edit` 在同一份原文上预览最多 16 条规则。检查差异后再应用，仅当前任务最近一次预览有效。Plan 仅允许预览。应用时逐目标检查，按需整批审批。文件过期、匹配重叠或扫描不完整时需要重新预览。每个文件单独原子保存，写入中途出错时查看 `applied`、`failed` 和 `pending` 后再重试。每批最多 50 个改动文件、1,000 处匹配，原文与结果合计不超过 16 MiB。
- 主 Agent 每次单独调用 `checkpoint` 或 `rewind`，同一用户任务最多保留一个内存快照，在 32 MiB 预算内可跨自动压缩。回退后保留报告、已生效的用户补充指令和已知文件变更。文件、运行中的工作与用量保持现状，Bash、MCP 等外部操作的影响需要重新核实。任务结束或进程重启时快照失效，已成功回退的会话可以恢复。缩短模型上下文不会擦除原始日志。

#### Bash 输出与 artifact 资源

前后台 `bash` 合并 stdout/stderr 并默认返回最多 `tools.artifactSpillThreshold`（50 KiB，头部 `artifactHeadBytes` 20 KiB + 滚动尾部）及单行 `tools.outputMaxColumns`（768 字节）裁剪预览。超限或行裁剪时，自动将规范化日志写入 `~/.pp/agent/sessions/<session-id>/<n>.bash.log`（容量上限 `tools.artifactMaxBytes`，默认 16 MiB），并在工具结果 `notice` 中提供 `artifact://<id>` 补读指引。

- 使用内置 `read`（如 `artifact://3:raw:100-160`、`artifact://3:-30`）或内置 `rg`（`rg({path: "artifact://3", pattern: "FAILED"})`）检索资源，切勿将 `artifact://` 传给系统 Shell 命令（`cat`、`grep`）。
- 后台任务运行中读取按每次调用冻结 `snapshot_version`；资源由根会话与子 Agent 共享，并随会话删除或 `pp gc` 一并清理。
- `mcp__*`、`mcp_call`、`lsp`、`web_search`、`find`、`ast_grep` 和 `ast_edit` 的非图片结果超过 `min(tools.artifactSpillThreshold, 32 KiB)` 时也会写入 `artifact://`。模型收到头尾预览，若结果含有 `preview_id`，该字段会保留。

### 子 Agent

`pp` 支持批量异步派发、运行中追问、驻留恢复、结构化结果与可选 Git worktree 隔离。仅 Main 会话可派发子 Agent（所有 child 均隐藏 `task` 工具以防止递归）。在 `/agents` 配置模型角色，在 `settings.yml` 或 `/setting` 设置 `task.max_concurrency`（`0..=32`，默认 `4`），在 Agent Hub（`/tasks` 或 `⌥/Alt + A`）实时查看与控制。

完整操作、自定义角色文件（`.pp/agents/*.md`、`~/.pp/agent/agents/*.md`）与统一等待／结果协议见[子 Agent 使用说明](subagents.md)。

---

## 扩展能力

在 `pp` 之上叠加自定义提示词、项目指令、命令、技能、插件、Hooks 与外部工具服务。

### 系统提示词

`pp` 从启动目录 `cwd/.pp/` 与 `~/.pp/agent/` 加载基础提示词和追加提示词（不向上级目录查找，也不读取其他工具目录）：

**基础来源优先级（命中即止，不合并）**：
1. `--system-prompt TEXT_OR_FILE` 或 `--system-prompt-template PATH`
2. `cwd/.pp/SYSTEM.md`
3. `cwd/.pp/SYSTEM_TEMPLATE.md`
4. `~/.pp/agent/SYSTEM.md`
5. `~/.pp/agent/SYSTEM_TEMPLATE.md`
6. 内置默认模板

**追加来源优先级（命中即止）**：
1. `--append-system-prompt TEXT_OR_FILE`
2. `cwd/.pp/APPEND_SYSTEM.md`
3. `~/.pp/agent/APPEND_SYSTEM.md`

**最终拼装顺序**：基础指令 → 工具策略与实际限制 → 分层 `AGENTS.md` 与 `<skills>` → 用户追加 → Plan／Review 工作流。

`SYSTEM_TEMPLATE.md`（及 `--system-prompt-template`）支持 Handlebars（严格检查变量、关闭 HTML 转义），公开变量如下：

| 变量 | 内容 |
| --- | --- |
| `cwd` | 当前会话工作目录 |
| `date` | 本地日期（`YYYY-MM-DD`） |
| `model` | 实际发送给供应商的模型标识 |
| `os`、`arch` | 运行平台与架构（如 `macos`、`aarch64`） |
| `edit_mode` | `replace` 或 `hashline` |
| `work_mode` | `execute`、`plan` 或 `review` |
| `tools` | 本次请求实际开放的工具名数组 |
| `sandbox_active` | 是否生效 OS 沙盒 |
| `sandbox_mode` | 生效沙盒模式：`off`、`workspace-write` 或 `read-only` |
| `sandbox_platform` | `macOS Seatbelt`、`Linux Bubblewrap` 或 `OS` |
| `sandbox_network` | 沙盒策略是否允许出站网络 |
| `sandbox_network_isolated` | 后端是否隔离网络命名空间（Bubblewrap） |

### 项目级 AGENTS.md

- 首个请求前，自动加载从最近 Git 工作树根到 `cwd` 链路上所有 UTF-8 `AGENTS.md`（非 Git 项目以 `cwd` 为根）。
- 本地 `read`、`edit`、`write` 访问其他目录时按需加载对应目录的 `AGENTS.md`（即使位于 `.gitignore` 中也生效）。
- **本地修改前置门禁**：Execute 模式下，若目标路径适用的最新 `AGENTS.md` 尚未包含在生成本次工具调用的模型请求中，`edit`、本地 `write` 和 `ast_edit` 的 `apply` 操作会在写入前被拦截；新规则注入下一轮请求后，由模型重新决策。
- 在交互模式运行 `/init` 可让当前模型创建或更新项目的 `AGENTS.md`。

### Markdown 提示词命令

将 UTF-8 `.md` 文件放在 `~/.pp/agent/commands/` 或 `<cwd>/.pp/commands/` 下即可注册 `/文件名 参数` 自定义命令：

```markdown
---
description: Review source
---
Review $1. Focus: $@[2:].
```

- **占位符**：`$1`、`$2`…（1 起位置参数）、`$@`／`$ARGUMENTS`（单空格拼接全部参数）、`$@[start]`、`$@[start:]`、`$@[start:length]`。若正文无占位符且传入了参数，参数会空一行追加在末尾。
- 参数按空格与 tab 切分，支持单／双引号分组。
- 已启用插件可自带 `commands/*.md`；插件命令正文中的 `${PP_PLUGIN_ROOT}` / `${CLAUDE_PLUGIN_ROOT}` 会展开为插件目录。
- 解析顺序为内置命令、文件命令、可调用技能。`pp` 启动时加载文件命令，在插件变更后重新加载。可用 `pp /命令 参数` 启动交互会话，或用 `pp -p '/命令 参数'` 执行单次任务。

### 技能支持

`pp` 递归扫描 `skill_dirs`（默认 `~/.pp/agent/skills`、`~/.pp/skills`）、`<cwd>/.pp/skills/`、已启用插件以及可选的 `skill_sources`（`claude`: `~/.claude/skills`；`codex`: `~/.agents/skills`、`~/.codex/skills`）中含 `SKILL.md` 的目录。显式设置 `skill_dirs` 会替换默认列表，相对路径从 `~/.pp/agent/` 解析。

```markdown
---
name: rust
description: Rust 开发与审查指导
---
在修改前阅读相关实现，并运行与修改范围匹配的检查。
```

- **按需加载**：系统提示词仅列出已启用技能的名称、描述与 `skill://<名称>` URI；模型通过 `read` 读取完整 `SKILL.md` 或附属资源（如 `skill://rust/references/guide.md`、`skill://rust/.` 列目录），且技能文本不受普通 `read_max_lines`/`read_max_bytes` 限制。
- **直接调用**：除非 frontmatter 声明 `user-invocable: false`，已启用技能可直接作为 `/技能名 [参数]` 调用；插件技能还可用 `/<插件>:<名称>` 调用。读取技能文本时会将 `${PP_SKILL_DIR}` / `${CLAUDE_SKILL_DIR}`（以及插件根目录变量）展开为技能目录。
- **管理入口（`/skills` 或 `/setting skills`）**：支持逐项启停、开启／关闭 `claude`/`codex` 来源、按 `r` 重扫；行模式支持 `/skills enable <名称>`、`/skills disable <名称>` 与 `/skills sources [enable|disable claude|codex]`。

### 插件体系

`pp` 在 `~/.pp/plugins/` 下支持第三方兼容插件（支持市场目录、Git 仓库或本地目录），可统一打包技能、斜杠命令、自定义子 Agent 角色、生命周期 Hooks 与 MCP 服务。

#### 命令行与 TUI 管理

- **命令行**：`pp plugins`（别名 `pp plugin`）支持 `list`、`install <目标> [--yes]`（stdin 非终端时必须带 `--yes`）、`uninstall <名称>`（别名 `remove`）、`enable <名称>`、`disable <名称>`、`update [名称]`、`reload` 以及 `marketplace <add <源>|list [名称]|update [名称]|auto-update <名称> <on|off>|remove <名称>>`。
- **交互面板**：`/plugins [discover|installed|marketplaces|errors|...]` 打开插件管理界面，安装前可查看安全摘要（包含的 Hook 命令、MCP 服务与组件清单），支持实时启停与加载诊断查看。
- **启动开关**：传入 `--no-plugins` 可在本次运行禁用所有插件。

### 生命周期 Hooks

在 `~/.pp/agent/hooks.yml`、`<cwd>/.pp/hooks.yml` 或已启用插件中配置外部命令 Hook（按用户 → 项目 → 插件顺序执行）：

```yaml
# ~/.pp/agent/hooks.yml 或 <cwd>/.pp/hooks.yml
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

- **支持事件**：`SessionStart`（匹配 `startup|resume|clear`）、`UserPromptSubmit`、`PreToolUse`、`PostToolUse`、`PostToolUseFailure` 与 `Stop`（单任务最多 8 次续跑）。根 Execute 运行全部 6 个事件，可写子 Agent 运行 3 个工具事件；Plan、Review、只读子 Agent、`!cmd`、标题和摘要请求不触发 Hooks。
- **通信协议**：通过 stdin 传入 JSON（`session_id`、`transcript_path`、`cwd`、`permission_mode`、`hook_event_name` 及事件字段）。退出码 `0` 按 stdout JSON 决定放行／拦截／修改输入或输出（`continue`、`stopReason`、`decision`、`reason`、`hookSpecificOutput.{permissionDecision, updatedInput, additionalContext, updatedToolOutput}`）；退出码 `2` 在 `SessionStart`、`UserPromptSubmit`、`PreToolUse` 与 `Stop` 上拒绝或阻断并反馈 stderr（`PostToolUse` / `PostToolUseFailure` 已无法撤销副作用，stderr 仅作为模型反馈前置）；其余失败遵循 `onFailure`（`block` 或 `continue`）。
- **启停管理**：通过 `/hooks`（或 `/setting hooks`）及 `/hooks enable|disable <ID>` 管理用户／项目 Hook；启动参数 `--no-hooks` 禁用本次运行全部 Hooks。

### MCP 工具

在 `~/.pp/agent/mcp.json` 配置 MCP 服务（同时自动从 `~/.claude.json`、`~/.claude/mcp.json`、`~/.claude/.mcp.json` 与 `~/.codex/config.toml` 只读发现 stdio 服务）：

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

- **传输方式**：`stdio`（默认）、`http`（Streamable HTTP）与 `sse`（旧版 HTTP+SSE）。`env_headers` 在启动或 `/mcp reload` 时从环境变量读取请求头，不将密钥写回配置。
- **权限分级**：列入 `read_only_tools` 的工具按 Read 级审批并向 Review 与只读子 Agent 开放；其余 MCP 工具按 Write 级审批且仅限 Execute / Plan。
- **工具代理**：可用 MCP 工具数超过 `mcp.proxyThreshold`（默认 `12`）或设置 `mcp.proxy: always` 时，`pp` 隐藏全部 `mcp__*` schema，只暴露固定的 `mcp_search` + `mcp_call`（`mcp.proxy: never` 始终暴露完整 schema）。`mcp_call` 先解析出规范 `mcp__*` 名称，再经过与直接调用相同的允许列表、模式、只读与审批门禁。
- **在 TUI 中浏览** — 输入 `/mcp` 或 `/mcp list` 打开服务列表。用 `↑/↓` 或 `j/k` 选择服务，按 `Enter` 进入详情，再选择 `View tools`。选中工具后按 `Enter` 查看完整名称、行为提示、描述和参数。用 `PgUp/PgDn` 翻页，按 `Esc` 逐层返回。行为提示来自服务端，不影响审批规则。
- **快捷操作** — 用 `/` 或 `Ctrl+F` 筛选服务，按 `c` 重连，按 `r` 重载。按 `Space` 全局启停非插件服务，插件服务通过 `/plugins` 管理。`/mcp help` 显示命令帮助，行模式下的 `/mcp` 也保留此行为。
- **上限与管理**：最多 32 个服务、256 个工具，单消息上限 1 MiB。使用 `/mcp [list|enable <name>|disable <name>|reconnect <name>|reload]` 实时管理；连接在 `/new`、`/resume`、`/tree` 与 Plan 切换间常驻复用。

### LSP 语义导航与修改建议

在 `~/.pp/agent/lsp.json` 与 `<cwd>/.pp/lsp.json` 配置语言服务器（与内置定义浅合并），在 `settings.yml` 的 `lsp:` 小节配置行为：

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

- **服务发现** — `pp` 内置 53 项服务定义，语言服务器程序需另行安装。发现服务时会检查项目标记和可执行程序。可通过 `lsp.json` 新增、覆盖或禁用服务，项目配置优先于用户配置，用户配置优先于内置默认值。服务条目支持 `disabled`、`isLinter`、`initOptions`、`settings`、`capabilities`、`warmupTimeoutMs` 和 `workspaceReadyTimings`，并忽略未知字段。顶层支持 `idleTimeoutMs`。
- **支持动作**：`symbols`（单文件大纲或 `file: "*"` 工作区搜索）、`definition`、`type_definition`、`implementation`、`references`、`hover`、`diagnostics`（单文件或最多 20 个文件的 glob）、`rename`、`rename_file`、`code_actions`、`format`、`status`、`capabilities`、`reload`。
- **只读建议原则**：`rename`、`rename_file`、`code_actions` 与 `format` 仅返回虚拟编辑建议与 diff，不直接改写磁盘；AI 获取建议后重新 `read` 并使用 `edit`/`write`/`bash` 实施。
- **保存后诊断** — `diagnosticsOnWrite` 控制 `write`，默认开启。`diagnosticsOnEdit` 控制 `edit` 和实际写入的 `ast_edit`，默认关闭。开启后，`pp` 最多等待 500 毫秒获取内联诊断，迟到的报告会在下一轮普通请求前以 `LSP diagnostics (late)` 注入。

---

## 会话与上下文

`pp` 如何统计上下文用量、压缩历史、回溯对话分支并恢复已保存的会话。

### 上下文用量与压缩

- **用量估算**：空会话为 0；有历史后按 `ceil(utf8_json_bytes / 3) + 4096 * 图片数` 估算（含系统指令、工具 schema、消息与原生推理项）。
- **自动裁剪与压缩** — 上下文窗口大小已知时，`pp` 会在普通请求前检查用量。上次请求返回的输入 Token 数可信时，会用它校准估算值。达到 `auto_prune` 阈值（默认 60%）时，`pp` 裁剪较早的大段工具输出。达到 `auto_compact` 阈值（默认 80%）时，`pp` 为较早的历史生成摘要，保留最近的完整交互。同时达到两个阈值时优先压缩。原样保留的近期内容预算为 `min(16384, context_window / 5)`，至少保留最后一轮完整交互。
- **手动压缩**：使用 `/compact [focus]`（TUI 与行模式均支持）按可选焦点说明手动摘要。
- **旁路提问与导出**：`/btw <问题>` 基于当前上下文只读回答（不写入主会话历史与会话日志，但该请求仍会记入诊断日志与 `stats.db`）；`/dump all` 将主会话 JSONL、LLM 请求 JSON 与每个子 Agent 的 JSONL 导出到 `/tmp`，`/dump result` 导出最新结论 Markdown。

### 会话树与 Esc

- 任务运行中按一次 `Esc` 优雅取消（回收受管理子进程并保留已完成工具结果与当前输入草稿）。
- 空闲且输入框为空时，500ms 内双击 `Esc`（或提交 `/tree`）在消息区原位浏览当前有效会话树（`↑/↓` 逐节点步进、`←/→` 跳用户轮次、`f` 切换过滤、`Enter` 回退、`Esc` 关闭）。
- 回退仅切换会话逻辑叶子节点，不回滚磁盘文件；回退到用户提问前且编辑器为空时会自动回填原提问。

### 会话持久化与恢复

- 会话自动以 Zstandard 流保存在 `~/.pp/agent/sessions/<ID>.zst`（`0600`），运行期按记录逐帧追加，经 `pp gc` 可合并为整体单帧。活跃会话持有 `~/.pp/run/sessions/<ID>.lock` 排他锁。
- **恢复面板（`/resume` 或 `pp -r`）**：后台增量同步至 `history.db`，支持对标题、预览、ID、路径与所有历史分支 user prompt 的字面子串实时检索。`Ctrl + P` 置顶／取消置顶，`Tab`/`←/→` 切换当前目录与全部项目，`Delete` 删除非活跃会话。
- **命令行恢复** — `-r ID` 和 `-c [ID]` 默认恢复会话保存的工作目录，传入 `-C` 可覆盖该目录。保存时处于 Plan 模式的会话只能在 TUI 恢复。即使在交互模式下，恢复失败也会终止启动。
- **多次压缩保留范围**：首次压缩仅追加 checkpoint；此后每次成功压缩都会重写会话日志，仅保留上次压缩之后的新对话与最新摘要。
- **跨模型／跨协议切换**：切换模型保留兼容历史；跨供应商切换 Responses 会话时将可读正文与调用转换保留，剥离不可移植的加密推理项。

---

## 运维与观测

通信协议、请求统计、诊断日志与数据清理。

### HTTP 协议

`pp` 通过 `async-openai` 以流式消费两种兼容 OpenAI 的协议：
- **`response`（默认）**：`POST /responses`，携带 `instructions`、`input`、`tools`、`stream: true`、`store: false` 与 `include: ["reasoning.encrypted_content"]`。
- **`completion`**：`POST /chat/completions`，携带 `messages`、`tools`、`stream: true` 与 `stream_options.include_usage: true`。

两种协议都在整批调用校验通过后才执行工具或提交助手历史。`request_timeout_seconds` 控制建连与连续空闲超时（默认 300 秒），`rate_limit_retry_budget_seconds` 限制可重试错误的累计退避时间（默认 1,022 秒）。若供应商报告上下文超限，`pp` 会跳过指数退避，先尝试紧急裁剪，必要时再压缩上下文。

#### Responses 故障排查

若模型始终要求思考并拒绝 `reasoning.effort: "none"`，请在 `models.yml` 的 `thinking.efforts` 中排除 `none` 并配置 `thinking.defaultLevel`，或在当前会话运行 `/effort low`。

流式请求出错时，pp 根据以下错误码或原因显示脱敏提示。无法识别时只显示通用提示，不泄露原始载荷或密钥。

- `response.failed` 和 `error` 的错误码包括 `invalid_request`、`invalid_request_error`、`server_error`、`rate_limit_exceeded`、`invalid_prompt`、`context_length_exceeded`。
- `response.incomplete` 的原因包括 `max_output_tokens` 和 `content_filter`。

### 请求统计

运行 `pp stats` 启动统计服务，浏览器会自动打开 `http://127.0.0.1:3848`。在交互模式下，输入 `/stats` 即可在后台启动同一服务。

```sh
pp stats
pp stats --host 192.168.1.20 --port 4000 --no-open
```

**统计服务无认证机制**。请仅在可信网络中使用第二条命令绑定局域网地址。

- **记录内容** — `pp` 将 Token 用量、缓存命中、首个 Token 延迟（TTFT）、吞吐、费用、工具调用与 Hook 执行情况写入 `~/.pp/stats/stats.db`（`0600`）。新会话的首请求快照可能包含提示词、工具定义和技能元数据，请妥善保护数据库和看板。活动记录不保存助手回复正文或原始工具参数。
- **看板页面**包括 Overview、Models、Providers、Costs、Requests、Errors、Traces、Tools、Hooks 和 Projects。Frustration 暂为占位页。
- **显示风格**可选 `default`、`modern`、`folio` 和 `cyberpunk`，与浅色或深色主题相互独立。选择会自动保存到 `settings.yml` 的 `stats.style`。

### 运行诊断日志

- 除 `pp gc`、`pp init-config` 与 `pp doctor` 外，其余运行模式自动向 `~/.pp/logs/pp.yyyy-mm-dd.number.log` 追加 JSON Lines（单卷 10 MiB、`0600`、跨进程 flock 协调）。
- 启动、跨自然日写入或修改 `log_retention_days`（默认 7 天）时自动按文件名日期清理过期日志。
- 自动遮蔽密钥与 Bearer 令牌；模型请求失败时会截取有界脱敏分片（最多 64 KiB）以便排查协议兼容性。
- **Debug 日志（`settings.yml` 设置 `debug: true`）**：启用会话持久化时，额外记录首次请求完整组装 prompt（`~/.pp/logs/prompt-debug.<SESSION_ID>`）与每轮请求状态快照（`~/.pp/logs/debug.yyyy-mm-dd.xxxx`）。`prompt-debug.*` 含源码与提示词，请妥善保管。

### 清理过期数据

```sh
pp gc           # 清理超过 90 天（默认）的过期数据
pp gc 7         # 清理超过 7 天的过期数据（1..=36500）
```

`pp gc` 会清理过期会话（自动跳过持锁活跃会话）及其子 Agent 日志、`artifact://` 文件、`history.db` 对应索引（保留 200 条输入召回历史！）、过期 `stats.db` 记录（并 `VACUUM` 回收空间）、过期日志文件与闲置会话锁，并将未过期且未持锁的多帧 `.zst` 会话及子 Agent 日志重压为整体单帧格式（保持原修改时间不变）。日志已不存在的会话 ID 所残留的数据（关联的统计快照、索引行、artifact、锁）会作为孤儿一并清扫；当标准输出或标准错误重定向时，`pp gc` 会输出各类别总数。`Orphans:` 和 `Recompressed:` 仅在对应计数非零时显示。

---

## 开发参考

workspace 结构、验证命令与相关项目。

### 开发与验证

仓库由根组装／集成包 `pp`、18 个职责单一的内部库（`pp-core`、`pp-config`、`pp-stats`、`pp-llm`、`pp-workspace`、`pp-sandbox`、`pp-mcp`、`pp-lsp`、`pp-bash`、`pp-eval`、`pp-permission`、`pp-tools`、`pp-runtime`、`pp-mock-ai`、`pp-cli`、`pp-tui-render`、`pp-tui-panels`、`pp-tui`）与仅测试用 `pp-test-support` 组成。跨库编译或测试须使用 `--locked --workspace`。

```sh
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

测试采用 `cargo-nextest`（`cargo install cargo-nextest --locked`）分四层运行。运行测试前务必将 `TMPDIR` 设在 Git 工作树之外，避免临时目录向上发现本仓库的 `AGENTS.md` 或 `Cargo.toml`：

```sh
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile quick        # L1 单测 + 核心 L3/L4 冒烟
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile unit         # L1 纯内存单元测试
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile integration  # L2 crate 组件集成测试
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile e2e-cli      # L3 无头 CLI 端到端
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile e2e-pty      # L4 真实 PTY / TUI 端到端
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace                        # 全量 L1-L4
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile no_pty        # 除 PTY 用例外的全部用例
```

`--profile no_pty` 会排除 `cli_agent::tui::` 用例与 `lsp::lsp_roundtrip_plan_readonly_denies_mutations_and_server_apply_edit`，用于无法分配伪终端的环境。Linux 环境请将 `$(getconf DARWIN_USER_TEMP_DIR)` 替换为 `/tmp`。

### 参考

- [Pi](https://github.com/badlogic/pi-mono) · [Pi 工具循环](https://github.com/badlogic/pi-mono/blob/main/packages/agent/README.md) · [async-openai](https://github.com/64bit/async-openai)
- `pp` 仅实现上述兼容 OpenAI 的 Responses 与 Chat Completions 协议，不支持供应商专有扩展或直接互读上游会话文件。
