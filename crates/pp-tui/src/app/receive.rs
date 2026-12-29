mod ask;
mod model;
mod panels;
mod plan;
mod progress;
mod run;

use crate::{
    AgentEvent, App, Instant, Level, Receiver, State, TryRecvError, WorkerEvent,
    frame_clock::FrameClock, skills, stream_buffer::StreamBuffer,
};

impl App {
    pub(crate) fn has_pending_stream(&self) -> bool {
        !self.stream.is_empty() || !self.review_stream.is_empty()
    }

    pub(crate) fn flush_stream(&mut self) {
        self.drain_streams(StreamBuffer::take);
    }

    pub(crate) fn advance_stream(&mut self, now: Instant, clock: &FrameClock) {
        if self
            .active_cancellation
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
        {
            self.flush_stream();
            return;
        }
        self.drain_streams(|stream| stream.take_frame(now, clock));
    }

    fn drain_streams(&mut self, take: impl Fn(&mut StreamBuffer) -> Option<AgentEvent>) {
        if let Some(event) = take(&mut self.review_stream)
            && let Some(review) = &mut self.review_transcript
        {
            review.progress(event);
        }
        if let Some(event) = take(&mut self.stream) {
            self.conversation.progress(event);
        }
    }

    /// The normal worker takes priority; the mock channel exists separately and progress
    /// continues even when the normal channel is absent.
    fn next_worker_event(&mut self) -> Option<std::result::Result<WorkerEvent, TryRecvError>> {
        match self.events.as_ref().map(Receiver::try_recv) {
            Some(Ok(event)) => return Some(Ok(event)),
            Some(Err(TryRecvError::Disconnected)) => {
                return Some(Err(TryRecvError::Disconnected));
            }
            Some(Err(TryRecvError::Empty)) | None => {}
        }
        #[cfg(debug_assertions)]
        if let Some(worker) = &self.mock_worker {
            let elapsed = worker.elapsed();
            return match worker.try_recv() {
                Ok(event) => Some(Ok(event)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Ok(WorkerEvent::MockCompleted {
                    result: Err(anyhow::anyhow!(
                        "mock test worker exited without a completion result"
                    )),
                    elapsed,
                    finished_at: chrono::Local::now(),
                })),
            };
        }
        #[cfg(debug_assertions)]
        if let Some(worker) = &self.web_search_worker {
            return match worker.try_recv() {
                Ok(event) => Some(Ok(event)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Ok(WorkerEvent::WebSearchCompleted(Err(
                    anyhow::anyhow!("web search diagnostic worker exited without a result"),
                )))),
            };
        }
        None
    }

    pub(crate) fn receive(&mut self) -> bool {
        let mut changed = self.receive_resources();
        let available = self.resource_input_available() && self.menu.is_none();
        changed |= self.image_view.poll(Instant::now(), available);
        let task_status = self.task_status_view.snapshot();
        if self.task_status != task_status {
            self.task_status = task_status;
            changed = true;
        }
        changed |= self.poll_history();
        changed |= self.poll_model_control();
        changed |= self.receive_auth();
        changed |= self.receive_settings();
        changed |= self.receive_themes();
        changed |= self.receive_permissions();
        changed |= self.receive_doctor();
        if let Some(reply) = &self.clipboard_copy_reply {
            match reply.try_recv() {
                Ok(Ok(message)) => {
                    self.clipboard_copy_reply = None;
                    self.append("Copy", &message);
                    changed = true;
                }
                Ok(Err(error)) => {
                    self.clipboard_copy_reply = None;
                    self.notify(Level::Error, format!("{error:#}"));
                    changed = true;
                }
                Err(TryRecvError::Disconnected) => {
                    self.clipboard_copy_reply = None;
                    self.notify(Level::Error, "Clipboard copy failed.".into());
                    changed = true;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        while let Some(reply) = self
            .stats_worker
            .as_ref()
            .and_then(|worker| worker.replies.try_recv().ok())
        {
            match reply {
                Ok(message) => self.append("Stats", &message),
                Err(error) => self.notify(Level::Error, format!("{error:#}")),
            }
            changed = true;
        }
        // Browser warnings use a separate channel polled on its own; they never consume the
        // `/stats` reply.
        while let Some(warning) = self
            .stats_worker
            .as_ref()
            .and_then(|worker| worker.warnings.try_recv().ok())
        {
            self.append("Stats", &warning);
            changed = true;
        }
        while let Ok(reply) = self.skill_worker.replies.try_recv() {
            let still_skills = self.skills_pending || self.skill_panel().is_some();
            self.skills_pending = false;
            match reply.result {
                Ok(snapshot) if !reply.saved => {
                    if !reply.preview {
                        self.invocable_skills = snapshot.invocable_skills();
                        self.cached_skills = Some(snapshot.clone());
                    }
                    if reply.preview
                        && let Some(panel) = self.skill_panel_mut()
                    {
                        panel.apply_preview(snapshot);
                    } else if still_skills
                        && (self.settings_view.is_none() || self.skill_panel().is_some())
                    {
                        if let Some(panel) = self.skill_panel_mut() {
                            panel.apply_snapshot(snapshot, reply.open_sources);
                        } else {
                            let mut panel = skills::Panel::new(snapshot);
                            if reply.open_sources {
                                panel.show_sources();
                            }
                            self.replace_settings_view(Some(
                                super::settings::SettingsView::Skills(panel),
                            ));
                        }
                    }
                }
                Ok(snapshot) => {
                    self.invocable_skills = snapshot.invocable_skills();
                    self.cached_skills = Some(snapshot);
                    if self.skill_panel().is_some() {
                        self.replace_settings_view(None);
                    }
                    self.menu = None;
                    self.menu_dismissed = true;
                }
                Err(error) => {
                    if let Some(panel) = self.skill_panel_mut() {
                        panel.busy = false;
                        panel.loading = false;
                        panel.saving = false;
                    }
                    self.notify(Level::Error, format!("{error:#}"));
                }
            }
            changed = true;
        }
        if self.files_pending {
            match self.file_worker.replies.try_recv() {
                Ok(result) => {
                    self.files_pending = false;
                    self.file_paths.clear();
                    match result {
                        Ok(paths) => self.file_paths = paths,
                        Err(error) if self.file_query.is_some() => self.notify(
                            Level::Error,
                            format!("Failed to list project files: {error:#}"),
                        ),
                        Err(_) => {}
                    }
                    // File actions index this snapshot, never the previous list.
                    if self.file_query.is_some() {
                        self.menu = None;
                    }
                    changed = true;
                }
                Err(TryRecvError::Disconnected) => {
                    self.files_pending = false;
                    self.file_paths.clear();
                    self.notify(Level::Error, "File picker unavailable; restart pp.".into());
                    changed = true;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.subagent_autowake
            && matches!(self.state, State::Ready)
            && !self.has_pending()
            && self.ask_panel.is_none()
        {
            let ready = self
                .subagent_control
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|b| !b.deliveries(&[]).is_empty());
            if ready {
                self.subagent_autowake = false;
                self.send_task(None);
                changed = true;
            }
        }
        let mut refresh_candidates = changed;
        let receive_started = Instant::now();
        let mut drained = 0usize;
        let mut hit_time_budget = false;
        self.receive_saturated = false;
        for _ in 0..64 {
            if receive_started.elapsed() >= std::time::Duration::from_millis(2) {
                hit_time_budget = true;
                break;
            }
            // The normal worker and the isolated mock worker share one event budget; a missing
            // side must never stop the other from being handled.
            let Some(incoming) = self.next_worker_event() else {
                break;
            };
            drained += 1;
            let is_delta = incoming.as_ref().is_ok_and(Self::is_streaming_delta);
            if !is_delta {
                self.flush_stream();
            }
            match incoming {
                Ok(event) => {
                    let event_changed = self.apply_worker_event(event);
                    changed |= event_changed;
                    refresh_candidates |= event_changed && !is_delta;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.fail_worker();
                    return true;
                }
            }
        }
        self.receive_saturated = hit_time_budget || drained == 64;
        let queue_changed = self.refresh_queue() | self.dispatch_next(false);
        changed |= queue_changed;
        refresh_candidates |= queue_changed;
        if self.reopen_plan_after_discussion
            && matches!(self.state, State::Ready)
            && !self.has_pending()
        {
            self.reopen_plan_after_discussion = false;
            if self.plan_panel.is_none() && self.has_saved_plan() {
                self.request_plan_read();
                changed = true;
                refresh_candidates = true;
            }
        }
        if changed {
            self.escape_tap.reset();
            if refresh_candidates {
                self.refresh_candidates(false);
            }
        }
        changed
    }

    fn is_streaming_delta(event: &WorkerEvent) -> bool {
        matches!(
            event,
            WorkerEvent::Progress(
                AgentEvent::ThinkingDelta { .. }
                    | AgentEvent::ReasoningSummaryDelta { .. }
                    | AgentEvent::AssistantDelta { .. }
                    | AgentEvent::ToolArgumentsDelta { .. }
                    | AgentEvent::ModelOutputProgress { .. }
            ) | WorkerEvent::ReviewProgress(
                AgentEvent::ThinkingDelta { .. }
                    | AgentEvent::ReasoningSummaryDelta { .. }
                    | AgentEvent::AssistantDelta { .. }
                    | AgentEvent::ToolArgumentsDelta { .. }
                    | AgentEvent::ModelOutputProgress { .. }
            ) | WorkerEvent::BtwDelta(_)
        )
    }

    /// Dispatches worker events to their per-family handlers; returns whether anything became
    /// visible.
    fn apply_worker_event(&mut self, event: WorkerEvent) -> bool {
        match event {
            WorkerEvent::DialogFinished { .. } | WorkerEvent::Ask { .. } => {
                self.on_ask_event(event)
            }
            WorkerEvent::Progress(event) => self.on_agent_event(event),
            WorkerEvent::ReviewProgress(event) => self.on_review_progress(event),
            WorkerEvent::ModelsReloaded(_)
            | WorkerEvent::ModelSwitched(_)
            | WorkerEvent::ModelState { .. }
            | WorkerEvent::ModelRolesSaved(_)
            | WorkerEvent::DefaultThinkLevelSaved(_)
            | WorkerEvent::DefaultModelSaved(_)
            | WorkerEvent::DefaultModelApplyFailed(_)
            | WorkerEvent::FavoriteModelsSaved(_) => self.on_model_event(event),
            WorkerEvent::ShellCompleted(_)
            | WorkerEvent::Completed { .. }
            | WorkerEvent::Compacted(_)
            | WorkerEvent::BtwDelta(_)
            | WorkerEvent::BtwCompleted(_)
            | WorkerEvent::Reset => self.on_run_event(event),
            #[cfg(debug_assertions)]
            WorkerEvent::MockPrepared(_) => self.on_run_event(event),
            #[cfg(debug_assertions)]
            WorkerEvent::MockCompleted { .. } => self.on_run_event(event),
            #[cfg(debug_assertions)]
            WorkerEvent::WebSearchCompleted(_) => self.on_run_event(event),
            WorkerEvent::SessionStarted(_)
            | WorkerEvent::ContextInspected(_)
            | WorkerEvent::TreeRead(_)
            | WorkerEvent::TreeNavigated(_)
            | WorkerEvent::SessionDeleted(_)
            | WorkerEvent::SessionResumed(_)
            | WorkerEvent::SubagentsEnsured(_)
            | WorkerEvent::McpSnapshot(_)
            | WorkerEvent::McpManaged { .. }
            | WorkerEvent::PluginManaged { .. }
            | WorkerEvent::PluginInstallPrepared { .. }
            | WorkerEvent::HookSaved(_)
            | WorkerEvent::SandboxStatus(_)
            | WorkerEvent::Dumped(_)
            | WorkerEvent::CopiedText(_)
            | WorkerEvent::SessionRenamed { .. }
            | WorkerEvent::LspWarmupFailed { .. }
            | WorkerEvent::LspPollFailed(_) => self.on_panel_event(event),
            WorkerEvent::PlansListed(_)
            | WorkerEvent::ListedPlanRead(_)
            | WorkerEvent::ListedPlanOpened(_)
            | WorkerEvent::ListedPlanRenamed(_)
            | WorkerEvent::ListedPlanDeleted(_)
            | WorkerEvent::WorkflowChanged(_)
            | WorkerEvent::PlanRead(_)
            | WorkerEvent::PlanReviewed(_)
            | WorkerEvent::Workflow(_)
            | WorkerEvent::ExecutionPrepared { .. } => self.on_plan_event(event),
        }
    }
}
