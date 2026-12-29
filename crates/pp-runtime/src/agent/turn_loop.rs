//! Supplementary input application/return at the turn loop and commit boundaries.
use super::{
    Agent, Session, debug,
    input::{InputQueue, PendingInput},
    plan_sync, todo,
    turn::{self, RequestUpdate, TurnOutcome, TurnResources, append_developer_to, response_input},
    usage::SessionEstimate,
};
use anyhow::{Result, bail};
use pp_core::cancellation::{self, CancellationToken, Cancelled, RunOutcome};
use pp_core::events::AgentEvent;
use std::collections::VecDeque;

/// At most 8 hook continuations per `run_loop`; tool calls and steering do not reset the count.
const STOP_HOOK_LIMIT: u8 = 8;

fn check_subagent_budgets(
    binding: Option<&crate::subagent::Binding>,
    session: &mut Session,
    state: &mut LoopState,
) -> Result<bool> {
    let Some(binding) = binding else {
        return Ok(false);
    };
    if binding.depth == 0 {
        return Ok(false);
    }
    let budget = binding.request_budget();
    if budget > 0 && state.request_count >= budget.saturating_mul(3) / 2 {
        bail!("subagent request budget exhausted; partial results are saved in history.");
    }
    if let Some(token_limit) = binding.token_budget()
        && u128::from(state.subagent_tokens) * 2 >= u128::from(token_limit) * 3
    {
        bail!(
            "subagent token budget exhausted ({} tokens); partial results are saved in history.",
            state.subagent_tokens
        );
    }
    if let Some(cost_limit) = binding.cost_budget_usd()
        && state.subagent_cost_usd >= cost_limit * 1.5
    {
        bail!(
            "subagent cost budget exhausted (${:.4}); partial results are saved in history.",
            state.subagent_cost_usd
        );
    }
    let mut history_changed = false;
    if budget > 0 && state.request_count == budget {
        append_developer_to(
            session,
            "Request budget reached. Finish your current work and return the partial findings now."
                .into(),
        );
        history_changed = true;
    }
    if !state.resource_budget_warned
        && (binding
            .token_budget()
            .is_some_and(|limit| state.subagent_tokens >= limit)
            || binding
                .cost_budget_usd()
                .is_some_and(|limit| state.subagent_cost_usd >= limit))
    {
        state.resource_budget_warned = true;
        append_developer_to(
            session,
            "Token or cost budget reached. Finish your current work and return the partial findings now.".into(),
        );
        history_changed = true;
    }
    Ok(history_changed)
}

struct LoopState {
    request_count: usize,
    subagent_tokens: u64,
    subagent_cost_usd: f64,
    resource_budget_warned: bool,
    claim_boundary: bool,
    reminder: todo::TodoReminderState,
    freshness: todo::TodoFreshnessState,
    stop_hook_active: bool,
    stop_continues: u8,
    pruned_since_progress: bool,
    overflow_stage: u8,
    payload_retried: bool,
    cached_usage: Option<pp_core::context::ContextUsage>,
    // Incremental usage accounting for this task run: only new messages are serialized, and wholesale history replacement invalidates it explicitly.
    estimate: SessionEstimate,
}

impl Default for LoopState {
    fn default() -> Self {
        Self {
            request_count: 0,
            subagent_tokens: 0,
            subagent_cost_usd: 0.0,
            resource_budget_warned: false,
            claim_boundary: true,
            reminder: todo::TodoReminderState::default(),
            freshness: todo::TodoFreshnessState::default(),
            stop_hook_active: false,
            stop_continues: 0,
            pruned_since_progress: false,
            overflow_stage: 0,
            payload_retried: false,
            cached_usage: None,
            estimate: SessionEstimate::default(),
        }
    }
}

impl Agent {
    pub(in crate::agent) fn run_loop(
        &mut self,
        mut user: Option<&str>,
        input: Option<&InputQueue>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<RunOutcome> {
        self.tools.yielded.borrow_mut().take();
        self.tools.start_wait_batch();
        self.configure_find_ranker();
        let mut state = LoopState::default();
        // Only the `hooks` field is borrowed; identity and eligibility are fixed on loop entry.
        let hooks = super::hooks::scope(
            &self.hooks,
            self.subagent.as_ref(),
            &self.workflow,
            &self.tools.permission,
            self.hook_agent_type.as_deref(),
        );
        if let Some(schema) = &mut self.output_schema {
            schema.reset_retries();
            append_developer_to(&mut self.session, schema.instruction_message());
        }
        loop {
            self.journal.check()?;
            self.ensure_subagents()?;
            if cancellation.is_cancelled() {
                self.persist_pending_input(user.take())?;
                return Err(Cancelled.into());
            }
            if self.receive_subagents(emit)? {
                state.cached_usage = None;
            }
            if self.runtime_model_pending() {
                self.persist_pending_input(user.take())?;
            }
            if self.apply_runtime_models_changed()? {
                state.cached_usage = None;
                // A model switch may rebuild history across protocols, so the old manual accumulation no longer matches the native request.
                state.estimate.invalidate();
            }
            plan_sync::sync_plan_todos(
                &self.tools,
                &mut self.journal,
                &mut self.workflow,
                emit,
                true,
            )?;
            if self.refresh_instructions_changed()? {
                state.cached_usage = None;
                // The system prompt rewrites the first message in place, so the byte count must be accumulated again.
                state.estimate.invalidate();
            }
            if self.receive_lsp_diagnostics(emit)? {
                state.cached_usage = None;
            }
            // Supplementary boundary: only before the first normal request, and after the previous turn's full reply/tool batch was committed successfully.
            let claimed = match (input, state.claim_boundary) {
                (Some(queue), true) => queue.claim_steering(false)?,
                _ => VecDeque::new(),
            };
            state.claim_boundary = true;
            if !claimed.is_empty() {
                state.cached_usage = None;
                if self.apply_pending(claimed, input, &mut user, cancellation, emit)? > 0 {
                    state.freshness.reset();
                }
            }
            let usage = match state.cached_usage.take() {
                Some(usage) => usage,
                None => self.context_usage_cached(&mut state.estimate)?,
            };
            emit(AgentEvent::ContextUpdated { usage });
            if self.maybe_prune_or_compact(usage, &mut state, &mut user, cancellation, emit)? {
                continue;
            }
            // Steering hooks and context preparation may outlast a model change.
            // Rebuild for the new model without claiming more input, spending a
            // turn or replaying the already committed tools.
            if self.runtime_model_pending() {
                state.claim_boundary = false;
                continue;
            }
            let metadata = super::agent_metadata!(self);
            if let Some(debug) = &mut self.debug
                && debug
                    .request(&self.session, &metadata, self.journal.id())
                    .is_err()
            {
                debug::DebugState::warn_unavailable();
                self.debug = None;
            }
            // The pre-request usage was computed at this turn's entry, so context publishing reuses it and avoids a second full estimate.
            let mut published_usage = Some(usage);
            if check_subagent_budgets(self.subagent.as_ref(), &mut self.session, &mut state)? {
                // History changed after the usage estimate, so the publishing path must re-estimate.
                published_usage = None;
            }
            self.publish_context_snapshot_with_usage(published_usage);
            if let Some(limit) = self.max_turns
                && state.request_count >= limit
            {
                return Err(pp_core::cancellation::MaxTurnsExceeded { limit }.into());
            }
            state.request_count += 1;
            emit(AgentEvent::AssistantStarted);
            let max_attempts = self.request_max_attempts();
            let update = RequestUpdate {
                user: user.take(),
                instructions: self.pending_instructions.as_deref(),
                debug: &mut self.debug,
                pending_project_load: &mut self.pending_project_load,
                reported_project_load: &mut self.reported_project_load,
            };
            let mut plan_dirty = false;
            let resources = TurnResources {
                client: &mut self.client,
                max_attempts,
                skills: &self.request_skills,
                last_request: &mut self.last_request,
                session_output_tokens: &mut self.session_output_tokens,
                thinking_history: &mut self.thinking_history,
                tools: &self.tools,
                journal: &mut self.journal,
                workflow: &mut self.workflow,
                input,
                plan_dirty: &mut plan_dirty,
                reminder: &mut state.reminder,
                freshness: &mut state.freshness,
                hooks: hooks.clone(),
                cache_keepalive: self.catalog.cache_keepalive_settings(),
            };
            let pre_request_raw_tokens = usage.estimated_tokens;
            let mut layout = self.transmission.prepare(
                &mut self.session,
                &self.current_model.reference,
                resources.client.transport(),
                false,
            )?;
            let finished = turn::run_turn(
                resources,
                &mut self.session,
                layout.as_mut(),
                &metadata,
                update,
                cancellation,
                emit,
            );
            let finished = match finished {
                Ok(finished) => {
                    self.record_subagent_turn_usage(&mut state, pre_request_raw_tokens);
                    state.payload_retried = false;
                    state.pruned_since_progress = false;
                    state.overflow_stage = 0;
                    finished
                }
                Err(error) => {
                    if self.handle_turn_error(error, &mut state, &mut user, cancellation, emit)? {
                        continue;
                    }
                    unreachable!("handle_turn_error returns Err when not retrying");
                }
            };
            self.pending_instructions = None;
            self.journal.commit((&self.session).into())?;
            self.tools.commit_wait_results()?;
            if self.commit_exploration(cancellation)? {
                state.estimate.invalidate();
                state.freshness.reset();
            }
            if matches!(finished, TurnOutcome::PlanSubmitted) && !cancellation.is_cancelled() {
                self.receive_subagents(emit)?;
            }
            if self.apply_runtime_models_changed()? {
                // Same as at loop entry: after a model switch the history may already be rebuilt across protocols.
                state.estimate.invalidate();
            }
            if plan_dirty {
                self.refresh_plan_progress(emit)?;
            }
            let usage = self.context_usage_cached(&mut state.estimate)?;
            emit(AgentEvent::ContextUpdated { usage });
            state.cached_usage = Some(usage);
            if self.tools.yielded.borrow().is_some() {
                if let Some(binding) = self.subagent.clone()
                    && binding.pending()
                {
                    state.cached_usage = None;
                    self.tools.yielded.borrow_mut().take();
                    self.wait_owned_subagents(cancellation, emit)?;
                    append_developer_to(&mut self.session,"Owned background work completed after your submitted result. Review the new results and submit a fresh final yield.".into());
                    continue;
                }
                return Ok(RunOutcome::Completed);
            }
            if matches!(finished, TurnOutcome::PlanSubmitted) {
                self.workflow
                    .plan
                    .as_mut()
                    .expect("submitted plan exists")
                    .status = pp_core::plan::PlanStatus::Ready;
                if let Err(error) = self.journal.write_workflow(&self.workflow) {
                    self.workflow
                        .plan
                        .as_mut()
                        .expect("submitted plan exists")
                        .status = pp_core::plan::PlanStatus::Draft;
                    return Err(error);
                }
                turn::publish_todo_state(&self.workflow, emit);
                return Ok(RunOutcome::AwaitingPlanReview);
            }
            if let TurnOutcome::Completed {
                awaiting_user_answer,
                text,
            } = finished
            {
                if let Some(outcome) = self.handle_completed_turn(
                    awaiting_user_answer,
                    text,
                    &hooks,
                    &mut state,
                    input,
                    &mut user,
                    cancellation,
                    emit,
                )? {
                    return Ok(outcome);
                }
                continue;
            }
            cancellation::check(cancellation)?;
        }
    }

    fn maybe_prune_or_compact(
        &mut self,
        usage: pp_core::context::ContextUsage,
        state: &mut LoopState,
        user: &mut Option<&str>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<bool> {
        let effective_tokens = self.calibrated_context_tokens(usage.estimated_tokens);
        let should_compact = usage.auto_compact
            && usage.context_window.is_some_and(|window| {
                u128::from(effective_tokens) * 100
                    >= u128::from(window) * u128::from(usage.threshold_percent)
            });
        let should_prune = !should_compact
            && !state.pruned_since_progress
            && self.auto_prune
            && usage.context_window.is_some_and(|window| {
                u128::from(effective_tokens) * 100
                    >= u128::from(window) * u128::from(self.auto_prune_threshold_percent)
            });
        if should_prune {
            self.persist_pending_input(user.take())?;
            state.pruned_since_progress = true;
            if self
                .prune_history_with_before(false, Some(usage.estimated_tokens))?
                .is_some()
            {
                state.estimate.invalidate();
                cancellation::check(cancellation)?;
                return Ok(true);
            }
        }
        if should_compact {
            // Save accepted input exactly once before cutoff, capacity, or
            // quota checks can fail. Never journal the temporary summary.
            self.persist_pending_input(user.take())?;
            if matches!(
                self.compact_impl(true, cancellation, emit)?,
                super::context::CompactionOutcome::Compacted { .. }
            ) {
                self.anchor_todos_after_compaction(&mut state.freshness)?;
            }
            // Compaction replaces the whole history, so the next estimate must recompute fully.
            state.estimate.invalidate();
            cancellation::check(cancellation)?;
            // Files may also change during summarization; reload, re-estimate and re-check thresholds before sending the normal request.
            return Ok(true);
        }
        Ok(false)
    }

    fn record_subagent_turn_usage(&mut self, state: &mut LoopState, pre_request_raw_tokens: u64) {
        // A reduced wire request cannot calibrate the full session's token estimate.
        self.last_request_raw_tokens = self
            .last_request
            .filter(|_| !self.transmission.reduced(&self.current_model.reference))
            .map(|_| pre_request_raw_tokens);
        if self
            .subagent
            .as_ref()
            .is_some_and(|binding| binding.depth > 0)
        {
            if let Some(turn_usage) = self.last_request {
                let turn_tokens = turn_usage
                    .input_tokens
                    .saturating_add(turn_usage.output_tokens);
                state.subagent_tokens = state.subagent_tokens.saturating_add(turn_tokens);
                if let Some(price) = self.catalog.cost(&self.current_model.reference) {
                    let cost = price.calculate(turn_usage).or_else(|| {
                        price.calculate(pp_core::context::TokenUsage {
                            cached_tokens: Some(0),
                            cache_write_tokens: Some(0),
                            ..turn_usage
                        })
                    });
                    if let Some(total) = cost.map(|c| c.total())
                        && total.is_finite()
                        && total >= 0.0
                    {
                        state.subagent_cost_usd += total;
                    }
                }
            } else {
                state.subagent_tokens =
                    state.subagent_tokens.saturating_add(pre_request_raw_tokens);
            }
        }
    }

    fn handle_turn_error(
        &mut self,
        error: anyhow::Error,
        state: &mut LoopState,
        user: &mut Option<&str>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<bool> {
        if pp_llm::retry::is_context_overflow(&error) && state.overflow_stage < 2 {
            cancellation::check(cancellation)?;
            self.persist_pending_input(user.take())?;
            let mut recovered = false;
            if state.overflow_stage == 0 {
                state.overflow_stage = 1;
                if self.prune_history_with_before(true, None)?.is_some() {
                    recovered = true;
                }
            }
            if !recovered && state.overflow_stage == 1 {
                state.overflow_stage = 2;
                match self.compact_impl(true, cancellation, emit) {
                    Ok(super::context::CompactionOutcome::Compacted { .. }) => {
                        self.anchor_todos_after_compaction(&mut state.freshness)?;
                        recovered = true;
                    }
                    Ok(_) => {}
                    Err(error) if pp_core::cancellation::is_control_error(&error) => {
                        return Err(error);
                    }
                    Err(error) => {
                        // Only fall through to fallback/overflow reporting on model-layer failures
                        // or non-compactable context; propagate persistence and I/O errors immediately.
                        if !pp_llm::retry::model_request_failed(&error)
                            && !super::context::is_compaction_unavailable(&error)
                        {
                            return Err(error);
                        }
                    }
                }
            }
            if recovered {
                state.estimate.invalidate();
                state.cached_usage = None;
                state.claim_boundary = false;
                return Ok(true);
            }
            // Emergency pruning and compaction freed no space, so take the existing model failure/fallback path.
            if !self.model_source.is_fallback()
                && let Some(limit) = self.max_turns
                && state.request_count >= limit
            {
                return Err(pp_core::cancellation::MaxTurnsExceeded { limit }.into());
            }
            self.pending_instructions = None;
            if self.activate_fallback(emit)? {
                state.claim_boundary = false;
                state.estimate.invalidate();
                return Ok(true);
            }
            return Err(error);
        }
        if pp_llm::retry::model_request_failed(&error) {
            cancellation::check(cancellation)?;
            if pp_llm::retry::is_payload_too_large(&error)
                && !state.payload_retried
                && self
                    .max_turns
                    .is_none_or(|limit| state.request_count < limit)
                && self
                    .transmission
                    .recover(&self.current_model.reference, &mut self.session)?
            {
                tracing::info!(event = "retry_without_old_images", status = 413);
                state.payload_retried = true;
                state.claim_boundary = false;
                return Ok(true);
            }
            // A failed main-model request still consumes the --max-turns budget: once turns are exhausted,
            // terminate at the limit instead of activating the fallback model or issuing extra requests;
            // a fallback's own failure keeps the existing semantics and surfaces the model error directly.
            if !self.model_source.is_fallback()
                && let Some(limit) = self.max_turns
                && state.request_count >= limit
            {
                return Err(pp_core::cancellation::MaxTurnsExceeded { limit }.into());
            }
            self.pending_instructions = None;
            if self.activate_fallback(emit)? {
                state.claim_boundary = false;
                state.payload_retried = false;
                // The fallback model may switch protocols and rebuild history.
                state.estimate.invalidate();
                return Ok(true);
            }
            return Err(error);
        }
        Err(error)
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_completed_turn(
        &mut self,
        awaiting_user_answer: bool,
        text: String,
        hooks: &super::hooks::HookScope,
        state: &mut LoopState,
        input: Option<&InputQueue>,
        user: &mut Option<&str>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<Option<RunOutcome>> {
        state.cached_usage = None;
        plan_sync::sync_plan_todos(
            &self.tools,
            &mut self.journal,
            &mut self.workflow,
            emit,
            true,
        )?;
        if let Some(binding) = self.subagent.clone()
            && binding.pending()
        {
            self.wait_owned_subagents(cancellation, emit)?;
            return Ok(None);
        }
        if self.tools.yield_schema.is_some() && self.tools.yielded.borrow().is_none() {
            bail!(
                "structured subagent task did not call yield; result does not satisfy the completion protocol."
            );
        }
        let remind = todo::eligible(&self.workflow, &state.reminder, awaiting_user_answer);
        // A completion candidate awaiting the user or holding an error never runs Stop; only root Execute is eligible.
        let stop_hooks = !awaiting_user_answer && hooks.enabled(pp_config::config::HookEvent::Stop);
        // Atomic "claim or close": the final reply and new supplementary input are arbitrated only inside this short lock.
        // With a Stop handler the queue stays open so the user can still supply input while the script runs.
        if let Some(queue) = input {
            let batch = queue.claim_steering(!remind && !stop_hooks)?;
            if !batch.is_empty() && self.apply_pending(batch, input, user, cancellation, emit)? > 0
            {
                // This boundary only consumes a fixed batch; messages arriving during confirmation wait for the next boundary.
                state.freshness.reset();
                state.claim_boundary = false;
                return Ok(None);
            }
        }
        if remind {
            cancellation::check(cancellation)?;
            let attempt = state.reminder.count + 1;
            let text = todo::reminder_text(&self.workflow.todos, attempt);
            append_developer_to(&mut self.session, text);
            self.journal.commit((&self.session).into())?;
            let event = AgentEvent::TodoReminder {
                todos: todo::open_todos(&self.workflow.todos),
                attempt,
                max_attempts: todo::TODO_REMINDERS_MAX,
            };
            self.journal.event(&event);
            self.journal.check()?;
            state.reminder.count = attempt;
            state.reminder.awaiting_progress = true;
            emit(event);
            return Ok(None);
        }
        if let Err(reason) = self
            .output_schema
            .as_ref()
            .map_or(Ok(()), |schema| schema.validate(&text))
        {
            if self
                .output_schema
                .as_mut()
                .is_some_and(super::output_schema::OutputSchema::consume_retry)
            {
                let message = super::output_schema::OutputSchema::correction_message(&reason);
                append_developer_to(&mut self.session, message);
                self.journal.commit((&self.session).into())?;
                return Ok(None);
            }
            bail!("output does not match --output-schema: {reason}");
        }
        if stop_hooks {
            // The queue lock is not held while the script runs; on return, re-arbitrate the stop decision and input.
            let effect = self.hook_stop(&text, state.stop_hook_active, cancellation, emit)?;
            cancellation::check(cancellation)?;
            // `continue:false` is a task-level stop: it applies before supplementary input,
            // the queue stays as is, and pending items are left for the next run.
            if let Some(effect) = &effect
                && let Some(reason) = &effect.stop_reason
            {
                bail!("{reason}");
            }
            if let Some(queue) = input {
                let batch = queue.claim_steering(false)?;
                if !batch.is_empty()
                    && self.apply_pending(batch, input, user, cancellation, emit)? > 0
                {
                    state.freshness.reset();
                    state.claim_boundary = false;
                    return Ok(None);
                }
            }
            if let Some(effect) = effect
                && let Some(reason) = effect.deny_reason
            {
                if state.stop_continues >= STOP_HOOK_LIMIT {
                    bail!("Stop hook continuation limit reached ({STOP_HOOK_LIMIT}).");
                }
                state.stop_continues += 1;
                state.stop_hook_active = true;
                // Feedback goes into native developer history: a restore never re-runs the script.
                append_developer_to(&mut self.session, reason);
                self.journal.commit((&self.session).into())?;
                return Ok(None);
            }
        }
        // Final arbitration: atomically claim or close the queue; late batches are still applied at the next boundary.
        if let Some(queue) = input {
            let batch = queue.claim_steering(true)?;
            if !batch.is_empty() && self.apply_pending(batch, input, user, cancellation, emit)? > 0
            {
                state.freshness.reset();
                state.claim_boundary = false;
                return Ok(None);
            }
        }
        Ok(Some(RunOutcome::Completed))
    }

    // Apply one supplementary batch at the commit boundary: first account for the initial input that is
    // not yet persisted, then append, persist and confirm item by item. Confirmed items are never returned;
    // on cancellation or a persistence failure the unapplied items go back—the return happens at a single
    // exit, so failure paths need not maintain matching push_front calls.
    // Returns how many items were accepted: when hooks reject them all the caller must not treat that as new input to the model.
    pub(in crate::agent) fn apply_pending(
        &mut self,
        mut batch: VecDeque<PendingInput>,
        input: Option<&InputQueue>,
        user: &mut Option<&str>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<usize> {
        let result = (|| -> Result<usize> {
            if user.is_some()
                && let Err(error) = self.persist_pending_input(user.take())
            {
                return Err(error);
            }
            let mut accepted = 0usize;
            while !batch.is_empty() {
                if cancellation.is_cancelled() {
                    return Err(Cancelled.into());
                }
                let item = batch.front().expect("batch is non-empty");
                // Supplementary input also passes UserPromptSubmit first: a rejection drops only this item, a failure stops the task.
                let effect = self.hook_user_input(item.prompt(), cancellation, emit)?;
                if let Some(effect) = &effect {
                    if let Some(reason) = &effect.deny_reason {
                        let item = batch.pop_front().expect("batch is non-empty");
                        emit(AgentEvent::UserInputRejected {
                            id: item.id,
                            text: item.into_display(),
                            reason: reason.clone(),
                        });
                        continue;
                    }
                    if let Some(reason) = &effect.stop_reason {
                        bail!("{reason}");
                    }
                }
                let before_len = self.session_len();
                if let Some(prepared) = &item.prepared {
                    turn::append_input_to(&mut self.session, prepared);
                } else {
                    self.append_user(item.prompt());
                }
                if let Some(effect) = &effect
                    && !effect.additional_context.is_empty()
                {
                    turn::append_developer_to(
                        &mut self.session,
                        effect.additional_context.join("\n\n"),
                    );
                }
                if let Err(error) = self.persist_pending_input(Some(item.prompt())) {
                    self.truncate_session(before_len);
                    return Err(error);
                }
                if let Some(snapshot) = &mut self.exploration {
                    snapshot.steering.push(item.prompt().to_owned());
                    if let Some(prepared) = &item.prepared {
                        turn::append_input_to(&mut snapshot.session, prepared);
                    } else {
                        turn::append_user_to(&mut snapshot.session, item.prompt());
                    }
                    if let Some(effect) = &effect
                        && !effect.additional_context.is_empty()
                    {
                        turn::append_developer_to(
                            &mut snapshot.session,
                            effect.additional_context.join("\n\n"),
                        );
                    }
                    self.check_snapshot_budget()?;
                }
                let item = batch.pop_front().expect("batch is non-empty");
                accepted += 1;
                emit(AgentEvent::UserInputAccepted {
                    id: item.id,
                    text: item.into_display(),
                });
            }
            Ok(accepted)
        })();
        if result.is_err() {
            self.restore_pending(input, batch);
        }
        result
    }

    fn anchor_todos_after_compaction(
        &mut self,
        freshness: &mut todo::TodoFreshnessState,
    ) -> Result<()> {
        let is_root = self.subagent.as_ref().is_none_or(|b| b.depth == 0);
        if is_root && todo::has_active_open_todos(&self.workflow) {
            append_developer_to(
                &mut self.session,
                todo::compaction_anchor_text(&self.workflow.todos),
            );
            self.journal.commit((&self.session).into())?;
            freshness.on_compacted();
        } else {
            freshness.reset();
        }
        Ok(())
    }

    fn restore_pending(&self, input: Option<&InputQueue>, batch: VecDeque<PendingInput>) {
        if let Some(queue) = input
            && let Err(error) = queue.restore_front(batch)
        {
            tracing::error!(event = "queue_restore_failed", error = format!("{error:#}"));
        }
    }

    pub(in crate::agent) fn session_len(&self) -> usize {
        super::persistence::SessionRef::from(&self.session).len()
    }

    // Roll back the in-memory user/developer appends that are not persisted yet.
    fn truncate_session(&mut self, len: usize) {
        match &mut self.session {
            Session::Completion(request) => request.messages.truncate(len),
            Session::Response(request) => response_input(request).truncate(len),
        }
    }
}
