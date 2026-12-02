//! External editor command resolution, shell-word parsing, and TUI suspend/resume execution.

use std::{
    ffi::OsStr,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail};

use super::surface::{self, Surface};

const FALLBACK_EDITORS: [&str; 2] = ["vi", "nano"];

/// Result of launching and waiting for an external editor process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EditOutcome {
    /// Editor exited with status 0.
    Completed,
    /// Editor ran and exited non-zero or was terminated by a signal.
    ExitedNonZero(String),
}

/// Splits an editor command string into program + argument words using POSIX-style quoting
/// (single quotes, double quotes, and backslash escapes).
pub(super) fn split_command(input: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                let mut closed = false;
                for next in chars.by_ref() {
                    if next == '\'' {
                        closed = true;
                        break;
                    }
                    current.push(next);
                }
                if !closed {
                    bail!("Unclosed single quote in external editor command.");
                }
            }
            '"' => {
                in_word = true;
                let mut closed = false;
                while let Some(next) = chars.next() {
                    match next {
                        '"' => {
                            closed = true;
                            break;
                        }
                        '\\' => match chars.peek().copied() {
                            Some(escaped @ ('"' | '\\' | '$' | '`')) => {
                                chars.next();
                                current.push(escaped);
                            }
                            Some(_) => current.push('\\'),
                            None => bail!("Trailing backslash in external editor command."),
                        },
                        other => current.push(other),
                    }
                }
                if !closed {
                    bail!("Unclosed double quote in external editor command.");
                }
            }
            '\\' => {
                in_word = true;
                match chars.next() {
                    Some(escaped) => current.push(escaped),
                    None => bail!("Trailing backslash in external editor command."),
                }
            }
            other => {
                in_word = true;
                current.push(other);
            }
        }
    }
    if in_word {
        words.push(current);
    }
    if words.is_empty() || words[0].is_empty() {
        bail!("External editor command must not be empty.");
    }
    Ok(words)
}

fn expand_tilde(program: &str, home: Option<&Path>) -> String {
    let Some(rest) = program.strip_prefix("~/") else {
        return program.to_owned();
    };
    match home {
        Some(home) => home.join(rest).to_string_lossy().into_owned(),
        None => program.to_owned(),
    }
}

fn find_in_path(name: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let path_env = path_env?;
    for dir in std::env::split_paths(path_env) {
        let candidate = dir.join(name);
        if let Ok(meta) = std::fs::metadata(&candidate)
            && meta.is_file()
            && meta.permissions().mode() & 0o111 != 0
        {
            return Some(candidate);
        }
    }
    None
}

fn resolve_command_from(
    configured: Option<&str>,
    visual: Option<&str>,
    editor: Option<&str>,
    path_env: Option<&OsStr>,
    home: Option<&Path>,
) -> Result<Vec<String>> {
    let raw = [configured, visual, editor]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| !value.is_empty());

    let mut words = match raw {
        Some(command) => split_command(command)?,
        None => {
            let fallback = FALLBACK_EDITORS
                .into_iter()
                .find(|candidate| find_in_path(candidate, path_env).is_some())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "No external editor configured; set tui.editor in /setting or $VISUAL/$EDITOR."
                    )
                })?;
            vec![fallback.to_owned()]
        }
    };
    words[0] = expand_tilde(&words[0], home);
    Ok(words)
}

pub(super) fn resolve_command(configured: Option<&str>) -> Result<Vec<String>> {
    let visual = std::env::var("VISUAL").ok();
    let editor = std::env::var("EDITOR").ok();
    let path_env = std::env::var_os("PATH");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    resolve_command_from(
        configured,
        visual.as_deref(),
        editor.as_deref(),
        path_env.as_deref(),
        home.as_deref(),
    )
}

/// Suspends the TUI, launches the resolved external editor on `path`, waits for it to finish,
/// and unconditionally restores TUI terminal state before returning.
pub(super) fn edit_file(
    surface: &mut Surface<impl Write>,
    configured: Option<&str>,
    path: &Path,
) -> Result<EditOutcome> {
    let words = resolve_command(configured)?;
    let (program, args) = (&words[0], &words[1..]);

    let guard = surface::suspend().context("Failed to suspend terminal for external editor")?;
    let stdin = match guard.real_stdin() {
        Some(file) => Stdio::from(
            file.try_clone()
                .context("Failed to clone terminal stdin for external editor")?,
        ),
        None => Stdio::inherit(),
    };
    let status_result = Command::new(program)
        .args(args)
        .arg(path)
        .stdin(stdin)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();
    let resume_result = guard.resume();
    surface.invalidate_after_suspend();
    resume_result.context("Failed to restore terminal after external editor")?;

    let status = match status_result {
        Ok(status) => status,
        Err(error) => {
            bail!("Failed to launch editor '{program}' ({error})");
        }
    };
    if status.success() {
        Ok(EditOutcome::Completed)
    } else if let Some(code) = status.code() {
        Ok(EditOutcome::ExitedNonZero(format!(
            "Editor '{program}' exited with status {code}."
        )))
    } else {
        Ok(EditOutcome::ExitedNonZero(format!(
            "Editor '{program}' terminated by signal."
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_command_handles_quotes_escapes_and_rejects_malformed() {
        for (input, expected) in [
            ("nvim", vec!["nvim"]),
            ("code --wait", vec!["code", "--wait"]),
            (
                "\"/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code\" --wait",
                vec![
                    "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
                    "--wait",
                ],
            ),
            (
                "vim -c 'set ft=markdown' --flag=\"a \\\"b\\\"\"",
                vec!["vim", "-c", "set ft=markdown", "--flag=a \"b\""],
            ),
            (
                r"/usr/local/bin/my\ editor --wait",
                vec!["/usr/local/bin/my editor", "--wait"],
            ),
        ] {
            assert_eq!(split_command(input).unwrap(), expected, "{input}");
        }

        for invalid in [
            "",
            "   ",
            "vim 'unterminated",
            "vim \"unterminated",
            "vim \\",
        ] {
            assert!(split_command(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn resolve_command_prefers_configured_then_visual_then_editor_then_path_fallback() {
        let bin_dir = tempfile::tempdir().unwrap();
        let fake_vi = bin_dir.path().join("vi");
        std::fs::write(&fake_vi, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&fake_vi, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path_env = bin_dir.path().as_os_str();
        let home = Path::new("/home/tester");

        assert_eq!(
            resolve_command_from(
                Some("~/bin/my-ed --wait"),
                Some("nano"),
                Some("vim"),
                Some(path_env),
                Some(home),
            )
            .unwrap(),
            vec!["/home/tester/bin/my-ed", "--wait"]
        );
        assert_eq!(
            resolve_command_from(
                Some("   "),
                Some("code --wait"),
                Some("vim"),
                Some(path_env),
                Some(home),
            )
            .unwrap(),
            vec!["code", "--wait"]
        );
        assert_eq!(
            resolve_command_from(None, Some(""), Some("nvim"), Some(path_env), Some(home)).unwrap(),
            vec!["nvim"]
        );
        assert_eq!(
            resolve_command_from(None, None, None, Some(path_env), Some(home)).unwrap(),
            vec!["vi"]
        );

        let empty_dir = tempfile::tempdir().unwrap();
        assert!(
            resolve_command_from(
                None,
                None,
                None,
                Some(empty_dir.path().as_os_str()),
                Some(home)
            )
            .is_err()
        );
    }
}
