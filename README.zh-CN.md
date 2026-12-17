<h1 align="center"><img src="docs/assets/logo.svg" alt="pp" width="40" height="40" align="middle" /> pp</h1>

<p align="center"><a href="README.md">英文</a> | <strong>简体中文</strong></p>

<p align="center"><strong>纸飞机 · 终端里的编程助手</strong></p>
<p align="center">Rust · macOS / Linux · 兼容 OpenAI 的响应接口与聊天补全接口</p>

<p align="center">
  <a href="#快速开始">快速开始</a> ·
  <a href="#日常使用">日常使用</a> ·
  <a href="#扩展能力">扩展能力</a> ·
  <a href="docs/guide.md">完整指南</a>
</p>

---

pp 是用 Rust 编写的 Pi 风格终端编程助手。让模型直接阅读项目、编辑文件、搜索代码和执行命令，在终端中完成多轮开发任务。

全新安装后，首次在终端直接运行 `pp` 会打开外观设置向导。可逐项预览并保存，也可以按 Esc 跳过，然后用 `/login` 配置模型。

TUI 默认最大帧率为 60 FPS。可在 `~/.pp/agent/settings.yml` 中将 `tui.max_fps` 设为 1 到 120 的整数，重启后生效。输入和取消独立于绘制处理，流式文本按帧合并显示。

## 功能一览

| 功能 | 说明 |
| --- | --- |
| **终端交互** | 流式正文、思考与工具输出，支持终端界面、单次任务和管道输入 |
| **规划与执行** | 计划调研、审阅与显式批准，通过询问面板收集关键选择；`/plan-list` 管理 `~/.pp/plans/<hash_id>/` 下的 drafts 与 done 已保存计划 |
| **任务清单** | 输入框上方固定进度、执行阶段可展开清单、批准计划的 checkbox 双向同步，以及有次数上限的完成提醒 |
| **任务控制** | 运行中补充需求、排队后续任务，Esc 取消当前任务 |
| **会话管理** | 自动保存与恢复、会话树回退、跨项目召回输入、`/resume` 检索全部 prompt |
| **按需扩展** | 分层项目 `AGENTS.md`、技能、Markdown 提示词命令、本地 stdio 与远程 HTTP／SSE MCP 工具 |
| **用量可见** | 上下文估算与压缩，本地请求、词元、费用和耗时统计 |

前台 Bash 通常使用 `bash_timeout_seconds`，默认 60 秒。可选参数 `timeout_seconds` 必须为正整数，且不超过 `bash_max_timeout_seconds`（默认 600 秒）；0 不能关闭超时。简单命令建议 10–30 秒，构建／测试／安装按需使用 120–300 秒，更长时限只用于已知耗时较长的任务。超过 600 秒的任务需在 `~/.pp/agent/settings.yml` 中提高 `bash_max_timeout_seconds`，默认超时不能超过该上限。超时后应先诊断原因，再决定是否延长；不要自动重跑有副作用的命令。后台模式忽略合法的超时参数，仍仅用于常驻服务并沿用现有生命周期。

Bash 合并 stdout/stderr，默认返回最多 50 KiB 的头尾预览。超限或超长行被裁剪时保存为 `artifact://<id>`，模型可用 `read` 行选择器或 `rg` 继续查看；后台运行中的读取按每次调用冻结快照。资源由根会话与子 Agent 共享，恢复后仍可读取，手动删除会话或通过 `pp gc` 清理过期会话时一并删除。日志默认上限 16 MiB，并明确报告中间省略和保存失败。配置与完整性边界见 [Bash 输出与 artifact 资源](docs/guide.md#bash-输出与-artifact-资源)。

`wait` 等待选中的后台 Bash 和子 Agent 全部进入终态后才返回；TUI 在同一个等待框持续更新状态、耗时和已结束数量。可通过 `task_ids`／`run_ids` 指定目标，目标集合在调用开始时冻结。固定等待上限为 120 分钟，超时后先终止并回收本批未完成任务及其派生工作，再返回结果。Steering 补充输入排队到批次结束后处理；Esc 取消当前主任务及其自有工作。旧调用中的整数 `timeout_ms` 仅兼容接收，数值被忽略，包括 `0`。

Bash 的模型结果还会在资源可用时附带含具体 `read` 示例的补读提示，或说明保存失败；提示区分完整日志、运行中快照和不完整头尾样本。

`eval` 工具在执行模式下提供持久、有状态的 Python 3.9+（`language: "py"`）与 JavaScript（`language: "js"`，优先 Bun、不可用时回退 Node.js >= 18）内核，按语言分别在多次调用及多轮对话间保留状态（schema 动态暴露实际探测到的语言；当 `eval.enabled: false` 或未探测到可用运行时自动隐藏）。两者均支持顶层 `await`、末尾表达式回显、图片自动捕获（Python `matplotlib`/`PIL`，JS `{type: "image", mimeType, data}`）、Python 魔术命令（`%load`/`%pip`/`!cmd`/`%%bash` 等），以及零网络监听的双工 NDJSON 工具回调桥（`tool.<name>(...)` 与 `read`/`write`/`rg`/`glob`/`sh`/`env`，兼容同步与 `await` 调用），所有嵌套工具调用经过与顶层一致的审批门、`AGENTS.md` 门禁及生命周期 Hooks。可在 `~/.pp/agent/settings.yml` 的 `eval` 小节配置 `enabled`、`interpreter`、`js_runtime`、`timeout_seconds`（默认 30 秒）与 `max_timeout_seconds`（默认 600 秒）。

## 快速开始

### 1. 构建

需要支持 **2024 版语言规范**的稳定版 Rust 工具链，以及可在命令搜索路径中找到的 `bash`。所有 profile 均使用默认 LLVM 后端，无需 Cranelift 组件或 nightly 特性。

仓库内的 `.cargo/config.toml` 在 macOS ARM64（`aarch64-apple-darwin`）上选择命令搜索路径中的 `ld64.lld`，需安装与当前 macOS SDK 兼容的 LLD；Rust 自带版本可能尚不支持新版 SDK 格式。使用 glibc 的 Linux x86_64（`x86_64-unknown-linux-gnu`）在 Rust 1.90 及以上版本中默认使用自带 LLD。开发、发布构建与测试均生效；macOS 还需 Xcode Command Line Tools，Linux 需 C 工具链。这不提供交叉编译工具链或 SDK。设置 `RUSTFLAGS` 会覆盖配置中的目标参数。

```sh
cargo build --release --locked
mkdir -p ~/.pp/agent
```

在 macOS 和 Linux 上，也可以在仓库根目录运行 `make install` 或 `make install-dev`，编译发布版或开发版并直接安装到 `~/.local/bin/pp`，无需 `sudo`。`make install-dev` 需要 `jq`，会复用相同 Cargo 配置下 `cargo b` 生成且仍然有效的产物。

`rg` 和 `glob` 在进程内搜索，不依赖外部搜索程序。终端界面默认使用 Nerd Font 图标，无 Nerd Font 的终端可切换为 `unicode` 或 `ascii` 模式；macOS 使用 Option 快捷键时，终端需启用 Alt/Meta。

### 2. 配置模型

没有模型配置时，也可以先启动终端界面，再用 `/login` 选择 ChatGPT、GitHub Copilot、Kimi Code、GLM、Z.AI、Command Code、OpenCode Zen 或 OpenCode Go：

```sh
./target/release/pp
```

选择服务商后自动打开授权页面。ChatGPT、Copilot 和 Kimi 使用设备码授权；GLM、Z.AI、Command Code、OpenCode Zen 与 OpenCode Go 使用遮蔽的 API key 输入。凭证以明文保存在 `~/.pp/agent/agent.db`，目录权限为 `0700`、数据库文件为 `0600`，不提供系统钥匙串或加密保证。发现的订阅模型仍单独保存到 `~/.pp/agent/models-sub.yml`，该文件保持原有格式。发现失败时保留授权并提供重试，不补造默认模型。升级前请退出所有运行中的 pp：首次启动时会把 `settings.yml` 的旧偏好字段和 `auth.yml` 一次性导入 `agent.db`，随后从 YAML 中移除授权及这些字段。

登录后可使用 `/model`（别名 `/models`）选模型，无需重启。空闲会话立即切换；运行中则等当前回复与整批工具结果完整提交后自动切换。它重新读取两个模型文件，同名 `provider/model` 以 `models.yml` 为准。`/logout` 从 `agent.db` 删除目标服务商凭证，并删除其订阅模型。授权命令仅支持终端界面，不再提供 `pp auth` 参数入口，也不读取或迁移旧 `auth.json`。Kimi／GLM 当前使用非思考模式。详见[订阅认证](docs/guide.md#订阅认证)。

使用普通 API key 时，按以下方式配置。

创建 `~/.pp/agent/models.yml`，替换密钥和实际模型标识：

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

- `protocol`：`response` 使用响应接口（默认）；`completion` 使用聊天补全接口。
- `base_url`：填写供应商的接口根地址，程序按协议追加端点，不自动补 `/v1`。
- 支持多个供应商与模型；未设置默认模型时，使用文件中的第一个模型。
- 可在 `models.yml` 的 `provider_transport.<供应商 ID>` 下设置 `websocket: true` 开启 Responses 增量续传，或用 `max_request_bytes` 限制普通请求体大小。两项均默认关闭，也适用于订阅模型。详见[供应商传输设置](docs/guide.md#供应商传输设置)。

<details>
<summary><strong>可选：应用设置、多模型与思考档位</strong></summary>

创建 `~/.pp/agent/settings.yml`；省略此文件即可使用默认设置（也可在终端界面通过 `/setting` 或 `/config` 可视化修改常用配置）。默认模型、思考档位、收藏和七个模型 Role 由终端界面管理（`/model`、`/effort` 菜单的保存快捷键、Ctrl + F、`/agents` 或 `/setting roles`），保存在 `~/.pp/agent/agent.db`，不再写入 YAML；其余设置仍为 `settings.yml` 中的声明式 YAML。

```yaml
edit: replace
auto_compact: true
auto_compact_threshold_percent: 80
tui:
  theme: default      # default | tokyonight | catppuccin | dracula | nord | gruvbox | solarized-light | onedark | solarized-dark | monokai | rose-pine | rose-pine-dawn | kanagawa | everforest | gruvbox-light | catppuccin-latte | github-dark | github-light | ayu-dark | night-owl
  icons: nerd         # nerd | unicode | ascii
  tool_style: classic # classic | rail | slab | badge | hanging | ledger
  desktop_notifications: background # background | always | off
  # editor: nvim                    # 可选外部编辑器命令（如 "code --wait"）；留空按 $VISUAL/$EDITOR/vi 解析
```

任务完成或失败、计划待审阅、`ask` 等待回答或权限请求等待审批时，TUI 可以发送本机桌面通知。默认仅在终端明确报告失焦时提醒。`always` 也覆盖前台和焦点未知的情况，`off` 关闭通知，修改后重启 pp 生效。

macOS 需要在「系统设置 → 通知」中允许发送应用的通知，发送应用可能显示为「脚本编辑器」。Linux 需要桌面会话的通知服务和 `notify-send`（Ubuntu 安装 `libnotify-bin`，Fedora 安装 `libnotify`）。使用 tmux 时，启用 `set -g focus-events on` 后重新连接客户端。

模型请求不限制总耗时。`request_timeout_seconds` 默认 300 秒，限制建连及连续无数据的闲置等待；收到正文、思考或 SSE 心跳后重新计时，已有显式配置值仍生效。

在 `/setting general` 的 **Context & Model** 分类中，可以设置 `wait` 期间的提示词缓存保活开关、刷新间隔、前缀最少 token 数及探测次数上限。修改保存到 `settings.yml` 的 `cache_keepalive` 小节，重启 pp 后生效。

自动压缩仅在模型显式配置 `context_window` 时启用。思考档位须与供应商实际能力匹配，可在模型配置中使用 `thinking.efforts` 和 `thinking.defaultLevel` 限定可选档位与默认值。

完整示例与校验规则见[配置指南](docs/guide.md#配置)。模型与应用设置只从 `~/.pp/agent/` 加载，不读取项目同名文件或供应商环境变量；[系统提示词](docs/guide.md#系统提示词)也可从启动目录的 `.pp/` 加载。

</details>

### 3. 启动

```sh
# 使用 models.yml 时限制文件权限
chmod 600 ~/.pp/agent/models.yml
./target/release/pp
```

标准输入和输出均为终端时自动进入终端界面，否则使用行模式。将构建产物放入命令搜索路径后，可直接使用下文的 `pp`。

```sh
# 启动时发送第一个问题，回答后可以继续追问
pp "这个项目的目录是怎么组织的？"
# 执行一次任务后退出
pp -p '阅读当前项目并说明结构，不修改文件。'
# 通过 stdin 传入或追加上下文
git diff | pp -p '检查这段改动是否存在缺陷。'
# 非交互恢复指定会话，或直接续跑最近会话
pp -p -r <SESSION_ID> '总结刚才的改动。'
pp -p -c '顺便检查边界条件。'
# 自动化护栏组合：切工作目录、无持久化运行、轮次/超时上限、Bash 前缀白名单与禁止规则、Schema 校验及结果落盘
pp -C /path/to/repo -p --ephemeral --max-turns 5 --timeout 2m --effort high --no-hooks \
  --allowed-tools 'Read,Grep,Bash(git status:*),Bash(cargo nextest run:*)' --disallowed-tools 'Bash(cargo publish:*)' \
  --output-schema '{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]}' \
  -o summary.json --mode stream-json '运行 cargo nextest run --locked --workspace 并汇报状态。'
printf '说明当前项目的构建方式\n' | pp
# 模型简写：本次运行用模糊匹配的 provider/model[:effort]（同档收藏优先，省略档位时用模型默认档），并启动即执行一条斜杠命令
pp --model deepseek/deepseek-flash:high /commit
# 启动斜杠命令之后的连字符参数归该命令所有，不由 pp 解析
pp /stats --host 127.0.0.1 --port 0 --no-open
```

首个位置参数匹配 `stats`、`gc`、`init-config`、`plugins` 或别名 `plugin` 时，运行对应子命令。`--yolo` 可放在子命令名前或紧跟其后，子命令会忽略该选项。其他 Agent 启动选项放在子命令名前会报用法错误。要把子命令名当作提示词发送，交互模式可用 `pp -- stats`，单次任务可用 `pp -p stats`。

非交互 `-p` 模式默认仅开放只读工具（`Read, Grep, Glob`）、禁用子 Agent，并自动读取管道 stdin（存在显式 prompt 时追加在其后）。可通过 `--allowed-tools`（兼容别名 `--allowed_tools`，支持逗号分隔工具名、`mcp__*`、`*`、开启子 Agent 的 `Task`，以及基于 AST 校验每个叶子命令的 `Bash(prefix:*)` / `Bash(exact)` 规则）扩展能力并在本次运行免交互审批放行，也可通过 `--disallowed-tools`（别名 `--disallowed_tools`）叠加禁用工具或特定 `Bash(...)` 命令。`--mode stream-json` 将事件流（从 `init` 到终态 `result`，失败时同样写一条 `status: "error"` 的终态记录）实时输出到 `stdout`，日志与报错走 `stderr`；`--mode json` 仅在结束时向 `stdout` 输出单条终态 `result` JSON 对象。

2 期非交互参数：`-C`/`--cd <DIR>` 在启动前切换工作目录（`-o` 与 `--output-schema` 文件路径仍按调用方目录解析）；`--ephemeral`（别名 `--no-session-persistence`）内存运行不落盘、不加锁（配合 `-r`/`-c` 时只读恢复）；`--max-turns <N>` 限制最大模型轮次；`--timeout <DURATION>` 与 `SIGINT`/`SIGTERM` 触发优雅取消并回收子进程；`--output-schema` 校验最终输出 JSON（最多自动纠错重试 2 次）；`-o`/`--output-file` 在成功后原子写入最终助手正文；`--effort` 临时覆盖思考档位；`--no-hooks` 跳过生命周期 Hooks。退出码约定：`0` 成功、`1` 运行期错误、`2` CLI 用法错误、`3` 超出 `--max-turns`、`124` `--timeout` 超时、`130` `SIGINT`、`143` `SIGTERM`。

> **权限与数据** · 启动默认使用 **Manual**（`manual`，仅自动读取工作区，写入需审批），且默认禁用出站网络（`network = false`）。权限预设不再写入 `settings.yml`，可通过 `--permission-mode <plan|manual|acceptEdits|auto|fullAccess>` 或 `pp --yolo` 在本次启动覆盖。`plan` 对应 Plan 模式（读取工作区、仅允许写入 `~/.pp/plans/`，仅交互 TUI 可用）；`acceptEdits` 允许工作区读写与沙盒内执行；`auto` 在工作区读写之外，对受保护目录、越界读写或联网先交由 `REVIEW` 角色独立模型判定 `pass`/`deny`，`deny` 或出错回落到人工审批弹窗；`fullAccess`（仅当启动传入 `--yolo` 或 `--permission-mode fullAccess` 时解锁）不拦截读写，交由系统用户权限兜底。Bash 规则默认精确匹配到完整参数/文件（可用 `--prefix` 指定前缀），全局规则以 Codex 风格保存在 `~/.pp/agent/permission.toml`。TUI 底栏用颜色标明档位，按 `Shift + Tab` 按 `manual -> acceptEdits -> auto (-> fullAccess 仅启动解锁时) -> plan -> manual` 循环切换，也可通过 `/permissions` 查看状态。模型配置中的接口密钥以明文保存，会话与统计可能包含源码和对话。[查看完整权限说明 →](docs/guide.md#工具执行与权限)

## 日常使用

主聊天 TUI 支持 `@文件`、`@目录/` 和 `@图片路径`。`Ctrl + V` 可粘贴截图或文本，拖入／粘贴纯图片路径也可附图；图片显示为不可拆分的“图标 + #编号”，上方提供缩略图及悬停大图预览，支持整体删除、撤销和持久输入历史召回。加载后的图片使用固定快照；终端不支持图形协议时降级为字符色块。详见[输入指南](docs/guide.md#常用命令与快捷键)。

终端界面进入模型选择后清空主输入框，自动聚焦列表上方的独立搜索框。模型面板作为浮层紧贴主输入框顶部向上展开，覆盖 TODO 等内容而不改变底层布局，关闭后恢复显示。面板打开时按模型总数确定高度，后续筛选保持高度不变；整个面板最多 15 行（搜索框 3 行、列表最多 11 行、提示 1 行），超过后可通过方向键、翻页键或面板内滚轮滚动，并显示滚动条。搜索支持输入即筛选，忽略大小写并匹配 `provider/model` 或实际模型名的任意片段。Ctrl + F 收藏／取消收藏高亮模型，收藏项显示纯金黄色 Nerd Font 实心星标 `` 并始终排在其他模型之前；每组内按使用次数从多到少排列，次数相同时保持模型目录顺序。次数统计自升级以来实际尝试发送的逻辑模型 API 请求：同一请求的建连重试只计一次，打开面板或切换模型不计。收藏与次数保存在 `~/.pp/agent/agent.db`，重启后保留。Ctrl + S 保存默认模型。选中支持多个思考档位的模型后按 Enter 会进入 effort 选择步骤（按 Esc 返回模型列表）；若该模型仅支持单一 effort，则自动跳过选择并直接生效。无匹配结果时显示提示，Enter、Tab 不执行操作。

`/help` 查看完整帮助，`/tips` 查看操作提示。以下斜杠命令在交互模式使用；`-p` 中的内容始终作为普通提示词发送。

主输入框可编辑时，补全始终可用，包括模型输出、上下文压缩、取消收尾和模型切换期间。斜杠命令、已支持的参数和文件引用均可补全，补全不会发送草稿。Esc 收起候选后可用 Tab 重新唤起。Tab 在只有一个候选时补全完整值，有多个候选时只延长共同前缀；要求空闲的命令仍须等任务结束后才能执行。Markdown 解析、语法高亮与正文排版在后台线程完成，样式就绪前可能短暂显示纯文本预览。切换模型保留已提交上下文，不取消当前请求、不重复已完成任务，也不重启后台工作；历史内容无法兼容目标协议时拒绝切换并保留当前模型。

通过 `/agents`（或 `/setting roles`）保存模型与思考档位后，绑定该角色的子 Agent 会在各自的下一次请求前应用最新配置。自定义角色使用派发时选定的模型与 thinking。禁用或清除角色后，正在运行的子 Agent 沿用最后一次应用的模型。角色变更在当前 pp 进程内生效。只改 effort 会保留请求前缀，改 model 会让绑定该角色的会话重新建立前缀缓存。

全部 13 个 `/test-*` 命令在 dev/test 构建中使用内嵌、仅监听 loopback 的 Mock AI Server，由 `#[cfg(debug_assertions)]` 编译隔离，与 `debug` 设置无关。命令通过编译内嵌 JSON 脚本驱动真实 Responses client、Agent、工具和子 Agent，不依赖真实 provider 或用户模型 Role；空 HOME、无 models 或无效配置 YAML 也能运行。每个场景使用全新的系统临时 workspace/config/sessions/locks 目录，不改变正常会话、模型、Role、cwd 或真实统计。预期工具失败继续，取消、初始化或清理失败则中止。

`/test-tools` 顺序运行 read → write → edit-replace → edit-hashline → rg → glob → bash → bash-task → wait → todo → ask，每场 fresh Agent；不串联 `/test-task` 或 `/test-ui`。TUI 在 Execute 模式、无 active/pending 输入时允许 Ready 和 Unavailable 启动；Esc 取消并保留运行中编辑的草稿，结束后恢复正常展示。`/test-ask` 使用真实 TUI 答题，CLI 非交互错误作为预期结果继续。release 不注册这些命令，也不启动 mock listener：行模式静默忽略未知命令，TUI 保留草稿，帮助和补全不列出这些名字。

| 命令 | 用途 |
| --- | --- |
| `/setting [general\|roles\|themes\|skills\|hooks]` | 打开统一设置面板（菜单显示 `/setting (config)`，标题下方排列带图标的 `General · Roles · Themes · Skills · Hooks` 页签，选中页签高亮，支持 `←/→` 与顶部点击切换，`/config` 和 `/settings` 为别名）。左栏列出分组，`General` 右栏连续展示设置，各组标题带下划线，设置项缩进，名称与值分列对齐。打开或切换到任一页签时，若左栏可见，焦点会落在第一项。 |
| `/setup` | 打开全屏外观设置向导，依次预览图标风格、配色主题和工具卡片，确认后一次保存三项。 |
| `/agents`、`/tasks` | 打开模型角色设置页，或打开 Agent Hub（也可用 `⌥ + A / Alt + A`） |
| `/stats [--host IP] [--port PORT] [--no-open]` | 打开本地统计页面，复用 `pp stats` 的服务 |
| `/themes [nerd\|unicode\|ascii] [THEME] [TOOL_STYLE]` | 打开设置面板的 Themes 页（`nerd` / `unicode` / `ascii` 图标风格、20 套配色主题与 7 套工具卡片风格 `classic` / `classic2` / `rail` / `slab` / `badge` / `hanging` / `ledger` 独立选择、预览和保存），或直接传参应用并保存到 `settings.yml`（`/theme` 别名）。`classic` 和 `classic2` 按工具区分卡片配色，标题图标与名称分别配色。 |
| `/model`（`/models`）、`/effort` | 切换模型与思考档位，保留历史 |
| `/init` | 创建或更新当前项目的 `AGENTS.md` |
| `/simplify [focus]` | 从复用、质量与效率三个视角审查当前变更代码（`task` 可用时并行派发三个只读子 Agent）并直接应用高置信度简化修复 |
| `/plan [prompt]` | 切换 Plan 模式待命，可查看当前计划（支持 `Ctrl + G` 调用外部编辑器编辑）或附带任务立即发送，批准后执行（仅终端界面） |
| `/plan-list` | 管理已保存计划：预览、继续规划、执行、重命名、删除（仅终端界面） |
| `/test-task` | 仅 dev/test：三个真实 FAST／SLOW／REVIEW 子 Agent 使用独立本地 mock lane，不需要用户 Role 或真实 provider |
| `/test-tools`、`/test-read`、`/test-edit`、`/test-rg`、`/test-glob`、`/test-bash`、`/test-bash-task`、`/test-wait`、`/test-todo`、`/test-ask` | 仅 dev/test：运行全部或单个隔离真实工具场景；edit 覆盖 replace/hashline，ask 在 TUI 中答题 |
| `/test-eval-py`、`/test-eval-js` | 仅 dev/test：隔离 Python / JavaScript `eval` 场景，演练流式 stdout/stderr、持久状态、嵌套工具桥、预期异常与 `reset: true` 恢复 |
| `/test-web-search [--provider PROVIDER] [QUERY]` | 按 `webSearch` 配置或指定引擎发起真实搜索，无需调用大模型。无参数时依次运行两条示例查询：限定到 `news.ycombinator.com`（`auto` 优先尝试 Hacker News）与 `github.com`。仅 dev/test 构建可用。 |
| `/test-permission` | 在空闲 TUI 中预览权限审批卡片，无需模型配置。按 Enter 或 Esc 关闭预览。仅 dev/test 构建可用。 |
| `/test-write` | 仅 dev/test：12.5 mock token/s 的打字机回复；24/28 行正文以 240 mock token/s 写入 `/tmp/pp-test-write/demo.txt`，写入卡片可见尾部滚动；随后越界失败，最后用 bash 工具删除 |
| `/test-ui` | 仅 dev/test：以 12.5 mock token/s 输出原生 Responses SSE 思考与 Markdown／代码分片 |
| `/mcp [list\|enable <name>\|disable <name>\|reconnect <name>\|reload\|help]` | 查看和管理 MCP 服务，无需重启 |
| `/hooks [list\|enable ID\|disable ID]` | 在 TUI 直达设置的 Hooks 页，在行模式列出 Hook。用 Enter、空格或带编号的命令启停用户级和项目级 Hook。插件 Hook 由 `/plugins` 管理。 |
| `/permissions [plan\|manual\|acceptEdits\|auto\|fullAccess\|rules\|allow\|prompt\|deny\|revoke]` | 查看或切换本次进程的权限模式，或管理 Codex 风格 `~/.pp/agent/permission.toml` 中保存的全局授权 |
| `/sandbox [auto\|workspace-write\|read-only\|off]` | 查看当前沙盒状态，或在本次会话内临时覆盖沙盒模式 |
| `/compact [focus]`、`/new`（`/clear`） | 压缩较早上下文（支持可选保留焦点说明），或开始新会话 |
| `/btw <question>` | 基于当前上下文发起旁路提问，不写入主会话历史 |
| `/copy [code]` | 将最近一条助手回复或其中的代码块复制到剪贴板（仅终端界面） |
| `/rename [name]` | 查看或设置当前会话的自定义名称 |
| `/context` | 在独立 TUI 面板中以 25×16 占比网格与 10 项分类（`System Prompt`、`Instruction Files`、`Skills`、`Built-in Tools`、`Custom Tools`、`User / Developer Messages`、`Assistant Messages`、`Assistant Thinking`、`Tool Calls`、`Tool Output`）加 `Auto-Compact Buffer`／`Free Space` 展示上下文占用，支持原地展开子项查看详情（别名 `/ctx`）；空会话及主任务运行中均可打开，按 `r` 刷新 |
| `/resume`、`/tree` | 恢复会话，或回退当前历史（仅终端界面） |
| `/skills`、`/quit`（`/exit`） | 管理技能，或退出 |

输入 `!命令` 可在项目目录运行本地非交互 bash；输出仅在当前界面显示，不发送给模型，也不写入会话历史。需要有效的 Agent 配置和 Execute 模式；命令遵循当前 `bash` 沙盒策略（沙盒关闭时以当前用户权限运行），每次启动独立 shell。终端界面中，首个 `!` 进入 shell 模式且不显示在输入框中，后续 `!` 保留为命令正文。编辑时按 Esc 退出 shell 模式，空输入框按 Backspace 也可退出；命令运行时按 Esc 取消，等待清理完成后再继续。

<details>
<summary><strong>终端界面常用快捷键</strong></summary>

| 操作 | macOS | Linux |
| --- | --- | --- |
| 发送／运行中补充需求 | Enter | Enter |
| 排队为独立后续任务 | ⌥ + Enter | Alt + Enter |
| 换行 | Shift + Enter / Ctrl + J | Shift + Enter / Ctrl + J |
| 模型菜单 | ⌥ + P | Ctrl + P |
| 打开／关闭 Agent Hub | ⌥ + A | Alt + A |
| 收藏／取消收藏高亮模型 | Ctrl + F | Ctrl + F |
| 循环权限模式 | Shift + Tab | Shift + Tab |
| 循环思考档位 | F2 | F2 |
| 展开／折叠工具输出 | Ctrl + O | Ctrl + O |
| 展开／收起固定 TODO 区 | ⌥ + T | Ctrl + T |
| 翻页浏览展开的 TODO 区 | ⌥ + PgUp/PgDn | Ctrl + PgUp/PgDn |
| 查看待处理输入 | ⌥ + Q | Ctrl + Q |
| 恢复暂停队列 | ⌥ + R | Ctrl + R |
| 取消当前任务 | Esc | Esc |
| 退出 | Ctrl + C | Ctrl + C |

`@` 打开项目文件路径补全。空闲且输入为空时，双击 Esc 打开会话树；回退历史不会回滚文件。输入框中 `Shift + Enter` 换行，并优先于补全菜单、待处理列表和发送；`Ctrl + J` 在任何位置换行。pp 启动时同时请求 Kitty 键盘协议与 xterm `modifyOtherKeys` mode 2，并把 tmux 默认的 `CSI 27;mod;code~` 编码翻译成 CSI-u；忽略这些请求的终端退化为 `Ctrl + J`。tmux 内需 `set -s extended-keys on`，外层终端 terminfo 未定义 `Eneks`（Ghostty）时再加 `set -as terminal-overrides 'xterm*:Eneks=\E[>1u'`；iTerm2 需保持 *Apps can change how keys are reported* 开启。[完整交互说明 →](docs/guide.md#终端交互)

`read` 仅接受 `path`，支持本地文本、图片、静态网页和已启用的 `skill://` 资源。系统在技能名称、说明和 URI 旁附加选择规则，自定义基础提示词也会保留：按任务及具体子任务主动匹配，在其他任务工具前读取适用技能，成功读取后简短说明用途。执行已批准计划也适用；选择仍由模型完成，正文不自动注入。裸技能 URI 读取完整 `SKILL.md`，追加 `/<path>` 访问资源，`/.` 列出目录。技能文本不受普通文本限额限制，结果带 `path` 和 `base_dir`，显式选择器仍生效。范围直接写入路径：`src/main.rs:20-60`、`notes.md:-30`、`file.rs:5-10,20-30`，严格读取指定行，截断后使用 `next_path` 续读。`:raw` 去掉前缀，网页则返回原始响应正文。PNG／JPEG／WebP／GIF 图片作为真实视觉输入发给模型，工具输出只显示元信息；恢复会话和切换协议保留图片。网页提取静态 HTML 正文，不执行 JavaScript，支持取消和有界会话缓存。[读取行为和限制 →](docs/guide.md#工具执行与权限)

`rg` 在进程内搜索本地文件，支持正则、路径 glob、文件行范围和按文件分页。Execute、Plan 和 Review 共用 `pattern`、`path`、`case`、`-i`、`gitignore`、`skip`、`context`、`-C`、`-A`、`-B`、`output_mode`、`max_output_tokens`、`head_limit`，以及 rg 风格的 `-F`、`-w`、`-t`、`-g`、`glob`、`max_count` 参数。`-i: true` 等价于 `case: false`，含义冲突时拒绝调用。布尔参数 `-n` 用于兼容 ripgrep 调用习惯，可以省略，正文始终带行号。`context` 与 `-C` 设置双侧上下文，两者不同值时报错；`-A`／`-B` 分别覆盖后文／前文，支持零行。未指定的侧使用 `settings.yml` 中的配置，默认 `rg: {contextBefore: 1, contextAfter: 3}`。

参数在校验前先归一化，以吸收模型常见的写法偏差：丢弃 `null` 值；`"true"`／`"false"` 与数字字符串还原为布尔／数字；不带短横线的开关（`A`、`C`、`i`、`t`、`g` 等）与别名（`type`、`ignore_case`／`case_insensitive`、`mode`、`offset` → `skip`、`max_tokens`，以及 `head`／`limit`／`max_lines`／`max_results` → `head_limit`）映射到规范名；`-c`／`-l` 分别选择 `count`／`files_with_matches`。别名取值冲突时拒绝调用；未知键被忽略，并通过提示与 `details.ignoredArguments` 告知。`head_limit` 在 `content` 模式限制输出行数（其余模式限制条目数，并给出精确的续页 `skip`），`0` 表示不限制，截断时设置 `details.headLimitReached`。所有指定路径都不存在时，错误信息会给出工作区内同名文件的候选。

`-F: true` 按字面量匹配元字符，跳过宽松编译链与 PCRE2 回退；此时 `\n` 是反斜杠加 n，只有真实换行才启用多行匹配。`-w: true` 要求整词匹配，可与 `-F` 组合。`-t` 接受文件类型或类型数组（`!name` 表示排除，`all` 合法，未知名报错），`-g`（无短横线别名 `glob`）接受 override glob 或数组（`!` 前缀表示排除，优先于 ignore 文件，不含 `/` 的模式匹配任意层级文件名）；两者只过滤目录遍历，`path` 中显式给出的文件始终被搜索。`max_count` 按文件限制匹配数（对齐 `rg -m`），`0` 不执行搜索并返回 `No matches found` 与 `details.fileCount: 0`。

TUI 中显示为 **Grep**，工具标识为 `rg`。`settings.yml` 使用顶层 `rg:` 键（旧 `grep:` 键会在严格解析下失败），`tools.permission` 的键同样使用 `rg`。

`max_output_tokens` 可选，接受正整数；省略或设为 `null` 保持默认行为。预算覆盖 `content` 正文及提示，沿用每三个 JSON 编码字节估算一个 token 的规则，不包含结构化元数据，因此不是供应商精确 token 数或整个结果的大小上限。三种输出模式仍保留 50 KiB 硬上限。预算不足时按完整渲染行停止，设置 `details.tokenLimitReached` 与 `details.truncated`；极小预算可能返回空正文，应检查元数据。计数总量仍保存在元数据中，Hashline 仅授予实际返回的完整源代码行编辑资格。例如：`rg({"pattern":"Barrier","path":"src","max_output_tokens":2000})`。

`output_mode` 默认 `content`，返回正文；`files_with_matches` 只返回路径；`count` 返回各文件计数与所有已搜索文件的总计。单行模式按命中行计数，多行模式按不重叠的匹配计数。上下文参数仅影响 `content`。所有模式保留 `skip` 按文件分页；计数总计包含当前页之外的文件，不受正文匹配条数上限限制，但仍遵守扫描范围限制，`details.countComplete: false` 表示统计不完整。仅 `content` 创建或更新 Hashline 编辑快照，路径与计数模式保留已有快照且不新增已读行。

`glob` 在 Execute、Plan 和 Review 中查找本地路径，接受必填匹配表达式 `pattern`、可选搜索目录 `path`（默认当前工作目录），以及 `hidden`、`gitignore` 和 `limit`；例如 `glob({"pattern":"**/*.rs","path":"src"})`。`path` 仅接受单个字面目录，不再承载 glob 或多个搜索范围；默认包含隐藏文件并遵守忽略规则。裸 `*.rs` 递归查找，`src/*.rs` 只查找直接子项。结果按修改时间排序，最多返回 200 个路径和 50 KiB；五秒协作式扫描超时或结果截断时应缩小目录。取消与超时在文件系统操作之间检查。`glob` 只读，启用沙盒后会跳过被沙盒拒读的凭据路径。

`web_search` 提供内置的无密钥纯 HTTP 公网检索能力（在 Execute、Plan、Review 与只读子 Agent 均可用），无需挂载 Exa 等 MCP，也不消耗模型或订阅额度。`auto` 模式下，`site:news.ycombinator.com` 查询优先走 Hacker News（Algolia），配置了 `webSearch.searxng` 时优先走自建 SearXNG，默认兜底使用 `public` 并发聚合 Startpage 与 DuckDuckGo（5 秒软超时早退、按共识度与排名去重合并）。查询支持 `site:`/`-site:`、`after:`/`before:`、`inurl:`、`intitle:`、`filetype:`、引号短语、`-term`、`OR`，以及可选 `recency`（`day`/`week`/`month`/`year`）、`limit`（1–30）与 `provider`。沙盒禁网（`tools.sandbox.network: false`）时拒绝外部联网引擎（macOS 下仍放行回环地址的本地 SearXNG，Linux bubblewrap 全隔离）。可在 `~/.pp/agent/settings.yml` 的 `webSearch` 小节配置 `enabled`、`provider`、`keyless`、`timeoutSeconds` 与 `searxng`，或在 `/setting` 面板直接调整常用开关。

TODO 区固定在输入框正上方，使用灰色树形连线，不再绘制底部封口线；标题显示进度与展开／收起快捷键，窄窗口优先精简状态文字以保留快捷键。收起时保留可见任务的阶段行，空间允许便显示连续三项，进行项尽量居中，清单首尾用相邻项补齐；不足三项时全部显示。待办为灰色，进行中为亮黄色加粗，完成项保持绿色、仅勾选而不划线；选择框加宽为三列 `[ ]`／`[]`，阻塞项使用金色 `[!]`。展开后阶段与任务通过树枝相连，进行中阶段为亮黄色，已完成阶段为绿色，换行正文与任务文字对齐。macOS 使用 ⌥ + T、其他平台使用 Ctrl + T 原位向上展开，最多占终端高度的三分之一；展开和状态更新时尽量将当前任务滚动至中部，在清单内使用滚轮或同一功能修饰键配合 PgUp/PgDn 翻页。全部完成后保留用户选择的展开状态，收起时仍显示最后三项及绿色  Complete 标题；含放弃项时显示 Closed。小窗口按可用空间显示任务，空清单不占空间。完整清单仅在固定区展示，对话历史保留操作状态和错误；Ctrl + O 不控制 TODO。恢复和树跳转按最终任务状态重建固定区，并默认收起。

项目指令按目录范围生效：首个请求自动携带最近 Git 工作树根到启动目录的 `AGENTS.md` 规则链；其他目录规则由本地 `read/edit/write` 按访问目标加载，并交给下一轮请求。本地 `edit/write` 要求当前适用规则已包含在生成调用的请求中，否则暂停批次，让模型收到规则后重新决策。外部 Git 项目保持独立范围，已有写入权限不变；Bash 和 MCP 不属于这项检查。[分层 AGENTS.md →](docs/guide.md#项目级-agentsmd)

工具预览采用 [Oh My Pi](https://github.com/can1357/oh-my-pi/tree/0b5c27ab24719c86a5986b95ee55f4e75bc1aaa0) 的 ANSI 显示规则。普通 read 始终仅显示本地生成的路径／范围摘要，采用深灰紫背景、白色圆点与 Read 标题、灰色计数和树形连线、金黄色路径；分组中的成功项省略 `ok` 后缀。read 在行模式、Ctrl + O 展开和会话树等所有视图中均隐藏正文；旧配置 `read.toolResultPreview` 仍可解析，但不再影响展示。自动加载的 `AGENTS.md` 与 `skill://` 读取使用相同的摘要和分组机制。未变化的项目指令每会话展示一次，内容变化后追加新卡片；恢复按日志重建摘要，不为展示重读文件。技能发现摘要不算正文加载卡片。Ctrl + O 全局切换 read 和 ask 之外的已有及后续工具输出，并通知当前状态。搜索预览按列宽截断长行，shell 输出保留有限的屏幕尾部，各类工具使用独立额度；展开后的 rg 和文件列表仍按列宽截断，MCP 文本仍限制为 12 行。这些显示限制不改变模型接收的结果，会话树预览保持完整，read 正文和 TODO 清单除外。普通对话使用主屏幕，已结束内容随运行逐步提交到原生滚动历史，保留提交时的显示状态；退出只补交未提交内容，不重放整个会话，也不自动展开工具。翻历史、Ctrl + O 和各类面板临时使用备用屏幕，Esc 返回对话。`/new` 成功后清理屏幕与原生滚动历史；恢复会话和树回退按有效历史重建。[各工具预览额度 →](docs/guide.md#工具输出折叠)

配置 `edit: hashline` 后，本地 read 返回 `[path#TAG]` 文件版本头和 `N:text` 行号正文；通过 `edit({"input":"…"})` 提交单文件的 PUT 替换／插入或 CUT 删除。只能编辑已显示行，快照缺失或版本过期时必须重新读取；每次 edit 或 write 成功后该文件快照失效。默认 replace 模式保持不变。


</details>

会话自动保存在 `~/.pp/agent/sessions/`。`pp -r` 在终端界面直接打开会话选择面板；传入完整标识则跳过面板直接恢复，或打开本地统计页面：

```sh
pp -r [SESSION_ID]
pp stats
```

在交互会话中，输入 `/stats` 可在后台启动同一统计服务并打开浏览器，支持 `--host`、`--port` 和 `--no-open`。重复执行相同命令会复用服务，改变参数则重启服务；退出 pp 时服务随之停止。此命令无需模型配置。

`pp stats` 在交互终端自动使用默认浏览器打开统计页面，默认地址为 [127.0.0.1:3848](http://127.0.0.1:3848)；管道或非终端环境（脚本、CI、agent shell）只打印网址，不打开浏览器。使用 `pp stats --no-open` 可仅启动服务。需要局域网访问时，通过 `pp stats --host 192.168.1.20` 显式绑定本机局域网地址，并将示例地址替换为实际地址。服务没有认证，能够访问该地址的用户均可读取统计与请求详情，请仅在可信网络中使用。无需模型配置，运行时无需 Node 或 CDN。顶部 Style 下拉框显示当前风格，可直接选择 `default`、`modern`、`folio` 或 `cyberpunk`。选择会保存到 `~/.pp/agent/settings.yml` 的 `stats.style`；`modern` 提供独立的 Precision Telemetry 风格（支持浅色与深色主题、层次化卡片与协调的图表色板）。`folio` 采用报刊式排版，提供横向导航、分栏摘要和 Token 构成环图，支持浅色和深色主题。`cyberpunk` 采用霓虹天际线和紧凑侧栏，点击总览中的请求数、Token 数或费用可查看对应趋势。当前 session 通过 `~/.pp/run/sessions/SESSION_ID.lock` 由一个 pp 实例持续独占，包括等待输入期间。`pp gc [天数]` 按会话日志的最后修改时间清理超过指定天数（默认 90 天）的会话，跳过正在使用的会话，删除过期会话的子 Agent 记录、工具资源、搜索条目和关联统计，并同步将未过期且未持锁的按行压缩会话及子 Agent 日志重压为整体单帧压缩格式（保留原修改时间）。命令也清理过期日志、统计记录和闲置锁文件。详见[清理过期数据](docs/guide.md#清理过期数据)。

`/resume` 采用单行紧凑列表，显示相对时间与固定配色标题，使用交替底色和整行蓝色选中。Ctrl + P 置顶或取消置顶所选会话；当前搜索和目录范围内，置顶项始终在前，两组内部均按最近更新时间排序。置顶状态保存在 `history.db`，重启或重建会话索引后保留。

所有项目共用一份终端输入历史，`~/.pp/agent/history.db` 仅保留最近 200 条输入原文。在其他目录重启后也可按 ↑ 召回。首次升级时，各项目的旧记录合并后只保留最近 200 条。授权面板的输入不会写入历史。会话日志保存在 `~/.pp/agent/sessions/<ID>.zst`，支持运行期按行成帧、经 `pp gc` 整体压缩成单帧以及恢复后继续按行追加的混合 Zstandard 流，每条逻辑记录解码为以换行结尾的 JSONL 行。`/resume` 检索标题、预览、标识、路径以及会话日志中的全部 user prompt（包括不在当前 leaf 的旧分支），所有词按字面同时命中，短中文词也可直接搜索。会话索引可由日志重建，但输入原文不能：切勿删除 `history.db` 来修复索引，否则会永久丢失可回忆的输入和会话置顶状态。行模式与 `-p` 的 prompt 可从日志检索，但不会写成终端界面输入历史。详见[会话持久化与恢复](docs/guide.md#会话持久化与恢复)。新会话日志将流式展示合并为终态快照；强制终止可能丢失本轮未提交正文，已提交批次和正常错误／取消快照仍可恢复。旧二进制可能无法读取新保存的会话。

**会话历史保留范围**　手动和自动压缩共用同一会话 ID。首次成功压缩只追加快照。此后每次成功压缩都会重写会话日志，保留从上一次压缩结束到本次压缩之间的对话，以及本次压缩后的内容。更早的消息无法再通过 `/resume` 或 `/tree` 找回。旧日志从首次带压缩标记的快照开始计数。

## 扩展能力

输入 `/agents` 配置模型和 effort。主 Agent 用 DEFAULT 和 PLAN 分别选择启动模型和规划模型，计划审阅采用已启用的 REVIEW。派发子 Agent 时，每个任务都必须显式传入 `role`，可选已启用的 `fast`、`slow`、`vision`、`review`、`explorer` 或已加载的自定义名称。旧调用中的 `agent` 改为 `role`。缺失、未知或停用的角色会使整批任务在启动前被拒绝。`role: "review"` 用于只读审查，`role: "explorer"` 用于只读快速探索。[配置与使用 →](docs/subagents.md)

每个角色可配置一个 fallback，并独立设置 thinking；主模型和 fallback 可以使用相同模型。在 `/agents` 中用 ↑/↓ 选择主模型或备用行，Enter 选模，`f` 设置备用，`x` 清除当前行，`t`（兼容 `e`）调整 thinking。清空主模型会禁用角色并保留 fallback；补齐后仍需手动启用。Delete／Backspace 删除整个角色配置。

模型错误（含流中断）从本轮请求的安全消息边界重试，不重复已完成的工具。每个模型均受 `rate_limit_retry_budget_seconds` 等待预算限制（默认 1022 秒）。重试间隔从 2 秒开始逐次翻倍，最长 512 秒，且不超过剩余预算。如果 `Retry-After` 指定的整数秒数更短，则采用该值（0 表示立即重试），后续仍按尝试次数计算退避时间。对于设置了 fallback 的角色，非最后一个模型最多失败 4 次（含首次，最多重试 3 次）即切换，只有最后一个模型采用默认最多 10 次发送上限，fallback 独立计算额度。预算为 0 时不重试，仍允许发送一次备用请求。取消、本地配置、持久化和清理错误直接停止。备用模型沿用至本任务结束，下一独立任务恢复主模型；手动 `/model` 解除角色 fallback 绑定。失败输出保留可见标记，但不进入有效模型历史。已有角色配置通过事务迁移至 `agent.db` schema v4。


| 扩展 | 入口 | 说明 |
| --- | --- | --- |
| [项目指令](docs/guide.md#项目级-agentsmd) | 祖先链与按需加载的目录 `AGENTS.md` | 刷新范围规则；本地修改前检查生成请求是否已携带规则 |
| [技能](docs/guide.md#技能支持) | `~/.pp/agent/skills/`、`~/.pp/skills/`、`<cwd>/.pp/skills/` | 按需加载 `SKILL.md`，支持通过 `/技能名` 直接调用（`user-invocable: false` 可隐藏），并通过 `/skills` 管理 |
| [插件](docs/guide.md) | `~/.pp/plugins/`、`pp plugins`、`/plugins`、`--no-plugins` | 显式确认或直接放入本地目录以加载第三方兼容插件（打包技能、斜杠命令、子 Agent、Hooks 与 MCP 服务），支持交互式启停联动 |
| [系统提示词](docs/guide.md#系统提示词) | `cwd/.pp/` 或 `~/.pp/agent/` | `SYSTEM.md`／`SYSTEM_TEMPLATE.md` 替换基础指令，`APPEND_SYSTEM.md` 追加正文 |
| [提示词命令](docs/guide.md#markdown-提示词命令) | `~/.pp/agent/commands/*.md`、`<cwd>/.pp/commands/*.md` | 将 Markdown 模板展开为 `/命令 参数` |
| [MCP 工具](docs/guide.md#mcp-工具) | `~/.pp/agent/mcp.json`、`/mcp` | 连接 stdio 与远程 HTTP／SSE 服务，支持 Context7 和 [Exa 搜索与网页读取](docs/guide.md#接入-exa)，Plan 和 Execute 可使用已连接的工具，Review 和只读子 Agent 可按工具授权 |
| [语言服务器](docs/guide.md#lsp-语义导航与修改建议) | `~/.pp/agent/lsp.json`、`settings.yml` 的 `lsp:` | 语义导航、诊断和修改建议；AI 重新读取文件后通过 edit/write/bash 执行 |

## 开发

仓库是按功能拆分的 Cargo workspace，共十三个包（另含仅用于 dev-dependency 的 `pp-test-support`）。根包 `pp` 只保留 `src/main.rs`（启动参数、日志初始化、工作目录恢复、模式分发与退出码）和根 `tests/`，并且是唯一的默认成员；业务实现由以下内部库承载：

| 包 | 职责 |
| --- | --- |
| `pp-core` | 共享契约：取消、上下文、事件、Plan、交互队列、日志、SQLite 打开，以及 Todo／LSP 报告类型 |
| `pp-config` | 设置与模型 YAML、模型目录、认证及认证 HTTP、agent 数据库与技能 |
| `pp-stats` | 请求快照、聚合，以及内嵌资源的统计服务与风格偏好保存 |
| `pp-llm` | 聊天补全与响应接口请求、重试、流式、解析和共享 HTTP 返回类型 |
| `pp-workspace` | 工作区安全保存、diff、图片编码、有界输出/artifact 存储、宿主默认值与共享工具值类型 |
| `pp-mcp` | MCP 客户端（stdio/HTTP/SSE）、配置发现、后台建连、生命周期与工具代理 |
| `pp-lsp` | LSP 注册表、stdio 传输、诊断、保存联动、只读修改预览与 `lsp` 工具 |
| `pp-bash` | 嵌入式 Bash 宿主、进程组监督、后台任务管理、管道阶段失败诊断与 AST 命令展示 |
| `pp-tools` | 同步工具执行器、内置工具、分层项目指令与端口 trait |
| `pp-runtime` | Agent 循环、子 Agent、Hooks 接线、会话与历史、模型控制和提示词 |
| `pp-mock-ai` | 仅 debug 构建启用的本地 Responses mock 服务与内嵌调试场景（`/test-*`） |
| `pp-cli` | 行模式与非交互 CLI、斜杠命令、模板、插件 CLI、快捷键与 tips |
| `pp-tui-render` | TUI 渲染基础层：调色板、Markdown、工具卡片、Transcript、scrollback、终端表面与状态栏 |
| `pp-tui-panels` | TUI 交互面板与弹窗（`ask`、权限、`/tasks`、`/setting`、`/themes`、`/plan`、`/plugins`、`/context`、`/tree` 等） |
| `pp-tui` | TUI 应用主壳、`App` 事件循环、worker 桥接、输入历史、图片探测与桌面通知 |
| `pp`（根包） | 启动组装与根 `cli_agent` 集成测试 |

`cargo run`、`cargo build` 和不带包选择的测试只作用于根默认成员；跨全部 crate 验证须使用 `--workspace`，只验证单个库时使用 `-p <包名>`。

测试使用 cargo-nextest，可用 `cargo install cargo-nextest --locked` 安装。全量测试使用默认档并加上 `--workspace`，覆盖全部四层测试，并发上限为逻辑 CPU 数的一半，向下取整且不低于 1。[安装说明](https://nexte.st/docs/installation/)

```sh
cargo nextest run --locked --workspace context_
cargo nextest run --locked --workspace
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

定向回归与测试边界见[开发与验证](docs/guide.md#开发与验证)。

---

灵感来自 [Pi](https://github.com/badlogic/pi-mono)，模型接口基于 [async-openai](https://github.com/64bit/async-openai)。

## 子 Agent

终端界面在 `tok/s` 前依次显示金色的子 Agent 运行数和灰色的已完成子 Agent 数。完成状态以各子 Agent 最近一次运行为准。各自按数量使用单人、双人或三人图标，数量为零时隐藏。

使用 `/agents` 配置模型角色，`/tasks`（也可用 `⌥ + A / Alt + A`）打开 Agent Hub，查看 Agents、完整 Activity、消耗与独立详情，并追问、取消或恢复任务。支持 Main 批量异步派发、独立上下文、结构化结果及可选 worktree 隔离，子任务沿用父审批规则。运行中子 Agent 数量上限默认 4，可通过 `~/.pp/agent/settings.yml` 或 `/setting` 将 `task.max_concurrency` 配置为 `0`–`32`（TUI 修改即时生效；设为 `0` 时隐藏并禁用 `task` 工具及子 Agent 派发/追问，同时保留历史记录只读查看）；每个 Run 在初始化前获取名额，跨模型请求、工具和等待持续持有，结果收尾结束才释放，未获得名额时保持排队；Main 不占名额。所有 child 均无 `task` 工具和自动委托使用提示，不能递归派发。详见[子 Agent 使用说明](docs/subagents.md)。
