//! JavaScript runtime discovery (Bun preferred, Node.js fallback) and lightweight probe cache.

use crate::runtime::{expand_tilde, filter_env, is_executable_file, sandbox_cache_key};
use anyhow::{Result, bail};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const JS_PROBE_SCRIPT: &str = r#"
const vm = require("node:vm");
if (typeof vm.createContext !== "function" || typeof vm.runInContext !== "function") {
  process.exit(2);
}
if (typeof Bun !== "undefined") {
  process.stdout.write("bun\n");
  process.exit(0);
}
const major = parseInt(((process.versions && process.versions.node) || "").split(".")[0], 10);
if (!Number.isFinite(major) || major < 18) {
  process.exit(3);
}
process.stdout.write("node\n");
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JsRuntimeKind {
    Bun,
    Node,
}

impl JsRuntimeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bun => "bun",
            Self::Node => "node",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Bun => "Bun",
            Self::Node => "Node.js",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsRuntime {
    pub kind: JsRuntimeKind,
    pub executable: PathBuf,
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct JsProbeCacheKey {
    cwd: Option<PathBuf>,
    runtime_override: Option<String>,
    sandbox: Option<(u8, u64)>,
    path: Option<String>,
    bun_install: Option<String>,
    home: Option<String>,
}

fn js_probe_cache() -> &'static Mutex<HashMap<JsProbeCacheKey, JsRuntime>> {
    static CACHE: OnceLock<Mutex<HashMap<JsProbeCacheKey, JsRuntime>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn find_on_path(bin: &str, path_var: Option<&str>) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Some(path_var) = path_var else {
        return found;
    };
    for dir in env::split_paths(path_var) {
        let candidate = dir.join(bin);
        if is_executable_file(&candidate) {
            found.push(candidate);
        }
    }
    found
}

fn resolve_explicit_candidate(
    raw: &str,
    cwd: &Path,
    base_env: &BTreeMap<String, String>,
) -> Vec<PathBuf> {
    let trimmed = raw.trim();
    let home = base_env.get("HOME").map(String::as_str);
    let expanded = expand_tilde(trimmed, home);
    if expanded.is_absolute() {
        return vec![expanded];
    }
    // Bare binary names (such as "node" / "bun") must resolve only from PATH, never from cwd;
    // names containing a path separator or `~` resolve as explicit paths.
    let has_separator = trimmed.contains('/') || trimmed.contains('\\');
    if !has_separator && !trimmed.starts_with('~') {
        return find_on_path(trimmed, base_env.get("PATH").map(String::as_str));
    }
    vec![cwd.join(expanded)]
}

/// Probe candidates lazily in priority order, returning as soon as the first working runtime is
/// found instead of stating every remaining `PATH` directory up front.
fn probe_candidates_lazy(
    cwd: &Path,
    runtime_override: Option<&str>,
    base_env: &BTreeMap<String, String>,
    sandbox: Option<&pp_sandbox::Policy>,
) -> Result<(JsRuntimeKind, PathBuf)> {
    let mut seen = HashSet::new();
    let mut tried_any = false;
    let mut failures = Vec::new();
    let mut try_one =
        |candidate: PathBuf, require_exec: bool| -> Option<(JsRuntimeKind, PathBuf)> {
            if require_exec && !is_executable_file(&candidate) {
                return None;
            }
            if !seen.insert(candidate.clone()) {
                return None;
            }
            tried_any = true;
            match probe_candidate(&candidate, cwd, base_env, sandbox) {
                Ok(kind) => Some((kind, candidate)),
                Err(error) => {
                    failures.push(format!("{error:#}"));
                    None
                }
            }
        };

    if let Some(explicit) = runtime_override.map(str::trim).filter(|s| !s.is_empty()) {
        for candidate in resolve_explicit_candidate(explicit, cwd, base_env) {
            if let Some(found) = try_one(candidate, false) {
                return Ok(found);
            }
        }
    } else {
        // 1. Bun first: $BUN_INSTALL/bin/bun -> bun on PATH -> $HOME/.bun/bin/bun
        if let Some(bun_install) = base_env.get("BUN_INSTALL").filter(|s| !s.is_empty())
            && let Some(found) = try_one(PathBuf::from(bun_install).join("bin/bun"), true)
        {
            return Ok(found);
        }
        let path_env = base_env.get("PATH").map(String::as_str);
        if let Some(path_env) = path_env {
            for dir in env::split_paths(path_env) {
                if let Some(found) = try_one(dir.join("bun"), true) {
                    return Ok(found);
                }
            }
        }
        if let Some(home) = base_env.get("HOME").filter(|s| !s.is_empty())
            && let Some(found) = try_one(PathBuf::from(home).join(".bun/bin/bun"), true)
        {
            return Ok(found);
        }
        // 2. Node.js fallback (>= 18): node on PATH
        if let Some(path_env) = path_env {
            for dir in env::split_paths(path_env) {
                if let Some(found) = try_one(dir.join("node"), true) {
                    return Ok(found);
                }
            }
        }
    }

    if !tried_any {
        bail!(
            "Bun or Node.js >= 18 executable not found on PATH; configure eval.js_runtime if needed"
        );
    }
    bail!(
        "No working Bun or Node.js >= 18 runtime found ({})",
        failures.join("; ")
    )
}

fn probe_candidate(
    executable: &Path,
    cwd: &Path,
    env_map: &BTreeMap<String, String>,
    sandbox: Option<&pp_sandbox::Policy>,
) -> Result<JsRuntimeKind> {
    let output = crate::runtime::run_probe(
        executable,
        &["-e", JS_PROBE_SCRIPT],
        cwd,
        env_map,
        true,
        sandbox,
    )?;
    if output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        return match stdout.trim() {
            "bun" => Ok(JsRuntimeKind::Bun),
            "node" => Ok(JsRuntimeKind::Node),
            other => bail!(
                "{} returned unexpected probe output: {other:?}",
                executable.display()
            ),
        };
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let detail = if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    };
    bail!(
        "{} exited with status {} (Bun or Node.js >= 18 with node:vm required){detail}",
        executable.display(),
        output.status
    );
}

/// Probe for an available JavaScript runtime (Bun preferred, Node.js >= 18 fallback); successful results are cached per environment key.
pub fn probe_js(cwd: &Path, runtime_override: Option<&str>) -> Result<JsRuntime> {
    probe_js_with_sandbox(cwd, runtime_override, None)
}

pub fn probe_js_with_sandbox(
    cwd: &Path,
    runtime_override: Option<&str>,
    sandbox: Option<&pp_sandbox::Policy>,
) -> Result<JsRuntime> {
    let base_env = filter_env(env::vars());
    probe_js_with_env(cwd, runtime_override, base_env, true, sandbox)
}

pub(crate) fn probe_js_with_env(
    cwd: &Path,
    runtime_override: Option<&str>,
    base_env: BTreeMap<String, String>,
    use_cache: bool,
    sandbox: Option<&pp_sandbox::Policy>,
) -> Result<JsRuntime> {
    let trimmed_override = runtime_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let cwd_sensitive = trimmed_override.as_deref().is_some_and(|raw| {
        let home = base_env.get("HOME").map(String::as_str);
        !expand_tilde(raw, home).is_absolute()
    });
    let key = JsProbeCacheKey {
        cwd: cwd_sensitive.then(|| cwd.to_path_buf()),
        runtime_override: trimmed_override,
        sandbox: sandbox_cache_key(sandbox),
        path: base_env.get("PATH").cloned(),
        bun_install: base_env.get("BUN_INSTALL").cloned(),
        home: base_env.get("HOME").cloned(),
    };
    if use_cache
        && let Ok(guard) = js_probe_cache().lock()
        && let Some(cached) = guard.get(&key)
        && is_executable_file(&cached.executable)
    {
        return Ok(cached.clone());
    }

    let (kind, executable) = probe_candidates_lazy(cwd, runtime_override, &base_env, sandbox)?;
    let runtime = JsRuntime {
        kind,
        executable,
        env: base_env,
    };
    if use_cache && let Ok(mut guard) = js_probe_cache().lock() {
        guard.insert(key, runtime.clone());
    }
    Ok(runtime)
}
