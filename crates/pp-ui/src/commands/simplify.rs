pub(crate) const NAME: &str = "/simplify";
pub(crate) const USAGE: &str = "/simplify [focus]";
pub(crate) const DESCRIPTION: &str =
    "Review and simplify changed code for reuse, quality, and efficiency";

const BASE_PROMPT: &str = "\
Review the changed code for reuse, quality, and efficiency, then apply high-confidence, behavior-preserving fixes directly.

## Phase 1: Identify Changes
- Run `git diff` (and `git diff --cached` / `git status --short` when relevant) via `bash` to inspect the changed files and exact diff.
- If there are no uncommitted changes, inspect the files modified earlier in this session or the latest commit (`git show --stat` / `git diff HEAD~1`). If the user specified a target scope below, focus on that scope.
- Read enough surrounding code and applicable project instructions (`AGENTS.md`, etc.) to understand existing patterns, callers, and invariants.

## Phase 2: Three-Lens Review
- If the `task` tool is available in this session, dispatch three parallel read-only review subagents in a single `task` call—passing the changed file paths, diff context, project conventions, and any user focus in `context`, choosing suitable available roles from the `task` schema (preferring `review`, `explorer`, or `fast`, with `readonly: true` on non-readonly roles)—and collect all three reports with `wait`:
  1. `code-reuse-review`: Search the repository (`rg`, `glob`, `lsp`, `read`) for existing utilities, helpers, shared types, or established patterns that the changed code duplicates or hand-rolls. Flag genuine reuse opportunities with exact file paths and symbols. Do not invent abstractions for one-off code.
  2. `code-quality-review`: Inspect the changed code for structural and readability issues—redundant or derived state, parameter sprawl, copy-paste blocks with minor variations, leaky abstractions, stringly-typed logic, dead code, unnecessary comments or scaffolding, deep nesting (3+ levels) that can be flattened, violations of project rules, and edge-case bugs introduced by the diff.
  3. `efficiency-review`: Inspect the changed code for unnecessary work—redundant allocations, cloning, serialization, or recomputation, missed concurrency or batching, I/O or queries inside loops, hot-path overhead, unbounded buffering, and overly broad work that can be narrowed safely.
- If the `task` tool is not available, perform all three focused review lenses directly using the available read/search tools (`read`, `rg`, `glob`, `lsp`, `eval`) before editing.

## Phase 3: Evaluate & Apply Fixes
- Critically verify every finding against the real code and callers.
- Apply high-confidence, behavior-preserving improvements directly with `edit` (or `write` when appropriate).
- Silently skip false positives, speculative micro-optimizations, pure style churn, or refactors that risk breaking behavior, public contracts, or project constraints.
- Keep edits strictly scoped to the changed code and directly affected callers; do not refactor unrelated code.

## Phase 4: Verify & Report
- Run the relevant build, lint, or test checks via `bash` to verify the simplified code passes without regressions; fix or revert anything that breaks.
- Report concisely what was actually simplified (with file paths and symbols), or state briefly that the changed code is already clean if no worthwhile changes were needed.";

pub(crate) fn prompt(focus: &str) -> String {
    let focus = focus.trim();
    if focus.is_empty() {
        BASE_PROMPT.to_owned()
    } else {
        format!(
            "{BASE_PROMPT}\n\n## Additional User Focus\n{focus}\n\nPrioritize this focus across all three review lenses and when selecting fixes to apply."
        )
    }
}

pub(crate) fn matches_input(input: &str) -> bool {
    let trimmed = input.trim();
    trimmed == NAME
        || trimmed
            .strip_prefix(NAME)
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}
