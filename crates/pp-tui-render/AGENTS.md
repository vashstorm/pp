# pp-tui-render Development Guidelines

For general conventions, see the [workspace root guidelines](../../AGENTS.md); run all commands below from the workspace root.

## Responsibilities & Dependencies

TUI rendering foundation and terminal surface layer: palettes and thread-local active appearance state, Markdown/syntax highlighting and table layout, tool cards and streaming argument previews, Transcript physical line layout and native scrollback, diff and LSP card projections, background layout worker, terminal surface and PTY `input_shim`, external editor resolution/suspension, selection menus, statusline, key-hint rendering, and input box line-height measurement. Depends on `pp-core`, `pp-config`, `pp-workspace`, `pp-tools`, and `pp-runtime`; must not depend on `pp-cli`, `pp-tui-panels`, `pp-tui`, `pp-llm`, `pp-stats`, or `pp-mock-ai`. `[features] test-support` is exclusively for enabling test fixtures in `pp-tui`'s `[dev-dependencies]`.

| Source | Responsibility |
|---|---|
| `src/theme.rs`, `src/theme/palette/` | 20 `Theme` palettes and thread-local `ACTIVE` appearance state (`Appearance`/`palette()`/`selection_icon`) |
| `src/transcript_style.rs` | Semantic color styling and icon glyph mapping |
| `src/markdown.rs`, `src/markdown/` | Streaming/incremental pulldown-cmark parsing, syntect highlighting (process-wide theme-isolated cache of capacity 64), and box-grid table layout |
| `src/tool_display.rs`, `src/tool_display/` | Tool output preview budgets, `Ctrl + O` collapse state, `read` grouping, and `eval`/`shell`/`search`/`task`/`todo`/`wait`/`write`/`mcp_preview` card layouts |
| `src/transcript.rs`, `src/transcript/` | Plain/Markdown/Diff/Ask/LSP blocks, `EntryLayout`, six tool card styles under `card/`, alternate-screen prefix geometry, `preview` argument previews, and native history commits in batches of up to 64 lines |
| `src/edit_diff.rs`, `src/lsp.rs` | Edit diff colorization and multi-file change/diagnostic card layout shared by LSP and AST application |
| `src/render_worker.rs` | Background incremental Markdown layout thread, `Ticket` version gating, and test pause barriers |
| `src/surface.rs`, `src/scrollback.rs`, `src/input_shim.rs`, `src/external_editor.rs` | Main/alternate screen management, Kitty/modifyOtherKeys protocol negotiation, internal PTY key translation, and external editor suspend/resume |
| `src/statusline.rs`, `src/statusline/` | Main status bar and `metric`/`speed`/`workspace`/`subagent` indicator clusters |
| `src/menu.rs`, `src/key_hint.rs`, `src/input.rs`, `src/stream_buffer.rs`, `src/frame_clock.rs`, `src/notification.rs`, `src/retry_notice.rs`, `src/attachment_marker.rs` | Selection menu, keycap hints, editor construction and line-height measurement, stream buffer, frame clock, notification levels, shared retry countdown, and attachment placeholder parsing |

## Key Constraints

- Rendering and layout must never touch the network or block on disk I/O; `statusline` refreshes git status in the background, `render_worker::Job` explicitly carries `(Theme, IconMode)`, and appearance switches re-layout via `Transcript::invalidate_theme`.
- `transcript` manages native scrollback using session generation, committed source cursors, and `Arc<[Cell]>` (`NativeRow`), committing only after output succeeds; `EntryLayout` prefix rows share `Arc` across frames, and committed scrollback is never rewritten.
- `Ctrl + O` globally toggles tool output (except `read` and `ask`): `read` (including automatic `AGENTS` and skill reads) always hides body content in all views and uniformly participates in consecutive `read` grouping, and the legacy `read.toolResultPreview` setting no longer takes effect; `eval` uses a dedicated `EntryKind::Eval` card and `tool_display/eval.rs` layout; `transcript/preview.rs` projects streaming built-in arguments directly into the unified tool cards (selecting only explicit JSON paths in `transcript/preview/fields.rs` for non-file tools, adopting cards in-place on `ToolStarted`, and using the same card chrome and `ToolStyle` as running/final cards without preview-only labels). Never render arbitrary raw arguments or commit an unadopted preview into native history. Track newly received bytes separately from visible deltas for the 15-second idle timer.
- `input_shim.rs` uses a self-created PTY to rewrite tmux `CSI 27;mod;code~` sequences, drop terminal capability replies, and pass through bracketed paste; `surface::suspend` pauses forwarding and restores the real terminal to cooked mode for external editors without closing fd 0.
- `markdown.rs` and `markdown/highlight.rs` keep semantic caches separate from width-dependent layout; `MarkdownDocument::update` incrementally reuses the stable prefix only on strict appends that do not cross link references or table tails.
- History display is provided by the shared runtime projector; the new format restores from terminal-state snapshots rather than token-by-token replay, while frozen legacy-format tests continue verifying legacy event replay.

## Verification Entrypoints

- Check and unit tests: `cargo check --locked -p pp-tui-render --all-targets`, `cargo nextest run --locked -p pp-tui-render --lib`.
