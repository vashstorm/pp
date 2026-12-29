use super::protocol::{CapturedImage, CellOutcome, CellRequest, KernelFrame, Language};
use super::{KernelState, RunningKernel};
use crate::js_runtime::probe_js_with_sandbox;
use crate::runtime::probe_python_with_options;
use anyhow::Result;
use base64::Engine;
use pp_core::cancellation::CancellationToken;
use pp_core::events::{AgentEvent, OutputStream};
use pp_workspace::output::OutputSink;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

const PREVIEW_INTERVAL: Duration = Duration::from_millis(50);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const INTERRUPT_GRACE: Duration = Duration::from_secs(2);

fn drain_queued_output(
    kernel: Option<&RunningKernel>,
    rid: &str,
    sink: &mut OutputSink,
    dirty: &mut bool,
) {
    let Some(kernel) = kernel else {
        return;
    };
    let Ok(mut queue) = kernel.raw_queue.lock() else {
        return;
    };
    let (items, dropped) = queue.drain();
    drop(queue);
    for raw in items {
        match raw {
            KernelFrame::Stdout { id, data } if id == rid => {
                sink.append(OutputStream::Stdout, data.as_bytes());
                *dirty = true;
            }
            KernelFrame::Stderr { id, data } if id == rid => {
                sink.append(OutputStream::Stderr, data.as_bytes());
                *dirty = true;
            }
            KernelFrame::RawStdout(bytes) => {
                sink.append(OutputStream::Stdout, &bytes);
                *dirty = true;
            }
            KernelFrame::RawStderr(bytes) => {
                sink.append(OutputStream::Stderr, &bytes);
                *dirty = true;
            }
            _ => {}
        }
    }
    if dropped > 0 {
        sink.record_dropped(dropped);
        *dirty = true;
    }
}

pub(crate) fn run_cell(
    state: &mut KernelState,
    req: CellRequest<'_>,
    cancellation: &CancellationToken,
    mut sink: OutputSink,
    emit: &mut dyn FnMut(AgentEvent),
    bridge: &mut dyn FnMut(&str, &Value) -> Result<Value>,
) -> Result<CellOutcome> {
    pp_core::cancellation::check(cancellation)?;

    let lang_label = req.language.display_name();
    let started = Instant::now();
    let desired_fp = req.sandbox.as_deref().map(|p| (p.mode(), p.fingerprint()));
    let mut notice: Option<String> = None;

    if req.reset {
        state.shutdown_running()?;
        state.restarted_notice = false;
    } else if state.running.is_some() && state.sandbox_fingerprint != desired_fp {
        let mode_changed = state.sandbox_fingerprint.map(|(m, _)| m) != desired_fp.map(|(m, _)| m);
        state.shutdown_running()?;
        state.restarted_notice = false;
        notice = Some(if mode_changed {
            "Kernel restarted: sandbox mode changed; earlier state is unavailable.".to_owned()
        } else {
            "Kernel restarted: sandbox policy changed; earlier state is unavailable.".to_owned()
        });
    } else if let Some(kernel) = state.running.as_mut()
        && !kernel.is_alive()
        && let Some(dead) = state.running.take()
    {
        let _ = dead.shutdown();
        state.restarted_notice = true;
    }

    if state.running.is_none() {
        let kernel = match req.language {
            Language::Python => {
                let runtime = probe_python_with_options(
                    req.cwd,
                    req.interpreter,
                    req.sandbox.as_deref(),
                    true,
                )?;
                RunningKernel::spawn_python(
                    &runtime,
                    req.cwd,
                    req.cache_dir,
                    req.sandbox.as_deref(),
                )?
            }
            Language::JavaScript => {
                let runtime =
                    probe_js_with_sandbox(req.cwd, req.interpreter, req.sandbox.as_deref())?;
                RunningKernel::spawn_js(&runtime, req.cwd, req.cache_dir, req.sandbox.as_deref())?
            }
        };
        state.running = Some(kernel);
        state.sandbox_fingerprint = desired_fp;
        if state.restarted_notice {
            notice = Some(format!(
                "Kernel restarted: the previous {lang_label} kernel died; earlier state is unavailable."
            ));
            state.restarted_notice = false;
        }
    }

    let runtime_name = state
        .running
        .as_ref()
        .and_then(|kernel| kernel.runtime_name);

    state.next_req_id = state.next_req_id.saturating_add(1);
    let rid = format!("eval-{}", state.next_req_id);
    let cwd_str = req.cwd.to_string_lossy().into_owned();

    if let Some(kernel) = state.running.as_ref() {
        if let Ok(mut queue) = kernel.raw_queue.lock() {
            let _ = queue.drain();
        }
        kernel.cell_active.store(true, Ordering::Release);
    }

    let send_result = state
        .running
        .as_mut()
        .expect("kernel initialized")
        .send_line(&json!({
            "type": "exec",
            "id": rid,
            "code": req.code,
            "cwd": cwd_str,
        }));
    if let Err(err) = send_result {
        if let Some(dead) = state.running.take() {
            let _ = dead.shutdown();
        }
        state.restarted_notice = true;
        return Err(err.context(format!("sending cell to {lang_label} kernel")));
    }

    let mut images = Vec::new();
    let mut dirty = false;
    let mut last_preview = Instant::now();
    let active_budget = Duration::from_secs(req.timeout_seconds);
    let mut active_elapsed = Duration::ZERO;
    let mut last_tick = Instant::now();
    let mut interrupt_sent: Option<Instant> = None;
    let mut timed_out = false;
    let mut cancelled = false;
    let mut exec_status = "ok".to_owned();
    let mut execution_count = 0u64;
    let mut kernel_died = false;
    let mut error_summary: Option<String> = None;

    // The main frame loop sits inside an inner result boundary: any in-loop kernel reap failure (CleanupError)
    // first reaches the uniform, idempotent sink.finish() below, then the error is surfaced,
    // so an artifact never lingers forever in the Store's live table with unsealed metadata.
    let loop_result: Result<()> = (|| {
        loop {
            let now = Instant::now();
            active_elapsed += now.saturating_duration_since(last_tick);
            last_tick = now;

            if interrupt_sent.is_none() {
                if cancellation.is_cancelled() {
                    cancelled = true;
                    interrupt_sent = Some(now);
                    if let Some(kernel) = state.running.as_mut() {
                        let _ = kernel.send_line(&json!({ "type": "interrupt", "id": rid }));
                        kernel.send_sigint_leader();
                    }
                } else if active_elapsed >= active_budget {
                    timed_out = true;
                    interrupt_sent = Some(now);
                    if let Some(kernel) = state.running.as_mut() {
                        let _ = kernel.send_line(&json!({ "type": "interrupt", "id": rid }));
                        kernel.send_sigint_leader();
                    }
                }
            } else if let Some(sent_at) = interrupt_sent
                && now.saturating_duration_since(sent_at) >= INTERRUPT_GRACE
            {
                // The kernel main thread is stuck in an extension/blocking child process and cannot answer SIGINT: escalate by destroying the whole process group.
                state.shutdown_running()?;
                state.restarted_notice = true;
                kernel_died = true;
                exec_status = "error".to_owned();
                if error_summary.is_none() {
                    error_summary = Some(if timed_out {
                        format!(
                            "{lang_label} cell timed out after {}s and did not respond to SIGINT; kernel was terminated.",
                            req.timeout_seconds
                        )
                    } else {
                        format!(
                            "{lang_label} cell cancelled and did not respond to SIGINT; kernel was terminated."
                        )
                    });
                }
                break;
            }

            if dirty && last_preview.elapsed() >= PREVIEW_INTERVAL {
                emit(AgentEvent::ToolOutputSnapshot {
                    id: req.call_id.to_owned(),
                    output: sink.preview(),
                });
                dirty = false;
                last_preview = Instant::now();
            }

            let frame = {
                let Some(kernel) = state.running.as_ref() else {
                    kernel_died = true;
                    break;
                };
                let Some(frames) = kernel.frames.as_ref() else {
                    kernel_died = true;
                    break;
                };
                frames.recv_timeout(POLL_INTERVAL)
            };

            // Always drain queued stdout/stderr before dispatching any control frame so output
            // stays strictly ordered relative to ToolCall/Done/Error without blocking the reader.
            drain_queued_output(state.running.as_ref(), &rid, &mut sink, &mut dirty);

            match frame {
                Ok(KernelFrame::Started) => {}
                Ok(KernelFrame::Stdout { id, data }) if id == rid => {
                    sink.append(OutputStream::Stdout, data.as_bytes());
                    dirty = true;
                }
                Ok(KernelFrame::Stderr { id, data }) if id == rid => {
                    sink.append(OutputStream::Stderr, data.as_bytes());
                    dirty = true;
                }
                Ok(KernelFrame::RawStdout(bytes)) => {
                    sink.append(OutputStream::Stdout, &bytes);
                    dirty = true;
                }
                Ok(KernelFrame::RawStderr(bytes)) => {
                    sink.append(OutputStream::Stderr, &bytes);
                    dirty = true;
                }
                Ok(KernelFrame::Stdout { .. } | KernelFrame::Stderr { .. }) => {}
                Ok(KernelFrame::Image {
                    id,
                    mime_type,
                    data,
                }) if id == rid => {
                    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.trim())
                    {
                        images.push(CapturedImage { mime_type, bytes });
                    }
                }
                Ok(KernelFrame::Image { .. }) => {}
                Ok(KernelFrame::ToolCall {
                    id,
                    call_id: bridge_id,
                    name,
                    args,
                }) if id == rid => {
                    if dirty {
                        emit(AgentEvent::ToolOutputSnapshot {
                            id: req.call_id.to_owned(),
                            output: sink.preview(),
                        });
                        dirty = false;
                        last_preview = Instant::now();
                    }
                    let reply = match bridge(&name, &args) {
                        Ok(value) => json!({
                            "type": "tool_result",
                            "call_id": bridge_id,
                            "value": value,
                        }),
                        Err(err) if pp_core::cancellation::is_control_error(&err) => {
                            // A nested tool or post-hook was cancelled or failed to clean up: stop the kernel immediately
                            // and bubble the original type chain up, never swallowing it into an exception the script can catch.
                            let shutdown_res = state.shutdown_running();
                            state.restarted_notice = true;
                            return pp_core::cancellation::merge_cleanup_result(
                                Err(err),
                                shutdown_res,
                                &format!("stopping {lang_label} kernel"),
                            );
                        }
                        Err(err) => json!({
                            "type": "tool_result",
                            "call_id": bridge_id,
                            "error": format!("{err:#}"),
                        }),
                    };
                    // Wall-clock time spent inside a nested host tool call is not counted toward the compute budget;
                    // only the timer start is reset afterwards, so a slow host tool cannot extend the compute allowance.
                    last_tick = Instant::now();
                    if let Some(kernel) = state.running.as_mut()
                        && let Err(err) = kernel.send_line(&reply)
                    {
                        let _ = state
                            .running
                            .take()
                            .map(RunningKernel::shutdown)
                            .transpose()?;
                        state.restarted_notice = true;
                        kernel_died = true;
                        exec_status = "error".to_owned();
                        error_summary = Some(format!(
                            "{lang_label} kernel exited during tool bridge: {err:#}"
                        ));
                        break;
                    }
                }
                Ok(KernelFrame::ToolCall { .. }) => {}
                Ok(KernelFrame::Error {
                    id,
                    ename,
                    evalue,
                    traceback,
                }) if id == rid || id.is_empty() => {
                    let text = if traceback.is_empty() {
                        format!("{ename}: {evalue}\n")
                    } else {
                        let mut joined = traceback.join("\n");
                        if !joined.ends_with('\n') {
                            joined.push('\n');
                        }
                        joined
                    };
                    sink.append(OutputStream::Stderr, text.as_bytes());
                    dirty = true;
                    exec_status = "error".to_owned();
                    if error_summary.is_none() {
                        error_summary = Some(if evalue.is_empty() {
                            ename
                        } else {
                            format!("{ename}: {evalue}")
                        });
                    }
                }
                Ok(KernelFrame::Error { .. }) => {}
                Ok(KernelFrame::Done {
                    id,
                    status,
                    execution_count: count,
                    cancelled: kernel_cancelled,
                }) if id == rid => {
                    exec_status = status;
                    execution_count = count;
                    if kernel_cancelled && !timed_out {
                        cancelled = true;
                    }
                    break;
                }
                Ok(KernelFrame::Done { .. }) => {}
                Ok(KernelFrame::Eof) | Err(RecvTimeoutError::Disconnected) => {
                    let mut stderr_note = String::new();
                    if let Some(dead) = state.running.as_ref() {
                        stderr_note = dead.stderr_summary();
                    }
                    state.shutdown_running()?;
                    state.restarted_notice = true;
                    kernel_died = true;
                    exec_status = "error".to_owned();
                    error_summary = Some(if stderr_note.is_empty() {
                        format!("{lang_label} kernel exited unexpectedly.")
                    } else {
                        format!("{lang_label} kernel exited unexpectedly: {stderr_note}")
                    });
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        Ok(())
    })();

    if let Some(kernel) = state.running.as_ref() {
        kernel.cell_active.store(false, Ordering::Release);
    }
    drain_queued_output(state.running.as_ref(), &rid, &mut sink, &mut dirty);

    // Regardless of whether the in-loop shutdown succeeded, do one idempotent teardown first: seal the capture and publish metadata,
    // and only surface errors (including CleanupError) after teardown completes, without faking cell success.
    sink.finish();
    if dirty {
        emit(AgentEvent::ToolOutputSnapshot {
            id: req.call_id.to_owned(),
            output: sink.preview(),
        });
    }
    loop_result?;

    let mut result = sink.value();
    let ok = exec_status == "ok" && !timed_out && !cancelled && !kernel_died;
    result["ok"] = json!(ok);
    result["language"] = json!(req.language.as_str());
    if let Some(runtime_name) = runtime_name {
        result["runtime"] = json!(runtime_name);
    }
    result["execution_count"] = json!(execution_count);
    result["timed_out"] = json!(timed_out);
    result["cancelled"] = json!(cancelled);
    result["timeout_seconds"] = json!(req.timeout_seconds);
    result["duration_ms"] = json!(started.elapsed().as_millis() as u64);
    if kernel_died {
        result["kernel_restarted"] = json!(true);
    }
    if let Some(notice) = notice {
        let merged = match result.get("notice").and_then(Value::as_str) {
            Some(existing) if !existing.is_empty() => format!("{notice} {existing}"),
            _ => notice,
        };
        result["notice"] = json!(merged);
    }
    if timed_out {
        result["error"] = json!(error_summary.unwrap_or_else(|| format!(
            "{lang_label} cell timed out after {}s; kernel was interrupted. Pass reset: true if state appears corrupted.",
            req.timeout_seconds
        )));
    } else if cancelled {
        result["error"] = json!(
            error_summary
                .unwrap_or_else(|| format!("{lang_label} cell cancelled; kernel was interrupted."))
        );
    } else if !ok {
        result["error"] =
            json!(error_summary.unwrap_or_else(|| format!("{lang_label} execution failed.")));
    }
    if !ok
        && let Some(policy) = req.sandbox.as_deref()
        && (result["error"]
            .as_str()
            .is_some_and(pp_sandbox::Policy::is_denied_output)
            || result["output"]
                .as_str()
                .is_some_and(pp_sandbox::Policy::is_denied_output))
    {
        let meta = policy.denial_metadata();
        result["sandbox"] = json!({
            "blocked": true,
            "mode": meta.mode,
            "network": meta.network,
            "writable_roots": meta.writable_roots,
            "hint": meta.hint,
        });
    }

    Ok(CellOutcome {
        value: result,
        images,
    })
}
