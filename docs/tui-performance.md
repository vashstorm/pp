# TUI 性能优化验证

## 行为与配置

`~/.pp/agent/settings.yml` 支持以下配置，修改后重启生效：

```yaml
tui:
  max_fps: 60
```

`max_fps` 默认为 60，接受 60 到 120 的整数。已有配置若低于 60，请将其改为 60 或删除该项。通过 `/setting` 调整会立即生效。帧间隔包含绘制耗时，连续键入或终端绘制较慢时会降低刷新频率。输入回显优先，取消信号不等待绘制。退出时立即收尾，空闲且没有变化时不绘制。

TUI 合并同一目标、类型和轮次的相邻文本分片。助手正文、思考、推理摘要和 `/btw` 侧边问答均按字素平滑显示：
- **连续时间与亚帧节拍**：以物理时间（字素/秒）驱动小数累加器，按上游实际到达速率（50 ms 窗口的 EMA）与积压排空目标（约 `ceil(max_fps / 10)` 帧、~100 ms 窗口）自动平滑调节显示速率（加速快、减速慢）。在 60–120 FPS 下，低速流（如 25–50 字/秒的中文输出）也会按均匀亚帧间隔逐字唤醒显示，无增量间隙不画空帧；实时切换 `max_fps` 保持物理流速连续不跳变。
- **首字零延迟与前导空白附着**：新流首帧立即显示；若本帧计划片段全为空白（如代码缩进或连续空行），自动将最多 32 个前导空白字素与紧随其后的首个可见字素合并输出，避免缩进期间出现“无变化停顿帧”。
- **慢帧补帧与旁路保序**：遇到慢帧时只补回停顿前已排队的旧文字，不透支刚到达的新分片；`ContextUpdated`/`TodoStateUpdated`/`PlanProgressUpdated` 等旁路状态事件与独立流（主对话、Plan Review、`/btw`）互不强制冲刷。待显示内容超过 4 KiB 或正在取消时，当帧显示全部余文；工具参数预览不分帧拆字。

缓冲达到 64 KiB 或遇到完成等控制事件时立即提交。原生事件、会话日志和 CLI 输出不经过此显示缓冲。Markdown 内容变化时先尝试“仅重解析最后一个顶层块”的增量路径（见下文“流式 Markdown 增量解析”），只有无法证明前缀稳定的快照才整篇重解析，随后按语义块和宽度复用排版结果。

助手正文与思考输出在同一正文追加链、相同宽度下保留最近完成的 Markdown 快照作为前缀，新增文本在下一帧以纯文本尾部预览显示，不等待后台排版完成。已有前缀保持样式；尾部的 Markdown 标记可能短暂可见，后台完成后切换为排版结果。后台落后时，已完成的中间版本也可作为更新的前缀，尾部始终取最新正文。新分片立即撤销精确排版资格，只有最新版本能够提交原生历史；历史提交仍在终端输出成功后确认。正文整体替换或宽度变化时不复用不兼容快照。纯文本预览最多处理末尾 8192 字节，保留 UTF-8 边界、换行、空行与制表符；有兼容前缀而新增尾部超过限额时，用省略号标记预览中跳过的部分。

已排版的 Markdown 表格在后台处理新分片期间保持原样。流式表格末行立即以单行原文预览，超宽时显示末尾。收到换行或输出结束后再把它排进表格，半行更新期间保持已有列宽和视口高度。

向上滚动后，浏览位置按“条目索引＋条目内物理行”保存，上一帧几何信息独立于正在更新的布局。后台重排和前面条目的高度变化不会把浏览位置推走；临时预览过短时只裁切当前画面，不永久改写目标行。正文确实缩短且精确排版完成后才裁剪条目内锚点；用户主动滚动更新锚点，回到底部恢复跟随，会话重置清空锚点。首次预览切换为完整 Markdown、窗口改宽或 Markdown 语义重排允许合理的布局变化。

## 帧成本机制（本轮改动）

本节只描述机制与可重复验证的确定性断言，不引入新的本机数字；上文“本机测量”的数字来自既有基线，本轮未重新采集。上一轮执行环境禁止创建伪终端（`openpty: Operation not permitted`），`PP_TUI_PERF_ASSERT=1` 的 release PTY 断言与 `cli_agent` `tui::` 用例当时无法运行；作为替代，整帧拷贝、预览回退、输入框排版与状态栏字段的复用均有 `pp-tui-render`/`pp-tui-panels`/`pp-tui` 的确定性用例覆盖。本轮环境允许创建伪终端，相关 PTY 断言已按下文“第二轮改动与复测”重新运行。

- **整帧缓冲只保留一份**：`surface.rs` 的差分基线与主屏幕基线改为 `Arc<Buffer>`，普通帧的 `previous` 与 `main` 共享同一块内存；`App::draw_with_layout` 只在退出路径写 `normal_snapshot`，`paint_surface` 只在非退出帧保留一份整帧拷贝。此前普通帧每帧最多产生 4 次整帧克隆，现在固定为 2 次（一份交给差分基线，一份是帧本身的拷贝）。`cleaned`／`scrolled` 分支仍在需要时另行构造清理后的基线，语义未变。
- **输入框几何每帧只算一次**：`paint_surface` 先算 `App::main_layout`，原生批次与整帧绘制共用同一 `MainLayout`；`App::main_layout` 签名保持不变，仍可由测试直接调用。此前每帧会经 `input_rows` 把主输入框排版 3 次（布局一次、绘制一次、原生批次路径再一次）。
- **预览回退只复制续接行**：`EntryLayout` 改为“已排版前缀 `Option<Arc<EntryLayout>>` + 预览尾部 `Vec<LayoutLine>`”，按 `len()`／`iter()`／`get(i)` 读取；“续接末行”由 `EntryLayout::appended` 复制一次，其余前缀行跨帧共享 `Arc`。因此已进入原生历史的前缀行不会被预览改写，滚动锚点保持稳定。确定性断言：`render_worker::tests::layout_worker_append_preview_matches_markdown_for_word_wrap_indents_and_newlines` 用 `std::ptr::eq` 断言首行仍是同一块内存、末行被复制，并用 `Arc::ptr_eq` 断言无新增正文时整份布局直接复用。
- **排版背压**：`render_worker::Ticket` 记录 `in_flight`；上一任务未回写前不再排队新任务，流式增量只让 `version` 单调自增，回写后同一帧内补发最新版本。避免每个分片都排成一次全量重解析。
- **bash 尾部预览只生成尾部**：`tail_output` 从末尾逻辑行反向生成，攒满 `limit` 个屏幕行即停止，头部只统计行数（可打印 ASCII 且不超宽时走长度快路径），`[stderr]` 分隔后的着色与“N earlier lines, showing L of T”的计数口径保持不变；展开视图仍完整换行。
- **状态栏**：`title_field` 按字素增量累加列宽，不再为每个前缀重新度量整串；`metric_fields` 先按列宽预算决定保留哪些字段，最后只调用一次 `join_fields`（此前每降一级都重建整行并克隆全部 span）；`context_field` 由 `draw_input_status` 每帧构造一次后经 `statusline::Metrics` 传入。

## 第二轮改动与复测

### 流式 Markdown 增量解析

`MarkdownDocument::update(previous, source, streaming)` 仅在 `source` 严格以 `previous` 为前缀时走增量路径：
以旧文档最后一个顶层块起点为界，保留此前已稳定的块与对应 `CachedBlock`，只重解析该尾部块，因此 Setext 标题、
列表 tight/loose、未闭合代码围栏与增长中的表格始终留在可变尾部；`block_top_starts`、`table_tail_start` 与
`TailMeta.tail_source_start` 仍是完整正文的全局 UTF-8 字节偏移，顶层列表分组号按前缀已有最大编号续编。
以下任一情况回退既有的整篇 `parse_streaming`：非追加（取消、换消息、整体替换）、`streaming == false` 的终态、
空旧文档、旧文档带部分表格尾、尾部出现 `]:`，以及正文任意位置出现过 `]:`（引用定义可跨前缀与尾部互相绑定）。
稳定前缀只按索引复用 `CachedBlock`，不再逐块深比较；只有尾部块做语义比较。`layout_cached_with_meta`、代码高亮
缓存、后台在飞合并、预览 8 KiB 上限、主题／宽度失效与滚动锚点行为不变。

临时 `perf_probe_markdown_append`（已删除）：264,204 B 文档（段落含粗体／行内代码／链接、引用块、tight+嵌套列表、
Setext 标题、2 列表格、Rust 围栏，末尾为流式尾段）连续 200 次追加 20 B，只计时 `update`，release 三次取中位数：
**1.3209 s → 4.8147 ms（−99.64%）**。该数字只说明“整篇解析 + 稳定前缀逐块深比较”已被移除，不代表布局输出遍历消失。

### 原生历史行共享

`NativeState.retained` 与 `NativeBatch.rows` 统一为 `Arc<[Cell]>`（`transcript::NativeRow`）：新行只在从排版
buffer 转换时复制一次，`batch.next`、预览与 ACK 复用同一批行指针；`next_native_batch` 先判定本帧是否需要产出
批次，只有不处于“retained 溢出待输出”分支时才可提前返回 `None`，未产出批次的帧不再克隆提交状态。

临时 `perf_probe_native_batch`（已删除，3000 行恢复历史 + 500 次流式更新，160×40，release 三次中位数）：

| 路径 | 改动前 | 改动后 | 变化 |
| --- | ---: | ---: | ---: |
| 空闲帧 `next_native_batch` 返回 `None`（20,000 次） | 215.006 ms | 1.041 ms | −99.5% |
| 批次状态路径（1000 批次 + 1500 空调用） | 137.779 ms | 125.541 ms | −8.9% |
| 整帧管线（含排版、绘制、终端差分输出） | 787.038 ms | 778.392 ms | −1.1% |
| 终端输出 | 6,577,512 B | 6,577,512 B（同一 checksum） | 逐字节一致 |

即：20% 目标只在“本帧不产批次”的子路径上达成；批次状态路径与整帧管线未达 20%，整帧差异在同机噪声内。
保留改动的理由是它删除了确定性拷贝（每个 dirty 帧的提交状态克隆与行 `Vec` 复制），并非因为整帧 CPU 有可测收益。

### 真实 PTY 复测

`cli_agent` 的 `tui::` 用例在本轮环境全部通过（76 项，含恢复历史、流式正文与思考、改宽、滚动、取消与退出）。
`PP_TUI_PERF_ASSERT=1` 的 release 验收（harness 固定 100×30、60 FPS）：

| 指标 | 本次实测（protocol=response） | 本次实测（protocol=completion） | 既有基线 |
| --- | ---: | ---: | ---: |
| 输入 P95 | 29 ms（正文）／25 ms（代码思考） | 15／27 ms | 24–25 ms |
| `Esc` 取消 | 15 ms | 27 ms | 26–38 ms |

50 ms／100 ms 阈值全部通过；P95 最高 29 ms 比既有基线高 4 ms，本轮机器同时承载其他构建与测试，无法归因。
计划提到的 `streaming_frame_batches` 在当前测试集中已不存在，等价覆盖改用实际存在且已运行的
`tui::native_tui_resume_…`、`tui::tui_scrolled_stream_…`、`tui::streaming_cases::streaming_tui_both_protocols_…`
与 `tui::transcript_blocks_markdown_thinking_streams_styles_and_replays`。

另用一次性驱动脚本（已删除）在 160×48 真实 PTY 上跑 600 个 SSE 分片的混合正文与 Rust 围栏（回环 Chat
Completions provider、隔离 HOME、release 二进制）：进程 CPU 0.84–0.87 s、终端输出 844–910 KB，屏上可见
最后一个正文标记与代码块标记，无 panic、无错误行。该负载与上文 1500 分片基线不可比，只作为 160×48
真实终端覆盖证据，不作为前后对比。

## 第四轮改动与复测

本轮面向交互帧与流式预览消除了多项 $O(N)$ / $O(N^2)$ 热路径：

- **流式文件参数增量预览（`PreviewState`）**：`EntryBody::ArgumentsPreview` 在流式分片到达时增量维护已闭合键与尾部未闭合字符串的解码状态，`path()` 直接借用切片（`file_header` 与 `card/anatomy` 均复用），不再每分片／每帧重扫并整段 `partial_string` 解码。
- **折行行数与尾行计数（`count_wrapped_rows` / `apply_footer`）**：`tool_display::wrapped_rows` 委托 `transcript::count_wrapped_rows` 直接计数而不再分配临时 `Vec<Line>`；运行中 `Bash`/`Eval` 仅更新页脚时保留已缓存的 `self.layout`。
- **Markdown 增量代码块高亮上下文与缓存**：`MarkdownDocument::updated_tail` 在 `parse_streaming_from` 前注入稳定前缀已可高亮代码块数作为 `highlight::context_block` 偏移，避免第 1+ 块覆写第 0 块高亮缓存；`end_code` 合并制表符展开到单次字符串构造，省去两份中间 `Vec<String>`。
- **菜单绘制、事件去噪与表面缓冲**：`SelectionMenu::draw` 缓存最大标签宽度（仅在 `items_mut`/`with_label_suffixes` 失效）并只为可见窗口 `[offset..end]` 构造行；`App::handle_inner` 对不会响应悬停的 5 类浮层提前忽略 `MouseEventKind::Moved`；`Surface::paint_images` 延迟分配全屏空白基线并跨帧复用 `output_buf`（超 1 MiB 回缩）。

### 微基准与真实 PTY 复测

| 用例 / 探针 | 优化前 | 优化后 | 变化 |
| --- | ---: | ---: | ---: |
| `SelectionMenu::draw`（5,000 项 × 200 帧，release） | 468,750 µs | 44,910 µs | −90.4% |
| `tail_output`（20,000 行 × 10 次，release） | 948,226 µs | 111,988 µs | −88.2% |
| 流式 `write` `PreviewState`（64 KiB 按 64 B 分块 + `path` + `layout`，release） | 76,562 µs | 21,809 µs | −71.5% |
| `tui_runtime_responsiveness`（`protocol=response code=false`）`input_p95_ms` / `esc_ms` | 25 / 23 ms | 25 / 11 ms | Esc −52.2% |
| `tui_runtime_responsiveness`（`protocol=response code=true`）`input_p95_ms` / `esc_ms` | 25 / 25 ms | 24 / 12 ms | Esc −52.0% |

> 说明：微基准临时探针已在验证后移除；工作区全量 `nextest`（975 项）通过 972 项，仅有的 3 项失败均源于未推送的上游局部提交（`9bee522` 引入 `/setup` 导致 `setting_general_tabs_persist_revert_and_geometry` 命中两项、`605cde1`/`f6188a4` 引入工具卡片背景与色相调整导致 `tool_folding_omp_read_default_summary_resume_and_native_scrollback` 与 `transcript_blocks_diff_replace_edit_and_write_cards` 颜色断言失效）。

## 第五轮改动与复测

本轮面向 Surface 输出带宽、预折行绘制、文本折行、流式缓冲与高频面板做了系统优化（同机 release 中位数，详见 `docs/perf.md` 第 6 节）：

- **Surface 紧凑直写 ANSI 发射器**：`Surface::paint_images` 替代 `CrosstermBackend::draw`，按 `cell_display_width` 推进 `expected_cursor`（宽字符后不再每格发送 `MoveTo`），独立跟踪 `fg`/`bg`/modifier 并在图形转义 `\x1b`、VS16 `\u{FE0F}`、`ForcedWidth` 与行末重置状态；`diff_shifted_into` 与 `cell_display_width` 为单字节 ASCII 与常用框线符号增加快路径。
- **零分配折行与行渲染**：`transcript::wrap::visit_wrapped_rows` 补齐可打印 ASCII 切片与静态 tab 切片快路径；`Transcript::render_entry_layouts` 对预折行 `LayoutContent::Styled` 直接渲染跳过每行 `Vec<Span>` + `Paragraph` 分配；`classic::paint_chrome` 直接填充单元格替代 `"─".repeat(width)`。
- **Markdown、高亮、流式缓冲与异步排版**：`CachedBlock::Code` 增加 `Arc::ptr_eq` 短路；`highlight::grapheme_spans` 增加 ASCII 快路径并复用 `fed` 缓冲区；`StreamBuffer` 改为有界前缀 ASCII 检测；`render_worker` 改为队列空闲时预热 `SYNTAXES` 并引入无锁 `pending_jobs: AtomicUsize` 覆盖在飞任务；`image_terminal::detect` 在非 `tmux` 终端通过 `\x1b[5n` → `\x1b[0n` DSR 哨兵提前结束 40 ms 静默等待。
- **高频面板**：`files::entries` 改用零分配 ASCII 大小写不敏感匹配 + `select_nth_unstable_by`（20k 文件 `@` 搜索排序 **44.79 ms → 1.06 ms，−97.6%**）；`tree_layout::draw_tree` 使用 `partition_point` 二分视口裁剪；`context_panel::draw_grid` 直接按 `&Line` 逐行渲染零克隆；`tool_display::head` 惰性收集前 N 行。

| 用例 / 探针 | 优化前 | 优化后 | 变化 |
| --- | ---: | ---: | ---: |
| `Surface::paint_images` 160×48 CJK+代码 30 帧耗时 / 输出字节 | 4,272 µs / 627,978 B | 3,197 µs / 358,782 B | −25.2% / −42.9% |
| `transcript::wrap::visit_wrapped_rows`（5k 行 ASCII） | 6,303 µs | 1,137 µs | −82.0% |
| `MarkdownDocument` 增量排版 × 100 | 2,206 µs | 2,084 µs | −5.5% |
| `files::entries`（20k 文件 `@` 搜索排序） | 44,787 µs | 1,060 µs | −97.6% |
| `tui_runtime_responsiveness`（`protocol=response code=false`）`input_p95` / `esc` | 0 / 20 ms | 0 / 20 ms | 持平 |
| `tui_runtime_responsiveness`（`protocol=response code=true`）`input_p95` / `esc` | 0 / 38 ms | 0 / 23 ms | Esc −39.5% |

## 本机测量

使用 release 构建、160×48 PTY、隔离 HOME 和回环模拟模型服务。负载为 400 段含中文和样式的文本、100 行 Rust 代码，随后发送 1500 个分片，分片间隔约 2ms。优化前使用既有 33ms 刷新间隔，优化后设为 30 FPS；交替运行三组，取中位数。CPU 时间包含进程启动及取消收尾，输出量覆盖流式阶段及退出。

| 指标 | 优化前 | 优化后 | 变化 |
| --- | ---: | ---: | ---: |
| CPU 时间 | 1.3372s | 1.1299s | 降低约 15.5% |
| 终端输出字节 | 1,729,703 | 1,645,342 | 降低约 4.9% |

单独的确定性缓存用例以 100 个稳定段落加一个增长中的尾段为输入，更新 20 次；排除首次预热，完整排版需要构建 2020 个块，缓存路径构建 20 个块，每次输出均与完整排版逐行比较。

默认 60 FPS 的 release 双协议 PTY 验收覆盖普通文本、代码思考输出、ASCII、中文、emoji、粘贴和光标位置：输入 P95 为 24–25ms，Esc 取消为 26–38ms。通过 `PP_TUI_PERF_ASSERT=1` 显式启用 50ms／100ms 阈值，避免日常并行回归受主机负载影响。

这些结果来自本机模拟负载，不代表所有终端或供应商。

## 验证命令与边界

本轮新增的确定性断言：

```sh
cargo nextest run --locked -p pp-tui-render -E 'test(layout_worker_) | test(bash_card) | test(metric_fields)'
```

```sh
cargo nextest run --locked --workspace -E 'test(frame_clock) | test(stream_buffer) | test(markdown_block_cache) | test(layout_worker_)'
cargo nextest run --locked --workspace -E 'test(render_worker::) | test(transcript::) | test(surface::) | test(stream_buffer) | test(tui_runtime_responsiveness) | test(tui_scrolled_stream_) | test(native_tui_)'
PP_TUI_PERF_ASSERT=1 cargo nextest run --release --locked -p pp --test cli_agent tui_runtime_responsiveness --success-output immediate
cargo nextest run --locked --workspace
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

完整回归运行工作区默认档。`--profile quick` 只保留少量真实 PTY 冒烟用例，性能回归使用上面的定向命令。

上面每条筛选在运行前先以 `cargo nextest list --locked --workspace` 确认命中；零匹配不算通过。早期版本的 `streaming_frame_batches` 与 `context_field` 筛选已随测试重组失效，当前由
`tui::native_tui_resume_hides_cursor_until_history_rebuild_finishes_both_protocols`、
`tui::tui_scrolled_stream_assistant_keeps_history_and_input_both_protocols`、
`tui::streaming_cases::streaming_tui_both_protocols_live_colors_scroll_resize_and_bash` 与
`render_worker::tests::layout_worker_append_preview_matches_markdown_for_word_wrap_indents_and_newlines`
等用例覆盖。

第二轮实际运行的命令（`TMPDIR` 必须在工作树外，否则仓库自身的 `AGENTS.md` 会被当成项目指令）：

```sh
TMPDIR=/tmp cargo nextest run --locked --workspace --lib
TMPDIR=/tmp cargo nextest run --release --locked -p pp --test cli_agent -E 'test(native_tui_) | test(tui_scrolled_stream_) | test(streaming_tui_both_protocols) | test(transcript_blocks_markdown_thinking)'
TMPDIR=/tmp PP_TUI_PERF_ASSERT=1 cargo nextest run --release --locked -p pp --test cli_agent tui_runtime_responsiveness --success-output immediate
TMPDIR=/tmp cargo nextest run --locked --workspace
```

结果：当时 `-p pp-ui --lib` 361 项、release PTY 定向 4 项、`tui_runtime_responsiveness` 1 项、全量 `--workspace` 1180 项全部通过（`pp-ui` 已拆分为 `pp-tui-render`/`pp-tui-panels`/`pp-tui`；当前等价命令为 `cargo nextest run --locked --workspace --lib`）。当前仓库核对：全量 `TMPDIR=/tmp cargo nextest run --locked --workspace` 1149 项全部通过，`--profile quick` 782 项通过。
三次全量回归中有一次（第二轮编辑文档前）出现单项失败 `pp-runtime agent::plan_workflow::tests::reconcile_resume_cases::plan_missing_archive_continuation_and_restore_detach`：
该用例单独运行、`-p pp-runtime --lib` 连跑三次、`test(plan_)` 并行连跑三次以及随后两次全量运行都通过，未复现，也不能归因于本轮改动；
报告全量结果时以通过的两次为准，并把这次未复现的失败如实记录在此。

全量并行回归运行 1437 项（当时用例数），1436 项通过，`tui_menu_overlay_keeps_input_cursor_and_history_anchored` 失败；该用例随后单独串行通过，与持续输出用例组成的小集合并行运行也通过。尚未确定首次失败原因，不能将本轮验证表述为全量通过。全量之后新增的分块工作量对照用例已单独通过；最后的缓冲阈值调整也通过流式与 PTY 定向验证，未重复全量回归。`tui_menu_overlay_keeps_input_cursor_and_history_anchored` 已不在当前测试集中；当前全量核对为 1149/1149 通过。

滚动稳定性回归使用通道暂停后台排版，分别断言等待期间和完成后的正文、样式与锚点，并覆盖长消息、宽度变化、替换、取消与原生历史门禁。双协议 PTY 用例以默认 60 FPS 发送真实 SGR 滚轮、列表／代码块和连续正文／思考分片，比较固定历史区域的终端内容与样式，验证输入、回到底部及备用屏幕切换次数。这些自动检查不等同于真实终端渲染器的视觉验收，终端同步更新兼容性需要另行观察。

本次滚动修复的定向验证共 85 项通过（78 项单元测试、7 项 PTY 集成测试）；PTY 用例在获得本地回环监听权限后单独并行运行。Clippy 和格式检查通过，未重复全量回归。Ghostty 原生应用访问被工具安全策略拒绝，真实终端视觉验收尚未完成。
