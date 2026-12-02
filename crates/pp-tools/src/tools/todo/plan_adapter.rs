use super::*;
use crate::tools::plan;
use pp_core::plan::PlanDocument;
use pp_core::plan::patch_task_checks;
use pp_core::plan::plan_tasks;
use pp_core::todo::TodoStatus;
use pp_workspace::save;

// =============================================================================
// Plan adapter
// =============================================================================

/// Approved plan tasks are immutable; adding, removing, replacing or dropping
/// them requires a re-plan.
const PLAN_STRUCTURE_LOCKED: &str =
    "Approved plan tasks cannot be added, removed, replaced, or dropped; re-plan first.";
/// The approved ordered checklist drifted from the executed document.
const TASKS_CHANGED: &str = "Plan tasks changed; re-plan before completing.";
/// Task adapter for plan execution: `current` matches the approved body's task count and order,
/// positioned by document ordinal and written back to checkboxes through a conditional save. An ordinary operation
/// failure carries a trustworthy pre-call projection; `Err` carries no todo change.
pub(in crate::tools) fn run_plan(
    plan_store: &save::PlanStore,
    document: &PlanDocument,
    current: &[TodoPhase],
    arguments: &str,
) -> anyhow::Result<(Value, Option<TodoChange>)> {
    let plan_root = plan_store.path();
    let op = identifiable_op(arguments);
    // The approved ordered baseline is authoritative for every editable call,
    // including view: a drifted checklist must not be operated on, and the
    // projection must still map one-to-one onto the document tasks.
    let tasks = plan_tasks(&document.content);
    let baseline_ok = document.approved_tasks.as_deref().is_some_and(|approved| {
        approved.len() == tasks.len()
            && approved
                .iter()
                .zip(&tasks)
                .all(|(text, task)| text == &task.text)
    });
    let synced = current
        .iter()
        .flat_map(|phase| &phase.tasks)
        .map(|task| &task.content)
        .eq(tasks.iter().map(|task| &task.text));
    if !baseline_ok || !synced {
        let content = format_summary(current, &[TASKS_CHANGED.to_owned()], true);
        return Ok((
            plan_failure(
                document,
                plan_root,
                document.revision,
                op,
                TASKS_CHANGED.to_owned(),
                content,
                current,
                false,
            ),
            None,
        ));
    }

    let params = match resolve_params(arguments, !current.is_empty()) {
        Ok(params) => params,
        Err(message) => {
            return Ok((
                plan_failure(
                    document,
                    plan_root,
                    document.revision,
                    op,
                    message.clone(),
                    message,
                    current,
                    false,
                ),
                None,
            ));
        }
    };
    if params.occurrence.is_some() && params.task.is_none() {
        let error = "occurrence requires a task target.".to_owned();
        let content = format_summary(current, std::slice::from_ref(&error), true);
        return Ok((
            plan_failure(
                document,
                plan_root,
                document.revision,
                Some(params.op.as_str()),
                error,
                content,
                current,
                false,
            ),
            None,
        ));
    }

    if matches!(
        params.op,
        TodoOperation::Init | TodoOperation::Append | TodoOperation::Rm | TodoOperation::Drop
    ) {
        let content = format_summary(current, &[PLAN_STRUCTURE_LOCKED.to_owned()], true);
        return Ok((
            plan_failure(
                document,
                plan_root,
                document.revision,
                Some(params.op.as_str()),
                PLAN_STRUCTURE_LOCKED.to_owned(),
                content,
                current,
                false,
            ),
            None,
        ));
    }

    let mut errors = Vec::new();
    let operation = match params.op {
        TodoOperation::View => Some(Operation::View),
        TodoOperation::Start => {
            plan_start_target(current, &params, &mut errors).map(Operation::Start)
        }
        TodoOperation::Done => Some(Operation::Complete(plan_task_targets(
            current,
            &params,
            &mut errors,
        ))),
        TodoOperation::Block => {
            if !has_target(&params) {
                errors.push("block requires a task or phase target".to_owned());
                None
            } else {
                Some(Operation::Block {
                    targets: plan_task_targets(current, &params, &mut errors),
                    reason: normalize_reason(params.reason.as_deref()),
                })
            }
        }
        TodoOperation::Unblock => {
            if !has_target(&params) {
                errors.push("unblock requires a task or phase target".to_owned());
                None
            } else {
                Some(Operation::Unblock(plan_task_targets(
                    current,
                    &params,
                    &mut errors,
                )))
            }
        }
        TodoOperation::Init | TodoOperation::Append | TodoOperation::Rm | TodoOperation::Drop => {
            unreachable!("structure-locked operations returned above")
        }
    };
    if !errors.is_empty() {
        let error = errors.join("; ");
        let content = format_summary(current, &errors, false);
        return Ok((
            plan_failure(
                document,
                plan_root,
                document.revision,
                Some(params.op.as_str()),
                error,
                content,
                current,
                false,
            ),
            None,
        ));
    }
    let operation = operation.expect("operation exists when no errors remain");

    if params.op == TodoOperation::View {
        // Pure read of the synced projection: no activation, no write-back.
        let content = format_summary(current, &[], true);
        return Ok((
            plan_success(
                document,
                plan_root,
                document.revision,
                "view",
                content,
                current,
                false,
                None,
            ),
            None,
        ));
    }

    let mut next = apply_operation(current, &operation);
    normalize_in_progress(&mut next);
    // Document-order checkbox vector derived from the new statuses; runtime
    // state (active/blocker) never changes checkboxes.
    let checked: Vec<bool> = next
        .iter()
        .flat_map(|phase| phase.tasks.iter())
        .map(|task| task.status == TodoStatus::Completed)
        .collect();
    let checkbox_changed = tasks
        .iter()
        .zip(&checked)
        .any(|(task, &state)| task.completed != state);
    let (revision, content, warning) = if checkbox_changed {
        match write_plan_progress(plan_store, document, &tasks, &checked) {
            Ok(committed) => committed,
            Err(error) => {
                // The plan file is untouched; report the failure with the
                // pre-call projection instead of a generic error-only shape.
                let message = format!("{error:#}");
                let failure = plan_failure(
                    document,
                    plan_root,
                    document.revision,
                    Some(params.op.as_str()),
                    message.clone(),
                    message,
                    current,
                    false,
                );
                return Ok((failure, None));
            }
        }
    } else {
        // Runtime-only transition: current revision, no file copy, no save.
        (document.revision, None, None)
    };

    let change = TodoChange {
        phases: next.clone(),
        plan: Some(PlanTodoChange {
            plan_id: document.id.clone(),
            revision,
            content,
        }),
    };
    let summary = format_summary(&next, &[], false);
    let value = plan_success(
        document,
        plan_root,
        revision,
        params.op.as_str(),
        summary,
        &next,
        false,
        warning,
    );
    Ok((value, Some(change)))
}

/// One conditional plan-file commit: patch exactly the changed status bytes,
/// check the next revision before saving, and write through the shared plan
/// save boundary. The caller (the agent's Execute+Executed loop) holds the
/// task's PlanLease; no lease is reacquired here.
fn write_plan_progress(
    plan_store: &save::PlanStore,
    document: &PlanDocument,
    tasks: &[pp_core::plan::PlanTask],
    checked: &[bool],
) -> anyhow::Result<(u64, Option<String>, Option<String>)> {
    let content = patch_task_checks(&document.content, tasks, checked)?
        .ok_or_else(|| anyhow::anyhow!("No checkbox changed; plan progress was not saved."))?;
    let revision = document.next_revision()?;
    let warning = plan::save_progress(plan_store, document, &content)?;
    Ok((revision, Some(content), warning))
}

/// Read-only projection still bound to the plan in execute mode; only `view` is allowed, with no file or runtime state change.
pub(in crate::tools) fn run_readonly(
    plan_store: &save::PlanStore,
    document: &PlanDocument,
    arguments: &str,
    mutation_error: &'static str,
) -> anyhow::Result<(Value, Option<TodoChange>)> {
    let plan_root = plan_store.path();
    let phases = readonly_projection(document)?;
    let params = match resolve_params(arguments, !phases.is_empty()) {
        Ok(params) => params,
        Err(message) => {
            let op = identifiable_op(arguments);
            let content = format_summary(&phases, std::slice::from_ref(&message), true);
            return Ok((
                plan_failure(
                    document,
                    plan_root,
                    document.revision,
                    op,
                    message,
                    content,
                    &phases,
                    true,
                ),
                None,
            ));
        }
    };
    if params.op != TodoOperation::View {
        let content = format_summary(&phases, &[mutation_error.to_owned()], true);
        return Ok((
            plan_failure(
                document,
                plan_root,
                document.revision,
                Some(params.op.as_str()),
                mutation_error.to_owned(),
                content,
                &phases,
                true,
            ),
            None,
        ));
    }
    if params.occurrence.is_some() && params.task.is_none() {
        let error = "occurrence requires a task target.".to_owned();
        let content = format_summary(&phases, std::slice::from_ref(&error), true);
        return Ok((
            plan_failure(
                document,
                plan_root,
                document.revision,
                Some(params.op.as_str()),
                error,
                content,
                &phases,
                true,
            ),
            None,
        ));
    }
    let content = format_summary(&phases, &[], true);
    Ok((
        plan_success(
            document,
            plan_root,
            document.revision,
            "view",
            content,
            &phases,
            true,
            None,
        ),
        None,
    ))
}

/// File-authoritative read-only projection: unchecked → pending, checked →
/// completed, no active/blocker. A revision-0 document has no saved bytes, so
/// its preview is empty rather than a projection of unsaved draft content.
fn readonly_projection(document: &PlanDocument) -> anyhow::Result<Vec<TodoPhase>> {
    if document.revision == 0 {
        return Ok(Vec::new());
    }
    project_plan_todos(document, &[], false)
}

/// A plan task is located by the complete task text, the complete phase name and a filtered one-based occurrence.
/// Regions of same-named phases all take part in filtering; an explicitly empty target only matches exactly and is never widened to all tasks.
pub(super) fn plan_task_targets(
    current: &[TodoPhase],
    params: &TodoParams,
    errors: &mut Vec<String>,
) -> Vec<TaskOrdinal> {
    if let Some(task) = params.task.as_deref() {
        let mut candidates = locate_task_matches(current, task);
        if let Some(phase) = params.phase.as_deref() {
            candidates.retain(|target| current[target.phase].name == phase);
        }
        if let Some(occurrence) = params.occurrence {
            let index = occurrence as usize - 1;
            if let Some(target) = candidates.get(index) {
                return vec![*target];
            }
            errors.push(format!(
                "Task \"{task}\" not found: occurrence {occurrence} exceeds {} match(es).",
                candidates.len()
            ));
            return Vec::new();
        }
        return match candidates.len() {
            0 => {
                errors.push(format!("Task \"{task}\" not found"));
                Vec::new()
            }
            1 => candidates,
            _ => {
                errors.push("Ambiguous plan task; specify phase or occurrence.".to_owned());
                Vec::new()
            }
        };
    }
    if params.occurrence.is_some() {
        errors.push("occurrence requires a task target.".to_owned());
        return Vec::new();
    }
    if let Some(name) = params.phase.as_deref() {
        let matches: Vec<TaskOrdinal> = current
            .iter()
            .enumerate()
            .flat_map(|(phase, p)| (0..p.tasks.len()).map(move |task| TaskOrdinal { phase, task }))
            .filter(|target| current[target.phase].name == name)
            .collect();
        if matches.is_empty() {
            errors.push(format!("Phase \"{name}\" not found"));
        }
        return matches;
    }
    current
        .iter()
        .enumerate()
        .flat_map(|(phase, p)| (0..p.tasks.len()).map(move |task| TaskOrdinal { phase, task }))
        .collect()
}

/// `start` still addresses exactly one task; missing text, ambiguity and
/// out-of-range occurrences fail the call.
fn plan_start_target(
    current: &[TodoPhase],
    params: &TodoParams,
    errors: &mut Vec<String>,
) -> Option<TaskOrdinal> {
    if params.task.is_none() {
        errors.push("Missing task content".to_owned());
        return None;
    }
    plan_task_targets(current, params, errors).first().copied()
}

fn has_target(params: &TodoParams) -> bool {
    params.task.is_some() || params.phase.is_some()
}

fn append_plan_target_hints(mut content: String, phases: &[TodoPhase]) -> String {
    use std::{collections::HashMap, fmt::Write};
    let mut counts = HashMap::new();
    for task in phases.iter().flat_map(|phase| &phase.tasks) {
        *counts.entry(task.content.as_str()).or_insert(0usize) += 1;
    }
    let mut occurrences = HashMap::new();
    let mut first = true;
    for phase in phases {
        for task in &phase.tasks {
            if counts.get(task.content.as_str()).copied().unwrap_or(0) < 2 {
                continue;
            }
            let occurrence = occurrences
                .entry((phase.name.as_str(), task.content.as_str()))
                .or_insert(0usize);
            *occurrence += 1;
            if first {
                content.push_str("\nDuplicate task targets:");
                first = false;
            }
            write!(
                content,
                "\n  task={}, phase={}, occurrence={occurrence}",
                json!(task.content),
                json!(phase.name)
            )
            .expect("writing to String");
        }
    }
    content
}

/// `plan` metadata attached to plan adapter results; `path` is `null` while
/// the document has no saved lifecycle path (revision 0).
fn plan_object(
    document: &PlanDocument,
    plan_root: &std::path::Path,
    revision: u64,
    readonly: bool,
) -> Value {
    json!({
        "id": document.id,
        "path": document.path_in(plan_root).map(|path| path.display().to_string()),
        "revision": revision,
        "status": serde_json::to_value(document.status).unwrap_or_default(),
        "readonly": readonly,
    })
}

#[allow(clippy::too_many_arguments)]
fn plan_success(
    document: &PlanDocument,
    plan_root: &std::path::Path,
    revision: u64,
    op: &str,
    content: String,
    phases: &[TodoPhase],
    readonly: bool,
    warning: Option<String>,
) -> Value {
    let mut value = success_value(op, append_plan_target_hints(content, phases), phases);
    value["plan"] = plan_object(document, plan_root, revision, readonly);
    if let Some(warning) = warning {
        value["warning"] = json!(warning);
    }
    value
}

#[allow(clippy::too_many_arguments)]
fn plan_failure(
    document: &PlanDocument,
    plan_root: &std::path::Path,
    revision: u64,
    op: Option<&'static str>,
    error: String,
    content: String,
    phases: &[TodoPhase],
    readonly: bool,
) -> Value {
    let mut value = failure_value(phases, op, error, append_plan_target_hints(content, phases));
    value["plan"] = plan_object(document, plan_root, revision, readonly);
    value
}
