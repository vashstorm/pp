<h1 align="center"><img src="docs/assets/logo.svg" alt="pp" width="40" height="40" align="middle" /> pp</h1>

<p align="center"><a href="README.md">English</a> | <strong>简体中文</strong></p>

<p align="center"><strong>纸飞机 · 终端里的编程助手</strong></p>
<p align="center">Rust · macOS / Linux · 兼容 OpenAI Responses / Chat Completions 接口</p>

<p align="center">
  <a href="#安装">安装</a> ·
  <a href="#快速开始">快速开始</a> ·
  <a href="#核心功能">核心功能</a> ·
  <a href="#扩展能力">扩展能力</a> ·
  <a href="#开发与验证">开发与验证</a> ·
  <a href="docs/guide.zh-CN.md">完整指南</a>
</p>

---

`pp` 是用 Rust 编写的 Pi 风格终端编程助手。它让模型直接在终端中阅读项目、编辑文件、检索代码、运行受沙盒保护的命令或持久 Python／JavaScript 内核，并完成多轮开发协作。

> 需要完整的配置字段、快捷键列表、工具参数、沙盒规则或协议细节，请阅读 **[完整使用指南](docs/guide.zh-CN.md)**（[English Guide](docs/guide.md)）。

## 安装

### 发行包安装

| 平台 | 安装方式 |
| --- | --- |
| macOS | 打开 `.dmg` 并运行 `Install pp.command`（以当前用户安装到 `~/.local/bin`，无需 `sudo`） |
| Fedora | `sudo dnf install ./PACKAGE.rpm` |
| Ubuntu | `sudo apt install ./PACKAGE.deb` |

### 源码构建安装

需要 GNU Make、支持 Rust Edition 2024 的稳定版工具链、PATH 中的 `bash` 与 C 工具链（macOS 需安装 Xcode Command Line Tools；Linux 推荐安装 `bubblewrap` 启用沙盒；`make install-dev` 还需 `jq`）。

```sh
make install            # 发布版构建并安装到 ~/.local/bin/pp（等价于 make install-release）
make install-dev        # 开发版构建并安装到 ~/.local/bin/pp
```

确保 `~/.local/bin` 已加入 `PATH`，然后验证版本：

```sh
pp --version
```

## 快速开始

### 1. 配置模型

即使还没有配置文件，也可以直接启动终端界面，并使用 `/login` 登录订阅账号（支持 ChatGPT/Codex、GitHub Copilot、Kimi Code、GLM、Z.AI、Command Code、OpenCode Zen 与 OpenCode Go）：

```sh
pp
```

或者直接在 `~/.pp/agent/models.yml` 中填写 API Key：

```yaml
providers:
  openai:
    api_key: your-api-key
    base_url: https://api.openai.com/v1
    protocol: response # "response"（默认）或 "completion"
    models:
      main:
        model: your-model-id
```

```sh
chmod 600 ~/.pp/agent/models.yml
```

可选的应用配置保存在 `~/.pp/agent/settings.yml`，也可以在 TUI 中通过 `/setting`（`/config`）可视化修改。完整字段、模型 Role 与传输配置见[配置指南](docs/guide.zh-CN.md#配置)。

### 2. 启动运行

标准输入和输出均为终端时自动进入 Ratatui TUI，否则进入行模式。

```sh
# 进入交互式 TUI
pp

# 启动时直接提交首个问题，或运行一条斜杠命令
pp "这个项目的目录是怎么组织的？"
pp /stats --no-open

# 非交互单次任务（-p）与管道输入
pp -p '阅读当前项目并说明架构，不修改文件。'
git diff | pp -p '检查这段改动是否存在缺陷。'

# 恢复指定会话或续跑最近会话
pp -r [SESSION_ID]
pp -p -c '顺便检查边界条件。'

# 自动化运行：切换工作目录、无持久化、轮次/超时上限、工具白名单与 JSON 输出
pp -C /path/to/repo -p --ephemeral --max-turns 5 --timeout 2m \
  --allowed-tools 'Read,Grep,Bash(git status:*),Bash(cargo nextest run:*)' \
  --mode json '运行测试并汇报状态。'

# 临时指定本次运行的模型与思考档位（不写入默认配置）
pp --model deepseek/deepseek-flash:high /commit

# 独立子命令（无需模型配置）
pp stats                # 启动本地请求统计面板（127.0.0.1:3848）
pp gc [天数]            # 清理过期会话/日志/统计（默认 90 天）并重压会话日志
pp doctor               # 检查配置、认证、沙盒与运行时环境
pp plugins list         # 管理插件与市场
pp init-config          # 初始化缺失的 settings.yml / models.yml
```

## 核心功能

| 模块 | 亮点说明 |
| --- | --- |
| **终端界面与输入** | 流式 Markdown 与 `syntect` 语法高亮、20 套配色主题、7 种工具卡片样式、`@文件` 补全、`Ctrl + V`／`@图片` 附图、`!命令` 本地 Shell、运行中补充（`Enter`）与排队（`⌥/Alt + Enter`）、桌面通知 |
| **内置工具** | 进程内 `read`（行范围、图片、静态网页、`skill://`、`artifact://`）、`edit`（`replace` 与 `hashline` 模式）、`write`、`rg`、`glob`、结构化搜索与改写（`ast_grep`、`ast_edit`）、行为搜索（`find`）、探索快照（`checkpoint`、`rewind`）、`bash`/`bash_task`/`wait`（超限落盘 `artifact://`）、持久 Python/JS `eval` 内核、免密钥 HTTP `web_search` 与 `lsp` |
| **规划与子 Agent** | `/plan` 与 `/plan-list` 支持调研、独立审阅、显式批准与 `~/.pp/plans/` 追踪；`/agents` 配置七个模型角色（`DEFAULT`、`FAST`、`SLOW`、`VISION`、`PLAN`、`REVIEW`、`EXPLORER`）与自定义角色；`/tasks` 打开 Agent Hub |
| **权限与沙盒** | `plan`、`manual`（默认）、`acceptEdits`、`auto`（`REVIEW` 自动判权）与 `fullAccess`（`--yolo`）；`Shift + Tab` 快速切换；macOS Seatbelt 与 Linux Bubblewrap 沙盒；Codex 风格 `~/.pp/agent/permission.toml` |
| **会话与上下文** | Zstd 自动持久化（`~/.pp/agent/sessions/`）、`/resume` 全文搜索、`/tree`（或双按 Esc）会话树回退、`/context` 占用分析、`/compact` 压缩、`/btw` 旁路提问、`/copy`、`/dump` |
| **本地可观测性** | `pp stats` / `/stats` 本地统计看板（`default`、`modern`、`folio`、`cyberpunk` 风格），覆盖请求、Token、缓存命中、费用、错误、Traces、Tools、Hooks 与 Projects |

## 扩展能力

| 扩展 | 位置 / 入口 | 说明 |
| --- | --- | --- |
| [项目级指令](docs/guide.zh-CN.md#项目级-agentsmd) | 祖先链与按需目录 `AGENTS.md` | 按目录分层加载项目规则，并在本地修改前强校验 |
| [系统提示词](docs/guide.zh-CN.md#系统提示词) | `.pp/` 或 `~/.pp/agent/` | 通过 `SYSTEM.md` / `SYSTEM_TEMPLATE.md` 替换或 `APPEND_SYSTEM.md` 追加规则 |
| [提示词命令](docs/guide.zh-CN.md#markdown-提示词命令) | `~/.pp/agent/commands/*.md` | 将 Markdown 模板展开为 `/命令 参数`（支持 `$1`、`$@`、`$ARGUMENTS`） |
| [技能支持](docs/guide.zh-CN.md#技能支持) | `~/.pp/agent/skills/`、`~/.pp/skills/`、`<cwd>/.pp/skills/` | 按需读取 `SKILL.md`（`skill://` URI），`/skills` 管理并兼容导入 Claude/Codex 技能 |
| [插件体系](docs/guide.zh-CN.md#插件体系) | `~/.pp/plugins/`、`pp plugins`、`/plugins` | 从市场、Git 或本地目录安装插件，统一打包技能、命令、子 Agent、Hooks 与 MCP 服务 |
| [生命周期 Hooks](docs/guide.zh-CN.md#生命周期-hooks) | `~/.pp/agent/hooks.yml`、`.pp/hooks.yml` | 在 `SessionStart`、`UserPromptSubmit`、`PreToolUse`、`PostToolUse`、`PostToolUseFailure`、`Stop` 触发外部命令 |
| [MCP 工具](docs/guide.zh-CN.md#mcp-工具) | `~/.pp/agent/mcp.json`、`/mcp` | 支持 stdio、Streamable HTTP 与旧版 SSE（含 Context7 与 Exa 示例），自动发现 Claude/Codex 配置 |
| [语言服务器 (LSP)](docs/guide.zh-CN.md#lsp-语义导航与修改建议) | `~/.pp/agent/lsp.json`、`settings.yml` `lsp:` | 提供语义跳转、引用、诊断与虚拟修改建议 |

## 开发与验证

仓库采用 Cargo workspace 结构，包含根包 `pp`、18 个内部库 crate 及仅用于测试的 `pp-test-support`。跨全部 crate 编译或测试时需加上 `--workspace`。

```sh
cargo check --locked --workspace --all-targets
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace --profile quick   # macOS
TMPDIR=/tmp cargo nextest run --locked --workspace --profile quick                              # Linux
cargo nextest run --locked --workspace                                                          # 全量 L1-L4 测试
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

架构划分、四层测试说明与子 Agent 细节见[开发与验证](docs/guide.zh-CN.md#开发与验证)与[子 Agent 使用说明](docs/subagents.md)。

---

灵感来自 [Pi](https://github.com/badlogic/pi-mono)，模型接口由 [async-openai](https://github.com/64bit/async-openai) 提供支持。
