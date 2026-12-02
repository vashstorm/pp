//! Worker-side Plan mode lifecycle: mode entry/exit with access-scoped MCP
//! handoff, safe external plan import, review-token validation, and the two
//! post-approval execution handoffs.
//!
//! Every permission change is persisted through the journal's transactional
//! workflow record before or as part of the transition, and a failed MCP
//! cleanup keeps the fail-closed `plan_cleanup_error` gate so no request can
//! start with incomplete MCP access.

mod handoff;
mod source;
mod sync;
mod token;

use super::plan_sync::sync_restored_todos;
use super::{
    Agent, ExecutionPreparation, ModelChoice, OpenAiClient, Protocol, Session, ThinkLevel, history,
    persistence::{self, Metadata},
};
use anyhow::{Result, anyhow};
use pp_config::config::{ModelCatalog, ModelRole, RoleRoute};
use pp_config::model_state::Selection;
use pp_core::cancellation;
use pp_core::cancellation::CancellationToken;
use pp_core::model::ModelSource;
use pp_core::plan::WorkMode;
use pp_core::plan::WorkflowState;
use pp_mcp::Access;
use pp_tools::project_instructions;

const NOT_CURRENT: &str = "Plan review is no longer current.";
const CHANGED: &str = "Plan changed; review the new revision before executing.";
const NO_TASKS: &str = "Plan must contain at least one Markdown TODO item.";
const PENDING: &str = "Apply pending input before approving the plan.";
const NOT_PLAN: &str = "Plan mode is not active.";
const NO_PLAN: &str = "No saved plan.";
const NO_ORIGIN: &str = "Enter the task before reviewing this plan.";
const TASKS_CHANGED: &str = "Plan tasks changed; re-plan before completing.";

struct ExecutionModel {
    choice: ModelChoice,
    effort: ThinkLevel,
    prompt_cache_key_enabled: bool,
    prompt_cache_retention: Option<pp_config::models::PromptCacheRetention>,
    route: Option<RoleRoute>,
    client: OpenAiClient,
    same_response_source: bool,
}

impl ExecutionModel {
    fn metadata<'a>(
        &'a self,
        tools: &'a pp_tools::Tools,
        base_system: &'a str,
        prompt_source: Option<&'a crate::system_prompt::Snapshot>,
    ) -> Metadata<'a> {
        Metadata {
            role_route: self.route.as_ref(),
            cwd: tools.cwd(),
            model_reference: &self.choice.reference,
            think_level: self.effort,
            edit_mode: tools.edit_mode(),
            tool_limits: tools.limits,
            base_system,
            prompt_source,
        }
    }
}

pub(super) enum SavedInstructions {
    Completion(async_openai::types::chat::ChatCompletionRequestSystemMessageContent),
    Response(Option<String>),
}

impl SavedInstructions {
    pub(super) fn take(session: &mut Session) -> Self {
        match session {
            Session::Completion(request) => {
                let Some(async_openai::types::chat::ChatCompletionRequestMessage::System(message)) =
                    request.messages.first_mut()
                else {
                    unreachable!("session has system instructions");
                };
                Self::Completion(std::mem::replace(&mut message.content, "".into()))
            }
            Session::Response(request) => Self::Response(request.instructions.take()),
        }
    }

    pub(super) fn restore(self, session: &mut Session) {
        match (self, session) {
            (Self::Completion(content), Session::Completion(request)) => {
                let Some(async_openai::types::chat::ChatCompletionRequestMessage::System(message)) =
                    request.messages.first_mut()
                else {
                    unreachable!("session has system instructions");
                };
                message.content = content;
            }
            (Self::Response(instructions), Session::Response(request)) => {
                request.instructions = instructions
            }
            _ => unreachable!("saved instructions belong to the current protocol"),
        }
    }
}

impl Agent {
    pub(super) fn resolve_plan_model(
        &self,
        catalog: &ModelCatalog,
    ) -> Result<(Selection, Option<RoleRoute>, ModelSource)> {
        if let Some(selection) = self.models.override_selection() {
            return Ok((selection, None, ModelSource::Override));
        }
        let assignment = catalog.role_selection(
            ModelRole::Plan,
            &self.current_model.reference,
            self.think_level,
        )?;
        let route = catalog.role_route(ModelRole::Plan);
        let source = if route.is_some() {
            ModelSource::Role
        } else {
            ModelSource::Default
        };
        let selection = Selection {
            reference: assignment.model,
            effort: assignment.effort,
        };
        Ok((selection, route, source))
    }

    /// Execution model: the single resolution exit `resolve()` (manual override → configured
    /// default); roles are never applied implicitly.
    fn default_execution_model(&self) -> Result<ExecutionModel> {
        let (config, selection) = Self::resolve_selection(&self.models)?;
        let same_response_source = self.client.same_source(&config)
            && same_provider(&self.current_model.reference, &config.model_reference);
        let mut client = OpenAiClient::new(&config)?;
        #[cfg(debug_assertions)]
        if let Some(scripts) = self.client.mock_scripts() {
            client.set_mock_scripts(scripts.clone())?;
        }
        client.set_task_accounting(self.task_status.accounting.clone());
        Ok(ExecutionModel {
            choice: ModelChoice {
                reference: selection.reference,
                model: config.model,
                protocol: config.protocol,
                thinking: config.thinking,
                context_window: config.context_window,
            },
            effort: selection.effort,
            prompt_cache_key_enabled: config.prompt_cache_key,
            prompt_cache_retention: config.prompt_cache_retention,
            route: None,
            client,
            same_response_source,
        })
    }

    fn execution_session(
        &self,
        model: &ExecutionModel,
        workflow: &WorkflowState,
        keep: bool,
    ) -> Result<Session> {
        let definitions = self.tools.all_definitions(WorkMode::Execute);
        let system = self.compose_prompt(
            &crate::subagent::catalog::workflow_instructions(workflow, self.tools.plan_dir()),
            workflow.mode_name(),
            &model.choice.model,
            definitions.iter().map(|tool| tool.name.clone()).collect(),
        )?;
        let edit_mode = self.tools.edit_mode();
        let mut session = if !keep {
            Session::new(
                model.choice.model.clone(),
                model.choice.protocol,
                String::new(),
                edit_mode,
            )
        } else if model.choice.protocol != self.current_model.protocol
            || model.choice.protocol == Protocol::Response && !model.same_response_source
        {
            history::convert(
                &self.session,
                model.choice.model.clone(),
                model.choice.protocol,
                edit_mode,
            )?
        } else {
            self.session.clone()
        };
        session.set_model(&model.choice.model);
        session.set_instructions(system);
        session.set_tools(definitions);
        session.set_think_level(model.effort);
        session.apply_cache_policy(
            model.prompt_cache_key_enabled,
            model.prompt_cache_retention,
            || super::generate_prompt_cache_key(self.journal.id()),
        );
        Ok(session)
    }

    fn install_execution_model(&mut self, mut model: ExecutionModel) {
        if self.current_model.protocol == Protocol::Completion
            && model.choice.protocol == Protocol::Completion
        {
            model
                .client
                .set_completion_reasoning(self.client.completion_reasoning().clone());
        }
        self.client = model.client;
        self.current_model = model.choice;
        self.think_level = model.effort;
        self.prompt_cache_key_enabled = model.prompt_cache_key_enabled;
        self.prompt_cache_retention = model.prompt_cache_retention;
        self.role_route = model.route;
        self.model_source = self.models.source();
        self.last_request = None;
        self.last_request_raw_tokens = None;
        self.pending_instructions = None;
        // The model name is part of the composed system prompt; a replacement always refreshes it.
        self.invalidate_instruction_refresh();
    }

    /// New sources are rendered by section; old sessions keep using the indivisible base
    /// instructions.
    pub(super) fn compose_prompt(
        &self,
        instructions: &str,
        mode: &str,
        model: &str,
        tool_names: Vec<String>,
    ) -> Result<String> {
        self.compose_prompt_snapshot(instructions, mode, model, tool_names)
            .map(|(system, _, _)| system)
    }

    pub(super) fn compose_prompt_with_project(
        &self,
        instructions: &str,
        mode: &str,
        model: &str,
        tool_names: Vec<String>,
        project: &str,
    ) -> Result<(String, Vec<pp_config::skills::SkillHeader>)> {
        let skills = self
            .tools
            .skills
            .lock()
            .map_err(|_| anyhow!("skill registry unavailable"))?
            .headers();
        let summary = pp_config::skills::Skills::format_summary(&skills);
        let system = if let Some(source) = &self.prompt_source {
            let context = crate::system_prompt::RenderContext::new(
                self.tools.cwd(),
                model,
                self.tools.edit_mode(),
                mode,
                tool_names,
            )
            .with_date(self.session_date.clone())
            .with_sandbox(&self.tools.sandbox_status());
            source.compose(&context, self.tools.limits, project, &summary, instructions)
        } else {
            let mut system = project_instructions::compose(&self.base_system, project, &summary);
            if !instructions.is_empty() {
                system.push_str("\n\n");
                system.push_str(instructions);
            }
            Ok(system)
        }?;
        Ok((system, skills))
    }

    pub(super) fn compose_prompt_snapshot(
        &self,
        instructions: &str,
        mode: &str,
        model: &str,
        tool_names: Vec<String>,
    ) -> Result<(
        String,
        Vec<pp_config::skills::SkillHeader>,
        std::sync::Arc<[project_instructions::Document]>,
    )> {
        let documents = self.tools.project_documents()?;
        let project =
            self.tools.project_scope_summary() + &project_instructions::render(&documents);
        let (system, skills) =
            self.compose_prompt_with_project(instructions, mode, model, tool_names, &project)?;
        Ok((system, skills, documents))
    }

    /// Candidate sessions use the target mode's tool list; per-request refreshes use the
    /// actual list in the native request.
    pub(super) fn compose_system(&self, workflow: &WorkflowState) -> Result<String> {
        self.compose_prompt(
            &crate::subagent::catalog::workflow_instructions(workflow, self.tools.plan_dir()),
            workflow.mode_name(),
            &self.current_model.model,
            self.tools
                .all_definitions(workflow.mode)
                .into_iter()
                .map(|tool| tool.name)
                .collect(),
        )
    }
}

/// Coordination result by ID: the binding must adopt the registration, the registration must
/// be established for the first time, or the two already agree.
///
/// Coordinate plan identity by ID: the registry always wins and the bound document is synced
/// to the canonical name/location; a pure path/status change does not bump the body revision
/// but invalidates the old path token. Unregistered legacy bindings with revision>=1 are
/// registered for the first time under the migration rules: Draft/Ready legacy Plans
/// bindings keep their old name and move back to Drafts (a safe relocation), Executed stays
/// in Plans, Abandoned keeps its location read-only, and a historical Executed registration
/// in Done syncs Completed read-only without re-authorizing. Tombstones and missing
/// path/body always error out; nothing is ever restored from a historical snapshot, and a
/// historical Draft/Ready binding never pushes a promoted location back to drafts.
///
/// Identity triple of the bound document: whether registry coordination changed
/// name/location/status.
///
/// Plan mode only syncs the plan body and produces no task projection; task runtime state is
/// only established during execution.
///
/// The shared sync entry point imports the actual Markdown safely; Plan only updates the body
/// and only Execute syncs tasks.
///
/// Resume carries the snapshot newly generated by exactly one sync; when replay already
/// contains the same snapshot it is not appended again.
///
/// Startup restore and interactive resume share the same file-sync and snapshot-dedup
/// boundary.
///
/// Register on-disk plan bytes as a new revision against the bound workflow.
/// Returns `false` when the file matches the registered snapshot. Draft/Ready
/// documents become Ready only when the imported content has a genuine
/// Markdown task list; Executed/Abandoned documents remain read-only after
/// importing progress. The whole workflow is rolled back when the journal
/// rejects the write.
///
impl Agent {
    /// Reconnect enabled MCP services after subagents are finished and refresh the session
    /// tool list.
    /// Keep the blocking marker when process reclamation fails, and wait for the user to retry
    /// /plan.
    pub(super) fn ensure_plan_mcp_access(
        &mut self,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        self.stop_subagents()?;
        cancellation::check(cancellation)?;
        let result = self
            .tools
            .mcp
            .connect_enabled(cancellation, self.tools.mcp_access());
        self.session
            .set_tools(self.tools.all_definitions(self.workflow.mode));
        if let Err(error) = result {
            if error.is::<pp_core::cancellation::CleanupError>() {
                self.plan_cleanup_error = Some(format!(
                    "MCP cleanup failed for Plan mode: {error:#}; run /plan again to retry."
                ));
            }
            return Err(error);
        }
        self.plan_cleanup_error = None;
        Ok(())
    }

    /// Before leaving Plan, reconnect unconnected services under execution permissions;
    /// already connected processes are always reused, never disconnected and never reread
    /// from config. `CleanupError` keeps the fail-closed marker, which a successful retry
    /// clears.
    pub(super) fn ensure_execute_mcp_access(
        &mut self,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        cancellation::check(cancellation)?;
        let result = self.tools.mcp.connect_enabled(cancellation, Access::Full);
        if let Err(error) = result {
            if error.is::<pp_core::cancellation::CleanupError>() {
                self.plan_cleanup_error = Some(format!(
                    "MCP cleanup failed before execution: {error:#}; run /plan again to retry."
                ));
            }
            return Err(error);
        }
        self.plan_cleanup_error = None;
        Ok(())
    }

    /// Entry direction of the `/plan` toggle: switch to Plan standby (Plan+None) without
    /// binding a plan document; the workflow is persisted first, then services are reconnected
    /// and tools refreshed. When already in Plan, a failed reconnect is retried once
    /// (`/plan <prompt>` continuing the current draft also uses this entry point).
    pub fn enter_plan(&mut self, cancellation: &CancellationToken) -> Result<WorkflowState> {
        self.stop_subagents()?;
        cancellation::check(cancellation)?;
        if self.workflow.mode == WorkMode::Plan {
            self.tools.permission.enter_plan_mode();
            self.ensure_plan_mcp_access(cancellation)?;
            return Ok(self.workflow.clone());
        }
        self.journal.check()?;
        // The role config may already be saved while the worker's catalog is not refreshed yet.
        let catalog = self.models.catalog_snapshot();
        let (model, route, source) = self.resolve_plan_model(&catalog)?;
        // Old Executed/Completed bindings are released together; the file and registration stay
        // for /plan-list to manage.
        let previous = std::mem::replace(
            &mut self.workflow,
            WorkflowState {
                mode: WorkMode::Plan,
                plan: None,
                ..Default::default()
            },
        );
        self.commit_workflow(previous)?;
        self.tools.permission.enter_plan_mode();
        self.tools.sandbox().set_mode_override(None);
        self.tools.invalidate_definitions();
        self.cancel_lsp_diagnostics();
        self.ensure_plan_mcp_access(cancellation)?;
        let previous_catalog = std::mem::replace(&mut self.catalog, catalog);
        if let Err(error) = self.switch_plan_model(&model, route, source) {
            self.catalog = previous_catalog;
            return Err(error);
        }
        Ok(self.workflow.clone())
    }

    #[cfg(test)]
    pub(super) fn resumed_session(
        &self,
        checkpoint: persistence::Checkpoint,
        choice: &ModelChoice,
        effort: ThinkLevel,
        definitions: Vec<async_openai::types::chat::FunctionObject>,
    ) -> Result<(Session, WorkflowState)> {
        self.resumed_session_with_loads(
            checkpoint,
            choice,
            effort,
            definitions,
            &Default::default(),
            false,
        )
    }

    pub(super) fn resumed_session_with_loads(
        &self,
        checkpoint: persistence::Checkpoint,
        choice: &ModelChoice,
        effort: ThinkLevel,
        definitions: Vec<async_openai::types::chat::FunctionObject>,
        reported_loads: &super::turn::ReportedProjectLoads,
        preserve_system: bool,
    ) -> Result<(Session, WorkflowState)> {
        let saved_system = match &checkpoint.session {
            Session::Completion(request) => match request.messages.first() {
                Some(super::ChatCompletionRequestMessage::System(message)) => {
                    match &message.content {
                        async_openai::types::chat::ChatCompletionRequestSystemMessageContent::Text(
                            text,
                        ) if !text.trim().is_empty() => Some(text.clone()),
                        _ => None,
                    }
                }
                _ => None,
            },
            Session::Response(request) => request
                .instructions
                .as_ref()
                .filter(|text| !text.trim().is_empty())
                .cloned(),
        };
        let same_model = checkpoint.model_reference == choice.reference
            && matches!(&checkpoint.session, Session::Response(request)
                if choice.protocol == Protocol::Response
                    && request.model.as_deref() == Some(choice.model.as_str()));
        let source = if same_model
            || matches!(checkpoint.session, Session::Completion(_))
                && choice.protocol == Protocol::Completion
        {
            checkpoint.session
        } else {
            history::convert(
                &checkpoint.session,
                choice.model.clone(),
                choice.protocol,
                self.tools.edit_mode(),
            )?
        };
        let system = if preserve_system
            && checkpoint.model_reference == choice.reference
            && let Some(saved) = saved_system
        {
            saved
        } else {
            let (documents, scope_summary) = self
                .tools
                .preview_project_documents(reported_loads.keys().map(std::path::PathBuf::from))?;
            let project = scope_summary + &project_instructions::render(&documents);
            let skills = self
                .tools
                .skills
                .lock()
                .map_err(|_| anyhow!("skill registry unavailable"))?
                .headers();
            let summary = pp_config::skills::Skills::format_summary(&skills);
            let instructions = crate::subagent::catalog::workflow_instructions(
                &checkpoint.workflow,
                self.tools.plan_dir(),
            );
            if let Some(source) = &self.prompt_source {
                let context = crate::system_prompt::RenderContext::new(
                    self.tools.cwd(),
                    &choice.model,
                    self.tools.edit_mode(),
                    checkpoint.workflow.mode_name(),
                    definitions.iter().map(|tool| tool.name.clone()).collect(),
                )
                .with_sandbox(&self.tools.sandbox_status());
                source.compose(
                    &context,
                    self.tools.limits,
                    &project,
                    &summary,
                    &instructions,
                )?
            } else {
                let mut sys = project_instructions::compose(&self.base_system, &project, &summary);
                if !instructions.is_empty() {
                    sys.push_str("\n\n");
                    sys.push_str(&instructions);
                }
                sys
            }
        };
        let mut session = Session::new(
            choice.model.clone(),
            choice.protocol,
            system,
            self.tools.edit_mode(),
        );
        let cache_key = source.prompt_cache_key().map(str::to_owned);
        match (&mut session, source) {
            (Session::Completion(target), Session::Completion(source)) => {
                let skip_system = usize::from(matches!(
                    source.messages.first(),
                    Some(super::ChatCompletionRequestMessage::System(_))
                ));
                target
                    .messages
                    .extend(source.messages.into_iter().skip(skip_system));
            }
            (Session::Response(target), Session::Response(source)) => target.input = source.input,
            _ => unreachable!("history converted to the target protocol"),
        }
        session.set_tools(definitions);
        session.set_think_level(effort);
        if let Some(key) = cache_key {
            session.set_prompt_cache_key(key);
        }
        Ok((session, checkpoint.workflow))
    }

    /// Resume a saved session in the worker, connecting MCP services for the
    /// target workflow mode only; existing connections and the loaded
    /// configuration are reused (no registry rebuild, no config reload).
    pub fn resume(
        &mut self,
        id: &str,
        cancellation: &CancellationToken,
    ) -> Result<ExecutionPreparation> {
        cancellation::check(cancellation)?;
        self.stop_subagents()?;
        let persistence::RestoredSession {
            mut checkpoint,
            mut journal,
            replay,
        } = persistence::load(
            &pp_config::config::global_dir()?.join("sessions"),
            self.journal.lock_dir(),
            Some(id),
            true,
            self.journal.stats_database(),
        )?;
        let target_mode = checkpoint.workflow.mode;
        let leaving_plan = self.workflow.mode == WorkMode::Plan && target_mode == WorkMode::Execute;
        let stale_plan_route = target_mode == WorkMode::Execute
            && checkpoint
                .role_route
                .as_ref()
                .is_some_and(|route| route.role == ModelRole::Plan);
        let model = if leaving_plan || stale_plan_route {
            Some(self.default_execution_model()?)
        } else {
            None
        };
        let todo_snapshot =
            sync_restored_todos(&self.tools, &mut journal, &mut checkpoint.workflow, &replay)?;
        // Only reconnect services missing for the target mode; connected processes and loaded
        // config are reused as-is.
        if target_mode == WorkMode::Execute {
            self.ensure_execute_mcp_access(cancellation)?;
        } else {
            self.ensure_plan_mcp_access(cancellation)?;
        }
        let definitions = self.tools.all_definitions(target_mode);
        let (choice, effort) = model
            .as_ref()
            .map_or((&self.current_model, self.think_level), |model| {
                (&model.choice, model.effort)
            });
        let reported_loads = super::turn::reported_project_load(&replay);
        let (mut session, workflow) = self.resumed_session_with_loads(
            checkpoint,
            choice,
            effort,
            definitions,
            &reported_loads,
            model.is_none(),
        )?;
        let (cache_key_enabled, cache_retention) = model.as_ref().map_or(
            (self.prompt_cache_key_enabled, self.prompt_cache_retention),
            |m| (m.prompt_cache_key_enabled, m.prompt_cache_retention),
        );
        session.apply_cache_policy(cache_key_enabled, cache_retention, || {
            super::generate_prompt_cache_key(journal.id())
        });
        cancellation::check(cancellation)?;
        if let Some(model) = &model {
            let metadata =
                model.metadata(&self.tools, &self.base_system, self.prompt_source.as_ref());
            journal.commit_plan_exit(&metadata, (&session).into(), &workflow)?;
        }
        if let Some(model) = model {
            self.install_execution_model(model);
        } else {
            journal.history_replaced();
        }
        self.session = session;
        self.reset_lsp_diagnostics();
        self.workflow = workflow;
        self.tools.permission.clear_session();
        self.journal = journal;
        self.tools.artifacts = Default::default();
        if let Some(id) = self.journal.id() {
            let _ = self.tools.artifacts.bind(self.journal.directory(), id);
        }
        self.pending_project_load.clear();
        self.reported_project_load = reported_loads;
        self.static_project_prompt = None;
        self.delivered_project_docs = self
            .reported_project_load
            .iter()
            .map(|(path, content)| (std::path::PathBuf::from(path), content.clone()))
            .collect();
        self.tools.reset_project_instructions(
            self.reported_project_load
                .keys()
                .map(std::path::PathBuf::from),
        );
        self.invalidate_instruction_refresh();
        self.thinking_history = super::context_diagnosis::extract_thinking_from_replay(&replay);
        self.replay = replay;
        self.tools.clear_caches();
        if let Some(debug) = &mut self.debug {
            debug.set_prompt_recorded(true);
        }
        self.restore_session_usage();
        self.restore_session_cost();
        self.pending_instructions = None;
        Ok(ExecutionPreparation {
            workflow: self.workflow.clone(),
            session_id: self.journal.id().map(str::to_owned),
            replay: Some(std::mem::take(&mut self.replay)),
            todo_snapshot,
        })
    }
}

fn same_provider(left: &str, right: &str) -> bool {
    left.split_once('/').map(|(provider, _)| provider)
        == right.split_once('/').map(|(provider, _)| provider)
}

#[cfg(test)]
mod tests;
