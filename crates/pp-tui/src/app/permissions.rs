use crate::commands::PermissionCommand;
use crate::{
    App, KeyCode, KeyModifiers, Level, PendingKind, State, WorkerCommand, editor, permissions,
};
use crossterm::event::KeyEvent;
use pp_core::interaction::{AskArgs, AskOption, AskQuestion, AskRequest};
use pp_permission::{PermissionDecision, PermissionRequest};

const ONCE: &str = "Allow once";
const SESSION: &str = "Allow for this session";
const PERSIST: &str = "Always allow globally";

pub(super) fn is_shift_tab(key: KeyEvent) -> bool {
    (key.code == KeyCode::BackTab
        && matches!(key.modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT))
        || (key.code == KeyCode::Tab && key.modifiers == KeyModifiers::SHIFT)
}

pub(super) fn is_effort_shortcut(key: KeyEvent) -> bool {
    if key.code != KeyCode::Char('e') {
        return false;
    }
    if cfg!(target_os = "macos") {
        key.modifiers == KeyModifiers::ALT || key.modifiers == KeyModifiers::META
    } else {
        key.modifiers == KeyModifiers::CONTROL
    }
}

impl App {
    #[cfg(debug_assertions)]
    pub(super) fn open_permission_preview(&mut self) {
        if !matches!(self.state, State::Ready | State::Unavailable)
            || self.active_cancellation.is_some()
            || self.ask_panel.is_some()
            || self.has_pending()
        {
            self.notify(
                Level::Error,
                "Wait until the TUI is idle before using /test-permission.".into(),
            );
            return;
        }
        let request = permission_prompt(PermissionRequest {
            tool: "bash".into(),
            agent: None,
            reason: "Preview only. Example request for access outside the workspace sandbox.\n\
                Read outside workspace requires approval: /Users/example/.config/app/settings.toml, /etc/hosts\n\
                Command: cd ~/project && git fetch --all --prune && cargo build --release 2>&1 | tee /tmp/build.log; grep -n error /etc/hosts"
                .into(),
            session_grant: true,
            persistent_grant: true,
        });
        self.remember_input();
        self.clear_input();
        self.ask_panel = Some(crate::dialog::Panel::new(request));
    }

    pub(crate) fn bind_bootstrap_permissions(&mut self) {
        if self.permission_mode.is_none()
            && let Some(bootstrap) = &self.bootstrap
        {
            if bootstrap.sandbox.get().is_none()
                && let Ok(settings) =
                    pp_config::config::read_settings(&bootstrap.dir.join("settings.yml"))
            {
                bootstrap.apply_tools_settings(&settings.tools);
            }
            self.permission = bootstrap.permission.as_ref().clone();
            self.sandbox = bootstrap
                .sandbox
                .get()
                .unwrap_or_else(|| std::sync::Arc::new(pp_sandbox::Sandbox::disabled()));
            self.permission_mode = Some(self.permission.snapshot());
        }
    }

    /// Permission commands run before the panel/resource loading guards; commands other than
    /// `/permissions` return `false`.
    pub(super) fn try_submit_permission_command(&mut self) -> bool {
        if self.shell_mode {
            return false;
        }
        let prompt = self.input.lines().join("\n");
        let trimmed = prompt.trim_start();
        let is_permissions = trimmed == "/permissions"
            || trimmed
                .strip_prefix("/permissions")
                .is_some_and(|rest| rest.starts_with(char::is_whitespace));
        if !is_permissions {
            return false;
        }
        match crate::commands::parse_with_skills(
            &prompt,
            &self.file_commands,
            &self.invocable_skills,
        ) {
            Ok(Some(crate::commands::Command::Permissions(command))) => {
                self.mcp_panel = None;
                self.btw_panel = None;
                self.plugin_panel = None;
                self.help_panel = None;
                self.apply_permission_command(command);
                self.remember_input();
                self.clear_input();
                true
            }
            Err(error) => {
                self.notify(Level::Error, format!("{error:#}"));
                true
            }
            _ => false,
        }
    }

    pub(super) fn complete_permission_mode(
        &mut self,
        mode: pp_config::config::PermissionMode,
        confirm: bool,
    ) -> bool {
        self.input = editor();
        self.input
            .insert_str(format!("/permissions {}", mode.as_str()));
        self.refresh_candidates(true);
        confirm && self.submit(PendingKind::Steering)
    }

    fn dispatch_permission_rule_op(&mut self, request: permissions::RuleRequest) {
        let worker = match self.permission_worker.as_ref() {
            Some(worker) => worker,
            None => match permissions::Worker::new() {
                Ok(worker) => self.permission_worker.insert(worker),
                Err(error) => {
                    let message = pp_core::logging::diagnostic_text(&format!("{error:#}"));
                    self.notify(Level::Error, message);
                    return;
                }
            },
        };
        if let Err(error) = worker.send(request) {
            self.permission_worker = None;
            let message = pp_core::logging::diagnostic_text(&format!("{error:#}"));
            self.notify(Level::Error, message);
        }
    }

    pub(crate) fn receive_permissions(&mut self) -> bool {
        let mut changed = false;
        while let Some(reply) = self
            .permission_worker
            .as_ref()
            .and_then(|worker| worker.replies.try_recv().ok())
        {
            match reply {
                Ok(message) => {
                    self.append("Permissions", &message);
                }
                Err(error) => {
                    let message = pp_core::logging::diagnostic_text(&format!("{error:#}"));
                    self.notify(Level::Error, message);
                }
            }
            changed = true;
        }
        changed
    }

    pub(super) fn cycle_permission_mode(&mut self) {
        use pp_config::config::PermissionMode;
        use pp_core::plan::WorkMode;

        if matches!(self.state, State::ChangingPlan | State::PreparingExecution) {
            return;
        }
        let can_switch_plan = matches!(self.state, State::Ready)
            && !self.has_pending()
            && !self.has_blocking_plan_panel()
            && self.commands.is_some();
        if self.workflow.mode == WorkMode::Plan
            || self.permission.snapshot() == PermissionMode::Plan
        {
            if can_switch_plan {
                self.pending_permission_after_plan_leave = Some(PermissionMode::Manual);
                self.request_plan_leave(false);
            }
            return;
        }
        let target = self.permission.next_mode(can_switch_plan);
        if target == PermissionMode::Plan {
            self.apply_plan_command(crate::commands::PlanCommand::Toggle);
        } else {
            self.apply_permission_command(PermissionCommand::Select(target));
        }
    }

    fn apply_permission_command(&mut self, command: PermissionCommand) {
        use pp_config::config::PermissionMode;
        use pp_core::plan::WorkMode;

        // Rule queries and revocations touch the `permission.toml` / `permission.lock` disk
        // locks, so they are handed to the dedicated worker, while in-memory mode switching and
        // status queries stay immediate.
        match command {
            PermissionCommand::Status => {
                self.permission_mode = Some(self.permission.snapshot());
                let status = PermissionCommand::status_with(&self.permission, &self.sandbox);
                self.append("Permissions", &status);
            }
            PermissionCommand::Rules => {
                self.dispatch_permission_rule_op(permissions::RuleRequest::List(
                    self.permission.clone(),
                ));
            }
            PermissionCommand::AddBashRule(rule) => {
                self.dispatch_permission_rule_op(permissions::RuleRequest::SaveBash {
                    gate: self.permission.clone(),
                    rule,
                });
            }
            PermissionCommand::Revoke(target) => {
                self.dispatch_permission_rule_op(permissions::RuleRequest::Revoke {
                    gate: self.permission.clone(),
                    target,
                });
            }
            PermissionCommand::Select(PermissionMode::Plan) => {
                if self.workflow.mode == WorkMode::Plan {
                    self.permission.enter_plan_mode();
                    self.permission_mode = Some(self.permission.snapshot());
                } else {
                    self.apply_plan_command(crate::commands::PlanCommand::Toggle);
                }
            }
            PermissionCommand::Select(mode) if self.workflow.mode == WorkMode::Plan => {
                if mode == PermissionMode::FullAccess && !self.permission.full_access_unlocked() {
                    self.notify(
                        Level::Error,
                        "fullAccess requires starting pp with --yolo or --permission-mode fullAccess."
                            .into(),
                    );
                    return;
                }
                if !self.plan_transition_ready("Apply pending input before leaving Plan mode.") {
                    return;
                }
                self.pending_permission_after_plan_leave = Some(mode);
                self.request_plan_leave(false);
            }
            PermissionCommand::Select(mode) => {
                if let Err(error) =
                    PermissionCommand::select_mode(mode, &self.permission, &self.sandbox)
                {
                    let message = pp_core::logging::diagnostic_text(&format!("{error:#}"));
                    self.notify(Level::Error, message);
                    return;
                }
                self.permission_mode = Some(self.permission.snapshot());
                if self.menu.is_some() {
                    self.refresh_candidates(false);
                }
                if let Some(commands) = &self.commands
                    && commands.send(WorkerCommand::SyncPermissions).is_err()
                {
                    self.fail_worker();
                }
            }
        }
    }

    pub(super) fn submit_sandbox_command(
        &mut self,
        command: WorkerCommand,
        report_busy: bool,
    ) -> bool {
        if !matches!(self.state, State::Ready) || self.has_pending() {
            if report_busy {
                let message = if matches!(self.state, State::Unavailable) {
                    self.unavailable
                        .clone()
                        .unwrap_or_else(|| "Sandbox unavailable.".into())
                } else {
                    "Finish or cancel the current task before changing sandbox mode.".into()
                };
                self.notify(Level::Error, message);
            }
            return false;
        }
        let Some(commands) = &self.commands else {
            return false;
        };
        if commands.send(command).is_err() {
            self.fail_worker();
            return false;
        }
        true
    }
}

fn permission_prompt(request: PermissionRequest) -> AskRequest {
    // Descriptions are only shown on the approval card; replies still match labels alone.
    let option = |label: &str, description: &str| AskOption {
        label: label.into(),
        description: Some(description.into()),
        preview: None,
    };
    let mut options = vec![option(ONCE, "this request only")];
    if request.session_grant {
        options.push(option(SESSION, "until this session ends"));
    }
    if request.persistent_grant {
        options.push(option(PERSIST, "saved to permission.toml"));
    }
    options.push(option("Deny", "reject this request"));
    let args = AskArgs {
        questions: vec![AskQuestion {
            id: "permission".into(),
            question: request.reason,
            options,
            header: Some(request.tool),
            multi: false,
            recommended: None,
        }],
    };
    let call_id = request.agent.as_ref().map_or_else(
        || "permission-dialog".into(),
        |id| format!("subagent-{id}-permission"),
    );
    AskRequest {
        call_id,
        args: std::sync::Arc::new(args),
    }
}

pub(crate) fn request_permission(
    events: &std::sync::mpsc::SyncSender<crate::WorkerEvent>,
    request: PermissionRequest,
    token: &pp_core::cancellation::CancellationToken,
) -> anyhow::Result<PermissionDecision> {
    let PermissionRequest {
        session_grant,
        persistent_grant,
        ..
    } = request;
    let answers = crate::request_ask(
        events,
        crate::worker_bridge::DialogOrigin::Permission,
        permission_prompt(request),
        token,
    )?;
    let selected = answers
        .first()
        .and_then(|answer| answer.selected_options.first());
    Ok(match selected.map(String::as_str) {
        Some(ONCE) => PermissionDecision::Approve,
        Some(SESSION) if session_grant => PermissionDecision::ApproveSession,
        Some(PERSIST) if persistent_grant => PermissionDecision::ApprovePersistently,
        _ => PermissionDecision::Deny,
    })
}
