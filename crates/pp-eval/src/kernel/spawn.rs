use super::protocol::{KernelFrame, Language, parse_frame};
use super::{RawQueue, RunningKernel};
use crate::js_runtime::JsRuntime;
use crate::runtime::PythonRuntime;
use anyhow::{Context, Result};
use pp_core::process_group::set_nonblocking;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

const RUNNER_PY: &str = include_str!("../runner.py");
const RUNNER_JS: &str = include_str!("../runner.js");
const STDERR_TAIL_CAP: usize = 8 * 1024;
const MAX_CTRL_LINE_BYTES: usize = 32 * 1024 * 1024;
static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);

/// Reads a single `\n`-terminated byte line up to `cap` bytes without requiring valid UTF-8.
/// Returns `Ok(0)` on EOF, `Err(InvalidData)` if the line exceeds `cap`.
fn read_line_bounded(
    reader: &mut impl BufRead,
    out: &mut Vec<u8>,
    cap: usize,
) -> std::io::Result<usize> {
    out.clear();
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(out.len());
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if out.len().saturating_add(take) > cap {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "control line exceeded size limit",
                ));
            }
            out.extend_from_slice(&buf[..take]);
            reader.consume(take);
            return Ok(out.len());
        }
        let n = buf.len();
        if out.len().saturating_add(n) > cap {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "control line exceeded size limit",
            ));
        }
        out.extend_from_slice(buf);
        reader.consume(n);
    }
}

/// Consume a chunk of bytes from the JS control pipe, invoking `on_line` immediately for every
/// complete `\n`-terminated line and enforcing `cap` strictly against the current incomplete line
/// rather than the cumulative bytes read before `WouldBlock`.
///
/// Returns `Ok(true)` to keep reading, `Ok(false)` if `on_line` requested stop, or `Err(())` if
/// a single line exceeded `cap`.
fn consume_ctrl_chunk(
    ctrl_buf: &mut Vec<u8>,
    mut chunk: &[u8],
    cap: usize,
    mut on_line: impl FnMut(&[u8]) -> bool,
) -> std::result::Result<bool, ()> {
    while let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
        let take = pos + 1;
        if ctrl_buf.len().saturating_add(take) > cap {
            return Err(());
        }
        let line_slice: &[u8] = if ctrl_buf.is_empty() {
            &chunk[..take]
        } else {
            ctrl_buf.extend_from_slice(&chunk[..take]);
            ctrl_buf.as_slice()
        };
        let keep_going = on_line(line_slice);
        if !ctrl_buf.is_empty() {
            ctrl_buf.clear();
            if ctrl_buf.capacity() > 64 * 1024 {
                ctrl_buf.shrink_to(64 * 1024);
            }
        }
        if !keep_going {
            return Ok(false);
        }
        chunk = &chunk[take..];
    }
    if !chunk.is_empty() {
        if ctrl_buf.len().saturating_add(chunk.len()) > cap {
            return Err(());
        }
        ctrl_buf.extend_from_slice(chunk);
    }
    Ok(true)
}

fn ensure_cached_script(
    cache_dir: &Path,
    prefix: &str,
    ext: &str,
    content: &str,
) -> Result<PathBuf> {
    fs::create_dir_all(cache_dir)
        .with_context(|| format!("creating eval cache dir {}", cache_dir.display()))?;
    let bytes = content.as_bytes();
    let hash = xxhash_rust::xxh32::xxh32(bytes, 0);
    let target = cache_dir.join(format!("{prefix}-{hash:08x}.{ext}"));
    let needs_write = match fs::read(&target) {
        Ok(existing) => existing != bytes,
        Err(_) => true,
    };
    if needs_write {
        let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let tmp = cache_dir.join(format!(
            "{prefix}-{hash:08x}.{}.{seq}.tmp",
            std::process::id()
        ));
        fs::write(&tmp, bytes)
            .with_context(|| format!("writing runner script {}", tmp.display()))?;
        fs::rename(&tmp, &target)
            .with_context(|| format!("installing runner script {}", target.display()))?;
    }
    Ok(target)
}

fn create_cloexec_pipe() -> Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error()).context("creating eval control pipe");
    }
    let r = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let w = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    for fd in [r.as_raw_fd(), w.as_raw_fd()] {
        unsafe {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    Ok((r, w))
}

fn build_kernel_command(
    executable: &Path,
    args: &[OsString],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    sandbox: Option<&pp_sandbox::Policy>,
    label: &str,
) -> Result<Command> {
    let mut cmd = if let Some(policy) = sandbox {
        let (wrapper_bin, wrapper_args) = policy
            .wrap_command(&executable.to_string_lossy(), args)
            .with_context(|| format!("building sandbox wrapper for {label} kernel"))?;
        let mut c = Command::new(wrapper_bin);
        c.args(wrapper_args);
        c
    } else {
        let mut c = Command::new(executable);
        c.args(args);
        c
    };
    // The child runs in its own process group so a timeout/kill also reaps any external children it spawned.
    cmd.current_dir(cwd).env_clear().envs(env).process_group(0);
    if let Some(policy) = sandbox {
        cmd.env("PP_SANDBOX", policy.backend());
    }
    Ok(cmd)
}

fn append_stderr_tail(stderr_tail: &Arc<Mutex<Vec<u8>>>, chunk: &[u8]) {
    if chunk.is_empty() {
        return;
    }
    if let Ok(mut tail) = stderr_tail.lock() {
        tail.extend_from_slice(chunk);
        if tail.len() > STDERR_TAIL_CAP {
            let drop_len = tail.len() - STDERR_TAIL_CAP;
            tail.drain(..drop_len);
        }
    }
}

/// Drain all immediately readable bytes from a non-blocking raw fd into `raw_queue` while a cell is active,
/// never blocking the control channel reader. `eof` is true once the fd reached EOF.
fn drain_raw_fd(
    file: &mut File,
    is_stderr: bool,
    cell_active: &AtomicBool,
    stderr_tail: &Arc<Mutex<Vec<u8>>>,
    raw_queue: &Arc<Mutex<RawQueue>>,
    eof: &mut bool,
) -> bool {
    let mut buf = [0u8; 8192];
    loop {
        match file.read(&mut buf) {
            Ok(0) => {
                *eof = true;
                return true;
            }
            Ok(n) => {
                let slice = &buf[..n];
                if is_stderr {
                    append_stderr_tail(stderr_tail, slice);
                }
                if cell_active.load(Ordering::Acquire) {
                    let frame = if is_stderr {
                        KernelFrame::RawStderr(slice.to_vec())
                    } else {
                        KernelFrame::RawStdout(slice.to_vec())
                    };
                    if let Ok(mut queue) = raw_queue.lock() {
                        queue.push(frame);
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return true,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                *eof = true;
                return true;
            }
        }
    }
}

impl RunningKernel {
    pub(super) fn spawn_python(
        runtime: &PythonRuntime,
        cwd: &Path,
        cache_dir: &Path,
        sandbox: Option<&pp_sandbox::Policy>,
    ) -> Result<Self> {
        let script = ensure_cached_script(cache_dir, "pp-eval-runner", "py", RUNNER_PY)?;
        let mut cmd = build_kernel_command(
            &runtime.python_path,
            &[OsString::from("-u"), script.as_os_str().to_os_string()],
            cwd,
            &runtime.env,
            sandbox,
            "Python",
        )?;
        cmd.env("PYTHONUNBUFFERED", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("MPLBACKEND", "Agg")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawning Python kernel {}", runtime.python_path.display()))?;
        let stdin = child.stdin.take().context("missing Python kernel stdin")?;
        let ctrl_in = File::from(OwnedFd::from(stdin));
        let stdout = child
            .stdout
            .take()
            .context("missing Python kernel stdout")?;
        let stderr = child
            .stderr
            .take()
            .context("missing Python kernel stderr")?;

        let (tx, rx) = mpsc::sync_channel::<KernelFrame>(512);
        let raw_queue = Arc::new(Mutex::new(RawQueue::default()));
        let py_raw_queue = Arc::clone(&raw_queue);
        let cell_active = Arc::new(AtomicBool::new(false));
        let py_active = Arc::clone(&cell_active);
        let (reader_done_tx, reader_done_rx) = mpsc::channel::<()>();
        let reader_handle = thread::Builder::new()
            .name("pp-eval-stdout".to_owned())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = Vec::new();
                loop {
                    match read_line_bounded(&mut reader, &mut line, MAX_CTRL_LINE_BYTES) {
                        Ok(0) | Err(_) => {
                            let _ = tx.send(KernelFrame::Eof);
                            break;
                        }
                        Ok(_) => {
                            let text = String::from_utf8_lossy(&line);
                            let trimmed = text.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if let Some(frame) = parse_frame(trimmed) {
                                // Route output frames through the non-blocking raw queue so heavy
                                // stdout/stderr during a tool_call never blocks control frames.
                                if matches!(
                                    frame,
                                    KernelFrame::Stdout { .. } | KernelFrame::Stderr { .. }
                                ) {
                                    if py_active.load(Ordering::Acquire)
                                        && let Ok(mut queue) = py_raw_queue.lock()
                                    {
                                        queue.push(frame);
                                    }
                                    continue;
                                }
                                if tx.send(frame).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
                let _ = reader_done_tx.send(());
            })
            .context("spawning Python stdout reader")?;

        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let stderr_buf = stderr_tail.clone();
        let (stderr_done_tx, stderr_done_rx) = mpsc::channel::<()>();
        let stderr_handle = thread::Builder::new()
            .name("pp-eval-stderr".to_owned())
            .spawn(move || {
                let mut reader = stderr;
                let mut buf = [0u8; 2048];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => append_stderr_tail(&stderr_buf, &buf[..n]),
                    }
                }
                let _ = stderr_done_tx.send(());
            })
            .context("spawning Python stderr reader")?;

        Ok(Self {
            language: Language::Python,
            runtime_name: None,
            child,
            ctrl_in: Some(ctrl_in),
            frames: Some(rx),
            raw_queue,
            cell_active,
            stderr_tail,
            reader_handle: Some(reader_handle),
            reader_done: Some(reader_done_rx),
            stderr_handle: Some(stderr_handle),
            stderr_done: Some(stderr_done_rx),
        })
    }

    pub(super) fn spawn_js(
        runtime: &JsRuntime,
        cwd: &Path,
        cache_dir: &Path,
        sandbox: Option<&pp_sandbox::Policy>,
    ) -> Result<Self> {
        let script = ensure_cached_script(cache_dir, "pp-eval-runner", "cjs", RUNNER_JS)?;
        let (ctrl_in_r, ctrl_in_w) = create_cloexec_pipe()?;
        let (ctrl_out_r, ctrl_out_w) = create_cloexec_pipe()?;
        let in_r_fd = ctrl_in_r.as_raw_fd();
        let out_w_fd = ctrl_out_w.as_raw_fd();

        let mut cmd = build_kernel_command(
            &runtime.executable,
            &[script.as_os_str().to_os_string()],
            cwd,
            &runtime.env,
            sandbox,
            "JavaScript",
        )?;
        cmd.env("PP_EVAL_CTRL_IN_FD", "3")
            .env("PP_EVAL_CTRL_OUT_FD", "4")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        // Map the child end of the control pipes to fd 3 (CTRL_IN) and fd 4 (CTRL_OUT) and clear FD_CLOEXEC,
        // keeping them out of standard stdio so fs.writeSync(1/2) and child output never pollute NDJSON control frames.
        unsafe {
            cmd.pre_exec(move || {
                let mut src_in = in_r_fd;
                let mut src_out = out_w_fd;
                if src_in == 4 {
                    src_in = libc::fcntl(src_in, libc::F_DUPFD_CLOEXEC, 5);
                    if src_in < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                if src_out == 3 {
                    src_out = libc::fcntl(src_out, libc::F_DUPFD_CLOEXEC, 5);
                    if src_out < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                if src_in == 3 {
                    if libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                } else {
                    if libc::dup2(src_in, 3) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    libc::close(src_in);
                }
                if src_out == 4 {
                    if libc::fcntl(4, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                } else {
                    if libc::dup2(src_out, 4) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    libc::close(src_out);
                }
                Ok(())
            });
        }

        let mut child = cmd.spawn().with_context(|| {
            format!(
                "spawning {} kernel {}",
                runtime.kind.display_name(),
                runtime.executable.display()
            )
        })?;
        drop(ctrl_in_r);
        drop(ctrl_out_w);

        let ctrl_in = File::from(ctrl_in_w);
        let mut ctrl_out = File::from(ctrl_out_r);
        let mut raw_stdout = File::from(OwnedFd::from(
            child
                .stdout
                .take()
                .context("missing JavaScript kernel stdout")?,
        ));
        let mut raw_stderr = File::from(OwnedFd::from(
            child
                .stderr
                .take()
                .context("missing JavaScript kernel stderr")?,
        ));

        let _ = set_nonblocking(&ctrl_out);
        let _ = set_nonblocking(&raw_stdout);
        let _ = set_nonblocking(&raw_stderr);

        let (tx, rx) = mpsc::sync_channel::<KernelFrame>(512);
        let raw_queue = Arc::new(Mutex::new(RawQueue::default()));
        let js_raw_queue = Arc::clone(&raw_queue);
        let cell_active = Arc::new(AtomicBool::new(false));
        let active_flag = Arc::clone(&cell_active);
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let stderr_buf = Arc::clone(&stderr_tail);
        let (reader_done_tx, reader_done_rx) = mpsc::channel::<()>();

        // A single poll thread multiplexes the control channel and raw fd 1/2: drain the raw pipes before every control-frame read/send,
        // guaranteeing strict ordering and zero races between low-level writes such as `fs.writeSync(1, ...)` and the `done` frame.
        let reader_handle = thread::Builder::new()
            .name("pp-eval-js-io".to_owned())
            .spawn(move || {
                let mut ctrl_buf = Vec::<u8>::new();
                let mut read_buf = [0u8; 8192];
                let mut ctrl_eof = false;
                let mut stdout_eof = false;
                let mut stderr_eof = false;

                'io: loop {
                    if !stdout_eof
                        && !drain_raw_fd(
                            &mut raw_stdout,
                            false,
                            &active_flag,
                            &stderr_buf,
                            &js_raw_queue,
                            &mut stdout_eof,
                        )
                    {
                        break 'io;
                    }
                    if !stderr_eof
                        && !drain_raw_fd(
                            &mut raw_stderr,
                            true,
                            &active_flag,
                            &stderr_buf,
                            &js_raw_queue,
                            &mut stderr_eof,
                        )
                    {
                        break 'io;
                    }

                    if !ctrl_eof {
                        loop {
                            match ctrl_out.read(&mut read_buf) {
                                Ok(0) => {
                                    ctrl_eof = true;
                                    break;
                                }
                                Ok(n) => {
                                    let res = consume_ctrl_chunk(
                                        &mut ctrl_buf,
                                        &read_buf[..n],
                                        MAX_CTRL_LINE_BYTES,
                                        |line_bytes| {
                                            let line = String::from_utf8_lossy(line_bytes);
                                            let trimmed = line.trim();
                                            if trimmed.is_empty() {
                                                return true;
                                            }
                                            let Some(frame) = parse_frame(trimmed) else {
                                                return true;
                                            };
                                            // Drain any raw fd output still buffered in the kernel once more before the control frame enters the channel.
                                            if matches!(
                                                frame,
                                                KernelFrame::ToolCall { .. }
                                                    | KernelFrame::Error { .. }
                                                    | KernelFrame::Done { .. }
                                            ) {
                                                if !stdout_eof
                                                    && !drain_raw_fd(
                                                        &mut raw_stdout,
                                                        false,
                                                        &active_flag,
                                                        &stderr_buf,
                                                        &js_raw_queue,
                                                        &mut stdout_eof,
                                                    )
                                                {
                                                    return false;
                                                }
                                                if !stderr_eof
                                                    && !drain_raw_fd(
                                                        &mut raw_stderr,
                                                        true,
                                                        &active_flag,
                                                        &stderr_buf,
                                                        &js_raw_queue,
                                                        &mut stderr_eof,
                                                    )
                                                {
                                                    return false;
                                                }
                                            }
                                            if matches!(
                                                frame,
                                                KernelFrame::Stdout { .. }
                                                    | KernelFrame::Stderr { .. }
                                            ) {
                                                if active_flag.load(Ordering::Acquire)
                                                    && let Ok(mut queue) = js_raw_queue.lock()
                                                {
                                                    queue.push(frame);
                                                }
                                                return true;
                                            }
                                            tx.send(frame).is_ok()
                                        },
                                    );
                                    match res {
                                        Ok(true) => {}
                                        Ok(false) => break 'io,
                                        Err(()) => {
                                            let _ = tx.send(KernelFrame::Eof);
                                            break 'io;
                                        }
                                    }
                                }
                                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {
                                    continue;
                                }
                                Err(_) => {
                                    ctrl_eof = true;
                                    break;
                                }
                            }
                        }
                    }

                    if ctrl_eof {
                        if !stdout_eof {
                            let _ = drain_raw_fd(
                                &mut raw_stdout,
                                false,
                                &active_flag,
                                &stderr_buf,
                                &js_raw_queue,
                                &mut stdout_eof,
                            );
                        }
                        if !stderr_eof {
                            let _ = drain_raw_fd(
                                &mut raw_stderr,
                                true,
                                &active_flag,
                                &stderr_buf,
                                &js_raw_queue,
                                &mut stderr_eof,
                            );
                        }
                        let _ = tx.send(KernelFrame::Eof);
                        break 'io;
                    }

                    let mut pollfds = Vec::with_capacity(3);
                    pollfds.push(libc::pollfd {
                        fd: ctrl_out.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    });
                    if !stdout_eof {
                        pollfds.push(libc::pollfd {
                            fd: raw_stdout.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        });
                    }
                    if !stderr_eof {
                        pollfds.push(libc::pollfd {
                            fd: raw_stderr.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        });
                    }
                    let rc = unsafe {
                        libc::poll(pollfds.as_mut_ptr(), pollfds.len() as libc::nfds_t, 200)
                    };
                    if rc < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR)
                    {
                        let _ = tx.send(KernelFrame::Eof);
                        break 'io;
                    }
                }
                let _ = reader_done_tx.send(());
            })
            .context("spawning JavaScript I/O reader")?;

        Ok(Self {
            language: Language::JavaScript,
            runtime_name: Some(runtime.kind.as_str()),
            child,
            ctrl_in: Some(ctrl_in),
            frames: Some(rx),
            raw_queue,
            cell_active,
            stderr_tail,
            reader_handle: Some(reader_handle),
            reader_done: Some(reader_done_rx),
            stderr_handle: None,
            stderr_done: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consume_ctrl_chunk_limits_single_line_not_cumulative_stream() {
        let mut ctrl_buf = Vec::new();
        let mut lines = Vec::new();
        let cap = 32;
        let payload = b"{\"type\":\"stdout\",\"data\":\"1\"}\n".repeat(4);
        assert!(payload.len() > cap);

        let keep_going = consume_ctrl_chunk(&mut ctrl_buf, &payload, cap, |line| {
            lines.push(line.to_vec());
            true
        })
        .unwrap();
        assert!(keep_going);
        assert_eq!(lines.len(), 4);
        assert!(ctrl_buf.is_empty());

        // A single line without a newline exceeding `cap` must fail immediately.
        let oversized = vec![b'x'; cap + 1];
        assert!(consume_ctrl_chunk(&mut ctrl_buf, &oversized, cap, |_| true).is_err());
    }
}
