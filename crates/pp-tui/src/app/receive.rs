mod ask;
mod model;
mod panels;
mod plan;
mod progress;
mod run;

use crate::{
    AgentEvent, App, Duration, Instant, Level, Receiver, RunOutcome, State, TryRecvError,
    WorkerEvent, frame_clock::FrameClock, skills, stream_buffer::StreamBuffer,
};

const MAX_DEFERRED_EVENTS: usize = 512;
const MAX_DEFERRED_BYTES: usize = 128 * 1024;

impl App {
    pub(crate) fn clear_btw_panel(&mut self) {
        self.btw_panel = None;
        self.btw_stream.take();
        if !self.deferred_events.is_empty() && !self.has_paced_stream() {
            self.flush_stream();
        }
    }

    pub(crate) fn has_pending_stream(&self) -> bool {
        !self.stream.is_empty()
            || !self.review_stream.is_empty()
            || !self.btw_stream.is_empty()
            || !self.deferred_events.is_empty()
    }

    fn has_paced_stream(&self) -> bool {
        self.stream.has_paced_pending()
            || self.review_stream.has_paced_pending()
            || self.btw_stream.has_paced_pending()
    }

    fn has_pending_unpaced_stream(&self) -> bool {
        (!self.stream.is_empty() && !self.stream.has_paced_pending())
            || (!self.review_stream.is_empty() && !self.review_stream.has_paced_pending())
            || (!self.btw_stream.is_empty() && !self.btw_stream.has_paced_pending())
    }

    fn is_run_cancelled(&self) -> bool {
        self.active_cancellation
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
    }

    fn awaiting_native_render_before_deferred(&self) -> bool {
        self.native_render
            && !self.needs_alternate()
            && !self.deferred_events.is_empty()
            && !self.has_paced_stream()
            && self.conversation.render_pending()
    }

    fn should_defer_for_native_render(&self, event: &WorkerEvent) -> bool {
        self.native_render
            && !self.needs_alternate()
            && self.conversation.render_pending()
            && matches!(
                event,
                WorkerEvent::Progress(_) | WorkerEvent::Completed { .. }
            )
    }

    pub(crate) fn next_stream_delay(&self, now: Instant, clock: &FrameClock) -> Option<Duration> {
        if !self.has_pending_stream() {
            return None;
        }
        if self.is_run_cancelled() {
            return Some(Duration::ZERO);
        }
        if !self.deferred_events.is_empty() && !self.has_paced_stream() {
            return Some(if self.awaiting_native_render_before_deferred() {
                Duration::from_millis(5)
            } else {
                Duration::ZERO
            });
        }
        [
            self.stream.next_reveal_delay(now, clock),
            self.review_stream.next_reveal_delay(now, clock),
            self.btw_stream.next_reveal_delay(now, clock),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub(crate) fn flush_stream(&mut self) {
        let mut applied_deferred = false;
        loop {
            let drained_stream = self.drain_streams(StreamBuffer::take);
            let mut drained_deferred = false;
            while let Some(event) = self.deferred_events.pop_front() {
                self.deferred_bytes = self
                    .deferred_bytes
                    .saturating_sub(deferred_event_bytes(&event));
                drained_deferred = true;
                applied_deferred = true;
                if !Self::preserves_stream_pacing(&event) {
                    self.drain_streams(StreamBuffer::take);
                }
                let _ = self.apply_worker_event(event);
            }
            if !drained_stream && !drained_deferred && !self.has_pending_stream() {
                break;
            }
        }
        if applied_deferred {
            let _ = self.finish_worker_delivery(true);
        }
    }

    pub(crate) fn advance_stream(&mut self, now: Instant, clock: &FrameClock) -> bool {
        if self.is_run_cancelled() {
            let had_pending = self.has_pending_stream();
            self.flush_stream();
            return had_pending;
        }
        let mut advanced = self.drain_streams(|stream| stream.take_frame(now, clock));
        if !self.deferred_events.is_empty()
            && !self.has_paced_stream()
            && !self.awaiting_native_render_before_deferred()
        {
            advanced |= self.drain_ready_deferred_events(now);
        }
        advanced
    }

    fn drain_ready_deferred_events(&mut self, now: Instant) -> bool {
        let mut advanced = false;
        let mut refresh_candidates = false;
        while let Some(event) = self.deferred_events.pop_front() {
            let bytes = deferred_event_bytes(&event);
            if self.would_switch_paced_stream(&event)
                || (!Self::is_streaming_delta(&event)
                    && !Self::is_out_of_band_status(&event)
                    && !Self::requires_immediate_flush(&event)
                    && self.has_paced_stream_for(&event))
            {
                self.begin_stream_drain_for(&event, now);
                self.deferred_events.push_front(event);
                break;
            }
            self.deferred_bytes = self.deferred_bytes.saturating_sub(bytes);
            if Self::requires_immediate_flush(&event)
                || (!Self::preserves_stream_pacing(&event) && self.has_pending_unpaced_stream())
            {
                self.drain_streams(StreamBuffer::take);
            }
            let is_delta = Self::is_streaming_delta(&event);
            let (changed, visible) = self.apply_worker_event(event);
            advanced |= visible;
            refresh_candidates |= changed && !is_delta;
        }
        if advanced || refresh_candidates {
            advanced |= self.finish_worker_delivery(refresh_candidates);
        }
        advanced
    }

    fn finish_worker_delivery(&mut self, mut refresh_candidates: bool) -> bool {
        let mut changed = self.refresh_queue() | self.dispatch_next(false);
        refresh_candidates |= changed;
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
        if refresh_candidates {
            self.refresh_candidates(false);
        }
        changed
    }

    fn has_paced_stream_for(&self, event: &WorkerEvent) -> bool {
        match event {
            WorkerEvent::Progress(_) | WorkerEvent::Completed { .. } => {
                self.stream.has_paced_pending()
            }
            WorkerEvent::ReviewProgress(_) | WorkerEvent::PlanReviewed(_) => {
                self.review_stream.has_paced_pending()
            }
            WorkerEvent::BtwDelta(_) | WorkerEvent::BtwCompleted(_) => {
                self.btw_stream.has_paced_pending()
            }
            _ => self.has_paced_stream(),
        }
    }

    fn would_switch_paced_stream(&self, event: &WorkerEvent) -> bool {
        match event {
            WorkerEvent::Progress(agent) => self.stream.would_switch_stream(agent),
            WorkerEvent::ReviewProgress(agent) => self.review_stream.would_switch_stream(agent),
            _ => false,
        }
    }

    fn begin_stream_drain_for(&mut self, event: &WorkerEvent, now: Instant) {
        match event {
            WorkerEvent::Progress(_) | WorkerEvent::Completed { .. } => {
                self.stream.begin_drain(now);
            }
            WorkerEvent::ReviewProgress(_) | WorkerEvent::PlanReviewed(_) => {
                self.review_stream.begin_drain(now);
            }
            WorkerEvent::BtwDelta(_) | WorkerEvent::BtwCompleted(_) => {
                self.btw_stream.begin_drain(now);
            }
            _ => {
                self.stream.begin_drain(now);
                self.review_stream.begin_drain(now);
                self.btw_stream.begin_drain(now);
            }
        }
    }

    /// Append `event` to the soft-drain FIFO queue (coalescing adjacent compatible deltas).
    /// Returns `(changed, visible)` if the safety ceiling triggered a hard flush.
    fn enqueue_deferred(&mut self, event: WorkerEvent, now: Instant) -> (bool, bool) {
        let added_bytes = deferred_event_bytes(&event);
        if self.deferred_bytes.saturating_add(added_bytes) > MAX_DEFERRED_BYTES
            || self.deferred_events.len() >= MAX_DEFERRED_EVENTS
        {
            self.flush_stream();
            let (c, v) = self.apply_worker_event(event);
            return (true, c || v);
        }
        self.begin_stream_drain_for(&event, now);
        if let Some(back) = self.deferred_events.back_mut()
            && try_coalesce_deferred(back, &event)
        {
            self.deferred_bytes = self.deferred_bytes.saturating_add(added_bytes);
            return (true, false);
        }
        self.deferred_bytes = self.deferred_bytes.saturating_add(added_bytes);
        self.deferred_events.push_back(event);
        (true, false)
    }

    fn drain_streams(&mut self, take: impl Fn(&mut StreamBuffer) -> Option<AgentEvent>) -> bool {
        let mut advanced = false;
        if let Some(event) = take(&mut self.review_stream)
            && let Some(review) = &mut self.review_transcript
        {
            review.progress(event);
            advanced = true;
        }
        if let Some(event) = take(&mut self.stream) {
            self.conversation.progress(event);
            advanced = true;
        }
        if let Some(AgentEvent::AssistantDelta { text, .. }) = take(&mut self.btw_stream)
            && let Some(panel) = &mut self.btw_panel
        {
            panel.push_delta(&text);
            advanced = true;
        }
        advanced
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

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn receive(&mut self) -> bool {
        self.receive_with_visibility().0
    }

    /// Drains background channels and returns `(any_change, immediate_visible_change)`.
    /// Buffered stream deltas report `any_change = true` while leaving `immediate_visible_change`
    /// false unless they also flushed visible text, so the main loop avoids painting empty frames
    /// between sub-frame grapheme slots.
    pub(crate) fn receive_with_visibility(&mut self) -> (bool, bool) {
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
        let mut visible_changed = changed;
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
            match incoming {
                Ok(event) => {
                    let is_delta = Self::is_streaming_delta(&event);
                    let (event_changed, event_visible) = if Self::is_out_of_band_status(&event) {
                        self.apply_worker_event(event)
                    } else if self.is_run_cancelled() || Self::requires_immediate_flush(&event) {
                        let had_pending = self.has_pending_stream();
                        if had_pending {
                            self.flush_stream();
                        }
                        let (c, v) = self.apply_worker_event(event);
                        (c || had_pending, v || had_pending)
                    } else if is_delta {
                        if !self.deferred_events.is_empty()
                            || self.would_switch_paced_stream(&event)
                        {
                            self.enqueue_deferred(event, Instant::now())
                        } else {
                            self.apply_worker_event(event)
                        }
                    } else if !self.deferred_events.is_empty()
                        || self.has_paced_stream_for(&event)
                        || self.should_defer_for_native_render(&event)
                    {
                        self.enqueue_deferred(event, Instant::now())
                    } else {
                        let had_pending = self.has_pending_stream();
                        if had_pending {
                            self.flush_stream();
                        }
                        let (c, v) = self.apply_worker_event(event);
                        (c || had_pending, v || had_pending)
                    };
                    changed |= event_changed;
                    visible_changed |= event_visible;
                    refresh_candidates |= event_changed && !is_delta && event_visible;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.flush_stream();
                    self.fail_worker();
                    return (true, true);
                }
            }
        }
        self.receive_saturated = hit_time_budget || drained == 64;
        let delivery_changed = self.finish_worker_delivery(false);
        changed |= delivery_changed;
        visible_changed |= delivery_changed;
        refresh_candidates |= delivery_changed;
        if changed {
            self.escape_tap.reset();
            if refresh_candidates {
                self.refresh_candidates(false);
            }
        }
        (changed, visible_changed)
    }

    fn is_streaming_delta(event: &WorkerEvent) -> bool {
        matches!(
            event,
            WorkerEvent::Progress(
                AgentEvent::ThinkingDelta { .. }
                    | AgentEvent::ReasoningSummaryDelta { .. }
                    | AgentEvent::AssistantDelta { .. }
                    | AgentEvent::ToolArgumentsDelta { .. }
            ) | WorkerEvent::ReviewProgress(
                AgentEvent::ThinkingDelta { .. }
                    | AgentEvent::ReasoningSummaryDelta { .. }
                    | AgentEvent::AssistantDelta { .. }
                    | AgentEvent::ToolArgumentsDelta { .. }
            ) | WorkerEvent::BtwDelta(_)
        )
    }

    /// Out-of-band status updates that do not affect transcript entry ordering and therefore
    /// neither flush an active typewriter reveal nor wait behind deferred structural events.
    fn is_out_of_band_status(event: &WorkerEvent) -> bool {
        matches!(
            event,
            WorkerEvent::Progress(
                AgentEvent::ContextUpdated { .. }
                    | AgentEvent::TodoStateUpdated { .. }
                    | AgentEvent::PlanProgressUpdated { .. }
                    | AgentEvent::ModelOutputProgress { .. }
            ) | WorkerEvent::ReviewProgress(AgentEvent::ModelOutputProgress { .. })
                | WorkerEvent::ModelState { .. }
                | WorkerEvent::ModelRolesSaved(_)
                | WorkerEvent::DefaultThinkLevelSaved(_)
                | WorkerEvent::DefaultModelSaved(_)
                | WorkerEvent::DefaultModelApplyFailed(_)
                | WorkerEvent::FavoriteModelsSaved(_)
                | WorkerEvent::SubagentsEnsured(_)
                | WorkerEvent::McpSnapshot(_)
                | WorkerEvent::SessionStarted(_)
                | WorkerEvent::LspWarmupFailed { .. }
                | WorkerEvent::LspPollFailed(_)
        )
    }

    fn preserves_stream_pacing(event: &WorkerEvent) -> bool {
        Self::is_streaming_delta(event) || Self::is_out_of_band_status(event)
    }

    /// Events that require immediate user attention, synchronous worker ACK handoff, error/cancel
    /// reporting, or state reset and must therefore bypass soft-drain and flush immediately.
    fn requires_immediate_flush(event: &WorkerEvent) -> bool {
        match event {
            WorkerEvent::Progress(agent) => matches!(
                agent,
                AgentEvent::RequestRetrying { .. }
                    | AgentEvent::ModelAttemptFailed { .. }
                    | AgentEvent::CompactionStarted { .. }
                    | AgentEvent::CompactionFinished { .. }
                    | AgentEvent::UserInputAccepted { .. }
                    | AgentEvent::UserInputRejected { .. }
            ),
            WorkerEvent::ReviewProgress(agent) => matches!(
                agent,
                AgentEvent::RequestRetrying { .. } | AgentEvent::ModelAttemptFailed { .. }
            ),
            WorkerEvent::Completed { result, .. } => !matches!(
                result,
                Ok(RunOutcome::Completed | RunOutcome::AwaitingPlanReview)
            ),
            WorkerEvent::PlanReviewed(result) => result.is_err(),
            WorkerEvent::BtwCompleted(result) => {
                !matches!(result, Ok(pp_runtime::agent::BtwOutcome::Answered(_)))
            }
            WorkerEvent::BtwDelta(_) | WorkerEvent::Workflow(_) => false,
            _ => !Self::is_out_of_band_status(event),
        }
    }

    /// Dispatches worker events to their per-family handlers; returns `(changed, immediate_visible)`.
    fn apply_worker_event(&mut self, event: WorkerEvent) -> (bool, bool) {
        match event {
            WorkerEvent::DialogFinished { .. } | WorkerEvent::Ask { .. } => {
                let c = self.on_ask_event(event);
                (c, c)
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
            | WorkerEvent::FavoriteModelsSaved(_) => {
                let c = self.on_model_event(event);
                (c, c)
            }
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
            | WorkerEvent::LspPollFailed(_) => {
                let c = self.on_panel_event(event);
                (c, c)
            }
            WorkerEvent::PlansListed(_)
            | WorkerEvent::ListedPlanRead(_)
            | WorkerEvent::ListedPlanOpened(_)
            | WorkerEvent::ListedPlanRenamed(_)
            | WorkerEvent::ListedPlanDeleted(_)
            | WorkerEvent::WorkflowChanged(_)
            | WorkerEvent::PlanRead(_)
            | WorkerEvent::PlanReviewed(_)
            | WorkerEvent::Workflow(_)
            | WorkerEvent::ExecutionPrepared { .. } => {
                let c = self.on_plan_event(event);
                (c, c)
            }
        }
    }
}

fn deferred_event_bytes(event: &WorkerEvent) -> usize {
    match event {
        WorkerEvent::Progress(agent) | WorkerEvent::ReviewProgress(agent) => match agent {
            AgentEvent::ThinkingDelta { text }
            | AgentEvent::ReasoningSummaryDelta { text }
            | AgentEvent::AssistantDelta { text, .. }
            | AgentEvent::AssistantFinished { text }
            | AgentEvent::ToolArgumentsDelta { text, .. }
            | AgentEvent::ToolOutput { text, .. } => text.len(),
            AgentEvent::ToolOutputSnapshot { output, .. } => output.len(),
            AgentEvent::ToolStarted { arguments, .. } => arguments.len(),
            _ => 0,
        },
        WorkerEvent::BtwDelta(text) => text.len(),
        _ => 0,
    }
}

fn try_coalesce_deferred(back: &mut WorkerEvent, incoming: &WorkerEvent) -> bool {
    match (back, incoming) {
        (WorkerEvent::Progress(a), WorkerEvent::Progress(b))
        | (WorkerEvent::ReviewProgress(a), WorkerEvent::ReviewProgress(b)) => {
            try_coalesce_agent_delta(a, b)
        }
        (WorkerEvent::BtwDelta(a), WorkerEvent::BtwDelta(b)) => {
            a.push_str(b);
            true
        }
        _ => false,
    }
}

fn try_coalesce_agent_delta(a: &mut AgentEvent, b: &AgentEvent) -> bool {
    match (a, b) {
        (AgentEvent::ThinkingDelta { text: a }, AgentEvent::ThinkingDelta { text: b })
        | (
            AgentEvent::ReasoningSummaryDelta { text: a },
            AgentEvent::ReasoningSummaryDelta { text: b },
        ) => {
            a.push_str(b);
            true
        }
        (
            AgentEvent::AssistantDelta {
                text: a,
                refusal: ra,
            },
            AgentEvent::AssistantDelta {
                text: b,
                refusal: rb,
            },
        ) if ra == rb => {
            a.push_str(b);
            true
        }
        (
            AgentEvent::ToolArgumentsDelta {
                tool: ta,
                index: ia,
                text: a,
            },
            AgentEvent::ToolArgumentsDelta {
                tool: tb,
                index: ib,
                text: b,
            },
        ) if ta == tb && ia == ib => {
            a.push_str(b);
            true
        }
        _ => false,
    }
}
