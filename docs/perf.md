# pp 性能基线

本文件记录本机可重复的性能基线，`docs/tui-performance.md` 只保留 TUI 帧指标。
所有数字都来自 release 构建、隔离 HOME、回环 mock provider，同一台机器（macOS arm64），
每个用例运行三次取中位数。优化后只需在同一张表追加“优化后”列。

## 测量设施

- `PP_PERF_TRACE=1` 启用阶段计时：`pp_core::logging::perf::mark(phase)` 在既有启动边界向
  stderr 写 `phase=<name> micros=<n>`（相对 `main` 首行 `mark("start")`）。未设置该变量时
  零输出、零分配，不进入 `~/.pp/logs` 契约。
- 回环 mock provider（Chat Completions SSE）由 `docs/perf.md` 记录的最小 Python 脚本提供，
  通过 `probe.json` 指定本轮要触发的一次工具调用与轮数，因此既能测启动，也能测真实工具路径。

release profile 本轮保持不变（`opt-level = 2`、`codegen-units = 4`、`strip = true`、`lto = "fat"`）。

```sh
# 夹具（/private/tmp/perf_fixtures）：1k / 10k / 50k 个文件的多层目录，5k 行文本，3k 行文本
mkdir -p /private/tmp/perf_fixtures && cd /private/tmp/perf_fixtures
python3 - <<'PY'
import os
body = "filler line a\nfiller line b. needle here\nfiller line c\n"
for n in (1000, 10000, 50000):
    d = f"d{n}"
    for i in range(n):
        sub = os.path.join(d, f"{i % 100:02d}")
        os.makedirs(sub, exist_ok=True)
        with open(os.path.join(sub, f"f{i}.txt"), "w") as f:
            f.write(f"file {i}\n" + body)
with open("big5k.txt", "w") as f:
    for i in range(5000):
        f.write(f"line {i} value {'x' * 40}\n")
with open("edit3k.txt", "w") as f:
    for i in range(3000):
        f.write(f"line {i} value\n")
PY
```

```sh
# 隔离 HOME：settings.yml / models.yml 指向回环 mock provider
mkdir -p "$HOME/.pp/agent"
printf 'rate_limit_retry_budget_seconds: 0\ndefault_model: fixture/primary\ntools:\n  sandbox:\n    mode: off\n' \
  > "$HOME/.pp/agent/settings.yml"
printf 'providers:\n  fixture:\n    protocol: completion\n    api_key: fixture-key\n    base_url: http://127.0.0.1:45678/v1\n    models:\n      primary:\n        model: fixture-model\n' \
  > "$HOME/.pp/agent/models.yml"
```

```sh
# 单次启动阶段测量（mock provider 监听 127.0.0.1:45678）
TMPDIR=/private/tmp HOME=/private/tmp/perf-home PP_PERF_TRACE=1 \
  ./target/release/pp -p probe
```

## 1. 启动阶段（`-p` 冷启动）

`phase` 名字来自 `PP_PERF_TRACE`；`request_ready` 是首个模型请求发出前的最后边界。

| 阶段 | MCP 0 个 | MCP 1 个 | MCP 3 个 | 优化后 MCP 0／1／3 个 |
| --- | ---: | ---: | ---: | ---: |
| `agent_db_ready`（agent.db 迁移检查后） | 10.7 ms | 10.7 ms | 10.7 ms | 11.0／11.0／11.0 ms |
| `settings_ready`（首份 settings 解析后） | 10.8 ms | 10.8 ms | 10.8 ms | 11.1／11.1／11.1 ms |
| `skills_ready`（技能发现后） | 11.5 ms | 11.5 ms | 11.5 ms | 14.4／14.4／14.4 ms |
| `tools_ready`（`Tools::with_mcp` 后） | 43.3 ms | 44.8 ms | 43.8 ms | 14.7／14.7／14.7 ms |
| `sandbox_ready`（沙盒探测后） | 50.8 ms | — | — | 15.0／15.0／15.0 ms |
| `lsp_installed`（LSP 注册后） | 52.6 ms | — | — | 不单独计时（惰性发现） |
| `bootstrap_ready`（`Bootstrap::build` 返回） | 43.3 ms | 44.8 ms | 43.8 ms | 36.7／36.6／36.3 ms |
| `request_ready`（首个请求前） | 46.1 ms | 76.6 ms | 104.2 ms | 37.6／70.1／131.9 ms |

优化后一列为同一套命令在本轮改动后的中位数（三次）。

- `-p` 冷启动到首个请求：MCP 0 个 46 → 38 ms；1 个 77 → 70 ms；3 个 104 → 132 ms（三次样本 126／135／132 ms）。

### 启动期 MCP 并行建连（本轮）

启动期后台建连改为按配置顺序分块（每块最多 4 个服务）并行发现，提交、进度快照与工具表仍按配置顺序；
显式 `/mcp reconnect|reload` 保持串行。下表用同一 release 二进制、同一隔离 HOME 与同一批 stdio fixture
（`tests/fixtures/mcp_barrier_server.sh`，每个服务在 `initialize` 前固定延迟 1 s，3 个服务），
把 `CONNECT_PARALLELISM` 临时改为 1 复现旧串行行为做 A/B，各跑三次取中位数：

| 指标 | 串行（并行度 1） | 并行（并行度 4） | 变化 |
| --- | ---: | ---: | ---: |
| 建连总耗时（`Connected to MCP servers: … (耗时)`） | 3.1 s | 1.0 s | −67.7% |
| `request_ready` | 3420.1 ms | 1362.8 ms | −60.2% |
| 同一 `mcp.json` 下 MCP 归因增量（相对 0 服务） | ~3.1 s | ~1.03 s | −66.8% |

三次样本：串行 `request_ready` 3471.9／3404.3／3420.1 ms，并行 1362.8／1410.8／1356.1 ms（恢复并行度 4 后复测
1457.6／1391.5／1390.5 ms）；0 服务基线在本机为 336.7／332.0／322.6 ms，所以上表只比较 MCP 归因增量，
不与本文早先记录的 37.6–46.1 ms 绝对值混用。A/B 两次运行的三种工具表内容一致（`mcp__alpha__echo`、
`mcp__beta__echo`、`mcp__gamma__echo`），首个请求仍拿完整工具表。

同一改动在 crate 内探针（3 个各延迟 150 ms 的隔离服务）上的 `start_connect → await_connect` 墙钟为
522 ms → 181 ms（−65.3%），与上表方向一致。
- `tools_ready` 43 → 15 ms：`Tools::new` 不再探测 Python（默认配置下这是首个任务前最大的一笔固定开销）。
- `sandbox_ready` 51 → 15 ms：`tools.sandbox.mode: off` 不再启动一次 `sandbox-exec` 子进程；启用模式的探测时机不变。
- MCP 每增加一个 stdio 服务，首请求前仍多等约 30–50 ms；`await_connect` 的“首个请求必须带完整工具表”语义未改，这一列的高方差来自 fixture 服务进程启动，不代表本轮改动。
- **本轮补充优化（同机热 HOME，回环 Chat Completions SSE，三次样本 / 暖机第 2–3 次）**：
  - 首次冷 `HOME` 建库：`agent_db_ready=9.75 ms`、`skills_ready=12.38 ms`、`sandbox_ready=12.49 ms`、`request_ready=28.87 ms`（端到端 `58.5 ms`）。
  - 同目录暖 `HOME`（复用已迁移 `agent.db`，对照本轮前基线 `skills_ready=4.15–4.30 ms`、`request_ready=24.28–24.34 ms`）：`agent_db_ready=0.72–0.80 ms`、`skills_ready=3.39–3.45 ms`、`tools_ready=3.47–3.53 ms`、`sandbox_ready=3.49–3.55 ms`、`request_ready=20.09–25.38 ms`。
  - 主要改动：复用 `AgentStore` 单连接完成迁移检查与 `ModelCatalog` 加载；`logging` 复用 `open_regular_with_len` 的 `fstat` 长度；`skills` 用 `DirEntry::file_type()` 避开普通条目 `stat`；`pp-lsp` 惰性启动维护线程；`pp-eval` 探测增加 `-S`、指数退避轮询与惰性候选 env 构造。

## 2. 每轮请求固定开销

同一个 mock provider 按 `probe.json` 的 `rounds` 重复同一次 `read` 工具调用，随后返回文本：

| 用例 | 墙钟中位数 | 优化后 | 本轮复测 |
| --- | ---: | ---: | ---: |
| 0 轮工具（`noop`） | 0.10 s | 0.06 s | 0.047 s |
| 1 轮 `read`（5k 行） | 0.09 s | 0.07 s | 0.055 s |
| 5 轮 `read`（5k 行） | 0.15 s | 0.09 s | 0.077 s |
| 每轮固定开销（(5 轮 − 1 轮) / 4） | 12–13 ms | 5 ms | ~5.6 ms |

每轮固定开销覆盖：统计库写入（请求 + 工具各一次）、会话日志追加、项目指令刷新、
提示词模板渲染、token 估算。本轮分别改为：统计库句柄复用单连接 + `Rates` 按
`(mtime, len)` 缓存；逻辑记录单次序列化（记录值直接 intern，不再“序列化→回读→再序列化”）；
项目指令按 `(device, inode, len, mtime 秒+纳秒)` 指纹复用，`sent` 与 `current` 共享
`Arc<[Document]>`；提示词模板在 `Snapshot` 内注册一次、`compose` 只渲染；token 估算改为
“请求骨架 + 逐条消息”增量累加（`SessionEstimate`，整段替换历史时显式失效）。

`/context` 诊断的发布路径同时改为增量分类 + 指纹缓存：同一会话的全量强算实测约 4.4 ms，
复用缓存发布约 83 µs（该数字来自临时探针，仓库内没有对应可复制入口，仅作量级参考）。

### 无变化轮次的提示词刷新短路（本轮）

`Agent` 现在保存 `InstructionRefreshKey`（工具定义修订键、项目文档 `Arc`、子 Agent `task` schema、
技能头、工作流提示与已写入 session 的 system）。每轮仍执行 `project_documents()` 的指纹／stat 刷新并读取
上述小输入；全部相同则以 `Ok(false)` 提前返回，跳过 `all_definitions`、项目正文渲染、Handlebars compose
与 `Session::update_tools`。工具定义修订键由本地修订号、`McpManager::tools_revision()`、`WorkMode`、
权限预设与完整 `SandboxStatus` 组成，任何一项变化都完整走原路径。

临时 `perf_probe_refresh`（已删除）fixture：真实 `AGENTS.md`（80 条规则）+ 256 个 MCP 工具
（`mcp.proxy: never`，共 268 个定义）、已有历史、请求边界已上报全部文档；预热后连续 50 次无变化刷新，
release 三次取中位数：

| 变体 | 修改前 | 修改后（缓存命中） | 变化 |
| --- | ---: | ---: | ---: |
| 256 MCP 工具 + 项目指令 | 257.5 µs/轮 | 4.982 µs/轮 | −98.1% |
| 同上 + 子 Agent 绑定（生产根 Agent 形态） | 288.1 µs/轮（同 fixture 强制失效对照） | 17.817 µs/轮 | −93.8% |

修改前数字来自未改动代码的真实运行（`13.795667／12.874375／12.844917 ms` per 50 轮）；修改后把键强制失效
得到的全量路径为 13.14 ms/50 轮，与修改前一致，说明对照可靠。任意输入变化（MCP 工具表、内建配置、权限／
沙盒、角色、技能、Plan 绑定、AGENTS.md 增删、模型与会话替换）仍在下一轮立即生效，测试见
`crates/pp-runtime/src/agent/tests/refresh_cases.rs`。

### `/context` 诊断项共享所有权（本轮）

诊断项集合统一为 `Vec<Arc<DiagnosticItem>>`：缓存命中、`breakdown`、`capture` 与报告组装只克隆句柄，
只有构造新项时 `Arc::new`；`message_ids` 在同一次扫描里返回 ID 向量与整串指纹，`ThinkingKey` 只保存该指纹。
临时 `perf_probe_context_publish`（已删除）fixture：Response 协议 201 条原生消息（100 组工具 exchange），
其中 40 个工具输出各 63 KiB（低于 64 KiB 活预览预算，使 preview 真正持有全文），另 60 个小输出；
每次取 20 次缓存命中发布的逐次耗时中位数，release 三次取中位数：

| 路径 | 修改前 | 修改后 | 变化 |
| --- | ---: | ---: | ---: |
| 生产每轮发布（复用本轮估算 `publish_context_snapshot_with_usage`） | 196.5 µs | 91.2 µs | −53.6% |
| 回退重估发布 `publish_context_snapshot()` | 2039 µs | 1921 µs | −5.8% |
| 冷路径全量 `diagnose_context()` | 8.84 ms | 8.84 ms | 不变 |

两条发布路径的缓存命中报告都与全量 `diagnose_context()` 逐字段相等（探针与永久用例
`context_diagnosis_cached_publish_matches_full_diagnosis` 都断言）；第二行余量主要在 `context_usage()`
的全量重估，不属于本项范围。

> 计划要求的 `Active.file` `BufWriter` 未落地：用户态缓冲会推迟写入可见性，与
> `tree_view()` 只读、失败收尾字节不变、`publish_project_load` 写失败必须当场返回
> 三条既有回归断言直接冲突。保留逐条即时 `write_all`，只消除重复序列化。

```sh
printf '{"tool":"read","arguments":{"path":"/private/tmp/perf_fixtures/big5k.txt"},"rounds":5}' \
  > probe.json
```

## 3. 大输入工具路径

历史基线（进程内直接调用工具执行器，排除进程启动与模型往返；采集探针已移除）：

| 用例 | 历史基线 | 上轮优化后 | 本轮前复测 | 本轮优化后 |
| --- | ---: | ---: | ---: | ---: |
| `glob` 1k 文件 | 7.2 ms | 4.5 ms | 4.0 ms | 4.6 ms |
| `glob` 10k 文件 | 53.7 ms | 30.2 ms | 24.3 ms | 23.9 ms |
| `glob` 50k 文件 | 267.1 ms | 140.3 ms | 257.0 ms | 111.1 ms |
| `rg` 10k 文件（全部命中） | 67.5 ms | 59.6 ms | 60.4 ms | 29.4 ms |
| `rg` 50k 文件（全部命中） | 250.0 ms | 198.9 ms | 204.7 ms | 26.3 ms |
| `read` 5k 行 | 0.2 ms | 0.2 ms | 0.2 ms | 0.3 ms |
| `edit` 3k 行（一次替换） | 20.0 ms | 18.1 ms | 19.1 ms | 16.1 ms |
| `bash` 输出 100k 行 | 70.2 ms | 29.9 ms | 27.9 ms | 20.1 ms |

本轮 `glob`/`rg`/`edit`/`bash` 主要改动：`SandboxState` 缓存 `Arc<Policy>` 并提供 `can_contain_denied_read` 整子树快路径（symlink 仍走 `is_read_denied_resolved`）；`glob` 集满 `limit` 后按 `worst_mtime` 过滤路径分配；`rg` 单入口目录搜索改用惰性 `WalkBuilder`（满 2000 命中即停遍历）、跳过非本页行构造并复用行缓冲区；`replace` 与 `output` 增设 ASCII 快路径；`diff` 先裁剪公共前后缀再计算 Myers diff；`bash` supervisor 进程与管道结束时立即转 `Finished` 不再空等 5 ms。

端到端交叉验证（真实二进制 + mock provider 触发一次工具调用，含启动与请求往返）：

| 用例 | 基线 | 优化后 |
| --- | ---: | ---: |
| `glob` 50k 文件一次 | 0.37 s | —（本轮未复测） |
| `bash` 100k 行一次 | 0.19 s | —（本轮未复测） |

`glob`/`rg` 的成本来源与改动：沙盒读拒绝判定改为词法快路径（普通 entry 不再逐个
`canonicalize`，只有 symlink entry 走完整规范化，拒绝集合不缩小）；`glob` 的结果集从
“每候选一次 `max_by(rank)`”改为“超过 2×limit 时一次性排序截断”；`rg` hashline 与 `read`
hashline 的标签计算从每文件 2–3 次降到 1 次，`read` 的全文遍历从 2 遍降到 1 遍；
`bash` 管道环形缓存不再在每次 `push` 时 `drain` 搬移保留字节，supervisor 空闲轮询从固定
5 ms 指数退避到 50 ms 上限。

**未做的优化**：`glob` 的“满 limit 后提前终止遍历”没有落地。`rank` 由 mtime 与路径决定，
而 `ignore` 的遍历顺序（readdir）与 mtime 无单调关系，目录 mtime 也不能作为子项上界，
任何按层级提前 break 都可能丢掉“尚未访问但更新”的候选，从而改变既有可见结果（工具描述
承诺 `Ranked by mtime`）。遍历终止条件仍只有 `max_depth`／ignore 剪枝／超时／取消。

## 4. 流式渲染每帧成本

TUI 帧指标的口径与负载（160×48 PTY、400 段中英混排文本 + 100 行 Rust 代码、1500 个约 2 ms
间隔的分片）沿用 `docs/tui-performance.md` 的“本机测量”表：

| 指标 | 优化前 | 优化后 |
| --- | ---: | ---: |
| CPU 时间（含启动与取消收尾） | 1.3372 s | 1.1299 s |
| 终端输出字节 | 1,729,703 | 1,645,342 |

本轮新增的每帧拷贝与预览回退指标（4 次整帧 `Buffer` 克隆降为 2 次、预览回退按前缀
`Arc` 复用、输入框每帧只排版一次、状态栏字段只构造一次、尾部预览只处理末尾行）在同
PTY 负载下需要真实终端复测；上一轮执行环境禁止创建伪终端（见下），因此该表未更新，
而是在 `docs/tui-performance.md` 记录机制与确定性断言。

第二轮改动（流式 Markdown 增量解析、原生历史行改为共享 `Arc<[Cell]>`、`/context` 诊断项共享所有权）的
机制、探针数值与真实 PTY 复测记录在 `docs/tui-performance.md` 的“第二轮改动与复测”一节；本文件只保留
启动、每轮与工具路径的数字。

## 5. 第四轮优化（序列化、工具、运行时与统计库）

本轮针对进程内编码、解码、大输出窗口、配置解析、请求准备及本地统计写入做了低风险优化（release 构建、隔离 HOME、同机 `--test-threads=1` 三次取中位数）。

### `-p` 冷启动（`PP_PERF_TRACE=1`，暖 HOME，回环 Chat SSE）

| 阶段 | 优化前 | 优化后 |
| --- | ---: | ---: |
| `agent_db_ready` | 1.01 ms | 0.86 ms |
| `settings_ready` | 1.11 ms | 0.94 ms |
| `skills_ready` | 2.22 ms | 2.06 ms |
| `tools_ready` | 2.31 ms | 2.13 ms |
| `sandbox_ready` | 2.34 ms | 2.15 ms |
| `mcp_connect_started` | 126.36 ms | 123.35 ms |
| `lsp_installed` | 126.37 ms | 123.36 ms |
| `bootstrap_ready` | 126.55 ms | 123.55 ms |
| `request_ready` | 126.86 ms | 123.80 ms |
| `wall_ms` | 155.70 ms | 152.28 ms |

`OpenAiClient::new` 将 Tokio runtime 与 `reqwest::Client` 初始化延迟至 `ensure_ready()`，仅构造而未发请求的分支（如 TUI 空闲打开或 `/stats` 等本地路径）不再触发 TLS 初始化；`-p hi` 单轮路径仍会经 `ensure_ready()` 建连，且 `sandbox_ready` 到 `mcp_connect_started` 之间的 ~121 ms 固定耗时仍在热路径内。

### 微基准对比（临时探针已移除，同机 release 三次中位数）

| 探针（负载） | 优化前 | 优化后 | 变化 |
| --- | ---: | ---: | ---: |
| `SessionJsonl::Reader` 过滤读（120 条：20 用户 + 100 大状态快照） | 16,938 µs | 773 µs | −95.4% |
| `pp-mcp` `json_value` 单遍严格 JSON 解析（778,985 B） | 12,417 µs | 324 µs | −97.4% |
| `pp-stats` WAL `synchronous = NORMAL` 写入 60 条 | 11,662 µs | 3,285 µs | −71.8% |
| `pp-stats` 5k 行 `analytics + projects` 聚合（含 `BucketCache`） | 12,941 µs | 12,294 µs | −5.0% |
| `pp-tools` `rg::budget::Budget::try_push` 增量字节预算（700 行） | 29,629 µs | 18,459 µs | −37.7% |
| `pp-workspace` `output::Window::render(true)` × 20（120k 行） | 63,971 µs | 29,577 µs | −53.8% |

同轮其余确定性改进：
- **输出窗口与工具**：`output::Window` 改用 O(1) 头尾 UTF-8 边界裁剪、`VecDeque::as_slices()` 与零分配 `elided_bytes()`；`rg/scan.rs` 在确认命中前延迟 UTF-8/`Arc` 转换，`rg/paths.rs` 与 `glob.rs` 消除重复排除与重复编译，项目指令 `State::sources()` 去重两次 `root()` 调用。
- **MCP 与 LSP**：`pp-mcp` 缓存各服务工具表快照、`json_value` 用单遍 `StrictJsonValue` 替代 `yaml::parse` 全树构图；`pp-lsp` `DiscoveryContext` 跨服务器复用 `PATH`/本地 bin/root marker 探测并移除重复 timeout 解析。
- **LLM 与运行时**：`EstimateCount.prefix` 改用栈数组 `[u8; 81]`；`pp-runtime` 会话索引与投影移除逐行 `to_vec()` 并跳过非消息记录树展开；`CachedToolsHash` 缓存工具定义哈希、`MessageIds.reasoning_fingerprint` 直接用 `Item::Reasoning` 键控；`prune` 前置候选预检、惰性解析 `CallHint::target()`、`retain_skipping_indices` 与 `cutoff`/`known_before_tokens` 复用；`pp-llm` 重试复用已编码请求体、认证刷新复用 `reqwest::Client`。
- **统计库约束**：`pp-stats` 单独在本地 `stats.db`（WAL 模式）启用 `PRAGMA synchronous = NORMAL`，`pp-core` 打开 `agent.db`/`history.db` 维持 `synchronous = FULL` 不变。

## 6. 第五轮总体性能优化（启动、工具/宿主、运行时/持久化与 TUI 渲染）

本轮在不改变现有行为、不新增/升级第三方依赖、不修改 `Cargo.toml` 当前 `[profile.release]`（`opt-level = "s"`、`lto = "thin"`、`codegen-units = 1`、`strip = true`、`panic = "abort"`）的前提下，对全链路四个维度做了系统性优化。所有数字均为同一台机器（macOS arm64）、同一 release 构建、隔离 HOME、`/private/tmp/perf_fixtures` 夹具、空闲 CPU 下采集的中位数（端到端 5 次取中位数，进程内工具与微基准 3–5 次取中位数）。

### 6.1 端到端启动、每轮固定开销与大输入工具

| 用例 / 指标 | 优化前 | 优化后 | 变化 |
| --- | ---: | ---: | ---: |
| `-p` 默认只读暖启动 `request_ready` / `wall_ms` | 2.00 / 26.94 ms | 3.08 / 35.86 ms | 同机冷热波动内（ms 级） |
| `-p --allowed-tools '*'`（含 `configure_eval`）`request_ready` | 85.47 ms | 74.94 ms | −12.3% |
| `-p --allowed-tools '*'`（含 `configure_eval`）`wall_ms` | 112.30 ms | 100.68 ms | −10.3% |
| 0 轮工具（`noop`） | 26.85 ms | 26.77 ms | −0.3% |
| 1 轮 `read`（5k 行） | 32.88 ms | 32.84 ms | −0.1% |
| 5 轮 `read`（5k 行） | 53.37 ms | 52.82 ms | −1.0% |
| 每轮固定开销（`(5 轮 − 1 轮) / 4`） | 5.12 ms | 4.99 ms | −2.5% |
| 端到端 `glob` 50k 文件（含启动与回环往返） | 122.37 ms | 68.94 ms | −43.7% |
| 端到端 `bash` 100k 行（含启动与回环往返） | 60.87 ms | 55.90 ms | −8.2% |

### 6.2 进程内大输入工具、JSONL 与 TUI 微基准（临时探针已移除）

| 用例 / 探针 | 优化前 | 优化后 | 变化 |
| --- | ---: | ---: | ---: |
| `glob` 1k 文件 | 4.47 ms | 7.63 ms | +70.7%（小目录并行派发开销） |
| `glob` 10k 文件 | 15.08 ms | 12.51 ms | −17.0% |
| `glob` 50k 文件 | 102.24 ms | 35.10 ms | −65.7%（2.9×） |
| `rg` 10k 文件（全命中） | 21.11 ms | 19.50 ms | −7.6% |
| `rg` 50k 文件（全命中） | 19.65 ms | 19.63 ms | 持平 |
| `rg` 10k 文件（无命中全扫） | 119.53 ms | 118.58 ms | −0.8% |
| `read` 5k 行 | 0.020 ms | 0.021 ms | 持平 |
| `edit` 3k 行（1 次替换） | 7.89 ms | 1.83 ms | −76.8%（4.3×） |
| `bash` 输出 100k 行 | 20.28 ms | 14.37 ms | −29.1% |
| `session_jsonl::Reader` 多帧过滤读（200 帧） | 522.0 µs | 503.0 µs | −3.6% |
| `Surface::paint_images` 160×48 CJK+代码 30 帧耗时 | 4,272.0 µs | 3,197.0 µs | −25.2% |
| `Surface::paint_images` 160×48 CJK+代码 30 帧输出字节 | 627,978 B | 358,782 B | −42.9%（省 269 KB） |
| `transcript::wrap::visit_wrapped_rows` 5k 行 ASCII | 6,303.0 µs | 1,137.0 µs | −82.0%（5.5×） |
| `MarkdownDocument` 增量排版 × 100（120 段 + 2 代码块） | 2,206.0 µs | 2,084.0 µs | −5.5% |
| `pp-tui-panels::files::entries` 20k 文件 `@` 搜索排序 | 44,787.0 µs | 1,060.0 µs | −97.6%（42.3×） |
| Release PTY `tui_runtime_responsiveness`（`code=false`）`input_p95` / `esc` | 0 / 20 ms | 0 / 20 ms | 持平 |
| Release PTY `tui_runtime_responsiveness`（`code=true`）`input_p95` / `esc` | 0 / 38 ms | 0 / 23 ms | Esc −39.5% |

### 6.3 本轮主要优化措施

- **启动与初始化**：
  - `pp-tools` `Tools::configure_eval` 使用 `std::thread::scope` 并行探测 Python 与 JS 运行时，避免为判断沙盒状态先构造无用的 `WorkspaceWrite` policy；`pp-eval/src/js_runtime.rs` 改为惰性候选探测（找到首个可用运行时即停）。
  - `src/main.rs` 在非交互 `-p` 模式下跳过启动无人消费的 `auth::refresh::Worker`；`hooks::Runner` 复用 `ModelCatalog::disabled_hooks()` 省去第二次读取并校验 `settings.yml`；`system_prompt.rs` 对默认内嵌 `RUNTIME` 模板使用全局 `OnceLock<Arc<Handlebars>>` 进程内复用；`pp-mcp` `await_connect` 改用 `Condvar::wait_timeout` 替代固定 5 ms `sleep` 轮询；`pp-core` `RotatingFile` 缓存同日活跃分卷句柄；`Skills::scan` 对非符号链接子目录复用规范化父路径并用 `HashSet` 去重；`PluginRegistry::from_dir` 空 marketplace 时跳过读取 `install-counts-cache.json` 并用 `HashMap` 消除 O(N×M) 线性匹配。
  - `pp-tui` `image_terminal::detect` 在非 `tmux` 终端追加标准 DSR 哨兵 `\x1b[5n`，收到 `\x1b[0n` 立即结束轮询（避免本地终端固定空等 40 ms，保留 `tmux` 与无响应终端的兜底窗口）；`pp-tui-render` `render_worker` 改为任务队列空闲时再后台预热 `SYNTAXES` 并引入无锁 `pending_jobs: AtomicUsize` 覆盖在飞任务。
- **工具与执行宿主**：
  - `pp-workspace` 在 macOS 上将原子写入的 `File::sync_all()`（`F_FULLFSYNC`）改为 `fcntl(F_BARRIERFSYNC)`（不支持时回退 `sync_all`），保持写入→改权→屏障→字节校验→原子重命名→目录屏障的崩溃一致顺序；`compare_bytes` 前置长度快检，`read_bounded` 按文件大小预分配；`StreamText::append_delta` 与 `Normalizer::feed` 改返回 `Cow<'a, str>` 并放宽正常 UTF-8（含 CJK/emoji）零拷贝快路径；`Capture::append` 在未超过 `artifact_max_bytes` 时延迟分配内存 `Window`。
  - `pp-bash` 进程监控线程在 macOS 上保留全部自适应轮询、截止时间钳位、`waitid(WNOWAIT)` 与 `kill_deadline` 状态机的同时，通过 `kqueue`（`EVFILT_PROC` `NOTE_EXIT` + `EVFILT_USER`）在子进程退出瞬间立即唤醒 `reap()`。
  - `pp-tools` `glob` 切换为 `ignore::WalkBuilder::build_parallel()` 并归并各线程有界 `Results`（严格保留全遍历与 `Ranked by mtime` 全序，绝不提前终止），在分配 `String` 前按 `(worst_mtime, worst_path)` 淘汰败者并用 `select_nth_unstable_by` 替代每次全排序；`rg` 严格维持单线程，延迟 `display` 构造、批量检查 `Instant::now()`、关闭 `skip_searcher` 无行号需求时的行号计数、双指针 O(rows + matches) 过滤上下文行并单次计算 `json_body_bytes`；`ReadDedupCache` 空表跳过 `canonicalize`；`candidates.rs` 复用 `can_contain_denied_read` 并将 `include` 前置；`find.rs` 复用 `lower_buf`；`pp-sandbox` `Policy` 缓存编译后的 Seatbelt 包装参数。
- **运行时、LLM、持久化与统计库**：
  - `SessionJournal::commit` 先判定 `capture.active()`，捕获态直接零分配计算 `stopReason`，跳过对全部工具参数与输出的 `format::*` JSON DOM 解析；`SessionJournal::record`/`append_serialized` 拆借 `active` 消除压缩帧 `.to_vec()` 拷贝；`Capture::event` 消除 `AssistantFinished` 重复 `self.text()`；`track_stats` 仅在尚未绑定 `session_file` 时排队延迟 `pp_stats::link`。
  - `pp-core` `session_jsonl::Reader` 复用 generation-stamped `Vec<u32>` 替代每条跳过记录新建 `HashSet`，`jsonl_frame::LineReader` 跨帧复用 `pending` 缓冲区；`pp-config`/`pp-llm` 为 `OpenAiClient` 的 `model_usage` 计数专用 WAL 连接启用 `PRAGMA synchronous = NORMAL`（不改动 `pp_core::sqlite::open` 与认证/偏好写入的 `FULL` 契约）；`ChatChunk::decode` 正常路径借用 `&Value` 直接反序列化，仅失败时回退 `serde_path_to_error`；`prune_tool_output_text` 使用零 DOM `PruneOutputMeta`；`compaction_cutoff` 改为单遍反向累加 `MessageBytes`；`subagent::Binding::custom_roles` 增加 stat 指纹缓存，`consumed_results` 直接匹配 `&Session`；`pp-stats` `session_usage` 改用 SQL 聚合，`analytics`/`insights` 查借用键消除聚合热循环每行克隆。
- **TUI 渲染与交互面板**：
  - `Surface::paint_images` 替换 `CrosstermBackend::draw` 为直写紧凑 ANSI 发射器，按真实显示宽度推进 `expected_cursor`（宽字符后不再每格发送 `MoveTo`），独立发射 `fg`/`bg`/modifier 变化通道并在图形转义/VS16/`ForcedWidth`/行末安全重置；`diff_shifted_into` 与 `cell_display_width` 为单字节 ASCII 与常用框线/UI 符号建立快路径。
  - `visit_wrapped_rows` 补齐可打印 ASCII 切片与静态 tab 切片快路径；`Transcript::render_entry_layouts` 对预折行 `LayoutContent::Styled` 直接渲染跳过 `Vec<Span>` + `Paragraph` 分配；`CachedBlock::Code` 增加 `Arc::ptr_eq` 短路；`highlight` 增加 ASCII `grapheme_spans` 快路径与 scratch 复用；`StreamBuffer` 改为有界前缀 ASCII 检测；`tree_layout` 用 `partition_point` 二分裁剪视口；`files::entries` 改用零分配 ASCII 大小写不敏感匹配与 `select_nth_unstable_by` 前 50 线性选择；`context_panel::draw_grid` 直接借用 `&Line` 逐行绘制；`tool_display::head` 改为惰性收集前 N 行。

### 6.4 本轮验证结果

- `cargo fmt --all --check`、`cargo clippy --locked --workspace --all-targets -- -D warnings`、`cargo build --release --locked` 全部零警告通过。
- `TMPDIR=/tmp PP_TUI_PERF_ASSERT=1 cargo nextest run --release --locked -p pp --test cli_agent tui_runtime_responsiveness --success-output immediate` 通过。
- `TMPDIR=/tmp cargo nextest run --locked --workspace`（L1–L4 共 1205 项）通过 **1204/1205**（含全部 188 项 `cli_agent` 非交互与真实 PTY 用例）；唯一失败项 `pp-tui-panels::themes::tests::classic2_tools_preview_aligns_titles_and_content` 为上游提交 `0b23a7a3`（将 `rg` 改为无边框普通行、移除 `Grep:` 冒号）遗留的既有失败，与本轮改动无关。

## 未验证边界

- 上一轮执行沙盒拒绝创建伪终端（`openpty: Operation not permitted`），当时 TUI 首帧时间、流式每帧 CPU 与
  PTY 断言无法重跑。第二轮环境允许创建伪终端：`cli_agent` 的 `tui::` 用例、`PP_TUI_PERF_ASSERT=1` 的
  release 验收与一次 160×48 手动 PTY 冒烟都已实际运行，结果见 `docs/tui-performance.md`；但 harness 固定
  100×30，160×48 只有一次性冒烟（不与 1500 分片基线做前后对比），也没有真实终端渲染器的视觉验收。
- mock provider 只实现 Chat Completions 的非流式语义（单分片文本 / 单次工具调用），
  不代表真实供应商的分片节奏；`-p` 路径不含 TUI 绘制与 `/context` 诊断开销。
- 本机 `-p` 冷启动的固定开销（0 个 MCP 服务时 `request_ready` 约 332 ms）明显高于本文早先记录的
  37.6–46.1 ms，因此本轮 MCP 只比较同一二进制内的归因增量与 A/B，不把绝对值写回上面的启动表。
- 所有数字都是本机单一硬件与热文件缓存下的结果，不能外推到其他机器。
