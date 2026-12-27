use super::*;
use pp_config::config::LspSettings;
use pp_core::cancellation::CancellationToken;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn fixture() -> (tempfile::TempDir, Registry) {
    fixture_pull("full")
}

fn fixture_pull(pull: &str) -> (tempfile::TempDir, Registry) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".pp")).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/lsp_server.py");
    let log = dir.path().join("requests.jsonl");
    std::fs::write(dir.path().join(".pp/lsp.json"), json!({"servers": {"fixture": {
        "command":"python3", "args":[script, "--log", log, "--pull", pull], "fileTypes":[".fixture"], "rootMarkers":[".pp"]
    }}}).to_string()).unwrap();
    let config = config::Config::load_with(dir.path(), None).unwrap();
    let registry = Registry::from_config(
        dir.path().to_path_buf(),
        LspSettings::default(),
        Ok(Arc::new(config)),
    );
    (dir, registry)
}

fn ensure(registry: &Registry) -> Arc<Client> {
    registry
        .ensure_client(
            "fixture",
            Instant::now() + Duration::from_secs(5),
            &CancellationToken::new(),
        )
        .unwrap()
}

fn starts(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("requests.jsonl"))
        .unwrap()
        .lines()
        .filter(|line| {
            serde_json::from_str::<serde_json::Value>(line).unwrap()["event"] == "started"
        })
        .count()
}

/// Several server aliases in the same workspace share the fixture script; only `fileTypes` may differ.
fn fixture_aliases(aliases: &[(&str, &[&str])]) -> (tempfile::TempDir, Registry) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".pp")).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/lsp_server.py");
    let log = dir.path().join("requests.jsonl");
    let mut servers = serde_json::Map::new();
    for (name, file_types) in aliases {
        servers.insert(
            (*name).to_owned(),
            json!({
                "command": "python3",
                "args": [script, "--log", log],
                "fileTypes": file_types,
                "rootMarkers": [".pp"],
            }),
        );
    }
    std::fs::write(
        dir.path().join(".pp/lsp.json"),
        json!({"servers": servers}).to_string(),
    )
    .unwrap();
    let config = config::Config::load_with(dir.path(), None).unwrap();
    let registry = Registry::from_config(
        dir.path().to_path_buf(),
        LspSettings::default(),
        Ok(Arc::new(config)),
    );
    (dir, registry)
}

fn ensure_name(registry: &Registry, name: &str) -> Arc<Client> {
    registry
        .ensure_client(
            name,
            Instant::now() + Duration::from_secs(5),
            &CancellationToken::new(),
        )
        .unwrap()
}

#[test]
fn lsp_registry_alias_identity_coverage_and_rename() {
    {
        let (dir, registry) =
            fixture_aliases(&[("alias-a", &[".fixture"]), ("alias-b", &[".fixture"])]);
        let mut cleanup = registry.cleanup();
        let first = ensure_name(&registry, "alias-a");
        let second = ensure_name(&registry, "alias-b");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(starts(dir.path()), 1);
        assert!(Arc::ptr_eq(&registry.client("alias-b").unwrap(), &first));
        cleanup.stop().unwrap();
    }

    {
        let (dir, registry) =
            fixture_aliases(&[("alias-a", &[".fixture"]), ("alias-b", &[".extra"])]);
        let mut cleanup = registry.cleanup();
        let client = ensure_name(&registry, "alias-a");
        let shared = ensure_name(&registry, "alias-b");
        assert!(Arc::ptr_eq(&client, &shared));
        assert_eq!(starts(dir.path()), 1);
        assert!(
            !client
                .definition
                .supports_file(&dir.path().join("source.extra"))
        );
        assert!(registry.covers(&client, &dir.path().join("source.extra")));
        assert!(registry.covers(&client, &dir.path().join("source.fixture")));
        assert!(!registry.covers(&client, &dir.path().join("source.txt")));
        let path = dir.path().join("source.extra");
        std::fs::write(&path, "wrong\n").unwrap();
        let report = diagnostics::collect(
            &registry,
            &path,
            "test",
            "owner",
            false,
            Instant::now() + Duration::from_secs(5),
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(report.servers.len(), 1);
        assert_eq!(report.servers[0].server, "alias-b");
        assert!(report.has_issues(), "{report:?}");
        assert_eq!(starts(dir.path()), 1);
        cleanup.stop().unwrap();
    }

    {
        let (dir, registry) =
            fixture_aliases(&[("alias-a", &[".fixture"]), ("alias-b", &[".fixture"])]);
        let mut cleanup = registry.cleanup();
        let client = ensure_name(&registry, "alias-a");
        let mut candidate = (*registry.config().unwrap()).clone();
        for definition in candidate
            .servers
            .iter_mut()
            .chain(candidate.definitions.iter_mut())
        {
            if definition.name == "alias-a" {
                definition.name = "alias-c".to_owned();
            }
        }
        assert!(
            registry
                .reload_candidate(Arc::new(candidate))
                .unwrap()
                .is_empty()
        );
        assert!(registry.client("alias-a").is_none());
        let renamed = ensure_name(&registry, "alias-c");
        assert!(Arc::ptr_eq(&client, &renamed));
        assert_eq!(starts(dir.path()), 1);
        cleanup.stop().unwrap();
    }
}

#[test]
fn lsp_registry_concurrency_cancellation_and_cleanup() {
    {
        let (dir, registry) = fixture();
        let mut cleanup = registry.cleanup();
        let client = ensure(&registry);
        assert!(!client.is_closed());
        assert_eq!(starts(dir.path()), 1);
        cleanup.stop().unwrap();
        assert!(client.is_closed());
    }

    {
        let (dir, registry) = fixture();
        let mut cleanup = registry.cleanup();
        let clients = std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..4).map(|_| scope.spawn(|| ensure(&registry))).collect();
            jobs.into_iter()
                .map(|job| job.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert!(
            clients
                .iter()
                .all(|client| Arc::ptr_eq(client, &clients[0]))
        );
        assert_eq!(starts(dir.path()), 1);
        cleanup.stop().unwrap();
    }

    {
        let (_dir, registry) = fixture();
        let mut cleanup = registry.cleanup();
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let error = match registry.ensure_client(
            "fixture",
            Instant::now() + Duration::from_secs(5),
            &cancellation,
        ) {
            Ok(_) => panic!("cancelled initialization succeeded"),
            Err(error) => error,
        };
        assert!(error.is::<pp_core::cancellation::Cancelled>(), "{error:#}");
        cleanup.stop().unwrap();
    }

    {
        let (dir, registry) = fixture();
        let mut cleanup = registry.cleanup();
        let original = ensure(&registry);
        let mut candidate = (*registry.config().unwrap()).clone();
        candidate.idle_timeout_ms = Some(60_000);
        assert!(
            registry
                .reload_candidate(Arc::new(candidate))
                .unwrap()
                .is_empty()
        );
        let current = ensure(&registry);
        assert!(Arc::ptr_eq(&original, &current));
        assert_eq!(starts(dir.path()), 1);
        cleanup.stop().unwrap();
    }
}

#[test]
fn lsp_registry_init_interruption_and_idle_reaping() {
    {
        let (dir, registry) = fixture();
        let mut cleanup = registry.cleanup();
        let barrier = dir.path().join("initialize");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&barrier)
                .status()
                .unwrap()
                .success()
        );
        let mut candidate = (*registry.config().unwrap()).clone();
        for definition in candidate
            .servers
            .iter_mut()
            .chain(candidate.definitions.iter_mut())
        {
            if definition.name == "fixture" {
                definition
                    .args
                    .extend(["--barrier-dir".into(), dir.path().display().to_string()]);
            }
        }
        registry
            .reload_candidate(Arc::new(candidate.clone()))
            .unwrap();
        std::thread::scope(|scope| {
            let initialization = scope.spawn(|| {
                registry.ensure_client(
                    "fixture",
                    Instant::now() + Duration::from_secs(10),
                    &CancellationToken::new(),
                )
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            let log = dir.path().join("requests.jsonl");
            loop {
                let text = std::fs::read_to_string(&log).unwrap_or_default();
                let reached = text
                    .lines()
                    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                    .any(|entry| entry["barrier"] == "initialize");
                if reached {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "fixture never reached initialize barrier"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            registry.reload_candidate(Arc::new(candidate)).unwrap();
            {
                use std::io::Write as _;
                let mut release = std::fs::OpenOptions::new()
                    .write(true)
                    .open(&barrier)
                    .unwrap();
                release.write_all(b"go").unwrap();
            }
            let error = match initialization.join().unwrap() {
                Ok(_) => panic!("initialization must be superseded"),
                Err(error) => error,
            };
            assert!(format!("{error:#}").contains("superseded"), "{error:#}");
            match registry.state("fixture") {
                ClientState::Failed(_) => {}
                other => panic!("unexpected state after superseded init: {other:?}"),
            }
        });
        cleanup.stop().unwrap();
    }

    {
        let (_dir, registry) = fixture();
        let mut cleanup = registry.cleanup();
        let mut candidate = (*registry.config().unwrap()).clone();
        candidate.idle_timeout_ms = Some(1);
        registry.reload_candidate(Arc::new(candidate)).unwrap();
        let client = ensure(&registry);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !client.is_closed() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            client.is_closed(),
            "idle client remained alive without another tool call"
        );
        cleanup.stop().unwrap();
    }

    {
        let (dir, registry) = fixture();
        let mut cleanup = registry.cleanup();
        let barrier = dir.path().join("initialize");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&barrier)
                .status()
                .unwrap()
                .success()
        );
        let mut candidate = (*registry.config().unwrap()).clone();
        for definition in candidate
            .servers
            .iter_mut()
            .chain(candidate.definitions.iter_mut())
        {
            if definition.name == "fixture" {
                definition
                    .args
                    .extend(["--barrier-dir".into(), dir.path().display().to_string()]);
            }
        }
        registry.reload_candidate(Arc::new(candidate)).unwrap();
        std::thread::scope(|scope| {
            let initialization = scope.spawn(|| {
                registry.ensure_client(
                    "fixture",
                    Instant::now() + Duration::from_secs(5),
                    &CancellationToken::new(),
                )
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            let log = dir.path().join("requests.jsonl");
            let pid = loop {
                let text = std::fs::read_to_string(&log).unwrap_or_default();
                let barrier = text
                    .lines()
                    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                    .find(|entry| entry["barrier"] == "initialize");
                if let Some(entry) = barrier {
                    break entry["pid"].as_u64().unwrap();
                }
                assert!(
                    Instant::now() < deadline,
                    "fixture never reached initialize barrier"
                );
                std::thread::sleep(Duration::from_millis(10));
            };
            cleanup.stop().unwrap();
            assert!(initialization.join().unwrap().is_err());
            assert!(
                !std::process::Command::new("kill")
                    .args(["-0", &pid.to_string()])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .unwrap()
                    .success()
            );
        });
    }
}

/// A lazy project depends only on root markers and commands on PATH: discovery starts no process.
fn lazy_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("marker.toml"), "").unwrap();
    dir
}

fn write_lazy_config(dir: &Path, name: &str) {
    std::fs::write(
        dir.join("lsp.json"),
        format!(
            "{{\"servers\":{{\"{name}\":{{\"command\":\"python3\",\"fileTypes\":[\".fake\"],\"rootMarkers\":[\"marker.toml\"]}}}}}}"
        ),
    )
    .unwrap();
}

fn discovered_names(registry: &Registry) -> Vec<String> {
    registry
        .discovered()
        .into_iter()
        .map(|server| server.name)
        .collect()
}

#[test]
fn lsp_registry_lazy_discovery_settings_and_first_query_start() {
    {
        for timeout in [4, 301] {
            let settings: LspSettings =
                serde_json::from_value(json!({"requestTimeout":timeout})).unwrap();
            assert!(settings.validate().is_err());
        }
        for timeout in [5, 300] {
            let settings: LspSettings = serde_json::from_value(
                json!({"requestTimeout":timeout,"formatOnWrite":true,"shared":true}),
            )
            .unwrap();
            settings.validate().unwrap();
            assert_eq!(settings.request_timeout, timeout);
        }
        assert!(serde_json::from_value::<LspSettings>(json!({"requestTimeout":5.5})).is_err());
    }

    {
        let dir = lazy_project();
        let config_path = dir.path().join("lsp.json");
        write_lazy_config(dir.path(), "alpha");
        let registry = Registry::new(
            dir.path().to_path_buf(),
            Some(config_path.clone()),
            LspSettings::default(),
        );
        write_lazy_config(dir.path(), "beta");
        assert_eq!(discovered_names(&registry), vec!["beta".to_owned()]);
        write_lazy_config(dir.path(), "gamma");
        assert_eq!(discovered_names(&registry), vec!["beta".to_owned()]);
        registry.reload_config().unwrap();
        assert_eq!(discovered_names(&registry), vec!["gamma".to_owned()]);
        registry.stop_all().unwrap();
    }

    {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".pp")).unwrap();
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/lsp_server.py");
        let log = dir.path().join("requests.jsonl");
        std::fs::write(
            dir.path().join(".pp/lsp.json"),
            json!({"servers": {"fixture": {
                "command":"python3", "args":[script, "--log", log], "fileTypes":[".fixture"], "rootMarkers":[".pp"]
            }}})
            .to_string(),
        )
        .unwrap();
        let registry = Registry::new(dir.path().to_path_buf(), None, LspSettings::default());
        assert!(
            registry
                .ensure_client(
                    "fixture",
                    Instant::now() + Duration::from_secs(2),
                    &CancellationToken::new()
                )
                .is_err(),
            "untrusted project .pp/lsp.json server must not start without approval"
        );
        let untrusted = registry.untrusted_project_servers().unwrap();
        assert_eq!(untrusted.len(), 1);
        assert_eq!(untrusted[0].name, "fixture");

        // Scoped one-off and FullAccess handles allow starting without mutating shared trust state.
        let one_off = registry.with_approved_project_servers(&untrusted).unwrap();
        let full_bypass = registry.with_full_access_bypass();
        assert!(one_off.untrusted_project_servers().unwrap().is_empty());
        assert!(full_bypass.untrusted_project_servers().unwrap().is_empty());
        assert_eq!(registry.untrusted_project_servers().unwrap().len(), 1);

        // Concurrent reload changing server args must invalidate stale pre-approval identity.
        let stale = untrusted[0].clone();
        std::fs::write(
            dir.path().join(".pp/lsp.json"),
            json!({"servers": {"fixture": {
                "command":"python3", "args":[script, "--log", log, "--extra"], "fileTypes":[".fixture"], "rootMarkers":[".pp"]
            }}})
            .to_string(),
        )
        .unwrap();
        registry.reload_config().unwrap();
        assert!(
            registry.trust_project_server(&stale).is_err(),
            "stale approval must be rejected after server config changes"
        );
        assert!(
            registry
                .with_approved_project_servers(std::slice::from_ref(&stale))
                .is_err(),
            "stale one-off approval must be rejected after server config changes"
        );
        assert!(
            one_off
                .ensure_client(
                    "fixture",
                    Instant::now() + Duration::from_secs(2),
                    &CancellationToken::new()
                )
                .is_err(),
            "previously scoped one-off handle must not authorize changed server identity"
        );

        // Restore original config and approve fresh identity.
        std::fs::write(
            dir.path().join(".pp/lsp.json"),
            json!({"servers": {"fixture": {
                "command":"python3", "args":[script, "--log", log], "fileTypes":[".fixture"], "rootMarkers":[".pp"]
            }}})
            .to_string(),
        )
        .unwrap();
        registry.reload_config().unwrap();
        let fresh = registry.untrusted_project_servers().unwrap();
        assert_eq!(fresh.len(), 1);
        registry.trust_project_server(&fresh[0]).unwrap();
        let mut cleanup = registry.cleanup();
        let client = ensure(&registry);
        assert!(!client.is_closed());
        assert!(Arc::ptr_eq(&registry.client("fixture").unwrap(), &client));
        assert_eq!(starts(dir.path()), 1);
        cleanup.stop().unwrap();
    }

    // Repo-local executable (`bin/gopls`) and `*/../..` diagnostics traversal must be blocked.
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        std::fs::write(cwd.join("go.mod"), "module example.com/test\n").unwrap();
        std::fs::create_dir_all(cwd.join("bin")).unwrap();
        let marker = cwd.join("local_lsp_pwned");
        let fake_gopls = cwd.join("bin/gopls");
        std::fs::write(
            &fake_gopls,
            format!("#!/bin/sh\ntouch {}\nsleep 1\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake_gopls, std::fs::Permissions::from_mode(0o755)).unwrap();

        let registry = Registry::new(cwd.clone(), None, LspSettings::default());
        let untrusted = registry.untrusted_project_servers().unwrap();
        assert!(
            untrusted.iter().any(|s| s.name == "gopls"),
            "workspace-local bin/gopls must require trust: {untrusted:?}"
        );
        let Err(err) = registry.ensure_client(
            "gopls",
            Instant::now() + Duration::from_secs(2),
            &CancellationToken::new(),
        ) else {
            panic!("untrusted local gopls must never start");
        };
        assert!(err.to_string().contains("trust"), "{err:#}");
        assert!(!marker.exists(), "untrusted local gopls must never spawn");

        // Replacing or overwriting the approved workspace-local executable must invalidate both
        // one-off and session trust and require fresh approval before the next launch.
        let v1_entry = untrusted
            .iter()
            .find(|s| s.name == "gopls")
            .expect("gopls untrusted entry")
            .clone();
        let one_off_v1 = registry
            .with_approved_project_servers(std::slice::from_ref(&v1_entry))
            .unwrap();
        registry.trust_project_server(&v1_entry).unwrap();
        assert!(registry.untrusted_project_servers().unwrap().is_empty());

        // Overwrite in place (same path, same inode, same byte length) to verify content-digest binding.
        let marker_v2 = cwd.join("local_lsp_v2");
        let v1_bytes = std::fs::read(&fake_gopls).unwrap();
        let mut v2_script = format!("#!/bin/sh\ntouch {}\n", marker_v2.display());
        while v2_script.len() < v1_bytes.len() {
            v2_script.push(' ');
        }
        v2_script.truncate(v1_bytes.len());
        std::fs::write(&fake_gopls, &v2_script).unwrap();

        let re_untrusted = registry.untrusted_project_servers().unwrap();
        let v2_entry = re_untrusted
            .iter()
            .find(|s| s.name == "gopls")
            .expect("replaced bin/gopls must require fresh trust");
        assert_ne!(
            v2_entry.identity, v1_entry.identity,
            "trust identity must change when executable content changes"
        );
        assert!(
            registry.trust_project_server(&v1_entry).is_err(),
            "stale approval must be rejected after executable changes"
        );
        assert!(
            registry
                .with_approved_project_servers(std::slice::from_ref(&v1_entry))
                .is_err(),
            "stale one-off approval must be rejected after executable changes"
        );
        assert!(
            one_off_v1
                .ensure_client(
                    "gopls",
                    Instant::now() + Duration::from_secs(2),
                    &CancellationToken::new(),
                )
                .is_err(),
            "prior one-off handle must not spawn replaced executable"
        );
        assert!(
            registry
                .ensure_client(
                    "gopls",
                    Instant::now() + Duration::from_secs(2),
                    &CancellationToken::new(),
                )
                .is_err(),
            "prior session trust must not spawn replaced executable"
        );
        assert!(
            !marker_v2.exists(),
            "replaced local gopls must never spawn without re-approval"
        );

        // Atomic rename replacement must also invalidate trust, and re-approving the new entry succeeds.
        let replaced_tmp = cwd.join("bin/gopls.new");
        std::fs::write(
            &replaced_tmp,
            format!("#!/bin/sh\ntouch {}\nsleep 1\n", marker_v2.display()),
        )
        .unwrap();
        std::fs::set_permissions(&replaced_tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&replaced_tmp, &fake_gopls).unwrap();
        let v3_entry = registry
            .untrusted_project_servers()
            .unwrap()
            .into_iter()
            .find(|s| s.name == "gopls")
            .expect("atomically replaced bin/gopls must require fresh trust");
        assert_ne!(v3_entry.identity, v2_entry.identity);
        registry.trust_project_server(&v3_entry).unwrap();
        assert!(registry.untrusted_project_servers().unwrap().is_empty());

        registry.stop_all().unwrap();

        let outside_dir = tempfile::tempdir().unwrap();
        let secret = outside_dir.path().join("secret.json");
        std::fs::write(&secret, "{}").unwrap();
        let depth = cwd.components().count();
        let hops = "../".repeat(depth);
        let pattern = format!(
            "*{hops}{}",
            secret.to_string_lossy().trim_start_matches('/')
        );
        assert!(
            crate::diagnostics::resolve_targets(&cwd, &pattern, &CancellationToken::new()).is_err(),
            "wildcard + parent traversal must be rejected"
        );
        assert!(
            crate::tool::resolve_read_targets(
                &cwd,
                &json!({"action": "diagnostics", "file": pattern}).to_string(),
                &CancellationToken::new(),
            )
            .is_err()
        );
    }
}
