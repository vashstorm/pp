# pp-workspace Guidelines

See the [workspace root guidelines](../../AGENTS.md) for general conventions; run all commands below from the workspace root.

## Responsibilities & Dependencies

Safe file saving within managed workspaces, real diff construction, image encoding, bounded tool output/artifact storage, host environment defaults, and shared tool value types. Depends on `pp-core` and `pp-config`; must not depend on `pp-stats`, `pp-llm`, `pp-mcp`, `pp-lsp`, `pp-bash`, `pp-tools`, `pp-runtime`, `pp-cli`, or `pp-tui*`.

| Source | Responsibility |
|---|---|
| `src/lib.rs` | Module declarations and cross-crate shared value types `Tier` and `WaitJob` |
| `src/save.rs`, `src/save/{plan_store.rs,target.rs,walk.rs,tests.rs}` | `Workspace`, `PlanStore`, `Target`, `ResourceTarget`, `DirectoryEntry`, `EntryKind`, symlink-safe and escape-proof atomic saving; `plan_store.rs` handles lazy plan/cache roots, `target.rs` holds file/resource targets and the private `SaveOperations` seam, and `walk.rs` handles directory snapshot traversal (file-count/depth/256 MiB byte budgets) |
| `src/diff.rs` | `Original`, `committed`, `build` (three-line context diff based on `similar`) |
| `src/image.rs` | `ToolImage`, `DecodedImage`, `decode_image`, `is_image` (20 MiB / 32M pixels / 8000 px hard limit / 1568 px vision downscale ceiling; picks the smaller of PNG and JPEG after resizing opaque images) |
| `src/output.rs`, `src/output/*` | `Store`, `OutputSink`, `Normalizer`, `Window`, `notice`, `pipeline_failure_notice` |
| `src/stream_text.rs` | Incremental UTF-8 streaming decoder `StreamText` |
| `src/host_defaults.rs` | Process-startup `capture` / `install` / `current` and `HostDefaults::test_default` |

## Key Constraints

- `Workspace` accepts only two managed roots: the startup directory and the temp directory (`/tmp` and its real path fold into the same managed root); symlinks and out-of-bounds paths are unconditionally rejected.
- Files inside the temp directory use their canonical absolute path as the canonical snapshot key, with `Workspace::key` as its sole source; Plan and LSP structural validation use `Workspace::components`, which accepts only paths relative to the launch directory. Optional old snapshots for `write` reuse directory-fd safe reads, and read failures do not block an otherwise permitted save. The save layer keeps the private `SaveOperations` trait (`src/save/target.rs`, private to `save`) as its sole internal seam; do not introduce DI containers or additional abstraction layers.
- Directory resource operations (recursive snapshots and LSP virtual overlay verification) enforce a 256 MiB total regular-file byte cap (defined in `src/save/walk.rs` and re-exported as `pp_workspace::save::RESOURCE_BYTE_LIMIT`): accumulated across recursion, exceeding it rejects only that suggestion without committing any files; the existing 1000-file and directory-depth limits remain unchanged. Disk reads perform both a metadata pre-check and a bounded `take(remaining + 1)` read instead of allocating directly from oversized metadata.
- `host_defaults::install` is called once by root `main` before any threads spawn; `#[cfg(test)]` unit tests in downstream crates must explicitly use `HostDefaults::test_default()` or call `install` in their own test entrypoints rather than assuming dependency crates are compiled with `cfg(test)`.
- `decode_image` is the sole encoding path for all image entrypoints; the hard limits of 8000 px per side (`MAX_IMAGE_SIDE`), 20 MiB, and 32 million pixels must not be relaxed. Images exceeding `VISION_MAX_IMAGE_SIDE` (1568 px) are proportionally downscaled by default; images with an alpha channel preserve PNG, while opaque images compare PNG and JPEG sizes and pick the smaller one. Results report actual dimensions and `Resized from` original dimensions.
- `ImageCache` shares the same encoder with `decode_image`. Cache only successfully encoded, source-independent data by SHA-256 and resize policy, at most 32 entries and 64 MiB per cache. Rebuild source metadata for each caller.
- Output resources: `src/output.rs` and `output/{window,store,sink,normalize,notice}.rs` retain bash/tool output in a bounded window, spilling to session `artifact://` resources when exceeding `artifactSpillThreshold`, and bounding preview and persisted sizes by `artifactHeadBytes`/`artifactMaxBytes`; artifact URIs accept digits-only IDs, resources must be regular files, and an artifact store binds one session directory (`artifact store already bound`) and is never reused across sessions. `OutputSink` accesses capture state only through `Store` and read-only accessors without reading private fields of `StoreState`/`Capture`; never place unbounded output into memory or events.

## Entrypoints & Verification

- Crate check: `cargo check --locked -p pp-workspace --all-targets`.
- Unit tests: `cargo nextest run --locked -p pp-workspace --lib`.
