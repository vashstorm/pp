use super::DisplayContext;

use super::{
    Activity, Color, Duration, EntryBody, EntryKind, EntryStatus, Instant, Line, Modifier, Span,
    Style, TranscriptEntry, Value, palette,
};

impl TranscriptEntry {
    pub(super) fn new(kind: EntryKind, title: String, text: String, tool: Option<String>) -> Self {
        Self {
            render: Default::default(),
            kind,
            body: EntryBody::Plain,
            markdown_dirty: matches!(kind, EntryKind::Assistant | EntryKind::Think),
            status: EntryStatus::Complete,
            title,
            text,
            refusal: String::new(),
            stdout: String::new(),
            stderr: String::new(),
            tool,
            manual_shell: false,
            cwd: None,
            layout: None,
            expanded: false,
            footer: String::new(),
            footer_warning: String::new(),
            shell: None,
            started: Some(Instant::now()),
            bash_timeout_seconds: None,
            eval_timeout_seconds: None,
            read_clock: palette::waiting_clock(0),
            arguments: Value::Null,
            result: None,
            diagnostics: Vec::new(),
            display: DisplayContext::default(),
            display_title: None,
            read_group: Vec::new(),
            hidden: false,
            preview: None,
            unadopted_preview: false,
        }
    }

    pub(super) fn visible_text(&self) -> &str {
        if self.text.trim().is_empty() && !self.refusal.is_empty() {
            &self.refusal
        } else {
            &self.text
        }
    }

    pub(super) fn finish_markdown(&mut self, status: EntryStatus) {
        self.status = status;
        self.markdown_dirty = true;
    }

    pub(super) fn discard_preview(&mut self) {
        // Drop the Markdown render ticket but keep the index for scroll anchors and running tools.
        *self = Self::new(EntryKind::Data, String::new(), String::new(), None);
        self.hidden = true;
    }

    /// Only the latest report per path is kept; inline events, tool results and later syncs never stack into duplicate cards.
    pub(super) fn set_diagnostic(&mut self, report: pp_core::lsp_report::DiagnosticReport) {
        if let Some(existing) = self
            .diagnostics
            .iter_mut()
            .find(|existing| existing.path == report.path)
        {
            *existing = report;
        } else {
            self.diagnostics.push(report);
        }
        self.layout = None;
    }
}

impl Activity {
    const SUMMARY_INTERVAL: Duration = Duration::from_secs(5);
    const SUMMARY_SETTLE_DELAY: Duration = Duration::from_millis(500);
    const SUMMARY_WIDTH: usize = 60;

    pub(super) fn summary(&self) -> Option<&TranscriptEntry> {
        (!self.running).then_some(&self.entry)
    }

    pub(super) fn summary_mut(&mut self) -> Option<&mut TranscriptEntry> {
        (!self.running).then_some(&mut self.entry)
    }

    pub(super) fn new(started: Instant) -> Self {
        Self {
            entry: TranscriptEntry::new(EntryKind::Activity, String::new(), String::new(), None),
            frame: 0,
            clock: palette::waiting_clock(0),
            started: Some(started),
            phase_started: started,
            last_delta_at: started,
            last_visible_at: started,
            generating: None,
            output_bytes: 0,
            waiting_started: None,
            label: "Requesting model".into(),
            summary_label: None,
            pending_summary: None,
            summary_updated_at: None,
            summary_line: String::new(),
            summary_has_title: false,
            seconds: Some(0),
            run_seconds: 0,
            running: true,
        }
    }

    fn is_urgent_phase(label: &str) -> bool {
        matches!(
            label,
            "Cancelling"
                | "Waiting for input"
                | "Compacting context"
                | "Switching model"
                | "Model attempt failed"
                | "Waiting to retry"
        )
    }

    fn clears_summary(label: &str) -> bool {
        matches!(
            label,
            "Cancelling" | "Compacting context" | "Switching model" | "Waiting to retry"
        )
    }

    pub(super) fn note_delta(&mut self, now: Instant) {
        self.last_visible_at = now;
        self.last_delta_at = now;
        self.generating = None;
    }

    pub(super) fn note_output(&mut self, bytes: u64, now: Instant) {
        if bytes > self.output_bytes {
            if self.output_bytes == 0 {
                self.last_visible_at = now;
            }
            self.output_bytes = bytes;
            self.last_delta_at = now;
            if self.label == "Waiting to retry" {
                self.phase("Requesting model");
            }
        }
    }

    pub(super) fn tick(&mut self, now: Instant) -> bool {
        let Some(started) = self.started else {
            return false;
        };
        let summary_changed = self.publish_reasoning_summary(now);
        let elapsed = now.saturating_duration_since(started);
        let run_seconds = elapsed.as_secs();
        let frame = elapsed.as_millis() / 80;
        let clock = palette::waiting_clock(elapsed.as_millis());
        let seconds = now
            .saturating_duration_since(self.waiting_started.unwrap_or(started))
            .as_secs();
        if Some(seconds) == self.seconds
            && run_seconds == self.run_seconds
            && self.frame == frame
            && self.clock == clock
        {
            return summary_changed;
        }
        self.frame = frame;
        self.clock = clock;
        self.run_seconds = run_seconds;
        self.seconds = Some(seconds);
        true
    }

    pub(super) fn refresh_summary(&mut self) {
        self.entry.text = format!("✻ {} · {}", self.label, self.duration_text());
        self.entry.layout = None;
    }

    pub(super) fn live_line(&self, now: Instant) -> Line<'static> {
        let urgent = Self::is_urgent_phase(&self.label);
        let label = if urgent || self.generating.is_some() {
            self.label.as_str()
        } else {
            self.summary_label.as_deref().unwrap_or(&self.label)
        };
        if self.waiting_started.is_some() {
            return self.sweep_line(&format!("{label} · {}", self.duration_text()));
        }
        let phase_secs = now.saturating_duration_since(self.phase_started).as_secs();
        let idle_secs = now.saturating_duration_since(self.last_delta_at).as_secs();
        let streaming_phase = matches!(
            self.label.as_str(),
            "Requesting model" | "Thinking" | "Responding"
        );
        if (streaming_phase || self.generating.is_some()) && idle_secs >= 15 {
            self.sweep_line(&format!(
                "{label} · waiting for response ({})",
                Self::format_duration(idle_secs)
            ))
        } else if !urgent && let Some((bytes, started)) = self.generating {
            self.sweep_line(&format!(
                "{label} · {} · {}s",
                super::entry_user::format_bytes(bytes),
                now.saturating_duration_since(started).as_secs()
            ))
        } else if streaming_phase
            && self.output_bytes > 0
            && self
                .last_delta_at
                .saturating_duration_since(self.last_visible_at)
                >= Duration::from_secs(1)
        {
            self.sweep_line(&format!(
                "Receiving model output · {}",
                super::entry_user::format_bytes(self.output_bytes)
            ))
        } else if phase_secs >= 3 && self.label != "Cancelling" {
            self.sweep_line(&format!("{label} · {}", Self::format_duration(phase_secs)))
        } else {
            self.sweep_line(label)
        }
    }

    pub(super) fn push_reasoning_summary(&mut self, text: &str, now: Instant) {
        if !self.running || self.label == "Cancelling" {
            return;
        }
        for part in text.split_inclusive('\n') {
            // Only the bounded prefix of the current line is kept; the summary body is still fully managed by Transcript.
            for character in part.trim_end_matches('\n').chars() {
                if self.summary_line.len() + character.len_utf8() > 1024 {
                    break;
                }
                self.summary_line.push(character);
            }
            let line = pp_core::text::display_text(&self.summary_line).into_owned();
            let line = line.trim();
            let title = line
                .strip_prefix("**")
                .and_then(|text| text.strip_suffix("**"))
                .or_else(|| {
                    let text = line.trim_start_matches('#');
                    (line.len() - text.len() <= 6 && text.len() < line.len())
                        .then(|| text.strip_prefix(' '))
                        .flatten()
                })
                .map(str::trim)
                .filter(|text| !text.is_empty());
            if let Some(title) = title {
                let complete = part.ends_with('\n') || line.starts_with("**");
                self.queue_reasoning_summary(title, complete, now);
                self.summary_has_title = true;
            } else if !self.summary_has_title && !line.is_empty() && !line.starts_with(['*', '#']) {
                self.queue_reasoning_summary(line, part.ends_with('\n'), now);
            }
            if part.ends_with('\n') {
                self.summary_line.clear();
            }
        }
        self.publish_reasoning_summary(now);
    }

    fn queue_reasoning_summary(&mut self, label: &str, complete: bool, now: Instant) {
        let label = Self::summary_excerpt(label);
        if self.summary_label.as_deref() == Some(&label) {
            self.pending_summary = None;
            return;
        }
        let ready_at = if complete {
            now
        } else {
            now + Self::SUMMARY_SETTLE_DELAY
        };
        // The same candidate can become ready earlier once it gets a newline; the body streaming on does not postpone the existing title.
        match &mut self.pending_summary {
            Some((pending, ready)) if *pending == label => *ready = (*ready).min(ready_at),
            _ => self.pending_summary = Some((label, ready_at)),
        }
    }

    fn summary_excerpt(label: &str) -> String {
        let line = Line::raw(label);
        if line.width() <= Self::SUMMARY_WIDTH {
            return label.to_owned();
        }
        let mut excerpt = String::new();
        let mut width = 0;
        // Truncate by grapheme and display column, reserving one column for the ellipsis and keeping combining characters and emoji.
        for grapheme in line.styled_graphemes(Style::default()) {
            width += Span::raw(grapheme.symbol).width();
            if width >= Self::SUMMARY_WIDTH {
                break;
            }
            excerpt.push_str(grapheme.symbol);
        }
        let mut excerpt = excerpt.trim_end().to_owned();
        excerpt.push('…');
        excerpt
    }

    fn publish_reasoning_summary(&mut self, now: Instant) -> bool {
        if !self.running || self.label == "Cancelling" {
            return false;
        }
        let Some((_, ready_at)) = &self.pending_summary else {
            return false;
        };
        if now < *ready_at
            || self.summary_updated_at.is_some_and(|updated| {
                now.saturating_duration_since(updated) < Self::SUMMARY_INTERVAL
            })
        {
            return false;
        }
        // Only the latest candidate is published; intermediate summaries queued during throttling are not cycled through.
        self.summary_label = self.pending_summary.take().map(|(label, _)| label);
        self.summary_updated_at = Some(now);
        true
    }

    fn sweep_line(&self, label: &str) -> Line<'static> {
        fn blend_channel(from: u8, to: u8, num: u16, den: u16) -> u8 {
            ((u16::from(from) * (den - num) + u16::from(to) * num) / den) as u8
        }
        fn blend_color(dim: Color, accent: Color, num: u16, den: u16) -> Color {
            match (dim, accent) {
                (Color::Rgb(dr, dg, db), Color::Rgb(ar, ag, ab)) => Color::Rgb(
                    blend_channel(dr, ar, num, den),
                    blend_channel(dg, ag, num, den),
                    blend_channel(db, ab, num, den),
                ),
                _ => dim,
            }
        }

        let dim = palette::dim();
        let accent = palette::accent();
        let base = Style::default().fg(dim);
        let line = Line::raw(label);
        let graphemes: Vec<_> = line.styled_graphemes(base).collect();
        // The light band moves from the first character to the last, pauses briefly at the tail and starts over.
        let head = (self.frame % (graphemes.len() as u128 + 8)) as usize;
        let mut spans = vec![Span::styled(
            format!("{} ", self.clock),
            base.add_modifier(Modifier::BOLD),
        )];
        spans.extend(graphemes.into_iter().enumerate().map(|(index, grapheme)| {
            let color = match index.abs_diff(head) {
                0 | 1 => accent,
                2 => blend_color(dim, accent, 1, 2),
                3 => blend_color(dim, accent, 1, 6),
                _ => dim,
            };
            Span::styled(grapheme.symbol.to_owned(), base.fg(color))
        }));
        Line::from(spans)
    }

    pub(super) fn duration_text(&self) -> String {
        self.seconds
            .map(Self::format_duration)
            .unwrap_or_else(|| "—".into())
    }

    pub(super) fn format_duration(seconds: u64) -> String {
        match seconds {
            0..60 => format!("{seconds}s"),
            60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
            _ => format!(
                "{}h {}m {}s",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            ),
        }
    }

    pub(super) fn phase(&mut self, label: &str) {
        if self.running && self.label != "Cancelling" && self.label != label {
            self.generating = None;
            self.label = label.into();
            if Self::clears_summary(label) {
                self.summary_label = None;
                self.pending_summary = None;
            }
            let now = Instant::now();
            self.phase_started = now;
            self.last_delta_at = now;
            // The ask stage measures its own wait time; other stages keep using the start of the whole turn.
            self.waiting_started =
                (label == "Waiting for input" && self.started.is_some()).then_some(now);
            self.tick(now);
        }
    }

    pub(super) fn stop(&mut self, label: &str) {
        if self.running {
            self.waiting_started = None;
            self.tick(Instant::now());
            self.started = None;
            self.running = false;
            self.label = label.into();
            self.refresh_summary();
        }
    }
}
