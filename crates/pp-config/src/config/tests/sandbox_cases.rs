use super::*;
use crate::config::{SettingPatch, read_settings, update_general_setting};

#[test]
fn sandbox_settings_parse_validate_patch_and_mode_names() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.yml");
    std::fs::write(
        &path,
        r#"
tools:
  sandbox:
    mode: workspace-write
    network: false
    extraFlag: true
    writable:
      - ~/work/cache
      - /opt/tools
    denyRead:
      - ~/.netrc
    allowRead:
      - ~/.ssh/known_hosts
    protect:
      - .envrc
"#,
    )
    .unwrap();
    let settings = read_settings(&path).unwrap();
    assert_eq!(settings.tools.sandbox.mode, SandboxMode::WorkspaceWrite);
    assert!(!settings.tools.sandbox.network);
    assert_eq!(
        settings.tools.sandbox.writable,
        vec!["~/work/cache", "/opt/tools"]
    );
    assert_eq!(settings.tools.sandbox.deny_read, vec!["~/.netrc"]);
    assert_eq!(
        settings.tools.sandbox.allow_read,
        vec!["~/.ssh/known_hosts"]
    );
    assert_eq!(settings.tools.sandbox.protect, vec![".envrc"]);

    let cases = [
        ("tools:\n  sandbox:\n    writable: [relative/dir]\n", false),
        ("tools:\n  sandbox:\n    writable: [\"~/\"]\n", false),
        (
            "tools:\n  sandbox:\n    writable: [\"~/../escape\"]\n",
            false,
        ),
        ("tools:\n  sandbox:\n    denyRead: [\"  \"]\n", false),
        (
            "tools:\n  sandbox:\n    allowRead: [\"~user/secret\"]\n",
            false,
        ),
        ("tools:\n  sandbox:\n    protect: [/abs/path]\n", false),
        ("tools:\n  sandbox:\n    protect: [~/home]\n", false),
        ("tools:\n  sandbox:\n    protect: [../escape]\n", false),
        ("tools:\n  sandbox:\n    protect: [\".\"]\n", false),
        ("tools:\n  sandbox:\n    protect: [.git/hooks]\n", true),
        (
            "tools:\n  sandbox:\n    writable: [~/.cargo]\n    allowRead: [~/.ssh]\n",
            true,
        ),
    ];
    for (yaml, valid) in cases {
        std::fs::write(&path, yaml).unwrap();
        let outcome = read_settings(&path);
        assert_eq!(outcome.is_ok(), valid, "yaml={yaml:?} -> {outcome:?}");
    }

    assert_eq!("auto".parse::<SandboxMode>().unwrap(), SandboxMode::Auto);
    assert_eq!(
        "workspace-write".parse::<SandboxMode>().unwrap(),
        SandboxMode::WorkspaceWrite
    );
    assert_eq!(
        "read-only".parse::<SandboxMode>().unwrap(),
        SandboxMode::ReadOnly
    );
    assert_eq!("off".parse::<SandboxMode>().unwrap(), SandboxMode::Off);
    assert!("invalid".parse::<SandboxMode>().is_err());

    // A mode patch keeps unrelated fields and existing comments.
    std::fs::write(&path, "# keep\ntools:\n  sandbox:\n    network: true\n").unwrap();
    let saved =
        update_general_setting(&path, SettingPatch::SandboxMode(SandboxMode::ReadOnly)).unwrap();
    assert_eq!(saved.tools.sandbox.mode, SandboxMode::ReadOnly);
    assert!(saved.tools.sandbox.network);
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .starts_with("# keep\n")
    );

    assert_eq!(PermissionMode::default(), PermissionMode::Manual);
    for (raw, expected) in [
        ("plan", PermissionMode::Plan),
        ("manual", PermissionMode::Manual),
        ("acceptEdits", PermissionMode::AcceptEdits),
        (" acceptedits ", PermissionMode::AcceptEdits),
        ("auto", PermissionMode::Auto),
        ("fullAccess", PermissionMode::FullAccess),
        (" FULLACCESS ", PermissionMode::FullAccess),
    ] {
        assert_eq!(
            raw.parse::<PermissionMode>().unwrap(),
            expected,
            "raw={raw}"
        );
    }
    for legacy in [
        "default",
        "workspace-write",
        "auto_review",
        "danger-full-access",
        "yolo",
        "read-only",
        "always-ask",
        "accept-edits",
        "unknown",
    ] {
        assert!(legacy.parse::<PermissionMode>().is_err(), "legacy={legacy}");
    }
    assert_eq!(
        PermissionMode::Manual.next_in_cycle(false, true),
        PermissionMode::AcceptEdits
    );
    assert_eq!(
        PermissionMode::AcceptEdits.next_in_cycle(false, true),
        PermissionMode::Auto
    );
    assert_eq!(
        PermissionMode::Auto.next_in_cycle(false, true),
        PermissionMode::Plan
    );
    assert_eq!(
        PermissionMode::Auto.next_in_cycle(false, false),
        PermissionMode::Manual
    );
    assert_eq!(
        PermissionMode::Auto.next_in_cycle(true, true),
        PermissionMode::FullAccess
    );
    assert_eq!(
        PermissionMode::FullAccess.next_in_cycle(true, true),
        PermissionMode::Plan
    );
    assert_eq!(
        PermissionMode::FullAccess.next_in_cycle(true, false),
        PermissionMode::Manual
    );
    assert_eq!(
        PermissionMode::Plan.next_in_cycle(true, true),
        PermissionMode::Manual
    );
}
