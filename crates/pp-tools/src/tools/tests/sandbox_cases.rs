use super::super::Tools;
use pp_config::config::{EditMode, SandboxMode, SandboxSettings};
use pp_sandbox::{ProbeResult, Sandbox};
use std::path::Path;
use std::sync::Arc;

mod enforcement_cases;
mod policy_cases;

fn tools_with_sandbox(
    dir: &tempfile::TempDir,
    home: &Path,
    mode: SandboxMode,
    probe: ProbeResult,
) -> Tools {
    let mut tools = Tools::new(dir.path().to_path_buf(), EditMode::Replace).unwrap();
    tools.set_cache_home(home);
    tools.set_sandbox(Arc::new(Sandbox::with_probe_for_test(
        SandboxSettings {
            mode,
            allow_read: vec!["~/.ssh/known_hosts".into()],
            ..Default::default()
        },
        dir.path(),
        Some(home),
        Some(Path::new("/tmp")),
        probe,
    )));
    tools
}
