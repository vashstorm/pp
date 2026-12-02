use super::*;

#[test]
fn permission_cli_defaults_to_manual_and_enforces_mode_gates() {
    let home = tempfile::tempdir().unwrap();
    write_settings(
        home.path(),
        "tools: { sandbox: { mode: auto, network: false } }",
    )
    .unwrap();
    std::fs::write(
        config_path(home.path(), "models.yml"),
        "providers:\n  fixture:\n    protocol: completion\n    api_key: fixture-key\n    base_url: http://127.0.0.1:9/v1\n    models:\n      primary:\n        model: fixture-model\n",
    )
    .unwrap();

    // 1. The default start is Manual (manual) and does not persist anything to permission.toml.
    let default_out = Cli::spawn(home.path(), &["/permissions"], &[]).finish();
    assert!(default_out.status.success(), "{default_out:?}");
    let default_err = String::from_utf8_lossy(&default_out.stderr);
    assert!(
        default_err.contains("Permission mode: Manual (manual)"),
        "{default_err}"
    );
    assert!(
        default_err.contains("network=off (loopback only)")
            || default_err.contains("network=isolated"),
        "{default_err}"
    );

    // 2. Both `--yolo` and `--permission-mode fullAccess` switch to Full Access (fullAccess) and disable the sandbox.
    for args in [
        vec!["--yolo", "/permissions"],
        vec!["--permission-mode", "fullAccess", "/permissions"],
    ] {
        let output = Cli::spawn(home.path(), &args, &[]).finish();
        assert!(output.status.success(), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Permission mode: Full Access (fullAccess)"),
            "{stderr}"
        );
        assert!(stderr.contains("effective=off, configured=off"), "{stderr}");
        assert!(stderr.contains("network=unrestricted"), "{stderr}");
    }

    // 3. Switching to `/permissions fullAccess` fails unless started with `--yolo` or `--permission-mode fullAccess`.
    let denied_full = Cli::spawn(home.path(), &["/permissions fullAccess"], &[]).finish();
    assert!(denied_full.status.success(), "{denied_full:?}");
    let denied_err = String::from_utf8_lossy(&denied_full.stderr);
    assert!(
        denied_err.contains(
            "fullAccess requires starting pp with --yolo or --permission-mode fullAccess."
        ),
        "{denied_err}"
    );

    // 4. `--permission-mode plan` is rejected in non-TUI invocations.
    for args in [
        vec!["-p", "--permission-mode", "plan", "hello"],
        vec!["--permission-mode", "plan", "/permissions"],
    ] {
        let output = Cli::spawn(home.path(), &args, &[]).finish();
        assert!(!output.status.success(), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("interactive terminal"), "{stderr}");
    }

    assert!(!config_path(home.path(), "permission.toml").exists());
}
