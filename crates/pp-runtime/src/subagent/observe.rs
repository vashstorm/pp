//! Read-only observation contract for subagents: typed snapshots, revision numbers and
//! byte-paged event reads.
//!
//! The observation layer does not change task ownership: it only reuses the registry and
//! `<agent>.events.zst`, establishing no second token log, database or model tool. The 64 KiB
//! model-side limit of `history://` keeps its original role; the Hub uses
//! [`Binding::read_events`] to page through the full history.

mod overview;
#[cfg(test)]
mod tests;

pub use overview::OverviewPage;

use super::{Binding, Inner, Record, lock, now};
use anyhow::{Context, Result, ensure};
use pp_core::events::AgentEvent;
use pp_core::jsonl_frame::{FrameEncoder, LineReader, find_next_magic, has_complete_record};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{BufReader, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

/// Maximum number of complete records returned per page.
const PAGE_ENTRIES: usize = 128;
/// Soft read budget per page; an oversized record keeps reading to end of frame/line, never truncated.
const PAGE_BYTES: u64 = 256 * 1024;
/// Defensive cap for an abnormally large single record; a memory guard only, not a truncation point.
pub(super) const MAX_RECORD_BYTES: usize = pp_core::jsonl_frame::MAX_FRAME_BYTES;
/// Text cap for a single pending coalesce buffer: flush at once when reached to avoid unbounded growth.
const COALESCE_BYTES: usize = 8 * 1024;
/// Buffer time limit: observation polling flushes expired buffers before reading, so the streaming tail does not wait for the next model event.
const COALESCE_DELAY: Duration = Duration::from_millis(250);

pub(crate) fn events_log_path(dir: &Path, agent_id: &str) -> PathBuf {
    dir.join(format!("{agent_id}.events.zst"))
}

/// A single agent in the snapshot; record uses flatten to keep the existing flat JSON shape.
#[derive(Clone, Serialize)]
pub struct HubAgent {
    #[serde(flatten)]
    pub record: Record,
    pub model_change: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct HubSnapshot {
    #[serde(skip)]
    pub output_previews: Vec<ObservedRecord>,
    /// Most recent command display per subagent, kept independently of its main output.
    #[serde(skip)]
    pub shell_previews: Vec<ObservedRecord>,
    pub agents: Vec<HubAgent>,
    pub runs: Vec<super::Run>,
    /// Observation log health hints; not part of the legacy snapshots wire.
    #[serde(skip)]
    pub warnings: Vec<String>,
}

/// In-process event cursor; file identity plus logical/frame offsets determine the resumable position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventCursor {
    pub device: u64,
    pub inode: u64,
    /// Monotonically increasing logical byte offset matching [`ObservedEntry::start_offset`].
    pub offset: u64,
    /// Physical Zstd frame boundary to seek to on the next incremental read.
    pub frame_offset: u64,
    /// Decoded logical bytes already yielded inside the multi-record frame at `frame_offset`.
    pub frame_skip: u64,
}

/// Hub-private lifecycle record; does not extend the global [`AgentEvent`] enum.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HubEvent {
    RunState { status: String },
    AgentState { status: String },
}

/// One line of `.events.jsonl`. Legacy records missing timestamp/hub/optional metadata remain readable.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ObservedRecord {
    #[serde(default)]
    pub root_id: Option<String>,
    /// Slimmed new lines default to an empty string; the reader fills it in from the requested agent id.
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub sequence: Option<u64>,
    #[serde(default)]
    pub timestamp_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<AgentEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<HubEvent>,
}

#[derive(Clone, Debug)]
pub struct ObservedEntry {
    pub start_offset: u64,
    pub record: ObservedRecord,
}

#[derive(Debug)]
pub struct EventPage {
    pub entries: Vec<ObservedEntry>,
    pub cursor: Option<EventCursor>,
    pub reset: bool,
    pub has_more: bool,
    pub warnings: Vec<String>,
}

/// One bounded prefix per live call, never serialized into observation history.
#[derive(Clone)]
pub struct ArgumentPreview {
    pub tool: String,
    pub index: u32,
    pub text: String,
    pub bytes: u64,
    pub started: Instant,
    pub sequence: u64,
}

pub(super) struct ModelProgress {
    previews: BTreeMap<u32, ArgumentPreview>,
    preview_sequence: u64,
    run_id: String,
    generation: u64,
    request_sequence: u64,
    /// Cumulative output bytes and the monotonic time of the first output.
    sample: Option<(u64, Instant)>,
}

impl EventPage {
    fn empty() -> Self {
        Self {
            entries: Vec::new(),
            cursor: None,
            reset: false,
            has_more: false,
            warnings: Vec::new(),
        }
    }
}

/// Coalescible streaming delta kinds; `AssistantDelta`'s refusal participates in boundary matching.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DeltaKind {
    Thinking,
    ReasoningSummary,
    Assistant { refusal: bool },
}

impl DeltaKind {
    fn event(self, text: String) -> AgentEvent {
        match self {
            Self::Thinking => AgentEvent::ThinkingDelta { text },
            Self::ReasoningSummary => AgentEvent::ReasoningSummaryDelta { text },
            Self::Assistant { refusal } => AgentEvent::AssistantDelta { text, refusal },
        }
    }
}

/// Buffer of consecutive deltas awaiting coalescing: keeps the first fragment's anchor, appending text only.
struct PendingDelta {
    run_id: Option<String>,
    generation: u64,
    kind: DeltaKind,
    sequence: Option<u64>,
    timestamp_ms: u64,
    text: String,
    started: Instant,
}

/// Per-agent append state: a whole-line write lock, encoder state, and an optional pending coalesce buffer.
#[derive(Default)]
pub(super) struct AppendState {
    pending: Option<PendingDelta>,
    encoder: FrameEncoder,
    raw: Vec<u8>,
}

/// Recognizes a coalescible delta and returns its kind with a borrowed text; other events return `None`.
fn coalescible(event: &AgentEvent) -> Option<(DeltaKind, &str)> {
    match event {
        AgentEvent::ThinkingDelta { text } => Some((DeltaKind::Thinking, text.as_str())),
        AgentEvent::ReasoningSummaryDelta { text } => {
            Some((DeltaKind::ReasoningSummary, text.as_str()))
        }
        AgentEvent::AssistantDelta { text, refusal } => {
            Some((DeltaKind::Assistant { refusal: *refusal }, text.as_str()))
        }
        _ => None,
    }
}

/// Streaming envelope: builds no intermediate `Value`, avoiding a copy of the whole output.
/// New lines no longer serialize `root_id`/`agent_id`; the reader fills them in from the requested agent and current directory name.
#[derive(Serialize)]
struct Envelope<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    run_id: Option<&'a str>,
    generation: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    sequence: Option<u64>,
    timestamp_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    event: Option<&'a AgentEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hub: Option<&'a HubEvent>,
}

/// Optional metadata of an observation envelope; passed separately from the payload to avoid a long parameter list.
struct RecordMeta<'a> {
    run_id: Option<&'a str>,
    generation: u64,
    sequence: Option<u64>,
    timestamp_ms: u64,
}

impl Inner {
    /// One whole-line append lock plus coalesce buffer per agent; the worker holds its own `Arc` and control threads share the same one.
    pub(super) fn append_gate(&self, id: &str) -> std::sync::Arc<std::sync::Mutex<AppendState>> {
        lock(&self.appends)
            .entry(id.to_owned())
            .or_default()
            .clone()
    }

    fn append_lock(&self, agent_id: &str) -> std::sync::Arc<std::sync::Mutex<AppendState>> {
        self.append_gate(agent_id)
    }

    /// Writes one observation envelope to `<agent>.events.zst`; the caller must already hold
    /// that agent's gate.
    fn append_record(
        &self,
        agent_id: &str,
        state: &mut AppendState,
        meta: RecordMeta<'_>,
        event: Option<&AgentEvent>,
        hub: Option<&HubEvent>,
    ) -> Result<()> {
        let RecordMeta {
            run_id,
            generation,
            sequence,
            timestamp_ms,
        } = meta;
        let path = events_log_path(&self.directory(), agent_id);
        state.raw.clear();
        serde_json::to_writer(
            &mut state.raw,
            &Envelope {
                run_id,
                generation,
                sequence,
                timestamp_ms,
                event,
                hub,
            },
        )?;
        state.raw.push(b'\n');
        let frame = state.encoder.encode(&state.raw)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        file.write_all(frame)?;
        Ok(())
    }

    /// Persists one buffered delta; the caller has already taken the buffer, so a failure discards it instead of accumulating.
    fn write_pending(
        &self,
        agent_id: &str,
        state: &mut AppendState,
        pending: PendingDelta,
    ) -> Result<()> {
        let event = pending.kind.event(pending.text);
        self.append_record(
            agent_id,
            state,
            RecordMeta {
                run_id: pending.run_id.as_deref(),
                generation: pending.generation,
                sequence: pending.sequence,
                timestamp_ms: pending.timestamp_ms,
            },
            Some(&event),
            None,
        )
    }

    /// Flushes and clears the agent's pending coalesce buffer; a no-op when nothing is buffered.
    fn flush_pending(&self, agent_id: &str, state: &mut AppendState) -> Result<()> {
        match state.pending.take() {
            Some(pending) => self.write_pending(agent_id, state, pending),
            None => Ok(()),
        }
    }

    /// Records one append outcome: success clears the agent's health hint, failure keeps a redacted summary; both bump the revision.
    fn record_append_outcome(&self, agent_id: &str, result: Result<()>) {
        let mut health = lock(&self.observe_errors);
        match result {
            Ok(()) => {
                health.remove(agent_id);
            }
            Err(error) => {
                // Keep only a redacted summary so path details or body text never reach the UI.
                health.insert(
                    agent_id.to_owned(),
                    format!("event log is possibly incomplete: {error}"),
                );
            }
        }
        drop(health);
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    /// Flushes timed-out buffers before an observation-poll read; no action means no revision bump.
    fn flush_expired(&self, agent_id: &str) {
        let gate = self.append_gate(agent_id);
        let mut state = lock(&gate);
        if !state
            .pending
            .as_ref()
            .is_some_and(|pending| pending.started.elapsed() >= COALESCE_DELAY)
        {
            return;
        }
        let result = self.flush_pending(agent_id, &mut state);
        drop(state);
        self.record_append_outcome(agent_id, result);
    }

    fn observe_model_progress(
        &self,
        agent_id: &str,
        run_id: &str,
        generation: u64,
        sequence: u64,
        event: &AgentEvent,
    ) {
        match event {
            AgentEvent::ModelRequestStarted => {
                let mut requests = lock(&self.model_progress);
                if requests.get(agent_id).is_none_or(|request| {
                    generation > request.generation
                        || (generation == request.generation
                            && (request.run_id != run_id || sequence > request.request_sequence))
                }) {
                    requests.insert(
                        agent_id.to_owned(),
                        ModelProgress {
                            run_id: run_id.to_owned(),
                            generation,
                            request_sequence: sequence,
                            previews: BTreeMap::new(),
                            preview_sequence: sequence,
                            sample: None,
                        },
                    );
                }
            }
            AgentEvent::ToolArgumentsDelta { tool, index, text } if !text.is_empty() => {
                let mut requests = lock(&self.model_progress);
                let Some(request) = requests.get_mut(agent_id) else {
                    return;
                };
                if request.run_id != run_id
                    || request.generation != generation
                    || sequence <= request.preview_sequence
                    || !pp_core::events::PREVIEW_TOOLS.contains(&tool.as_str())
                    || (request.previews.len() >= 32 && !request.previews.contains_key(index))
                {
                    return;
                }
                let call = request
                    .previews
                    .entry(*index)
                    .or_insert_with(|| ArgumentPreview {
                        index: *index,
                        tool: tool.clone(),
                        text: String::new(),
                        bytes: 0,
                        started: Instant::now(),
                        sequence,
                    });
                if call.tool != *tool {
                    return;
                }
                // Once truncated, never splice later bytes across the omitted range.
                if call.bytes == call.text.len() as u64 {
                    let remaining = (64 * 1024usize).saturating_sub(call.text.len());
                    call.text
                        .push_str(&text[..text.floor_char_boundary(remaining)]);
                }
                call.bytes = call.bytes.saturating_add(text.len() as u64);
                call.sequence = sequence;
                request.preview_sequence = sequence;
            }
            AgentEvent::ModelAttemptFailed { .. } | AgentEvent::RequestRetrying { .. } => {
                let mut requests = lock(&self.model_progress);
                if let Some(request) = requests.get_mut(agent_id)
                    && request.run_id == run_id
                    && request.generation == generation
                    && sequence > request.preview_sequence
                {
                    request.previews.clear();
                    request.preview_sequence = sequence;
                }
            }
            AgentEvent::ModelOutputProgress { output_bytes } if *output_bytes > 0 => {
                let mut requests = lock(&self.model_progress);
                if let Some(request) = requests.get_mut(agent_id)
                    && request.run_id == run_id
                    && request.generation == generation
                    && sequence > request.request_sequence
                {
                    let (bytes, _) = request.sample.get_or_insert_with(|| (0, Instant::now()));
                    *bytes = (*bytes).max(*output_bytes);
                }
            }
            AgentEvent::ModelRequestFinished { .. } => {
                let mut requests = lock(&self.model_progress);
                if requests.get(agent_id).is_some_and(|request| {
                    request.run_id == run_id
                        && request.generation == generation
                        && sequence > request.request_sequence
                }) {
                    requests.remove(agent_id);
                }
            }
            _ => {}
        }
    }

    /// Appends one observation record; failures only record a redacted health hint and never cancel the real task.
    pub(super) fn observe(
        &self,
        agent_id: &str,
        run_id: Option<&str>,
        generation: u64,
        sequence: Option<u64>,
        event: Option<&AgentEvent>,
        hub: Option<HubEvent>,
    ) {
        if let Some(run_id) = run_id {
            if let Some(HubEvent::RunState { status }) = &hub
                && !matches!(status.as_str(), "queued" | "running")
            {
                let mut requests = lock(&self.model_progress);
                if requests
                    .get(agent_id)
                    .is_some_and(|request| request.run_id == run_id)
                {
                    requests.remove(agent_id);
                }
            } else if let (Some(event), Some(sequence)) = (event, sequence) {
                self.observe_model_progress(agent_id, run_id, generation, sequence, event);
            }
        }
        // Output progress is kept only as an in-memory sample; diagnostics and rejections serve root-session display only.
        let event = if matches!(
            event,
            Some(
                AgentEvent::ModelOutputProgress { .. }
                    | AgentEvent::HookDiagnostic { .. }
                    | AgentEvent::HookStatus { .. }
                    | AgentEvent::UserInputRejected { .. }
            )
        ) {
            if hub.is_none() {
                return;
            }
            None
        } else {
            event
        };
        if matches!(event, Some(AgentEvent::ToolArgumentsDelta { .. })) {
            return;
        }
        if let Some(
            event @ (AgentEvent::ToolOutputSnapshot { .. } | AgentEvent::ToolShellSnapshot { .. }),
        ) = event
        {
            let previews = match event {
                AgentEvent::ToolShellSnapshot { .. } => &self.shell_previews,
                _ => &self.output_previews,
            };
            lock(previews).insert(
                agent_id.to_owned(),
                ObservedRecord {
                    root_id: None,
                    agent_id: agent_id.to_owned(),
                    run_id: run_id.map(str::to_owned),
                    generation,
                    sequence,
                    timestamp_ms: Some(now()),
                    event: Some(event.clone()),
                    hub: None,
                },
            );
            self.bump_revision();
            return;
        }
        if matches!(
            event,
            Some(AgentEvent::ToolStarted { .. } | AgentEvent::ToolFinished { .. })
        ) {
            lock(&self.output_previews).remove(agent_id);
            lock(&self.shell_previews).remove(agent_id);
        }
        let gate = self.append_lock(agent_id);
        // `None` means this step only updated the in-memory buffer without writing to disk, so it must not clear an existing write-failure hint.
        let result = (|| -> Option<Result<()>> {
            let mut state = lock(&gate);
            // Bounded coalescing of consecutive same-variant deltas: stay in memory until capacity, timeout or boundary flushes.
            if hub.is_none()
                && let Some(event) = event
                && let Some((kind, text)) = coalescible(event)
            {
                let timestamp = now();
                // Single fragment already at the capacity cap: flush the old buffer first, then write it whole without splitting or merging.
                if text.len() >= COALESCE_BYTES {
                    let flushed = self.flush_pending(agent_id, &mut state);
                    let written = self.append_record(
                        agent_id,
                        &mut state,
                        RecordMeta {
                            run_id,
                            generation,
                            sequence,
                            timestamp_ms: timestamp,
                        },
                        Some(event),
                        None,
                    );
                    return Some(flushed.and(written));
                }
                let compatible = state.pending.as_ref().is_some_and(|pending| {
                    pending.run_id.as_deref() == run_id
                        && pending.generation == generation
                        && pending.kind == kind
                });
                if compatible {
                    let pending = state.pending.as_mut().expect("compatible pending");
                    // Keep appending within the time limit without separators; persist at once once capacity is reached.
                    if pending.started.elapsed() < COALESCE_DELAY {
                        pending.text.push_str(text);
                        if pending.text.len() < COALESCE_BYTES {
                            return None;
                        }
                        let pending = state.pending.take().expect("merged pending");
                        return Some(self.write_pending(agent_id, &mut state, pending));
                    }
                }
                // Past the time limit, or a run/generation/variant/refusal boundary: flush the old buffer before starting a new one.
                let flushed = self.flush_pending(agent_id, &mut state);
                state.pending = Some(PendingDelta {
                    run_id: run_id.map(str::to_owned),
                    generation,
                    kind,
                    sequence,
                    timestamp_ms: timestamp,
                    text: text.to_owned(),
                    started: Instant::now(),
                });
                return flushed.err().map(Err);
            }
            // Other records flush the existing buffer first to preserve tool, reply-final and lifecycle ordering;
            // a failed flush still attempts to write the current record, with the flush-side error taking priority.
            let flushed = self.flush_pending(agent_id, &mut state);
            let written = self.append_record(
                agent_id,
                &mut state,
                RecordMeta {
                    run_id,
                    generation,
                    sequence,
                    timestamp_ms: now(),
                },
                event,
                hub.as_ref(),
            );
            Some(flushed.and(written))
        })();
        match result {
            Some(result) => self.record_append_outcome(agent_id, result),
            None => self.bump_revision(),
        }
    }

    /// Signals a metric change to the UI after request statistics update.
    pub(super) fn bump_revision(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }
}

impl Binding {
    /// Identity comparison of root instances; the directory name must not be compared because it changes from a pending binding to the real session.
    pub fn same_root(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// In-process observation revision, used only to decide incremental refreshes.
    pub fn hub_revision(&self) -> u64 {
        self.inner.revision.load(Ordering::Relaxed)
    }

    /// Reads cumulative output bytes and first-output time for the matching request, touching process memory only.
    pub fn model_output_progress(
        &self,
        agent_id: &str,
        run_id: &str,
        generation: u64,
        request_sequence: u64,
    ) -> Option<(u64, Instant)> {
        let requests = lock(&self.inner.model_progress);
        let request = requests.get(agent_id)?;
        if request.run_id == run_id
            && request.generation == generation
            && request.request_sequence == request_sequence
        {
            request.sample
        } else {
            None
        }
    }

    /// Copy only changed call snapshots for the currently displayed request.
    pub fn argument_previews(
        &self,
        agent_id: &str,
        run_id: &str,
        generation: u64,
        request_sequence: u64,
        after: u64,
    ) -> Option<(u64, Vec<ArgumentPreview>)> {
        let requests = lock(&self.inner.model_progress);
        let request = requests.get(agent_id)?;
        if request.run_id != run_id
            || request.generation != generation
            || request.request_sequence != request_sequence
        {
            return None;
        }
        let mut changed: Vec<_> = request
            .previews
            .values()
            .filter(|call| call.sequence > after)
            .cloned()
            .collect();
        changed.sort_by_key(|call| call.sequence);
        Some((request.preview_sequence, changed))
    }

    /// Typed snapshot: clone records under the state lock only, then query the model control registry after releasing it.
    pub fn hub_snapshot(&self) -> HubSnapshot {
        let (records, runs) = {
            let state = lock(&self.inner.state);
            (
                state.disk.agents.values().cloned().collect::<Vec<_>>(),
                state.disk.runs.values().cloned().collect::<Vec<_>>(),
            )
        };
        let runtime = lock(&self.inner.runtime_models).clone();
        let agents = records
            .into_iter()
            .map(|record| {
                let model_change = runtime
                    .as_ref()
                    .filter(|_| matches!(record.status.as_str(), "running" | "queued"))
                    .and_then(|binding| {
                        binding
                            .registry
                            .describe(&record.id, record.spec.model_role)
                    });
                HubAgent {
                    record,
                    model_change,
                }
            })
            .collect();
        let warnings = lock(&self.inner.observe_errors)
            .iter()
            .map(|(agent, message)| format!("{agent}: {message}"))
            .collect();
        HubSnapshot {
            output_previews: lock(&self.inner.output_previews)
                .values()
                .cloned()
                .collect(),
            shell_previews: lock(&self.inner.shell_previews).values().cloned().collect(),
            agents,
            runs,
            warnings,
        }
    }
}

pub(super) struct PagedFrameReader<'a> {
    file: &'a File,
    device: u64,
    inode: u64,
    length: u64,
    start_frame: u64,
    reader: LineReader<BufReader<&'a File>>,
    logical_pos: u64,
    page_bytes: u64,
    reset: bool,
    capped: bool,
}

impl<'a> PagedFrameReader<'a> {
    pub(super) fn open(
        file: &'a File,
        device: u64,
        inode: u64,
        length: u64,
        cursor: Option<&EventCursor>,
    ) -> Result<Self> {
        let mut reset = false;
        let mut start_frame = 0u64;
        let mut frame_skip = 0u64;
        let mut logical_pos = 0u64;
        if let Some(cursor) = cursor {
            if cursor.device != device
                || cursor.inode != inode
                || length < cursor.frame_offset
                || (length == 0 && cursor.offset > 0)
            {
                reset = true;
            } else {
                start_frame = cursor.frame_offset;
                frame_skip = cursor.frame_skip;
                logical_pos = cursor.offset;
            }
        }
        if start_frame > length {
            start_frame = 0;
            frame_skip = 0;
            logical_pos = 0;
            reset = true;
        }
        let mut reader_file = file;
        if start_frame < length {
            reader_file.seek(SeekFrom::Start(start_frame))?;
        }
        let mut reader = LineReader::new(BufReader::with_capacity(64 * 1024, file));
        if start_frame < length && frame_skip > 0 {
            let mut skipped = 0u64;
            let mut skip_buf = Vec::with_capacity(4096);
            while skipped < frame_skip {
                skip_buf.clear();
                match reader.read_line(&mut skip_buf) {
                    Ok(read) if read > 0 && skip_buf.ends_with(b"\n") => {
                        skipped += read as u64;
                    }
                    _ => {
                        reset = true;
                        break;
                    }
                }
            }
            if reset || skipped != frame_skip {
                reset = true;
                start_frame = 0;
                logical_pos = 0;
                reader_file.seek(SeekFrom::Start(0))?;
                reader = LineReader::new(BufReader::with_capacity(64 * 1024, file));
            }
        }
        Ok(Self {
            file,
            device,
            inode,
            length,
            start_frame,
            reader,
            logical_pos,
            page_bytes: 0,
            reset,
            capped: false,
        })
    }

    pub(super) fn page_bytes(&self) -> u64 {
        self.page_bytes
    }

    pub(super) fn mark_capped(&mut self) {
        self.capped = true;
    }

    pub(super) fn next_record(
        &mut self,
        line_buf: &mut Vec<u8>,
        warnings: &mut Vec<String>,
    ) -> Result<Option<u64>> {
        if self.start_frame >= self.length {
            return Ok(None);
        }
        loop {
            line_buf.clear();
            let read = match self.reader.read_line(line_buf) {
                Ok(read) => read,
                Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
                    let bad_phys = self.start_frame + self.reader.current_frame_start();
                    warnings.push(format!("unreadable record at byte {bad_phys}"));
                    match find_next_magic(self.file, bad_phys + 1, self.length, MAX_RECORD_BYTES)? {
                        Some(next) => {
                            self.start_frame = next;
                            let mut f = self.file;
                            f.seek(SeekFrom::Start(next))?;
                            self.reader =
                                LineReader::new(BufReader::with_capacity(64 * 1024, self.file));
                            continue;
                        }
                        None => {
                            self.start_frame = self.length;
                            self.reader =
                                LineReader::new(BufReader::with_capacity(64 * 1024, self.file));
                            return Ok(None);
                        }
                    }
                }
                Err(err) => return Err(err.into()),
            };
            if read == 0 || !line_buf.ends_with(b"\n") {
                return Ok(None);
            }
            let position = self.logical_pos;
            self.logical_pos += read as u64;
            self.page_bytes += read as u64;
            return Ok(Some(position));
        }
    }

    pub(super) fn finish(self) -> Result<(EventCursor, bool, bool)> {
        let (frame_offset, frame_skip, has_more) = if self.reader.in_frame() {
            (
                self.start_frame + self.reader.current_frame_start(),
                self.reader.in_frame_logical_offset(),
                true,
            )
        } else {
            let next = (self.start_frame + self.reader.physical_position()).min(self.length);
            let mut has_more = self.capped && next < self.length;
            if !has_more && next < self.length {
                has_more = has_complete_record(self.file, next, self.length, MAX_RECORD_BYTES)?;
            }
            (next, 0, has_more)
        };
        Ok((
            EventCursor {
                device: self.device,
                inode: self.inode,
                offset: self.logical_pos,
                frame_offset,
                frame_skip,
            },
            self.reset,
            has_more,
        ))
    }
}

impl Binding {
    /// Builds the log path from a registered id and reads it page by page; never accepts arbitrary file paths from the UI.
    pub fn read_events(&self, agent_id: &str, cursor: Option<&EventCursor>) -> Result<EventPage> {
        ensure!(
            lock(&self.inner.state).disk.agents.contains_key(agent_id),
            "unknown agent"
        );
        // Observation polling advances the streaming tail: persist expired buffers, then open the file and compute the cursor.
        self.inner.flush_expired(agent_id);
        let directory = self.inner.directory();
        let root_id = directory
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let path = events_log_path(&directory, agent_id);
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(EventPage::empty());
            }
            Err(error) => {
                return Err(error).with_context(|| format!("opening {}", path.display()));
            }
        };
        let metadata = file
            .metadata()
            .with_context(|| format!("inspecting {}", path.display()))?;
        use std::os::unix::fs::MetadataExt;
        let (device, inode, length) = (metadata.dev(), metadata.ino(), metadata.len());
        let mut reader = PagedFrameReader::open(&file, device, inode, length, cursor)?;
        let mut entries = Vec::new();
        let mut warnings = Vec::new();
        if length > 0 {
            let mut line_buf = Vec::with_capacity(4096);
            loop {
                if entries.len() >= PAGE_ENTRIES
                    || (reader.page_bytes() >= PAGE_BYTES && !entries.is_empty())
                {
                    reader.mark_capped();
                    break;
                }
                let Some(position) = reader.next_record(&mut line_buf, &mut warnings)? else {
                    break;
                };
                match serde_json::from_slice::<ObservedRecord>(&line_buf[..line_buf.len() - 1]) {
                    Ok(mut record) if record.event.is_some() || record.hub.is_some() => {
                        // Fill default identity of slimmed new lines from the requested agent and directory name; explicit values in legacy lines stay as is.
                        if record.agent_id.is_empty() {
                            record.agent_id = agent_id.to_owned();
                        }
                        if record.root_id.is_none() {
                            record.root_id = root_id.clone();
                        }
                        entries.push(ObservedEntry {
                            start_offset: position,
                            record,
                        });
                    }
                    Ok(_) => warnings.push(format!("record without payload at byte {position}")),
                    Err(_) => warnings.push(format!("unreadable record at byte {position}")),
                }
            }
        }
        let (cursor, reset, has_more) = reader.finish()?;
        Ok(EventPage {
            entries,
            cursor: Some(cursor),
            reset,
            has_more,
            warnings,
        })
    }

    /// Force-flushes every agent's pending coalesce buffer before an export (`/dump all`).
    pub(crate) fn flush_observations(&self) {
        let agent_ids: Vec<String> = lock(&self.inner.appends).keys().cloned().collect();
        for agent_id in agent_ids {
            let gate = self.inner.append_gate(&agent_id);
            let mut state = lock(&gate);
            let result = match state.pending.take() {
                Some(pending) => self.inner.write_pending(&agent_id, &mut state, pending),
                None => continue,
            };
            drop(state);
            self.inner.record_append_outcome(&agent_id, result);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SubagentCounts {
    pub running: usize,
    pub completed: usize,
}

impl Binding {
    /// Whether the current session has registered any subagent (read-only in-memory check).
    pub fn has_agents(&self) -> bool {
        !lock(&self.inner.state).disk.agents.is_empty()
    }

    /// In-memory counts of running agents and agents whose latest run completed successfully.
    pub fn subagent_counts(&self) -> SubagentCounts {
        let state = lock(&self.inner.state);
        let mut latest_runs = BTreeMap::new();
        for run in state.disk.runs.values() {
            let latest = latest_runs.entry(run.agent_id.as_str()).or_insert(run);
            if run.number() >= latest.number() {
                *latest = run;
            }
        }
        let mut counts = SubagentCounts::default();
        for (id, agent) in &state.disk.agents {
            match agent.status.as_str() {
                "running" => counts.running += 1,
                "aborted" => {}
                _ if latest_runs
                    .get(id.as_str())
                    .is_some_and(|run| run.status == "completed") =>
                {
                    counts.completed += 1;
                }
                _ => {}
            }
        }
        counts
    }
    /// JSON shape read by the line-mode CLI and existing consumers: agents keep the flat Record fields.
    pub fn snapshots(&self) -> Value {
        serde_json::to_value(self.hub_snapshot()).unwrap_or_else(|_| json!({"agents":[],"runs":[]}))
    }
}
