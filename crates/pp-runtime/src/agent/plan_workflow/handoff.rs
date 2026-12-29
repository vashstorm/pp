use super::super::Agent;
use super::super::ExecutionPreparation;
use super::super::{context, turn};
use super::{NO_TASKS, NOT_CURRENT, NOT_PLAN};
use crate::agent::input::InputQueue;
use anyhow::{Result, anyhow, ensure};
use pp_core::cancellation;
use pp_core::cancellation::CancellationToken;
use pp_core::plan;
use pp_core::plan::ExecutionContext;
use pp_core::plan::PlanLocation;
use pp_core::plan::PlanStatus;
use pp_core::plan::ReviewToken;
use pp_core::plan::WorkMode;
use pp_core::plan::WorkflowState;

impl Agent {
    /// Exit direction of the `/plan` toggle: return to Execute and release the current
    /// plan/review binding.
    /// The saved draft file and registration are kept as-is (no longer marked Abandoned) and
    /// the old draft continues through /plan-list. An unsaved draft may only be left after the
    /// user confirms abandoning that same binding.
    pub fn leave_plan(
        &mut self,
        cancellation: &CancellationToken,
        discard_plan_id: Option<&str>,
    ) -> Result<ExecutionPreparation> {
        self.leave_plan_to_permission(cancellation, discard_plan_id, None)
    }

    pub fn leave_plan_to_permission(
        &mut self,
        cancellation: &CancellationToken,
        discard_plan_id: Option<&str>,
        target_permission: Option<pp_config::config::PermissionMode>,
    ) -> Result<ExecutionPreparation> {
        cancellation::check(cancellation)?;
        ensure!(self.workflow.mode == WorkMode::Plan, "{NOT_PLAN}");
        if let Some(target) = target_permission {
            ensure!(
                target != pp_config::config::PermissionMode::Plan,
                "cannot leave Plan mode into plan permission."
            );
            ensure!(
                target != pp_config::config::PermissionMode::FullAccess
                    || self.tools.permission.full_access_unlocked(),
                "fullAccess requires starting pp with --yolo or --permission-mode fullAccess."
            );
        }
        if let Some(id) = discard_plan_id {
            ensure!(
                self.workflow
                    .plan
                    .as_ref()
                    .is_some_and(|plan| plan.id == id && !plan.is_saved()),
                "Plan changed; confirm leaving again."
            );
        }
        if let Some(plan) = &self.workflow.plan
            && !plan.is_saved()
            && !plan.origin_prompt.trim().is_empty()
        {
            ensure!(
                discard_plan_id == Some(plan.id.as_str()),
                "Confirm discarding the unsaved draft before leaving Plan mode."
            );
        }
        self.journal.check()?;
        let model = self.default_execution_model()?;
        self.ensure_plan_mcp_access(cancellation)?;
        self.ensure_execute_mcp_access(cancellation)?;
        // Release the binding and keep the plan and registration on disk.
        let workflow = WorkflowState::default();
        let session = self.execution_session(&model, &workflow, true)?;
        let metadata = model.metadata(&self.tools, &self.base_system, self.prompt_source.as_ref());
        cancellation::check(cancellation)?;
        self.journal
            .commit_plan_exit(&metadata, (&session).into(), &workflow)?;
        self.session = session;
        self.workflow = workflow;
        self.tools.permission.leave_plan_mode(target_permission)?;
        self.tools.sandbox().set_mode_override(None);
        self.tools.invalidate_definitions();
        self.install_execution_model(model);
        let _ = self.refresh_instructions_changed();
        Ok(ExecutionPreparation {
            workflow: self.workflow.clone(),
            session_id: self.journal.id().map(str::to_owned),
            replay: None,
            todo_snapshot: None,
        })
    }

    /// Approve the reviewed plan and prepare the execution handoff; the context may be
    /// compacted first under Plan permissions.
    /// Before committing, MCP services may be reconnected under execution permissions
    /// cancellably, then the token is verified; on failure Plan/Ready is kept and an
    /// implementation request must never be issued from an unfinished handoff.
    pub fn approve_plan(
        &mut self,
        token: ReviewToken,
        context: ExecutionContext,
        input: &InputQueue,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(pp_core::events::AgentEvent),
    ) -> Result<ExecutionPreparation> {
        cancellation::check(cancellation)?;
        ensure!(self.workflow.mode == WorkMode::Plan, "{NOT_CURRENT}");
        // Reconcile the actual path by ID before approval access; tombstones, moves and first
        // registrations surface here.
        self.reconcile_plan_location()?;
        // Reconnect missing services under Plan permissions before approval, then touch the
        // approval state.
        self.ensure_plan_mcp_access(cancellation)?;
        {
            let document = self
                .workflow
                .plan
                .as_ref()
                .ok_or_else(|| anyhow!("{NOT_CURRENT}"))?;
            ensure!(token.content == document.content, "{NOT_CURRENT}");
            let (_, total) = plan::task_progress(&token.content);
            ensure!(total > 0, "{NO_TASKS}");
        }
        self.check_plan_token_for_approval(&token, input)?;
        if context == ExecutionContext::Compact {
            // Compaction keeps Plan permissions; on failure or cancellation there is no
            // execution handoff. Recheck the token and queue afterwards to reject external
            // changes and supplemental input that arrived during compaction.
            let mut attempted = false;
            let outcome = self.compact(None, cancellation, &mut |event| {
                attempted |= matches!(
                    &event,
                    pp_core::events::AgentEvent::CompactionStarted { .. }
                );
                emit(event);
            })?;
            ensure!(
                !matches!(outcome, context::CompactionOutcome::Cancelled),
                "Plan execution cancelled during context compaction."
            );
            ensure!(
                !attempted || !matches!(outcome, context::CompactionOutcome::Unchanged),
                "Context compaction did not reduce history; review the plan before executing."
            );
            cancellation::check(cancellation)?;
            self.check_plan_token_for_approval(&token, input)?;
        }
        let model = self.default_execution_model()?;
        self.ensure_execute_mcp_access(cancellation)?;
        let fresh = context == ExecutionContext::Fresh;
        let candidate = (|| -> Result<_> {
            let mut workflow = self.workflow.clone();
            workflow.mode = WorkMode::Execute;
            if fresh {
                workflow.review = None;
            }
            let document = workflow.plan.as_mut().expect("ready plan bound");
            document.status = PlanStatus::Executed;
            document.location = PlanLocation::Drafts;
            // Freeze the task text and order from the reviewed body; later progress imports keep
            // that baseline.
            document.approved_tasks = Some(
                plan::plan_tasks(&token.content)
                    .into_iter()
                    .map(|task| task.text)
                    .collect(),
            );
            let prompt_context = if fresh {
                ExecutionContext::Fresh
            } else {
                ExecutionContext::Keep
            };
            let prompt = plan::execution_prompt(document, prompt_context, self.tools.plan_dir());
            let mut todos = pp_tools::todo::project_plan_todos(document, &[], false)?;
            pp_tools::todo::normalize_in_progress(&mut todos);
            workflow.todos = todos;
            workflow.todo_plan_id = Some(document.id.clone());
            let mut session = self.execution_session(&model, &workflow, !fresh)?;
            turn::append_user_to(&mut session, &prompt);
            // Verify the input queue and plan body after preparing the native request, and only
            // then commit the execution handoff.
            cancellation::check(cancellation)?;
            self.check_plan_token_for_approval(&token, input)?;
            Ok((workflow, session, prompt))
        })();
        let (workflow, session, prompt) = candidate?;
        let had_active_journal = self.journal.id().is_some();
        let plan_title = (fresh || !had_active_journal)
            .then(|| {
                super::super::persistence::compact_summary(
                    &workflow.plan.as_ref().expect("ready plan bound").title,
                    80,
                )
            })
            .filter(|title| !title.is_empty());
        let committed = (|| -> Result<_> {
            // Held in PlanLease → registry lock order until the execution task finishes.
            self.ensure_task_plan_lease()?;
            let metadata =
                model.metadata(&self.tools, &self.base_system, self.prompt_source.as_ref());
            let mut fork = fresh.then(|| self.journal.fork_empty());
            let target = fork.as_mut().unwrap_or(&mut self.journal);
            target.commit_plan_handoff(
                &metadata,
                (&session).into(),
                &workflow,
                &prompt,
                plan_title.as_deref(),
            )?;
            if fresh {
                // The source planning session stays in Plan; the approved plan is read-only in
                // the source session.
                let mut source = self.workflow.clone();
                source.plan.clone_from(&workflow.plan);
                if let Err(error) = self.journal.write_workflow(&source) {
                    let created_id = fork.as_ref().and_then(|j| j.id()).unwrap_or("unknown");
                    return Err(error.context(format!(
                        "updating source planning session after creating fresh execution session `{created_id}`"
                    )));
                }
            }
            Ok(fork)
        })();
        let fork = match committed {
            Ok(fork) => fork,
            Err(error) => {
                self.plan_lease = None;
                return Err(error);
            }
        };
        self.session = session;
        self.workflow = workflow;
        let _ = self.tools.permission.leave_plan_mode(None);
        self.tools.sandbox().set_mode_override(None);
        self.tools.invalidate_definitions();
        self.install_execution_model(model);
        let _ = self.refresh_instructions_changed();
        if let Some(journal) = fork {
            self.journal = journal;
            self.apply_session_transition(
                super::super::session_lifecycle::SessionTransition::Fresh {
                    bind_artifacts: true,
                    reset_session_start: false,
                },
            );
            self.custom_title = plan_title;
        } else if !had_active_journal {
            self.pending_plan_session_id = None;
            if let Some(id) = self.journal.id() {
                let _ = self.tools.artifacts.bind(self.journal.directory(), id);
            }
            if let Some(title) = plan_title {
                self.custom_title = Some(title);
            }
        }
        Ok(ExecutionPreparation {
            workflow: self.workflow.clone(),
            session_id: self.journal.id().map(str::to_owned),
            replay: fresh.then(Vec::new),
            todo_snapshot: turn::todo_snapshot(&self.workflow),
        })
    }
}
