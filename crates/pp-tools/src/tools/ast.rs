//! Structural search and version-bound, two-phase workspace edits.
use super::*;
use ast_grep_core::{Language, Pattern, replacer::TemplateFix};
use ast_grep_language::{LanguageExt, SupportLang};
use candidates::{Policy, clip, paths_schema};
use pp_config::config::PermissionMode;
use std::collections::{BTreeMap, HashMap};

const LANGS: [&str; 9] = [
    "rust",
    "go",
    "python",
    "javascript",
    "typescript",
    "tsx",
    "java",
    "c",
    "cpp",
];
fn language(name: &str) -> Result<SupportLang> {
    ensure!(LANGS.contains(&name), "Unsupported AST language: {name}");
    name.parse()
        .map_err(|_| anyhow::anyhow!("Unavailable AST parser: {name}"))
}
pub(super) fn detect(path: &str) -> Option<SupportLang> {
    SupportLang::from_path(path)
}
pub(super) fn search_definition() -> FunctionObject {
    tool_def(
        "ast_grep",
        "Search workspace code structurally. Use $NAME for a node, $$$ARGS for a list. Omit language for extension detection.",
        object_schema(
            json!({
                "pattern":{"type":"string","minLength":1},"paths":paths_schema(),"language":{"type":"string","enum":LANGS},
                "skip":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":100}
            }),
            &["pattern"],
        ),
    )
}
pub(super) fn edit_definition(mode: WorkMode) -> FunctionObject {
    let op = object_schema(
        json!({
            "pattern":{"type":"string","minLength":1},
            "replacement":{"type":"string"}
        }),
        &["pattern", "replacement"],
    );
    let mut props = json!({
        "action":{"type":"string","enum":["preview"]},
        "paths":paths_schema(),
        "language":{"type":"string","enum":LANGS},
        "ops":{"type":"array","minItems":1,"maxItems":16,"items":op}
    });
    let mut desc = String::from(
        "Preview structural rewrites on original workspace files with action=preview, paths, language and ops. Inspect all diffs.",
    );
    if mode == WorkMode::Execute {
        props["action"]["enum"] = json!(["preview", "apply"]);
        props["preview_id"] = json!({"type":"string"});
        desc.push_str(
            " Then call action=apply with only preview_id. A stale preview must be regenerated.",
        );
    }
    tool_def("ast_edit", desc, object_schema(props, &["action"]))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    pattern: String,
    #[serde(default, rename = "paths")]
    _paths: Vec<String>,
    language: Option<String>,
    #[serde(default)]
    skip: usize,
    limit: Option<usize>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Op {
    pattern: String,
    replacement: String,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Edit {
    Preview {
        language: String,
        paths: Vec<String>,
        ops: Vec<Op>,
    },
    Apply {
        preview_id: String,
    },
}
pub(super) fn is_apply(args: &str) -> Result<bool> {
    Ok(matches!(
        serde_json::from_str::<Edit>(args)?,
        Edit::Apply { .. }
    ))
}
struct Change {
    path: String,
    before: String,
    after: String,
    identity: (u64, u64),
    count: usize,
}
pub(super) struct Preview {
    id: String,
    changes: Vec<Change>,
    permission: PermissionMode,
    sandbox: pp_sandbox::SandboxStatus,
}
fn compile(text: &str, lang: SupportLang) -> Result<Pattern> {
    ensure!(
        !text.trim().is_empty() && text.len() <= 8192,
        "Invalid pattern size"
    );
    // C parses bare calls at translation-unit level as declarations. Select a complete expression.
    if lang == SupportLang::C && text.trim_end().ends_with(')') {
        let wrapper = format!("void f(void){{ {text}; }}");
        let tree = lang.ast_grep(&wrapper);
        if let Some(node) = tree
            .root()
            .dfs()
            .find(|node| node.kind() == "call_expression")
            && node.text() == text.trim()
        {
            return Ok(Pattern::contextual(&wrapper, "call_expression", lang)?);
        }
    }
    Pattern::try_new(text, lang).map_err(|e| anyhow::anyhow!("Invalid AST pattern: {e}"))
}
fn rewrite(
    source: &str,
    lang: SupportLang,
    rules: &[(Pattern, TemplateFix)],
    token: &CancellationToken,
) -> Result<Option<(String, usize)>> {
    let tree = lang.ast_grep(source);
    let root = tree.root();
    let mut edits = Vec::new();
    let mut inserted = 0;
    for (pattern, replacement) in rules {
        for hit in root.find_all(pattern) {
            pp_core::cancellation::check(token)?;
            let edit = hit.make_edit(pattern, replacement);
            if source.as_bytes()[edit.position..edit.position + edit.deleted_length]
                == edit.inserted_text
            {
                continue;
            }
            inserted += edit.inserted_text.len();
            ensure!(
                edits.len() < 1000 && inserted <= candidates::MAX_FILE,
                "Too many or too large replacements"
            );
            edits.push(edit);
        }
    }
    if edits.is_empty() {
        return Ok(None);
    }
    ensure!(
        !root.get_inner_node().has_error(),
        "Source contains syntax errors"
    );
    edits.sort_by_key(|e| e.position);
    let count = edits.len();
    let mut out = String::new();
    let mut cursor = 0;
    for e in edits {
        ensure!(
            cursor <= e.position && e.deleted_length > 0,
            "Overlapping or empty AST matches"
        );
        out.push_str(&source[cursor..e.position]);
        out.push_str(std::str::from_utf8(&e.inserted_text)?);
        cursor = e.position + e.deleted_length;
    }
    out.push_str(&source[cursor..]);
    ensure!(out.len() <= candidates::MAX_FILE, "Result too large");
    ensure!(
        !lang.ast_grep(&out).root().get_inner_node().has_error(),
        "Replacement produced syntax errors"
    );
    Ok(Some((out, count)))
}

impl Tools {
    pub(super) fn preview_paths(&self, args: &str) -> Vec<PathBuf> {
        let Ok(Edit::Apply { preview_id }) = serde_json::from_str(args) else {
            return Vec::new();
        };
        self.ast_preview
            .borrow()
            .as_ref()
            .filter(|p| p.id == preview_id)
            .map(|p| p.changes.iter().map(|c| self.cwd.join(&c.path)).collect())
            .unwrap_or_default()
    }

    pub(super) fn ast_search(
        &self,
        call: &ExecuteCall<'_, '_, '_>,
        policy: Policy,
    ) -> Result<Value> {
        let q: Query = serde_json::from_str(call.arguments)?;
        let lang = q.language.as_deref().map(language).transpose()?;
        let limit = q.limit.unwrap_or(30);
        ensure!((1..=100).contains(&limit), "Expected limit 1-100");
        ensure!(
            !q.pattern.trim().is_empty() && q.pattern.len() <= 8192,
            "Invalid pattern size"
        );
        let mut patterns = HashMap::new();
        if let Some(l) = lang {
            patterns.insert(l, compile(&q.pattern, l)?);
        }
        let mut matches = Vec::new();
        let mut skipped = 0;
        let mut seen = 0;
        let mut more = false;
        let truncated = self.scan_candidates(
            call,
            policy,
            false,
            |path| lang.is_none() || detect(path) == lang,
            |path, text| {
                let Some(l) = detect(path) else {
                    skipped += 1;
                    return Ok(true);
                };

                let pattern = match patterns.entry(l) {
                    std::collections::hash_map::Entry::Occupied(v) => v.into_mut(),
                    std::collections::hash_map::Entry::Vacant(v) => {
                        v.insert(compile(&q.pattern, l)?)
                    }
                };
                let tree = l.ast_grep(text);
                for hit in tree.root().find_all(&*pattern) {
                    pp_core::cancellation::check(call.cancellation)?;
                    seen += 1;
                    if seen <= q.skip {
                        continue;
                    }
                    if matches.len() == limit {
                        more = true;
                        return Ok(false);
                    }
                    let mut captures = BTreeMap::new();
                    let mut keys: Vec<_> = pattern.defined_vars().into_iter().collect();
                    keys.sort_unstable();
                    for key in keys.into_iter().take(32) {
                        let env = hit.get_env();
                        let value = if let Some(n) = env.get_match(key) {
                            clip(&n.text(), 512).to_owned()
                        } else {
                            env.get_multiple_matches(key)
                                .iter()
                                .take(8)
                                .map(|n| clip(&n.text(), 64).to_owned())
                                .collect::<Vec<_>>()
                                .join(", ")
                        };
                        captures.insert(key, value);
                    }
                    matches.push(json!({
                        "path":path,"language":l.to_string().to_lowercase(),
                        "start_line":hit.start_pos().line()+1,"end_line":hit.end_pos().line()+1,
                        "text":clip(&hit.text(),2048),"captures":captures
                    }));
                }
                Ok(true)
            },
        )?;
        Ok(
            json!({"ok":true,"matches":matches,"skipped_unsupported":skipped,"truncated":truncated,"next_skip":more.then(||q.skip+matches.len())}),
        )
    }

    pub(super) fn ast_edit(
        &self,
        call: &mut ExecuteCall<'_, '_, '_>,
        policy: Policy,
        permissions: PermissionMode,
        hook_ask: Option<&str>,
    ) -> Result<Value> {
        let (name, paths, ops) = match serde_json::from_str::<Edit>(call.arguments)? {
            Edit::Preview {
                language,
                paths,
                ops,
            } => (language, paths, ops),
            Edit::Apply { preview_id } => {
                let Some(preview) = self.ast_preview.take().filter(|preview| {
                    preview.id == preview_id
                        && permissions == preview.permission
                        && self.sandbox_status() == preview.sandbox
                }) else {
                    return Ok(
                        json!({"ok":false,"code":"stale_preview","error":"Preview missing or expired; preview again"}),
                    );
                };
                return self.apply_preview(call, policy, permissions, hook_ask, preview.changes);
            }
        };
        self.ast_preview.take();
        let lang = language(&name)?;
        ensure!(
            !paths.is_empty() && (1..=16).contains(&ops.len()),
            "Expected paths and 1-16 operations"
        );
        let rules = ops
            .into_iter()
            .map(|op| {
                let pattern = compile(&op.pattern, lang)?;
                ensure!(op.replacement.len() <= 8192, "Replacement too long");
                let fix = TemplateFix::try_new(&op.replacement, &lang)
                    .map_err(|_| anyhow::anyhow!("Invalid replacement"))?;
                ensure!(
                    fix.used_vars().is_subset(&pattern.defined_vars()),
                    "Unbound replacement variable"
                );
                Ok((pattern, fix))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut changes = Vec::new();
        let mut files = Vec::new();
        let mut total = 0;
        let mut size = 0;
        self.scan_candidates(
            call,
            policy,
            true,
            |path| detect(path) == Some(lang),
            |path, text| {
                let Some((after, count)) = rewrite(text, lang, &rules, call.cancellation)
                    .with_context(|| format!("Rewriting {path}"))?
                else {
                    return Ok(true);
                };
                total += count;
                size += text.len() + after.len();
                ensure!(
                    total <= 1000 && changes.len() < 50 && size <= 16 * 1024 * 1024,
                    "Preview too large; narrow paths"
                );
                self.activate_read_instructions(path)?;
                let identity = self
                    .workspace
                    .target(Path::new(path), false)?
                    .stat_optional()?
                    .context("Target disappeared")?;
                let patch = similar::TextDiff::from_lines(text, &after)
                    .unified_diff()
                    .header(path, path)
                    .to_string();
                files.push(json!({"path":path,"match_count":count,"diff":patch}));
                changes.push(Change {
                    path: path.into(),
                    before: text.to_owned(),
                    after,
                    identity,
                    count,
                });
                Ok(true)
            },
        )?;
        if changes.is_empty() {
            return Ok(json!({"ok":true,"changed":false,"match_count":0,"files":[]}));
        }
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|e| anyhow::anyhow!("{e}"))?;
        let id = format!("pv_{:032x}", u128::from_le_bytes(nonce));
        let result =
            json!({"ok":true,"changed":true,"preview_id":id,"match_count":total,"files":files});
        *self.ast_preview.borrow_mut() = Some(Preview {
            id,
            changes,
            permission: permissions,
            sandbox: self.sandbox_status(),
        });
        Ok(result)
    }

    fn apply_preview(
        &self,
        call: &mut ExecuteCall<'_, '_, '_>,
        policy: Policy,
        permissions: PermissionMode,
        hook_ask: Option<&str>,
        changes: Vec<Change>,
    ) -> Result<Value> {
        use permission::PathWriteKind as Kind;
        use pp_sandbox::WriteAccessCheck as Check;
        let mut roots = Vec::new();
        for c in &changes {
            let path = self.cwd.join(&c.path);
            if let Some(p) = &policy {
                p.check_read(&path)?;
            }
            let kind = policy.as_ref().map(|p| p.classify_write(&path));
            if let Some(Check::ImmutableDenied(msg)) = &kind {
                bail!("{msg}")
            }
            roots.push((path, kind));
        }
        let protected: Vec<_> = roots
            .iter()
            .map(|(p, _)| dispatch::protected_ancestor(&self.cwd, p))
            .collect();
        let targets: Vec<_> = roots
            .iter()
            .zip(&protected)
            .map(|((p, k), root)| {
                (
                    p.clone(),
                    match k {
                        Some(Check::NeedsProtectedApproval(path)) => Kind::Protected(path),
                        Some(Check::NeedsOutsideApproval(_)) => Kind::OutsideWorkspace,
                        Some(Check::NeedsReadOnlyApproval(_)) => Kind::ReadOnlyWorkspace,
                        _ => root
                            .as_deref()
                            .map_or(Kind::WorkspaceRegular, Kind::Protected),
                    },
                )
            })
            .collect();
        let verify = |c: &Change| -> Result<save::Target> {
            pp_core::cancellation::check(call.cancellation)?;
            self.check_instruction_path(&self.cwd.join(&c.path))?;
            let target = self.workspace.target(Path::new(&c.path), false)?;
            ensure!(
                target.stat_optional()? == Some(c.identity)
                    && target.read_bounded(candidates::MAX_FILE)? == c.before.as_bytes(),
                "Stale preview for {}; preview again",
                c.path
            );
            Ok(target)
        };
        let preflight = || -> Result<()> {
            for c in &changes {
                verify(c)?;
            }
            Ok(())
        };
        preflight()?;
        self.permission.authorize_ast_batch(
            permissions,
            &self.cwd,
            &targets,
            hook_ask,
            call.cancellation,
        )?;
        preflight()?;
        let mut applied = Vec::new();
        let mut warnings = Vec::new();
        let mut iter = changes.into_iter();
        while let Some(c) = iter.next() {
            let path = c.path.clone();
            let committed_before = applied.len();
            let result = verify(&c).and_then(|target| {
                self.commit_prepared(
                    &dispatch::FileMutationContext {
                        tool: "ast_edit",
                        call_id: call.call_id,
                        permissions,
                        sandbox: None,
                        hook_ask,
                        cancellation: call.cancellation,
                    },
                    dispatch::MutationTarget {
                        record_key: path.clone().into(),
                        is_external: false,
                        target,
                    },
                    call.emit,
                    |registry| registry.settings().diagnostics_on_edit,
                    |target, _| {
                        pp_core::cancellation::check(call.cancellation)?;
                        ensure!(
                            target.stat_optional()? == Some(c.identity),
                            "Target replaced"
                        );
                        let saved_warning =
                            target.save_if_unchanged(c.before.as_bytes(), c.after.as_bytes())?;
                        applied.push(json!({"path":path,"count":c.count}));
                        Ok(dispatch::StagedFileCommit {
                            original: diff::Original::Bytes(c.before.into_bytes()),
                            final_bytes: c.after.into_bytes(),
                            created: false,
                            saved_warning,
                            result: json!({"ok":true}),
                        })
                    },
                )
            });
            match result {
                Ok(value) => {
                    if let Some(w) = value.get("warning") {
                        warnings.push(w.clone())
                    }
                }
                Err(e) => {
                    let cancelled = e.is::<Cancelled>();
                    let committed = applied.len() > committed_before;
                    let pending = std::iter::once(path.clone())
                        .filter(|_| cancelled && !committed)
                        .chain(iter.map(|v| v.path))
                        .collect::<Vec<_>>();
                    let failed = if cancelled || committed {
                        Vec::new()
                    } else {
                        vec![path]
                    };
                    return Ok(json!({
                        "ok":false, "code":if cancelled{"cancelled"}else{"partial_apply"},
                        "cancelled":cancelled, "error":format!("{e:#}"), "applied":applied,
                        "failed":failed, "pending":pending, "warnings":warnings
                    }));
                }
            }
        }
        Ok(json!({"ok":true,"applied":applied,"failed":[],"pending":[],"warnings":warnings}))
    }
}
