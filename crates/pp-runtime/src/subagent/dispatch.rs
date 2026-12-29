//! Batch dispatch, worker launch and run settlement.

use anyhow::{Context, Result, ensure};
use pp_config::config::ModelRole;
use pp_core::cancellation;
use pp_core::cancellation::CancellationToken;
use pp_core::model::ThinkLevel;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, mpsc},
    thread,
};

use crate::agent::input::InputQueue;

use super::catalog;
use super::observe::HubEvent;
use super::task_tool::Batch;
use super::worker::worker;
use super::{
    Binding, Live, Record, Run, Spec, Work, is_read_only_child_tool, lock, now, validate_schema,
};

impl Binding {
    pub(super) fn spawn(
        &self,
        batch: Batch,
        plan: bool,
        token: &CancellationToken,
    ) -> Result<Value> {
        ensure!(self.max_concurrency() > 0, super::TASK_DISABLED_ERROR);
        ensure!(
            self.depth == 0
                && self.depth < self.inner.settings.max_recursion_depth
                && !self.spawns.is_empty()
                && !self.readonly,
            "this agent is not allowed to spawn further subagents"
        );
        ensure!(
            !batch.tasks.is_empty() && batch.tasks.len() <= 32,
            "tasks count must be in 1..=32"
        );
        // The whole batch uses one snapshot of available roles; an old prompt or a hand-written call must also pass validation.
        let roles = self.model_roles();
        let definitions = self.custom_roles();
        let available = self
            .available_roles(&roles, &definitions)
            .map(|(def, role)| (def.name.as_str(), (def, role)))
            .collect::<BTreeMap<_, _>>();
        let custom_default = roles.get(&ModelRole::Default).filter(|role| role.enabled);
        let mut names = BTreeSet::new();
        let mut prepared = Vec::new();
        for item in batch.tasks {
            cancellation::check(token)?;
            let role = item.role.as_str();
            ensure!(
                !matches!(role, "default" | "plan"),
                "DEFAULT and PLAN are reserved for the main agent"
            );
            let &(def, model_role) = available.get(role).with_context(|| {
                if let Some((role, _)) = catalog::task_roles().find(|(_, def)| def.name == role)
                    && !roles
                        .get(&role)
                        .is_some_and(|assignment| assignment.enabled)
                {
                    return format!(
                        "model role {} is not selected; enable it in /agents first",
                        role.name()
                    );
                }
                "unknown or disabled task role; select a listed role".to_owned()
            })?;
            let assignment = model_role.and_then(|role| roles.get(&role));
            let (model, thinking) = if let Some(assignment) = assignment {
                (assignment.model.clone(), assignment.effort)
            } else {
                let explicit = self.inner.settings.agent_models.get(&def.name);
                let inherit = explicit.is_none()
                    && def
                        .model
                        .as_deref()
                        .is_some_and(|m| m.eq_ignore_ascii_case("inherit"));
                let model = if inherit {
                    &self.model
                } else {
                    explicit
                        .or(def.model.as_ref())
                        .or_else(|| custom_default.map(|default| &default.model))
                        .context("subagent model is required")?
                };
                let thinking = def
                    .thinking
                    .or_else(|| inherit.then_some(self.thinking))
                    .or_else(|| custom_default.map(|default| default.effort))
                    .unwrap_or(ThinkLevel::None);
                (model.clone(), thinking)
            };
            ensure!(
                !item.task.trim().is_empty(),
                "subagent task must not be empty"
            );
            if let Some(name) = &item.name {
                ensure!(
                    !name.trim().is_empty() && names.insert(name.to_lowercase()),
                    "duplicate or empty agent name"
                );
            }
            ensure!(
                !plan || !item.isolated,
                "plan mode does not allow workspace isolation"
            );
            let output = item.output_schema.clone().or_else(|| def.output.clone());
            if let Some(schema) = &output {
                validate_schema(schema)?;
            }
            let mcp_tools = lock(&self.inner.mcp_tools);
            let normalized_tools = def.tools.as_ref().map(|list| {
                list.iter()
                    .filter_map(|raw| {
                        let normalized = catalog::normalize_tool_name(raw);
                        if normalized.is_none() {
                            tracing::debug!(role = %def.name, tool = %raw, "ignoring unsupported subagent allowlist tool");
                        }
                        normalized
                    })
                    .collect::<Vec<_>>()
            });
            let disallowed_set: BTreeSet<String> = def
                .disallowed_tools
                .as_ref()
                .map(|list| {
                    let mut set = BTreeSet::new();
                    for raw in list {
                        if let Some(mapped) = catalog::normalize_tool_name(raw) {
                            if mapped == "bash" {
                                set.insert("bash_task".to_owned());
                            }
                            set.insert(mapped);
                        }
                    }
                    set
                })
                .unwrap_or_default();
            let configured_tools = normalized_tools.as_ref();
            let mut tools = configured_tools.cloned().unwrap_or_else(|| {
                [
                    "read",
                    "rg",
                    "glob",
                    "web_search",
                    "ast_grep",
                    "find",
                    "ast_edit",
                    "lsp",
                    "edit",
                    "write",
                    "bash",
                    "bash_task",
                    "eval",
                    "ask",
                    "wait",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
            });
            if configured_tools.is_none() {
                let mcp_names = if def.readonly {
                    &mcp_tools.read_only
                } else {
                    &mcp_tools.all
                };
                tools.extend(mcp_names.iter().cloned());
            }
            if !disallowed_set.is_empty() {
                tools.retain(|name| !disallowed_set.contains(name));
            }
            let all_remaining_readonly = !tools.is_empty()
                && tools.iter().all(|name| {
                    is_read_only_child_tool(name, |name| {
                        mcp_tools.read_only.iter().any(|tool| tool == name)
                    })
                });
            let empty_allowlist_readonly = configured_tools.is_some_and(|list| list.is_empty())
                && def.disallowed_tools.is_none();
            let disallows_all_mutations = disallowed_set.contains("write")
                && disallowed_set.contains("edit")
                && (disallowed_set.contains("bash") || !tools.iter().any(|t| t == "bash"))
                && (disallowed_set.contains("eval") || !tools.iter().any(|t| t == "eval"));
            let readonly = plan
                || item.readonly
                || def.readonly
                || all_remaining_readonly
                || empty_allowlist_readonly
                || disallows_all_mutations;
            if readonly {
                tools.retain(|name| {
                    is_read_only_child_tool(name, |name| {
                        mcp_tools.read_only.iter().any(|tool| tool == name)
                    })
                });
            }
            drop(mcp_tools);
            tools.retain(|t| t != "task" && t != "todo" && !t.starts_with("plan_"));
            let prompt = if model_role.is_some() && readonly && !def.readonly {
                include_str!("../prompts/roles/read-only.md").trim_end()
            } else {
                &def.prompt
            };
            let mut spec = Spec {
                model_role,
                role_route: model_role.zip(assignment).map(|(role, assignment)| {
                    pp_config::config::RoleRoute {
                        role,
                        primary: pp_config::config::RoleModel {
                            model: model.clone(),
                            effort: thinking,
                        },
                        fallback: assignment.fallback.clone(),
                    }
                }),
                definition: role.to_owned(),
                prompt: prompt.to_owned(),
                context: batch.context.clone(),
                model,
                thinking,
                tools,
                spawns: vec![],
                output_schema: output,
                cwd: self.cwd.clone(),
                depth: self.depth + 1,
                readonly,
                isolated: item.isolated,
                max_turns: def.max_turns,
                cost: None,
            };
            (self.inner.validate)(&mut spec)?;
            prepared.push((item, spec, def.blocking));
        }
        // Model and capability prechecks finish before any worker launches.
        let mut records = Vec::new();
        {
            let mut state = lock(&self.inner.state);
            ensure!(!state.stopping, "subagent supervisor is stopping");
            for (item, spec, blocking) in prepared {
                state.disk.next_id += 1;
                let id = format!("a{}", state.disk.next_id);
                let run_id = format!("r{}", state.disk.next_id);
                let registered_ms = now();
                let record = Record {
                    id: id.clone(),
                    name: item.name.unwrap_or_else(|| spec.definition.clone()),
                    parent: self.owner.clone(),
                    generation: 1,
                    status: "idle".into(),
                    spec,
                    session_file: None,
                    registered_ms: Some(registered_ms),
                    updated_ms: registered_ms,
                };
                state.disk.agents.insert(id.clone(), record.clone());
                state.disk.runs.insert(
                    run_id.clone(),
                    Run {
                        id: run_id.clone(),
                        agent_id: id,
                        owner: self.owner.clone(),
                        status: "queued".into(),
                        task: item.task.clone(),
                        result: None,
                        consumed: false,
                        duration_ms: 0,
                        started_ms: now(),
                        requests: 0,
                        tokens: 0,
                        cost: None,
                    },
                );
                records.push((record, run_id, item.task, blocking));
            }
            self.inner.save(&state)?;
        }
        for (record, run_id, _, _) in &records {
            self.inner.observe(
                &record.id,
                Some(run_id),
                record.generation,
                None,
                None,
                Some(HubEvent::RunState {
                    status: "queued".into(),
                }),
            );
        }
        let mut results = Vec::new();
        for (record, run_id, task, blocking) in records {
            let launch_error = self.launch(record.clone(), &run_id, task, token).err();
            if let Some(error) = &launch_error {
                self.settle(
                    &run_id,
                    json!({"ok":false,"error":format!("{error:#}")}),
                    0,
                    Some(record.generation),
                )?;
            }
            let agent_id = lock(&self.inner.state).disk.runs[&run_id].agent_id.clone();
            let value = match launch_error {
                Some(error) => json!({
                    "agent_id": agent_id,
                    "run_id": run_id,
                    "status": "failed",
                    "error": format!("{error:#}"),
                    "output_uri": format!("agent://{agent_id}"),
                    "blocking": blocking,
                }),
                None => json!({
                    "agent_id": agent_id,
                    "run_id": run_id,
                    "status": "queued",
                    "output_uri": format!("agent://{agent_id}"),
                    "blocking": blocking,
                }),
            };
            results.push(value);
        }
        for value in &mut results {
            if value["blocking"] == true {
                let id = value["run_id"]
                    .as_str()
                    .context("missing run ID")?
                    .to_owned();
                value["results"] = self.wait(&[id], u64::MAX, token)?;
            }
        }
        let run_ids = results
            .iter()
            .map(|task| task["run_id"].clone())
            .collect::<Vec<_>>();
        Ok(json!({"ok":true,"tasks":results,"wait_args":{"run_ids":run_ids}}))
    }
    pub(super) fn launch(
        &self,
        mut record: Record,
        run: &str,
        task: String,
        parent_token: &CancellationToken,
    ) -> Result<()> {
        ensure!(self.max_concurrency() > 0, super::TASK_DISABLED_ERROR);
        ensure!(
            !self.inner.plan_mode || !record.spec.isolated,
            "Plan mode can only view existing isolated sessions; isolated runs cannot be resumed."
        );
        let token = parent_token.child_token();
        let mut state = lock(&self.inner.state);
        ensure!(
            !state.stopping,
            "Agent is shutting down; resume is temporarily unavailable"
        );
        // A worker that has decided to exit may still hold Live but no longer reads the queue; treat it as parked and let
        // a new worker take over, so new tasks are never enqueued into an unconsumed channel.
        if state
            .retiring
            .get(&record.id)
            .is_some_and(|generation| *generation == record.generation)
        {
            state.live.remove(&record.id);
            state.retiring.remove(&record.id);
        }
        if state.live.contains_key(&record.id) {
            if run.is_empty() {
                return Ok(());
            }
            state
                .disk
                .agents
                .get_mut(&record.id)
                .context("unknown agent")?
                .status = "queued".into();
            self.inner.save(&state)?;
            self.inner.observe(
                &record.id,
                None,
                record.generation,
                None,
                None,
                Some(HubEvent::AgentState {
                    status: "queued".into(),
                }),
            );
            let live = state
                .live
                .get_mut(&record.id)
                .context("missing live agent")?;
            live.cancellation = token.clone();
            live.input.begin_run()?;
            live.sender.send(Work {
                accounting: lock(&self.inner.accounting).clone(),
                run: run.into(),
                task,
                cancellation: token,
            })?;
            return Ok(());
        }
        let prev_record = state.disk.agents.get(&record.id).cloned();
        record.generation += 1;
        record.status = if run.is_empty() { "idle" } else { "queued" }.into();
        let generation = record.generation;
        let status = record.status.clone();
        state.disk.agents.insert(record.id.clone(), record.clone());
        let input = InputQueue::default();
        if let Err(error) = input.begin_run() {
            match prev_record {
                Some(prev) => {
                    state.disk.agents.insert(record.id.clone(), prev);
                }
                None => {
                    state.disk.agents.remove(&record.id);
                }
            }
            return Err(error);
        }
        let (sender, receiver) = mpsc::channel();
        state.live.insert(
            record.id.clone(),
            Live {
                sender: sender.clone(),
                input: input.clone(),
                cancellation: token.clone(),
                generation,
            },
        );
        if let Err(error) = self.inner.save(&state) {
            state.live.remove(&record.id);
            match prev_record {
                Some(prev) => {
                    state.disk.agents.insert(record.id.clone(), prev);
                }
                None => {
                    state.disk.agents.remove(&record.id);
                }
            }
            return Err(error);
        }
        state.workers += 1;
        let weak = Arc::downgrade(&self.inner);
        let id = record.id.clone();
        if let Err(error) = thread::Builder::new()
            .name(format!("pp-{id}"))
            .spawn(move || worker(weak, record, generation, input, receiver))
        {
            state.workers = state.workers.saturating_sub(1);
            state.live.remove(&id);
            match prev_record {
                Some(prev) => {
                    state.disk.agents.insert(id.clone(), prev);
                }
                None => {
                    state.disk.agents.remove(&id);
                }
            }
            let _ = self.inner.save(&state);
            return Err(error.into());
        }
        // Publish the queued status before waking the worker so a late queued never overwrites running.
        self.inner.observe(
            &id,
            None,
            generation,
            None,
            None,
            Some(HubEvent::AgentState { status }),
        );
        if !run.is_empty()
            && let Err(error) = sender.send(Work {
                accounting: lock(&self.inner.accounting).clone(),
                run: run.into(),
                task,
                cancellation: token,
            })
        {
            // Roll back generation/status on send failure using the already-held state guard
            // so callers can settle cleanly without deadlocking.
            if state
                .live
                .get(&id)
                .is_some_and(|l| l.generation == generation)
            {
                state.live.remove(&id);
            }
            match prev_record {
                Some(prev) => {
                    state.disk.agents.insert(id.clone(), prev);
                }
                None => {
                    state.disk.agents.remove(&id);
                }
            }
            let _ = self.inner.save(&state);
            return Err(error.into());
        }
        Ok(())
    }
    pub(super) fn settle(
        &self,
        run: &str,
        result: Value,
        duration_ms: u64,
        expected_generation: Option<u64>,
    ) -> Result<()> {
        let mut state = lock(&self.inner.state);
        let r = state.disk.runs.get_mut(run).context("unknown run")?;
        r.status = if result["cancelled"] == true {
            "cancelled"
        } else if result["ok"] == true {
            "completed"
        } else {
            "failed"
        }
        .into();
        r.result = Some(result);
        r.duration_ms = duration_ms;
        let agent_id = r.agent_id.clone();
        let status = r.status.clone();
        let (generation, set_idle) = match state.disk.agents.get_mut(&agent_id) {
            Some(record) => {
                let matches_gen = expected_generation.is_none_or(|g| record.generation == g);
                if matches_gen {
                    record.status = "idle".into();
                    record.updated_ms = now();
                }
                (record.generation, matches_gen)
            }
            None => (0, false),
        };
        self.inner.save(&state)?;
        self.inner.observe(
            &agent_id,
            Some(run),
            generation,
            None,
            None,
            Some(HubEvent::RunState { status }),
        );
        if set_idle {
            self.inner.observe(
                &agent_id,
                None,
                generation,
                None,
                None,
                Some(HubEvent::AgentState {
                    status: "idle".into(),
                }),
            );
        }
        self.inner.changed.notify_all();
        Ok(())
    }
}
