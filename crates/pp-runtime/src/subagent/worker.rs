//! Permit acquisition, idle worker detach and the worker main loop.

use anyhow::{Context, Result, bail, ensure};
use pp_core::cancellation;
use pp_core::cancellation::CancellationToken;
use pp_core::events::AgentEvent;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use crate::agent::Agent;
use crate::agent::input::InputQueue;

use super::observe::HubEvent;
use super::workspace;
use super::{
    Binding, IDLE_POLL_INTERVAL, Inner, Record, Work, accumulate_cost, atomic_json, lock, now,
};

struct ConcurrencyState {
    limit: usize,
    active: usize,
    next_ticket: u64,
    queue: VecDeque<u64>,
}

/// FIFO concurrency gate whose limit can be updated live in `0..=32`.
pub(super) struct ConcurrencyPool {
    state: Mutex<ConcurrencyState>,
    changed: Condvar,
}

pub(super) struct RunPermit {
    pool: Arc<ConcurrencyPool>,
}

impl Drop for RunPermit {
    fn drop(&mut self) {
        let mut state = lock(&self.pool.state);
        state.active = state.active.saturating_sub(1);
        self.pool.changed.notify_all();
    }
}

impl ConcurrencyPool {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            state: Mutex::new(ConcurrencyState {
                limit,
                active: 0,
                next_ticket: 0,
                queue: VecDeque::new(),
            }),
            changed: Condvar::new(),
        }
    }

    pub(super) fn limit(&self) -> usize {
        lock(&self.state).limit
    }

    pub(super) fn set_limit(&self, limit: usize) {
        let mut state = lock(&self.state);
        state.limit = limit;
        self.changed.notify_all();
    }

    pub(super) fn notify_all(&self) {
        self.changed.notify_all();
    }

    #[cfg(test)]
    pub(super) fn available_permits(&self) -> usize {
        let state = lock(&self.state);
        state.limit.saturating_sub(state.active)
    }

    fn acquire(
        self: &Arc<Self>,
        stopping: &AtomicBool,
        token: &CancellationToken,
    ) -> Result<RunPermit> {
        struct QueueGuard<'a> {
            pool: &'a ConcurrencyPool,
            ticket: u64,
            settled: bool,
        }
        impl Drop for QueueGuard<'_> {
            fn drop(&mut self) {
                if !self.settled {
                    let mut state = lock(&self.pool.state);
                    state.queue.retain(|&entry| entry != self.ticket);
                    self.pool.changed.notify_all();
                }
            }
        }

        let ticket = {
            let mut state = lock(&self.state);
            let ticket = state.next_ticket;
            state.next_ticket = state.next_ticket.wrapping_add(1);
            state.queue.push_back(ticket);
            ticket
        };
        let mut guard = QueueGuard {
            pool: self,
            ticket,
            settled: false,
        };
        let mut state = lock(&self.state);
        loop {
            if token.is_cancelled() || stopping.load(Ordering::Acquire) {
                state.queue.retain(|&entry| entry != ticket);
                guard.settled = true;
                self.changed.notify_all();
                return Err(pp_core::cancellation::Cancelled.into());
            }
            if state.limit == 0 {
                state.queue.retain(|&entry| entry != ticket);
                guard.settled = true;
                self.changed.notify_all();
                bail!(super::TASK_DISABLED_ERROR);
            }
            if state.queue.front() == Some(&ticket) && state.active < state.limit {
                state.queue.pop_front();
                state.active += 1;
                guard.settled = true;
                self.changed.notify_all();
                return Ok(RunPermit {
                    pool: Arc::clone(self),
                });
            }
            // The cancellation token does not wake this condvar, so a bounded tick checks cancellation.
            state = self
                .changed
                .wait_timeout(state, IDLE_POLL_INTERVAL)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

impl Binding {
    pub(super) fn permit(&self, token: &CancellationToken) -> Result<RunPermit> {
        self.inner.semaphore.acquire(&self.inner.stopping, token)
    }
    pub(crate) fn interaction<T>(
        &self,
        token: &CancellationToken,
        f: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        cancellation::check(token)?;
        f()
    }
    pub(crate) fn request_budget(&self) -> usize {
        self.inner.settings.request_budget
    }
    pub(crate) fn token_budget(&self) -> Option<u64> {
        self.inner.settings.token_budget
    }
    pub(crate) fn cost_budget_usd(&self) -> Option<f64> {
        self.inner.settings.cost_budget_usd
    }
}

/// An idle worker removes its own Live slot under the state lock before exiting: it may exit only
/// once no queued work remains, so `launch`/`followup` never enqueue into an unconsumed channel.
fn detach_idle_worker(inner: &Inner, id: &str, generation: u64) -> bool {
    let mut state = lock(&inner.state);
    let queued = state
        .disk
        .runs
        .values()
        .any(|run| run.agent_id == id && matches!(run.status.as_str(), "queued" | "running"));
    if queued
        || !state
            .live
            .get(id)
            .is_some_and(|live| live.generation == generation)
    {
        return false;
    }
    state.live.remove(id);
    drop(state);
    inner.changed.notify_all();
    true
}

pub(super) fn worker(
    weak: Weak<Inner>,
    record: Record,
    generation: u64,
    input: InputQueue,
    receiver: mpsc::Receiver<Work>,
) {
    let Some(inner) = weak.upgrade() else { return };
    struct WorkerExit {
        inner: Arc<Inner>,
        id: String,
        generation: u64,
    }
    impl Drop for WorkerExit {
        fn drop(&mut self) {
            let parked;
            {
                let mut state = lock(&self.inner.state);
                state.workers = state.workers.saturating_sub(1);
                if state.retiring.get(&self.id) == Some(&self.generation) {
                    state.retiring.remove(&self.id);
                }
                let same_generation = state
                    .disk
                    .agents
                    .get(&self.id)
                    .is_some_and(|record| record.generation == self.generation);
                parked = same_generation
                    && state
                        .disk
                        .agents
                        .get(&self.id)
                        .is_some_and(|record| record.status != "parked");
                if same_generation {
                    state.live.remove(&self.id);
                }
                // The normal exit path has already parked and persisted the record, so this
                // fallback rewrites the registry only when it owns a real state transition.
                if parked {
                    if let Some(record) = state.disk.agents.get_mut(&self.id) {
                        record.status = "parked".into();
                    }
                    let _ = self.inner.save(&state);
                }
                self.inner.changed.notify_all();
            }
            // Publish parked only on a real state transition.
            if parked {
                self.inner.observe(
                    &self.id,
                    None,
                    self.generation,
                    None,
                    None,
                    Some(HubEvent::AgentState {
                        status: "parked".into(),
                    }),
                );
            }
        }
    }
    let _exit = WorkerExit {
        inner: inner.clone(),
        id: record.id.clone(),
        generation,
    };
    let mut record = record;
    let mut binding = Binding {
        inner,
        owner: record.id.clone(),
        depth: record.spec.depth,
        spawns: record.spec.spawns.clone(),
        model: record.spec.model.clone(),
        thinking: record.spec.thinking,
        cwd: record.spec.cwd.clone(),
        readonly: record.spec.readonly,
    };
    let mut agent: Option<Agent> = None;
    let mut workspace_ready = !record.spec.isolated;
    // The idle TTL counts from the end of the last real work; the 50ms diagnostic tick cannot extend it.
    let idle_ttl = (binding.inner.settings.idle_ttl_ms != 0)
        .then(|| Duration::from_millis(binding.inner.settings.idle_ttl_ms));
    let mut idle_since = Instant::now();
    // Late diagnostics keep the id of the run they belong to and continue that run's event sequence.
    let mut late_sequences: BTreeMap<String, u64> = BTreeMap::new();
    loop {
        let work = match receiver.recv_timeout(IDLE_POLL_INTERVAL) {
            Ok(work) => work,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if idle_ttl.is_some_and(|ttl| idle_since.elapsed() >= ttl)
                    && detach_idle_worker(&binding.inner, &record.id, generation)
                {
                    break;
                }
                if let Some(native) = agent.as_mut() {
                    // The last run is settled. Apply role changes to the resident
                    // session without starting a run or extending its idle TTL.
                    if native.runtime_model_pending()
                        && let Err(error) = native.apply_runtime_models()
                    {
                        tracing::warn!(agent = %record.id, error = %error, "idle model switch failed");
                    }
                    // Append report events only: no run status/result/request changes and nothing delivered to the parent model.
                    let polled = native.poll_lsp_diagnostics_with_run(&mut |origin, event| {
                        let sequence = origin.map(|run| {
                            let sequence = late_sequences.entry(run.to_owned()).or_insert(0);
                            *sequence += 1;
                            *sequence
                        });
                        binding.inner.observe(
                            &record.id,
                            origin,
                            generation,
                            sequence,
                            Some(&event),
                            None,
                        );
                    });
                    if let Err(error) = polled {
                        lock(&binding.inner.cleanup_errors).push(error);
                        let _ = detach_idle_worker(&binding.inner, &record.id, generation);
                        break;
                    }
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let started = Instant::now();
        let mut run_sequence = 0u64;
        let _ = input.begin_run();
        let mut last = String::new();
        // The permit covers initialization, every model round, tool execution and result settlement; RAII releases it even on error.
        let mut permit = None;
        let outcome = (|| -> Result<Value> {
            permit = Some(binding.permit(&work.cancellation)?);
            {
                let mut state = lock(&binding.inner.state);
                state
                    .disk
                    .runs
                    .get_mut(&work.run)
                    .context("unknown run")?
                    .status = "running".into();
                let current = state
                    .disk
                    .agents
                    .get_mut(&record.id)
                    .context("unknown agent")?;
                current.status = "running".into();
                current.updated_ms = now();
                binding.inner.save(&state)?;
            }
            binding.inner.observe(
                &record.id,
                None,
                generation,
                None,
                None,
                Some(HubEvent::AgentState {
                    status: "running".into(),
                }),
            );
            binding.inner.observe(
                &record.id,
                Some(&work.run),
                generation,
                None,
                None,
                Some(HubEvent::RunState {
                    status: "running".into(),
                }),
            );
            cancellation::check(&work.cancellation)?;
            if agent.is_none() {
                if !workspace_ready {
                    record.spec.cwd = workspace::prepare(
                        &record.spec.cwd,
                        &binding.inner.directory(),
                        &record.id,
                        &work.cancellation,
                    )?;
                    binding.cwd = record.spec.cwd.clone();
                    workspace_ready = true;
                }
                let factory = lock(&binding.inner.factory)
                    .clone()
                    .context("supervisor stopped")?;
                agent = Some(factory(&record, binding.clone())?);
            }
            let native = agent.as_mut().context("agent initialization failed")?;
            native.set_task_accounting(work.accounting.clone());
            native.set_lsp_run_id(Some(work.run.clone()));
            let mut requests = 0usize;
            let mut tokens = 0u64;
            let mut cost = Some(0.0);
            let outcome = native.run(&work.task, &work.cancellation, Some(&input), &mut |event| {
                run_sequence += 1;
                match &event {
                    AgentEvent::AssistantFinished { text } if !text.trim().is_empty() => {
                        last = text.clone()
                    }
                    AgentEvent::ModelRequestStarted => requests += 1,
                    AgentEvent::ModelRequestFinished {
                        usage: Some(usage), ..
                    } => {
                        tokens += usage.input_tokens + usage.output_tokens;
                        let current_price = lock(&binding.inner.state)
                            .disk
                            .agents
                            .get(&record.id)
                            .and_then(|r| r.spec.cost);
                        cost = accumulate_cost(cost, current_price, *usage);
                    }
                    AgentEvent::ModelRequestFinished { usage: None, .. } => cost = None,
                    _ => {}
                }
                if matches!(
                    event,
                    AgentEvent::ModelRequestStarted | AgentEvent::ModelRequestFinished { .. }
                ) {
                    {
                        let mut state = lock(&binding.inner.state);
                        if let Some(run) = state.disk.runs.get_mut(&work.run) {
                            run.requests = requests;
                            run.tokens = tokens;
                            if matches!(event, AgentEvent::ModelRequestFinished { .. }) {
                                run.cost = cost;
                            }
                        }
                    }
                    binding.inner.bump_revision();
                }
                // The whole JSON line plus newline is written inside one agent append lock, so control threads never interleave with it.
                binding.inner.observe(
                    &record.id,
                    Some(&work.run),
                    generation,
                    Some(run_sequence),
                    Some(&event),
                    None,
                );
            });
            let session_path = binding
                .inner
                .directory()
                .join(format!("{}.session.json", record.id));
            let is_current = lock(&binding.inner.state)
                .disk
                .agents
                .get(&record.id)
                .is_some_and(|r| r.generation == generation);
            if is_current {
                // Perform full JSON serialization and directory fsync outside the global hub lock.
                native.save_child(&session_path)?;
                let mut state = lock(&binding.inner.state);
                if let Some(current) = state
                    .disk
                    .agents
                    .get_mut(&record.id)
                    .filter(|r| r.generation == generation)
                {
                    current.session_file = Some(session_path);
                }
            }
            let outcome = outcome?;
            let result = if outcome == pp_core::cancellation::RunOutcome::Cancelled {
                json!({"ok":false,"cancelled":true,"output":last})
            } else {
                ensure!(
                    !last.trim().is_empty() || native.yielded().is_some(),
                    "subagent returned no result"
                );
                json!({"ok":true,"output":native.yielded().unwrap_or(Value::String(last.clone()))})
            };
            let mut state = lock(&binding.inner.state);
            if let Some(run) = state.disk.runs.get_mut(&work.run) {
                run.requests = requests;
                run.tokens = tokens;
                run.cost = cost;
            }
            drop(state);
            Ok(result)
        })();
        let outcome = outcome.and_then(|mut value| {
            if record.spec.isolated {
                let write_lock = lock(&binding.inner.write_lock).clone();
                let _guard = write_lock.as_ref().map(|serial| lock(serial));
                let patches = workspace::capture(
                    &binding.inner.directory(),
                    &record.id,
                    value["ok"] == true,
                    &CancellationToken::new(),
                )?;
                value["patches"] = json!(patches);
            }
            Ok(value)
        });
        let mut result = match outcome {
            Ok(value) => value,
            Err(error) => {
                let result = json!({"ok":false,"cancelled":work.cancellation.is_cancelled(),"error":format!("{error:#}"),"partial_output":last});
                if error
                    .chain()
                    .any(|cause| cause.is::<pp_core::cancellation::CleanupError>())
                {
                    lock(&binding.inner.cleanup_errors).push(error);
                }
                result
            }
        };
        let output_path = binding
            .inner
            .directory()
            .join(format!("{}.result.json", work.run));
        if let Err(error) = atomic_json(&output_path, &result) {
            result = json!({"ok":false,"error":format!("failed to save result file: {error:#}")});
        } else if let Some(text) = result["output"]
            .as_str()
            .filter(|s| s.chars().count() > 11500)
        {
            let preview = text.chars().take(5000).collect::<String>();
            result["output"] = json!(preview);
            result["truncated"] = json!(true);
            result["output_path"] = json!(output_path);
        }

        if let Err(e) = binding.settle(
            &work.run,
            result,
            started.elapsed().as_millis() as u64,
            Some(generation),
        ) {
            tracing::error!(error=%e,"subagent result persist failed");
        }
        // Only the end of real work resets the idle baseline; a diagnostic tick cannot extend the TTL.
        idle_since = Instant::now();
        late_sequences.insert(work.run.clone(), run_sequence);
        let state = lock(&binding.inner.state);
        if state.stopping
            || state
                .disk
                .agents
                .get(&record.id)
                .is_none_or(|r| r.generation != generation)
        {
            break;
        }
        drop(state);
        drop(permit);
    }
    if let Some(native) = agent.as_mut() {
        // Cancel that owner's wait on park/exit; a worker sharing the parent Registry never stops the parent process.
        native.cancel_lsp_diagnostics();
        if record.spec.isolated
            && let Err(error) = native.stop_lsp()
        {
            if let Some(cleanup) = native.lsp_cleanup() {
                lock(&binding.inner.lsp_cleanup).push(cleanup);
            }
            lock(&binding.inner.cleanup_errors).push(error);
        }
    }
    let session_path = binding
        .inner
        .directory()
        .join(format!("{}.session.json", record.id));
    let is_current = lock(&binding.inner.state)
        .disk
        .agents
        .get(&record.id)
        .is_some_and(|r| r.generation == generation);
    if is_current && let Some(agent) = agent {
        let _ = agent.save_child(&session_path);
    }
    let parked;
    {
        let mut state = lock(&binding.inner.state);
        parked = state
            .disk
            .agents
            .get(&record.id)
            .is_some_and(|r| r.generation == generation && r.status != "parked");
        if state
            .disk
            .agents
            .get(&record.id)
            .is_some_and(|r| r.generation == generation)
        {
            state.live.remove(&record.id);
            if let Some(r) = state.disk.agents.get_mut(&record.id) {
                r.status = "parked".into();
            }
            let _ = binding.inner.save(&state);
        }
        binding.inner.changed.notify_all();
    }
    if parked {
        binding.inner.observe(
            &record.id,
            None,
            generation,
            None,
            None,
            Some(HubEvent::AgentState {
                status: "parked".into(),
            }),
        );
    }
}
