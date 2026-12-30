//! Bounded workspace traversal common to structural matching and local retrieval.
use super::*;
use std::{collections::BTreeSet, path::Component, sync::Arc};
pub(super) type Policy = Option<Arc<pp_sandbox::Policy>>;
pub(super) const MAX_FILE: usize = 2 * 1024 * 1024;

pub(super) fn default_paths() -> Vec<String> {
    vec![".".into()]
}
pub(super) fn paths_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":32,"items":{"type":"string","minLength":1},"uniqueItems":true})
}
pub(super) fn clip(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit)]
}

impl Tools {
    pub(super) fn candidate_roots(&self, arguments: &str) -> Result<Vec<PathBuf>> {
        #[derive(Deserialize)]
        struct Scope {
            #[serde(default = "default_paths")]
            paths: Vec<String>,
        }
        let scope: Scope = serde_json::from_str(arguments)?;
        ensure!(
            (1..=32).contains(&scope.paths.len()),
            "Expected 1-32 workspace paths"
        );
        scope
            .paths
            .into_iter()
            .map(|raw| {
                ensure!(
                    !raw.is_empty() && !raw.contains("://"),
                    "Expected workspace path"
                );
                let mut path = self.cwd.clone();
                for part in Path::new(&raw).components() {
                    match part {
                        Component::CurDir => continue,
                        Component::Normal(segment) => path.push(segment),
                        _ => bail!("Expected relative workspace path without traversal"),
                    }
                }
                Ok(path)
            })
            .collect()
    }

    pub(super) fn scan_candidates(
        &self,
        call: &ExecuteCall<'_, '_, '_>,
        policy: Policy,
        edit: bool,
        include: impl Fn(&str) -> bool,
        mut visit: impl FnMut(&str, &str) -> Result<bool>,
    ) -> Result<bool> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut paths = BTreeSet::new();
        let mut truncated = false;
        'roots: for root in self.candidate_roots(call.arguments)? {
            if let Some(p) = &policy {
                p.check_read(&root)?;
            }
            let mut cursor = self.cwd.clone();
            for part in root.strip_prefix(&self.cwd)? {
                cursor.push(part);
                ensure!(
                    !cursor.symlink_metadata()?.is_symlink(),
                    "Symlink in search path"
                );
            }
            let can_contain_denied = policy
                .as_ref()
                .is_some_and(|p| p.can_contain_denied_read(&root));
            let filter = policy.clone();
            let walk = rg::walk_builder(&root, true)
                .hidden(true)
                .sort_by_file_path(|a, b| a.cmp(b))
                .filter_entry(move |entry| {
                    !sandbox_denied_entry(filter.as_deref(), can_contain_denied, entry)
                })
                .build();
            let mut checked = 0usize;
            for entry in walk {
                if checked & 0x3f == 0 {
                    pp_core::cancellation::check(call.cancellation)?;
                    if Instant::now() >= deadline {
                        truncated = true;
                        break 'roots;
                    }
                }
                checked = checked.wrapping_add(1);
                let entry = match entry {
                    Ok(e) => e,
                    Err(e) if edit => return Err(e.into()),
                    Err(_) => {
                        truncated = true;
                        continue;
                    }
                };
                if !entry.file_type().is_some_and(|t| t.is_file()) {
                    continue;
                }
                let name = entry.path().strip_prefix(&self.cwd)?;
                let Some(path) = name.to_str() else {
                    ensure!(!edit, "Non UTF-8 path");
                    continue;
                };
                if !include(path) {
                    continue;
                }
                if can_contain_denied
                    && let Some(p) = &policy
                    && p.check_read(entry.path()).is_err()
                {
                    continue;
                }
                if paths.len() == 2000 && !paths.contains(path) {
                    truncated = true;
                    break 'roots;
                }
                paths.insert(path.to_owned());
            }
        }
        for path in paths {
            pp_core::cancellation::check(call.cancellation)?;
            if Instant::now() >= deadline {
                truncated = true;
                break;
            }
            let abs = self.cwd.join(&path);
            let bytes = match self
                .workspace
                .target(Path::new(&path), false)
                .and_then(|f| f.read_bounded(MAX_FILE))
            {
                Ok(bytes) => bytes,
                Err(e) if edit => return Err(e),
                Err(_) => {
                    truncated = true;
                    continue;
                }
            };
            if let Some(p) = &policy {
                p.check_read(&abs)?;
            }
            if bytes.len() > MAX_FILE {
                truncated = true;
                continue;
            }
            let Ok(text) = std::str::from_utf8(&bytes) else {
                ensure!(
                    !edit || super::ast::detect(&path).is_none(),
                    "Invalid UTF-8 in {path}"
                );
                continue;
            };
            if text.contains('\0') {
                ensure!(
                    !edit || super::ast::detect(&path).is_none(),
                    "Binary input in {path}"
                );
                continue;
            }
            if !visit(&path, text)? {
                truncated = true;
                break;
            }
        }
        ensure!(
            !edit || (!truncated && Instant::now() < deadline),
            "Incomplete AST scan; narrow the preview scope"
        );
        Ok(truncated)
    }
}
