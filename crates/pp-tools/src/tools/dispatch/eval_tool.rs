//! `eval` tool branch: persistent Python REPL kernel execution and the nested host tool callback bridge.

use super::*;
use pp_core::cancellation::Cancelled;
use std::cell::Cell;

impl Tools {
    pub(in crate::tools) fn run_eval(
        &self,
        call: &mut ExecuteCall<'_, '_, '_>,
        hook: Option<&dyn ToolHookCall>,
        images: &mut Vec<read::ToolImage>,
        permissions: pp_config::config::PermissionMode,
        sandbox: pp_sandbox::SandboxView<'_>,
    ) -> Result<(Value, Option<PlanChange>, Option<todo::TodoChange>)> {
        let args = EvalArgs::parse(call.arguments)?;
        let selected = match args.language {
            Some(language) => language,
            None if self.eval_py_available => EvalLanguage::Py,
            None if self.eval_js_available.is_some() => EvalLanguage::Js,
            None => EvalLanguage::Py,
        };
        let (language, interpreter, call_tag) = match selected {
            EvalLanguage::Py => {
                ensure!(
                    self.eval_py_available,
                    "Python eval is unavailable (Python 3.9+ interpreter not found; configure eval.interpreter if needed)."
                );
                (
                    pp_eval::Language::Python,
                    self.eval_interpreter.as_deref(),
                    "py",
                )
            }
            EvalLanguage::Js => {
                ensure!(
                    self.eval_js_available.is_some(),
                    "JavaScript eval is unavailable (Bun or Node.js >= 18 runtime not found; configure eval.js_runtime if needed)."
                );
                (
                    pp_eval::Language::JavaScript,
                    self.eval_js_runtime.as_deref(),
                    "js",
                )
            }
        };
        let _ = args.title.as_deref();
        ensure!(!args.code.trim().is_empty(), "code must not be blank");
        let timeout_seconds = args
            .timeout_seconds
            .unwrap_or(self.limits.eval_timeout_seconds);
        ensure!(
            (1..=self.limits.eval_max_timeout_seconds).contains(&timeout_seconds),
            "timeout_seconds must be an integer between 1 and {} seconds (eval.max_timeout_seconds); omit it to use {} seconds.",
            self.limits.eval_max_timeout_seconds,
            self.limits.eval_timeout_seconds
        );
        let cache_dir = self.cache_dir()?;
        let sandbox_policy = if permissions == pp_config::config::PermissionMode::FullAccess {
            None
        } else {
            sandbox.policy()?
        };
        let sink = output::OutputSink::new(self.limits.output, self.artifacts.clone());

        let policy = call.policy;
        let cancellation = call.cancellation;
        let outer_call_id = call.call_id;
        let seq = Cell::new(0u64);
        let mut active_workflow = match call.policy {
            ToolPolicy::Execute { workflow } => Some(workflow.clone()),
            _ => None,
        };
        let mut todo_change: Option<todo::TodoChange> = None;
        let mut nested_hook_context: Vec<String> = Vec::new();
        let mut nested_hook_halt: Option<HookHalt> = None;

        /// Maximum images attached to the model per eval cell, so repeated plotting cannot blow up the request and vision tokens.
        const MAX_EVAL_IMAGES: usize = 4;
        let mut omitted_images = 0usize;

        let outcome = {
            let emit = RefCell::new(&mut *call.emit);
            let web = &mut *call.web;
            let mut forward_emit = |event: AgentEvent| (emit.borrow_mut())(event);
            self.eval.execute(
                pp_eval::CellRequest {
                    language,
                    cwd: &self.cwd,
                    cache_dir: &cache_dir,
                    interpreter,
                    code: &args.code,
                    call_id: outer_call_id,
                    timeout_seconds,
                    reset: args.reset,
                    sandbox: sandbox_policy,
                },
                cancellation,
                sink,
                &mut forward_emit,
                &mut |tool_name, tool_args| {
                    let next = seq.get().saturating_add(1);
                    seq.set(next);
                    let bridge_call_id = format!("{outer_call_id}:{call_tag}:{next}");
                    let mut bridge_emit = |event: AgentEvent| (emit.borrow_mut())(event);
                    self.run_eval_bridge_call(
                        tool_name,
                        tool_args,
                        &bridge_call_id,
                        policy,
                        &mut active_workflow,
                        hook,
                        cancellation,
                        &mut bridge_emit,
                        web,
                        images,
                        &mut omitted_images,
                        &mut todo_change,
                        &mut nested_hook_context,
                        &mut nested_hook_halt,
                    )
                },
            )?
        };

        call.nested_hook_context.extend(nested_hook_context);
        if call.nested_hook_halt.is_none() {
            call.nested_hook_halt = nested_hook_halt;
        }

        let mut value = outcome.value;
        if images.len() > MAX_EVAL_IMAGES {
            omitted_images += images.len() - MAX_EVAL_IMAGES;
            images.truncate(MAX_EVAL_IMAGES);
        }
        for captured in outcome.images {
            if images.len() >= MAX_EVAL_IMAGES {
                omitted_images += 1;
                continue;
            }
            match self
                .web_cache
                .borrow()
                .images
                .decode(&format!("eval:{}", captured.mime_type), &captured.bytes)
            {
                Ok(decoded) => {
                    let remaining = MAX_EVAL_IMAGES.saturating_sub(images.len());
                    if decoded.images.len() > remaining {
                        omitted_images += decoded.images.len() - remaining;
                    }
                    images.extend(decoded.images.into_iter().take(remaining));
                }
                Err(error) => tracing::warn!(
                    event = "eval_image_decode_failed",
                    error = %error,
                    "dropping invalid image emitted by eval"
                ),
            }
        }
        if omitted_images > 0 {
            value["images_omitted"] = json!(omitted_images);
            value["images_notice"] = json!(format!(
                "At most {MAX_EVAL_IMAGES} images are attached per eval call; {omitted_images} additional image(s) omitted."
            ));
        }

        Ok((value, None, todo_change))
    }

    #[allow(clippy::too_many_arguments)]
    fn run_eval_bridge_call(
        &self,
        name: &str,
        args: &Value,
        call_id: &str,
        policy: ToolPolicy<'_>,
        active_workflow: &mut Option<WorkflowState>,
        hook: Option<&dyn ToolHookCall>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
        web: &mut web_search::WebHandler<'_>,
        images: &mut Vec<read::ToolImage>,
        omitted_images: &mut usize,
        todo_change: &mut Option<todo::TodoChange>,
        hook_context: &mut Vec<String>,
        hook_halt: &mut Option<HookHalt>,
    ) -> Result<Value> {
        if matches!(name, "eval" | "yield" | "checkpoint" | "rewind")
            || is_plan_tool(name)
            || name.starts_with("plan_")
        {
            return Ok(json!({
                "ok": false,
                "error": format!("Tool '{name}' cannot be called from inside eval.")
            }));
        }
        if hook_halt.is_some() {
            return Ok(json!({
                "ok": false,
                "error": "Not executed: previous tool hook halted the batch."
            }));
        }
        let mut arguments = serde_json::to_string(args).context("serializing eval bridge args")?;
        let mut hook_ask: Option<String> = None;

        if let Some(hook) = hook
            && let Some(pre) =
                hook.run_pre_nested_tool(name, call_id, &arguments, cancellation, emit)?
        {
            if let Some(reason) = pre.stop_reason {
                *hook_halt = Some(HookHalt::Stop(reason.clone()));
                return Ok(json!({
                    "ok": false,
                    "error": format!("Not executed: {reason}")
                }));
            }
            if let Some(reason) = pre.deny_reason {
                return Ok(json!({
                    "ok": false,
                    "error": format!("Not executed: {reason}")
                }));
            }
            hook_context.extend(pre.additional_context);
            hook_ask = pre.ask_reason;
            if let Some(updated) = pre.updated_arguments {
                arguments = updated;
            }
        }

        let mut nested_emit = |event: AgentEvent| {
            // Forward only real side-effect events such as file mutations and diagnostics to the host, so internal sub-calls cannot overwrite the eval card state.
            if matches!(
                event,
                AgentEvent::FileChanged { .. } | AgentEvent::LspDiagnostics { .. }
            ) {
                emit(event);
            }
        };
        let bridge_policy = match (policy, active_workflow.as_ref()) {
            (ToolPolicy::Execute { .. }, Some(workflow)) => ToolPolicy::Execute { workflow },
            _ => policy,
        };
        let mut nested_call = ExecuteCall {
            name,
            arguments: &arguments,
            call_id,
            policy: bridge_policy,
            cancellation,
            emit: &mut nested_emit,
            web,
            wait_keepalive: None,
            nested_hook_context: Vec::new(),
            nested_hook_halt: None,
        };

        let mut nested_images = Vec::new();
        let (mut value, cancelled) = match self.execute_inner(
            &mut nested_call,
            None,
            hook_ask.as_deref(),
            &mut nested_images,
        ) {
            Ok((value, _plan, todo)) => {
                if name == "task" {
                    self.reserve_task_results(&value);
                }
                const MAX_EVAL_IMAGES: usize = 4;
                let remaining = MAX_EVAL_IMAGES.saturating_sub(images.len());
                if nested_images.len() > remaining {
                    *omitted_images += nested_images.len() - remaining;
                }
                images.extend(nested_images.into_iter().take(remaining));
                if let Some(mut change) = todo {
                    if let Some(wf) = active_workflow.as_mut() {
                        wf.todos = change.phases.clone();
                        wf.todo_plan_id = change.plan.as_ref().map(|plan| plan.plan_id.clone());
                        if let Some(plan_change) = &change.plan
                            && let Some(content) = &plan_change.content
                            && let Some(document) = wf.plan.as_mut()
                            && document.id == plan_change.plan_id
                        {
                            document.content = content.clone();
                        }
                    }
                    if let Some(previous) = todo_change.as_ref()
                        && let (Some(prev_plan), Some(next_plan)) =
                            (previous.plan.as_ref(), change.plan.as_mut())
                        && prev_plan.plan_id == next_plan.plan_id
                        && next_plan.content.is_none()
                    {
                        next_plan.content = prev_plan.content.clone();
                    }
                    *todo_change = Some(change);
                }
                (value, false)
            }
            Err(error) => {
                if error.chain().any(|cause| cause.is::<CleanupError>()) {
                    return Err(error);
                }
                let is_cancelled = error.chain().any(|cause| cause.is::<Cancelled>());
                let err_val = if is_cancelled {
                    json!({
                        "ok": false,
                        "cancelled": true,
                        "error": "Tool cancelled; side effects may have occurred."
                    })
                } else {
                    json!({
                        "ok": false,
                        "error": format!("{error:#}")
                    })
                };
                (err_val, is_cancelled)
            }
        };

        if let Some(hook) = hook
            && !cancelled
        {
            let is_error = value.get("ok").and_then(Value::as_bool) != Some(true);
            match hook.run_post_tool(
                crate::PostToolCall {
                    is_error,
                    name,
                    call_id,
                    arguments: &arguments,
                    value: &value,
                },
                cancellation,
                emit,
            ) {
                Ok(Some(post)) => {
                    hook_context.extend(post.additional_context);
                    if let Some(updated) = post.updated_output {
                        value = updated;
                    }
                    if let Some(reason) = post.stop_reason
                        && hook_halt.is_none()
                    {
                        *hook_halt = Some(HookHalt::Stop(reason));
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    if error.chain().any(|cause| cause.is::<CleanupError>())
                        || error.chain().any(|cause| cause.is::<Cancelled>())
                    {
                        return Err(error);
                    }
                    if hook_halt.is_none() {
                        *hook_halt = Some(HookHalt::Failure(error));
                    }
                }
            }
        }

        Ok(value)
    }
}
