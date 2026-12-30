//! Local path search using a pattern expression and an optional path directory.
use anyhow::{Context, Result, bail, ensure};
use async_openai::types::chat::FunctionObject;
use globset::{GlobBuilder, GlobMatcher};
use pp_core::cancellation;
use pp_core::cancellation::CancellationToken;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

const MAX_RESULTS: usize = 200;
const MAX_BYTES: usize = 50 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn definition(sandbox_active: bool) -> FunctionObject {
    let sandbox_note = if sandbox_active {
        "Protected credential paths are excluded by sandbox policy."
    } else {
        "No filesystem sandbox."
    };
    FunctionObject {
        name: "glob".into(),
        description: Some(format!(
            "Find local paths by glob (e.g. '**/*.rs'). Bare `*.rs` recurses; `src/*.rs` matches direct children. Ranked by mtime (newest first); capped at 200 paths and 50 KiB—narrow if truncated. {sandbox_note}"
        )),
        parameters: Some(json!({
            "type":"object",
            "properties":{
                "pattern":{"type":"string","description":"Glob pattern, e.g. **/*.rs."},
                "path":{"type":"string","description":"Literal search directory, not a glob (default cwd)."},
                "hidden":{"type":"boolean","description":"Include dotfiles/directories (default true)."},
                "gitignore":{"type":"boolean","description":"Respect ignore files (default true)."},
                "limit":{"type":"integer","minimum":1,"maximum":200,"description":"Max results (1-200, default 200)."}
            },
            "required":["pattern"],
            "additionalProperties":false
        })),
        ..Default::default()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    pattern: String,
    path: Option<String>,
    hidden: Option<bool>,
    gitignore: Option<bool>,
    limit: Option<f64>,
}

struct Target {
    root: PathBuf,
    pattern: String,
}

fn expand_tilde_str<'a>(cwd: &Path, raw: &'a str) -> std::borrow::Cow<'a, str> {
    if !cwd.join(raw).exists()
        && let Some(expanded) = super::dispatch::expand_tilde_env(raw)
    {
        return std::borrow::Cow::Owned(expanded.to_string_lossy().into_owned());
    }
    std::borrow::Cow::Borrowed(raw)
}

fn parse_target(cwd: &Path, input: &str) -> Target {
    let expanded = expand_tilde_str(cwd, input);
    let normalized = expanded.replace('\\', "/");
    let segments: Vec<_> = normalized.split('/').collect();
    let first = segments
        .iter()
        .position(|part| part.contains(['*', '?', '[', '{']))
        .unwrap_or(segments.len().saturating_sub(1));
    let (base, pattern) = if !normalized.contains('/') {
        (".".to_owned(), format!("**/{normalized}"))
    } else {
        let mut base = segments[..first].join("/");
        if base.is_empty() {
            base.push_str(if normalized.starts_with('/') {
                "/"
            } else {
                "."
            });
        }
        (base, segments[first..].join("/"))
    };
    Target {
        root: super::lexically_clean_abs(&cwd.join(base)),
        pattern,
    }
}

fn compile(pattern: &str) -> Result<GlobMatcher> {
    let mut pattern = pattern.to_owned();
    let open = pattern.chars().filter(|c| *c == '{').count();
    let close = pattern.chars().filter(|c| *c == '}').count();
    pattern.extend(std::iter::repeat_n('}', open.saturating_sub(close)));
    Ok(GlobBuilder::new(&pattern)
        .literal_separator(true)
        .build()
        .context("invalid glob pattern")?
        .compile_matcher())
}

#[derive(Clone)]
struct Entry {
    path: String,
    mtime: SystemTime,
}
fn rank(a: &Entry, b: &Entry) -> std::cmp::Ordering {
    b.mtime.cmp(&a.mtime).then_with(|| a.path.cmp(&b.path))
}
/// Bounded candidate buffer: keeps at most `limit` entries with the highest `rank`.
///
/// Candidates are appended in traversal order; only when the buffer exceeds `2 × limit` is it sorted wholesale
/// by `rank` and truncated, keeping each candidate's amortized cost at O(1) (the old implementation scanned the
/// selected set for the worst entry on every extra candidate, i.e. O(limit)). Since paths are distinct, `rank` is
/// a total order over the candidate set, so top-limit does not depend on eviction order and the selected set is bit-for-bit identical to the evict-worst-each-time implementation.
///
/// Traversal does not stop early once "limit is full": `rank` depends only on mtime and path, not on
/// traversal order or entry depth (readdir order is not path order either), so any early termination
/// based on depth or a visited prefix can drop candidates not yet visited but newer (higher rank).
/// Existing semantics hold: without timeout or cancellation the result is always the `limit` highest-ranked candidates.
struct Results {
    entries: Vec<Entry>,
    limit: usize,
    more: bool,
    worst: Option<(SystemTime, String)>,
}

/// Compare candidate display path (`prefix` + `rel` + optional trailing `/`) against `worst_path`
/// without allocating a `String`.
fn cmp_candidate_path(
    prefix: &str,
    rel: &str,
    is_dir: bool,
    worst_path: &str,
) -> std::cmp::Ordering {
    let mut rem = worst_path.as_bytes();
    for part in [
        prefix.as_bytes(),
        rel.as_bytes(),
        if is_dir && !rel.ends_with('/') && !(rel.is_empty() && prefix.ends_with('/')) {
            b"/"
        } else {
            b""
        },
    ] {
        let take = part.len().min(rem.len());
        match part[..take].cmp(&rem[..take]) {
            std::cmp::Ordering::Equal => {
                if part.len() > rem.len() {
                    return std::cmp::Ordering::Greater;
                }
                rem = &rem[take..];
            }
            other => return other,
        }
    }
    if rem.is_empty() {
        std::cmp::Ordering::Equal
    } else {
        std::cmp::Ordering::Less
    }
}

impl Results {
    fn new(limit: usize) -> Self {
        Self {
            entries: Vec::with_capacity(limit.saturating_add(1)),
            limit,
            more: false,
            worst: None,
        }
    }
    fn may_enter(&mut self, mtime: SystemTime, prefix: &str, rel: &str, is_dir: bool) -> bool {
        if self.limit == 0 {
            self.more = true;
            return false;
        }
        if self.entries.len() < self.limit {
            return true;
        }
        if self.worst.is_none() {
            self.reduce_partial();
        }
        if let Some((worst_mtime, worst_path)) = &self.worst {
            match mtime.cmp(worst_mtime) {
                std::cmp::Ordering::Less => {
                    self.more = true;
                    return false;
                }
                std::cmp::Ordering::Equal
                    if cmp_candidate_path(prefix, rel, is_dir, worst_path)
                        != std::cmp::Ordering::Less =>
                {
                    self.more = true;
                    return false;
                }
                _ => {}
            }
        }
        true
    }
    fn push(&mut self, item: Entry) {
        self.entries.push(item);
        if self.entries.len() > self.limit.saturating_mul(2) {
            self.reduce_partial();
        }
    }
    /// Partition around the `limit`-th element in linear time instead of full sorting on every
    /// spill; final ordering is applied once in `finish()`.
    fn reduce_partial(&mut self) {
        if self.entries.len() > self.limit {
            self.more = true;
            if self.limit > 0 {
                self.entries.select_nth_unstable_by(self.limit - 1, rank);
            }
            self.entries.truncate(self.limit);
        }
        if self.entries.len() == self.limit
            && self.limit > 0
            && let Some(worst) = self.entries.iter().max_by(|a, b| rank(a, b))
        {
            self.worst = Some((worst.mtime, worst.path.clone()));
        }
    }
    fn merge(&mut self, other: Self) {
        self.more |= other.more;
        for entry in other.entries {
            if self.may_enter(entry.mtime, &entry.path, "", false) {
                self.push(entry);
            }
        }
    }
    /// Sort by `rank` (front is best) and truncate to `limit`; dropping anything sets `more`.
    fn reduce(&mut self) {
        self.entries.sort_by(rank);
        if self.entries.len() > self.limit {
            self.more = true;
            self.entries.truncate(self.limit);
        }
        if self.entries.len() == self.limit {
            self.worst = self
                .entries
                .last()
                .map(|entry| (entry.mtime, entry.path.clone()));
        }
    }
    fn finish(mut self) -> (Vec<Entry>, bool) {
        self.reduce();
        let more = self.more || self.entries.len() == self.limit;
        (self.entries, more)
    }
}

#[derive(Default)]
struct Tree {
    files: Vec<String>,
    dirs: Vec<(String, Tree)>,
}
impl Tree {
    fn add(&mut self, path: &str) {
        let dir = path.ends_with('/');
        let path = path.strip_suffix('/').unwrap_or(path);
        let parts: Vec<_> = path.split('/').collect();
        let count = if dir {
            parts.len()
        } else {
            parts.len().saturating_sub(1)
        };
        let mut node = self;
        for part in &parts[..count] {
            let index = node
                .dirs
                .iter()
                .position(|(name, _)| name == part)
                .unwrap_or_else(|| {
                    node.dirs.push(((*part).to_owned(), Tree::default()));
                    node.dirs.len() - 1
                });
            node = &mut node.dirs[index].1;
        }
        if !dir && let Some(name) = parts.last() {
            node.files.push((*name).to_owned());
        }
    }
    fn render(&self, depth: usize, out: &mut Vec<String>) {
        out.extend(self.files.iter().cloned());
        for (name, child) in &self.dirs {
            let mut parts = vec![name.as_str()];
            let mut next = child;
            while next.files.is_empty() && next.dirs.len() == 1 {
                let (name, child) = &next.dirs[0];
                parts.push(name);
                next = child;
            }
            out.push(format!("{} {}/", "#".repeat(depth + 1), parts.join("/")));
            next.render(depth + 1, out);
        }
    }
}
fn grouped(items: &[Entry]) -> String {
    let mut tree = Tree::default();
    for item in items {
        tree.add(&item.path);
    }
    let mut lines = Vec::new();
    tree.render(0, &mut lines);
    lines.join("\n")
}

use super::sandbox_denied_entry;

pub(in crate::tools) fn inspect_root(cwd: &Path, arguments: &str) -> Result<Option<PathBuf>> {
    let Ok(args) = serde_json::from_str::<Args>(arguments) else {
        return Ok(None);
    };
    let path = args.path.as_deref().unwrap_or(".");
    if path.trim().is_empty()
        || path.contains('\0')
        || args.pattern.trim().is_empty()
        || args.pattern.contains('\0')
    {
        return Ok(None);
    }
    let directory = super::lexically_clean_abs(&cwd.join(expand_tilde_str(cwd, path).as_ref()));
    Ok(Some(parse_target(&directory, &args.pattern).root))
}

pub(in crate::tools) fn run_with_policy(
    cwd: &Path,
    arguments: &str,
    token: &CancellationToken,
    policy: Option<std::sync::Arc<pp_sandbox::Policy>>,
    plan_scope: Option<&Path>,
) -> Result<Value> {
    run_with_timeout(cwd, arguments, token, TIMEOUT, policy, plan_scope)
}

#[cfg(test)]
pub(super) fn run_with_sandbox(
    cwd: &Path,
    arguments: &str,
    token: &CancellationToken,
    sandbox: pp_sandbox::SandboxView<'_>,
) -> Result<Value> {
    run_with_policy(cwd, arguments, token, sandbox.policy()?, None)
}
#[cfg(test)]
fn run(cwd: &Path, arguments: &str, token: &CancellationToken) -> Result<Value> {
    run_with_policy(cwd, arguments, token, None, None)
}
fn run_with_timeout(
    cwd: &Path,
    arguments: &str,
    token: &CancellationToken,
    timeout: Duration,
    policy: Option<std::sync::Arc<pp_sandbox::Policy>>,
    plan_scope: Option<&Path>,
) -> Result<Value> {
    cancellation::check(token)?;
    let args: Args = serde_json::from_str(arguments).context("invalid glob arguments")?;
    let requested = args.limit.unwrap_or(MAX_RESULTS as f64);
    ensure!(
        requested.is_finite() && requested > 0.0,
        "limit must be a positive number"
    );
    let limit = requested.floor().clamp(1.0, MAX_RESULTS as f64) as usize;
    ensure!(
        !args.pattern.trim().is_empty() && !args.pattern.contains('\0'),
        "pattern must be non-empty and contain no NUL bytes"
    );
    let path = args.path.as_deref().unwrap_or(".");
    ensure!(
        !path.trim().is_empty() && !path.contains('\0'),
        "path must be a non-empty directory and contain no NUL bytes; put the glob in pattern"
    );
    let directory = super::lexically_clean_abs(&cwd.join(expand_tilde_str(cwd, path).as_ref()));
    ensure!(
        directory.is_dir(),
        "path must be an existing directory; put the glob in pattern"
    );
    let target = parse_target(&directory, &args.pattern);
    let compiled = compile(&target.pattern)?;
    if target.pattern != args.pattern {
        // Validate original pattern syntax as well when target rewriting normalized a bare pattern.
        let _ = compile(&args.pattern)?;
    }
    let deadline = Instant::now() + timeout;
    search_parallel_or_serial(
        SearchConfig {
            cwd,
            args,
            target,
            precompiled: Some(compiled),
            token,
            requested,
            limit,
            policy,
            plan_scope,
        },
        Expiry::Instant(deadline),
    )
}

enum Expiry<'a> {
    Instant(Instant),
    #[allow(dead_code)]
    Custom(&'a mut dyn FnMut() -> bool),
}

struct SearchConfig<'a> {
    cwd: &'a Path,
    args: Args,
    target: Target,
    precompiled: Option<GlobMatcher>,
    token: &'a CancellationToken,
    requested: f64,
    limit: usize,
    policy: Option<std::sync::Arc<pp_sandbox::Policy>>,
    plan_scope: Option<&'a Path>,
}

#[cfg(test)]
fn search_with_matcher(
    config: SearchConfig<'_>,
    mut expired: impl FnMut() -> bool,
) -> Result<Value> {
    search_parallel_or_serial(config, Expiry::Custom(&mut expired))
}

fn search_parallel_or_serial(config: SearchConfig<'_>, expiry: Expiry<'_>) -> Result<Value> {
    let SearchConfig {
        cwd,
        args,
        target,
        precompiled,
        token,
        requested,
        limit,
        policy,
        plan_scope,
    } = config;
    let mut results = Results::new(limit);
    let mut warnings = Vec::new();
    let mut timed_out = false;
    let root = target.root;
    if root == Path::new("/") {
        bail!("Searching from root directory '/' is not allowed");
    }
    let metadata = match fs::metadata(&root) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).context("cannot access glob search path"),
    };
    if let Some(metadata) = metadata {
        ensure!(metadata.is_dir(), "glob search path is not a directory");
        let matcher = match precompiled {
            Some(matcher) => matcher,
            None => compile(&target.pattern)?,
        };
        let walk_root = fs::canonicalize(&root).context("cannot resolve glob search path")?;
        if let Some(project) = plan_scope {
            ensure!(
                project.parent() == Some(walk_root.as_path()),
                "plan search path changed during permission check"
            );
        } else if let Some(policy) = &policy {
            policy.check_read(&walk_root)?;
        }
        let can_contain_denied = policy
            .as_ref()
            .is_some_and(|policy| policy.can_contain_denied_read(&walk_root));
        let filter_policy = policy.clone();
        let display_root = root.strip_prefix(cwd).unwrap_or(&root);
        let display_prefix = if display_root == Path::new("") || display_root == Path::new(".") {
            String::new()
        } else {
            let mut s = display_root.to_string_lossy().into_owned();
            if !s.ends_with('/') {
                s.push('/');
            }
            s
        };
        let in_repo = walk_root
            .ancestors()
            .any(|ancestor| ancestor.join(".git").exists());
        let depth = if target.pattern.contains("**") || target.pattern.contains('{') {
            None
        } else {
            Some(
                target
                    .pattern
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .count()
                    .max(1),
            )
        };
        let allow_node_modules = target.pattern.contains("node_modules")
            || root.components().any(|c| c.as_os_str() == "node_modules");
        let respect = args.gitignore.unwrap_or(true);
        let plan_scope = plan_scope.map(Path::to_path_buf);
        let mut builder = ignore::WalkBuilder::new(&walk_root);
        builder
            .hidden(!args.hidden.unwrap_or(true))
            .follow_links(false)
            .ignore(respect)
            .git_ignore(respect)
            .git_exclude(respect)
            .git_global(respect)
            .require_git(false)
            .parents(in_repo)
            .max_depth(depth)
            .filter_entry(move |entry| {
                entry.depth() == 0
                    || (entry.file_name() != ".git"
                        && (allow_node_modules || entry.file_name() != "node_modules")
                        && plan_scope.as_ref().is_none_or(|project| {
                            entry.path().starts_with(project)
                                && (entry.depth() > 1
                                    || entry.file_type().is_some_and(|kind| kind.is_dir()))
                        })
                        && !sandbox_denied_entry(
                            filter_policy.as_deref(),
                            can_contain_denied,
                            entry,
                        ))
            });
        match expiry {
            Expiry::Instant(deadline) => {
                use std::sync::{
                    Arc, Mutex,
                    atomic::{AtomicBool, Ordering},
                };

                struct SharedState {
                    results: Results,
                    warnings: Vec<String>,
                }

                struct Builder<'a> {
                    shared: Arc<Mutex<SharedState>>,
                    timed_out: Arc<AtomicBool>,
                    cancelled: Arc<AtomicBool>,
                    walk_root: &'a Path,
                    display_prefix: &'a str,
                    matcher: &'a GlobMatcher,
                    token: &'a CancellationToken,
                    deadline: Instant,
                    limit: usize,
                }

                struct Worker<'a> {
                    shared: Arc<Mutex<SharedState>>,
                    timed_out: Arc<AtomicBool>,
                    cancelled: Arc<AtomicBool>,
                    walk_root: &'a Path,
                    display_prefix: &'a str,
                    matcher: &'a GlobMatcher,
                    token: &'a CancellationToken,
                    deadline: Instant,
                    local_results: Results,
                    local_warnings: Vec<String>,
                    checked: usize,
                }

                impl<'s> ignore::ParallelVisitorBuilder<'s> for Builder<'s> {
                    fn build(&mut self) -> Box<dyn ignore::ParallelVisitor + 's> {
                        Box::new(Worker {
                            shared: Arc::clone(&self.shared),
                            timed_out: Arc::clone(&self.timed_out),
                            cancelled: Arc::clone(&self.cancelled),
                            walk_root: self.walk_root,
                            display_prefix: self.display_prefix,
                            matcher: self.matcher,
                            token: self.token,
                            deadline: self.deadline,
                            local_results: Results::new(self.limit),
                            local_warnings: Vec::new(),
                            checked: 0,
                        })
                    }
                }

                impl Drop for Worker<'_> {
                    fn drop(&mut self) {
                        if let Ok(mut guard) = self.shared.lock() {
                            let local = std::mem::replace(&mut self.local_results, Results::new(0));
                            guard.results.merge(local);
                            guard.warnings.append(&mut self.local_warnings);
                        }
                    }
                }

                impl ignore::ParallelVisitor for Worker<'_> {
                    fn visit(
                        &mut self,
                        result: std::result::Result<ignore::DirEntry, ignore::Error>,
                    ) -> ignore::WalkState {
                        if self.checked & 0xff == 0 {
                            if self.token.is_cancelled() {
                                self.cancelled.store(true, Ordering::Relaxed);
                                return ignore::WalkState::Quit;
                            }
                            if Instant::now() >= self.deadline {
                                self.timed_out.store(true, Ordering::Relaxed);
                                return ignore::WalkState::Quit;
                            }
                        }
                        self.checked = self.checked.wrapping_add(1);
                        let entry = match result {
                            Ok(entry) => entry,
                            Err(error) => {
                                if self.local_warnings.len() < 10 {
                                    self.local_warnings.push(format!("Skipped entry: {error}"));
                                }
                                return ignore::WalkState::Continue;
                            }
                        };
                        if entry.depth() == 0 {
                            return ignore::WalkState::Continue;
                        }
                        let relative = entry
                            .path()
                            .strip_prefix(self.walk_root)
                            .unwrap_or(entry.path());
                        if !self.matcher.is_match(relative) {
                            return ignore::WalkState::Continue;
                        }
                        let mtime = entry
                            .metadata()
                            .ok()
                            .and_then(|m| m.modified().ok())
                            .unwrap_or(SystemTime::UNIX_EPOCH);
                        let dir = entry.file_type().is_some_and(|kind| kind.is_dir());
                        let rel_str = relative.to_string_lossy();
                        if !self
                            .local_results
                            .may_enter(mtime, self.display_prefix, &rel_str, dir)
                        {
                            return ignore::WalkState::Continue;
                        }
                        let mut path = String::with_capacity(
                            self.display_prefix.len() + rel_str.len() + usize::from(dir),
                        );
                        path.push_str(self.display_prefix);
                        path.push_str(&rel_str);
                        if dir && !path.ends_with('/') {
                            path.push('/');
                        }
                        self.local_results.push(Entry { path, mtime });
                        ignore::WalkState::Continue
                    }
                }

                let threads =
                    std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 8));
                builder.threads(threads);
                let shared = Arc::new(Mutex::new(SharedState {
                    results: Results::new(limit),
                    warnings: Vec::new(),
                }));
                let timed_out_flag = Arc::new(AtomicBool::new(false));
                let cancelled_flag = Arc::new(AtomicBool::new(false));
                let mut visitor_builder = Builder {
                    shared: Arc::clone(&shared),
                    timed_out: Arc::clone(&timed_out_flag),
                    cancelled: Arc::clone(&cancelled_flag),
                    walk_root: &walk_root,
                    display_prefix: &display_prefix,
                    matcher: &matcher,
                    token,
                    deadline,
                    limit,
                };
                builder.build_parallel().visit(&mut visitor_builder);
                if cancelled_flag.load(Ordering::Relaxed) {
                    cancellation::check(token)?;
                }
                timed_out = timed_out_flag.load(Ordering::Relaxed);
                let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                results = std::mem::replace(&mut guard.results, Results::new(0));
                warnings = std::mem::take(&mut guard.warnings);
                warnings.sort();
                warnings.truncate(10);
            }
            Expiry::Custom(expired) => {
                for result in builder.build() {
                    cancellation::check(token)?;
                    if expired() {
                        timed_out = true;
                        break;
                    }
                    let entry = match result {
                        Ok(entry) => entry,
                        Err(error) => {
                            if warnings.len() < 10 {
                                warnings.push(format!("Skipped entry: {error}"));
                            }
                            continue;
                        }
                    };
                    if entry.depth() == 0 {
                        continue;
                    }
                    let relative = entry
                        .path()
                        .strip_prefix(&walk_root)
                        .unwrap_or(entry.path());
                    if !matcher.is_match(relative) {
                        continue;
                    }
                    let mtime = entry
                        .metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    let dir = entry.file_type().is_some_and(|kind| kind.is_dir());
                    let rel_str = relative.to_string_lossy();
                    if !results.may_enter(mtime, &display_prefix, &rel_str, dir) {
                        continue;
                    }
                    let mut path = String::with_capacity(
                        display_prefix.len() + rel_str.len() + usize::from(dir),
                    );
                    path.push_str(&display_prefix);
                    path.push_str(&rel_str);
                    if dir && !path.ends_with('/') {
                        path.push('/');
                    }
                    results.push(Entry { path, mtime });
                }
            }
        }
    }
    let (matches, more) = results.finish();
    let mut content = if matches.is_empty() && !timed_out {
        "No files found matching pattern".to_owned()
    } else {
        grouped(&matches)
    };
    let mut truncated = more || timed_out;
    if content.len() > MAX_BYTES {
        let mut end = MAX_BYTES;
        while !content.is_char_boundary(end) {
            end -= 1;
        }
        content.truncate(end);
        truncated = true;
        warnings.push("Output truncated at 50 KiB".to_owned());
    }
    if more {
        warnings.push(format!(
            "{limit} results limit reached; narrow the search scope"
        ));
    }
    if timed_out {
        warnings.push("glob timed out after 5 seconds; scan is incomplete and is not proof of absence; search a deeper directory".into());
    }
    if requested > MAX_RESULTS as f64 {
        warnings.push(format!(
            "Requested limit {requested} clamped to the max of {MAX_RESULTS}"
        ));
    }
    Ok(
        json!({"ok":true,"content":content,"truncated":truncated,"timed_out":timed_out,"warnings":warnings}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pp_config::config::{SandboxMode, SandboxSettings};
    use pp_sandbox::{ProbeResult, Sandbox};
    use std::os::unix::fs::symlink;

    fn call(root: &Path, args: Value) -> Value {
        run(root, &args.to_string(), &CancellationToken::new()).unwrap()
    }
    fn text(result: &Value) -> &str {
        result["content"].as_str().unwrap()
    }
    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src/nested")).unwrap();
        fs::write(dir.path().join("root.rs"), "").unwrap();
        fs::write(dir.path().join("src/a.rs"), "").unwrap();
        fs::write(dir.path().join("src/nested/b.rs"), "").unwrap();
        fs::write(dir.path().join("src/nested/c.txt"), "").unwrap();
        dir
    }

    #[test]
    fn glob_patterns_filters_limit_validation_and_symlinks() {
        {
            let dir = fixture();
            let root = dir.path();
            let bare = call(root, json!({"pattern":"*.rs"}));
            for name in ["root.rs", "a.rs", "b.rs"] {
                assert!(text(&bare).contains(name), "{bare}");
            }
            let direct = call(root, json!({"pattern":"src/*.rs"}));
            assert!(text(&direct).contains("a.rs"));
            assert!(!text(&direct).contains("b.rs"));
            assert!(text(&call(root, json!({"pattern":"src/**/*.rs"}))).contains("b.rs"));
            assert!(
                text(&call(root, json!({"pattern":"src/nested/{b.rs,c.txt"}))).contains("c.txt")
            );
            assert_eq!(text(&call(root, json!({"pattern":"root.rs"}))), "root.rs");
            assert!(
                text(&call(root, json!({"pattern":"**/*","path":"src"}))).contains("# nested/")
            );
            assert!(run(root, r#"{"pattern":"/*.rs"}"#, &CancellationToken::new()).is_err());
        }

        {
            let dir = fixture();
            let root = dir.path();
            let scoped = call(root, json!({"pattern":"**/*.rs","path":"src"}));
            assert!(text(&scoped).contains("a.rs"));
            assert!(text(&scoped).contains("b.rs"));
            assert!(!text(&scoped).contains("root.rs"));
            assert!(!text(&scoped).contains("c.txt"));
            let direct = call(root, json!({"pattern":"*.rs","path":root.join("src")}));
            assert_eq!(direct["content"], scoped["content"]);
            fs::create_dir_all(root.join("folder with spaces;commas,[]")).unwrap();
            fs::write(root.join("folder with spaces;commas,[]/a,b.txt"), "").unwrap();
            let literal = call(
                root,
                json!({"pattern":"*.txt","path":"folder with spaces;commas,[]"}),
            );
            assert!(text(&literal).contains("a,b.txt"));
            for pattern in ["missing.rs", "missing/*.rs"] {
                assert_eq!(
                    text(&call(root, json!({"pattern":pattern}))),
                    "No files found matching pattern"
                );
            }
        }

        {
            let dir = fixture();
            let root = dir.path();
            fs::write(root.join(".gitignore"), "ignored.rs\n").unwrap();
            fs::write(root.join("ignored.rs"), "").unwrap();
            fs::write(root.join(".hidden.rs"), "").unwrap();
            fs::create_dir_all(root.join("node_modules/lib")).unwrap();
            fs::write(root.join("node_modules/lib/dep.rs"), "").unwrap();
            fs::create_dir(root.join(".git")).unwrap();
            fs::write(root.join(".git/config"), "").unwrap();
            let result = call(root, json!({"pattern":"*.rs"}));
            assert!(text(&result).contains(".hidden.rs"));
            assert!(!text(&result).contains("ignored.rs"));
            assert!(!text(&result).contains("dep.rs"));
            let result = call(
                root,
                json!({"pattern":"*.rs","hidden":false,"gitignore":false}),
            );
            assert!(!text(&result).contains(".hidden.rs"));
            assert!(text(&result).contains("ignored.rs"));
            let result = call(
                root,
                json!({"pattern":"node_modules/**/*.rs","gitignore":false}),
            );
            assert!(text(&result).contains("dep.rs"), "{result}");
            assert!(
                !text(&call(root, json!({"pattern":"**/*","gitignore":false}))).contains("config")
            );
        }

        {
            let dir = fixture();
            let root = dir.path();
            symlink("src", root.join("link")).unwrap();
            symlink("root.rs", root.join("file-link")).unwrap();
            symlink("missing", root.join("broken")).unwrap();
            let result = call(root, json!({"pattern":"**/*"}));
            assert!(text(&result).contains("link"), "{result}");
            assert!(text(&result).contains("broken"), "{result}");
            assert!(!text(&result).contains("# link/"), "{result}");
            let explicit = call(root, json!({"pattern":"link/*.rs"}));
            assert!(text(&explicit).contains("a.rs"), "{explicit}");
            assert_eq!(
                text(&call(root, json!({"pattern":"file-link"}))),
                "file-link"
            );
        }

        // Limits, cancellation, timeouts and the UTF-8 byte cap share the same fixture.
        {
            let dir = fixture();
            let root = dir.path();
            let result = call(root, json!({"pattern":"*.rs","limit":1}));
            assert_eq!(result["truncated"], true);
            assert!(result["warnings"].to_string().contains("limit reached"));
            assert!(
                call(root, json!({"pattern":"root.rs","limit":201}))["warnings"]
                    .to_string()
                    .contains("clamped")
            );
            for args in [
                json!({"pattern":""}),
                json!({"pattern":"["}),
                json!({"pattern":"**/*","limit":0}),
                json!({}),
                json!({"path":"src"}),
                json!({"pattern":"**/*","path":"src/*.rs"}),
                json!({"pattern":"**/*","path":"root.rs"}),
                json!({"pattern":"**/*","path":"missing"}),
                json!({"pattern":"**/*","path":""}),
                json!({"pattern":"**/*","path":"\0"}),
                json!({"pattern":"\0"}),
                json!({"extra":1}),
            ] {
                assert!(
                    run(root, &args.to_string(), &CancellationToken::new()).is_err(),
                    "{args}"
                );
            }
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            assert!(
                run(root, "{}", &cancelled)
                    .unwrap_err()
                    .is::<pp_core::cancellation::Cancelled>()
            );
            let timeout = run_with_timeout(
                root,
                r#"{"pattern":"**/*"}"#,
                &CancellationToken::new(),
                Duration::ZERO,
                None,
                None,
            )
            .unwrap();
            assert_eq!(timeout["timed_out"], true);
            assert!(!text(&timeout).contains("No files found"));
        }

        {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir(dir.path().join("deep")).unwrap();
            for i in 0..200 {
                let name = format!("{i:03}{}", "界".repeat(84));
                fs::write(dir.path().join("deep").join(name), "").unwrap();
            }
            let result = call(dir.path(), json!({"pattern":"deep/*"}));
            assert!(text(&result).len() <= MAX_BYTES);
            assert!(text(&result).contains('界'));
            assert_eq!(result["truncated"], true);
            assert!(result["warnings"].to_string().contains("50 KiB"));
        }
    }

    /// Bit-for-bit comparison against the replaced evict-worst-each-time implementation: candidate set, limit and traversal order all vary.
    fn legacy_selection(candidates: &[Entry], limit: usize) -> (Vec<String>, bool) {
        let mut entries: std::collections::BTreeMap<String, Entry> =
            std::collections::BTreeMap::new();
        let mut more = false;
        for item in candidates {
            entries.insert(item.path.clone(), item.clone());
            if entries.len() > limit {
                more = true;
                let worst = entries
                    .values()
                    .max_by(|a, b| rank(a, b))
                    .map(|entry| entry.path.clone());
                if let Some(worst) = worst {
                    entries.remove(&worst);
                }
            }
        }
        let mut kept: Vec<_> = entries.into_values().collect();
        kept.sort_by(rank);
        let more = more || kept.len() == limit;
        (kept.into_iter().map(|entry| entry.path).collect(), more)
    }

    fn selection(candidates: &[Entry], limit: usize) -> (Vec<String>, bool) {
        let mut results = Results::new(limit);
        for item in candidates {
            results.push(item.clone());
        }
        let (kept, more) = results.finish();
        (kept.into_iter().map(|entry| entry.path).collect(), more)
    }

    /// Deterministic shuffle (xorshift64) without extra dependencies; used only to scramble traversal arrival order.
    fn shuffled(items: &[Entry], seed: u64) -> Vec<Entry> {
        let mut out = items.to_vec();
        let mut state = seed | 1;
        for index in (1..out.len()).rev() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            out.swap(index, (state % (index as u64 + 1)) as usize);
        }
        out
    }

    #[test]
    fn glob_ranking_matches_legacy_eviction_and_flags_truncation() {
        {
            let dir = fixture();
            let root = dir.path();
            for (name, seconds) in [("root.rs", 30), ("src/a.rs", 20), ("src/nested/b.rs", 10)] {
                let file = fs::File::options()
                    .write(true)
                    .open(root.join(name))
                    .unwrap();
                file.set_times(
                    fs::FileTimes::new()
                        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
                )
                .unwrap();
            }
            let result = call(root, json!({"pattern":"*.rs","limit":2}));
            assert!(text(&result).contains("root.rs"));
            assert!(text(&result).contains("a.rs"));
            assert!(!text(&result).contains("b.rs"));
            let args: Args = serde_json::from_value(json!({"pattern":"**/*"})).unwrap();
            let mut checkpoints = 0;
            let result = search_with_matcher(
                SearchConfig {
                    cwd: root,
                    args,
                    target: parse_target(root, "**/*"),
                    precompiled: None,
                    token: &CancellationToken::new(),
                    requested: 200.0,
                    limit: 200,
                    policy: None,
                    plan_scope: None,
                },
                || {
                    checkpoints += 1;
                    checkpoints > 2
                },
            )
            .unwrap();
            assert_eq!(result["timed_out"], true);
            assert!(!text(&result).is_empty());
            assert!(!text(&result).contains("No files found"));
        }

        {
            // Paths are distinct; mtime deliberately repeats ties (ties enter the front in ascending path order).
            let pool: Vec<Entry> = [30_u64, 10, 20, 20, 10, 30, 5]
                .iter()
                .enumerate()
                .map(|(index, seconds)| Entry {
                    path: format!("d{}/f{index}.rs", index % 3),
                    mtime: SystemTime::UNIX_EPOCH + Duration::from_secs(*seconds),
                })
                .collect();
            assert_eq!(
                selection(&pool, 2),
                (vec!["d0/f0.rs".to_owned(), "d2/f5.rs".to_owned()], true)
            );
            assert_eq!(
                selection(&pool, 3),
                (
                    vec![
                        "d0/f0.rs".to_owned(),
                        "d2/f5.rs".to_owned(),
                        "d0/f3.rs".to_owned()
                    ],
                    true
                )
            );
            for limit in [1, 2, 3, 5, 7, 8] {
                let expected = selection(&pool, limit);
                assert_eq!(expected, legacy_selection(&pool, limit), "limit={limit}");
                for seed in [1, 2, 3, 4, 7, 11, 23] {
                    let order = shuffled(&pool, seed);
                    assert_eq!(
                        selection(&order, limit),
                        expected,
                        "limit={limit} seed={seed}"
                    );
                    assert_eq!(
                        legacy_selection(&order, limit),
                        expected,
                        "limit={limit} seed={seed}"
                    );
                }
            }
        }

        {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            // Creation order is the reverse of mtime order, with c.rs/d.rs sharing an mtime (ties break on ascending path).
            for (name, seconds) in [
                ("e.rs", 10_u64),
                ("d.rs", 20),
                ("c.rs", 20),
                ("b.rs", 40),
                ("a.rs", 50),
            ] {
                fs::write(root.join(name), "").unwrap();
                fs::File::options()
                    .write(true)
                    .open(root.join(name))
                    .unwrap()
                    .set_times(
                        fs::FileTimes::new()
                            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
                    )
                    .unwrap();
            }
            let result = call(root, json!({"pattern":"*.rs","limit":3}));
            assert_eq!(text(&result), "a.rs\nb.rs\nc.rs");
            assert_eq!(result["truncated"], true);
            assert_eq!(result["timed_out"], false);
            assert!(result["warnings"].to_string().contains("limit reached"));
            let full = call(root, json!({"pattern":"*.rs","limit":6}));
            assert_eq!(full["truncated"], false);
            assert_eq!(text(&full), "a.rs\nb.rs\nc.rs\nd.rs\ne.rs");
        }
    }

    #[test]
    fn glob_sandbox_hides_entries_linked_into_deny_roots() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        fs::create_dir_all(home.join(".ssh")).unwrap();
        fs::write(home.join(".ssh/id_rsa"), "").unwrap();
        fs::write(home.join("public.rs"), "").unwrap();
        fs::write(root.join("keep.rs"), "").unwrap();
        symlink(home.join(".ssh"), root.join("secret-link")).unwrap();
        symlink(home.join(".ssh/missing"), root.join("dangling")).unwrap();

        let sandbox = std::sync::Arc::new(Sandbox::with_probe_for_test(
            SandboxSettings {
                mode: SandboxMode::WorkspaceWrite,
                ..Default::default()
            },
            root,
            Some(&home),
            None,
            ProbeResult::Available,
        ));
        let result = run_with_sandbox(
            root,
            r#"{"pattern":"**/*"}"#,
            &CancellationToken::new(),
            sandbox.view(None),
        )
        .unwrap();
        let listing = text(&result);
        assert!(listing.contains("keep.rs"), "{result}");
        assert!(listing.contains("public.rs"), "{result}");
        assert!(!listing.contains("secret-link"), "{result}");
        assert!(!listing.contains("dangling"), "{result}");
        assert!(!listing.contains("id_rsa"), "{result}");
    }
}
