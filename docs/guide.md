# pp 使用指南

[← 返回项目首页](../README.zh-CN.md)

本文包含完整配置、操作方式、权限边界与开发验证说明。首次使用请先阅读首页的[快速开始](../README.zh-CN.md#快速开始)。

## 目录

- 入门：[构建与运行](#构建与运行) · [配置](#配置) · [命令与快捷键](#常用命令与快捷键)
- 交互：[终端交互](#终端交互) · [Plan](#plan仅-tui) · [ask](#ask仅-tui)
- 扩展：[系统提示词](#系统提示词) · [项目指令](#项目级-agentsmd) · [提示词命令](#markdown-提示词命令) · [技能](#技能支持) · [MCP](#mcp-工具)
- 会话：[上下文压缩](#上下文用量与压缩) · [会话树](#会话树与-esc) · [变更与撤销](#最近任务变更与安全撤销) · [保存与恢复](#会话持久化与恢复)
- 运维：[工具权限](#工具执行与权限) · [HTTP 协议](#http-协议) · [请求统计](#请求统计) · [诊断日志](#运行诊断日志) · [数据清理](#清理过期数据)
- 开发：[开发与验证](#开发与验证) · [参考](#参考)

## 构建与运行

需要支持 Rust Edition 2024 的稳定版工具链，支持 macOS/Linux，并要求 `bash` 位于 PATH 中。rg 和 glob 在进程内搜索，无需外部搜索程序；TUI 默认使用 Nerd Font 图标（无 Nerd Font 可通过 `/themes unicode` 或 `ascii` 切换），macOS 的 Option 快捷键需要终端启用 Alt/Meta。

`dev`、`test` 与 `release` 均使用默认 LLVM 后端，不再依赖 Cranelift 或 nightly 专属参数。链接器配置位于 `.cargo/config.toml`，而非 `Cargo.toml` 的 `[profile.*].rustflags`（后者仍为不稳定功能）。macOS ARM64 使用 PATH 中的 `ld64.lld`，需安装与当前 SDK 兼容的版本；Rust 自带 LLD 可能无法识别新版 SDK 的 TAPI 目标。本机已验证 LLD 23.1.5。Linux x86_64 GNU 在 Rust 1.90 及以上版本中默认使用工具链自带 LLD，仍需系统 C 工具链。可用 `cargo build --locked -vv` 查看实际 rustc 参数；若全部显示 `Fresh`，说明本次复用了缓存。

```sh
cargo build --locked
./target/debug/pp --help
./target/debug/pp --version
```

发布构建使用 Cargo 默认的 release 配置，生成 `target/release/pp`：

```sh
cargo build --release --locked
./target/release/pp --help
```

`release` 使用默认的 `opt-level = 3`，不额外启用完整 LTO、单代码生成单元或符号剥离，保留默认 panic 展开行为。

首次使用可以先运行 `pp`，在终端界面通过 `/login` 登录订阅账号，也可以创建 `~/.pp/agent/` 并参照下一节填写 `models.yml`；`settings.yml` 可省略。配置完成后运行：

```sh
./target/debug/pp
./target/debug/pp -p '阅读当前项目并说明结构，不修改文件。'
printf '说明当前项目的构建方式\n' | ./target/debug/pp
```

不带 `-p` 时，标准输入和输出均为终端则进入 TUI，否则进入行模式；`-p` 执行单次任务后退出。下文示例中的 `pp` 指构建产物，可将其放入 PATH，或替换为 `./target/debug/pp`。

## 配置

声明式应用设置保存在 `~/.pp/agent/settings.yml`（可通过 `/setting` 或 `/config` 面板可视化修改常用配置），手动模型保存在 `models.yml`，发现模型保存在 `models-sub.yml`。默认模型、TUI 收藏、七项模型 Role、全局默认 effort、模型请求次数与订阅授权统一保存在 `~/.pp/agent/agent.db`；持久输入历史、会话置顶偏好与会话搜索索引保存在 `~/.pp/agent/history.db`。这两个库由 TUI 菜单、`/effort`、`/agents`、`/login` 和 `/resume` 维护，不通过编辑 YAML 修改。YAML 配置使用块映射、列表和 `#` 注释，启动目录中的同名文件不读取。`models.yml` 内同一供应商的模型共享凭证、接口地址和协议；发现的 Copilot 模型按各自支持的接口选择协议。跨文件同名供应商按完整模型引用合并，保留各模型所属来源的配置。`settings.yml` 可省略；未指定有效默认模型时使用目录中的首个模型。所有设置保存入口都在首次读取前取得同目录 `settings.lock`，持锁完成解析、更新、冲突比较与原子替换，避免跨进程保存互相覆盖。[系统提示词](#系统提示词)独立支持项目 `.pp/` 文件，不改变这些配置的加载规则。

### 本地数据库

`agent.db` 是默认模型、收藏、七项 Role、全局默认 effort、模型请求次数与订阅凭据的唯一权威；`history.db` 保存所有项目共享的最近 200 条输入原文、独立的会话置顶偏好，以及可由会话日志重建的会话目录与全文搜索投影。首次创建时目录权限为 `0700`（已有目录也会收紧到 `0700`），数据库、`-wal`、`-shm` 等附属文件为 `0600`，启用 WAL。打开已有库时拒绝符号链接、非普通文件、组／其他用户可访问的文件（含 `-wal`／`-shm`／`-journal` 附属文件）、损坏内容和高于本版本支持的 schema；这些情况与锁等待超时都会保留原文件并明确报错，绝不当作空库覆盖或自动整库重建。面向用户的错误固定为 `Agent database unavailable.` 或 `History database unavailable.`，不附带 SQL 语句、参数、令牌或正文；偏好保存失败时内存与界面快照保持原值，不伪装成成功。

新版首次启动会在读取任何设置和授权之前执行一次性迁移：严格解析旧 `settings.yml` 的 `default_model`、`favorite_models`、`model_roles`、`think_level` 和旧 `auth.yml` 的全部凭证，导入 `agent.db` 后再从源文件移除这四项并删除旧 `auth.yml`。其余 settings 字段、注释、`models.yml`、`models-sub.yml`、skills 与 MCP 配置保持原样；重复的收藏引用只保留第一次出现的位置。导入和清理都核对源文件的最新内容与身份，发生冲突时保留两端并报错，不覆盖数据库；在清理前崩溃会在重启后继续清理，不会重放导入。迁移完成（ready）后旧 `auth.yml` 即使被放回原处也不会再被读取，登出或删除授权后也不会从旧文件恢复；旧字段同样不会回落到 settings。旧版本 pp 必须在迁移前全部关闭，不支持新旧版本混跑。

登录、登出和令牌刷新都写回 `agent.db` 的授权记录；模型发现结果仍写入 `models-sub.yml` 这一 YAML 缓存，`models.yml` 与手工配置保持不变。凭据在库中以明文保存，只依赖目录与文件权限保护，不提供加密，也不接入系统凭据库。输入历史与派生索引同存于 `history.db`：会话目录行、会话正文索引和 FTS 可由会话日志重建，但原始输入历史与置顶偏好是独立持久数据，重建只清理派生表，绝不能删除整个 `history.db`，否则会永久丢失原始输入和置顶状态。`pp gc` 删除过期会话时会移除对应的目录、正文索引与置顶记录，保留原始输入历史。库损坏或版本过高时保留文件并提示。正常退出会先处理完已排队的输入记录再关闭连接。

### 订阅认证

认证流程沿用现有设备授权实现，不读取其他应用的个人凭证。没有模型配置时也能进入终端界面：

```sh
pp
```

- `/login`：打开服务商选择面板，使用上下键、滚轮、鼠标单击或 Enter 选择；绿色 `logged in` 表示本地已有授权。
- `/logout`：仅列出已保存授权的服务商，选择后删除其本地授权与订阅模型，不撤销远端授权或删除服务商的 API key。
- 已登录服务商提供重新登录及重试模型发现。授权、发现期间可按 Esc 取消，Ctrl-C 退出应用。
- 选择服务商后自动打开授权页面。页面保留可点击的 URL，也可按 F2 重开；启动浏览器失败时可以手动复制链接。

| 来源 | 登录方式 | 模型调用协议 |
| --- | --- | --- |
| `openai-codex` | ChatGPT / Codex 设备码授权 | `response` |
| `github-copilot` | GitHub 设备码授权，仅申请 `read:user` | 按模型选择 `response` 或 `completion` |
| `kimi-code` | Kimi Code 设备码授权 | `completion` |
| `glm` | 智谱 Coding Plan API key | `completion` |
| `zai` | 国际版 Z.AI Coding Plan API key | `completion` |
| `command-code` | Command Code Studio API key | 按模型选择 `response` 或 `completion` |
| `opencode-zen` | OpenCode Zen API key | 按模型选择 `response` 或 `completion` |
| `opencode-go` | OpenCode Go API key | `response` |

设备码登录显示浏览器地址、验证码和等待状态。GLM／Z.AI／Command Code／OpenCode Zen／OpenCode Go 从控制台获取 API key 后在独立面板输入或粘贴，输入始终遮蔽，不进入普通消息及输入历史。`/login`、`/logout` 只在终端界面提供；行模式会提示使用终端界面，`-p` 不解析斜杠命令。旧 `pp auth …` 参数入口已移除。

授权记录保存在 `~/.pp/agent/agent.db`，发现模型保存在 `~/.pp/agent/models-sub.yml`，该 YAML 文件使用 `0600` 权限和原子替换。旧 `auth.json` 不读取、不迁移、不删除，需要重新登录。旧 `auth.yml` 只在首次迁移时读取一次，导入并核对完成后删除；此后即使重新出现也不会读取，不提供运行期 YAML 授权回退。访问令牌在模型 worker 中可取消地刷新，跨进程锁保护令牌轮换，刷新失败保留旧凭证；登出先提交数据库删除再清理 `models-sub.yml`，文件清理失败仍视为已登出，残留缓存因缺少凭据而被忽略。认证内容、验证码、授权 URL 和请求头不进入会话日志、统计正文或诊断日志。

授权成功后自动读取服务商模型目录，仅保存实际返回且兼容当前调用协议与工具调用的模型。ChatGPT 使用 Codex 模型目录；Copilot 使用登录时验证的套餐端点；Kimi 使用 Coding 服务目录。GLM／Z.AI 尝试 Coding 服务的 `/models`，接口不支持时明确提示失败，不回退到普通付费接口。模型目录不是套餐调用权限的最终保证，实际调用仍受服务商限制。

Copilot 按每个模型的 `supported_endpoints` 选择协议：包含 `/responses` 时优先使用 `response`，否则采用声明的 `/chat/completions`；未提供接口元数据时沿用 `completion`，仅支持其他接口的模型仍不列入。旧模型缓存继续可读；升级后可在 `/login` 中选择 GitHub Copilot 并重试模型发现，补齐此前因协议过滤而缺失的模型，再通过 `/model` 选择。

Command Code 使用 [Provider API](https://commandcode.ai/docs/provider-api)，自动打开 [Studio](https://commandcode.ai/studio/) 后，从 API keys 页面获取密钥并粘贴到授权面板。模型目录来自 `https://api.commandcode.ai/provider/v1/models`，按 `supported_endpoints` 优先选择 `/responses`，其次 `/chat/completions`；仅支持 `/messages` 的模型及其他不兼容端点不列入。未知端点元数据沿用 `completion`。手动模型可使用 `auth: command-code`（兼容别名 `commandcode`），并显式设置 `protocol: response` 或 `completion`；模型 ID 保留完整的供应商前缀，例如 `moonshotai/Kimi-K2.5`。密钥沿用现有数据库保存与 `/logout` 流程，不读取 Command Code 自身的凭证文件或环境变量。公开模型目录不验证密钥或套餐权限，首次实际调用仍可能返回认证或权限错误。

OpenCode Zen 和 OpenCode Go 登录时会自动打开 [OpenCode 认证页](https://opencode.ai/auth)。获取 API key 后，将其粘贴到授权面板。pp 会生成稳定的 `x-opencode-session` 会话头，并按模型目录中的 `capabilities.reasoning` 限制可用 effort 档位。未声明时默认允许全部档位。公开目录不验证密钥或套餐权限，实际调用仍可能返回认证或额度错误。

- OpenCode Go 从 [Go 模型目录](https://opencode.ai/inference/go/v1/models) 发现模型，统一向 `https://opencode.ai/inference/go/openai/v1/responses` 发送请求。[Go 网关](https://opencode.ai/docs/console/harnesses/#base-urls) 负责转换原生协议不同的文本模型。旧版 `models-sub.yml` 中的 Go 模型在加载时自动切换到 `response`，无需重新登录。手动配置 `auth: opencode-go` 时默认使用 `response`，显式设置的 `protocol: completion` 仍生效。
- OpenCode Zen 使用 `https://opencode.ai/zen/v1` 作为基址。pp 按 `/models` 返回的 `api` 优先选择 `responses`，其次选择 `chat-completions`，跳过仅支持其他协议的模型。使用 Chat Completions 时，pp 会移除 `prompt_cache_key`、`prompt_cache_retention` 和 `strict`，将 `developer` 消息映射为 `system`，并在多轮工具调用与会话恢复时回传 `reasoning_content`。

模型发现失败或返回空列表时，保留授权并提示在 `/login` 中重试，不补造内置默认模型。只有能确认同一身份才保留旧缓存；缓存绑定授权版本，换账号后忽略旧目录。价格、上下文容量等未知元数据保持未知。

`/model` 每次打开都重新读取 `models.yml` 和 `models-sub.yml`，登录、退出后也立即刷新，无需重启。相同完整 `provider/model` 引用以手动维护的 `models.yml` 为准；同名供应商的不同模型仍保留各自文件的认证、地址和协议配置。已有会话不会因刷新而自动切换模型或清空历史；退出当前模型的授权后，需要重新登录或选择其他模型才能继续请求；换账号后须通过 `/model` 重新选择模型，以重新绑定授权并转换跨来源的 Responses 历史。

`models-sub.yml` 由程序维护，其中保存 `auth` 引用、授权版本、默认协议和发现的模型；Copilot／Command Code／OpenCode 模型另存各自的协议，不包含密钥。手动模型、价格或容量配置仍写入 `models.yml`，例如：

```yaml
providers:
  my-codex:
    auth: openai-codex
    models:
      main:
        model: your-model-id
```

`auth` 与 `api_key`、`base_url` 互斥；认证请求使用固定供应商地址，Copilot 使用登录时发现并验证的套餐端点。未登录的 `auth` 模型不列入可选项。Kimi／GLM 当前仅支持非思考模式。配置读取失败时保留已安装的有效模型目录并提示错误。文件权限不构成工具文件系统沙箱，勿将含密钥的模型配置、发现模型缓存或数据库文件提供给模型或提交版本控制。

### 应用设置

```yaml
# settings.yml —— 仅声明式配置；默认模型、收藏、Role、effort 与授权在 agent.db
# 默认关闭；开启后记录运行状态和每个 session 的初始完整 prompt
debug: false
# ~/.pp/logs 下日志保留天数（1..=36500），默认 7 天；可在 /setting 中修改并立即生效
log_retention_days: 7
# 可选 replace 或 hashline
edit: replace
# 统计页面风格，也可通过页面顶部 Style 下拉框保存
stats:
  style: default # default、modern、folio 或 cyberpunk
# 所有正常画面的最大帧率，整数 1..=120；修改后重启生效
tui:
  max_fps: 60
  desktop_notifications: background # background、always 或 off，重启后生效
# 显式列表覆盖默认目录；相对路径以 ~/.pp/agent 为基准
skill_dirs:
  - ~/.pp/agent/skills
  - ~/.pp/skills
# 可选 claude、codex；默认不继承其他工具的技能
skill_sources: []
disabled_skills: []
# 仅当前模型显式配置 context_window 时生效
auto_compact: true
auto_compact_threshold_percent: 80 # 严格限制 1..=99
# 模型建连及连续无数据的闲置超时（秒），不限制整轮生成总耗时
request_timeout_seconds: 300
# 每个模型请求失败后的总重试等待预算（秒）；0 表示仅尝试一次
rate_limit_retry_budget_seconds: 1022
read_max_bytes: 65536
read_max_lines: 2000
read:
  toolResultPreview: false # 兼容旧配置；read 始终隐藏正文，此值不再影响展示
bash_timeout_seconds: 60
bash_max_timeout_seconds: 600 # 前台单次调用的硬上限；默认超时不能超过此值
eval:
  enabled: true
  # interpreter: ~/.venv/bin/python # 可选；默认依次探测虚拟环境与 PATH 上的 python3/python (>= 3.9)
  timeout_seconds: 30
  max_timeout_seconds: 600
# 内置 rg 工具的默认上下文行数；调用参数可覆盖
rg:
  contextBefore: 1
  contextAfter: 3
tools:
  sandbox:
    mode: auto # auto（macOS / Linux 可用时默认 workspace-write，其余关闭）| workspace-write | read-only | off
    network: true
    # writable: ["~/extra-dir"]
    # protect: [".env"]
    # denyRead: ["~/secrets"]
    # allowRead: ["~/.pp/agent/skills"]
```

`settings.yml` 会静默忽略顶层和各小节中的未知字段。YAML 格式、重复键和已支持字段的值仍会校验。`default_model`、`favorite_models`、`model_roles` 与 `think_level` 在首次迁移时导入 `agent.db`，之后重新写入 YAML 时会被忽略。默认模型与收藏通过 `/model` 的 Ctrl + S、Ctrl + F 保存，全局默认 effort 在 `/effort ` 菜单中用 ⌥ + S / Ctrl + S 保存。单独执行 `/effort LEVEL` 只切换当前会话档位。七项 Role 通过 `/agents` 配置。跟随默认值的 TUI 会话从下一次请求开始使用新默认模型。全局默认 effort 在新启动时生效。

会话费用默认以 USD 显示。可在 `settings.yml` 的顶层 `cost` 段设置 `currency` 和 `exchange_rate`，重启后生效。配置该段时两个字段均必填。`currency` 支持 `USD`、`EUR`、`JPY`、`KRW`、`CNY`、`BRL`：`nerd` 模式自动选用 Material Design 系列图标（依次为 `f01c1`、`f01ad`、`f07bc`、`f07bd`、`f07ba`、`f0b85`），`unicode` 模式使用标准货币符号（`$`、`€`、`¥`、`₩`、`¥`、`$`），`ascii` 模式使用纯 ASCII 字符（`$`、`E`、`Y`、`W`、`Y`、`$`）。`exchange_rate` 必须为正有限数，表示 1 USD 对应的目标货币金额。下面的汇率仅作示例。

```yaml
cost:
  currency: CNY
  exchange_rate: 7.2
```

旧的 `tui.cost` 会被忽略。要继续使用其中的费用设置，请将 `currency` 和 `exchange_rate` 移入顶层 `cost`。

### 模型 Roles

在 TUI 输入 `/agents`（或 `/setting roles`），打开统一设置面板的 Roles 配置页；`/model` 仍只切换当前会话的模型。配置页采用深色双栏布局：左侧为 Roles、全部模型和供应商导航，右侧为角色、模型或 effort 选择区。

角色为 `DEFAULT`、`FAST`、`SLOW`、`VISION`、`PLAN`、`REVIEW`、`EXPLORER`，直接列出全部七项，暂不分类。每项可保存一个主模型和一个 fallback，各自使用独立的 `provider/model` 与 effort；`FAST` 对应参考界面中的 SMOL。启用状态用角色行前的 Nerd Font Material Design 圆形图标表示（实心圆启用／空心圆停用）；方向箭头仅表示键盘焦点。已启用的 Role 主备模型均高亮，禁用时整行灰显，光标移动不会改变启用状态。Space 或点击圆形图标切换启用状态，取消选中会保留 model/effort。Enter 配置模型及受支持的 effort；首次配置默认启用，修改已取消选中的配置不会重新启用。主模型和备用模型名后紧跟各自的 effort，备用行只显示缩进箭头。`↑/↓` 在主模型行与备用模型行之间选择，Enter 修改当前行；`f` 设置当前角色的 fallback，`t`（兼容 `e`）单独调整当前行 thinking，`x` 清除当前行，Delete／Backspace 删除整个角色配置，Esc 逐级返回。主备模型允许相同，effort 仍独立保存；清空主模型会禁用角色并保留 fallback，补齐后仍需手动启用。修改已启用角色的模型或 effort 后，配置提交到 `agent.db` 才发布待生效修订。绑定内置角色的子 Agent 在各自的下一次请求前应用最新模型和 effort。自定义角色的子 Agent 使用派发时选定的模型和 effort。仅 Main 可以派发子 Agent；所有 child 均无 `task` 工具及其自动委托提示，恢复旧任务或配置 `spawns: ["*"]` 也不能开启递归。已有的无角色子 Agent 保持创建时的配置；禁用或清除角色不取消、也不重新绑定正在运行的 child，它保留最后一次已应用的模型。运行中子 Agent 数量上限默认为 4，每个 Run 从初始化到结果收尾持续占用名额，等待名额时保持 queued；可在 `~/.pp/agent/settings.yml` 或 `/setting` 设置 `task.max_concurrency: 0` 至 `32`（`0` 禁用 `task` 工具与子 Agent 派发/追问，TUI 修改即时生效），Main 不占名额；详见[子 Agent 使用说明](subagents.md)。

内置 Role 的模型绑定和启用状态保存在 `~/.pp/agent/agent.db`，通过 TUI 的 `/agents` 面板修改；面板的每次启用、选模和 effort 修改都在数据库事务中提交，提交成功才更新目录快照。取消选中与重新选中都会保留已配置的 model/effort，`settings.yml` 中的旧 `model_roles` 只在首次迁移时读取。

已启用的 `DEFAULT` 优先用于新启动会话；未设置或未选中时沿用已保存的默认模型与全局默认 effort（同样存于 `agent.db`）。DEFAULT 供主 Agent 默认选模，PLAN 仅用于主 Agent 的 Plan 模式。子任务的内置角色包括 FAST、SLOW、VISION、REVIEW、EXPLORER，启用后进入 `task` 的可选列表。没有可用内置角色或已加载的自定义角色时，`task` 工具会隐藏。自动 Plan/Review 路由未启用时保留原有模型及 effort。迁移自旧配置的 Role 条目省略 `enabled` 时按已选中读取。显式配置的模型不可用或 effort 不受支持时返回错误，不悄悄替换；已移除模型或禁用 Role 的引用仍可保留。修改或清除 DEFAULT 后，跟随默认值的主会话在空闲时立即切换。若模型正在生成回复，当前请求会继续完成。若回复包含工具调用，整批工具执行完并写入历史后，新模型会接收原回复和工具结果，继续当前任务。若没有工具调用，本次回复正常结束，下次请求使用新模型。跨协议切换也遵循这一规则。手动 Override 优先，已生效的角色路由继续使用对应的角色模型。

- `task.tasks[]` 的每项必须通过 `role` 选择一个可用角色，例如 `role: "fast"` 或 `role: "api-auditor"`。缺失或无效的角色会在启动前拒绝整批。旧调用中的 `agent` 改为 `role`。`readonly: true` 可将普通任务限制为只读。
- 采用已启用 PLAN 的模型和 effort 的时机包括从 Execute 进入 Plan、从 `/plan-list` 打开新的规划会话，以及在 Plan 模式下通过 `/agents` 保存 PLAN 配置。空闲时保存成功后即更新当前模型和状态栏，任务运行中在下一次安全边界切换。手动模型覆盖优先。同一 Plan 内继续讨论保留用户手动选择的模型和 effort。退出 Plan、批准执行或从 Plan 恢复到 Execute 会话时，按启动默认规则切换模型和 effort，已启用的 DEFAULT 主备路由随之恢复。启动时恢复的旧 Execute 会话若仍绑定 PLAN，也按同一规则切换。
- 计划面板的独立审阅使用已启用的 REVIEW；代码审查通过 `role: "review"` 创建只读子任务，并使用 REVIEW 的 model、effort 和 fallback。独立计划审阅不会改变主会话模型。角色配置本身不自动发起审查。
- `VISION` 是可选模型角色，不改变模型自身的图像输入能力。
- `EXPLORER` 始终只读：内置工具仅保留 read、rg、glob、lsp 与已授权的只读 MCP，不提供写入、shell 或继续委托，用于快速探索代码结构和定位实现。

运行时 `/model` 与别名 `/models` 只修改主 Agent 的会话模型。`/agents` 保存角色配置，由控制线程负责读取、校验和持久化。切换时机取决于对应 Agent 的状态。

- **空闲时**，主 Agent 和仍驻留的子 Agent 会直接应用新模型，无需再发消息。没有对应的子 Agent 时，角色配置保存后即生效，主会话不显示等待提示。已退出的子 Agent 在恢复后首次请求前应用变更。
- **多轮任务中**，每次把工具结果交回模型前都可以切换。例如旧模型调用 `bash` 或 `edit`，新模型接收执行结果并继续任务。一次回复包含多个工具调用时，等整批结果提交后一起交给新模型，保留调用顺序和 ID，不重复执行工具。
- **准备请求时**，Agent 在领取 Steering 前检查变更，准备好上下文后再检查一次。若发现新模型，会按新模型的容量重新准备请求。最后一次检查后才到达的手动切换留到下次处理。压缩和 Plan 审批交接期间的切换等事务完成后再应用。任务已经结束时只更新模型，不额外发请求。

主会话的等待提示只对应自身的切换。运行中子 Agent 的切换进度可在 Agent Hub 中分别查看。只改 effort 时下一请求仅替换 `reasoning_effort`／`reasoning` 参数，不重写消息、工具或指令前缀。更换模型可能需要重新建立前缀缓存。切换保留任务预算、TODO 和文件变更快照，后台进程与其他角色的子 Agent 继续运行。

通过 ⌥ + P / Ctrl + P 或 `/model` 确认的模型是当前会话的持续选择，直到再次切换；进入并退出会话树、回退历史或关闭其他 TUI 面板都不会恢复启动默认模型。模型状态按切换版本更新，迟到的旧 worker 快照不会覆盖已生效的选择。普通切换不修改 `agent.db` 中的默认模型偏好；只有在模型菜单显式按 Ctrl + S 才保存下次启动的默认值。

每个 Agent 独立保留原生历史，只转换已提交内容。不兼容历史、目标不可用或 checkpoint 失败时保留原模型，不自动摘要；某个 Agent 的失败不影响其他 Agent 应用角色配置，界面区分配置已保存、等待边界、生效和失败。子 Agent 的实际模型、恢复快照及新请求计价一起更新，过去的请求统计不改写。配置传播仅覆盖当前 pp 进程及其子 Agent。

可重试的模型请求失败后，只从本轮请求前的安全消息边界重发，保留此前完整的工具调用和结果，不重跑工具。对于设置了 fallback 的角色，非最后一个模型最多失败 4 次（含首次），只有最后一个模型采用默认最多发送 10 次（含首次）的上限，同时均受 `rate_limit_retry_budget_seconds` 累计等待预算限制；任一上限耗尽后切换至该角色配置的 fallback，其次数和等待预算独立计算。预算为 0 时主备各发送一次。重试按 2、4、8、16、32、64、128、256、512 秒指数退避，单次等待不超过剩余预算，默认累计等待预算为 1022 秒。`Retry-After` 指定的整数秒数只能缩短本次等待，0 表示立即重试。后续退避仍按尝试次数计算。取消、本地配置错误、持久化失败与进程清理失败不会触发重试或 fallback。

备用模型用于当前任务剩余轮次和 Steering；下一独立任务或 FollowUp 恢复主模型。手动 `/model` 解除角色 fallback 绑定，单独调整 thinking 保留绑定。角色来源和基准模型随会话保存，旧会话没有来源字段时不反推绑定。跨协议切换继续使用严格历史转换，不兼容时安全停止。独立计划审阅和摘要请求也支持备用模型，保留临时请求隔离及压缩事务约束。已显示的失败残片保留失败标记，但不进入有效模型历史；已开始流式响应的失败尝试独立计入统计，纯建连重试仍合并计数，首次请求上下文只保存一次。

`agent.db` 的 schema v4 在事务中重建角色表以加入 EXPLORER，主备模型、effort 与启用状态保持原值；v3 以前已有的偏好、授权和计数不变。

### 模型目录

```yaml
# models.yml
providers:
  openai: # 供应商别名，全局唯一且不能含 /
    # 省略 protocol 时默认使用 response（Responses API）
    api_key: your-key
    base_url: https://api.openai.com/v1 # 可省略，默认使用此地址
    models:
      primary: # 供应商内的模型别名
        model: vendor-model-one # 发送给供应商的实际模型名
        context_window: 32768 # 仅为示例，应按实际容量填写或省略
        thinking:
          efforts: [low, high, xhigh]
          defaultLevel: high
      secondary:
        model: vendor-model-two
  gateway:
    protocol: completion # Chat Completions API
    api_key: another-key
    base_url: https://example.com/custom/v1
    models:
      primary:
        model: gateway-model-one
      secondary:
        model: gateway-model-two
```

`providers` 和每个供应商的 `models` 都是 map，key 分别是供应商 ID 和模型配置 ID；条目内部不再填写 `id`。`model` 保留为发送给供应商的实际模型 ID。两层均按文件书写顺序排列，用于模型菜单及默认模型选择。旧数组格式不再接受：迁移时将每个 `- id: name` 改成 `name:`，保留其余字段及原有顺序；`provider/model` 引用不变。

配置文件名和目录固定；`settings.yml` 可以缺省，两份模型文件均没有可用模型时模型任务不可用，但仍可进入终端界面登录。通过 HOME 定位用户目录，不读取项目配置。新会话的工具以启动目录为工作目录；恢复会话使用日志保存的原工作目录。旧版本用户需将 JSONC 内容转换为 YAML，保存为上述两个 `.yml` 文件；仅重命名含 `//` 或 `/* ... */` 注释的文件无效。程序不再读取旧 JSONC 文件，也不会自动迁移其中的模型密钥。

```sh
chmod 600 ~/.pp/agent/models.yml
./target/debug/pp -p 'Read the current project and explain its structure; do not modify files.'
./target/debug/pp
```

**API 密钥以明文保存在 `~/.pp/agent/models.yml`。** 仓库根目录的 `models.yml`、`settings.yml` 及旧版 `models.jsonc` 已加入 `.gitignore`，避免误提交个人配置。read、bash、搜索与 MCP 无文件系统沙箱，仍可能读取敏感配置；不要让模型读取或输出含密钥文件。如果 MCP 的命令参数、环境变量或字面请求头含凭证，`mcp.json` 也属于敏感配置，应限制权限并避免提交。

### 供应商传输设置

在 `~/.pp/agent/models.yml` 顶层添加 `provider_transport`，键使用供应商 ID。手动模型和订阅模型共用这份配置。仅使用订阅模型时，可单独填写这一段，无需编辑自动生成的 `models-sub.yml`。以下示例给支持 Responses WebSocket 的服务开启增量传输，并给另一个服务配置 28 MiB 请求体上限。

```yaml
provider_transport:
  openai:
    websocket: true
  command-code:
    max_request_bytes: 29360128
```

- `websocket` 默认关闭。开启后，普通 Agent 的 Responses 请求使用与 HTTP 同源的 WebSocket 连接，首轮发送完整输入。后续请求在已确认的输入、输出和模型参数匹配时，复用 `previous_response_id`，仅追加新输入和工具结果。保持 `store: false`，响应 ID 仅保留在内存中。切换模型、重建历史、连接中断或响应 ID 失效后需要全量同步。握手明确不受支持时，当前客户端回退到 HTTP。Chat Completions、摘要、计划审阅、标题和保活请求继续走 HTTP。
- `max_request_bytes` 是可选正整数，按发送的 JSON 字节计量，适用于两种协议的普通 Agent 请求。完整请求超限时，从最早的完整交互开始批量省略图片，尽量降到上限的 80%。同一会话和模型会沿用已确定的边界，新增一轮不会自动淘汰一轮旧图。增量续传只检查本次发送的内容。该限制无法保证服务端命中前缀缓存。
- 未配置字节上限时，没有本地预设值。服务端返回请求体过大的 413 时，若有可省略的图片且轮次预算允许，会省略较早图片并重试一次。最近两个完整交互和当前输入的图片保留原精度。仍然超限时按现有模型失败规则切换备用模型或报错。不同模型单独确定边界，备用模型无法复用主模型的响应 ID。
- 图片编码缓存按图片内容和缩放参数索引，每个缓存最多 32 项、64 MiB。命中时仍使用本次读取的路径和描述。缓存不改变原有图片格式及分辨率规则。
- 可在诊断日志中查看 `model_transport` 的传输方式、增量标志、请求与图片字节数、已省略图片数以及输入项数。`transport_reset` 记录重新同步的原因。服务端实际用量和缓存命中情况仍以 `pp stats` 为准。

### 校验与模型选择

- 每模型 `thinking.efforts` 是严格白名单：非空时仅接受 `low`、`medium`、`high`、`xhigh`、`max`，不隐式附加 `none`，也不接受 `default`。重复值去重，菜单及循环始终按 `none → low → medium → high → xhigh → max` 的允许子集排序。省略 `thinking`、`thinking: {}`、省略 `efforts` 或 `efforts: []` 均不限制原有六档。`thinking.defaultLevel` 支持六档及 `default`→`none` 别名；有非空白名单时默认值必须在其中。显式 null、错误类型和档位的大小写或空白变体仍会报错。未选中的模型也会校验。
- 普通新启动优先使用模型 `defaultLevel`，否则使用允许的全局默认 effort（保存在 `agent.db`），全局值不允许时使用规范顺序中最低允许档。实际切入其他模型时，显式模型默认值总是优先；没有显式默认则保留目标支持的当前档位，否则回退到目标有效默认。切到当前模型引用是无操作。`/new` 保留当前模型和档位。切换模型、原生请求参数与保存档位原子提交；持久化失败不部分改变状态。
- 白名单贯穿 `/effort`（含 `/think` 和 `default` 别名）、TUI 菜单、Shift + Tab、会话恢复、`--model` 与 API 请求；不支持的输入在本地拒绝，不改变档位、请求或日志。运行中提交的切换同样在下一请求边界应用。Shift + Tab 仅循环允许档，单档时保持档位与草稿。恢复精确保留仍被允许的保存档位及原生请求，修改 `defaultLevel` 不覆盖它；收窄白名单排除保存档位时拒绝恢复，不改写日志或发送请求。⌥ + S / Ctrl + S 仍只保存全局默认 effort 到 `agent.db`，不写模型配置、不改变当前会话；显式模型默认值及菜单 `(default)` 标记仍优先于保存的全局值。

- 全局默认思考档位（`agent.db` 中的 `think_level` 偏好）设置启动时的默认级别，支持 `none`、`low`、`medium`、`high`、`xhigh`、`max`；未保存默认值或缺少该偏好时使用 `none`。界面将 `none` 显示为 `no think`。迁移旧设置时 `default` 作为 `none` 的兼容别名读取，含义是显式关闭思考。写入只接受这些小写字符串，拒绝 null 和其他值。Responses 请求显式发送 `reasoning.effort`，Chat Completions 请求显式发送 `reasoning_effort`；`none` 均传为字符串 `"none"`，Responses 同时省略 `reasoning.summary`，其他档位仍使用 `reasoning.summary: "concise"` 请求可读思考摘要。通过本地模型白名单校验的档位原样传给服务端；白名单不保证供应商实际支持，未配置白名单时仍由服务端决定，不自动降档；供应商拒绝请求时仍遵循上述有界重试规则。参见 [OpenAI 官方思考级别说明](https://developers.openai.com/api/docs/guides/reasoning)。
- TUI 输入 `/effort `（命令后加空格）即在输入框上方展开档位菜单，左侧显示档位，右侧显示说明和“当前”标记，浅蓝色突出选中项。↑/↓ 选择，Enter 确认，Esc 取消并保留输入；⌥ + S / Ctrl + S 将当前高亮选中的档位保存为全局默认值（写入 `agent.db`，下次普通新启动生效），不改变当前会话档位。菜单底部显示快捷键提示；继续输入档位前缀会筛选候选，Tab 补全但不执行。菜单只包含当前模型允许的档位；未配置限制时包含 `no think` 和上述五档，关闭思考的补全值为 `none`，不显示固定 token 预算。输入 `/effort` 后按 Enter 也可展开。行模式用 `/effort` 查看当前级别及可选值；两种模式均可用 `/effort high` 直接切换、`/effort none` 关闭思考，兼容旧命令 `/think` 和旧值 `default`。切换保留历史，对后续请求生效；`/new` 保留当前级别，`/model` 按目标模型策略选择档位；未配置策略的模型仍保留当前级别。TUI 底部状态栏显示实际选择；运行中提交的切换立即登记待生效档位（次要状态区显示 `thinking → LEVEL · pending next request`），在下一次普通模型请求前应用，空闲时随即应用并写入会话日志，不进入阻塞状态、不清空或移动草稿与光标。命令及 Shift + Tab 不保存全局默认值；已有活动 session 时会持久化当前选择，写入失败则保留原档位。普通新启动按模型默认值与全局默认 effort 优先级选择，恢复 session 使用仍被允许的保存档位。
- CLI `--model` 支持模糊指定本次运行使用的模型：语法为 `[provider/]model[:effort]`，全部忽略大小写。匹配分四级顺序：完全相等 → 前缀 → 子串 → 子序列，每候选取 `model_id`（去 provider 后的模型 ID）、wire 名（`model:` 字段）与完整引用（仅在未指定 provider 时）三种文本中的最优档位；省略 provider 时跨 provider 取最佳匹配，同档位内收藏（`agent.db` 中的 favorite）优先、再按模型目录顺序，但收藏不压过更好的文本档位（如精确名不会被子串匹配的收藏抢走），模型 ID 可含 `/`（`gateway/team/one` 与 `one`、`team/one` 均可命中同一引用）。显式 `:effort` 必须（忽略大小写）等于 `none|low|medium|high|xhigh|max` 之一，且须在目标模型 `thinking.efforts` 白名单内，否则报错并列出允许档位；省略 effort 时按普通新启动规则取档：模型 `defaultLevel` → 全局默认 effort → 允许档位中规范顺序最低值（这与手动 `/model` 切换时无显式默认则保留当前档位的语义不同）。无匹配时报 `no configured model matches "…"`，错误只含用户输入，不含密钥或配置值。`--model` 是本次运行的选择，等价于启动后手动 `/model` + 显式档位：不写 `agent.db`、不改变默认模型或默认 effort；启动配置不可用（无法取得模型目录）时该参数被忽略，沿用既有交互修复流程。非 TUI 模式向 stderr 打印一行 `Model: <provider/model> (effort <level>)` 作为回执。
- 缺少 `settings.yml` 时声明式设置使用默认值；没有已保存的默认模型或没有匹配的 provider/model 时，使用首个 provider 的首个模型。模型请求次数默认 20，模型建连及连续无数据的闲置超时默认 300 秒，收到响应数据（包括思考和 SSE 心跳）后重新计时，不限制生成总耗时；前台 bash 超时默认 300 秒；后台 bash 不设固定 deadline，按本次用户任务生命周期收尾；read 文本默认最多返回 65,536 源字节且不超过 2000 个完整行，图片使用独立大小限制。限制值必须为正整数，拒绝 null、负数、小数、字符串和数值溢出。
- `edit` 缺省为 `replace`，只接受严格小写的 `replace`／`hashline`，拒绝 null、其他类型、大小写或空白变体。启动时固定，`/model`（含跨协议切换）和 `/new` 均保留；使用锚点编辑须显式配置 `hashline`。
- 保存在 `agent.db` 的默认模型引用必须是 `provider/model`，以第一个 `/` 分隔；两部分不能空白，匹配区分大小写且不裁剪空格。供应商 ID 不能含 `/`，模型 ID 可以：`gateway/team/model` 指 gateway 下 ID 为 `team/model` 的模型。不接受裸模型 ID，也无环境变量回退。目录刷新时重新校验；默认模型被移除时回退到已启用 Default Role 或首个可用模型，收藏引用与禁用 Role 可以保留。
- `providers` 与各供应商的 `models` 均不能为空。供应商 ID 全局唯一，模型别名只需在供应商内唯一；两类 ID、`api_key` 和实际 `model` 均不得为空白。启动时校验所有条目，包括未选中的供应商和模型。
- 模型配置各层均静默忽略未知字段。供应商 ID 和模型 ID 取自映射键，凭据、接口地址和协议取自供应商条目。`providers` 和各供应商内的 `models` 均为必填映射。
- 供应商级 `protocol` 只接受 `response`（默认，`POST /responses`）和 `completion`（`POST /chat/completions`）。后者不是旧 `/completions` API。null、类型错误、旧值 `openai` 和 `anthropic` 均使配置无效，包括未选中条目；迁移旧 Chat Completions 配置时须将 `openai` 改为 `completion`，省略字段会选择 Responses。
- Responses 流优先直接解码为 SDK 类型；在报告缺少 `annotations`／`arguments` 或字符串字段为 `null` 时进入兼容处理，为缺少注释的 `output_text` 补 `annotations: []`，并仅将 `response.output_item.added` 中 `function_call` 缺失或为 `null` 的 `arguments` 归一化为 `""`，随后仍由 SDK 校验。起始参数尚未传输不提前报错；其他字段的 `null`、错误类型以及调用结束与最终响应中的非法参数仍拒绝，工具只在最终批次校验通过后执行。
- 兼容 Command Code 的 `deepseek/deepseek-v4.1-flash` 内容索引别名：`response.content_part.added/done`、`response.output_text.delta/done` 和 `response.refusal.delta/done` 缺少 `content_index` 时，仅从合法的 `u32` 整数 `summary_index` 补齐。已有标准字段优先；无有效别名时仍报错，不默认补零，思考摘要索引语义不变。
- Chat Completions 流兼容 Copilot 缺少 `object` 的分片，仅在字段缺失时补固定值 `chat.completion.chunk`，已有的 `null` 或错误类型仍拒绝。整轮省略 `delta.role` 或只返回 `null` 时，在汇总结束后默认使用 `assistant`；显式错误角色、角色冲突、缺少结束状态及空回复仍拒绝，不在每个分片提前补角色。可读思考字段按 `reasoning_content`、`reasoning`、`reasoning_text` 的顺序选择一个，不展示 `reasoning_opaque`。Copilot 的 `finish_reason: error` 和流内错误事件按失败处理并遵循有界重试及角色 fallback，不执行待定工具、不提交失败轮次的助手历史；`finish_reason: refusal` 仅在有文本且没有工具调用时作为拒绝答复提交。其余核心字段仍由 SDK 校验，不推断正文、工具参数、结束状态或用量；解码失败显示 JSON 错误类别或已知字段路径，不输出响应正文、未知字段名或未知枚举值。
- 模型配置从 `models.yml`、`models-sub.yml` 加载，声明式应用设置从 `settings.yml` 加载，默认/收藏/Role/effort 与授权从 `agent.db` 加载；运行期不回落读取旧 `auth.yml` 或已迁移的 settings 字段。不使用供应商环境变量、变量替换或 `.env`。错误不输出配置值、URL、响应体或密钥。按服务端和模型实际支持情况选择协议，不自动回退。

直接运行 `pp` 时，缺失／不可读／无效的模型配置或客户端初始化失败仍允许进入交互界面并编辑输入；错误显示在消息区或行终端。缺少 `settings.yml` 则正常使用默认值。启动时无法读取 `agent.db`、迁移冲突、损坏或版本过高会禁用模型请求并显示脱敏错误，不会把已保存授权当作空，也不会退回旧 YAML；运行中目录刷新失败则保留旧快照。应修正权限或冲突并保留文件，不要通过删除数据库或旧文件来自动“修复”。模型不可用时，提交任务、`/compact`、`/new` 仅显示错误，不发送请求或执行工具；`/login`、`/logout`、`/help` 可用，`/model` 可重新加载配置并尝试初始化，`/quit` 正常退出，行模式也可 EOF 退出。已有 Agent 在打开 `/model` 时只刷新模型目录；其他启动参数仍需重启生效。技能目录可在 `/skills` 中按 r 重扫。`pp -p` 遇到无效配置则以非零状态退出。

供应商 `base_url` 是 API 根地址：保留已有路径前缀，去掉末尾 `/`，按协议追加 `/responses` 或 `/chat/completions`，不自动补 `/v1`；缺省为 `https://api.openai.com/v1`。显式 URL 必须使用 http/https 且包含 host，拒绝 userinfo、query、fragment、空白及 null，未选中的供应商同样校验。HTTP 会明文传输凭据和会话，只用于可信服务。仅选中的密钥做 HTTP header 校验，其余密钥仅校验非空白。

## 常用命令与快捷键

交互模式的命令速查如下。`-p` 中的 slash 文本始终作为普通提示词发送，不执行本地命令。

| 命令 | 用途 | 模式 |
|---|---|---|
| `/help`、`/tips` | 查看完整帮助或全部操作提示 | TUI / 行模式 |
| `/stats [--host IP] [--port PORT] [--no-open]` | 后台启动本地统计服务并打开浏览器，等同于 `pp stats` | TUI / 行模式 |
| `/model [provider/model]` | 选择模型，保留历史 | TUI / 行模式 |
| `/setting [general\|roles\|themes\|skills\|hooks]` | 打开统一设置面板（菜单显示 `/setting (config)`，标题下方排列带图标的 `General · Roles · Themes · Skills · Hooks` 页签，选中页签高亮，支持 `←/→` 与顶部点击切换，`/config`、`/settings` 为别名）。行模式按子页提示或复用现有列表 | TUI（部分行模式） |
| `/setup` | 打开全屏外观设置向导，逐项预览并统一保存 | 仅 TUI |
| `/agents` | 打开统一设置面板的 Roles 页配置七个模型 Role 的 model 和 effort，不改变当前模型 | 仅 TUI |
| `/tasks` | 打开 Agent Hub 查看、跟随和控制子 Agent（`⌥ + A / Alt + A`），行模式输出快照 | TUI / 行模式 |
| `/effort [none\|low\|medium\|high\|xhigh\|max]` | 查看或切换当前模型允许的思考档位，`/think` 为别名 | TUI / 行模式 |
| `/new`、`/clear` | 开始新会话，保留模型和思考档位。TUI 菜单显示 `/new (clear)`，两个名称均可补全为 `/new` | TUI / 行模式 |
| `/init` | 使用当前模型创建或更新项目 `AGENTS.md` | TUI / 行模式 |
| `/compact [focus]` | 摘要较早上下文，可指定优先保留的内容。再次压缩时会清除上次压缩之前的可回放消息 | TUI / 行模式 |
| `/btw <question>` | 基于当前上下文发起只读旁路提问（禁用工具、不写入主历史与日志），TUI 在独立浮层展示并支持按 `c` 复制 | TUI / 行模式 |
| `/copy [code]` | 复制最近一条助手回复（或加 `code` 提取其中的 fenced code blocks）到系统剪贴板 | 仅 TUI |
| `/rename [name]` | 查看或为当前已持久化的会话设置自定义名称（在 `/resume` 列表展示并覆盖首条 prompt 摘要） | TUI / 行模式 |
| `/skills` | 管理技能来源与逐项启停；另支持 `sources [enable\|disable claude\|codex]`、`enable 名称` / `disable 名称` | TUI / 行模式 |
| `/hooks [list\|enable ID\|disable ID]` | 按事件查看生命周期 Hook，逐条启停用户级和项目级 Hook。`[Plugin]` 条目由 `/plugins` 管理 | TUI / 行模式 |
| `/permissions [plan\|manual\|acceptEdits\|auto\|fullAccess\|rules\|allow\|prompt\|deny\|revoke]` | 查看或切换本次进程的权限模式，或查看、添加与撤销已保存的全局授权 | TUI / 行模式 |
| `/sandbox [auto\|workspace-write\|read-only\|off]` | 查看当前沙盒生效模式、网络状态、可写根及降级原因，或在当前会话临时覆盖模式（支持在设置中调整默认 `tools.sandbox` 后按运行时策略切换） | TUI / 行模式 |
| `/resume` | 选择已保存会话；命令行 `pp -r` 直接打开本面板，按 ID 恢复使用 `pp -r ID` | 仅 TUI |
| `/tree` | 浏览并回退当前有效历史，不回滚文件 | 仅 TUI |
| `/plan [view\|prompt]` | 切换 Plan 模式待命，可查看当前计划或附带任务立即发送，显式批准后执行 | 仅 TUI |
| `/plan-list` | 管理已保存计划：预览、继续规划、执行、重命名、删除 | 仅 TUI |
| `/test-task` | 三个真实 FAST／SLOW／REVIEW 子 Agent 使用独立本地 mock lane，无需用户 Role 或真实 provider | TUI / 行模式，仅 dev/test |
| `/test-tools` | 顺序运行 read → write → edit-replace → edit-hashline → rg → glob → bash → bash-task → wait → todo → ask | TUI / 行模式，仅 dev/test |
| `/test-write` | 12.5 mock token/s 的打字机正文；24/28 行的固定 `/tmp/pp-test-write/demo.txt` 写入以 240 mock token/s 逐 token 送达，写入卡片可见尾部滚动；随后越界失败，最后用 bash 删除 | TUI / 行模式，仅 dev/test |
| `/test-read`、`/test-edit`、`/test-rg`、`/test-glob`、`/test-bash`、`/test-bash-task`、`/test-wait`、`/test-todo`、`/test-ask` | 对应的隔离真实工具场景；ask 在 TUI 答题，CLI 非交互失败仍继续 | TUI / 行模式，仅 dev/test |
| `/test-eval-py` | 真实 Python `eval` 场景：流式 stdout/stderr 与尾部滚动、跨单元状态保持、嵌套工具桥、预期异常及 `reset: true` 恢复 | TUI / 行模式，仅 dev/test |
| `/test-permission` | 空闲时预览权限审批卡片，无需模型配置。按 ↑／↓ 选择授权选项，按 Enter 或 Esc 关闭预览，不执行工具或保存授权。 | TUI，仅 dev/test |
| `/test-web-search [--provider PROVIDER] [QUERY]` | 按 `webSearch` 配置或指定引擎发起真实搜索，无需模型配置。无参数时依次运行两条示例查询：限定到 `news.ycombinator.com`（`auto` 优先尝试 Hacker News）与 `github.com`；指定 `--provider public` 可单独测试 Startpage 和 DuckDuckGo 的聚合搜索。 | TUI / 行模式，仅 dev/test |
| `/test-ui` | 12.5 mock token/s 的原生 Responses SSE 思考与 Markdown／代码分片 | TUI / 行模式，仅 dev/test |
| `/test-fail` | 前两次请求按脚本返回 503 与 429，第三次正常回答；用于验证自动重试、固定重试信息框与恢复，不访问真实 provider | TUI / 行模式，仅 dev/test |
| `/quit`、`/exit` | 退出。TUI 菜单显示 `/quit (exit)`，两个名称均可补全为 `/quit` | TUI / 行模式 |

输入 `!命令` 在项目目录运行本地非交互 bash，不请求模型，命令和输出不进入模型上下文或会话文件。需要有效的 Agent 配置和 Execute 模式；Plan、忙碌或有待处理消息时不可运行。每条命令使用独立 shell，`cd` 和环境变量不跨命令保留；遵循当前 `bash` 沙盒策略（沙盒关闭时以当前用户权限执行）。TUI 首个 `!` 仅进入 shell 模式，不显示在输入框中；后续 `!` 作为命令正文保留，历史回填会恢复模式并隐藏切换前缀。编辑时按 Esc 或在空输入框按 Backspace 退出模式，清空命令也会退出；命令运行时按 Esc 取消并等待进程回收。行模式仍输入完整的 `!命令`，输出写入 stderr，stdout 仍保留给模型回复。

以下快捷键用于 TUI；macOS / Linux 分列显示。

| 操作 | macOS | Linux |
|---|---|---|
| 发送；运行中补充当前任务 | Enter | Enter |
| 运行中排队为独立后续任务 | ⌥ + Enter | Alt + Enter |
| 插入换行 | Shift + Enter / Ctrl + J | Shift + Enter / Ctrl + J |
| 打开模型菜单 | ⌥ + P | Ctrl + P |
| 打开／关闭 Agent Hub | ⌥ + A | Alt + A |
| 保存菜单高亮模型为默认值 | Ctrl + S | Ctrl + S |
| 保存菜单高亮思考档位为全局默认值 | ⌥ + S | Ctrl + S |
| 循环权限模式（含从 `plan` 切换退出） | Shift + Tab | Shift + Tab |
| 循环允许的思考档位 | F2 | F2 |
| 全局展开／折叠工具输出（ask 除外） | Ctrl + O | Ctrl + O |
| 展开／收起固定 TODO 区 | ⌥ + T | Ctrl + T |
| 翻页浏览展开的 TODO 区 | ⌥ + PgUp/PgDn | Ctrl + PgUp/PgDn |
| 查看／取回待处理输入 | ⌥ + Q | Ctrl + Q |
| 显式恢复暂停的待处理队列 | ⌥ + R | Ctrl + R |
| 取消当前任务；空闲空输入时双击打开会话树 | Esc | Esc |
| 查看帮助 | F1 | F1 |
| 退出程序 | Ctrl + C | Ctrl + C |

主聊天 TUI 支持 `@本地路径`：文本和目录在提交时读取；图片在路径完成后加载为附件，发送已加载的图片快照。普通提问、Plan、运行中补充和排队消息使用相同规则；CLI、管道和子代理聊天暂不解析引用。

- 输入 `@` 打开项目文件补全，支持运行中使用；Enter 或 → 接受高亮候选。Tab 在候选唯一时补全完整路径，多候选时只延长共同前缀。这些操作都不直接发送。进入目录后输入空格即可结束目录引用并收起补全。默认候选遵守项目忽略规则，显式路径支持 `../`、`~/`、绝对路径，以及 `@"my folder/file.txt"`。本轮只支持完整文件，不解析 URL 或行段。
- `Ctrl + V` 读取系统剪贴板，优先读取复制的图片文件，再读取截图位图，没有图片时粘贴文本；剪贴板为空或没有可用图片、文本时静默忽略，保留当前草稿和选区。终端原有粘贴仍可使用。拖入或粘贴整段有效图片路径也会自动附图，支持空格、引号、shell 转义和本地 `file://` URI；混有说明文字时按文本处理。
- 所有图片入口统一显示橙色的“图片图标 + #编号”。标记不可拆分：方向键整块跳过，删除、剪切和选区替换触及标记时处理整个附件；`Ctrl + U` 同时恢复标记与图片。编号不会因删除其他图片而改变，手输相同文字不会生成附件。支持纯图片和文字混合多图，不自动切换视觉模型。
- 输入框上方横排缩略图，顶部显示编号、底部显示原始尺寸；附件区滚轮或两端箭头横向浏览。仅缩略图支持悬停约 200ms 后显示等比大图，移出缩略图和大图后关闭；继续输入、打开面板或缩放窗口也会关闭。终端按能力使用 Kitty／iTerm2／Sixel 图形协议，不支持时降级为字符色块；缩略图加载和编码均在后台执行。
- tmux 下图片与图像擦除均透传到外层终端，打开或关闭大图不会重传未变化的缩略图。Kitty 使用 PNG 分块传输减少输出积压；iTerm2 优先使用原生图片协议，tmux 内的多段传输需要 iTerm2 3.5 或更新版本。
- iTerm2 预览使用字符格指定显示尺寸，使 Retina 屏幕上的缩略图与悬停大图也按可用区域等比缩放并居中。
- `@图片路径` 在补全确认、空白分隔完成或提交时加载为附件。加载成功后固定图片内容，预览和发送共用同一份快照；磁盘文件修改后须删除并重新附加。加载失败保留原输入，不会发送不完整消息。
- 邮件地址、行内代码及代码围栏中的 `@` 保持文本；`@@name` 向模型发送字面的 `@name`。引用路径须以空白分隔，含空格时使用双引号。
- 读取和解码在后台执行，加载时暂缓提交，Esc 取消并保留草稿。缺失文件、二进制文本或无效图片会阻止整条消息发送。文本／目录沿用 `read` 的额度，分页截断时明确标注续读方式，单行无法放入额度时会报错；目录只带列表，不递归装入正文。图片沿用 PNG／JPEG／WebP／GIF、20 MiB、3200 万像素、单边 8000 像素等比缩放和 GIF 首帧规则。
- 队列保存提交时的内容快照。会话恢复无需访问图片源文件；上方向键召回会恢复粘贴图片，重启后仍然可用。召回的 `@文本文件` 和目录在再次提交时重新读取，图片附件继续使用已保存的快照。输入历史数据库会自动升级，保留范围内的旧纯文本条目仍可召回。
- Linux 剪贴板支持 X11 和启用 data-control 的 Wayland；系统剪贴板不可用或通过 SSH 运行时，使用终端粘贴路径或 `@图片路径`。登录等独立输入面板不接收图片。

工具输出按工具类别显示摘要或有限预览，具体见[工具输出折叠](#工具输出折叠)；模型始终接收原始工具结果，显示限制不会减少模型上下文。

## 终端交互

输入框上沿左侧的运行提示优先显示模型返回的思考摘要标题；首条完整摘要立即展示，后续摘要至少间隔 5 秒更新，期间仅保留最新候选。未完成的普通文本或 Markdown 标题等待 500 毫秒稳定后再展示，避免逐字跳动；即使没有新分片，活动计时刷新也会在到期时采纳候选。摘要提示最多占 60 个终端显示列（约 30 个汉字），超长按完整字素截断并显示 `…`，完整摘要正文仍保留于对话中；相同提示不重复切换。新一轮模型请求沿用本次任务最近显示的摘要，新任务重新开始。

主输入框按自动折行后的显示行数调整高度，正文最多显示六行，空间不足时随窗口高度裁剪。粘贴长文本后立即展开，窗口缩放或删减内容后重新计算；超过六行时随光标滚动。自动折行仅影响显示，不会向提交正文插入换行符。

未指定 `-p` 且标准输入、标准输出均为终端时，`pp` 自动进入 Ratatui TUI：启动页居中显示品牌组合：左侧为保留双翼和中央折线的金蓝双色像素纸飞机，右上为白色像素 `PP`，右下为左对齐的版本号；小窗口使用纸飞机图标搭配 `PP`。首页提示区居中，随终端宽度调整，最宽为 120 列；以柔和金色标题和低对比度细线划分 `Session & workflow` 与 `Keyboard` 两组，浅蓝色加粗显示命令和按键，浅灰色显示说明。首页精选命令与快捷键各 7 项。命令包括 `/model`、`/new`、`/resume`、`/plan`、`/context`、`/compact`、`/tree`，快捷键包括 Enter、Shift + Enter、Esc、Shift + Tab、Tab、↑ / ↓、Ctrl + O。提示区正文达到 75 列时两组并排，否则上下排列，窄屏自动折行。高度紧张时优先使用紧凑标识保留完整提示，空间仍不足时只展示发送、换行和帮助入口；底部提示通过 `/tips` 查看全部斜杠命令与全局快捷键，通过 `/help` 查看命令说明。发送消息后，上方切换为流式结构化对话记录，下方为多行输入框，使用复古绿色（`#7FA66A`）上下横线和 `❯` 提示符。图标采用 Nerd Font 字形，终端需使用支持这些字形的字体。输入框底部状态栏显示估算上下文用量、与模型列表一致的配置引用 `provider/model_id`、思考级别、仅在 Plan 模式显示的叠放方框图标与 Plan 标识（窄屏缩为 P）、启动工作目录和 Git 信息。模型字段只显示当前引用，不附加 override／fallback 等来源后缀；切换来源属于内容栏：切到备用模型时对话记录追加黄色 `Fallback` 提示卡片，说明本次任务剩余轮次由备用模型服务、下一任务回到主模型。`no think` 表示显式请求关闭思考。较长的模型名、路径和分支名会自动缩略。Git 状态每两秒在后台刷新，不阻塞输入：`` 表示分支或分离头指针的提交，`*N` 表示已跟踪的改动条目数，`?N` 表示未跟踪条目数，配置上游时通过 `↑N` / `↓N` 显示领先和落后提交数。非 Git 目录或 Git 不可用时隐藏 Git 信息。手动压缩时，消息区显示 `/compact` 和可选的聚焦说明。动态进度行显示 `Compacting context...`，按 Esc 后显示 `Cancelling`。状态栏继续显示上下文用量。执行 `/new` 后恢复欢迎页；完整快捷键和工具安全说明可通过 `/help` 查看。模型文本及 bash 标准输出、标准错误实时显示，rg/glob 在完成后显示结果，工具进度保留在对话记录中。暂不提供侧栏。助手正文支持流式 Markdown，edit/write 与 ask 使用独立内容块；这些块共用 Transcript 的滚动与恢复。普通对话使用主屏幕，稳定内容随运行逐步进入原生滚动历史，退出只补交未提交部分并将光标交回 shell，不全量重放会话，也不自动展开工具。

部分功能快捷键按 pp 二进制的编译目标选择：macOS 使用 Option（`⌥`），Linux 使用 Ctrl。下文并列键名均按 macOS / 其他系统排列：`⌥ + P / Ctrl + P` 打开模型选择，`Ctrl + S` 保存菜单高亮模型为默认值，`Ctrl + F` 在所有平台收藏／取消收藏菜单高亮模型，`⌥ + S / Ctrl + S` 保存菜单高亮思考档位为默认值，`Ctrl + O` 在所有平台全局展开／折叠工具输出，`⌥ + Q / Ctrl + Q` 查看待处理消息，`⌥ + R / Ctrl + R` 恢复队列。默认模型保存始终使用 Ctrl + S，工具输出切换始终使用 Ctrl + O（macOS 不再使用 ⌥ + O）；使用 Option 的功能不保留 Ctrl 别名，旧组合可由编辑器正常处理。终端必须将 Option 配置为 Alt/Meta（ESC 前缀）；若产生 `π` 等普通 Unicode 文本，pp 保留文本，不猜测为快捷键。`Ctrl + C` 退出、`Ctrl + J` 换行、所有文本编辑键及会话面板键不变；`Shift + Tab` 切档，Option/Alt + Enter 排队行为不变。首页、`/tips`、帮助、菜单和折叠提示中的组合键统一以加号两侧各一个空格显示。

应用自有的 TUI 文案统一使用英文，包括帮助、菜单、通知、skill 管理与 read 摘要，以及这些界面接收的配置保存错误和 skill 诊断。用户输入、模型回复、文件／命令输出、外部 skill 元数据与正文，以及名称和路径保持原文；不限制 Unicode，也不强制模型使用英语。已有 session 中保存的历史工具错误忠实回放，不改写旧日志。共享生产者的配置保存错误和 skill 诊断在 CLI 中也使用英文。

全新安装后，首次常规 TUI 启动会显示全屏外观向导，依次设置 `Icon Style`、`Color Theme` 和 `Tools`。用 ↑/↓ 选择和实时预览、Enter 进入下一步、← 返回上一步。在确认页按 Enter 将三项一并保存到 `settings.yml` 并立即应用。首次可按 Esc 跳过，之后可以随时输入 `/setup`，也可以在终端运行 `pp /setup`。手动打开后 Esc 不会取消向导或放弃修改，需完成设置或用 Ctrl + C 退出。向导无需模型配置。

输入 `/themes` 打开设置面板的 Themes 页。`Icon Style`、`Color Theme` 和 `Tools` 可以独立选择。右侧 ↑/↓ 预览，Enter 保存当前分类并关闭面板。切换分类保留各自草稿，预览使用当前分类的选项。按 Esc 或离开 Themes 会放弃未保存的预览。

主界面的运行提示、Read 摘要、Wait 卡片和子 Agent 面板在 `nerd` 模式下共用 Nerd Font Material Design 单列十二帧描边时钟动画（`U+F1456` → `U+F144B`..`U+F1455`），在 `unicode` 模式下使用标准四帧时钟动画（`◴ ◷ ◶ ◵`），在 `ascii` 模式下使用 `| / - \`，每 120 毫秒切换一帧。Classic 和 Classic2 的工具标题统一以图标和名称开头。Nerd Font 与 Unicode 模式为图标预留两列，ASCII 模式预留一列，名称紧接图标栏。MCP 成功时使用插头／棱形图标，未知工具使用拼图／小方块图标。Read 摘要末尾显示时钟、勾或叉，分组标题 `Read (N)` 显示读取条目数。标题与对应状态图标在恢复和退出滚动历史中同样可见。

用户与助手使用各自的角色背景；助手正文采用 OMP 参考配色：深灰紫背景（`#282A35`）、近白正文与表格边框（`#F8F8F3`）、黄色标题与表头（`#E5E54D`）、绿色行内代码（`#56B97F`）、紫色粗体（`#AE48B6`）和金色列表符号（`#F4BF54`）。助手正文按 Markdown 渲染，fenced code block 按语言标签经 syntect 做语法高亮，read 始终隐藏正文，bash 等普通工具正文保持字面文本，edit、write 与 ask 使用各自的内容块。think 使用独立样式；其他工具保留正文与运行／完成／失败状态。工具采用低饱和度的标识色：Read 为雾蓝，Grep 为青绿，Glob 为灰蓝，Edit 为暖金，Write 为鼠尾草绿，Bash／Bash task 为沙金，Ask 为浅青，Todo／计划提交为灰紫，MCP 为淡玫瑰色。主题色集中在工具名称、图标和 Shell 提示符；Read 路径使用黄色，其余路径与正文使用中性灰，工具卡片共用深灰底色和灰色边框。Grep 与 Glob 左右各留两列内容边距。`Grep:` 标题显示模式、结构化匹配数／文件数和路径，路径放不下时另起一行；匹配正文以 `└─` 与后续缩进排列，浅蓝行号和浅灰匹配行与灰色上下文区分，行号右侧使用竖线分隔，多文件路径分组采用浅灰色。`Glob:` 标题显示匹配表达式和搜索目录（旧会话仍显示原搜索路径），目录层级由原始结果中的标题标记转换为缩进，目录使用浅蓝色，文件名使用浅灰色，路径前缀使用灰色。搜索失败时边框、状态和错误使用红色，旧 stdout 结果仍可展示；搜索卡片不使用 bash 计时 footer。Classic 和 Classic2 的 Bash 卡片顶边框显示工具图标和名称，沙金色 `$` 提示符与浅色命令分开着色，普通输出为浅灰色，运行中的 stderr 为金色，失败后的 stderr 与失败状态为红色；底部仅显示耗时（`Wall`）和超时设置（`Timeout`）。自动加载的 `AGENTS.md` 与实际 `skill://` 读取沿用普通 read 的无边框摘要和分组机制，始终隐藏正文。提示为灰色，错误为红色；颜色输出仍遵循 `NO_COLOR`。

流式输出期间保持输入光标的可见状态，正文更新后恢复其输入位置；普通帧的画面与光标均未变化时不写终端。原生历史提交后，根据实际滚动后的屏幕增量刷新仍需更新的单元格。

成功执行 `/new` 会清理主屏幕与原生滚动历史，并恢复欢迎页；成功恢复会话、会话树回退及 Plan Fresh 交接会清理后重建有效历史。取消或失败不清理，也不删除原始会话文件。普通窗口缩放仅重排当前尾部与面板，已提交历史交由终端保留。

### 桌面通知

任务完成或失败、计划待审阅，以及主 Agent 或子 Agent 的 `ask` 和权限审批等待用户时，pp 可以通过本机桌面提醒。通知只显示事件类型，返回 pp 后可查看结果、回答或审批。

`~/.pp/agent/settings.yml` 中的 `tui.desktop_notifications` 默认是 `background`，只有终端明确报告失焦时才提醒。`always` 也覆盖前台和焦点未知的情况，`off` 关闭通知，修改后重启生效。终端需要支持焦点上报；使用 tmux 时启用 `set -g focus-events on` 并重新连接客户端。

- macOS 在「系统设置 → 通知」中允许发送应用的通知，发送应用可能显示为「脚本编辑器」。横幅是否出现取决于系统的通知和专注模式设置。
- Linux 需要可用的桌面通知服务，以及 `notify-send`（Ubuntu 的 `libnotify-bin` 或 Fedora 的 `libnotify`）。发行包将这两个软件包分别列为推荐依赖。

### 工具输出折叠

显示规则以 [Oh My Pi 0b5c27ab 的 ANSI 路径](https://github.com/can1357/oh-my-pi/tree/0b5c27ab24719c86a5986b95ee55f4e75bc1aaa0/packages/tui/src/tools) 为基准。read 在 TUI、会话树、子 Agent 详情与行模式中均不显示正文，只保留摘要、状态和错误；旧配置 `read.toolResultPreview` 不再影响展示。普通文件 read 摘要由 TUI 使用现有调用／结果在本地生成，不请求模型，也不读取文件；连续成功的普通 read 合并为 `Read (N)` 无边框树形路径／范围列表，单文件省略数量，仅显示 `Read`。图标前留一列空白，运行中显示转动的时钟，全部完成显示绿色勾，失败显示红色叉；使用深灰背景、雾蓝标题、灰色数量与连线、黄色路径，行号范围及其他参数保持浅灰色；分组成功项不显示 `ok` 后缀，运行中、失败与截断提示仍保留。自动加载的 AGENTS 与技能读取同样参与连续 read 分组。失败原因始终显示。read 分组准备结果仅在条目增删、read 内容／状态或完整展示／预览配置改变时重建；输入草稿和窗口宽度变化复用分组标题，运行中仅在时钟帧变化时刷新分组标题，宽度变化仍重新排版，普通主屏幕仅排版尚未提交的尾部，完整历史浏览时按全体条目排版。

| 工具 | 折叠预览 | 展开 |
|---|---|---|
| read（含 AGENTS／skill） | 只显示路径／范围摘要、状态和错误 | 不展开正文 |
| rg | 命中与上下文按文件展示，6 行预算包含省略提示 | 全部已返回文本，长行仍截断 |
| glob／历史 find／plan_find | 前 8 行及剩余数量提示，路径按列宽截断 | 全部已返回文件，路径仍截断 |
| bash／bash_task | 最近 `min(10, max(6, H−20))` 条屏幕行及省略提示 | 完整的已保留输出 |
| task | 派发状态和子 Agent 数量，前 4 个子 Agent 的名称、角色、任务摘要及派发结果 | 全部子 Agent、完整任务说明、共享上下文、运行 ID 和结果地址 |
| edit | 参数生成时逐步预览，默认显示末尾最多 16 条屏幕正文行；提交后最多 8 个 hunk、16 条逻辑 diff 行，再限制为 16 条屏幕正文行；仅超限时另加一行省略提示，不足 16 行按实际高度显示 | 完整参数预览或完整提交 diff |
| write | 参数预览和运行中跟随末尾，完成后保留末尾最多 16 条屏幕正文行；仅超限时另加一行省略提示，不足 16 行按实际高度显示 | 完整写入正文；真实 diff 仍保留在会话事件中 |
| MCP 文本 | 前 4 条逻辑行，长行按列宽截断 | 前 12 条逻辑行，允许自动换行 |
| MCP JSON 文本／结构化结果 | 最多 8 行内容摘要，优先展示名称、说明、路径、计数及错误；数组显示总数与前 3 项的字段值，每项最多 4 个字段；长行按列宽截断 | 树深度 6、最多 200 行、标量宽度 2000，达到限制保留省略标记 |
| todo | 对话流只显示失败诊断，不显示运行中及成功操作提示；清单在输入框上方固定展示 | 通过 TODO 专用快捷键展开，Ctrl + O 不改变清单 |
| Plan 写入／提交及其他工具 | 文本前 4 行或相同额度的 JSON 树 | 文本完整展示，JSON 树仍受限时回退为完整原始文本 |

`H` 是整个终端的高度，未知时按 30 行计算；bash 多行命令另使用包含省略提示的 `max(6, H−20)` 条屏幕行尾窗口。MCP 调用卡片以 `服务名/工具名` 为标题。运行时，标题下方显示按终端宽度截断的 `key=value` 参数行。完成后该行由结果替换，Ctrl + O 在结果前展开 `Args` 参数树。直连与 `mcp_call` 使用相同布局，代理只展示传给目标工具的参数。Classic 与 Classic2 沿用终端背景，省去左侧竖线，通过时钟、MCP 图标和叉号分别标记运行、成功和失败。MCP 文本从内容块中提取后展示，没有文本时优先展示 `structuredContent`，其他非文本结果保留 JSON 回退。JSON 折叠摘要跳过对象容器占位行，使用字段路径展示嵌套值；标量最多 60 列、遍历深度最多 8 层，保留 Ctrl + O 展开提示。摘要在本地生成，不请求模型、不改动原始结果。rg 的计数与截断状态来自结构化结果；旧会话仍可展示原生 stdout。

bash／bash_task 的折叠 Output 区域按实际输出行数增长，没有数据时不预留空行；超过上述上限后显示最新尾行，并额外显示一行省略提示。前台 bash 的新输出持续从底部进入，旧内容从顶部移出，窗口达到上限后不再增长；长行换行后的物理行也计入高度限制。无需展开或操作鼠标，Ctrl + O 可展开完整的已保留输出。后台 start／status／stop 卡片展示该次调用取得的累计快照，不持续订阅后台日志。

所有工具输出（read、ask 除外）共用 Ctrl + O 展开状态，不额外发送切换通知。当前全部历史卡片及后续流式／新工具一起切换；普通菜单和 ask 答题期间也生效，全屏面板和确认框优先消费输入。标题、状态和边框保留；用户消息、助手正文、思考、帮助和提示不折叠。浏览历史时保留顶部卡片及底部跟随状态。`/new`、恢复与历史跳转重建消息区时恢复默认折叠；任务结束、取消和切模型不重置展开状态。

显示策略不写会话、不改变模型接收的原始工具结果。原生滚动历史保留提交时的折叠状态，后续 Ctrl + O 和窗口缩放不重写已经提交的历史。Ctrl + O 临时打开备用屏幕，仍可切换完整会话中的工具显示状态；Esc 关闭浏览并返回主屏幕，后续输出继承全局折叠设置。会话树预览使用完整展示，绕过其他工具的行数／树深度额度和搜索列宽截断，read 正文仍隐藏；普通历史浏览沿用工具预览规则。执行层原本已经截断或未采集的内容无法由展开恢复。


- 助手正文（包括实际可见的 refusal）与思考正文解析 Markdown；思考普通文本保持灰色，语义高亮使用同一套配色：标题、粗体／斜体／删除线、链接、列表／任务项、引用、代码 frame 和表格随流显示；fenced code block 按语言标签经 syntect 做 token 级语法高亮，无语言、未知语言或超过 500 行／64 KiB 的块整行回退纯色；未闭合 fence 的已到达代码即时着色可见。图片只显示 ALT 与 URL，HTML 按字面显示，不执行、不下载或打开链接。表格使用直角完整网格：四周外框、表头与每条数据行之间的横线、列间竖线，单元格左右各留一列边距；按终端列宽缩列并在单元格内换行，过窄时改为 `header: value` 竖排；中文、组合字符、emoji 与续行前缀按 grapheme 布局。用户输入、bash/搜索/MCP 输出、read 错误和 Note 不解析 Markdown。resize 只重新布局已解析文档，用户上翻时新内容不会拉回底部。
- edit 在模型流式生成参数时显示临时卡片，标注 `preview · not saved`；replace 模式逐步展示 `oldText`／`newText`，hashline 模式折叠时仅展示新增正文，展开时保留补丁指令。路径放在标题中，不占正文行数；预览按提交 diff 的行号栏宽度换行，并忽略正文末尾换行产生的空行。预览最多缓存前 64 KiB 参数，超限显示提示；默认显示末尾最多 16 条屏幕正文行，省略提示另占一行，与提交 diff 使用相同正文额度；Ctrl + O 展开已缓存的完整预览。仅提供完整调用的供应商无法提前预览。临时预览在响应结束、重试、失败或取消后移除，不写入会话日志或原生滚动历史；文件仍在完整调用验证通过后原子保存。edit 的真实 diff 和 write 的正文预览均在保存成功后确认，不是写入前审批。edit 使用深色背景与低对比灰色圆角边框，顶边框内嵌金色 `Edit:`、文件路径及 `⟨+N/-N⟩` 统计。正文采用紧凑行号栏，删除为红色、新增为绿色，变更行缩进以点显示，对应替换行的局部变化使用同色背景强调；已知代码扩展名的上下文采用轻量词法着色。真实行号与三行上下文反映 worker 读取的旧快照和实际提交内容；默认额度见上方折叠表。write 的参数预览、执行中和完成卡片共用最多 16 条屏幕正文行的额度，不足时按实际高度显示，仅超限时另加一行省略提示，长行换行也计入限制，避免完成时从较高预览突然收缩；参数预览不设字节上限，Ctrl + O 展开完整正文。write 卡片显示写入正文与字节数，不显示替换前的删除行；真实 diff 仍由 `FileChanged` 保存在 `pp.event` 中。UI 不执行 git，也不读取文件。edit 的相同内容、新建空文件、缺末尾换行、LF/CRLF 与 BOM 保留对应提示。write 的旧快照不可读或非 UTF-8 时仍可按原权限保存，目录同步 warning 属于已提交成功。原有目录／symlink 和并发保存语义不变；diff 不加入模型工具结果。旧日志没有 FileChanged 时不重建 diff，write 使用保存的调用正文恢复预览。

- 新内容块仅在显示层将除 LF/TAB 外的 C0 字符及 DEL 替换为 `�`，TAB 按四列 tab stop 展开；原始助手正文、事件、参数和用户答案保持不变。
### 操作与通知

- 主输入框可编辑时，斜杠命令、已支持的命令参数和 `@` 资源补全始终可用，不受模型输出、压缩、切换模型或取消收尾等后台状态限制；补全只修改草稿，命令执行仍遵守原有忙碌与权限检查。Esc 收起候选后，继续编辑或按 Tab 可重新唤起；浏览输入历史时不自动抢占上下键，按 Tab 可补全召回的草稿。计划面板的讨论输入按正文处理，只提供资源补全；切回输入焦点后恢复候选，从计划列表打开讨论也适用。搜索、授权、ask 等独立面板优先处理自己的输入，主草稿的补全不会覆盖这些面板。

- 操作失败和重大错误以带 `Error` 标题的红色外框卡片追加到主消息栏，正文按窗口宽度完整折行，不自动消失、不替换旧错误，也不受 Ctrl + O 工具折叠影响。错误随消息区滚动，并提交到原生终端滚动历史；上翻时新错误不抢占视口，输入草稿和光标保持不变。终端过窄时优先显示正文，恢复宽度后重新排版外框。使用终端原生选区与复制快捷键复制文字，绕过鼠标捕获所需的修饰键取决于终端；选区可能包含边框，不提供复制按钮或应用内选区。
- 常规成功、会话创建／恢复、模式或工具展开切换、空结果不再产生通知。自动重试等待期在输入框上方显示琥珀色的 `Retrying` 信息框，包含失败次数、原因、剩余秒数和 `Esc` 取消提示。有可用的脱敏详情时会另行显示，例如 DNS 解析失败、连接被拒绝或响应解析错误。详情会按终端宽度换行。倒计时每秒刷新，请求重新开始、成功、失败、取消或切换会话时收起。信息框固定在输入框上方，不随消息区滚动，也不写入会话与历史。命令无效、操作被拒绝、保存失败、连接／任务失败和后台清理失败仍显示错误；已有工具失败卡片不额外重复提醒。面板失败保留选择和未保存内容，在已有提示区反馈，关闭面板后可在主消息栏查看完整错误。非致命 skill／命令扫描诊断仍可通过 `/skills`、`/help` 查看。
- 本地错误只保留在当前界面及终端历史，不写入 session、模型上下文或统计请求；重启或恢复会话不重放这些提醒。既有 `pp.error` 任务失败元数据仍保留用于审计，不再次触发通知。`/new`、恢复和历史跳转按原有规则重建消息区。旧 `notification_show_countdown`、`notification_timeout_seconds` 配置键已弃用，仍接受原有类型与范围校验，但不再控制显示；CLI 输出、诊断日志和实际自动重试行为保持原状。
- 空闲时 Enter／⌥ + Enter / Alt + Enter 立即发送非空草稿；运行中 Enter 补充当前任务，⌥ + Enter / Alt + Enter 排队为后续独立任务。主输入框内 Shift + Enter 或 Ctrl + J 插入换行，Shift + Enter 优先于补全／队列菜单和发送。pp 启动时同时请求 Kitty 键盘协议（`CSI > 1u`）与 xterm modifyOtherKeys mode 2（`CSI > 4;2m`，tmux 只认后者），并在 stdin 前装一层伪终端翻译，把 tmux 默认 `extended-keys-format xterm` 的 `CSI 27;mod;code~` 改写为 `CSI code;mod u`；两者都不支持的终端忽略请求，仍可用 Ctrl + J。tmux 内必须 `set -s extended-keys on`（3.7+ 实测），外层终端 terminfo 未定义 `Eneks` 时（Ghostty）再加 `set -as terminal-overrides 'xterm*:Eneks=\E[>1u'`，让 tmux 向外层请求扩展按键；iTerm2 需保持 *Apps can change how keys are reported* 开启（其 Kitty 协议支持）。粘贴保留多行且不会自动发送。输入框使用终端原生光标，为拼音等输入法提供插入位置。菜单关闭时，↑/↓ 优先在输入框的显示行间移动（包括自动折行）；到达首行后再按 ↑、到达末行后再按 ↓，才浏览已提交的输入历史，支持继续编辑；↓ 越过最新一条会恢复浏览前的草稿和光标，历史两端不循环。运行中也可浏览输入历史，忙碌时被拒绝的提交与授权面板的按键不计入历史。所有项目和会话共用 `history.db` 中的一份输入历史，按写入顺序最多保留最近 200 条。首次升级会合并各工作目录的旧记录，删除超出上限的较早记录。启动时先加载最近 100 条，浏览到最早一条后再按 ↑ 可异步加载剩余记录。历史记录保存 TUI 已接受的输入原文，保留原始 slash 命令和 `!` shell 模式，多行与重复提交均按原样各自记录，不做去重。`/new`、`/resume` 与 `/tree` 不清空这些回忆，也不把重放的历史消息再次写入；恢复会话只重建可见对话，不恢复输入历史、草稿或历史浏览位置。无法打开 `history.db` 时会提示不可持久化，本次进程仍可在内存中保留最近 200 条输入。菜单展开时，↑/↓ 仍用于选择菜单项。
- Shift + Tab 按 `no think → low → medium → high → xhigh → max → no think` 循环切换思考级别，立即登记待生效档位并在下一次普通模型请求前应用，随后更新状态栏；空闲时随即应用，草稿、光标和输入历史浏览位置始终保留。选择菜单展开时不切档。⌥ + P / Ctrl + P 打开模型菜单，清空主输入框并聚焦列表上方的独立搜索框，供筛选和 Tab 补全；Esc 取消或 Enter 确认后恢复原草稿和光标，切换失败也保留。忙碌时同样可以用 Shift + Tab 与 `/effort LEVEL` 切档，不进入阻塞状态、不清空或移动草稿，不支持的档位仍在本地拒绝。模型菜单可以打开，确认后登记待切换模型，在完整回复及整批工具结果提交后自动生效。F1 显示与 `/help` 相同的帮助，忙碌时也可打开。帮助显示在对话区，底部输入框可继续编辑。用 `PgUp`／`PgDn` 或滚轮浏览帮助，按 Esc 或 F1 关闭并保留草稿，提交输入也会关闭帮助。三个快捷操作均忽略长按重复事件；skill 面板优先处理自身按键。Ctrl + N、Ctrl + U、Ctrl + W 沿用编辑器既有行为。
- 在光标所在的空白分隔 token 中输入 `@`，立即在输入框上方按目录层级浏览项目文件：只显示当前目录的直接子项，目录在前并以 `/` 结尾，Enter 或 → 进入高亮目录，Tab 可进入唯一匹配的目录，← 或选择 `../` 返回上级（根目录下 ← 保持原位）；进入／返回目录时同步将当前 `@` 引用补全为对应的目录路径（如 `@src/tui/`），光标停在路径末尾，不添加空格、不发送消息，也不重新扫盘；返回根目录时恢复为 `@`。继续输入按当前子树内的相对路径做大小写敏感的子串筛选，匹配到深层文件时仍逐级显示其祖先目录，不再平铺后代文件。↑/↓ 选择，Enter 或 → 接受高亮文件，Tab 可补全唯一匹配的文件。多候选时 Tab 只延长共同前缀，保留候选菜单，`../` 不计入候选。接受完整文件路径时**只插入完整的 `@文件路径`，不发送消息、不读取文件正文、不上传附件**，随后再次 Enter 才发送编辑好的原始文本。含空白、双引号或反斜线的路径使用 JSON 引号，例如 `@"docs/my file.md"`；补全目录时光标停在闭引号前，仍可继续输入筛选或选择子项。补全只替换当前引用，保留多行草稿与其他引用。邮箱、`@@foo` 和光标位于闭引号之后的 `@"…"` 不触发菜单。候选根为启动／恢复会话的工作目录，不向上扩展到 Git 根；后台枚举遵守项目内 `.ignore`、`.gitignore` 和 `.git/info/exclude`，包含未被忽略的隐藏常规文件，不列出 `.git` 或符号链接。每次重新激活时重新扫描，同一次选择中的筛选不重复扫盘；扫描期间 Enter、Tab 与左右方向键不提交或移动光标，根目录无可选文件或无匹配时 Enter 按普通提交处理；子目录无匹配时保留 `../` 供返回上级，只有包含可选文件的目录才会列出。Esc 收起菜单并保留草稿，迟到的扫描结果不会重新打开；普通行模式和 `-p` 不提供文件菜单，`@` 文本原样发送。
- 运行中补充（Steering）仅在首次普通请求前或完整模型回复／整批工具结果提交后应用，不打断 SSE、工具批次、ask 或临时摘要；每个边界领取固定批次，后到消息等下一边界。补充沿用当前任务的请求额度、activity 和后台服务；FollowUp 每条独立启动任务，有新额度和取消 token。同类型保持 FIFO，Steering 优先于尚未开始的 FollowUp，但不抢占已开始的任务。入队成功才清草稿并向 `history.db` 记录一次原始输入历史；对话只在真正应用后回显。⌥ + Enter / Alt + Enter 需终端发送可区分的 Alt + Enter（ESC 前缀后接 CR）；不支持的终端不会自动改键或猜测两次独立按键。
- ⌥ + Q / Ctrl + Q 查看／关闭待处理列表，标签为 `Steer #ID`／`Queued #ID`，预览只显示原输入首行（最多 120 个 Unicode 字符）。↑/↓、Home/End、PgUp/PgDn 选择；Enter 取回原输入到编辑器末尾，要求编辑器每一行都完全为空（空格也不允许），不记录新历史、不发送、不重新展开模板。已被 worker 领取的项不能取回；Tab 不取回，Esc 只关列表，编辑／粘贴先关闭列表再修改草稿。ask、skill、session、tree 和临时模型面板优先消费按键。输入栏显示 `Steering: N · Queued: M`；窄屏优先保留 context、临时状态、队列摘要，再显示可选 token 指标。
- 取消或失败会保留未应用队列并暂停；即使最终回复赢得与 Esc 的竞争，取消意图也不会自动启动积压任务。仅空闲时 ⌥ + R / Ctrl + R 显式恢复，保留正在编辑的草稿；暂停期间新消息继续入队，不绕过旧队列。收尾期间拒绝新模型输入，但仍可查看／取回。存在待处理消息时，`/new`、`/resume`、`/tree` 和空输入双 Esc 均被阻止，须先取回消息。空闲时模型／思考档位仍可切换，后续任务使用当前配置。队列只存在内存中，退出不执行／等待它；恢复只重放已应用的普通用户历史，不重发旧队列或草稿。行模式与 `-p` 不增加并发输入或这些快捷键。
- Ctrl + A / Ctrl + E 分别跳到当前行首 / 行尾；Ctrl + K 删除光标到当前行尾的内容，在行尾或空行按下时删除换行符并接上下一行，因此可连续按下逐行删除。左右键、Home/End、Backspace/Delete 继续支持中文和 Unicode 文本编辑。
- 输入框随显式换行增长，最多六行；长行自动折行，超过高度后滚动编辑视口。窄屏优先保留上下文用量，依次缩短目录、隐藏 Git、缩短模型名；短屏优先保留输入与状态，恢复尺寸不会丢失草稿。
- bash 使用暗色圆角边框卡片：命令区按 OMP 18.19.0 的默认 Pseudo 风格展示：逻辑换行与显式 `;` 各占一行且不画任何连接符——两者的实际连接符就是 `;`，即顺序执行、前一条失败不阻止后续；只有 `&&`／`||` 才把后续行缩进并显示 `and`／`or`，以 `&` 结束的语句组只在首行前置 `spawn`，`if`／`while`／`until` 条件内部的同类分隔仍内联显示为 `; `，作为 and-or 列表末段的 `|| true`／`|| :` 折叠为上一行末尾的 ` may fail` 徽标（真实连接符仍是 `||`），简单管道用 `→` 连接，末级 `head`／`tail` 简写为 `⇡ first N`／`⇣ last N`；`echo`／`printf` 显示为 `print(…)`，条件、循环、函数和文档保留结构与语义着色（管理调用复用原后台卡片）。旧结果缺少展示快照时保留 `$ command` 原文，`Output` 横线分隔命令和灰色输出，底部前台显示耗时与退出码、后台快照显示 `Task bg-N: status`；运行中显示 running，失败保留错误和退出信息。后台卡片按最后一次快照显示进程状态；running 仅表示进程存活，不表示服务就绪。输出按屏幕行保留有限尾部（见上方折叠表）及省略提示，Ctrl + O 全局展开或折叠工具输出，不改变输入草稿；退出时保留既有显示状态，不自动展开或重新输出整段工具历史。think 默认以无标题、无边框的形式显示在独立暗色背景上，与最终回答分开；正文同样经 pulldown-cmark 解析，加粗／行内代码／代码块／表格等语法按助手正文样式高亮，代码块同样按语言标签做 syntect 语法高亮，普通文本保持灰色。是否返回可读思考取决于服务端和模型；`/effort` 仍只控制思考级别。行模式和单次任务将思考文本写入 stderr，stdout 保持为回答正文，均不添加 ANSI 控制序列。Responses 摘要使用 [官方流式事件](https://developers.openai.com/api/reference/resources/responses/streaming-events)。
- 命令区的运行指示、失败叉号、非零 `exit N` 和逐命令耗时来自嵌入式解释器的真实执行事件；重复调用与循环按语法节点聚合，短路／未选择分支淡化，取消或观测中断不补造成功状态。命令耗时不足 5ms 不显示，不足一秒显示整数 `ms`，其余显示两位小数秒数；循环显示实际迭代次数。字面量外部 shell 程序可展开显示语法，但没有内部执行事件时不显示内部结果。转换只影响展示，不改写实际命令；常量仅在可证明条件下内联，不读取宿主环境。分析超过 4096 个节点或 64 层嵌套时回退原文。`shell` 最终展示快照随现有工具展示结果恢复，不进入 Chat／Responses 模型请求；瞬时快照不逐帧写入会话。后台命令区沿用该次 start／status／stop 取得的累计快照。
- bash 卡片的状态信息位于底边：运行中按秒刷新 `Elapsed: Ns`，结束后显示 `Wall: N.NNs`；仅前台命令显示配置的 `Timeout: Ns`。成功退出不显示退出码，非零退出显示 `Exit: N`；取消、超时或非零退出标为失败，底边保留相应状态及可用的 `Artifact` ID。
- 同一用户任务内，后台 bash 的后续 `bash_task status/stop` 复用启动时的 Bash 卡片，累计输出在原框内更新、滚动和展开／折叠，不反复追加状态卡片；没有对应启动卡片时，首次查询建立卡片。卡片标题显示后台任务 ID 与进程状态，查询失败在原框显示诊断并保留此前输出。任务收尾后固定最后快照，原始工具调用及结果仍完整保存。
- 滚轮每次滚动三条物理行，PgUp/PgDn 按页滚动，不移动输入光标或改变草稿，指针位于输入框时也生效。上翻进入临时备用屏幕，新输出不会抢占视口。下方仍有内容时，对话区底部显示 `Jump to bottom (click) ↓`。点击按钮、滚回底部或按 Esc 均可返回主屏幕并恢复跟随。临时面板不提交为原生历史，错误卡片随消息提交，面板打开期间暂停主屏幕历史提交。运行中仍可编辑草稿，派发排队任务时保留新草稿和光标。
- 命令、模型、思考级别和文件菜单展开时，滚轮仍滚动历史，不改变菜单选择。普通点击、拖动和水平滚轮不操作消息区。TUI 捕获鼠标，绕过捕获以使用终端原生选区／滚动历史所需的修饰键取决于终端。
- 单行 slash 命令与行模式共用注册表，具体命令见上方速查表。未知名称及内置命令的非法参数只报本地错误，不发送模型。名称区分大小写；忽略首尾空白，`/model` 参数中的内部空格和 `/` 保持原样。多行 slash 草稿作为普通任务发送。
- `/tips` 按 `Commands` 和 `Shortcuts` 分组展示全部斜杠命令和全局快捷键，组内按忽略大小写的字母序排列。TUI 与 `/help` 共用对话区面板，按终端宽度排版，支持 `PgUp`／`PgDn` 和滚轮浏览。底部输入框可继续编辑、粘贴和补全，按 Esc 或 F1 关闭并保留草稿，提交输入时返回对话。面板内容不进入原生滚动历史。行模式输出带分组标题的对齐列表。打开提示只在本地执行，无需模型配置，不写入会话记录。
- 退出时仅在内存中生成最终画面，切回主屏幕与完整会话回放使用同一次终端同步更新（DEC 2026）；支持该协议的终端会隐藏中间画面，减少闪烁。退出后仍保留完整历史、草稿和状态栏；不支持同步更新的终端按原有方式显示回放。
- 流式正文最多约每 33 ms 更新一帧，输入优先按有界批次处理。正文 Markdown、代码高亮和折行由独立排版线程计算；期间显示有限纯文本尾部，完整正文始终保留。过期会话、替换正文或旧宽度的结果不能覆盖当前显示，原生历史仅在终稿布局就绪且输出成功后确认；每轮最多提交 64 行历史，避免连续刷屏阻塞输入。代码高亮复用完整行的语法状态，仅重算新增行和变化的末行，保留 500 行／64 KiB 护栏；LRU 最多 64 块、缓存源文本最多 8 MiB，窗口缩放只重新折行。
- 输入框上方的选择菜单（`/` 命令补全、`/model `、`/effort `、`@` 文件选择、⌥ + Q / Ctrl + Q 待处理消息）统一使用 `crates/pp-tui-render/src/menu.rs` 中的 `SelectionMenu` 组件，业务层只提供选项数据和确认动作。斜杠命令名和参数补全占用独立区域，候选底边紧贴输入框上沿，TODO 和状态提示排在候选上方。文件补全和待处理消息菜单覆盖对话区底部。菜单使用无外框列表，`@` 文件菜单左侧留出四列空白，使用单列亮白色文字，选中项及箭头使用黄色并加粗，不重复显示路径，不显示底部快捷键提示。其他菜单使用两列列表，左列按最长候选名称的实际显示宽度对齐（最多占终端一半宽度），与说明之间留八列空白，右列使用剩余宽度；选中行以浅蓝色文字和箭头突出，其余候选与说明为灰色，普通菜单的当前值显示 `(current)`，模型面板改用名称后的图标，菜单与输入框之间使用灰色分隔线。菜单打开和收起时，输入框与底部状态栏的位置保持固定。斜杠补全从对话区借用行数，收起后归还。多行草稿仍按原有规则决定输入框高度。主输入框补全最多显示八条候选，窄屏截断说明，短屏优先保留输入和一行对话，候选随选择滚动。带快捷键提示的斜杠补全将提示放在候选上方。↑/↓、Home/End、PgUp/PgDn 导航且不循环，主输入框中按 Tab 时，候选唯一则补全完整值，有多个候选则只延长共同前缀，无法继续延长时保留原输入。Tab 在待处理消息列表中无操作，Enter 确认当前项；Esc 收起列表并保留草稿，普通补全菜单下次编辑时重新显示，队列列表须 ⌥ + Q / Ctrl + Q 显式打开。输入 `/` 展开命令菜单，内置命令和自定义命令均按名称匹配，忽略大小写。有前缀命中时只显示这些候选，完整匹配排在最前。无前缀命中时，先显示子串匹配，再显示字符按顺序出现的非连续匹配，例如 `/MDL` 匹配 `/model`、`/PLS` 匹配 `/plan-list`。同类保持原有顺序。左列直接显示 `/command`，不附加命令图标。Tab 补全唯一候选或 Enter 确认时使用候选的原始名称。
- 输入 `/model `（命令后加空格）会清空主输入框，并打开紧贴其顶部向上展开的模型浮层，自动聚焦独立搜索框。浮层覆盖 TODO 等底层内容而不挤压原有布局，关闭后恢复显示。列表显示 `provider/model`，默认与当前状态均使用名称后的图标标记，底部操作提示行说明图标含义：金色星标 `` 表示收藏，紫色书签 `` 表示默认，绿色勾选 `` 表示当前；图例与列表图标配色一致，窄屏优先保留图例并缩短操作提示；默认与当前可分别标在不同模型上。Ctrl + S 保存时保持菜单、筛选内容和高亮选择，成功后更新 default 标记，失败保持原标记。浅蓝色文字和箭头突出选中项。`/model` 后按 Enter 也能展开，默认选中当前模型。收藏模型名称后显示纯金黄色 Nerd Font 实心星标 `` 并优先排列；非收藏模型按 `agent.db` 记录的模型请求次数从多到少排列，次数相同则保持模型目录顺序，整个面板最高 15 行，包含搜索框 3 行、模型列表最多 11 行和底部操作提示 1 行，打开时按模型总数确定高度，后续筛选、清空查询或无匹配结果均保持高度不变；小终端按可用高度裁剪，恢复尺寸后还原原定高度；长列表显示滚动条并随选择滚动。↑/↓、Home/End、PgUp/PgDn 导航，面板内滚轮移动选择，Enter 选择模型；当目标模型支持多个思考档位时，面板原地切换到 effort 选择步骤（支持 ↑/↓、←/→、Tab/Shift+Tab、Home/End 与滚轮，Esc 返回模型列表并保留搜索词，Enter 确认模型与档位）；若模型仅支持单一 effort，则跳过该步骤自动选中并立即应用。Esc 收起；从命令进入时主输入框保持空白，从快捷键进入时恢复原草稿。在独立搜索框中输入按引用或实际模型名进行忽略大小写的包含筛选，查询两端空白忽略，清空查询显示全部模型；无匹配时显示 `No matching models`，Enter、Tab 和 Ctrl + F 不执行操作。Tab 补全引用但不切换；Ctrl + F 收藏／取消收藏高亮模型，保存到 `agent.db` 的收藏表后才更新星标和排序，重排后仍高亮原模型，失败保留原状态；已移除模型的收藏引用保留但不展示，不影响启动。模型菜单使用亮灰白名称、较亮灰色说明及加粗亮蓝色选中项；Ctrl + S 将高亮模型保存到 `agent.db` 的默认模型偏好。任务运行时也可保存，当前请求不会中断或重发。跟随默认值的会话从下一次请求开始使用新模型，手动 Override 继续优先。保存使用数据库事务，提交成功后才更新标记；失败显示错误并保留原状态。菜单底部显示快捷键提示；通过 ⌥ + P / Ctrl + P 打开时，保存后仍保留菜单，按 Esc 恢复原草稿和光标。面板内的多行粘贴将换行归一为空格，仅更新搜索框，不作为任务发送；搜索词不进入输入历史或模型上下文。后台完成切换后才更新状态栏，历史和确认后新编辑的草稿均保留；运行中确认模型只登记待生效目标，不取消请求、不清空新草稿、不自动重发已完成任务。当前模型与待切换目标分开展示，成功 checkpoint 后才更新当前模型；同一目标的连续修改以最新成功校验／保存的修订为准。`/new` 仍在后台确认后清空历史和草稿。
- 模型请求次数只用于 `/model` 菜单排序，不代表用户任务数或模型选择次数。计数从迁移完成后开始，每次实际尝试发送的逻辑模型 API 请求加一，包括工具续轮、摘要、审查、子 Agent，以及发送后的失败和取消；同一逻辑请求的建连重试只算一次，发送前取消、授权校验失败和仅打开模型面板或切换模型不计数。计数保存在 `agent.db`，与独立维护的 `stats.db` 互不依赖；`pp gc` 清理统计请求或统计写入失败都不影响该计数。计数写入失败只给出脱敏警告，不改变已发生的模型请求结果，也不重试请求。收藏组始终在前，两组内均按次数降序，同次数保持模型目录顺序。
- 运行中按无修饰键的 Esc 取消当前任务，不退出 pp；已有面板或菜单优先消费 Esc。收尾期间显示 `Cancelling...`，仍可编辑草稿、滚动、F1/help、Ctrl + O 或退出，但不能提交／排队新任务或 `/new`；模型与思考档位仍可就地切换并在下一次请求前生效。收尾完成后保留草稿、光标、输入历史、已完成的工具结果和文件修改，只显示取消状态行，不向对话追加提示块；不重试、不回滚。每个任务使用独立取消 token，已提交的最终回答不会被迟到 Esc 改成取消。行模式和 `-p` 不提供取消入口。
- `/quit` 或 Ctrl + C 退出整个 pp：先停止受管理后台进程组并等待它们收尾，正常退出码为 0；真实清理失败返回错误。恢复终端后，全部对话记录按退出时的终端宽度写入普通终端的滚动历史，保留原有颜色、缩进、分隔线、流式片段、工具输出及错误，末尾保留输入框、未提交的草稿、菜单和状态栏；可以向上滚动查看超出一屏的历史。保留长度受终端自身的滚动历史容量限制。退出不等待整个 agent worker、阻塞中的模型请求或其他前台工具；受管理后台清理不依赖 UI 事件回调。其他前台 bash 子进程仍无 Ctrl + C 清理保证，需要任务级前台受控清理时应先按 Esc 等待收尾。文件修改不会回滚。
- `-p/--prompt` 执行一次任务后退出，不解析 slash；可与 `-r ID` 联用追加任务，不能与 `-c` 联用。stdin 或 stdout 任一不是终端时使用行模式，不启用 raw mode 或备用屏幕。启动参数中的 `/命令`（或 `!` 命令）在行模式首条执行前不打印提示符，不进入输入历史；解析错误或未知命令（含未安装的文件命令模板名）非零退出，错误文本含 `unknown command: …`，不影响用户键入行的静默忽略语义；未知命令在 TUI 中只提示并保留草稿。行模式 `/model` 列出模型，`/model provider/model` 切换。stdout 流式输出所有可读助手正文，包括工具前文字，每个非空轮次补一个末尾换行，完成时不重复回放；无非空正文时才显示拒绝文本。帮助、命令响应、错误、工具状态和思考写 stderr，进程流使用 `[{name} stdout]`／`[{name} stderr]` 标记，不添加 ANSI。显示写入失败会在 Agent 保存历史和工具结果后返回。

### Todo 任务清单

`todo` 是模型工具，不是 `/todo` 用户命令。普通 Execute 会话支持 `init/start/done/rm/drop/block/unblock/append/view`；每次只提交一个 `op` 对象。任务按完整原文、阶段按完整名称匹配，不使用生成的任务 ID。`init` 可接受 `list:[{phase,items}]` 或平铺 `items`；显式 `list:[]` 清空清单。普通清单要求阶段名及任务原文唯一。普通清单与计划任务均支持 `occurrence`：在完整 `task` 与可选完整 `phase` 筛选后，从 1 开始选择匹配项；超出范围时报错并保留原清单。`init`、`append`、`view` 不使用该定位参数，附带合法值不会因此失败。错误不会部分安装修改，`view` 只查看、不推进执行指针。

普通清单与计划任务均支持多个 active：`start` 只启动目标任务，成功修改、计划同步和会话恢复均保留已有进行项；没有 active 时仍自动启动最前 pending。并行工作启动后、调用 `wait` 前，模型应逐项标记实际进行中的工作；已派发且正在执行的子任务不因父 Agent 等待结果而变为 blocked，验收通过后才标记完成。乱序完成不会重新打开 completed；`block` 记录可选原因并跳过该任务，`unblock` 解除阻塞。`start` 可以显式重开已关闭任务。`drop` 将任务标记为 abandoned，`rm` 移除任务；普通清单的关闭计数包含 completed 和 abandoned。

清单随会话保存、恢复和压缩保留；普通清单也随会话树目标恢复。进入／离开 Plan 或 `/new` 清掉当前清单，不保存隐藏的旧列表。TUI 在输入框正上方固定显示 TODO 区，与对话区同宽，新消息滚动时固定区在原处更新。灰色树形连线连接阶段与任务，不再绘制底部封口线。标题显示关闭数量与展开／收起快捷键，空间不足时先精简操作与状态文字以保留快捷键。收起时保留可见任务的阶段行，空间允许便显示连续三项，进行项尽量居中，清单首尾用相邻项补齐；不足三项时全部显示，长名称按可用宽度截断，阻塞项保留原因。macOS 使用 `⌥ + T`、其他平台使用 `Ctrl + T` 原位向上展开／收起，展开最多占终端高度的三分之一。展开视图展示阶段、任务和阻塞原因，换行及显式换行均延续竖线并与任务正文对齐，窄窗口缩短树枝。进行中任务与阶段使用亮黄色，任务加粗；待办及放弃项为灰色，阻塞项为金色，完成项与已完成阶段保持绿色，正文不加删除线。三列选择框使用 `[ ]`／`[]`，阻塞为 `[!]`。展开、状态更新或宽度改变后尽量将当前任务滚动至中部；鼠标在清单内时滚轮仅滚动清单，功能修饰键配合 PgUp/PgDn 翻页。普通输入仍进入主输入框，Esc 保持取消任务／关闭现有面板的行为，Ctrl + O 不控制 TODO。

全部完成后保留用户选择的展开状态，标题前显示绿色 `` 与 `Complete`；收起时仍显示最后三项，不再只剩摘要。包含 abandoned 时使用 `Closed`，计数仍包含 completed 与 abandoned。空清单不占空间；小窗口按可用空间减少可见项，连阶段行都放不下时只保留一行任务，空间仍不足时隐藏，保证输入框和状态栏。菜单与 ask 保持交互优先级，完整计划、会话树等临时面板隐藏 TODO，关闭后恢复。对话流、会话树预览及原生滚动历史只保留 todo 失败诊断，不显示运行中及成功操作提示，也不插入完整任务卡片；执行提醒仍保留。恢复和树跳转从最终 workflow 状态重建固定区并默认收起，不从历史工具结果猜测当前状态。固定区只读，运行时快照不写 journal，不增加 TODO 文件或配置项；CLI 输出不变。

Execute 终答时仍有 pending/in_progress、且不是等待用户回答时，运行时以 developer 消息提醒继续，每次 run/continue 最多三次。发出提醒后，必须先有工具结果才允许再次提醒；只终答、不使用工具不会循环催促。queued steering 优先，不消耗提醒次数；提醒续做不提前清理后台任务。Plan 草稿、只读历史计划、全 blocked 或全 closed 清单不提醒。CLI 的清单与提醒写 stderr，stdout 仍只有助手正文。

### Plan（仅 TUI）

普通任务默认 **EXEC**。空闲时输入 `/plan` 切换到 **PLAN** 待命：只进入模式，不创建计划身份或 Markdown 文件；第一条用户任务才建立计划绑定，之后的普通输入和 steering 继续同一绑定。再输入一次 `/plan` 退出 Plan 回 **EXEC** 并解除当前计划/审阅绑定；已保存的草稿文件和目录原样保留，不标记 Abandoned、不删除、不改名。已提交任务但尚未通过 `write` 首存时，退出会显示“放弃未保存的修改？”本地确认框，默认选中“取消，继续规划”；Enter 确认当前选项，Esc 取消，只有显式选中“放弃修改并退出”才解除绑定。确认不调用模型，不生成计划文件，也不删除已保存文件或对话历史；确认期间输入与粘贴不会发起任务，原输入草稿保留。空待命或已保存草稿可直接退出。也可输入 `/plan 调研登录流程`，先确保进入 Plan 再将 `调研登录流程` 作为用户消息发送；已在 Plan 时直接继续当前草稿，不暗中切出或新建计划。提示词可包含多行，输入历史保留原始命令。参数恰好为 `view` 时只查看当前计划，未保存时显示 `No saved plan.`；恰好为 `new` 或 `off` 时只报本地错误 `Use /plan to toggle; manage plans with /plan-list.`，不进入 Plan、不发模型请求；其余非空正文均作为提示词。切换失败或取消时不发送提示词，输入框为空时恢复该命令，已有新草稿则保留新草稿，可从输入历史取回原命令；退出失败不改变重试方向，下一次裸 `/plan` 仍执行离开。模型只能调研、询问关键产品取舍并保存计划，不能切换模式。忙碌或有 pending 输入时不能切换／批准；带提示词的 `/plan` 同样拒绝且保留草稿，不排队成后续执行动作。

Plan 主 Agent 可使用 `read`、`rg`、`glob`、TUI `ask`、`write`、`plan_submit`、只读 LSP、子 Agent 工具，以及已启用且连接成功的 MCP 工具。未列入 `read_only_tools` 的 MCP 工具沿用 Execute 的写档审批。`write` 仅接受 `path` 和完整 Markdown `content`：首次保存使用当前项目对应的 `~/.pp/plans/<hash_id>/drafts/<英文 kebab-case 名称>.md`（其中 `<hash_id>` 为项目规范化绝对路径的 SHA-256 前 64 位，按 `xxxx-xxxx-xxxx-xxxx` 格式化为 16 位小写十六进制并用 `-` 分成 4 组），后续使用工具返回的绑定路径；标题从首个一级标题提取（缺失时使用文件名），保留登记、同名冲突和外部修改校验并返回路径。技能同样通过 `read` 读取。Plan 在执行层拒绝所有 todo 调用（包括 view），独立 reviewer 同样不暴露 todo；提交后同批剩余调用全部拒绝。执行层拒绝内置 shell、edit、旧 find 和未发现的 MCP 工具。进入与恢复 Plan 都会连接已启用的 MCP 服务，并复用当前进程已建立的连接。MCP 进程回收失败会阻止模型请求，可重试 `/plan`。

默认沙盒读取范围下，Plan 模式可用 `glob({"pattern":"**/*.md","path":"~/.pp/plans/"})` 免审批查找当前项目的计划。直接搜索其他项目的计划目录仍需审批。

Execute／Plan／Review 共用只读进程内 `rg` 和 `glob`。`glob` 使用必填匹配表达式 `pattern` 和可选目录 `path`（默认当前工作目录），另支持 `hidden`、`gitignore`、`limit`；`path` 只接受单个字面目录，不能传 glob 或多个范围。默认包含隐藏文件并遵守忽略规则；无分页，结果按修改时间排序，最多 200 项和 50 KiB。裸 `*.rs` 递归匹配，`src/*.rs` 仅匹配直接子项；五秒协作式超时返回部分结果及提示。read/skill 仍沿用现有读取权限，**不是凭据访问沙箱**。

计划正文由 AI 选定的英文 kebab-case 文件名保存在用户级 `~/.pp/plans/<hash_id>/drafts/<file_name>.md`，首次保存才创建目录／文件，不写入项目工作区，也不修改 `.gitignore`。正文须为非空 UTF-8、无 NUL、最多 262,144 字节，新计划只使用 H2 分组和 H3 任务标题，两级标题都不编号，例如 `### [] 实现接口`。任务依赖用完整标题引用。可并行的任务划分独立写入范围，并明确实际依赖。旧式 `- [ ]`／`- [x]` 列表任务仍可执行，代码围栏中的示例不计入清单。保存使用目录句柄、NOFOLLOW 和原子提交，拒绝符号链接／特殊文件；同名首次创建不覆盖。后续写入要求已登记磁盘字节与当前快照匹配，避免覆盖外部编辑。

Plan 阶段只讨论、编写和审阅计划 Markdown，不生成 TODO 投影或快照，也不展示输入框上方的 TODO 固定区；载入、恢复、继续讨论和删除草稿均遵守这一规则，旧会话残留的规划清单在恢复时清理。仅在本地批准并进入执行后，运行时才从批准正文初始化 TODO。H2 标题作为阶段，重复标题保留各自的文档区域；H1 重置为默认 `Tasks`，较低级标题继承当前阶段。仅有任务的区域生成阶段，围栏示例不产生任务。

模型 `plan_submit` 成功后补齐整批 call-ID/results、同步 native history 和 Ready workflow，然后停在审阅边界，不再发总结请求。计划正文显示在输入框上方，原输入草稿保留。正文预览使用直角细框，五项操作独立放在下方的圆角框中，两区之间留一行空白；目录、正文、操作区和输入框中，获得焦点的区域边框高亮，其余边框淡化。操作项不显示序号，也不显示数字选择提示；选中箭头始终保留，切换焦点不会清除选择。输入框上沿不再显示 `Plan ready · /plan view to review` 提示。默认聚焦操作区并选中第一项可用操作，↑/↓ 选择时跳过灰色禁用项，首尾不循环；Enter 确认，也可按 1–5 选中可用项再按 Enter，禁用项的数字键不改变选择；Tab/Shift+Tab 依次在操作区、输入框、正文与目录间切换，正文支持 PgUp/PgDn／滚轮滚动。在输入框中 Enter 发送内容继续讨论计划，Ctrl + J 换行；在操作区开始输入普通文字也会转入输入框。五项严格按以下顺序显示：

上方预览拆成左侧 `TOC` 目录框与右侧正文框，目录通常占 26 列（较窄时最多占窗口三分之一），不足 60 列时收起目录。目录按 Markdown 标题层级缩进，支持 ATX／Setext 标题，忽略代码块中的示例标题；无标题时显示 `No headings` 并跳过目录焦点。目录聚焦时 ↑/↓、Home/End、PgUp/PgDn 选择章节，Enter 跳转正文，不触发批准或模型请求；正文滚动时目录高亮当前章节，长目录跟随选择滚动。Plan／Review 各有独立目录、选择与滚动位置，窗口缩放后跳转使用重新排版的实际行号。只读 `/plan view` 和 Done 预览同样提供目录，Tab/Shift+Tab 在正文与目录间切换。

1. **Execute in a new session**：Fresh，新 session；只发送完整批准计划及固定实施／更新 TODO 规则，正常加载系统、当前项目与技能规则，不带原始需求、调研聊天、旧调用或 reviewer 报告。
2. **Execute with context (120K/500K)**：括号显示当前会话的估算上下文用量／模型窗口容量，随会话状态更新，未知值显示 `?`；Keep，保留当前历史并追加一次完整批准快照；计划与重要历史用户要求冲突时先澄清。
3. **Compact context and execute**：先复用手动上下文压缩，再按 Keep 在当前 session 中执行完整批准计划；无可压缩前缀时直接执行。压缩期间仍为 Plan 权限，Esc 可取消；压缩失败、摘要未能缩短历史、取消、计划发生变化或出现待处理输入均不执行，成功摘要会独立保存。
4. **Review Plan**：使用 REVIEW Role 的 model 和 effort，未配置时沿用当前模型；在独立只读上下文中运行，仅原始需求＋当前计划；可读取代码和安全搜索，不可 ask／写入／提交／实施。审查需求覆盖、关键决策是否完整、真实代码及调用方、契约与失败边界、验证方案；只报告有证据、可行动且会影响实施的问题，不挑风格、不扩大范围、不把无关既有缺陷算到计划上，允许零发现。报告使用任务／计划语言，先列问题及对应计划项、证据、触发条件、影响和最小修订建议：Major 为影响安全实施或需求达成的问题，Minor 为局部规格／验证缺陷；未确认问题和缺失证据单列 Info 开放项，最后给出就绪评估及静态审查局限。不会修改计划或勾选 TODO，也不自动批准；无需先 review 或消除报告问题才可执行。
5. **Save draft and leave Plan mode**：安全核对磁盘正文与当前审阅快照，保存 Draft 状态并退出 Plan，保留计划文件；不发起模型请求，也不实施计划。失败保留面板并显示错误。

继续讨论直接使用下方输入框：在操作区输入普通文字或粘贴会转入输入框，也可用 Tab 切换；Enter 发送，Ctrl + J 换行，Esc 关闭面板并保留未发送草稿。发送后降为 Draft，保留计划正文，讨论期间暂时收起面板。讨论成功完成且待处理输入清空后，自动重新读取计划并打开 Actions，即使模型只回复文字。重新提交后才可批准执行，当前草稿可直接保存退出。仅匹配当前计划正文的 reviewer 报告随问题作为辅助材料带回。

审查提示词位于 `crates/pp-runtime/src/prompts/plan-review.md`。设计参考 Codex 的 [Plan Mode 模板](https://github.com/openai/codex/blob/23934d31b15b1127c83535f84854e5009f7cd51d/codex-rs/collaboration-mode-templates/templates/plan.md)与 [review rubric](https://github.com/openai/codex/blob/23934d31b15b1127c83535f84854e5009f7cd51d/codex-rs/prompts/templates/review/rubric.md)：采用关键决策完整、可独立交接、有证据的独立问题、去重和宁缺毋滥原则；按 pp 的计划审查场景使用 Markdown，不沿用代码 diff 审查的 JSON／行内评论格式，也不引入 Codex 允许的构建／测试能力。

Esc 只关闭审阅，不退出 Plan。外部编辑后再次安全读取可直接导入更新正文并进入 Ready（须有真实 TODO），不强制模型复核；无 TODO 的正文只能 Draft 查看。批准携带 session／plan／路径／精确正文 token，worker 在准备前后再次核对文件及队列。字节变化会导入最新正文并要求重审；文件缺失、非 UTF-8、过大或不安全时绝不用日志旧正文回填。报告按正文哈希和模型绑定，但 Plan／Review 界面不显示版本号或哈希差异；审查结束不会自动实施。

三种执行方式交接成功后都保持 **EXEC**，包括成功、失败和取消；再次规划必须用户 `/plan`。`Executed` 表示已经交接，不表示全部完成。Fresh／Keep／Compact 均在首个实施请求前从批准正文绑定 todo、激活首个 unchecked，不需要模型 `init`。Markdown 是任务及完成勾选的主记录：验收后 `todo done` 只替换对应的勾选标记（H3 的 `[]` 变为 `[x]`，旧式列表的 `[ ]` 变为 `[x]`）；`start` 显式重开 completed 时同时取消勾选。active、blocked 和原因只保存在会话中，失败／取消／阻塞项保持未勾选。执行计划仅允许 `view/start/done/block/unblock`，拒绝 `init/append/rm/drop`；不能增删、重排或改写批准任务。重复文案须以完整 `task`、可选完整 `phase` 及筛选后的 `occurrence`（从 1 开始）消除歧义，同名 phase-only 操作覆盖所有同名区域；普通清单同样支持 occurrence。丢失原文先 `view`，不能默认选择第一个同文案任务。

准确地直接 edit/write checkbox 和相邻验收证据仍可用。运行时在每个 todo 调用前、绑定文件的 edit/write 完成后、模型请求前及终答收尾前安全读取实际 Markdown；同批 `edit → todo`、`done → view` 不读旧状态。外部 checkbox 变动按文档序号合并，保留合法 active/blocked；外部取消勾选使 completed 回到 pending。标题与说明可刷新，但批准任务文本、数量或顺序改变会立即报错并停止继续执行、提醒及归档。没有后台文件监听。`/plan view` 显示最近成功同步的只读进度，Esc 只关闭视图；批准原始快照永久保留在实施消息／checkpoint。

checkbox 写回先验证登记 ID、canonical 文件名和 Drafts 位置，并在已有任务 lease 下条件保存同步过的旧字节；并发外部修改报错，不重试、不创建缺失文件。正文不变的运行态操作不触碰磁盘。提交后的目录同步 warning 表示文件已保存；若随后 journal 失败，会停止本轮并说明文件没有回滚，恢复时重新读取实际文件。文件与 journal 不是跨文件原子事务，对任意外部写者也不承诺严格线性化 CAS。

批准时以经过审阅 token 验证的正文冻结有序任务集合（`approved_tasks`，重复文本按序保留）；执行进度导入只更新勾选与说明，不覆盖该集合。未执行与执行中未完成的计划均保存在 `~/.pp/plans/<hash_id>/drafts/`。成功收尾自动归档：仅当输入队列关闭、后台清理、进度同步全部成功、结果确为 `Completed` 且未取消时，运行时把同名计划文件从 `~/.pp/plans/<hash_id>/drafts/` 原子搬迁到 `~/.pp/plans/<hash_id>/done/` 并把 workflow 提交为 `Completed`（纯路径／状态变化，不新增完成工具或确认操作）。任务未全部勾选、零任务、取消、失败，或当前任务文本集合与批准集合不一致（删除、替换、增项、重排都算）都不归档并保留在 `drafts/`，集合不匹配报 `Plan tasks changed; re-plan before completing.`。归档提交后的源链接清理／目录同步警告不撤回状态；登记已更新但会话状态提交失败时保留源链接，下一次按 ID 协调到 done。旧 Executed 记录缺少批准集合时，以当前已登记正文建立一次性迁移基线并持久化，再同步磁盘进度，不冒充原始批准快照。`Completed` 是只读历史：进度规则不再注入，`/plan view` 只读显示 N/N 与实际 `done/` 路径，归档后正文未变化也立即更新名称／位置／状态。

Completed／Abandoned 且仍关联的计划保持只读投影，实际 Markdown 仍是文件权威；明确 `todo init` 才开始普通清单并解除 todo 来源，不修改历史 PlanDocument。脱离后的普通清单不会因查看旧计划或下一请求而被覆盖。恢复／跨协议 resume 先按当前计划 ID 协调实际文件，再发布投影；缺失、非 UTF-8、超限、symlink 或批准任务漂移均如实失败，不从 journal 重建文件。树导航可恢复普通 todo，但计划任务始终按当前绑定和实际 Markdown 同步，不倒勾 checkbox，不复活其他计划。

`/new` 保持模式但清掉绑定，下一次 Plan 普通任务建立新计划；切模型、跨协议及手动／自动 compact 保留 workflow。`/tree` 保持当前模式和最新计划文件，Ready 降 Draft，不恢复历史 Execute 权限。Plan 的 `-r`／`/resume` 不重放审批、review 或执行；打开审阅须重新读磁盘，`-c` 在 Draft 等输入、Ready 打开审阅，不自动续跑模型。非 TUI 恢复 Plan 明确失败，所有 `/plan` 命令在行模式只给 TUI 提示，`/plan new`、`/plan off` 在两种模式都只报本地拒绝错误；没有 `--plan` 或管道批准接口，`-p` 内容仍是字面 prompt。

这些保证限于 pp 的工具、版本、队列、日志和托管进程生命周期；不是 OS 沙箱、逐操作授权或对实现范围的语义证明，不能停止用户独立启动／故意脱管的程序。

独立实际 TUI smoke 使用临时 HOME／项目和单独 loopback provider 进程：观察 ask、批准前无 hello.txt、外部编辑使旧审批失效、Keep 写入 `hello from reviewed plan`、同文件进度 1/2、Fresh 新 session 写入 second.txt、原规划会话仍可恢复、review 不改第三份计划，以及讨论／重新提交仍需明确批准；退出后 `-r` 查看原修订报告没有新增 HTTP 或第三个文件。这只证明本地 fixture 路径，不声称真实供应商兼容。

### /plan-list 管理页（仅 TUI）

空闲时输入 `/plan-list` 打开项目级计划管理全屏页；运行、取消、切换或有 pending 输入时拒绝并保留输入，提示先停止当前任务。面板只扫描当前项目对应 `~/.pp/plans/<hash_id>/drafts/` 与 `~/.pp/plans/<hash_id>/done/` 两个目录的直接 `.md` 普通文件，缺失目录视为空（且不自动创建目录）；未登记的有效文件在刷新时自动分配稳定 ID 并登记，旧 Unicode 文件名保留。每个条目占一行，左侧对齐显示紧凑的相对修改时间（如 `23m ago`、`1h ago`、`1d ago`），右侧显示标题（首个 H1，缺失时用文件名）；标题颜色按稳定 ID 分配，隔行使用深浅底色，选中行使用浅蓝底与深色文字。仅 `All` 页签在标题后追加分类标记（`[Draft]` / `[Done]`），分类页签不重复显示；长标题按屏幕列截短并保留状态标签。列表不再显示独立文件名、任务进度或 `Current` 标记，文件名仍可用于搜索。非 UTF-8、超限、symlink 等无法纳管的文件显示错误条目并禁用全部操作；诊断信息显示在底部。

顶部 `All / Drafts / Done` 分类，Drafts 为黄色、Done 为绿色，列表英文类型标记使用对应颜色；All 未选中时为灰色，选中时为紫色，选中分类加粗并反色；←/→ 或 Tab/Shift+Tab 切换，↑/↓/Home/End/PgUp/PgDn 导航。分类下方常驻 `Search: ` 搜索行，空查询时显示 `Press / to search`；初次打开聚焦列表，按 `/` 编辑查询。长查询显示完整字素组成的尾部，光标保持在面板内。搜索不区分大小写，多个关键词按 AND 匹配标题、文件名与相对路径，并与当前分类叠加；仅搜索模式接收查询字符与粘贴，Enter 回到列表，Esc 退出搜索保留 query，Ctrl + U 清空；F5 刷新。Enter 安全读取所选文件：Drafts 沿用列表的新会话载入规则，仅携带该计划与当前规则，显示与普通计划提交后一致的五项操作菜单，并保留输入框；Done 仅展示正文，不创建会话、不签发审批 token，也不显示操作菜单。打开菜单不调用模型，Esc 返回列表并保留分类、搜索、选中与滚动。`n` 新建规划：关闭列表并进入 Plan 待命（复用裸 `/plan` 的放弃确认，未落盘草稿需要显式确认；取消时保留列表与当前绑定），不分配 ID、不写正文、不调模型。

列表底部显示选中计划的绝对路径。没有可选计划时，`All` 显示项目的计划目录，`Drafts` 和 `Done` 显示各自的子目录，即使目录尚未创建。支持 OSC 52 的终端中，按 `y` 可将完整路径复制到剪贴板，窄窗口折行时也可一次复制。

`c` 仅草稿可用：以只携带该计划 Markdown 与当前规则的新会话继续规划，原会话与旧草稿原样保留，未输入前零模型请求。`e` 在未完成草稿上与 Enter 一样打开五项菜单。保留上下文／压缩后执行使用本次载入会话的上下文，新会话执行只携带批准计划；必须再次本地批准才进入执行，已勾选进度原样保留。没有标准 TODO 的正文仍可打开菜单，但保持 Draft，只能继续讨论或保存退出。继续讨论、审查或保存退出后关闭列表，进入相应的正常工作流。Done 只读，不提供重新执行或重开。`r` 重命名（单行输入预填文件名，Enter 提交、Esc 取消）与 `d` 删除适用于两个目录：确认框显示相对路径（`drafts/...` 或 `done/...`）与 `Delete the plan file only; code and sessions are not rolled back.`，默认 Cancel，Tab/方向显式选择 Delete 后 Enter，Esc 取消。重命名只改文件名，不改正文、checkbox 或 ID，旧会话按 ID 找到新路径；删除先提交 tombstone 再移除文件，失败可显式重试，不回滚代码或删除会话。另一实例正在同一计划上运行任务时，重命名/删除/执行被非阻塞拒绝并提示 `Plan is in use; stop the active task before managing it.`；失败保留旧列表与输入，仅显示可见错误。

如果计划索引 `~/.pp/plans/<hash_id>/plan-index.json` 仍有登记，但登记路径上的 Markdown 已缺失，列表会标出缺失并省略修改时间。选中后按 `d`，在确认框中选择 `Delete` 并按 Enter 即可清理登记。确认时会重新检查登记路径及文件是否缺失，文件恢复后须刷新列表再操作。

有正文的计划使用绑定 ID、实际路径和精确正文的列表操作令牌。其他会话重命名或搬迁后，即使正文未变，旧令牌也会被拒绝，须刷新列表并重新选择。按 ID 重新读取仍可找到新路径。

### /test-* 本地自检（仅 dev/test 构建）

全部 14 个命令、服务与专用类型由 `#[cfg(debug_assertions)]` 编译隔离，与 `settings.yml.debug` 无关；默认 dev/test 提供，默认 release 不注册命令也不监听端口。release 中未知命令仍按原规则处理：行模式静默忽略、TUI 保留草稿，帮助与补全不列出这些名字。`-p` 仍是普通 prompt，不展开 `/test-*`。

开发进程在真实配置初始化前启动 Mock AI Server，随机选择 `32001..=65535` 内的起点并直接绑定 `127.0.0.1`；启动日志 `mock_ai_started.port` 是实际监听端口。gc/stats 子命令不启动服务。只提供 Responses API，不提供 Chat Completions；关闭进程时取消流并关闭监听器。

场景以 `include_str!` 编译内嵌，不在运行时读取源码文件。每场构建 fresh Agent/Tools/子 Agent registry，并使用系统 `pp-mock-*` 临时目录，内部 workspace/config/sessions/locks 分离。配置、四个 mock provider、角色、skills、MCP/LSP 和审批均与正常 Agent 隔离；不修改进程 HOME/cwd，不请求真实 provider，不写真实统计。正常结束、失败、取消都先收尾子 Agent、后台 bash 与服务，再释放队列和目录；清理失败按真实错误显示。

`/test-tools` 顺序运行 read、write、两种 edit、rg、glob、bash、bash-task、wait、todo、ask；独立命令只运行自己的场景。read 固定读取 `main.rs`，包含 range/raw，write 包含越界拒绝，hashline 先真实 read 注册 TAG 再验证成功和 stale，后台任务与 wait 使用 fresh Tools 的确定性 ID。预期 `ok:false` 不打断后续脚本。todo 保留未完成项，原生完成提醒会消费下一条固定正文。套件不串联 ui/task，也不包含外部 LSP/MCP、Plan 工具或 `yield`。

`/test-task` 的 root 只发一次三任务批次、真实 wait 和三行摘要；FAST/SLOW/REVIEW 在独立 lane 中分别运行 glob/rg/read，再返回固定 marker。`/test-ui` 的原生 SSE 以 12.5 mock token/s 发送显式 thinking/Markdown/code 分片，不合成 `AgentEvent`。`/test-write` 同样按分片限速流式输出正文，两次写入的正文为 24/28 行并以 240 mock token/s 逐 token 送达参数，超过 write 卡片 16 行折叠窗口后能看出尾部滚动；工作区固定为 `/tmp/pp-test-write`（人工可在另一个终端观察），场景末尾由真实 bash 工具删除该文件。

TUI 使用独立 worker/channel，不替换正常 Agent worker。Execute、无 active/pending 工作时，Ready 和配置 Unavailable 都可启动；Plan、busy 或 cancelling 时本地拒绝并保留草稿。Prepared 临时安装 mock model/usage/子 Agent/pipe 展示，完成后恢复正常模型、状态、TODO 与 registry，不接纳临时 session。真实 read 卡片始终只显示摘要、状态和错误；Esc 取消并保留新草稿。ask 复用真实三题对话框；CLI 保留非交互 ask 失败并继续。CLI 复用普通事件渲染：思考和真实工具内容写 stderr，助手正文写 stdout。

#### 手动 Responses 脚本

向 `http://127.0.0.1:$PORT/v1/responses` POST 裸指令数组，或普通 Responses 请求加顶层 `mock_script`。该路径使用固定 manual/root 队列；自动场景用 `/mock/{run_id}/{lane}/v1/responses`，URL 是队列的唯一标识，model/input/工具结果不参与路由。

| 字段 | 含义 |
| --- | --- |
| `think`、`content` | 字符串或字符串数组；分别发送原生 reasoning summary 和正文。显式数组的每个非空元素是一个 mock token |
| `tool` | `{"name":"read","arguments":{"path":"note.txt"}}` 发真实 function_call；server 本身不执行工具 |
| `response` | 数据回显：string 原样输出，其他非 null JSON 紧凑序列化为正文；不是工具结果或原始 SSE |
| `tokens_per_second` | 有限非负数，默认 0 不限速；正数按 mock token 限速，字符串按 Unicode scalar，不是 BPE |
| `auto_continue` | 默认 false；true 在同一个 SSE 响应中继续下一条，仍只有一次 response.completed。需要等工具执行后再发下一条时用 false |
| `usage` | 可选 mock input/output/cached/cache_write token 统计；按响应组累加并校验数值边界，不根据文本推算 |

每条按 think → content → response → tool 输出。首次或耗尽后必须提供新的非空合法数组；每个由 auto_continue 划分的响应组至少有正文或工具。队列未耗尽时完全忽略后续 body，即使不是 JSON；预留组后不回滚、不重放。同队列发送中返回 409 `mock_queue_busy`；缺少新脚本返回 400 `mock_script_required`，非法脚本返回 400 `invalid_mock_script`；未知路由 404、非 POST 405，均不推进队列。

```sh
curl -N -H 'Content-Type: application/json' \
  -d '[{"response":"first"},{"response":"second"}]' \
  "http://127.0.0.1:$PORT/v1/responses"
# 下次 POST 任意 body 得到 second；再下一次必须重新上传数组。
```

### ask（仅 TUI）

运行中的活动栏固定在主输入框左上方，Ask 面板显示在活动栏上方。活动栏显示灰色 Nerd Font `nf-md-keyboard_esc` 图标（U+F12B7，小号 ESC 字样）和当前进度，金色高亮从首字向末字扫过并循环。有模型思考摘要（reasoning summary）时优先显示最新摘要标题（无标题时显示摘要文本），在工具执行与后续模型请求期间保留，直到新摘要更新；尚无摘要时显示 `Requesting model`、`Thinking` 等阶段文案。下一次独立任务清空旧摘要。整轮任务总耗时显示在输入栏上沿最右侧，以 Nerd Font 计时器图标加时间表示，例如 `󰔛 1m25s`。任务完成、取消或失败后保留最终耗时并停止计时；下一次独立任务从 0s 重新计时，新建或切换会话时清空。完成摘要仅显示状态与完成时间，例如 `✻ Completed · 12:58`，不重复显示耗时。

收到有效 ask 并打开答题面板时，`Waiting for input` 从 `0s` 开始单独计算本次等待时长；提交答案后移除等待时长，状态栏最右侧的整轮计时始终连续。时长按时、分、秒进位，状态栏紧凑显示为 `1m25s`、`1h2m5s`，完成摘要保留空格，不足一分钟时只显示秒。

模型通过显式 `ask` 工具发起一批问题，不从普通助手文字猜测选项。仅在确实需要用户决定时提问；推荐项只是初始焦点和 `(Recommended)` 标记，不会自动选中，也不授权文件写入。问题使用唯一 `id`、非空 `question` 与 `options`，选项保留原始 `label`，可带 `description`／Markdown `preview`；`header` 为可选题目 chip，`multi` 默认 false，`recommended` 是从零开始的选项下标。空 options 可自由回答；重复 id／label、空白必填文字、未知字段或越界推荐项返回普通工具错误，不打开面板。

`recommended` 推荐使用题目层级的零基下标，例如 `{"questions":[{"id":"choice","question":"选哪个？","options":[{"label":"A"},{"label":"B"}],"recommended":0}]}`；也支持选项上的 `recommended:true`／`false`，true 表示推荐该选项。为兼容 provider 的参数差异，两种协议共用的入口还接受题目／选项上的数字字符串下标、旧式选项内数字下标（按数值解释，不按所在位置猜测）、纯字符串选项、`multi:null`（等同缺省 false），以及额外编码一层的 JSON 参数字符串。缺省或 null 推荐值表示不提供提示；多个有效推荐值必须指向同一选项，否则报错。归一化只处理这些明确格式，保留原始问题／选项文字、顺序及调用 ID，继续拒绝未知／重复字段、冲突或越界推荐项和畸形 JSON；错误不回显原始参数。运行中与会话恢复共用这一解析路径，答案格式保持一致。

面板锚定输入框上方，不改主草稿、光标或输入历史。↑/↓、Home/End、PgUp/PgDn 导航；Tab/Shift + Tab、左右键切问题／Review。单选 Space 选中焦点项并停留当前题，不前进或发送；Enter 确认焦点项并前进，单题单选直接提交。多选 Space 勾选／取消，Enter 只前进，不顺便选中焦点项。多题和单题多选须在 Review 再按 Enter 一次提交；未答单选会定位回该题，空多选可显式提交。每题自动有 `Other (type your own)`，聚焦后可直接打字或粘贴，也可按 Enter 开始编辑；输入框原位显示在该选项的文字位置，其他选项保留可见，支持 Unicode、多行和 Ctrl + J，Enter 接受，非空白输入才可接受。单选的 custom 与选项互斥，多选可共存。

面板采用深灰背景、青色圆角边框与分隔线，顶部显示 `Ask`，有多个页签时，标题下方显示题目页签及适用的 `Review` 页签；只有一个页签时隐藏页签栏，题干直接位于标题下方，底部也不显示页签切换提示。题目页签显示 header，header 缺失或空白时回退到题目 id；每个标签左右各留一格、彼此间隔一格，不加编号；当前页签使用低对比度灰色背景与浅灰文字，窄屏自动移出较早的页签以保留当前页。页签下方显示当前题干并按宽度折行，其后排列选项，不显示内部 id；多题进度以 `Ask · 1/2` 显示在标题中，Review 标题为 `Ask · Submit`。选择面板显示选项名称（最多两行）、名称下方缩进的说明（最多两行）、推荐标记与选择状态；相邻选项连续排列，不额外插入空行，不重复预览；Review 只显示题目标签与答案摘要。焦点以黄色 `❯` 和黄色名称表示，单选使用 Nerd Font Material Design 的大轮廓单字形 `󰐽`／绿色 `󰐾`，多选使用同系列的 `󰄱`／绿色 `󰄲`；选中与未选中采用相同外轮廓尺寸，标记加粗，无额外括号，焦点与已选状态独立。底部独立分隔快捷键提示。单个字符的实际大小由终端字体决定。

等待输入时仅显示底部答题面板，消息区暂不显示运行中的 ask 卡片；回答完成、取消或失败后，消息区再显示完整问题正文、各选项说明和 Markdown 预览，沿用 transcript 滚动，缩放及恢复后保留详情，选中项在消息中标记为 `●`。ask 卡片不参与折叠；答题期间 Ctrl + O 仍可全局切换其他工具输出，不改变答案和答题进度。面板按所有页签中最高的一页计算高度：题干、选项与说明的实际折行、Review 答案折行、校验消息和自定义输入行数都计入，各页共用这一高度，因此只切换页签不会改变面板尺寸；缩放、内容或输入行数变化时重新计算，底部锚定固定 TODO 区上方；无清单时紧邻主输入框。自定义编辑区最多五行，面板最多占屏幕 70%，超出时在现有区域内滚动；短屏进入紧凑模式。消息区同步缩短至面板上沿，最新消息不会被面板覆盖。滚轮在面板内导航，面板外继续滚 transcript。面板活跃时全局菜单、F1、切档、输入历史和主编辑器不会接收它的按键／粘贴，只有 custom 编辑器显示插入光标。custom 编辑器的 Esc 只丢弃本次编辑；picker／Review 的 Esc 取消整个任务，不提交部分答案，同批后续工具按既有取消规则跳过。Ctrl + C 仍立即退出并恢复终端，不等待回复线程。

成功工具结果精确使用 `{"ok":true,"answers":[{"id":"storage","selected_options":["Postgres"],"custom_input":null}]}`：题目和多选答案分别按原题／原选项顺序排列，不包含推荐徽标；custom 有值时为原始字符串。问题与答案沿用 ToolStarted／ToolFinished 日志，恢复只重放卡片，不重开表单、不把答案放进主输入历史；中断请求显示既有 interrupted 状态。`/new`、跨协议 `/model` 和 `/resume` 后 TUI 仍提供 ask。`-p` 和管道行模式不提供 ask schema；服务端仍返回 ask 调用时固定报错 `ask requires interactive TUI mode`，不读取 stdin，不消耗下一条任务。

## 系统提示词

pp 参考 [Oh My Pi 的加载机制](https://github.com/can1357/oh-my-pi/blob/0b5c27ab24719c86a5986b95ee55f4e75bc1aaa0/docs/system-prompt-customization.md)，支持基础正文、基础模板和追加正文。默认只检查启动目录的 `.pp/` 与 `~/.pp/agent/`，不向父目录查找，也不读取 `.omp`、`.claude`、`.codex` 等其他工具的目录。

内置基础提示词使用英文，回复语言默认跟随用户，显式语言要求优先。交流风格、规则强度、工程性能、用户报告、兼容策略、工具选择、实际运行验证、永久测试和收尾检查尽量沿用 OMP 默认规则：默认读者具备技术背景，采用简洁、证据优先的表达及 Problem／Decision／Check／Next 推理格式；使用 RFC 2119 的 MUST／SHOULD／NEVER 与 critical 块明确约束。

默认工程规则要求正确性优先、考虑六个月后的维护性，禁止可避免的分配、复制和计算；用户报告视为事实，不为确认报告而重复运行检查。兼容策略默认完整切换：迁移全部调用者，删除废弃代码、别名、重导出和兼容层。非简单工作交付前必须实际 smoke，界面修改观察真实界面；缺少运行环境时用临时脚本或 smoke 检查并说明限制。永久测试用于用户可见的行为、边界、不变量、转换、优先级和错误；新增仅限不确定边界或用户要求，既有措辞及实现细节测试要求删除。验证后更新文档／变更记录、移除临时材料，不重复审计已应用编辑或例行运行 Git 验证。

这些工程规范参考 OMP 提交 `0b5c27ab24719c86a5986b95ee55f4e75bc1aaa0`，按 pp 的实际工具和工作流适配；[调研记录与原文快照](research/oh-my-pi-system-prompt/README.md)保留来源与 [MIT 版权及许可声明](research/oh-my-pi-system-prompt/upstream/LICENSE)。工具参数与限制、项目及技能规则、Plan／Review 指令仍由各自独立层生成，提示词不会赋予执行层未开放的权限。

专用工具可用时必须优先使用：研究与发现先选择适用的 MCP 专用工具，通用文本搜索及覆盖缺口用 rg，文件路径定位用 glob，普通文件读取用 read 范围分页，局部修改用 edit，创建或覆盖用 write；禁止用 shell 替代这些操作。pp 的 glob 只定位路径，不承诺 OMP 的语义定位能力。具体规则随本次实际工具生成；Plan／Review 未开放的工具不会因默认工作流要求实际运行而恢复可用。

专用工具策略属于每次请求生成的运行时块，也会应用于自定义基础及恢复的会话；基础角色、工程与测试规范仍以各自保存的来源为准。

基础来源按以下优先级选择一份，命中后不合并：

1. `--system-prompt TEXT_OR_FILE` 或 `--system-prompt-template PATH`，两者互斥。
2. `cwd/.pp/SYSTEM.md`。
3. `cwd/.pp/SYSTEM_TEMPLATE.md`。
4. `~/.pp/agent/SYSTEM.md`。
5. `~/.pp/agent/SYSTEM_TEMPLATE.md`。
6. 编译时嵌入的默认模板。

追加来源独立选择：`--append-system-prompt TEXT_OR_FILE` → `cwd/.pp/APPEND_SYSTEM.md` → `~/.pp/agent/APPEND_SYSTEM.md`。项目覆盖全局，不叠加两份文件。

例如，在项目 `.pp/SYSTEM.md` 中替换角色与通用行为指令：

```markdown
You are a code reviewer. Explain findings with concrete evidence.
Prefer concise responses and cite relevant paths.
```

如果只想补充规则，在 `.pp/APPEND_SYSTEM.md` 中写：

```markdown
Use Simplified Chinese for explanations.
Verify changes with the project's documented commands.
```

需要变量或条件时，改用 `.pp/SYSTEM_TEMPLATE.md`，并移除同级 `SYSTEM.md`，否则正文文件优先：

```handlebars
You are a coding assistant working in {{cwd}}.
Current model: {{model}}. Current workflow: {{work_mode}}.
{{#if tools}}
Available tools: {{#each tools}}{{this}}{{#unless @last}}, {{/unless}}{{/each}}.
{{/if}}
```

用户模板第一版公开变量如下；支持 Handlebars 标准变量、条件和循环，不承诺 OMP 自定义 helper 兼容：

| 变量 | 内容 |
| --- | --- |
| `cwd` | 当前会话工作目录 |
| `date` | 本地日期，格式 `YYYY-MM-DD` |
| `model` | 当前供应商实际模型标识，不是 `provider/model` 配置引用 |
| `os`、`arch` | 程序运行平台与架构，例如 `macos`、`aarch64` |
| `edit_mode` | `replace` 或 `hashline` |
| `work_mode` | `execute`、`plan` 或独立审阅时的 `review` |
| `tools` | 本次请求实际提供的工具名称数组；压缩摘要请求为空 |

模板严格检查变量并关闭 HTML 转义。只有 `SYSTEM_TEMPLATE.md` 或模板参数的文件会被解析；`SYSTEM.md`、`APPEND_SYSTEM.md`、`AGENTS.md` 中的 `{{...}}` 原样保留，插入值不进行第二次模板展开。自动生成的指令块不作为用户模板变量开放。

最终顺序为：**基础指令 → 工具用法与实际限制 → 项目规则与技能 → 用户追加 → Plan／Review 工作流**。替换基础指令仍保留后续自动内容，包括 edit 模式说明、工具限制和 `AGENTS.md` 维护要求；工具权限始终由执行层控制。内部指令块以空行连接后，通过原有 Completion system 消息或 Responses instructions 发送。

CLI 示例：

```sh
pp --system-prompt 'You are a code reviewer.' -p 'Review the current changes.'
pp --system-prompt-template ./review-template.md --append-system-prompt ./extra.md
```

普通 CLI 参数含换行时直接作为正文，否则先尝试读取文件；路径不存在或过长时作为正文，因此拼错的路径也可能成为模型指令。其他读取失败明确报错。模板参数始终严格读取文件，不会退化成正文。文件须为普通 UTF-8 文件，拒绝符号链接、目录和 FIFO 等特殊文件。选中来源的读取、模板语法或变量错误不回退到其他来源；启动时错误非零退出，运行时渲染错误阻止本次请求并保留当前会话。模板语法错误的诊断不打印源码片段。

显式空的普通正文使用内置基础指令，并阻止继续发现其他基础文件；显式空追加关闭追加发现。自动发现的空正文／空追加同样阻止低优先级来源；选中的空模板报错。未命中的低优先级文件不读取或验证。

自定义源内容在启动时读取一次，运行中修改需重启生效；`/new`、切模型和会话树跳转沿用当前来源。每次请求重新渲染当前变量，`AGENTS.md` 仍逐请求刷新。新会话保存带版本的来源快照，包括内置模板源内容、选中的正文／模板、追加正文与来源信息，不只保存渲染结果。源文件之后被修改或删除，不影响快照恢复。

升级后的英文默认规范在全新启动且未选择自定义基础来源时生效；显式空普通正文同样选择新版内置基础。已有会话的 `/new` 继续沿用当前来源，按快照恢复的会话保留保存时的基础内容，不自动替换为新版。自定义基础正文或模板完全替换默认基础工程规范，后续自动生成块仍保留；只需补充默认行为时使用追加正文。

`pp -r/-c` 使用目标会话保存的来源，不能同时传入上述提示词参数；动态工具信息与项目规则按当前会话重新生成。TUI `/resume` 使用当前会话的提示词来源，并按目标工作流重新渲染。缺少来源快照的旧会话继续使用原 `base_system` 恢复路径，不拆分旧字符串，不改写历史文件。来源快照随原生状态一同提交，属于现有会话明文数据。

## 项目级 AGENTS.md

pp 支持分层 UTF-8 `AGENTS.md`。Git 项目以最近的工作树根（`.git` 目录或文件）为指令边界，首个请求前自动加载项目根到启动目录的规则链；其他目录规则由本地 `read/edit/write` 按访问目标加载，非 Git 项目以启动目录为根。不递归预读子目录规则。每份规则只适用于所在目录及其后代，父级规则继续有效，冲突时更深层规则在自己的范围内优先；同级目录与其他项目的规则互不扩散，嵌套 Git 项目形成独立边界。规则仍受更高优先级指令和用户当前要求约束，不扩大工具权限。

本地 `read` 在读取目标文件时发现适用规则，完整正文随下一轮模型请求加入系统提示词，不受文件读取的分页、行数或字节限制。直接读取 AGENTS 的一小段不算完整加载。规则按访问路径发现，不依赖递归扫描或 Git 跟踪状态，被 `.gitignore` 排除的 AGENTS 同样有效。文件不存在或仅含空白时不追加规则，空文件不清空父级规则。拒绝符号链接、目录及其他特殊规则文件；读取失败或 UTF-8 无效时阻止对应读取／修改，已激活规则刷新失败时阻止模型请求，修复后可重新提交。URL、`skill://`、`artifact://` 等资源使用原有语义。

Execute 模式的本地 `edit/write` 在执行前检查：当前适用规则是否完整包含在生成这次调用的模型请求中。新增、修改、删除规则均会使旧调用失效。批次预检发现缺少规则时整批不执行，为每个调用回填未执行结果；规则加入下一轮请求后，由模型重新判断并生成调用，不自动重放旧参数。同批 `read + edit` 不能提前放行。每次修改前还会复查；若本批先更新 AGENTS、再修改代码，规则变化会暂停后续调用，已提交的操作保留。检查保证模型先收到规则，不能保证模型正确理解或遵守全部正文，也不是规则文件与代码保存之间的跨进程事务。

读取外部 Git 项目时，按目标真实路径加载那个项目自己的规则链；普通外部文件和临时输出没有明确项目根时，不向 `/` 或 `/tmp` 搜索规则。外部规则只作用于其项目范围。`edit/write` 的启动目录／临时目录保存限制保持不变，规则加载不能授予额外权限。Bash、MCP、Plan 草稿写入和用户手动撤销不属于这项原生修改检查；系统提示词要求模型不能使用其他工具绕过检查。

已激活规则在每次普通请求、工具后的下一轮请求和手动／自动压缩前刷新，计入完整请求的上下文估算。新建空会话和 `/new` 后仍显示零用量。每个 Agent 独立维护规则与请求快照，子 Agent 不继承父 Agent 的放行状态，独立 worktree 按自身路径解析。恢复与树跳转可从有效记录恢复已加载范围，但正文重新读当前磁盘；历史卡片不作为当前版本已加载的凭据。启动参数恢复先切换到恢复目录，TUI `/resume` 保持当前工作目录。

成功加载的非空正文复用提示词快照，随真实请求记录后逐文件写入会话并使用普通 read 展示，不伪造模型工具调用，也不把正文再次追加为模型消息。按来源路径与正文去重，未变化的文件每会话展示一次，内容变化后再次展示；缺失、空白或读取失败不产生成功卡片，当前进程读到缺失／空白后再建立相同正文可重新展示。`/new` 与 Plan Fresh 重置为仅激活启动目录并清空去重状态，下次请求重新加载其祖先规则；Keep-context 保留已激活范围。手动／自动压缩共用发布入口，内部摘要不重复展示。CLI 不额外输出卡片，但保存事件供 TUI 恢复。历史回放仅重放日志冻结的正文和路径，不为展示重读磁盘。技能发现摘要不表示正文加载，只有实际 `read skill://...` 才显示技能读取。

TUI 中自动加载的 `AGENTS.md` 与普通文件读取共用路径展示规则：启动工作目录内的文件显示相对路径，目录外的文件保留原路径。实时展示、会话恢复、会话树与原生滚动历史均使用该规则；日志中的原始路径不变。

TUI 和行模式支持不带参数的 `/init`：使用当前模型和现有工具检查项目，创建或更新启动目录的 `AGENTS.md`。已有文档保留有效规则，修正过时的项目描述、命令、路径和流程。命令沿用当前会话、请求上限和工具保存限制；TUI 显示 `/init`，Esc 可取消任务，已落盘修改不回滚。`pp -p '/init'` 仍原样发送普通提示词，不解析命令。

系统提示词固定要求模型在代码变更导致 AGENTS.md 过时时同步修正文档，保留仍有效的项目约束，不得仅为掩盖违反规则而改写规则。`/init` 的实际分析和修改由当前模型执行；程序不会替代模型推断项目事实或保证识别所有文档冲突。

## Markdown 提示词命令

将 UTF-8 Markdown 文件放在 `~/.pp/agent/commands/`，重启 pp 后即可在 TUI 和行模式使用 `/文件名 参数`。例如 `commands/review.md`：

```markdown
---
description: Review source
---
Review $1. Focus: $@[2:].
```

输入 `/review auth "error handling" tests`，实际发送正文为 `Review auth. Focus: error handling tests.`，并保留文件正文末尾的换行。TUI 的 `/rev` 菜单显示 `/review` 和说明；Tab 只补全名称，Enter 提交，Esc 收起并保留草稿。`/help` 列出成功加载的命令与说明，不展示模板正文。命令带参数后不提供额外参数菜单。

- 仅扫描 `commands/` 的直接子项，不递归；只接受非隐藏、扩展名恰为 `.md` 的普通文件或指向普通文件的符号链接。目录自身也可为符号链接。名称取文件名去掉最后的 `.md`，大小写敏感，允许 Unicode 和标点，但不能含空白／控制字符。内置命令名（包括隐藏别名 `/think`）不能覆盖；重复名称保留按路径排序的首项，最终菜单／帮助按名称排序。
- 目录缺失时不创建目录，不报错。不可读文件、无效 UTF-8、断链、非法名称、内置冲突、未闭合／非法 YAML 和空白正文会被跳过，其他命令继续可用。行模式诊断以 `command:` 写入 stderr；TUI 启动显示扫描问题摘要，`/help` 可查看完整诊断。
- YAML frontmatter 可省略，支持文件开头 BOM 和 CRLF；只读取可选字符串 `description`，并从模型提示词中剥离整个 frontmatter。缺少、null 或空白说明时，使用正文第一条非空行的前 60 个 Unicode 字符，确有截断才追加 `...`；显式说明折叠连续空白。`name`、`argument-hint`、`model`、`allowed-tools` 等其他键均忽略，不改名、不切模型、不授权工具。
- 参数仅以空格和 tab 分隔；单／双引号分组并去掉定界符，同一参数内的引号段可与普通文字拼接。另一种引号和反斜杠为普通字符，没有转义；未闭合引号接受到末尾，空引用参数丢弃。聚合参数以单空格拼接。
- 支持 `$1`、`$2` 等任意连续数字的位置索引（从 1 开始），`$@`／`$ARGUMENTS` 表示聚合参数；`$@[start]` 和 `$@[start:]` 取从第 start 个到末尾，`$@[start:length]` 最多取 length 个。缺失参数、0 或越界索引、0 长度均为空；超大长度截到末尾。替换只扫描原正文一次，参数里的 `$1` 等不会再次展开。未知占位符原样保留；非法 slice 仍替换 `$@` 前缀，如 `$@[x]` 变成聚合参数加 `[x]`。`$ARGUMENTS` 不要求单词边界，`$` 没有转义语法。
- 正文没有已识别占位符且参数非空时，去掉正文末尾空白后追加一个空行和聚合参数；无参数则保留原正文。展开为空白时报本地错误，不发送模型或修改历史。正文即使为 `/quit` 也只是模型提示词，不会递归执行命令。`{{…}}` 保持字面文本；没有 Handlebars、脚本、环境变量展开或项目级命令发现。
- 每次交互启动只加载一次；修改、新增或删除模板需要重启，`/new` 不重载。运行中模板按所选消息类型入队，提交时只展开一次，应用后才回显展开正文（`/init` 仍回显原命令）；取回保留原 slash，重新提交才重新展开。配置不可用时仍可查看候选和帮助，但不能执行模板。未知命令静默忽略（不报本地错误、不发送模型、输入框草稿原样保留），多行输入仍作为普通任务；`-p` 不扫描命令目录，始终原样发送。启动参数中也可直接给出 `/命令 参数`：`pp /review auth tests` 启动后立即执行，多个参数以单空格拼接，shell 引号分组不会跨参数保留；TUI 执行后保持交互可继续输入，行模式执行完待 stdin EOF 退出；未知启动命令在行模式非零退出（错误文本含 `unknown command: /命令`），TUI 只提示并保留草稿。也可以用 `pp "解释这个项目的结构"` 直接提交首条提示词，回答后继续交互。交互启动输入与 `-r`、`-c` 互斥。
- ↑ 输入历史跨项目保存 TUI 已接受的原始 slash 输入（含模板命令原文），对话记录和 session 保存实际发送的展开正文。`-r` 恢复后的新命令使用本次启动的模板，旧历史不随文件修改而改变；`-c` 原样重放保存的展开内容，不重新展开。行模式与 `-p` 的实际 prompt 只进入会话全文索引，不伪造 TUI 输入记录。

## 技能支持

默认依次递归扫描 `~/.pp/agent/skills/` 和 `~/.pp/skills/`，例如 `~/.pp/skills/rust/SKILL.md`。在 `settings.yml` 中显式设置 `skill_dirs` 会覆盖默认列表，`skill_dirs: []` 会停用这部分目录扫描。每个技能由一个包含 `SKILL.md` 的目录定义，找到该文件后即跳过该目录的子目录。支持符号链接，并按规范路径去重、防止循环；同名定义按目录顺序及路径排序取首个，其他定义显示冲突提示。缺失目录静默跳过；不可读目录、无效文件和元数据错误会显示诊断并跳过，不影响其他技能。

`skill_sources` 控制继承哪些工具的用户级技能，默认 `[]`，通过 `/skills` 即可调整：

| 来源 | 扫描目录 |
|---|---|
| `claude` | `~/.claude/skills` |
| `codex` | `~/.agents/skills`、`~/.codex/skills`（兼容目录） |

用户级目录参考 [Claude Code 官方文档](https://code.claude.com/docs/en/skills#choose-where-skills-load) 和 [Codex 官方文档](https://learn.chatgpt.com/docs/build-skills#where-codex-loads-local-skills)。pp 先扫描 `skill_dirs`，再按 Claude、Codex 的固定顺序扫描已选来源，不依赖勾选先后。相同文件的符号链接只加载一次；不同文件同名时仍保留先发现的定义并提示冲突。来源关闭后不再向模型提供其中的技能；单个技能的禁用选择仍保留，重新开启来源时继续生效。继承只读取这些目录中的标准 `SKILL.md`，不导入其他工具的配置、命令、插件注册或专有执行机制；项目级目录可通过 `skill_dirs` 显式添加。

```markdown
---
name: rust
description: Rust 开发与审查指导
---
在修改前阅读相关实现，并运行与修改范围匹配的检查。
```

`name` 和 `description` 必须为非空字符串，支持 YAML 多行说明和其他元数据。名称作为全局启停标识，需要唯一。`~/` 展开为用户目录，普通相对路径以 `~/.pp/agent` 为基准。

TUI 输入 `/skills` 打开统一设置面板的 Skills 页。左侧显示 `All Skills`（逐项管理）与 `Sources`（来源继承），默认选择 `All Skills`。Tab／Shift+Tab 切换焦点，左侧用 ↑/↓、Home/End 选择分类，Enter 聚焦右侧列表，也可用鼠标切换。窄窗口用 Tab／Shift+Tab 切换分类。←/→ 切换顶部设置页签。

`All Skills` 每行显示启用状态、技能名、来源以及基于描述文本估算的 token 数。按 `/` 或点击搜索栏可按名称筛选，Enter 查看完整说明、路径及启用状态，Esc 返回列表并保留筛选与选中项。方向键、PgUp/PgDn 或滚轮可浏览列表和详情。Space 逐项启停技能或切换来源。用 macOS 上的 `⌥S` 或其他平台上的 `Ctrl+S` 保存，来源页也可用 Enter 保存。列表中按 Esc 可清除筛选或退出并放弃未保存的选择。按 `r` 重读配置并扫描，有扫描警告时按 `d` 查看。

来源切换会在后台预览新列表，预览期间保持当前模型可用技能。切换分类或暂时关闭再开启来源都会保留尚未保存的逐项选择。其他自定义目录通过 `skill_dirs` 配置。保存将 `skill_sources` 和 `disabled_skills` 一次性原子提交，保留其他字段及未安装技能的禁用记录。常规块映射尽量保留原有注释，流式映射等特殊格式会重新排版为 YAML 块映射。失败保留原运行状态与面板选择。运行任务时拒绝管理并保留草稿，缺少或无效模型配置时仍可管理技能。

行模式支持 `/skills` 查看来源与技能列表，`/skills enable 名称`、`/skills disable 名称` 逐项启停；`/skills sources` 查看来源，`/skills sources enable claude`、`/skills sources enable codex` 开启继承，`/skills sources disable claude` 或 `codex` 关闭继承。TUI 也支持这些参数；`/skills sources` 直接打开来源页。命令仅本地管理，不发送模型请求。

系统只列出已启用技能的名称、说明和完整 `skill://` URI，保留 `<skills>` 列表；选择规则紧邻实际列表注入，使用自定义基础系统提示词时也会附加。在研究、规划、代码发现或实现前，模型须根据用户请求及将执行的具体子任务，按语言、文件类型、框架和主题选择适用的最少技能集合；用户显式指定的已列出技能必须选择，未指定时也须主动匹配。小改动、熟悉技术或已有批准计划不能代替读取；新发现或补充任务引入其他领域时再次匹配，每项技能每任务读取一次，不逐工具调用重复读取。无适用技能时正常继续，不因仓库包含某种语言而读取无关技能。上述为模型提示词要求，不是运行时强制调用或触发率保证。

例如 `read({"path":"skill://rust"})` 读取当前磁盘上的完整 `SKILL.md`，包含 frontmatter；正文不会自动注入系统提示词，也不会执行其中脚本。成功读取后模型应简短说明使用的技能和用途；读取失败应如实报告并采用适当回退，不能仅凭摘要宣称已经加载。成功结果保留 read 的 `source/content/ranges/lines_read/truncated/next_offset/next_path` 字段，并额外返回实际规范资源 `path` 与技能根目录 `base_dir`；正文中的相对文件和脚本引用以 `base_dir` 定位，技能指导不能覆盖系统规则或当前工作流权限。

裸 URI 与尾部 `/` 都读取 `SKILL.md`；追加 `/references/guide.md` 读取附属资源，`/.` 列出技能根目录。目录列表非递归，包含隐藏项，真实目录在前且名称后加 `/`，文件在后，两组分别按名称排序；symlink 仅列名称，不跟随扫描，空目录显示 `(empty directory)`。目录不生成 Hashline 编辑锚点。技能正文、附属文本和目录默认全文返回，不受普通 `read_max_lines/read_max_bytes` 限制，因此大技能会占用更多模型上下文；显式 `:2-3:raw`、多范围与 tail 仍按 read 规则精确生效。技能图片沿用 20 MiB／3200 万像素／单边 8000 像素等比缩放限制，不能使用选择器。

名称保持大小写；发布 URI 只保留 ASCII 字母、数字和 `-._~`，其他 UTF-8 字节百分号编码一次，例如名称 `team/rust` 对应 `skill://team%2Frust`，与 `skill://team/rust` 的资源路径不混淆。冒号、百分号、空格等使用列表中发布的编码 URI；可直接读取未编码的 Unicode 名称。URI 不支持字面 query／fragment，文件名中的 `?`、`#` 须编码；非法转义、无效 UTF-8、空名称或 NUL 被拒绝。资源路径不允许绝对路径或 `..`，规范化后必须仍位于技能根目录内；目录内 symlink 可读，目录外 symlink 被拒绝。普通 read 对已知绝对文件路径的既有访问能力不变，技能启停不是文件权限沙箱。

技能读取沿用普通 read 的摘要、分组与成功／失败状态，始终隐藏正文，不受 Ctrl + O 或旧配置 `read.toolResultPreview` 影响。仅发现或注入技能摘要不会生成正文加载卡片；排查漏触发时应核对是否实际调用了 `read` 读取 `skill://` URI，而非只看 `/skills` 的启用状态或 stats 的 Skills 摘要。旧会话里的 `load_skill` 事件作为未知工具显示完整 Data／JSON，不重写历史，也不再提供旧执行入口。

启停和重扫对后续请求生效，跨模型及协议切换保留。URI 只解析当前已发现且启用的精确名称，不触发重扫；关闭来源、禁用或未发现统一返回 `Skill does not exist or is disabled`。读取不缓存正文、不重解析 frontmatter 或复核名称：磁盘修改立即可见，文件被删除后失败，元数据由发现／重扫校验。已读取内容仍在当前会话历史中，`/new` 清除历史并保留全局启用选择。配置不会被其他运行实例自动刷新，需要重扫或重启。技能读取的 read 状态写入 stderr，行模式 stdout 仍只有助手输出。

## MCP 工具

MCP 的唯一可写配置为 `~/.pp/agent/mcp.json`。旧 `settings.yml.mcp_servers` 会被静默忽略。要沿用旧服务，请将定义放入 `mcpServers`，并把 `timeout_seconds` 转为毫秒单位的 `timeout`。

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
    }
  },
  "enabledServers": [],
  "disabledServers": []
}
```

stdio 服务的 `command` 必填，按 PATH 查找程序；`args`、`env` 默认为空，`enabled` 默认 `true`，`type` 省略时为 `stdio`。`timeout` 为正整数毫秒，默认 30000。继承进程环境，`env` 覆盖指定变量；省略 `cwd` 使用 pp 启动时的工作目录（恢复会话时为恢复后的工作目录），即进程级连接的实际 cwd；相对 `cwd` 以配置文件目录为基准。参数和环境值按字面传递，不执行 shell、`${VAR}` 或 `!command` 展开。原有 stdio 配置保持兼容，例如 `{"command":"npx","args":["-y","@upstash/context7-mcp"],"env":{"CONTEXT7_API_KEY":"YOUR_API_KEY"}}`。

远程服务必须显式指定 `type: "http"`（Streamable HTTP，支持 JSON／SSE 响应）或 `type: "sse"`（旧版 HTTP+SSE），并填写 HTTP／HTTPS `url`；不自动探测、降级或切换传输。远程服务只支持 `type`、`url`、`headers`、`env_headers`、`read_only_tools`、`enabled` 和 `timeout`，拒绝 stdio 专用字段；不接受 URL 中的用户名、密码或 fragment。

`headers` 按字面填写请求头；`env_headers` 将请求头名称映射到 pp 进程的环境变量名称。允许只配置其中一种，也可同时配置：同名请求头不区分大小写，**环境变量存在时覆盖 JSON 字面值，未设置时回退到字面值**；环境变量为空、不是有效 Unicode，或未设置且没有字面值时，该服务配置无效。每个映射内部不允许大小写不同的重复头名。环境变量在启动或 `/mcp reload` 时读取；启停保存不会把解析后的环境变量值写回 JSON。不展开 `${VAR}` 或执行命令。

上例可直接在 `headers` 中填写 API Key，也可先执行 `export CONTEXT7_API_KEY='YOUR_API_KEY'` 再启动 pp；配置更改后执行 `/mcp reload`。Context7 官方地址及认证方式参见[官方文档](https://github.com/upstash/context7/blob/master/docs/clients/cursor.mdx)。旧版 SSE 服务使用同样的认证字段，并将 `type` 改为 `sse`、`url` 改为该服务提供的事件流地址；不假定 Context7 提供旧版 `/sse` 端点。

`read_only_tools` 可用于 pp 自有的 stdio、HTTP 和 SSE 定义，默认空列表。填写 `tools/list` 返回的原始名称，区分大小写。配置拒绝空名称、重复项和通配符，未发现的名称会提示诊断。独立 Review 和只读子 Agent 只接受已发现且列入该配置的工具。子 Agent 还受父级和自身工具集合约束。Execute 中标为只读的工具按 Read 档审批，其余 MCP 按 Write 档审批。Plan 主 Agent 可用同一批 MCP 工具，其中未标为只读的工具按 Write 档审批。授权来自用户配置，服务自报的只读标记不授予权限，也不提供文件系统隔离。

### 接入 Exa

将下面的 `exa` 定义合并到 `~/.pp/agent/mcp.json` 的 `mcpServers`，然后运行 `/mcp reload` 和 `/mcp list`。

```json
{
  "mcpServers": {
    "exa": {
      "type": "http",
      "url": "https://mcp.exa.ai/mcp?tools=web_search_exa,web_fetch_exa",
      "read_only_tools": ["web_search_exa", "web_fetch_exa"],
      "timeout": 30000
    }
  }
}
```

- 匿名连接直接使用上述配置，受 Exa 免费限流和网络路径限制。
- 使用环境变量时，在启动 pp 前设置 `EXA_API_KEY`，并在 `exa` 中加入 `"env_headers": {"x-api-key": "EXA_API_KEY"}`。
- 直接配置密钥时，在 `exa` 中加入 `"headers": {"x-api-key": "YOUR_EXA_API_KEY"}`。两种方式同时设置时，环境变量优先。JSON 字面值会以明文保存在本地配置中。

`web_search_exa` 发现公开资料和来源链接，`web_fetch_exa` 读取已知 URL 的正文。需要库或 API 的具体用法时优先使用 Context7。需要原始网页内容或 Exa 不可用时可使用内置 `read`。显式的 `tools=` 参数限定服务返回的工具，认证和限流见 [Exa MCP 官方文档](https://exa.ai/docs/get-started/exa-mcp)。

### 传输与管理

请求头必须符合 HTTP 格式，值不能为空。`Accept`、`Content-Type`、`MCP-Session-Id`、`MCP-Protocol-Version`、`Last-Event-ID` 以及 Host／连接／消息分帧相关头由客户端管理，配置中不能覆盖。HTTP 不自动跟随重定向，旧版 SSE 返回的 POST 地址必须与配置 URL 同源，以避免将凭证转发至其他地址。一次请求的超时包含建连、发送和读取，默认 30000 毫秒；SSE 心跳不延长请求截止时间。

自动发现以下用户级来源，仅提取顶层 MCP 配置，不读取项目配置或 Claude 的 `projects` 记录：

1. pp 的 `mcp.json`。
2. Claude Code：`~/.claude.json`、`~/.claude/mcp.json`、`~/.claude/.mcp.json`，按此顺序。
3. Codex：`~/.codex/config.toml` 的 `mcp_servers`。

同名服务由最先出现的完整定义决定，不合并参数。默认沿用来源的 `enabled`；pp 的 `enabledServers` 可以覆盖来源禁用，`disabledServers` 优先级最高。外部文件始终只读，启停仅修改 pp 的覆盖列表。pp 的 `mcp.json` 会忽略未知字段并拒绝重复键。非法定义和不支持的传输在列表中标为 `unsupported / invalid config`，不启动。外部文件格式错误会生成脱敏诊断，其他来源仍可用。最多 32 个服务、256 个工具，单条协议消息最多 1 MiB；服务名只接受 ASCII 字母、数字、下划线和连字符，最长 24 字节且不能含 `__`。

外部来源仍只导入 stdio，Claude/Codex 的远程 HTTP／SSE 定义保持不支持；远程服务请写入 pp 的 `mcp.json`。Codex 支持导入 `command`、`args`、`env`、`env_vars`、`cwd`、`enabled` 和超时设置。`env_vars` 从当前进程读取；`tool_timeout_sec`／`startup_timeout_sec` 转为毫秒，两者同时提供时必须相同，因为 pp 当前统一使用请求超时。包含尚不支持的工具限制、认证或其他能力字段时标为不支持，避免静默忽略限制。

| 命令 | 行为 |
|---|---|
| `/mcp`、`/mcp help` | 查看核心命令帮助 |
| `/mcp list` | 查看当前加载的服务来源、名称和状态；不触发连接 |
| `/mcp enable <name>` | 保存启用覆盖并连接服务 |
| `/mcp disable <name>` | 保存禁用覆盖、停止服务并移除工具 |
| `/mcp reconnect <name>` | 按当前加载配置重连已启用服务，重新发现工具 |
| `/mcp reload` | 重读所有来源并重建连接与工具表 |

添加或删除服务直接编辑 JSON，然后执行 `/mcp reload`。启停先持文件锁重新读取配置，再以 `0600` 权限原子保存；保存失败不改变运行态。连接失败保留启用设置，可用 reconnect 再试。reload 的整体配置解析失败会保留旧连接；个别连接失败独立显示，不阻断健康服务和本地工具。进程回收失败属于严重错误，禁止继续模型任务。

TUI 的 `/mcp list` 是只读结果面板，按来源分组并单列禁用服务，仅展示名称和状态，Plan 与 Execute 使用相同的服务状态。打开时仍可在底部编辑和粘贴草稿，用 PgUp／PgDn 或滚轮滚动列表。Esc 关闭列表并保留草稿和对话位置，提交后回到对话区。`/mcp ` 提供子命令及服务器名称补全。行模式提供相同命令并输出文本；命令不进入模型历史，`-p` 不解析斜杠命令。管理操作只允许在空闲时执行，先收尾子 Agent，再同步主会话和后续子 Agent 的工具表。Plan 与 Execute 共用 MCP 连接。独立 Review 在模型工具表和执行层都应用只读授权。`/mcp reload` 和 `/mcp reconnect` 是刷新外部配置的唯一入口，可在 Plan 中执行。

连接遵循 [MCP 初始化流程](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle)，协商版本并发送 `notifications/initialized`，再分页调用 `tools/list`。支持 `2025-11-25`、`2025-06-18`、`2025-03-26`、`2024-11-05`。支持 stdio、Streamable HTTP 和旧版 HTTP+SSE 工具。Streamable HTTP 使用 POST，接收 JSON 或 SSE 响应，并维护初始化返回的会话 ID 与协商后的协议版本头；关闭时有界尝试 DELETE 会话，服务返回 405 不阻止本地清理。旧版 SSE 通过 GET 的 `endpoint` 事件确定 POST 地址，通过 `message` 事件接收响应。不支持 OAuth、resources、prompts、sampling、elicitation、Smithery、SSE 断线续传或服务端动态工具列表通知。

工具名通常为 `mcp__服务名__工具名`；特殊字符或组合名超过 64 字节时，工具部分使用确定性的 `tool_<hash>`，调用仍发送原名。TUI 消息区把该名称拆成 `MCP`、服务名与首字母大写的工具名三段着色显示，行模式仍输出原始名称。schema 原样传给模型（`strict: false`），支持 Completion 和 Responses。结果保留 `content`、`structuredContent` 等字段，包装为 `{"ok":true,"result":{...}}`；`isError:true` 转为 `ok:false`。同批调用仍按顺序执行。

当前模型工具表包含 MCP 工具时，运行时系统指令要求研究与发现优先选择适用的专用工具：代码符号和调用关系使用代码图工具，库／API 参考使用文档工具，浏览器检查或交互使用浏览器工具。内置 `rg`／`glob`／`read` 用于通用文本、路径、文件操作及专用工具未覆盖的内容；专用工具不可用时可回退。项目／库 ID 应从服务发现结果或返回元数据中确认，参数错误或空结果先按提示修正、缩小查询，不能直接认定服务不可用。这是模型选择指引，不改变工具集合、write/edit 要求或 Plan／Review 权限，也不保证固定调用率；没有可用 MCP 工具时不注入该 MCP 指引。

MCP 进程在 pp 进程内常驻：首次需要时连接，之后在 `/new`、`/resume`、`/tree` 与 Plan 进入／退出／审批之间复用同一批连接，退出时统一回收。普通传输故障、HTTP 认证失败或会话失效不自动重连、重试或重放工具调用，可用 `/mcp reconnect <name>` 重建；TUI 取消会回收当前连接，下一次新调用才惰性重建，要求完整工具定义不变，不重放旧调用。显式 reconnect／reload 允许工具定义变化。pp 退出时统一回收 MCP 服务进程、远程连接及 I/O 工作线程，关闭窗口或 Ctrl + C 后同样回收。远程请求取消时尽力发送 `notifications/cancelled` 并关闭本地传输；本地关闭不保证服务端工作已经停止。

MCP 按当前用户权限运行，没有文件系统沙箱。服务 stderr 丢弃；错误不输出响应体、命令参数、环境值、URL、会话 ID 或认证内容。成功工具结果会进入模型上下文和会话记录，服务应避免返回凭证。

```sh
cargo nextest run --locked --workspace mcp_
```

## LSP 语义导航与修改建议

`lsp` 是语义信息源，提供 `definition`、`type_definition`、`implementation`、`references`、`hover`、`symbols`、`diagnostics`、`rename`、`rename_file`、`code_actions`、`format`、`status`、`reload`、`capabilities`。AI 获取建议后重新读取文件，用 edit/write 执行文本修改，用 bash 移动文件或运行检查，再查询诊断验证。

按任务选择动作。下表为 `lsp` 工具的 JSON 参数示例，路径、行号和符号须替换为实际代码中的值；导航位置可从符号结果或文件读取中获得。

| 使用场景 | 调用示例 |
| --- | --- |
| 只知道符号名，查找所在文件 | `{"action":"symbols","file":"*","query":"ModelCatalog"}` |
| 查看某个文件的符号大纲 | `{"action":"symbols","file":"src/main.rs"}` |
| 从调用位置跳到声明 | `{"action":"definition","file":"src/main.rs","line":42,"symbol":"run"}` |
| 修改接口前检查引用和影响范围 | `{"action":"references","file":"src/main.rs","line":42,"symbol":"run"}` |
| 查看变量或表达式的类型定义 | `{"action":"type_definition","file":"src/main.rs","line":42,"symbol":"agent"}` |
| 查找 trait／接口的实现 | `{"action":"implementation","file":"src/lib.rs","line":10,"symbol":"Service"}` |
| 查看类型签名或 API 文档 | `{"action":"hover","file":"src/main.rs","line":42,"symbol":"run"}` |
| 排查或验证局部修改的诊断 | `{"action":"diagnostics","file":"src/**/*.rs"}` |
| 获取符号重命名建议 | `{"action":"rename","file":"src/main.rs","line":42,"symbol":"run","new_name":"run_agent"}` |
| 获取移动文件后的引用更新建议 | `{"action":"rename_file","file":"src/old.rs","new_name":"src/new.rs"}` |
| 列出当前位置的快速修复 | `{"action":"code_actions","file":"src/main.rs","line":42,"query":"quickfix"}` |
| 选择并解析刚才列表中的第一个建议 | `{"action":"code_actions","file":"src/main.rs","line":42,"query":"quickfix","selection":"0"}` |
| 获取文件格式化建议 | `{"action":"format","file":"src/main.rs"}` |
| 排查服务器发现与连接状态 | `{"action":"status"}` |
| 查询覆盖某个文件的服务器能力 | `{"action":"capabilities","file":"src/main.rs"}` |
| 修复配置或服务器故障后重新连接 | `{"action":"reload","file":"src/main.rs"}` |

工具参数说明：

| 参数 | 含义与适用范围 |
| --- | --- |
| `action` | 必填，选择上述动作。导航、诊断与修改建议均只返回信息；`reload` 管理服务器连接。 |
| `file` | 文件路径默认相对启动目录，也接受绝对路径。导航、符号、诊断和修改建议动作必须提供。`symbols` 的 `"*"` 表示工作区符号搜索，必须同时提供非空 `query`；具体文件表示完整大纲，不按 `query` 筛选。`diagnostics` 接受具体文件或有界 glob（最多 20 个文件），拒绝 `"*"`。`rename_file` 接受现有文件或目录。`capabilities`／`reload` 可用具体文件筛选服务器，省略或传 `"*"` 时覆盖所有已发现服务器；`status` 无需此参数。 |
| `line` | 从 1 开始的源码行号，用于导航、符号重命名和 code action；省略时为 1，实际查询应提供已核对的行号。 |
| `symbol` | 在指定行定位目标文本，不是全工作区搜索。`run#2` 表示该行第二次出现的 `run`，出现次数从 1 开始。位置查询应同时提供 `line` 和 `symbol`；项目感知的 Rust 定义／引用／重命名查询在显式传入 `line` 时要求 `symbol`。省略时取该行首个非空白字符。 |
| `query` | `symbols` 工作区搜索的非空查询词；或 `code_actions` 的动作类型筛选，如 `quickfix`、`refactor`、`source.organizeImports`。按建议标题选择应使用 `selection`。 |
| `new_name` | `rename` 的新符号名，或 `rename_file` 的目标文件／目录路径；目标路径相对启动目录，也可使用绝对路径。建议仍需经过普通工具执行。 |
| `selection` | 仅用于 `code_actions`，传字符串形式的从 0 开始的序号（如 `"0"`），或标题子串。省略时列出建议；选择时保持原来的文件、行、符号与类型筛选一致。 |
| `timeout` | 可选，总调用等待预算，单位秒，范围 5..=300，包含服务器启动／索引等待。省略时普通动作和 Rust 诊断使用至少 20 秒的预算，其他诊断使用配置的 `requestTimeout`。 |

代码探索遵循项目与技能的工具选择规则：适用的专业 MCP 优先，之后优先使用 LSP 处理语义问题；字面文本与路径发现用 `rg`／`glob`。LSP 报告不可用或覆盖不足时，说明原因后使用搜索和读取补齐。首次实际查询会按需启动服务器，`status` 中的 `not started` 是懒启动的正常状态，无需先 `reload`；`capabilities` 会启动服务器以检查能力。Plan／Review 可以查询建议，只有 Execute 可以 `reload`，修改操作仍受原有工具门禁约束。

从 Rust 项目的子目录启动时，`pp` 会向上查找最近的项目标记，并用该目录初始化 `rust-analyzer`。Rust 语义导航和诊断会等待工作区索引就绪。`status` 会显示索引中或工作区加载失败，诊断等待超时显示为未验证。

行为设置在 `~/.pp/agent/settings.yml`：

```yaml
lsp:
  enabled: true
  lazy: true
  diagnosticsOnWrite: true
  diagnosticsOnEdit: false
  diagnosticsDeduplicate: true
  requestTimeout: 10         # 秒，5..=300
```

旧字段 `lsp.formatOnWrite` 会被忽略。使用 `format` 查询格式化建议。write/edit 始终原样提交 AI 提供的内容。

服务器定义按内置 → `~/.pp/agent/lsp.json` → `<启动目录>/.pp/lsp.json` 浅合并，数组／对象整项替换；也支持直接以服务器名称为键的顶层映射：

```json
{"servers":{"rust-analyzer":{"command":"rust-analyzer","args":[],"fileTypes":[".rs"],"rootMarkers":["Cargo.toml"]}}}
```

配置忽略未知字段并拒绝重复键和无效的已知字段。LSP 配置错误在工具内报告，不阻止 Agent 启动。修复磁盘配置后使用 `reload`，它会重新读取配置并重建目标连接，不调用服务器私有命令。客户端身份包含 cwd、命令、参数和初始化选项；`idleTimeoutMs` 缺失或为 0 时不自动回收。

- rename、rename_file、format 始终返回建议，不写盘、不移动文件。code_actions 默认列出动作；`query` 筛选类型，`selection` 按 0-based 序号或标题子串选择并 resolve。原始 `request` 入口已移除；旧 `apply=false` 兼容接受，`apply=true` 明确拒绝。
- 建议带来源服务器、原始编辑与版本、基线／候选文本及 diff；原始 LSP 坐标为从 0 开始的 UTF-16 位置。版本、范围和重叠先校验；资源操作保持原有顺序，在虚拟状态中验证。目录 rename/delete 的普通文件总正文上限为 256 MiB，磁盘遍历与虚拟创建／覆盖／移动叠加都计入同一预算；超限只拒绝建议，不提交文件。多服务器建议独立呈现，失败和覆盖不完整明确标记，AI 须比较冲突并重新读取文件后操作。
- 服务器 `workspace/applyEdit` 一律回复 `applied:false`；不执行任何 `workspace/executeCommand`。命令型 code action 不可执行，edit 与 command 并存时提示建议可能不完整。
- diagnostics 接受文件与有界 glob（最多 20 个文件），不执行 CLI adapter。`file:"*"` 不再运行 cargo／tsc／go／pyright；需要全项目检查时由 AI 使用 bash。Biome／SwiftLint 的旧 CLI 适配器不再自动运行。
- 信息与建议查询属于 Read 档，Plan／Review 和只读子 Agent 也可使用；reload 属于 Write 档。实际修改沿用文件／bash 工具的权限，分步执行不保证跨工具原子性。
- 保存后同步真实提交的内容，最多等待 500ms 内联诊断，未完成的交给后台。迟到报告不会主动请求模型，下一次普通请求才注入 `LSP diagnostics (late)`。自动报告按消息身份去重，显式查询返回完整报告；旧会话冻结报告继续兼容恢复。
- TUI 的 LSP 文本结果默认预览 4 行，Ctrl + O 展开完整内容。`symbols` 保留逐项换行与层级缩进，折叠时长行以省略号截断，文件大纲不重复显示标题中的路径。

语言服务器进程本身不是文件系统沙箱；上述规则约束 pp 的调用和提交行为。

```sh
cargo nextest run --locked --workspace lsp_
```

## 上下文用量与压缩

- **用量可见，不增加查询命令。** TUI 输入栏上沿右对齐，依次显示速度、任务短标题、上下文、输入/输出、缓存读/写、费用、耗时，各组使用 Nerd Font 图标并以 ` · ` 分隔，不显示 In/Out/CRead/CWrite 等文字标签。上下文图标（Nerd Font `U+E62A`）和数值均为白色，已知容量显示 ` 81.6%/500K`，容量未知时显示当前估算量和 `?`。数量达到千/百万使用 K/M，保留一位小数并去掉无意义的 `.0`（如 `999`、`1K`、`12.3K`、`1M`）；速度始终保留一位小数（如 `30.2 tok/s`、`1.0K tok/s`）。CLI 的完整整数用量与输出协议保持不变。读取用量快照不发送网络请求。
- **子 Agent 详情速度。** `/tasks` 的详情页在 `subagent` 标识后显示 speed，复用主会话的速度图标、配色和计算方式；按事件时间戳回放采样，成功请求完成后用服务端用量校正，缺少数据时显示 `— tok/s`。窄屏按缓存、I/O、速度、费用、耗时、上下文的顺序整组隐藏指标，保留 `subagent` 标识。
- **实时请求指标。** 速度数值沿用主题色。低于 60 tok/s 或缺少速率数据时显示低速表盘 `f0f86`，达到 60 tok/s 时切换为中速表盘 `f0f85`，达到 120 tok/s 时切换为高速表盘 `f04c5`。只有超过 180 tok/s 时，图标才切换为大红色火焰（Nerd Font `f06d`，Unicode `🔥`，ASCII `!`）。输入/输出两侧分别蓝色/绿色，缓存读/写两侧分别紫色/橙色，末尾耗时图标与数值为白色。速度保留现有约 2 秒窗口、250ms 刷新的 UTF-8 字节除以 3 估算，首个输出开始计时；成功完成后使用服务端 output tokens / 完整请求耗时校正。工具执行、请求间隙和下一请求等待期间保留上一笔速度。`out` 累计整个会话所有已完成普通请求的服务端 output tokens：生成中的本次请求还没有 usage 时，在累计值上叠加已接收输出字节除以 3 的实时估算，请求完成后随服务端 usage 一起刷新（失败或取消只丢弃本次估算），所以该数字只会增长；`in` 和缓存量仍只表示最近一次完成的普通请求，始终不是本次请求的估算值。input 包含缓存读写，缓存只是明细。未知显示 `—`，明确的零显示 `0`。失败或取消清除速度、保留最近成功计数；新会话、切模型/effort、恢复、树导航和成功压缩清空最近请求指标，其中切模型/effort 与成功压缩保留本会话累计 `out`，新会话、恢复、树导航和 Plan 交接连累计一起归零。压缩流不会覆盖这些指标。空间不足先缩短或隐藏标题，再依次整组隐藏缓存、I/O、速度、费用、耗时，最后保留 Ctx；按显示列计算，不拆开图标。队列与临时状态保留上下文字段所需空间。
- **任务短标题。** TUI 主 Agent 在每次独立任务开始时后台生成标题，优先使用已启用的 `fast` 角色及其备用模型。角色未启用时使用当前主模型。批准计划并开始执行时，根据已批准的计划标题生成新的任务短标题。提示词要求使用用户任务的语言，输出一行最多 128 个 token 的纯文本。生成请求省略输出 token 上限，状态栏按可用空间最多显示 48 列。后续轮次、Steering 和继续任务沿用标题。每次独立任务、新建、恢复或树导航都会清空上一个标题。任务结束时取消尚未完成的标题请求。标题请求使用独立的无工具上下文，以 `task_title` 用途写入统计。
- **会话费用。** 状态栏显示主模型、备用模型、子 Agent、压缩、计划审阅与标题请求的已结算金额之和。跨任务、切模型、切档位、Shell 命令和同一会话的树导航保留费用，新会话重新累计。请求落定后按服务端 usage 累加可计价金额，即使统计库写入失败也会累计。费用字段只显示 `cost.currency` 对应的图标和按 `cost.exchange_rate` 换算后的金额。金额大于 10 时保留两位小数，其余保留三位。没有可显示的小计时隐藏费用字段。
- **恢复费用。** `/resume` 和启动时恢复会话按统计库为这些请求记录的费用快照汇总可关联到该会话的请求，包括各分支和子 Agent。状态栏在恢复完成后立即显示可用的历史小计，后续实时费用接着累计。修改模型配置不改变历史小计，历史范围取决于本地统计记录，`pp gc` 清理或旧请求缺少会话关联／缺少费用快照会减少可回算范围。
- **估算不是 tokenizer。** 新建空会话及 `/new` 后显示零用量，未发送的输入草稿不计入用量。有对话历史后，`~N` 按当前会话原生请求的 UTF-8 JSON 字节数除以 3 向上取整，内嵌图片按每张 4096 个 token 估算。计入的内容包括 system/instructions、工具 schema、参数、结果及原生／加密 reasoning 的 JSON 开销；不保证准确率或一定不会超限。CLI 百分比向下取整，TUI 保留一位小数，均允许超过 100%。最近请求的服务端 usage 独立显示，不累计为上下文占用，也不重复计算 cached/reasoning 明细；没有 usage 时 CLI 显示 `unavailable`，TUI 计数字段显示 `—`。初始化、恢复、`/new`、切模型／effort、会话树跳转和压缩成功后清空最近 usage，摘要请求不覆盖它；累计 `out` 只在初始化、恢复、`/new`、树跳转和 Plan 交接时归零。
- **请求体和上下文分别计量。** [供应商传输设置](#供应商传输设置)只调整发出的普通请求，省略旧图不会改写本地会话。状态栏继续按本地完整上下文估算，缩减后的服务端 usage 不参与完整历史的阈值校准。明确的 token 超限仍会触发紧急裁剪，必要时再进行摘要压缩。
- **容量必须显式配置。** 每模型 `context_window` 为可选的正整数 token 数；省略表示未知，拒绝 null、0、负数、小数、字符串及溢出，未选中的模型也校验。不根据模型名猜容量；订阅模型仅采用模型目录明确返回的容量。`auto_compact` 默认 true，`auto_compact_threshold_percent` 默认 80 且必须为 1..=99 的整数；修改后重启生效，无运行时开关命令。当前模型没有容量时显示 `Auto compact: inactive (context_window not configured)`，不显示虚构的百分比；明确关闭则显示 `off`。切模型只用目标模型的容量，恢复只用当前模型目录配置，不继承旧模型或日志中的容量。
- **主动 `/compact [focus]`，自动在每次普通请求前检查。** `/compact` 支持可选聚焦说明（可多行），支持 TUI 和行模式；`-p '/compact'` 仍是普通提示词。自动检查包含刚接受的用户输入及同一任务内完整工具批次的增长；用量达到阈值时先摘要，再继续任务。手动压缩不要求已知容量；空历史、只有待回复用户输入或只有一个完整 exchange 时返回 `Nothing to compact.`，不发请求、不创建空日志。TUI 仅空闲时接受命令，运行中草稿可编辑，Esc 等待实际取消终态后恢复；自动压缩仍属于当前任务。手动压缩成功后，消息区显示压缩前后的估算 token 数；无需压缩、已取消或失败时，也会显示相应结果。命令回显只在当前界面可见，不作为普通用户消息写入会话，也不会额外显示任务完成标记。
- **当前模型总结旧前缀，近期交互原生保留。** 完整 assistant 回复或 assistant calls 与该批全部 tool results 构成安全 exchange；Responses 的 reasoning 与输出／calls/results 不拆开。至少保留最后一个完整 exchange 和其后待回复用户输入；后缀预算为 `min(16384, context_window / 5)`，容量未知为 16384 tokens，最后一个 exchange 超预算也整体保留。旧摘要参与再次摘要，不叠加摘要链。摘要只发送当前 system/instructions、旧原生前缀和固定摘要请求，不发送近期后缀，不配置或执行工具，不改变当前 effort。摘要目标为 `min(2048, max(1, context_window / 16))` tokens（未知容量为 2048），输出上限为目标的两倍；候选为一个 `[Context summary]` 用户消息加原生后缀。当前终端中已显示的消息仍可向上翻阅。可从磁盘恢复的范围见[会话持久化与恢复](#会话持久化与恢复)。
- **有限失败，不裁掉最新 exchange。** 已知容量时，摘要请求的估算输入加输出上限必须不超过容量；不做分块摘要。空白、拒绝、工具调用或截断的摘要不能提交。手动候选未变小则保持原历史；自动候选还必须严格低于触发阈值，否则报 `cannot compact: retained context exceeds automatic threshold` 并停止当前任务。系统／工具 schema、当前输入或最新 exchange 太大而无可压前缀时同样有限失败。模型调用错误沿用统一有界重试及角色 fallback；主备均失败、取消或 state 写失败时恢复原生历史，不执行摘要工具，不继续普通请求，不重放已执行工具。手动取消不改写历史任务的 done/aborted 状态；自动失败／取消走当前任务的终态处理。

上下文回归覆盖双协议 usage-only／completed usage、手动与任务内自动压缩、容量与额度门槛、摘要失败矩阵、连续恢复的 native append cursor、真实 PTY 的 Esc／草稿／阈值颜色／60 与 30 列 resize，以及 `ulimit -f` 残尾恢复。独立临时 Python 标准库 runner 在 loopback HTTP + 100×30 PTY 上验证两协议的手动压缩、恢复和两个只读批次后的自动摘要；未使用个人配置或真实远程供应商，Linux 未在本次环境实机验证。

## 会话树与 Esc

运行中按一次 Esc 中断当前任务，等待连接／受控进程回收和历史保存完成后恢复输入。空闲、输入完全为空且没有其他面板时，500ms 内连续两次 Esc 打开 `/tree`；其他输入、粘贴或任务状态变化会重置双击。关闭菜单、取消 ask 或中断任务的 Esc 不计入双击；Ctrl + C 仍退出程序。

TUI 空闲时提交无参数 `/tree`，在原消息区域浏览当前有效历史的完整消息卡，复用普通对话的 Markdown、工具、diff 与 ask 渲染，不另开弹窗或搜索栏。回退后放弃的消息永久退出有效历史，恢复会话和后续 `/tree` 均不可找回；`b` 不执行任何操作。进入时所有消息左右各预留一列；移动候选只移动外围虚线框，不改变正文宽度、换行或组高。标签保留当前路径圆点与角色，状态行显示 `[current]`。回退到首条问题之前时，有效历史为空，再打开 `/tree` 直接关闭空预览，不额外发送通知。加载期间保留普通消息区域，在原输入区显示加载状态与提示。

底部提示为 `↑/↓ step  ←/→ user turns  f filter  󰌑 rewind  󱊷 cancel`。↑/↓ 前后选择安全节点，首尾不循环；←/→ 按有效历史顺序跳到前后用户节点；Home/End 选首尾。`f` 循环全部／隐藏工具／仅用户，尽量保留节点身份；候选被隐藏时选择其后的可见节点，否则选最后一个。PgUp/PgDn 和滚轮只滚动消息物理行，不改变候选；后续方向键导航会重新显示候选。Enter 跳转，Esc 一次退出；普通输入、Ctrl + O 与粘贴只消费，不搜索也不改草稿。工具说明、整批结果与 diff 作为一个安全节点整体框选，不能在调用和结果之间截断。超高消息仅绘制真实边界，裁切处不伪造闭合边框；窄屏裁切提示而不换行，宽度不足三列时省略外框。取消后恢复原消息 viewport、草稿与输入历史；成功回退后清理原生滚动历史，按新的有效路径重建普通对话；取消或失败不清理。原生历史不写入全树预览、虚线框或提示。

选择用户消息会回到该问题之前，并在输入框为空时回填问题；选择助手回复或工具批次会保留该节点的完整上下文。选中当前叶子只关闭面板。回退不请求模型、不重跑工具、不回滚项目文件或 bash 副作用。模型、思考级别、当前工作目录与工具配置保持当前值；跨协议复用历史转换，不支持转换时拒绝回退并保留当前状态。项目指令按当前文件刷新。标签和历史 ask 重新作答暂未提供。

树回退本身只让旧分支逻辑失效。后续压缩重写日志时，已超出保留范围的记录会被移除。回退同步追加带 `data.tree.leaf` 和完整目标原生 session 的现有 `pp.session_state`；只有提交成功才替换内存历史和画面，失败保留此前历史和草稿。原始消息、native append、显示事件和旧 state 保留原字节以供审计，不承诺秘密擦除或节省磁盘；物理 `parentId` 仍连接追加末尾，不表示消息仍有效。例如 A → B → C 回退到 B 助手后，即使立即退出，恢复、回放、列表摘要及 `/tree` 也只使用 A/B；新输入 D 后是 A → B → D，C 的 ID 不可再选择。回退到首条用户消息之前提交 `leaf:null` 和空对话，列表仍保留该 `Untitled session`。恢复原生上下文使用最新完整 state 加后续 native append，不从旧普通消息补齐。

树完整解析和校验旧日志后，仅输出最终已提交的根到叶路径，避免读取废弃节点的展示区间。会话只保留最终有效路径，不提供找回废弃分支的入口，也不支持手工编辑会话日志改变有效性。读取不改写文件字节或 mtime。行模式提示 `/tree requires the TUI`；`pp -p '/tree'` 仍是普通模型任务。

## 会话持久化与恢复

TUI 空闲时提交 `/resume`，或启动时使用不带 ID 的 `pp -r`，都会打开全屏 `Resume session` 面板；后者要求交互终端，非交互环境报错退出，也不与 `-p` 联用。默认只显示当前工作目录的会话，→/← 或 Tab 切换当前目录和全部项目。每次打开先在后台 worker 中扫描 sessions 目录的元数据，把新增或变化的会话日志增量同步到 `history.db`；面板中的键入查询随后只查该库，不再遍历文件。同步只重新解析设备／inode、字节数或 mtime 发生变化的文件，未变化的文件只读取元数据，不改写会话日志内容或 mtime。顶部输入搜索词，匹配首条用户摘要、首条非空助手文本预览、完整 ID、目录，以及该会话日志中所有物理分支的完整 user 正文；命中旧分支或压缩前正文只说明历史存档包含该词，恢复仍按最新会话 leaf。查询支持粘贴、Backspace 删除字符和 Ctrl + U 清空；输入按空白拆分并转小写，所有词都须命中且可落在不同字段或不同消息，词按字面子串处理——1–2 个 Unicode 字符（如“模型”）、`%`、`_`、引号和 `OR` 都只作字面量，不作为查询语法。结果先显示置顶会话，每组内部按文件最后修改时间的秒与纳秒倒序、再按完整 ID 倒序，不按相关度重排。列表每条会话只占一行：左侧显示 `5m ago`／`1h ago`／`2d ago` 等短相对时间，右侧显示首条用户消息摘要，置顶项带 Nerd Font 图钉图标 ``；标题按会话 ID 使用稳定配色，行背景交替深浅，选中项为整行蓝底深色文字。底部详情展示所选会话的文件大小、首条非空助手文本预览、路径、ID 及 `current`／` done`／`■ aborted` 标记。摘要折叠空白并最多保留 80 个 Unicode 字符，预览最多 200 个，超长追加 `…`。列表从日志开头读取最初的用户摘要和首条非空助手预览，取得后停止前向扫描；即使发生树回退，也保留最开始的标题和预览。完成状态从文件末尾反向查找最近的用户／助手记录或错误／取消标记，中间的流式事件不参与完整解析；不调用模型生成标题。

会话置顶优先、组内按文件最后修改时间倒序（相同时间按完整 ID 倒序），默认选中第一项。Ctrl + P 置顶或取消置顶所选会话，保存成功后重新排序并继续选中同一个 ID；失败保持原状态、查询和选择并提示可重试。置顶偏好保存在 `history.db` 的独立表中，重启和重建会话索引后保留，不改写会话日志或 mtime。搜索与目录筛选同样应用于置顶会话，不匹配的置顶项不会显示。↑/↓、Home/End、PgUp/PgDn 导航，滚轮移动选择，Enter 恢复，Esc 取消。筛选或切换范围后重新选中第一项；窗口缩放保留选择。查询进行中显示加载状态，仍可继续输入、粘贴、退格、清空或切换范围，Esc 也可关闭；加载期间不响应 Enter、置顶和删除。每次打开分配新的面板代次，每次查询分配请求编号，只安装代次与最新请求都匹配的回复；关闭后到达的旧结果不会重开面板或覆盖其他状态。Delete 或空查询时的 Backspace 请求删除，面板内 Enter/y 确认、Esc/n 取消；当前会话及持锁会话不可删除，但仍可搜索。扫描、恢复、置顶保存和删除均在 worker 中执行。单个坏文件跳过并提示数量，未产生用户消息的日志不展示；已提交根回退的空历史仍使用日志最初的消息摘要展示，选中时才做完整恢复校验。浏览和搜索不加恢复锁、不改变日志字节或 mtime。

加载时取消会保留旧界面，但扫描结束前 worker 仍忙碌，迟到回复不会重新打开列表；恢复、置顶保存或删除提交后不能取消或重复操作。删除成功后重新同步索引以清理派生行；若索引刷新失败，显示错误并禁止继续操作旧行——原文件已删除，不能报告为删除失败，重开面板会再次尝试同步；原文件删除失败则保留索引与选择。选择当前 ID 仅关闭列表，不重加锁、不重放历史，也不回填输入回忆。

`/resume` 恢复所选会话：按当前叶子的逻辑路径替换可见对话和模型上下文，保留当前模型、协议、思考级别、工具限制、edit 模式和工作目录；输入回忆来自所有项目共享的独立输入历史，不因恢复清空、回填或重放记录；恢复目标 workflow，按目标模式停止或重建 MCP，并在 UI 接管新清理句柄后完成交接。保存时的模型被删除或修改、原目录已不存在，也可以恢复；跨模型或跨协议时转换历史，去除绑定旧模型的 Responses 状态，同一模型则保留原生推理历史。后续输入继续追加原会话日志和当前分支，不重跑旧工具。失败时仍可在旧会话继续输入。行模式仅提示 `/resume requires the TUI; use pp --resume SESSION_ID.`，不支持 `/resume ID`；按 ID 启动恢复仍使用启动参数。

下表的自动续跑行为适用于 Execute；Plan session 的 `-r`／`-c` 例外见上方 Plan 节。

| 命令 | 启动行为 | 任务后行为 |
|---|---|---|
| `pp` | 新的惰性 session，不请求模型 | 原有 TUI / 行模式 |
| `pp "提示词"` | 启动后立即提交首条提示词 | 继续交互，行模式读到 EOF 后退出 |
| `pp -p TEXT` | 发送一次新任务 | 退出 |
| `pp -r` | TUI 直接打开会话选择面板（非交互终端或与 `-p` 联用时报错） | 面板内选择恢复后继续交互 |
| `pp -r ID` | 精确恢复，不发送 HTTP | 等待输入；行模式可 EOF 退出 |
| `pp -r ID -p TEXT` | 恢复后追加一次 TEXT | 退出 |
| `pp -c` | 选择全局最近修改的 session，刷新项目规则和技能摘要后发送已保存历史 | 继续交互；行模式 stdin EOF 退出 |
| `pp -c ID` | 精确恢复，刷新项目规则和技能摘要后发送已保存历史 | 同上 |
| `pp --model MODEL` | 本次运行用模糊选中的模型与档位（不写 `agent.db`，不改变默认模型或默认档位） | 原有 TUI / 行模式，可与 `-p`／`-r`／`-c` 组合 |
| `pp /COMMAND` | 启动后立即执行一条斜杠命令；TUI 执行后保持交互，行模式执行完待 stdin EOF 退出 | TUI / 行模式，可与 `--model`、`--permission-mode` 或旧审批参数组合，与 `-p`／`-r`／`-c` 互斥 |

`-c` 不附加“请继续”、不重复最后一条用户消息、不回滚助手回答，也不重放旧工具调用。只能使用完整 ID：`YYYY-MM-DDTHH-MM-SS-<32位小写hex>`，例如 `2026-10-17T01-02-03-0123456789abcdef0123456789abcdef`；日期时间使用创建时的本机时区，精确到秒，随机后缀避免同秒冲突。不支持前缀或文件路径，旧的 Unix 毫秒格式 ID 不再接受。`-r` 缺 ID、`-r` 与 `-c` 同用、`-c` 与 `-p` 同用均报错。

会话日志唯一位置为 `~/.pp/agent/sessions/<ID>.zst`。启动、草稿和本地命令不创建 session 目录或文件（运行诊断日志独立创建）；只有真实 HTTP stream 打开调用返回（收到 headers 或请求失败）后才创建。因此请求仍在等待首次 headers 时被强杀，不保证已有日志。主动 Esc 取消是例外：即使 headers 尚未到达或任务尚未发送 HTTP，也同步保存已接受的用户输入和取消终态，供后续恢复。ID 使用 16 字节 OS 随机数；新目录权限 0700，新文件 0600，不改已有目录权限。日志包含完整对话和工具结果，不保存 Config、API key 或 HTTP headers；Zstd 只提供压缩，不提供加密，文件仍须按敏感数据处理，不要提交或随意共享。会话日志仍是恢复、树导航、压缩和 latest／`-r`／`-c` 选择的唯一权威；`history.db` 只提供输入回忆和会话搜索，其派生索引缺失或损坏不影响按会话日志恢复，也不能反过来重建模型上下文。

启动参数 `-r` / `-c` 使用原工作目录、edit 模式、工具限制、模型引用、思考级别、基础系统提示词和保留的历史；请求前按当前文件刷新项目规则及技能摘要，并继续追加原文件，不分叉。原目录缺失或不可进入时报错，不回退到启动目录。模型必须仍存在于当前 catalog 且实际 model/protocol 未改变；凭据、base URL、HTTP 超时和每任务请求上限使用当前配置。启动恢复失败是非零退出，不进入禁用模型的交互兜底；运行中的 `/resume` 恢复失败保留旧会话、工作目录与列表选择，不发送模型请求。

TUI 恢复可见消息、工具结果和错误，输入框为空；不恢复草稿、菜单、滚动位置或布局缓存，也不从会话日志重建用户输入回忆。输入回忆只来自所有项目共享的输入历史，重放历史不会追加新的输入记录。恢复的 bash 卡片显示保存的退出状态，并为前台命令显示当前安装 Agent 的超时配置，不伪造耗时。未完成展示事件显示 `Previous request was interrupted.`，不加入模型上下文。行模式不重印旧回答。恢复 ID 与首次创建 ID 分别通过 stderr / TUI Note 提示 `Resumed session: <ID>`、`Session: <ID>`；stdout 仍只有模型回答。退出时若当前会话已保存，额外向 stderr 输出一行 `Resume with: pp --resume <ID>`；TUI 在恢复终端模式后输出，未创建会话或 `/new` 后尚未创建新会话时不显示。

“最新”按文件修改时间选择，时间相同按 ID 字典序降序；只查看恢复不会提高排序，不按项目过滤。session 文件必须是普通文件，不跟随符号链接；进程通过 `~/.pp/run/sessions/SESSION_ID.lock` 持有非阻塞排他锁，另一进程恢复同一 ID 会报 `session is already in use`。最新文件损坏或已锁时直接报错，不换另一个文件。锁覆盖整个 session 生命周期，包括等待输入、回复完成、任务取消及请求失败；退出或进程崩溃时由操作系统释放。恢复其他 session 时先获取目标锁，成功切换后释放旧锁，失败保留原会话；选择当前 ID 不重加锁。每次成功获取锁刷新锁文件的 mtime，不修改原会话日志的 mtime 或排序；锁文件存在不表示正在占用。新目录权限为 `0700`、锁文件为 `0600`，拒绝锁目录及锁文件本身为符号链接、锁文件不是普通文件的情况。

会话日志只使用一套逻辑持久化结构，不保存版本字段，也不兼容其他结构。物理文件是 RFC 8878 Zstandard 流，兼容三种形态：运行期写入以 `rusty_zstd` 默认压缩级别 3 按单条逻辑记录写成一个带 xxHash64 校验和的帧并拼接；经 `pp gc` 归档重压后合并为整体单帧（同样使用级别 3 与 xxHash64 校验和）；通过 `-r`/`-c`/`/resume` 恢复已整体压缩的会话继续对话时，直接在末尾按单条记录追加新帧（形成混合流，下次 `pp gc` 会再次合并为单帧）。无论哪种形态，每条逻辑记录解码后仍是以换行结尾的 JSONL，单条记录明文上限为 32 MiB，不能直接用文本工具读取或按物理行计数。首条逻辑记录为 `type:"session"` 的 header，保存完整 session ID、原工作目录和 UTC RFC3339 毫秒创建时间。后续每条记录包含 `values` 与 `root`：`values` 追加本会话首次出现的共享值，`root` 引用本条逻辑记录。共享值用 `s` 保存原始标量、`a` 保存数组元素引用、`o` 保存对象字段引用，只允许引用已定义的值。正文、思考、工具参数与结果、提示词、配置及完整历史快照复用同一份数据；不同轮次与 attempt 的记录身份、顺序及提交边界仍独立保留。去重只按完整 JSON 值相等判断，不合并相似文本或不同轮次。工具参数及 JSON 字符串保持原文，禁止通过解析、重排来改变供应商请求。

展开共享值后，逻辑条目保留 `id`、`parentId`、`timestamp` 形成物理线性链；`message`、`model_change`、`thinking_level_change` 与 `custom` 承载消息、设置及扩展。`pp.session_state`、`pp.native_append`、`pp.instructions` 保存无损原生请求及增量；`pp.workflow` 与 state 保存模式、绑定计划及审查报告。`pp.event`、`pp.error`、`pp.cancelled` 与消息的 `ppReplay` 顺序元数据恢复展示卡片；普通 assistant/toolResult 消息不反推模型上下文。模型审计记录不提交模型切换，后续原生 state 才是提交点。读取、TUI 回放、会话树及搜索索引共用流式解码器：索引与会话树使用单调递增的逻辑偏移，恢复截断与混合帧追加使用已验证完整帧末尾的物理偏移。未知结构、损坏完整记录、无效引用与非法状态明确失败，不自动兼容。

首个 `pp.session_state`、用户原生输入、每个完整模型/工具批次及设置更改均同步落盘。新格式将流式正文、思考及已执行工具合并为展示快照，在完整批次提交、模型 attempt 失败、主动取消或普通错误时保存；失败／取消快照用 `stopReason:error`／`aborted` 标记，不进入模型请求，也不作为成功完成的列表预览。SIGKILL 或掉电可能丢失本轮尚未提交的流式正文，但已保存的用户输入仍可恢复。原生历史与展示日志分离，Responses item ID、encrypted reasoning、call_id 及工具原始结果均保留。完整工具批次在下一次请求前提交；网络错误不撤销已执行工具。写入失败锁存首次 `persisting session` 错误，当前已接受工具批次仍执行完毕，停止后续 HTTP；`/new` 或重启后才可重新发送。模型/思考级别设置写入失败保留旧内存选择。

**多次压缩会缩短可恢复的历史。** 手动和自动压缩共用同一个会话 ID 和保留规则。首次成功压缩时，pp 追加带有 `data.compaction: true` 的完整 `pp.session_state`，保留全部旧记录。此后每次成功压缩时，pp 在同一目录重写日志。以 A → 压缩① → B → 压缩② → C 为例，第二次压缩后可回看 B 和 C。压缩① 的摘要和当时保留的原生后缀只用作重建 B 的起点，恢复当前请求则使用压缩② 的快照和 C。A 的旧消息记录已从会话日志移除，无法再通过 `/resume` 或 `/tree` 找回。再次压缩会继续向前移动保留起点。会话搜索在下次索引同步后只匹配保留记录。连续自动压缩之间没有新用户消息时，会话仍可通过自定义标题或 `Compacted session` 找到。独立输入历史、工具资源和统计记录不随重写删除。

无压缩标记的旧会话从首次带标记的成功压缩开始计数。切换模型、工具输出裁剪、回退、失败、取消或无需压缩都不会推进保留起点。重写保留会话头、自定义标题和有效节点 ID，重建共享值表和 `parentId` 链。指向已移除节点的回退记录以自身完整快照为新起点。临时文件同步完成后才原子替换原路径，替换前失败或取消保留原日志。压缩成功后立即退出也能恢复摘要与近期后缀。

`ContextUpdated`、请求开始／输出进度／完成指标、压缩阶段／结果事件及摘要调用的 assistant/thinking 流不写 `pp.event`；恢复重新估算，不恢复旧 usage。首个 state 必须包含完整 Session；后续省略 `session` 表示沿用已折叠所有先前增量的原生请求，并逐条校验本条元数据。产品只在已经完整提交原生增量的明确边界省略基线；换模型／请求配置、协议转换、压缩、tree 选择及 Plan 交接仍保存完整 Session，不按消息条数推断历史相等。追加时以同步写入 state 为提交点，重写时以原子替换为提交点。两者均不承诺断电绝对原子性。

仅允许忽略末尾未换行的残缺记录；恢复时提示，首次真正追加前持锁截去残尾。完整坏行、未知结构或记录、ID 不符或协议不符均报错，不覆盖旧日志。正常退出和完整批次可恢复；强杀期间的未完成回答不提交到模型历史，工具副作用不提供事务、回滚或 exactly-once 保证。

`/new` 保持当前模型和思考级别，清空原生历史并释放旧 session 锁，旧日志与锁文件保留；下次真实模型请求才创建新 ID 并获取新锁。

## 工具执行与权限

启动默认使用 **Manual**（`manual`）。`settings.yml` 中的旧字段 `tools.permissionMode` 会被静默忽略。如需覆盖本次运行权限模式，可使用 `pp --permission-mode <plan|manual|acceptEdits|auto|fullAccess>` 或 `pp --yolo`。

`permission.toml` 会忽略未知字段和旧顶层的 `tools`、`bash`、`version`、`permissions`。持久规则按有效的 profile、`[[rules]]` 和 `[[sandbox]]` 加载。

| 底栏标签（底层标识） | 权限与沙盒 |
|---|---|
| `plan`（`plan`，琥珀色） | 绑定只读沙盒与 Plan 工作流（仅交互 TUI 可用）：允许读取工作区，仅允许通过 Plan 工作流写入 `~/.pp/plans/`，其余写入阻断，不可从非交互 `-p` 或行模式启动或切换进入。 |
| `manual`（`manual`，蓝色） | 工作区沙盒（默认 `network = false`）。读写与读取工作区常规文件免弹窗（工作区外读取仍走审批），一切写入、编辑与执行（纯只读静态 Bash 命令及显式 `allow` 规则除外）均须审批。 |
| `accept edits`（`acceptEdits`，绿色） | 工作区沙盒（可读写项目、`/tmp`、`/private/tmp`，默认 `network = false`）。自动放行工作区常规读写与沙盒内执行；修改 `.git`（含 worktree `gitdir`）、`.agents`、`.pp` 受保护目录，编辑工作区外文件、工作区外读取或联网均需人工审批。 |
| `auto`（`auto`，琥珀色） | 与 `acceptEdits` 相同的工作区沙盒（默认 `network = false`）；当操作超出工作区或触发审批边界（如 `.git`/`.agents`、工作区外读写、出站网络或高影响命令）时，交由 `REVIEW` 角色独立无工具审阅模型返回 `pass`/`deny`：仅 `pass` 自动放行，返回 `deny` 或调用失败回落到人工审批弹窗（非交互模式直接拒绝）；Critical 危险命令、超长截断命令与 Hook `ask` 跳过自动审阅直接人工确认。 |
| `full access`（`fullAccess`，红色） | 仅当启动时显式传入 `pp --yolo` 或 `pp --permission-mode fullAccess` 时解锁。关闭 `pp` 沙盒、路径读保护、受保护目录与常规工具拦截，可读写一切路径并联网，仅依赖操作系统自身用户权限（强制 Hook `ask` 除外）；未携带启动标志时进程内不可切换到此模式。 |

- 权限档位紧跟在底栏的 effort 后，前面有盾牌图标。ASCII 图标模式用 `!` 表示权限；当权限为 `plan` 且处于 Plan 工作模式时省略尾部重复的 `Plan` 标签。按 `Shift + Tab` 或提交 `/permissions <模式>` 切换成功后，底栏显示新档位，对话区不追加 `Permissions` 卡片。
- `Shift + Tab` 按 `manual -> acceptEdits -> auto (-> fullAccess，仅启动解锁时) -> plan -> manual` 循环，保留输入草稿与光标。任务运行中、有待处理输入或面板阻止切换时，从执行模式循环会跳过 `plan`，已在 Plan 则保持当前模式，待空闲后可再次按键退出。进入 Plan、退出 Plan 或批准计划后的执行准备期间，快捷键暂停切换。也可提交 `/permissions` 查看详情、`/permissions <模式>` 切换、`/permissions rules` 查看、`/permissions allow|prompt|deny [--prefix] <命令...>` 添加规则或 `/permissions revoke <index|tool|fs:<path>|network|rule:<pattern>|bash:<pattern>>` 撤销规则；切换后的下一次工具调用立即生效。切换只在本次进程内生效，跨会话与 Plan 切换保留，重启进程恢复为 `manual`。
- `manual`、`acceptEdits` 与 `auto` 的 Bash 调用可用 `sandbox_permissions.writable` 申请增加可写目录（须为已存在绝对路径）、用 `sandbox_permissions.read` 申请额外读取 `$HOME` 中受默认范围保护的文件/目录，或通过 `sandbox_permissions.network: true` 申请开放出站网络。写入受保护目录或工作区外路径、读取 `$HOME` 受保护路径或高影响命令均先审批再执行；批准仅针对本次请求的精确范围临时解锁（如仅放行被批准的目标文件），不破坏其他受保护路径与凭据隔离。脚本解释器（`python*`、`node*`、`ruby`、`perl`、`php`、`lua*`、`osascript`、`pwsh`、`awk*`、`xargs`、`bun`/`deno`/`uv` 脚本与内联执行形式、`find -exec/-delete`）与路径可执行文件（如 `./script.sh`、`/tmp/run`、`~/bin/tool`）禁止自动记住持久 Bash 规则；超过 2048 字符的 Bash 命令会在弹窗中截断提示且禁止记住规则，超过 4096 字符时跳过 `auto` 自动审阅强制人工确认。
- 默认 `tools.sandbox.readScope: workspace` 下，除工作区、系统临时目录、只读工具链缓存及 `allowRead` 外，`$HOME` 内其余文件与目录对读操作默认拦截并走审批：`read`、`rg`、`glob`、`lsp`（执行与 Plan 模式）与 Bash 读命令／输入重定向（如 `ls`/`cat`/`head`/`tail`/`stat`/`wc`/`du`/`rg`/`grep`/`jq`/`diff` 及 `< path`、`~/` 静态展开）在命中 `~/.pp/agent/sessions/` 且尚未获批时请求人工确认，提供单次允许、本会话允许、全局始终允许和拒绝。记住的会话路径授权只复用于同一规范化读取路径。命中 `$HOME` 其他普通路径时也可记住授权，全局读取授权写入活动 profile 的 `filesystem` 表。父目录的普通读取授权无法穿透凭据拒读层或放开受保护的会话路径，审批返回后会复检路径。`Review` 模式保持无交互，直接由沙盒拒绝越界读取；`eval` 内直接 `open()` / 子进程文件读由 OS 沙盒拦阻，按需经 `tool.read` 等桥接走宿主权限审批；如需放开普通 `$HOME` 默认可读，可在 `settings.yml` 显式配置 `tools.sandbox.readScope: unrestricted`（仍强制拦截凭据与会话目录）。
- TUI 的 `Permission required` 卡片依次展示工具、请求原因和授权选项，空间充足时在选项下方显示授权范围说明。按 ↑／↓ 选择，按 Enter 确认，按 Esc 取消。原因超出可见区域时，可用 PgUp／PgDn 或在原因区域内滚动查看。
- Bash 的确认卡片会一并列出命令和它需要的沙盒权限。例如，`git add` 的确认同时涵盖命令执行和本次对 `.git` 的写入。需要单次确认的 Hook、Critical 命令或 `prompt` 规则也使用这张卡片。已有命令规则但当前仓库的 `.git` 写入尚未获批时，只需确认当前仓库的写入范围。
- 提示提供仅此一次、本会话允许、全局始终允许（`Always allow globally`）或拒绝。全局持久授权以 Codex 风格（省略 `permissions.` 前缀）的 TOML 写入 `~/.pp/agent/permission.toml`，支持 `default_profile = "default"`、`[default.filesystem]`、`[default.filesystem.":workspace"]`、`[default.network]`、`[default.tools]`、`[[rules]]`（默认 `match = "exact"` 精确匹配完整命令与文件参数，例如 `git add aaa.txt` 保存 `pattern = ["git", "add", "aaa.txt"]`，`--prefix` 可指定 `"prefix"`）以及 `[[sandbox]]`（含 `writable`、`allow_protected`、`network`），对所有项目生效。多 `pp` 进程并发写入时通过 `permission.lock` 排他锁重读合并与原子替换避免覆盖，读取侧按文件指纹（含 `ctime`）按需重载使跨进程新增或原地覆写规则在下一次工具调用生效。文件损坏或保存失败时，持久授权无法放行。行模式和 `-p` 可以复用已保存的授权，需要新确认时返回工具错误。
- `plan`、`manual`、`acceptEdits` 与 `auto` 均走工作区沙盒，平台探测失败时阻止依赖沙盒的操作。启动参数 `--sandbox` 或命令 `/sandbox` 可临时覆盖本次会话的沙盒模式；可通过 `tools.permission` 为单个工具配置 `allow`／`prompt`／`deny` 覆盖策略（在非 `fullAccess` 模式下生效）。

内置 `write` 和 `edit` 支持工作区、`/tmp`（及 `/private/tmp`），在受批或 `Full Access` 下也支持绝对工作区外普通文件（逐级目录句柄 `O_NOFOLLOW` 防符号链接），单次提交采用原子替换并始终拒绝符号链接。MCP stdio 与 LSP 服务进程在本地沙盒外运行，其中 `lsp` 在执行、Plan 与 Review 下都会前置核验所涉及目标路径的沙盒读取边界与审批门禁。会话与统计可能包含源码和对话。

- **沙盒配置与覆盖**：`settings.yml` 的 `tools.sandbox` 支持 `mode`（`auto`｜`workspace-write`｜`read-only`｜`off`，默认 `auto`）、`readScope`（`workspace`｜`unrestricted`，默认 `workspace`）、`network`（默认 `false`）、`writable`、`protect`、`denyRead` 与 `allowRead`。命令行可通过 `pp --sandbox <mode>` 指定本次运行模式；交互模式可通过 `/sandbox` 查看详情或通过 `/sandbox <mode>` 临时覆盖，`/setting general` 也支持修改并持久化默认 `tools.sandbox.mode`。平台探针在 macOS 通过 `/usr/bin/sandbox-exec`、在 Linux 通过 `bwrap`（≥ 0.5）探测系统能力：若处于嵌套沙盒、缺少 `bwrap` 或非特权用户命名空间受限，`auto` 会自动降级关闭并给出提示，而显式设置 `workspace-write`/`read-only` 会在不可用时 fail-closed 拒绝工具执行。`mode: off` 不执行平台探针（不启动子进程），之后切到启用模式时补测；`STDIO` MCP 与 LSP 服务进程同样不探测。
- **macOS Seatbelt 边界**：`workspace-write` 放行启动目录、系统临时目录（含当次 `.pp-tmp-*` scratch）与 `~/.pp/cache`、常见包管理/构建缓存（`~/.cargo/registry`、`~/.cargo/git`、`~/.cargo/.package-cache`、`~/.cache`、`~/Library/Caches`、`~/.npm`、`~/.bun/install/cache`、`~/go/pkg/mod`）以及 `writable`；`read-only` 仅允许临时 scratch 与 `~/.pp/cache` 写入。两种开启模式均默认保护工作区内敏感目录与文件（`.git` 及 worktree 关联的真实 gitdir、`.agents`、`.pp`、`.mcp.json`、`.claude/.mcp.json` 及 `protect`）防写入，按 `readScope`（默认 `workspace`）对 `$HOME` 使用 `(deny file-read-data)` 限制列举/读文件内容（例外放行工具链/缓存只读目录与 `allowRead`/本次批准的 `home_allow_read`），并始终拒绝读取凭据与敏感目录（`~/.ssh`、`~/.aws`、`~/.gnupg`、`~/.azure`、`~/.kube`、`~/.config/gcloud`、`~/.config/gh`、`~/.cargo/credentials*`、`~/.config/git/credentials`、`~/.pgpass`、`~/.my.cnf`、`~/.s3cfg`、`~/.vault-token`、`~/.terraform.d/credentials.tfrc.json`、`~/.gem/credentials`、`~/.docker/config.json`、`~/.netrc`、`~/.npmrc`、`~/.pypirc`、`~/.git-credentials`、`~/Library/Keychains`、`~/Library/Cookies`、`~/.claude/.credentials.json`、`~/.codex/auth.json`、`~/.pp/agent` 及 `denyRead`），同时例外放行 `~/.pp/agent/{python-env,skills,commands,hooks,cache}` 与显式 `allowRead`。设置 `network: false`（默认）后会阻止除 `localhost:*` 与常规 Unix domain socket 外的出站 IP 访问，并继续拒绝 `~/.docker/run/docker.sock` 与 `/var/run/docker.sock`。命中沙盒拒绝时工具结果返回 `ok: false` 并附带 `sandbox` 诊断元数据。
- **Linux Bubblewrap 边界**：依赖系统已安装的 `bwrap`（要求支持 `--perms` 的 0.5 及以上版本）及非特权用户命名空间（无内置二进制）。通过 `--ro-bind / /` 与 `--dev /dev` 挂载只读根并降权（`--cap-drop ALL`、`--die-with-parent`），按配置叠加 `--bind-try` 可写根（含 `/tmp`、`/var/tmp`、`$TMPDIR`、`$XDG_CACHE_HOME`、`~/.pp/cache` 及通用工具链缓存；`read-only` 下仅放行 `/tmp`、`/var/tmp`、`~/.pp/cache`、当次 scratch 与非工作区可写根）。与 macOS 的差异包括：(1) `protect` 与 `denyRead` 仅能覆盖磁盘上**已存在**的路径（若工作区尚无 `.pp`／`.agents`，沙盒内仍可新建，创建后下一次调用生效）；(2) 默认 `readScope: workspace` 下先以 `--perms 0111 --tmpfs $HOME` 收紧 `$HOME` 目录枚举，再对只读工具链、`allowRead`、批准的 `home_allow_read` 挂载 `--ro-bind-try` 并对工作区等挂载可写绑定；拒读目录使用只读空 `tmpfs`（无 `allowRead` 子项为 `0000` 权限，访问报 `Permission denied`；含 `allowRead` 子项为 `0111`，只可穿越不可列目录，未放行条目不可见），拒读文件及 `docker.sock`（`/run/docker.sock`、`/var/run/docker.sock`、`$XDG_RUNTIME_DIR/docker.sock`、`~/.docker/run/docker.sock`）覆盖为 `/dev/null`（不可读或为空内容）；(3) `network: false`（默认）使用 `--unshare-net` 隔离网络命名空间，既阻止外网也无法访问宿主 `127.0.0.1` 服务；(4) 不启用 `--unshare-pid`，以保持进程组信号与 `eval` 的 `SIGINT` 优雅中断一致，沙盒内仍可见宿主进程列表并可向同 uid 进程发信号，且不可用 `sudo`/setuid。
- **已知平台与实现边界**：(1) 受 macOS `(allow default)` + LaunchServices XPC（`com.apple.lsd`）机制限制，`open` 等通过系统服务拉起外部 App 的调用无法仅靠 Seatbelt 文件/exec 规则完全阻断；(2) `bash` 中外部命令与 `exec` 由内核级 `sandbox-exec`／`bwrap` 强制执行，而嵌入式 `brush` 进程内的重定向、`source` 与内置文件操作由宿主在 `open_file` 前做规范路径守卫，极高并发符号链接切换存在理论 TOCTOU 窗口；(3) 上述保护面向防止模型误操作与常见凭据外泄，不构成对抗恶意本地提权的完全隔离边界。

在非 `fullAccess` 模式下，显式 `tools.permission` 中的 `allow`／`deny`／`prompt` 规则及 bash 危险命令检查均生效，需要确认但没有交互界面时返回工具错误；`fullAccess`（`--yolo`）模式跳过沙盒与常规工具权限、路径拦截及内置危险命令确认（强制 Hook `ask` 除外）。

- 启动时固定规范化工作目录。`read` 允许目录外读取及符号链接；`write/edit` 接受启动目录内的相对或绝对路径，以及临时目录（`/tmp` 与其真实路径 `/private/tmp` 是同一目录的两种拼写）下的绝对路径，其他路径越界即拒绝，写入路径上的符号链接（包括指向项目内的链接）同样拒绝。临时目录内的文件用真实绝对路径作为变更、撤销与快照的键，`/tmp/a` 与 `/private/tmp/a` 因此是同一条记录；Plan 与 LSP 的结构校验仍只按启动目录相对路径判定。父目录通过目录句柄逐级打开，保存不重新按完整路径追踪链接。允许不越出受管根的 `..`；项目规则按[分层 AGENTS.md](#项目级-agentsmd)发现与检查，skill 仅扫描全局配置指定的目录。
- `read({path})`：仅接受 `path`，范围直接写入路径，例如 `src/main.rs:20-60`。`:20` 从第 20 行开始，`:20-60` 包含两端，`:20+40` 读取 40 行，`:-30` 读取末尾 30 行，`:5-10,20-30` 读取多个区间（排序并合并重叠或相邻区间，最多 128 个）；也支持 `L20-L60`、`20..60` 和开放结尾 `20-`。所有范围精确读取，不自动增加上下文。真实存在的完整本地文件名优先于冒号后缀解析，`skill://` 始终按虚拟资源处理。
- `:raw` 返回无锚点／前缀的文本，可组合为 `file:20-60:raw` 或 `file:raw:20-60`；其中 `file:20:raw` 只读第 20 行，`file:20-:raw` 从第 20 行续读。默认 replace 返回保留原始换行的 lossy UTF-8；hashline 为可编辑的非 raw 本地 UTF-8 文件返回 `[path#TAG]` 文件头，正文使用真实 `N:text` 行号；分页不重新编号。网页、raw、图片、目录和 `skill://` 不签发可编辑标签，须重新读取工作区内的实际本地路径。
- 普通本地和 HTTP 文本每页同时受 `read_max_bytes` 和 `read_max_lines` 限制；技能 URI 文本默认全文，显式范围仍生效。字节额度不含 hashline 前缀及 JSON 编码，所有区间共用额度，只返回完整行；空文件或超出文件末尾没有正文行（hashline 可包含版本头）。普通文本超长单行无法放入空页时返回错误。结果包含 `source`、`content`、`ranges`、`lines_read`、`truncated` 和 `next_path`；截断时把 `next_path` 原样作为下次 `path`，它包含剩余区间和 raw 状态，技能资源始终保留 URI 来源。重复裸路径不会自动翻页。`next_offset` 仅为兼容显示保留，schema 仍以 `path` 内联范围为主；解析层宽容兼容历史习惯传入的正整数 `offset`/`limit` 与 `ranges`（含 `path_ranges` 别名、数字字符串与 `null`）并折算为 `path:<selector>`（与 `path` 已有行选择器或非法范围冲突时仍拒绝）；旧会话仍可恢复和展示。
- 图片支持 PNG、JPEG、WebP、GIF，按内容检测并校验解码；每张源数据最多 20 MiB、最多 3200 万像素，单边超过 8000 像素时等比缩小后再发给供应商（结果同时给出实际尺寸与 `Resized from` 原始尺寸），GIF 只取第一帧转 PNG（转换结果同样限 20 MiB）。本地路径和 HTTP 图片 URL 都会向模型发送真实内嵌图片，不接受 raw 或行范围。TUI／CLI 只显示格式、尺寸、字节数和来源，不绘制图片或输出 base64；不自动选择视觉模型，实际视觉支持取决于所选供应商模型。
- HTTP/HTTPS URL 读取静态网页：HTML 先提取正文并转为可读文本，提取失败回退整页转换并附说明；纯文本、Markdown、JSON 直接读取，`:raw` 返回原始响应正文。不执行 JavaScript，不支持 PDF／办公文档转换。网页范围作用于转换后的文本，URL 选择器放在查询参数／片段之前，例如 `https://example.com/page:20-60?lang=zh`，查询参数中的冒号不作为范围。独立 HTTP 客户端不携带模型认证头；仅 GET，最多 5 次重定向、总超时 30 秒、解压后最多 20 MiB，连接与读取可取消，不自动重试。文本按 UTF-8（无效字节替换）处理。
- 网页正文只缓存在当前会话内，最多 4 项且正文总计不超过 8 MiB，raw 与正文分开缓存；过大的单页不缓存。裸 URL 总是重新抓取，范围读取优先复用缓存；新建、恢复或导航会话清空缓存，缓存不持久化。图片保存在原生会话历史中，恢复无需重读源路径／URL。Responses 使用原生图片工具结果；Chat 在完整结果批次后附带关联工具调用的图片消息，压缩与树导航将其视为工具批次的一部分。上下文容量估算不把 base64 当文本计算，暂按每张图片 4096 token 的启发式计入；实际 usage 和费用仅使用供应商数据。

- 默认 `edit` 修改已有 UTF-8 文件，支持单次扁平 `edit({path, oldText, newText, replaceAll?})` 或批量 `edit({path, edits:[{oldText,newText,replaceAll?}]})`（两者不可混用；兼容 `edit` 单对象、`edits` 合法 JSON 字符串以及 `file_path`/`old_text`/`new_text`/`old_string`/`new_string`/`replace_all` 别名），每项都匹配同一份原始快照，不匹配前一项替换后的内容。非空 `oldText` 在 `replaceAll` 为 `false`（默认）时经宽松归一化后也必须唯一；设置 `replaceAll: true` 可替换全部非重叠命中。拒绝重复（非 `replaceAll`）或重叠目标，允许相邻目标。用最小唯一上下文定位，在 `newText` 重复相邻内容以插入，`newText:""` 表示删除。空数组、无匹配或整批无变化均拒绝写入；允许无变化项与实际修改混合。整批校验会汇总多条失败诊断并附带近似行号与实际差异行，同时清除该路径的 `read` 去重缓存，保证失败后重新读取拿到最新原文。
- replace 依次尝试：1) LF 归一化后的精确匹配；2) NFKC → 逐行 ECMAScript `trimEnd` → 智能引号／破折号／Unicode 空格归一化（通过 Unicode 字素映射回原文字节范围，保留范围外智能引号、全角字符与行尾空白，不能安全映射的边界拒绝修改）；3) 仅在以上均未命中时，按整行统一缩进偏移（或非琐碎单行前导缩进偏移）唯一匹配，并将 `newText` 自动重对齐到源文件基准缩进。不忽略大小写或行内多余空格。保留 UTF-8 BOM；内部统一 CRLF／裸 CR，输出使用源文件首个 LF 的风格（前有 CR 则用 CRLF，否则 LF；无换行时用 LF），不强制添加末尾换行。
- 设置 `edit: hashline` 后，edit 仅接受 `{"input":"[path#TAG]\nPUT 1.=1:\n+new text"}`。每次只能编辑一个已有文件，文件头须复制自最新非 raw 本地 read；也接受完整的 `*** Begin Patch`／`*** End Patch` 外层包裹。支持 `PUT N.=M:` 替换包含首尾的行范围、`PUT <N:`／`PUT >N:` 在行前／后插入，以及 `CUT N.=M` 删除。PUT 每条正文必须以 `+` 开头，`+` 表示空行，`++text` 表示字面 `+text`；正文不包含显示行号。暂不支持块定位、寄存器、文件移动／删除或多文件段。旧 `{path, edits}` 参数被拒绝，旧会话仍可恢复和展示，不重写日志。
- TAG 沿用 oh-my-pi 的文件哈希：去除首个 UTF-8 BOM、CRLF／裸 CR 统一为 LF，忽略每行末尾空格、Tab 和 CR，以 seed=0 的 xxHash32 取低 16 位，显示为四位大写十六进制。每页标签来自同一次安全读取的完整文件字节，而非当前页；只有实际返回给模型的完整行登记为已读。所有操作引用该原始快照，拒绝重叠替换、重复插入位置和触及替换边界的插入，再升序拼接新内容。保留 BOM 与未触及原始字节；新行分隔符采用源文件首个换行风格，保留被替换末行的 EOF 换行状态。
- TAG 不能单独证明内容相同：hashline 必须命中当前进程的该路径快照，精确核对当前原始字节，并验证所有目标行／插入锚点已读。版本变化、缓存缺失或已知短 TAG 冲突均拒绝，不做自动重定位；包括仅行尾空白变化。缓存最多 256 个路径、每路径最多保留 4 份用于碰撞检测的内容，总正文上限 64 MiB，按最近使用淘汰；单文件最多 4 MiB，超限仍正常分页读取，但不签发可编辑标签并返回 warning。edit／write 成功后使该路径快照失效，下次 hashline 编辑必须重新 read；普通任务、模型切换与压缩保留缓存，新会话、成功恢复、树导航与 Plan Fresh 清空。独立 Review 不共享快照；缓存不持久化或从历史重建。
- 两种 edit 模式均先对同一份原始快照校验全部修改，再调用共用原子保存流程。空文件、缺失文件、目录、符号链接和非 UTF-8 文件不能编辑；edit 不创建文件或目录。成功返回 `edits_applied` 和最终 UTF-8 `bytes_written`。保留严格且分模式的参数校验；模型结果不附加 diff，实际 diff 仅在提交后发送给展示层。两种模式整批无变化均拒绝提交，允许无变化项与有效修改混合。
- `write(path, content)`：创建缺失父目录，并创建或完整覆盖 UTF-8 文件，允许空内容。write/edit 均在目标所在目录排他创建临时文件，完整写入、保留原文件权限（含可执行位）、同步临时文件后，以一次原子重命名提交。创建、部分写入、同步或重命名失败均保留原文件；新建失败不会留下残缺目标，已创建的空父目录允许保留。edit 在临时文件同步完成后、重命名前精确比较读取时的原始字节；目标变化、消失、不可读或变为特殊文件时拒绝覆盖并清理临时文件。这不是跨进程 CAS，比较到重命名之间仍有竞态窗口。重命名是提交点，之后父目录同步失败返回 `ok:true` 并附 `warning`，不能当作尚未修改。失败路径清理临时文件；edit/write 不提供持久备份、跨文件事务、跨进程并发隔离或断电恢复保证。
- `rg({"pattern":"needle","path":"src/**/*.rs"})` 在进程内搜索本地文件，默认区分大小写、包含隐藏文件并遵守 ignore。`path` 支持分号分隔、glob、`!` 排除及单文件行范围；不支持网页、压缩包和技能 URI。`case` 控制区分大小写，`-i: true` 等价于 `case: false`，两者含义冲突时报错。布尔参数 `-n` 用于兼容 ripgrep 调用习惯，可以省略，正文始终带行号。`context`／`-C` 设置前后文行数（两者不同值时报错），`-B`／`-A` 分别覆盖前文／后文，均接受非负整数，包括 0；未指定的侧使用 `rg: {contextBefore: 1, contextAfter: 3}` 配置。
- `rg` 的 `output_mode` 接受 `content`（默认正文）、`files_with_matches`（仅命中文件路径）、`count`（逐文件计数及总计）。上下文参数仅影响正文模式；仅正文模式生成 Hashline 快照、TAG 和完整已返回行的编辑资格，另两种模式不创建、更新或清除已有编辑快照。三种模式均由 `skip` 按命中文件分页，每页最多 20 个文件；单个明确文件保留不分页行为。正文模式多文件每文件最多 20 条匹配，单文件最多 200 条；正文与长行另有上限。计数模式不受正文匹配条数上限限制：单行模式按命中行计数，同一行多次命中仍算一行，多行模式按不重叠匹配计数。总计覆盖所有已搜索文件，不随分页改变；`details.matchCount` 为已输出文件的计数之和，`details.totalMatchCount` 为总计，`details.countComplete` 表示统计是否完整。原有大文件扫描上限、读取错误及缺失路径会使统计标为部分结果，显示 `Total (partial)`；超时和取消仍返回错误。仅路径模式不提供匹配次数，TUI 只显示文件数。
- `rg` 新增与 rg 一致的语义参数：`-F: true` 按字面量匹配，跳过元字符宽松编译与 PCRE2 回退，此时 `\n` 是反斜杠加 n，只有真实换行才启用多行匹配；`-w: true` 要求整词匹配，可与 `-F` 组合。`-t` 接受文件类型字符串或数组（`!name` 排除，`all` 合法），未知名返回 `invalid rg type: <name>`；`-g` 接受 override glob 字符串或数组（`!` 前缀排除，优先于 `.gitignore` 等 ignore 文件，不含 `/` 的模式匹配任意层级文件名），`glob` 是无短横线别名，与 `-g` 同时给出时合并；非法 glob 返回 `invalid -g glob: <glob>`。`-t` 与 `-g` 只过滤目录遍历，`path` 中显式给出的文件始终被搜索，路径里的 `!` 排除语义不变并与 `-g` 叠加。`max_count` 按文件限制匹配数（对齐 rg `-m`），`0` 不执行搜索并返回 `No matches found` 与 `details.fileCount: 0`；它不改变 `details.truncated`／`perFileLimitReached` 的既有含义。
- TUI 中显示为 Grep，工具标识为 `rg`。`settings.yml` 顶层键为 `rg:`，旧 `grep:` 会在严格解析下失败；`tools.permission` 的键同样使用 `rg`。
- `rg` 的可选 `max_output_tokens` 接受正整数，省略或 `null` 保持默认行为；例如 `rg({"pattern":"Barrier","max_output_tokens":2000})`。预算覆盖 `content` 正文及提示，以 JSON 编码字节数每三字节估算一个 token，不包含结构化元数据，也不保证供应商精确计数；三种输出模式均遵守原有 50 KiB 硬上限。预算不足时仅返回完整渲染行，标记 `details.tokenLimitReached: true` 与 `details.truncated: true`，极小预算可返回空正文。统计扫描不受此展示预算影响，计数总量保存在元数据中；Hashline 只授权实际返回的完整源代码行。
- `rg` 支持 `head_limit`（非负整数，`0` 表示不限制）：`content` 模式限制输出行数，其余模式限制输出条目数并给出精确续页 `skip`，截断时标记 `details.headLimitReached: true` 与 `details.truncated: true`。参数在校验前先归一化：丢弃 `null`、还原字符串化布尔／数字、映射常见别名（`A`/`B`/`C`/`i`/`n`/`F`/`w`/`t`/`g`/`type`/`ignore_case`/`case_insensitive`/`fixed_strings`/`mode`/`offset`/`max_tokens` 与 `head`/`limit`/`max_lines`/`max_results` → `head_limit`，`-c`/`-l` → `count`/`files_with_matches`），冲突仍拒绝；未知键忽略并在正文提示与 `details.ignoredArguments` 中报告。当所有指定路径均不存在时，错误信息会附带工作区内同名／同 stem 候选路径（遵守 ignore 与沙盒规则）。
- `glob({"pattern":"**/*.rs","path":"src"})` 查找路径；`pattern` 必填，`path` 为可选搜索目录（默认当前工作目录），不能传 glob 或多个范围；另支持 `hidden`、`gitignore`、`limit`；默认包含隐藏路径、遵守忽略规则，最多返回 200 项和 50 KiB。扫描在文件操作之间检查取消及五秒期限，超时返回不完整结果；启用沙盒后会跳过被沙盒拒读的凭据与受限 `$HOME` 路径，并在访问工作区外受限目录或会话路径前走权限审批。
- 默认前台 `bash({"command":"..."})`：以启动目录执行 `bash -c`，关闭 stdin，建立独立进程组。stdout/stderr 按收集器接收顺序合并，不保证跨流真实写入顺序；无需等待换行即可显示有界头尾快照。返回合并的 `output`、退出码、输出计数、截断标记、`timed_out` 与 `cancelled`，信号退出的退出码为 null。超限日志通过下述 artifact 机制继续读取，旧会话的 stdout/stderr 分流结果仍可回放。
- 嵌入式 Bash 会拒绝直接重定向到命名管道（FIFO），包括指向 FIFO 的符号链接。需要使用 FIFO 时，将重定向放在外部 `bash -c` 的命令字符串中，由受管子进程执行。
- 持久 Python 执行环境 `eval({"language":"py","code":"..."})`：单会话独占常驻 Python 3.9+ 子进程（跨多轮对话保留变量、导入与函数，支持 `reset: true` 或 `/new` 重建，不支持 Plan／Review 模式或只读子 Agent；未配置且未探测到 Python 时自动从工具列表隐藏）。启用沙盒时 Python 内核进程本身同样经当前 `pp-sandbox` 策略（macOS Seatbelt / Linux Bubblewrap）启动（模式或网络配置变更时自动重启内核，受限写入或读凭据报错附带 `sandbox` 诊断元数据）。支持顶层 `await`、末尾非 `None` 表达式回显、`%load`／`%pip`／`%cd`／`%pwd`／`%ls`／`%env`／`%time`／`%who`／`!cmd`／`%%bash` 以及 `matplotlib`／`PIL` 图片自动解码附着。单元内可通过 `tool.<name>(...)`（同时支持同步调用与 `await`）及便捷函数 `read`/`write`/`rg`/`glob`/`sh`/`env` 经受保护私有 NDJSON 控制描述符零网络监听回调宿主允许的内置或 MCP 工具，嵌套调用复用同一 `ToolPolicy`、审批门、`AGENTS.md` 修改范围门禁与 `PreToolUse`／`PostToolUse` Hooks；嵌套回调期间暂停 Python 计算超时计时。超时默认 `eval.timeout_seconds`（30 秒，范围 `1..=eval.max_timeout_seconds` 默认 600 秒）；超时或 Esc 取消先发 `SIGINT` 触发 `KeyboardInterrupt` 以尽量保留内核状态，逾宽限期未响应则强杀进程组并在下次调用报告 `Kernel restarted`。
- 工具参数严格校验：缺失／额外字段、非法 JSON、空白路径／命令、未知工具及文件／进程错误均返回 `ok:false`，供模型修正。bash 非零退出同样失败并保留输出。
- 前台 bash 接受可选的 `timeout_seconds` 正整数参数，范围为 1 至 `bash_max_timeout_seconds`（默认 600 秒），0 不能关闭超时；例如 `{"command":"cargo build --locked","timeout_seconds":180}`。通常省略此参数，使用 `bash_timeout_seconds` 配置（默认 60 秒）；简单查询／小脚本建议 10–30 秒，构建／测试／安装按实际范围使用 120–300 秒，仅已知耗时较长的完整验证才使用更长时限。超过上限的调用在启动命令前被拒绝并返回允许范围；如确有需要，在 `settings.yml` 中显式提高 `bash_max_timeout_seconds`。后台模式忽略合法的超时参数，继续仅按常驻服务生命周期管理。`{"command":"..."}` 和显式 `"mode":"foreground"` 保持相同契约，超时与模型请求超时独立。独立监督线程在超时时向进程组发送 TERM，等待 1 秒后发送 KILL 并回收直接子进程；可停止的非阻塞管道读取避免后代持有管道导致无限等待。前台结果包含实际采用的 `timeout_seconds` 与包含启动、回收的 `duration_ms`；超时返回 `ok:false, timed_out:true` 与诊断提示，保留已捕获输出，不回滚 shell 修改。应先检查交互输入、网络阻塞和验证范围，再决定是否延长，不要自动重跑有副作用的命令。正常结束也清理同一进程组的残留后代；主动脱离进程组的进程不受保证。TUI Esc 取消通过 TERM→1 秒宽限→KILL／wait 停止受控进程组；前台结果为 `ok:false, cancelled:true, timed_out:false`，正常／超时前台结果的 `cancelled` 为 false。
- 跨工具调用验证服务时使用 `bash({"command":"exec server ...","mode":"background"})`，保存返回的 `task_id`（如 `bg-1`）。后台没有固定执行超时，但只属于当前用户任务：最终回答、拒绝、请求预算耗尽、错误、Esc 取消或 TUI 受控退出前自动停止并清理。运行中补充沿用当前任务的后台服务；独立 FollowUp 结束时单独收尾。不会跨独立任务、会话恢复或应用重启保留；历史 ID 不会复活进程。服务应保持在受管进程组内，优先 `exec server`，不要 daemonize／setsid。shell `&` 不是受管理后台模式。
- `bash_task({"task_id":"bg-1","action":"status"})` 立即返回当前累计日志／状态，不等待就绪；`"action":"stop"` 发出本任务的停止请求并等待 TERM／KILL／wait、worker 和 scratch 收尾，不取消整个用户任务。验证完成后显式 stop；已终结任务的 status／stop 保留原终态，stop 幂等。仅接受本管理器当前任务的 ID，不接受任意 PID；上一用户任务的 ID 已清除，新 ID 不复用。mode/action 仅接受上述小写枚举，拒绝 null、额外字段和空白 command／task_id。
- `wait({"task_ids":["bg-1"]})` 等待选中的后台命令全部结束，可同时指定 `run_ids` 等待自有子 Agent；所有目标进入终态后返回状态和尚未交付的后台 Bash 输出，子 Agent 结果在工具批次提交后注入父会话。省略两个 ID 列表时选择全部未交付自有目标，集合在调用开始时冻结。固定等待上限为 120 分钟，超时后终止并回收本批未完成任务及派生工作，再返回超时结果与可用输出；旧整数 `timeout_ms` 参数仅兼容解析，数值忽略，包括 `0`。Steering 和 FollowUp 排队，Esc 取消整个当前任务。长期服务应通过实际请求验证就绪后使用 stop，不用 wait 判断服务是否就绪。TUI 在同一个等待框持续更新状态、耗时与已结束数量，Ctrl + O 展开全部目标；整批结束后冻结最终状态并更新原 Bash 卡片，下一次 wait 新建框。详见[统一等待与结果协议](subagents.md)。
- 后台 start／status／stop 共用快照：`ok`、`task_id`、`status`、真实 `exit_code`（或 null）、`stdout`／`stderr` 和两流 `*_truncated`。状态为 `running|exited|stopped|cancelled|failed`；前三者 `ok:true`，后两者 `ok:false`。自然 exit 0 为 exited，非零／信号退出为 failed；显式停止为 stopped，用户取消为 cancelled。仅实际出错时附 error／warning，无前台 timed_out 字段。真实进程清理失败会停止 agent，普通命令非零退出不会被误当作清理失败。
- `running` 仅表示进程受管理，不表示服务 ready；通过 status 取得累计头尾快照，再以后续实际 HTTP／功能请求验证，不自动探测端口、不重启。前后台共用输出预算与 artifact 收集器；每条后台命令超限后只有一个稳定 URI，运行中可按快照读取，结束、stop、取消及任务自动回收时封存。CLI 将日志与 `task bg-N: status` 写到 stderr，stdout 仍只包含模型回答。TUI 卡片显示 `Task bg-N: status`，卡片完成仅表示本次工具调用完成，不表示服务退出。
- bash 默认将 `TMPDIR`、`TMP`、`TEMP` 设置为项目内每个命令独立的 `.pp-tmp-*` 目录（已加入忽略规则）；前台调用结束后清理，后台随任务存活直到进程收尾后清理；`XDG_CACHE_HOME` 设置为用户级 `~/.pp/cache` 并保留缓存。这是默认位置而非权限隔离；不遵守这些变量的程序仍可能使用其他位置。清理失败通过结果中的 `warning` 报告。
- Esc 取消会关闭本地模型连接及 SDK 后台网络任务；下一任务惰性创建新的 runtime／HTTP 连接池。流式半成品只保留展示，不进入原生历史或执行未完成工具调用。已开始的同步 read/edit/write 操作允许完成并保留真实结果；同批剩余调用不执行，但仍按 call_id 追加取消结果。只有终止／回收成功且原生批次与终态同步保存成功才显示取消；真实清理失败或持久化错误优先报告错误。只能保证本地连接及同进程组受控工作停止，不能撤销供应商远端计算、计费、外部副作用或主动脱离进程组的进程。
- 工具按序执行，write → read 等批内依赖按顺序可见。先保存完整模型输出，再按对应 call ID 逐项追加结果；普通工具失败不会跳过其余调用。取消和真实进程清理失败按前述规则处理。
- `read_max_bytes`、`read_max_lines`、`bash_timeout_seconds`、`bash_max_timeout_seconds` 配置均要求正整数，且默认 Bash 超时不能超过上限。已有显式默认超时仍生效；若大于 600 秒，需同时配置足够大的 `bash_max_timeout_seconds`。启动时读取并固定；`/model`、`/new` 不重新读取这些配置。恢复会话沿用保存的执行限制；旧快照缺少上限时，按 600 秒与原默认时限的较大值补齐，已有显式上限不放宽。调整 YAML 上限后应从新启动的会话使用。单次前台 bash 调用可用合法的 `timeout_seconds` 覆盖默认值。技能 URI 文本使用独立的全文读取例外，不改变普通文件和 HTTP 的限额。
- 普通请求使用当前原生上下文，其中可能含压缩摘要；会话日志按上述压缩规则保留近期的消息和事件。已接受输入在自动压缩可能失败前保存。网络／协议错误不回滚文件修改，模型调用失败按次数与等待预算重试，耗尽后可使用角色 fallback；此前完整历史和工具结果仍可恢复。
- `/model` 仅从启动时完整校验的 catalog 选择，不重载或写配置。选择当前引用无操作；解析、客户端初始化或历史转换失败保留当前模型和历史。切换不探测 HTTP、不执行工具或回退协议，兼容性由下一次实际请求验证。
- 切模型保留用户／助手文字、系统指令、工具 call ID／参数及结果。Completion 之间保留原生消息；同一配置供应商的 Responses 之间保留含加密思考的原生输出。跨协议或跨 Responses 供应商时转换可读历史，去掉 item ID、重放元数据和不透明加密思考；可读思考转为助手文本，交错消息／调用转换为 Completion 批次。不支持的非文本或未知历史会拒绝切换，避免静默丢失记录；加密供应商状态不可移植。

取消回归通过真实 loopback HTTP、PTY 和进程组验证：两协议 headers 前／SSE 空闲取消在下一任务前关闭旧连接，write→bash→write 保留已完成结果并补齐未执行调用，MCP 仅在下一任务调用时重建并拒绝 schema 变化，重建中 Ctrl + C 仍回收替换进程；取消终态可恢复为 aborted，后续完成可变为 done，持久化失败不误报取消。独立 100×30 实际 TUI smoke 使用临时 Python loopback fixture：TERM-resistant bash 两个受控 PID 均停止，中文草稿和光标保留，下一任务收到 `cancelled:true, timed_out:false` 与原 stdout 并回复 `smoke recovered`，共两次 HTTP，最后 Ctrl + C 以 0 退出并恢复终端属性。未使用真实供应商，Linux 未在本次环境实机验证。


### 生命周期 hooks

Hook 来自用户级 `~/.pp/agent/hooks.yml`、项目级 `<启动目录>/.pp/hooks.yml` 和已启用插件。用户级与项目级文件格式相同，同一事件按用户、项目、插件顺序加载。`settings.yml` 中的旧 `hooks` 字段会被忽略。配置在启动时读取，插件热重载时同步更新。支持 `type: command` 的外部命令和六个事件 `SessionStart`、`UserPromptSubmit`、`PreToolUse`、`PostToolUse`、`PostToolUseFailure`、`Stop`。

`/hooks` 按事件分组，标题旁说明触发时机，每条 Hook 分列显示来源、命令及参数、匹配条件等信息。`[User]` 和 `[Project]` 条目显示 `#编号` 和启用状态，`[Plugin]` 条目显示插件名，由 `/plugins` 管理。在 TUI 可通过 `/hooks` 或 `/setting hooks` 打开列表，用方向键选中用户级或项目级 Hook，再按 Enter 或空格切换。行模式用 `/hooks list` 查看完整命令和编号，可在两种模式下用 `/hooks enable ID` 或 `/hooks disable ID` 修改状态。

修改保存到个人 `settings.yml` 的 `disabled_hooks`，同一进程后续触发立即使用新状态，重启后继续生效。项目级覆盖按工作目录和 Hook 定义区分，原始 `hooks.yml` 可继续照常维护。以 `--no-hooks` 启动时，本次运行的所有 Hook 都停用，管理页也暂停切换。

```yaml
# ~/.pp/agent/hooks.yml 或 <项目>/.pp/hooks.yml，直接以事件名开头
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

- 项目级配置只从启动目录下的 `.pp/hooks.yml` 读取。文件缺失、为空或只有注释都表示没有 hooks。未知事件和未知字段会被忽略。无效 YAML、无效的已知字段、无效正则与无法读取的文件都会阻止 Agent 构造，错误带来源路径但不回显文件内容。

- `command` 不得为空白；给出 `args` 时直接 exec（不经 shell，空格不被拆分），否则执行 `bash --noprofile --norc -c`。子进程工作目录是事件 `cwd`，继承环境但移除 `BASH_ENV`；宿主 cwd 与环境不变，不注入 `CLAUDE_*`。`timeout` 默认 30 秒，允许 1–3600；`onFailure` 只接受 `block`／`continue`。
- `matcher` 对三个工具事件匹配工具名，对 `SessionStart` 匹配会话来源（`startup`、`resume` 或 `clear`）。缺省、空串与 `*` 匹配全部。只含字母数字、`_`、`-`、空格、逗号、`|` 的写法是逗号／`|` 分割的精确名称列表，其余按 Rust `regex`（区分大小写、未锚定）编译。`UserPromptSubmit` 与 `Stop` 只支持匹配全部。原生配置中的无效正则阻止 Agent 构造，错误只报事件名与下标。
- 根 Agent 的 Execute 模式支持全部六个事件，可写子 Agent 支持三个工具事件。Plan、Review、只读子 Agent、人工 `run_shell`、任务标题与压缩请求都不启动 Hook 进程。
- stdin 是一个 JSON 对象，公共字段为 `session_id`、`transcript_path`（pp 自己的 `.zst` 会话日志，不是第三方 transcript；读取时需逐帧解码 Zstd 并展开共享值表，不能直接当文本逐行读取）、`cwd`、`permission_mode`（`fullAccess`／`auto`／`acceptEdits`／`manual`／`plan`）与 `hook_event_name`；`UserPromptSubmit` 带 `prompt`，工具事件带 `tool_name`、`tool_input`、`tool_use_id`（子 Agent 另带 `agent_id`、`agent_type`），post 事件另带 pp 原生 JSON `tool_response` 或 `error`，`Stop` 带 `stop_hook_active` 与 `last_assistant_message`。
- stdout 为空表示没有决定；`{`／`[` 开头的输出按 JSON 对象解析，损坏、尾部多余文本或非对象都是协议错误。普通文本只有 `UserPromptSubmit` 会作为额外上下文注入。决定字段为顶层 `continue`、`stopReason`、`systemMessage`、`decision`、`reason`，以及 `hookSpecificOutput` 内的 `hookEventName`、`permissionDecision`、`permissionDecisionReason`、`updatedInput`、`additionalContext`、`updatedToolOutput`。未知或不适用于该事件的字段、非对象 `updatedInput`／`updatedToolOutput`、`updatedMCPToolOutput` 与 `defer` 都被明确拒绝。顶层 `decision:"block"` 缺少 `reason` 时仍按默认拒绝理由阻止执行（`PostToolUse` 作为模型反馈注入）。`stopReason` 只作为 `continue:false` 的停止理由，单独出现不停止任务；空白理由回落到固定默认理由。
- 退出码 `0` 表示按 JSON 决定；`2` 表示拒绝（`UserPromptSubmit` 拒绝输入、`PreToolUse` 拒绝工具、`Stop` 用 stderr 理由续跑、post 只注入 stderr 反馈）；其他退出码、启动失败、超时、输出超限与协议错误在控制点默认阻止任务，post 默认告警并保留原结果，`onFailure` 可显式改判。取消与无法确认回收的进程组错误永远停止任务。
- 同一事件按配置顺序串行执行（用户级在前、项目级在后）：`PreToolUse` 各 handler 看到同一份原始调用，最后一个有效 `updatedInput` 生效；`PostToolUse` 看到上一个 handler 修订后的结果，`updatedToolOutput` 只能改模型所见 JSON，`ok`／`cancelled` 必须保持原值且不能凭空新增，图片结果的 `kind:"image"` 必须保留（缺失补回、改值拒绝），真实工具状态、卡片与文件不变；统计的 `result_chars` 按改写后的模型文本采集。`additionalContext` 按顺序累计，在整批工具结果之后作为 developer 消息追加；`UserPromptSubmit` 的上下文跟随该条输入一起提交。
- `permissionDecision: allow` 只表示 hook 不拦截，不跳过 pp 原有的审批与会话授权；`deny` 在审批门之前生效，YOLO 也不能绕过；`ask` 强制一次审批（无交互界面时工具失败），YOLO 与已有会话授权都不能跳过它，非 YOLO 下用户的显式 `deny` 仍然优先。
- `Stop` 只在根 Execute 的自然完成候选上执行：等待用户答复、错误、取消与子 Agent 最终结果都不触发。`decision:"block"`、非空 `additionalContext` 或 exit 2 请求再跑一轮，理由进入原生 developer 历史；脚本执行期间队列保持开放，新到的用户输入优先于旧的续跑请求。`continue:false` 是任务级停止，先于补充输入生效：输入保持待处理，不再请求模型。每次任务最多 8 次 hook 续跑，超限以 `Stop hook continuation limit reached (8).` 失败而不伪报完成。
- 注入文本每条上限 10,000 字符（按字符边界截断），诊断先遮蔽凭据再净化控制字符；日志只记录事件、handler 下标、状态、耗时与有界诊断，不记录命令原文与完整 stdin/stdout。脚本以当前用户权限运行，不是沙箱；它造成的文件改动不进入 edit/write 的原子提交或撤销保证，显式脱离进程组的 daemon 也不在回收保证内。
- TODO 更新及时性提醒已内置于运行时：根 Agent 在 Execute 模式下存在未完成项（`pending`／`in_progress`）时，主循环按工具轮次类型加权计分（`edit`/`write`/`bash`/`eval`/`task`/`wait` 权重高于纯读探索），超过阈值后以 `<system-reminder>` 追加提醒当前 `in_progress` 与后续 `pending` 项；模型有效更新 `todo` 后自动重置计分与退避，自动压缩后也会补充活跃清单锚点，无需再通过外部 `PostToolUse` hook 解析日志。

### Bash 输出与 artifact 资源

测试、构建和检查直接执行原命令。不要为了缩短输出追加 `head`／`tail`／`grep` 管道或重定向；确有功能需要的管道仍应使用 `set -o pipefail` 并检查退出码。

`tools:` 支持以下启动时配置：

```yaml
tools:
  artifactSpillThreshold: 51200
  artifactHeadBytes: 20480
  outputMaxColumns: 768
  artifactMaxBytes: 16777216
```

`artifactSpillThreshold` 为正整数，控制返回正文的字节预算；`artifactHeadBytes` 最多占其一半，其余保留滚动尾部。预算不包含简短省略提示。`outputMaxColumns` 控制每行返回字节上限，`0` 关闭。字符在 UTF-8 边界保留；终端控制序列被去除，进度回车规范为换行，制表符保留。溢出前仅在内存缓冲，不创建资源目录或日志文件；恰好达到预算也不落盘。首次超出正文预算或出现单行裁剪时才直接创建 `<n>.bash.log`，补写此前缓冲的规范化正文，并继续追加后续日志，通过 `artifact://<数字ID>` 读取，不受返回正文的行宽限制；不创建 `.partial` 文件。

`artifactMaxBytes` 是每份保存文件的容量上限，`0` 不限；达到上限后保留开头最多 3 MiB（且不超过容量一半）和滚动尾部，中间加入省略标记。很小的容量可能只容纳简短标记，元数据始终报告不完整。模型工具结果中的 `artifact.complete`、`elided_bytes`、`capturing` 和 `capture_error` 分别说明完整性、中间省略、是否仍在采集及保存失败。保存失败不改变命令退出码，不自动重跑命令，也不把不完整日志宣称为完整输出。

```json
{"path":"artifact://3:raw:100-160"}
{"path":"artifact://3:-30"}
```

上例为内置 `read` 工具的范围和尾部读取；继续分页使用返回的 `next_path`，遵守普通 read 字节／行数限制。调用内置 `rg` 工具 `rg({"path":"artifact://3","pattern":"FAILED"})` 搜索保存日志；单行搜索覆盖完整资源，多行搜索仍限制前 4 MiB 并提示。`artifact://` 是工具资源 URI，不是文件系统路径；只有内置 `rg` 工具支持搜索，不能将 URI 传给 Bash 中的系统 `grep`、`rg`、`cat`、`sed` 或 `awk`。资源不提供可编辑 hashline 标签，也不能通过 write/edit 修改。运行中每次 read/rg 固定一个快照，元数据带 `snapshot_version`；后续调用可能看到增长或移动后的尾窗，不保证跨调用分页一致。

Bash／bash_task 的模型工具结果在存在 artifact 或保存失败时附带 `notice` 文本，直接进入两种协议的工具结果与会话历史。可用资源会给出当前 URI 的内置 `read` 尾部读取示例和内置 `rg` 搜索示例，并明确禁止将 URI 传给 Bash 或 shell 命令；用行选择器或 `next_path` 查看其他范围。提示区分完整保存、运行中快照和不完整头尾样本，明确中间丢失的字节无法从资源恢复；保存失败时不提供无效读取指引。短输出没有该字段。CLI／TUI 保留原有展示提示，日志 `output`、退出码和结构化完整性元数据不变；这项引导不拦截模型命令中的裁剪管道。

文件保存在 `~/.pp/agent/sessions/<session-id>/<n>.bash.log`，根会话与子 Agent 共用数字编号；新建与 Plan Fresh 使用新资源空间，恢复、压缩、树导航和保留上下文执行仍使用所属会话资源。日志包含工具原文，应与会话正文一并管理。手动删除会话或通过 `pp gc` 清理过期会话时一并清理资源。日志采集结束后同步文件并写入 `<n>.meta.json` 完成元数据；超过保存容量时先在同一日志文件内写回头尾窗口，不通过重命名封存。崩溃遗留的 `.bash.log` 仅能恢复当时已经写入磁盘的部分，缺少完成元数据时标记未完成；超过磁盘容量后仍在内存滚动的尾部不保证在崩溃后保留。

运行中预览事件只更新内存，不逐帧写入主会话或子 Agent 观察日志；结束结果保存有限正文与资源元数据。TUI 默认折叠尾部，Ctrl + O 展开已保留内容，额外日志通过 read/rg 读取；界面绘制不读取资源文件。

## HTTP 协议

以下请求结构适用于普通任务；专用摘要请求不带工具和 tool choice。`async-openai` 以类型化 SSE 流消费两种协议，仅提供流式执行路径。Tokio runtime 连接同步 Agent 与 SDK，不在 TUI 绘制线程执行请求。模型请求不设总耗时上限；`request_timeout_seconds`（默认 300）限制建连和连续无响应数据的闲置等待，收到数据后重新计时，正文、思考及 SSE 心跳均可保活。保留原配置名，已显式配置的数值仍生效；修改后需重启。禁止自动重定向。供应商 HTTP 错误、连接故障、超时、流中断和响应解析错误共享重试额度。已识别的上下文超限或 OpenCode Go 工作区区域限制会跳过当前模型的退避重试。取消、本地配置、持久化和清理错误直接停止。沿用兼容配置名 `rate_limit_retry_budget_seconds`（默认 1022，0 关闭重试）作为累计退避等待预算，每次尝试仍受上述建连及闲置超时限制，总耗时可能超过等待预算。重试间隔从 2 秒开始逐次翻倍，最长 512 秒，且不超过剩余预算。若服务端返回整数秒 `Retry-After`，则取该值、本次指数退避时间和剩余预算的最小值。`Retry-After: 0` 允许立即重试，仍计入尝试次数。默认含首次请求最多十次尝试（设置了 fallback 的角色中，非最后一个模型限制为 4 次）；等待和重新建连均可取消。CLI stderr 显示脱敏原因、重试次数及等待时长；TUI 在输入框上方显示固定重试信息框，剩余时间向上取整并按整秒递减，最终失败显示红框错误，不写入会话或重复采集统计。建连超时并不保证上游未处理原请求，重试可能产生额外模型费用；已执行的本地工具不会重放。显式覆盖 SDK 从环境派生的凭据、API 地址、organization 和 project，仍只用文件配置。

- **`response`（默认）**：发送 `model`、`instructions`、本地 `input` 历史、function `tools`、`tool_choice: auto`、`stream: true`、`store: false` 和 `include: ["reasoning.encrypted_content"]`，HTTP 路径不使用 `previous_response_id` 或服务端 conversations。可单独[启用 WebSocket 续传](#供应商传输设置)。正文和拒绝按输出项及内容顺序显示；可读思考单独展示，不重复 delta／done／completed，不显示参数分片和加密思考。仅以 `response.completed.response` 提交输出和调用，收到后立即结束轮次，不等待 HTTP EOF 或 `[DONE]`。response／message／reasoning／function-call 状态须通过完成校验；原生保留消息、思考及调用顺序，结果匹配 `call_id`。`/new` 清空 input，保留 instructions。
- **`completion`**：发送 `model`、`messages`、function `tools`、`tool_choice: auto`、`stream: true` 和 `stream_options.include_usage: true`。chunk 使用 SDK schema，只消费 choice 0；保留最后一次非空 usage，包括 choices 为空的 usage-only chunk，缺 usage 不重试或回退。必须有实际 assistant role 和 `stop`／`tool_calls` finish reason。工具片段按 index 累积，无错误结束后才校验；截断、过滤和 finish 前 EOF 均失败。SDK 内部消费 `[DONE]`，服务端省略时仍接受合法 finish 加正常结束。`/new` 只保留 system 消息。

两种协议都在保存助手输出或执行工具前校验整批调用：只接受 function，ID／名称不能空白，批内 call ID 不可重复；坏批次中即使存在合法 write 也不执行。既无可读文本也无调用时视为协议错误。工具轮次也拼接全部文本，正文优先于拒绝；Responses 最终文本可补缺失后缀，与已流出的非空内容冲突则在执行工具前失败。流中断保留可见半成品并标记失败，返回脱敏错误，不提交不完整助手／工具历史，保留用户输入及此前工具结果。参数在执行时按工具类型解码。不支持旧 Chat `function_call` 或托管工具；Chat 额外读取 choice 0 的 `delta.reasoning_content`／`delta.reasoning` 字符串，仅展示思考，不并入回答。错误不输出供应商原始消息、响应体或密钥。

### Responses 故障排查

- 部分模型始终启用思考，不接受 `reasoning.effort: "none"`。迁移前的 `think_level: default` 会按 `none` 的别名导入，**不是服务端默认值**。可在该模型配置 `thinking.efforts` 排除 `none`，并用 `thinking.defaultLevel` 指定支持的启动档位。若服务端仍拒绝请求，在交互模式执行允许的 `/effort low` 后重新提交任务；需要改变普通新启动的默认值时，在 `/effort` 菜单选择支持档位并按 ⌥ + S / Ctrl + S 保存到 `agent.db`。已恢复的 session 保留其保存的档位，需要执行 `/effort low`；仅修改全局默认值不会覆盖已恢复的档位。
- 流式终止错误区分 `response.failed`、`response.incomplete` 与 `error`，仅展示白名单内的错误码／未完成原因；服务端原始 message、param、未知 code/reason 均不回显。`invalid_request` 提示检查模型支持的思考档位和请求参数；`max_output_tokens` 表示输出截断，`content_filter` 表示内容过滤。失败遵循统一有界重试及角色 fallback，不提交未完成的回答，也不执行该批次工具。

## 请求统计

所有新发起的模型调用都会自动记录到 `~/.pp/stats/stats.db`，包括工具循环及手动／自动摘要；统计页面是否运行不影响采集。不会导入此前的 pp 或 omp 日志。`/model` 菜单的常用排序使用 `agent.db` 中独立的逻辑请求计数，不由 `stats.db` 推算；`pp gc` 清理统计请求或统计写入失败都不会改变该计数。

```sh
pp stats
pp stats --port 4000
pp stats --host 192.168.1.20
```

`pp stats --yolo` 和 `pp --yolo stats` 都会启动统计服务。`--yolo` 也可以放在 `gc`、`init-config`、`plugins` 或别名 `plugin` 的前面或紧跟其后，子命令会忽略该选项。其他 Agent 启动选项放在子命令名前会报用法错误。显式发送提示词 `stats` 可用 `pp -- stats` 或 `pp -p stats`。

在已经启动的 pp 中，输入 `/stats` 可在后台启动同一服务并打开浏览器，继续使用当前会话。支持相同的 `--host`、`--port` 和 `--no-open` 参数；重复执行相同命令会复用服务，改变参数则重启。退出 pp 时服务随之停止。TUI 和行模式均支持，无需模型配置，不发送模型请求，也不写入会话正文。

默认访问 [http://127.0.0.1:3848/#/overview?range=24h](http://127.0.0.1:3848/#/overview?range=24h)。服务在前台运行，打印网址；仅在交互终端自动使用默认浏览器打开页面，输出被重定向或非终端环境（脚本、CI、agent shell）只打印网址、不打开浏览器，Ctrl + C 退出；无需模型配置。使用 `pp stats --no-open` 可在交互终端也仅启动服务。macOS 使用 `open`，Linux 使用 `xdg-open`；打开失败时提示手动访问，服务继续运行。`stats` 与 `-p`、`--resume`、`--continue` 互斥，`--port 0` 可让系统分配可用端口，自动打开的网址使用实际端口。`--host <IP>` 可指定本机的 IPv4 或 IPv6 地址；默认仅监听 `127.0.0.1`，不接受 `0.0.0.0` 或 `::` 通配地址。需要局域网访问时，将命令示例中的 `192.168.1.20` 替换为本机实际局域网 IP，其他设备访问终端打印的网址。Host／Origin 校验仅接受绑定的地址；服务没有认证，能够访问该地址的用户均可读取统计与请求详情，请仅在可信网络中使用。

Overview 展示当前时间范围内的请求、Token、缓存命中和耗时；右上角支持 1h、24h、7d、30d、90d、All。All requests 跳到保留范围的 Requests，点击请求行可查看详情、展开及复制指标行与首请求上下文的 JSON；回答正文与已提交会话条目不记录，请求详情不展示 Output message 与 Session entry 区块。Requests 默认加载最新 500 条、每次显示 100 条，可扩大为最新 2,000 条；摘要针对已加载集合，搜索／状态筛选及排序也只作用于此集合。Models 展示模型请求占比（可切换 Share／Requests）、费用、Token、缓存率、错误率、吞吐和 TTFT；点击行可展开效率、延迟、Token 与按时间桶的性能图（左轴 Tokens/s、右轴 TTFT，图例可隐藏任一系列），表格按列排序并分页显示。缓存节省需要齐全的 cache-write 用量与一致费率，Premium 倍数为订阅专用单位，两项在 pp 未记录时显示 —。Providers 展示供应商请求数、错误率、模型数、Token 与占比、费用与吞吐（Premium 倍数为订阅专用单位，pp 不采集，显示 —）；点击行可展开 Token 构成，按供应商堆叠的消耗趋势可切换 Token／费用／请求，本地小时峰值可按供应商过滤。Costs 展示每日费用（按模型／计费项切换）、费用构成和可展开的模型单价明细。三个页面使用范围内全部请求，图例可点击隐藏／恢复系列，自动刷新保留展开状态。

Errors 按归一化的错误签名聚合失败请求：签名把 UUID、带前缀的 ID 与长十六进制串替换为 `<id>`／`<hex>`、其余数字替换为 `N`（保留 4xx／5xx 状态码）并截断到 180 字符；Error signatures 的四列可排序，点击签名同时展开完整消息并筛选下方失败列表，By model 的模型行可再交叉筛选，筛选以标签形式显示在 Failures 表头并可逐项清除，搜索框同时匹配消息、模型与项目。点击失败行打开原有请求详情，展开行里的 Open latest 直接打开该签名最近一次失败。工具执行错误不在本页展示，见 Tools。

各页表格、趋势线、柱状／堆叠图、Token／费用构成及会话时间线支持悬停详情；表格单元格和图表时间桶也可通过键盘聚焦查看，Esc 隐藏提示。详情保留完整数值、时间或路径，堆叠图展示当前可见系列及合计，零值时间桶也可查看；切换页面、滚动或刷新会关闭旧提示。

Traces 按会话展示会话摘要标题（没有摘要时回落会话 ID）、请求数量、模型、失败数、Token 和费用，点击会话查看完整已记录会话的请求时间线；时间线色块与请求项均可点击展开，支持全部展开／收起；正文、思考与工具参数不采集，原始请求 JSON 仅在首次请求快照中提供。请求详情的 Trace 链接可直接定位并展开对应请求。Errors 的签名分组、模型分布与四个指标都按已加载的行计算，默认加载最新 50 条失败，页脚可按 200／1000 递增加载；Traces 列表指标覆盖范围内请求并默认加载最新 500 个会话、可扩大为 2,000，搜索只作用于已加载列表。单个会话详情不受列表范围限制，自动刷新保留展开状态。无会话记录的请求独立展示，不合并为同一会话。Traces 仅使用统计库快照，不读取原始会话文件；新 session 的首次请求上下文包含当次输入，其余请求不额外保存完整输入。工具执行状态、耗时与结果文本字符数由运行时在工具完成边界采集；工具结果正文及子代理跨度未独立采集，页面不推算这些数据。Tools 和 Hooks、Projects 提供独立统计页面（见下）；Frustration 和 Gain 暂为占位。顶部 Style 下拉框显示当前风格，可直接选择 `default`（默认）、`modern`（Precision Telemetry 风格）、`folio`（报刊式排版）或 `cyberpunk`（赛博朋克风格）。在 `cyberpunk` 总览中，点击请求数、Token 数或费用可切换趋势图，右侧显示 Token 构成、缓存命中率和错误率。四种风格均支持浅色和深色主题，选择通过同源接口原子保存到 `~/.pp/agent/settings.yml` 的 `stats.style`，刷新页面或重启服务后恢复。其他配置保持不变，损坏配置不会被覆盖，保存失败时保留当前选择。明暗／系统主题独立于风格。支持数字 1–6 切换范围、G 加导航字母跳转。页面每 5 秒刷新，点击 Live 立即刷新。

Tools 展示模型发出的工具调用数量、趋势、参数字符数及归属 Token／费用；工具行和模型行可逐层展开，最近调用请求可打开原有详情，也支持搜索、按工具筛选和图例开关。调用在请求边界随指标一起写入统计库，只记录工具名与参数字符数，不从正文反推，同一请求不重复计数。每次模型请求的 Token／费用均分到该请求发出的全部工具调用，仅表示归属估算，不是工具独立费用。失败／取消请求的已保存调用可能不完整或未执行；工具错误数与平均耗时来自运行时实际执行记录，取消单独计数，旧记录没有执行数据时显示为空而不是 0。Result text 汇总已采集的工具结果文本字符数，按实际回填给模型的 JSON 文本计算 Unicode 字符，排除 Bash 的 shell 展示字段和独立图片附件，不保存结果正文。Avg result per call 仅以有结果字符数的调用为分母，两个指标都标明已采集的调用数；旧记录不回填，未知保持为空，未执行的调用不计入平均值。

Projects 按完整 cwd 聚合，保留同名不同路径的独立目录，展示费用／请求排行、搜索和排序；点击目录行或排行可展开 Token、会话计数、模型用量和范围内最近 10 条请求，模型行还可继续展开延迟和 Token 明细。上述页面的汇总覆盖范围内全部请求，自动刷新保留搜索、筛选及展开状态，行支持 Enter／空格展开；请求正文不保存，工具参数只记录字符数，两者都不在页面展示。

Hooks 展示生命周期 command hooks 在选定范围内的执行统计：按每次匹配的 handler 执行采集事件类型（`UserPromptSubmit`、`PreToolUse`、`PostToolUse`、`PostToolUseFailure`、`Stop`）、关联工具名、执行结果（Allowed / Blocked / Errors）、是否产生输入/输出改写或上下文注入（Modified）、耗时与工作目录；不保存命令原文、参数或标准输入/输出正文。支持按时间分桶的堆叠趋势图、按事件展开各匹配工具明细及按项目目录分布，`pp gc` 会一并清理超过保留天数的记录。

统计口径：以请求开始时间筛选，UTC 毫秒落盘、本地时间展示；总输入 Token 已包含缓存读取和写入，Conversation tokens 为总输入加输出，Uncached input 为总输入减缓存读取和写入。缺失的 usage／缓存明细保持未知，不用估算值填充。TTFT 是发起调用至首个非空正文、思考、拒绝或工具参数增量的时间；Tokens/s 为输出 Token 除以请求总耗时。用户取消记为 Aborted，服务或协议错误记为 Failed；发送前取消和本地校验失败不计入。

缓存写入从 Chat 的 `usage.prompt_tokens_details.cache_write_tokens`、Responses 的 `usage.input_tokens_details.cache_write_tokens` 采集，也兼容 usage 顶层的 `cache_write_tokens`／`cache_creation_input_tokens` 扩展；遵循这两种协议的总输入已包含缓存读写的口径，不额外叠加缓存 Token。不支持原生 Anthropic Messages 协议。未上报写入量保持未知，明确上报 `0` 才表示无写入。统计库不写 schema 版本号；每次打开在事务内幂等补齐表、列与查询索引，旧库自动升级并保留已有的请求指标行、首次请求快照与工具调用记录；原先保存的回答正文与已提交会话条目在 `pp stats` 启动或 `pp gc` 的一次性迁移中删除，并回收数据库空间。旧记录的缓存写入量和首次请求上下文保持 NULL，不回填估算或补造历史；新增的费用／费率快照列对旧行同样为 NULL，按未定价展示。索引覆盖请求时间、失败请求、会话文件、工具调用时间与失败工具调用。Premium requests 和订阅额度没有采集数据，保持未知。

费用优先使用 `~/.pp/agent/models.yml` 中完整 `provider/model` 配置引用对应的 `cost`。省略 `cost` 时，按实际请求的 `model` 最后一个 `/` 后的名称忽略大小写匹配内置价格表，例如 `gateway/openai/GPT-5.4` 匹配 `gpt-5.4`。内置表采用常用模型的固定文本费率，适用于费用估算。使用网关、套餐或不同计费档位时可为相应模型配置实际单价，整条覆盖内置费率。显式配置时 `input`、`cacheRead`、`output` 必填，`cacheWrite` 可省略。各项必须为非负有限数，单位为 **USD／百万 Token**，`0` 表示已知免费。Web 统计和子 Agent 明细使用 USD。例如在 `providers.<provider_id>.models.<model_id>` 的模型条目中填写：

```yaml
model: vendor-model-one
cost:
  input: 2.0
  cacheRead: 0.2
  cacheWrite: 2.5
  output: 8.0
```

费用公式为 `(总输入 - 缓存读取 - 缓存写入) × cost.input + 缓存读取 × cost.cacheRead + 缓存写入 × cost.cacheWrite + 输出 × cost.output`，最后除以一百万。请求结束时按当时的模型配置计算并随请求存库；修改配置不会重算历史，旧记录没有费用快照时计入 Unpriced。估算不代表历史账单或订阅实际支出。缺少价格、完整 usage 或缓存读数量，以及缓存读写之和超过总输入等异常的请求都计入 Unpriced 并从估算中排除；写入量大于 0 时必须配置 `cacheWrite`；明确为 0 时无需写入单价；写入量未知时，如果 `cacheWrite` 未配置或等于 `input`，这部分费用并入普通输入；写入价与输入价不同时，该请求计入 Unpriced。全未定价显示 `—`，混合数据只合计已定价部分并标示覆盖数量。空范围的费用为 `$0`。模型配置不存在时使用内置价格。统计读取不再加载模型配置，文件损坏、字段错误或无法读取不会影响页面展示；新请求缺少可用费率快照时按未定价记录，其余统计继续可用。Overview、Requests 及请求详情沿用相同计价规则。每日费用按 UTC 日聚合，Average per day 以有请求的 UTC 日数为分母。模型按完整配置引用分组，同名跨供应商或同供应商不同别名不会混在一起。

数据库只保存请求指标与首请求快照，不保存回答正文、思考、工具参数原文和已提交会话条目：指标含 Token、耗时、状态、费用与费率快照，以及模型在该请求发出的工具名与参数字符数；每个新 session 的首次实际模型请求另存完整原生 JSON 请求体及当时注入的技能摘要头，不依赖 `debug`。快照包含完整 system prompt、用户消息及其他 `messages/input` 项、实际发送的工具定义和模型参数，不截断正文；不保存 HTTP 请求头或认证配置。首次请求失败、流中断或发送后取消仍保留快照，建连重试按同一次请求记录；发送前取消不消费首次采集资格。后续工具轮次、普通任务和切换模型不重复保存；`/new` 或 Plan Fresh 创建的新 session 重新采集，恢复已有 session 不补造快照。统计文件仍可能包含首次请求的提示词、用户输入和代码，应按个人会话数据保管；不会自动清理，可运行 `pp gc [天数]` 删除超过指定天数（默认 90 天）的记录。目录权限为 `0700`、数据库为 `0600`，SQLite 使用 WAL 支持多进程写入；存储不可用只提示，不中断模型任务。

Requests 列表以旗帜图标（悬停提示 Session first request）、行左侧色条及浅色渐变底纹标识已保存首次上下文的请求，不根据当前筛选或排序猜测首次请求，旧记录不补造标记。Requests 详情头部右侧依次显示 **Context**、**Trace**、状态与关闭按钮；Context 与 Trace 使用相同的无边框图标文字样式，仅在有上下文快照时显示 Context。Traces 展开区的 **Context** 与 **Full request details** 按钮并排，没有快照时 Context 按钮禁用并显示未记录。两处入口打开同一个桌面端上下文阅读器：Context 分类保留 system prompt、消息／输入项的原始顺序和其余请求参数；Tools 从快照中的 `tools` 展示名称、说明及完整 schema；Skills 展示本次提示词组装时冻结的技能名称、说明和 `skill://` URI，表示已提供给模型的技能摘要，不表示技能正文已读取或执行。查看时不扫描当前配置或技能目录。阅读器默认选中 system prompt，支持按名称／说明筛选、字符数、保留换行和缩进的原文高亮、自动折行、复制当前条目或完整请求 JSON；采用左右分栏布局，Esc 关闭后恢复原页面与展开状态。多模态及未知字段保留在对应条目和完整请求 JSON 中；旧记录及后续请求显示未记录。

前端及 Inter 字体内嵌在二进制中，运行无需 Node 或 CDN；字体许可证见 `crates/pp-stats/src/fonts/LICENSE.txt`。只读接口为 `/api/stats/overview?range=24h`、`/api/stats/requests?range=24h&limit=500`、`/api/stats/models?range=24h`、`/api/stats/providers?range=24h`、`/api/stats/costs?range=24h`、`/api/stats/tools?range=24h`、`/api/stats/hooks?range=24h`、`/api/stats/projects?range=24h`、`/api/stats/errors?range=24h&limit=500`、`/api/stats/traces?range=24h&limit=500`、`/api/stats/traces/{request_id}` 和 `/api/stats/requests/{id}`；详情按需加载，列表接口不返回快照内容。Requests 列表的 `has_context` 布尔字段仅表示该请求是否有已保存的首次请求快照。请求详情返回指标行 `request` 与可空的 `request_context`：快照存在时包含原生 `request` 与技能摘要 `skills`，否则为 `null`，不再有回答正文或会话条目字段。Trace 时间线接口仍只返回请求元数据，阅读器通过请求详情加载快照。

## 运行诊断日志

除 `pp gc` 外，所有运行模式在参数解析后自动向 `~/.pp/logs/pp.yyyy-mm-dd.number.log` 追加 JSON Lines；`--help`、`--version` 和参数错误不创建日志。HOME 必须非空且为绝对路径。新目录权限 0700，新日志和固定 `.lock` 文件权限 0600，不改已有父目录权限；日志目录、锁和日志文件不接受符号链接，文件必须是普通文件。

按本地日期和 **10 MiB（10 × 1024 × 1024 字节）**严格分卷，编号从 1 开始、按数字递增。重启继续追加当天未满的最大分卷；不同工作目录的进程通过同一 `.lock` 的短时阻塞 flock 协调完整事件的选卷和追加，不覆盖或截断已有日志。仅支持提供可靠 flock 语义的 macOS/Linux 本地文件系统；运行中不要手动替换 `.lock`。单事件超过上限时整条拒写，不截断 JSON。

默认保留 **7 天**日志（含当天共 7 个本地自然日），可通过 `~/.pp/agent/settings.yml` 的 `log_retention_days`（整数 `1..=36500`）或在 TUI `/setting` 的 `General → Display & System → Log retention (days)` 配置。启动加载有效配置、跨自然日写入新日志，以及在 `/setting` 中修改该项时，会在现有 `.lock` 下按文件名中的本地日期自动清理早于保留窗口的普通日志文件（覆盖 `pp.*.log`、`debug.*` 与 `prompt-debug.*`），不使用 mtime，并跳过其他名称、符号链接和目录；`settings.yml` 解析失败时不触发自动清理以免误删。需要按自定义天数一并清理会话、统计和锁时，仍可运行 `pp gc [天数]`（默认 90 天）。

诊断事件包括应用启停（pid、启动 cwd、prompt/line/tui 模式）、配置不可用、任务、Completion/Responses 请求和工具的开始/结束、受控状态及耗时。技能读取归入 `read`；其他工具保留各自已知类别，未知工具统一为 `external`。成功请求不记录提示词、回答/思考或工具参数/结果；不启用依赖库日志，也不读取 `RUST_LOG`。这些运行诊断日志与下述包含完整交互的 session 文件相互独立。

错误详情默认启用，无需 `debug: true`，与普通事件写入同一 `pp.yyyy-mm-dd.number.log`：

- AI JSON／结构解析错误保存原始解析错误及失败分片；协议校验失败、流中断、超时和连接错误保存错误详情。`ai_request_failed` 带协议、模型、耗时及最近分片，最多 32 条、合计 64 KiB，每条最多 16 KiB，超限标记 `[truncated]` 并记录丢弃条数。正文可能包含部分回答、思考和工具调用，用于排查兼容性问题。
- 流已输出思考或正文后失败，TUI 用红色圆角边框的 Error 卡片显示尝试次数、模型和脱敏错误原因；SDK 流读取或 SSE 解码失败显示 `response stream interrupted`，与 HTTP 请求失败区分，协议名称取自实际请求路径。Responses 解码错误包含已知事件类型、缺失字段或错误类别，以及可获得的 JSON 行列。失败分片不进入有效模型历史。CLI 和子 Agent 详情也保留原因；旧会话缺少原因字段仍能回放。界面不展示完整错误分片、未知字段名或供应商返回的错误值。
- HTTP 非成功响应记录状态码、`x-request-id` 和最多 64 KiB 错误正文；读取最多等待一秒，`body_complete`／`body_read_failed` 标明完整性。重试另记次数、等待时长和错误详情，遵循统一的次数与等待预算。识别到 OpenCode Go 工作区区域限制时，终端显示设置路径 `Settings > Privacy > Regions`，以及所需的 `Global` 选项。
- 工具失败保存错误及调用参数；任务、模型请求、启动／退出和配置不可用保存错误链。panic 保存位置、消息和强制捕获的回溯。正常取消不作为 AI 错误记录。
- 实际使用的 API key／访问令牌、已知凭据字段和 Bearer 认证值会遮蔽，单个详情字段最多 64 KiB；终端只显示脱敏错误和已知错误的处理方法。错误现场可能含项目代码、文件路径或其他业务内容，应按敏感日志管理，不要直接公开分享。

初始化失败，或退出时发现写入/轮转失败，仅在 stderr 输出一次固定 `warning: file logging unavailable`，不改变应用退出码；TUI 运行中不打印日志错误。事件同步交给操作系统，无后台队列，不逐条 fsync；强杀或断电不保证最后一条完整/持久化，也不保证存在 `app_stopped`。

### Debug 日志

在 `~/.pp/agent/settings.yml` 中设置 `debug: true` 后，启用以下两类独立的分段文本日志（不是 JSONL）；默认 `false`，省略字段或配置文件时均不开启，只接受布尔值，修改后重启生效。只启动程序、不发送模型请求不会创建这两类日志文件。

- **`~/.pp/logs/prompt-debug.SESSION_ID`**：每个新 session 一个文件，仅记录首次普通模型请求的完整原生合成 prompt（`llm_first_prompt`），包括 system/instructions、初始用户输入、工具定义、模型参数，以及对应的 session ID。后续消息、工具轮次和切模型均不追加；`/new` 后的新 session 会生成另一个文件。重启后通过 `-r`、`-c` 或 TUI `/resume` 恢复同一 session，不覆盖、不追加，也不补录中途 prompt。请求发送并完成初始连接处理、session 持久化后写入，消费响应流之前完成；供应商拒绝请求时也保留初始 prompt，临时压缩摘要请求不记录。
- **`~/.pp/logs/debug.yyyy-mm-dd.xxxx`**：保留其他调试信息，目前为每次普通请求前的 `harness_state` / `request_ready` 快照。包含 pid、session ID（首次持久化前为 null）、provider/model 引用、协议、cwd、思考级别、edit 模式、工具限制、当前任务请求序号/上限、历史项数和工具数；不再记录 prompt 正文、回答或工具内容。`xxxx` 是从 `0001` 开始的四位最小宽度分卷编号，不带 `.log` 后缀。

Prompt 文本以事件名和时间戳为标题，按「请求参数 → 系统指令 → 对话消息／输入历史 → 工具定义」分区；Completion 与 Responses 均支持。正文用 `字段: |` 独立成块，原样保留换行、空行、代码缩进、引号和反斜杠，不折行、不截断；工具参数 schema 使用格式化 JSON，其他嵌套字段缩进展开，未知字段同样保留。

两类日志沿用普通日志的文件权限、跨进程锁与 `log_retention_days`（默认 7 天）自动保留策略。`pp gc` 也会按文件名中的本地日期清理超过指定天数的日志，并删除本次清理的会话所对应的首轮 prompt 日志。`debug` 按本地日期及 10 MiB 整条事件分卷；`prompt-debug` 不分卷、不追加，单个 prompt 上限为 10 MiB。单条超限整条拒写，不截断。初始化、序列化或写入失败时停止本次进程的 debug 与 prompt-debug 记录，向普通诊断日志写入固定 `debug_logging_unavailable` 事件，不中断任务、不向 TUI 打印日志错误。

**`prompt-debug` 包含完整初始 prompt，可能含敏感源码或用户数据。** 不主动序列化配置、API key、HTTP 认证头或供应商错误体；但已进入 prompt 的敏感内容会原样记录。仅在需要排查时开启，分享日志前自行检查；普通 `pp.*.log` 的内容隔离规则不变。旧 `debug.*` 文件不会迁移或改写，可能仍含此前记录的 prompt。

## 清理过期数据

```sh
pp gc [天数]
```

无需模型配置，手动清理超过指定天数的数据；不带参数时默认 **90 天**，`pp gc 7` 则清理超过 7 天的同类数据。天数必须是 1..=36500 的正整数，`0`、负数、超过上限、非数字或多个参数均报参数错误并以非零退出码退出，不执行任何清理。

汇总包含 `Logs`（日志文件数）、`SQLite requests`（请求记录数）、`Session locks`（会话锁文件数）和 `Sessions`（根会话数）。每行报告总量 `total`、本次删除数量 `removed` 和剩余数量 `remaining`（`total - removed`），各列数字按位数右对齐。清理到孤儿会话时，`Orphans` 行报告会话数 `sessions`。将未过期会话或子 Agent 日志重压为整体压缩时，`Recompressed` 行报告会话数 `sessions` 和文件数 `files`。SQLite 只按请求计数，关联快照和工具记录不重复计数。存储不存在时对应计数为 `0`。

执行时，标准错误按阶段显示 `0%` 到 `100%` 的进度。终端在同一行刷新已处理数和总数，重定向时每个整数百分比只输出一次。会话、孤儿数据、锁和日志按检查过的条目计数，跳过的条目也计入进度。会话阶段还显示删除数和重压数。孤儿数据阶段将索引整理计为一步，SQLite 按表清理和事务收尾步骤计数。打开数据库或没有待处理条目时，进度从 `0%` 直接到 `100%`。标准输出和标准错误都连接终端时，最后一个阶段达到 `100%` 后直接结束。重定向任一输出流时，标准输出保留汇总，方便脚本处理。

- 删除 `~/.pp/agent/sessions/` 中最后修改时间早于截止时刻的 `SESSION_ID.zst` 普通文件。清理会跳过当前持锁的会话，置顶会话照常按保留期限处理。所属的 Bash 工具输出、子 Agent 会话日志、快照、事件和结果随会话删除。隔离工作树、补丁及其基线保留。若清理途中失败，下次 `pp gc` 会从暂存的 `.zst.gc` 文件继续清理。
- 对未过期且未持锁的根会话 `<ID>.zst` 及其 `<ID>.subagents/` 下的子会话（`sessions/<sub_id>.zst`）与观察日志（`a<N>.events.zst`），若物理格式为按行多帧或恢复续写后的混合多帧，会以默认 Zstd 级别 3 与 xxHash64 校验和流式重压为整体单帧并原子替换，保持权限 `0600` 与原文件 `mtime` 不变；已整体单帧的文件零解压直接跳过，损坏或含截断尾帧的文件跳过并原样保留。
- 从 `~/.pp/agent/history.db` 移除被清理会话的目录条目、提示词索引、全文检索条目和置顶记录，保留独立的输入历史。
- 按文件名中的本地日期，从 `~/.pp/logs/` 删除严格匹配 `pp.yyyy-mm-dd.number.log`、`debug.yyyy-mm-dd.xxxx` 和 `prompt-debug.SESSION_ID` 的过期普通文件，保留截止日期当天和未来日期。被清理会话的首轮 prompt 日志也会随会话删除。清理使用日志的跨进程锁。
- 从 `~/.pp/stats/stats.db` 删除被清理会话及其子 Agent 的请求、首请求快照、工具调用与 Hook 统计，同时按时间清理早于截止时刻的统计记录。每批在同一事务中先移除快照和工具参数统计，再移除请求。发生删除后执行 `VACUUM` 回收空间。
- 从 `~/.pp/run/sessions/` 清理最后修改时间早于截止时刻的闲置 `SESSION_ID.lock`，以及本次删除的会话的闲置锁。删除前尝试加锁并重新核对文件身份与适用的时间条件。

会话日志、运行日志与锁文件的扫描跳过无关名称、目录项和符号链接。命令保留 `agent.db` 和配置，存储缺失时跳过对应的清理。清理不可撤销，各存储分别提交。数据库写锁竞争或文件清理失败会返回非零退出码，已完成的清理会保留。`gc` 与 `-p`、`--resume`、`--continue` 互斥。

普通、debug 和 prompt-debug 日志在启动加载有效配置、跨自然日写入以及在 `/setting` 修改 `log_retention_days` 时自动按保留天数（默认 7 天）清理；会话、统计与闲置锁只在显式运行 `pp gc` 时清理。`pp gc` 不初始化运行诊断日志，不会为本次命令生成新日志或影响清理总量。

## 开发与验证

### 源码与测试模块边界

项目按功能边界拆为 Cargo workspace：根包 `pp` 只保留 `src/main.rs` 的启动参数、日志初始化、工作目录切换、模式分发与退出码，以及根 `tests/`；业务实现位于十四个内部库（外加仅 dev-dependency 的 `pp-test-support`），每个库都可作为独立编译单元。根包是默认成员，因此 `cargo run`、`cargo build` 和不带包选择的测试只作用于根包；跨库验证须显式使用 `--workspace`。

| 包 / 目录 | 职责边界 |
|---|---|
| `pp-core` / `crates/pp-core/src/` | 取消、上下文、事件、交互队列、Plan、日志、SQLite 安全打开，以及 `model::ThinkLevel`、`todo`、`lsp_report` 与 `text::display_text` 等共享契约；`prompts/plan-progress.md` 保留计划进度提示词，PLAN Role 提示词在 `pp-runtime`。不依赖其他内部库。 |
| `pp-config` / `crates/pp-config/src/` | `config`、`models`、`auth`（含 `auth/http`）、`agent_store`、`skills`、严格 YAML 与顶层 `task_status`；`prompts/skills.md` 随实现。 |
| `pp-stats` / `crates/pp-stats/src/` | 统计快照、聚合与 HTTP 服务（统计只读，风格偏好可保存）；原 `stats.rs`、`stats/` 分别成为 `lib.rs` 与同目录模块，内嵌 HTML／JS／CSS／图标／字体与实现同目录。 |
| `pp-llm` / `crates/pp-llm/src/` | Chat Completions／Responses 请求、重试、流式、解析与共享 HTTP 返回类型；原 `llm.rs`、`llm/` 分别成为 `lib.rs` 与同目录模块。 |
| `pp-workspace` / `crates/pp-workspace/src/` | 受管工作区安全保存、diff、图片编解码、输出与 artifact 存储、宿主环境默认值及共享工具值类型。 |
| `pp-sandbox` / `crates/pp-sandbox/src/` | macOS Seatbelt（`sandbox-exec`）与 Linux Bubblewrap（`bwrap`）沙盒策略解析、平台探测、命令行包装与路径读写守卫。 |
| `pp-mcp` / `crates/pp-mcp/src/` | stdio／HTTP／SSE MCP 客户端、配置发现、后台建连、生命周期管理与工具代理。 |
| `pp-lsp` / `crates/pp-lsp/src/` | LSP 客户端注册表、stdio JSON-RPC 传输、诊断、保存联动、只读预览与 `lsp` 工具。 |
| `pp-bash` / `crates/pp-bash/src/` | 嵌入式 Bash 宿主（`brush-core`/`brush-builtins`）、外部程序进程组监督、后台任务管理、管道阶段失败诊断与 AST 命令展示。 |
| `pp-eval` / `crates/pp-eval/src/` | 持久 Python REPL 内核宿主、探测缓存、进程组监督与双工 NDJSON 回调桥。 |
| `pp-permission` / `crates/pp-permission/src/` | 生效权限预设、工具权限门、会话授权与用户级持久规则（`permission.toml`）。 |
| `pp-tools` / `crates/pp-tools/src/` | 同步工具执行器、内置工具（read/rg/glob/edit/write/todo/wait/plan/permission）、分层项目指令与端口 trait（`ToolHookCall`、`PlanSubmitGate`、`SubagentHost`）。 |
| `pp-runtime` / `crates/pp-runtime/src/` | Agent 循环、子 Agent、Hooks 接线、会话与历史、模型控制与系统提示词；`prompts/` 保留 system、runtime、plan-review 与内置角色提示词。 |
| `pp-mock-ai` / `crates/pp-mock-ai/src/` | 仅 `debug_assertions` 构建启用的本地 Responses mock 服务与内嵌调试场景（`/test-*`）。 |
| `pp-cli` / `crates/pp-cli/src/` | 行模式与非交互 CLI、命令表、模板、`plugin_cli`、`/stats`、快捷键与 tips。 |
| `pp-tui-render` / `crates/pp-tui-render/src/` | 调色板/外观、Markdown/高亮、工具卡片、Transcript、原生 scrollback、终端表面、输入转译与状态栏。 |
| `pp-tui-panels` / `crates/pp-tui-panels/src/` | 21 个全屏/浮层/内嵌 TUI 交互面板与弹窗。 |
| `pp-tui` / `crates/pp-tui/src/` | TUI 应用主循环、`App`、worker 桥接、输入历史、图片、桌面通知与调试场景。 |
| 根包 `pp` / `src/`、`tests/` | `main.rs` 组装入口与根 `tests/cli_agent` 集成测试。 |

内部依赖方向固定：`pp-core` 不依赖其他内部库；`pp-config` 依赖 core；`pp-stats` 依赖 core/config；`pp-llm` 依赖 core/config/stats；`pp-workspace`/`pp-mcp` 依赖 core/config；`pp-sandbox` 依赖 config；`pp-lsp` 依赖 core/config/workspace；`pp-bash`/`pp-eval` 依赖 core/config/workspace/sandbox；`pp-tools` 依赖 core/config/workspace/sandbox/mcp/lsp/bash/eval/llm；`pp-runtime` 依赖上述各执行前导库并通过窄端口 trait 解耦反向调用；`pp-mock-ai` 依赖 runtime；`pp-cli` 与 `pp-tui-render` 各自显式依赖所需底层与执行前导库（互不依赖，也不依赖 `pp-llm`/`pp-stats`）；`pp-tui-panels` 依赖 `pp-cli`/`pp-tui-render` 及所需库；`pp-tui` 依赖 `pp-cli`/`pp-tui-render`/`pp-tui-panels` 及所需库；根包按需组装。以下边界仍在包内保持：

| 模块 | 职责边界 |
|---|---|
| `crates/pp-runtime/src/agent.rs`、`agent/turn.rs` | Agent／Session 生命周期与任务协调留在入口；请求生命周期、双协议轮次、工具结果提交和原生历史追加在 `turn`。 |
| `crates/pp-runtime/src/agent/plan_workflow.rs`、`agent/plan_sync.rs` | 审批／Keep/Fresh 交接及 MCP 生命周期留在 workflow；登记协调、磁盘修订导入、Todo 投影与恢复同步在 `plan_sync`。 |
| `crates/pp-tools/src/tools.rs`、`tools/todo/plan_adapter.rs` | schema、授权策略与分发留在工具入口；普通 Todo 状态机留在 `todo.rs`，计划适配复用其解析、转换与格式化逻辑。 |
| `crates/pp-tui/src/lib.rs`、`app/` | App 的唯一状态定义与 worker 协议留在入口；初始化、状态、事件接收、输入、导航、面板、事件处理和绘制使用跨文件 `impl App`。 |
| `crates/pp-tui-render/src/transcript.rs`、`transcript/` | 类型、事件／回放状态机和共享 diff／包装函数留在入口；entry、native、tree_layout、render 分担布局实现，仍操作同一个 Transcript。 |
| `crates/pp-core/src/sqlite.rs`、`crates/pp-config/src/agent_store.rs`、`crates/pp-runtime/src/history.rs` | 两库的安全打开、WAL、schema 版本检查集中在 core 的 `sqlite`；`agent_store` 拥有偏好、收藏、Role、usage 与授权行，一次性迁移在其 `migration` 子模块；`history` 拥有输入历史、会话投影和 FTS，会话日志增量索引在 `crates/pp-runtime/src/agent/persistence/index.rs`。 |

各库单元测试使用父模块的 `#[cfg(test)] mod tests;`，共享 fixture 留在对应 `tests.rs`，行为分组使用 `tests/*_cases.rs`，不复制 harness。配置、LLM、streaming、安全保存、持久化和 Markdown 的内聚实现只外移测试，不增加生产抽象。

根集成测试仍只有 `cli_agent` target：`tests/cli_agent.rs` 保留注册和共享 CLI／SSE fixture，`tests/cli_agent/tui.rs` 保留唯一 PTY harness；session、context、streaming、sqlite 及 TUI 的测试按行为放入同名目录。通过 `#[path]` 注册的父模块，其子模块也使用显式相对路径，避免误解析到其他分组。已有 TUI `include!` 只共享原上下文，不重复注册测试。

移动测试后，模块限定名前缀会变化，特别要同步自重启测试中的 `--exact` 字符串。迁移前后可用 `cargo nextest list --locked --workspace --ignore-default-filter --message-format json` 按测试目标比较用例名称与忽略状态。


### read 模块分层

`crates/pp-tools/src/tools/read.rs` 保留统一入口、同步 `Read` trait、`ReadContext` 和结果类型。trait 使用关联类型 `Input`，`crates/pp-tools/src/tools/read/` 下的 `FileReader`、`ImageReader`、`UrlReader` 分别接收本地文件目标、来源与图片字节、URL 目标。文件和 URL 读取识别图片后都移交同一个 `ImageReader`，通过移动字节缓冲区复用图片校验与编码，不复制完整图片。

`selector` 模块统一解析真实文件名、范围、尾部读取和 raw，`text` 模块共享完整行分页与续读路径，hashline 快照使用同一份完整原始字节分页并生成文件头，本地文件打开由 `file` 模块负责；`url` 模块持有网页转换与会话缓存。`ReadContext` 借用当前工作目录、限制、编辑模式、取消令牌、缓存和 fetch 回调，HTTP 请求复用 `pp-llm` 的同步可取消边界（`OpenAiClient::fetch_read_url` 与 `http::HttpResponse`），不在 reader 内创建运行时。新增读取类型时增加 trait 实现并接入相应分派，继续返回现有 JSON 与图片附件；工具权限检查仍由 `Tools` 在分派前执行。

### 验证命令

Rust 测试统一使用 cargo-nextest，可用 `cargo install cargo-nextest --locked` 安装。全量测试使用工作区默认档，覆盖全部四层并收集所有失败。

```sh
cargo build --locked
cargo check --locked --workspace --all-targets
cargo nextest run --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

根包是默认成员。只运行 `cargo nextest run --locked` 会选择根包的测试，跨库验证须显式加 `--workspace`。

测试进程的 `TMPDIR` 必须位于任何 Git 工作树之外。临时工作目录落在仓库内时，按需加载的 `AGENTS.md` 会把仓库自身规则带进被测项目，请求快照、写入门禁与系统提示断言随之改变。可在测试命令前加上工作树外的 `TMPDIR`。

```sh
TMPDIR=$(getconf DARWIN_USER_TEMP_DIR) cargo nextest run --locked --workspace  # macOS
TMPDIR=/tmp cargo nextest run --locked --workspace                             # Linux
```

默认档按逻辑 CPU 数分配调度名额，每个测试占两个名额，实际并发为逻辑 CPU 数的一半，向下取整且至少为一。使用固定工作目录 `/tmp/pp-test-write` 的 mock 用例在同一轮测试中依次访问该目录。工作区按依赖与启动开销分成四层 profile，并提供 `quick` 与 `no_pty`。

- `unit`（L1）：crate 内纯内存单元测试，不启子进程、HTTP 或 PTY。
- `integration`（L2）：crate 内 `integration` 模块的组件集成测试（TestServer、REPL、LSP、MCP、Bash、Sandbox 等）。
- `e2e-cli`（L3）：根 `cli_agent` 非 `tui::` 的真实二进制 headless 端到端用例。
- `e2e-pty`（L4）：根 `cli_agent` 下 `tui::` 的真实 PTY / TUI 端到端用例。
- `quick`：全量 L1 纯单测 + 核心 L3/L4 冒烟。
- `no_pty`：禁用 `openpty` 的环境专用，覆盖 L1–L3 中无需 PTY 的用例。回环 HTTP fixture 仍需绑定本地端口，Seatbelt 集成测试仍需创建自己的沙盒。

```sh
cargo nextest run --locked --workspace --profile quick
cargo nextest run --locked --workspace --profile unit
cargo nextest run --locked --workspace --profile integration
cargo nextest run --locked --workspace --profile e2e-cli
cargo nextest run --locked --workspace --profile e2e-pty
cargo nextest run --locked --workspace --profile no_pty
cargo nextest run --locked --workspace --lib
cargo nextest run --locked -p pp --test cli_agent lsp_tui_late_report_collapses_and_ctrl_o_expands
```

日常修改优先按范围选择定向回归，默认并行；纯文档或注释修改无需运行 Rust 测试。以下命令按任务择一或合并筛选，不要求每次全部执行：

```sh
cargo nextest run --locked --workspace context_
cargo nextest run --locked -p pp --test cli_agent streaming_ --success-output immediate
cargo nextest run --locked --workspace plan_
cargo nextest run --locked --workspace mcp_
cargo nextest run --locked --workspace background_
cargo nextest run --locked -p pp --test cli_agent tui::
cargo nextest run --locked --workspace -E 'test(llm::) | test(streaming_)'
cargo nextest run --locked --workspace -E 'test(tui::markdown::) | test(tui::transcript::)'
cargo nextest run --locked --workspace -E 'test(tools::read::) | test(read_pagination_) | test(read_http_) | test(read_files_images_web_) | test(read_image_)'
```

其他常用筛选包括 `slash_`、`file_command_`、`model_switch`、`model_thinking`、`replace_`、`hashline_`、`stats_`、`sqlite_` 和 `project_instructions`。

筛选应覆盖受影响的单元测试和集成测试。`-p pp --test cli_agent` 只运行根集成测试。不确定匹配范围时可先运行 `cargo nextest list --locked --workspace -E 'test(context_)'`。筛选结果为空不算验证通过。筛选结果与当前档位的默认范围取交集，需要跨出该范围时加 `--ignore-default-filter`。

配置／持久化／协议边界等跨模块改动、依赖更新、公共测试设施改动或明确要求完整验证时，运行 `cargo nextest run --locked --workspace`。排查具体失败可追加 `--test-threads=1`，用 `--success-output immediate` 查看通过用例的输出。不通过增加 sleep、重试或放宽断言掩盖问题。

单元测试覆盖配置、协议解析、原子保存和界面布局；`tests/cli_agent.rs` 及其子模块通过真实二进制、回环 HTTP SSE 服务、临时 HOME 与项目目录验证双协议工具循环、流式输出、会话恢复、Plan、MCP、后台进程与项目指令。Unix 下的 PTY 测试还检查输入、滚动、缩放、取消与终端恢复。测试不访问个人密钥或真实供应商；本地 fixture 通过不代表真实服务端兼容性。

## 参考

[Pi](https://github.com/badlogic/pi-mono) · [工具循环](https://github.com/badlogic/pi-mono/blob/main/packages/agent/README.md) · [async-openai](https://github.com/64bit/async-openai)

协议实现与限制见上方 HTTP 协议；不支持供应商专有扩展协议或直接互读上游 session 文件。

## 子 Agent

pp 支持批量异步委托、持续追问、驻留恢复、结构化结果和可选 worktree 隔离。用 `/agents` 配置模型角色，`/tasks`（也可用 `⌥ + A / Alt + A`）打开 Agent Hub 查看和控制运行实例。TUI 输入框上沿的状态栏先显示金色的运行数，再显示灰色的子 Agent 会话总数。子 Agent 沿用父会话审批规则，并保留适用的项目指令。

完整配置、工具协议、权限与恢复行为见[子 Agent 使用说明](subagents.md)。
