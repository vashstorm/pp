use super::{
    Activity, Arc, Buffer, EntryKind, EntryLayout, Frame, LayoutContent, LayoutLine, Line,
    NativeBatch, NativeRow, NativeState, Rect, Span, Transcript, Widget, wrap_block,
};

impl Transcript {
    pub fn render_pending(&self) -> bool {
        crate::render_worker::enabled()
            && self.entries[self.native.entry..]
                .iter()
                .enumerate()
                .any(|(offset, entry)| {
                    matches!(entry.kind, EntryKind::Assistant | EntryKind::Think)
                        && !entry.render.exact
                        && !(offset == 0 && self.native.commit_layout.is_some())
                })
    }

    fn prepare_native_layout(&mut self, width: u16) {
        self.prepare_native_layout_inner(width, false);
    }

    fn prepare_native_layout_inner(&mut self, width: u16, reuse_cached: bool) {
        self.reflow_native(width);
        self.prepare_read_groups();
        for entry in self.entries[self.native.entry..]
            .iter_mut()
            .chain(self.activity.as_mut().and_then(Activity::summary_mut))
        {
            if reuse_cached && Self::can_reuse_cached_layout(entry, self.display, width, false) {
                continue;
            }
            Self::layout_entry(entry, self.display, width, false);
        }
    }

    fn reflow_native(&mut self, width: u16) {
        let old_width = self.native.width;
        if old_width == width {
            return;
        }
        if old_width > 0 {
            let mut retained = std::collections::VecDeque::new();
            for cells in &self.native.retained {
                for line in reflow_row(cells, width) {
                    let mut buffer = Buffer::empty(Rect::new(0, 0, width, 1));
                    line.render(buffer.area, &mut buffer);
                    retained.push_back(NativeRow::from(buffer.content));
                }
            }
            self.native.retained = retained;
            if let Some(layout) = self.native.commit_layout.clone() {
                let mut lines = Vec::new();
                if let Some(entry) = self.entries.get(self.native.entry) {
                    let mut offset = self.native.row;
                    while offset < layout.height {
                        let count = (layout.height - offset).min(64) as u16;
                        let area = Rect::new(0, 0, old_width, count);
                        let mut buffer = Buffer::empty(area);
                        Self::render_entry_layouts(
                            std::iter::once((
                                entry,
                                Some(layout.as_ref()),
                                self.native.commit_full_rows,
                            )),
                            &mut buffer,
                            area,
                            offset,
                            false,
                        );
                        for cells in buffer.content.chunks(usize::from(old_width)) {
                            lines.extend(reflow_row(cells, width).into_iter().map(|line| {
                                LayoutLine {
                                    content: LayoutContent::Styled(line),
                                    height: 1,
                                }
                            }));
                        }
                        offset += usize::from(count);
                    }
                }
                if lines.is_empty() {
                    if self.native.row == layout.height && layout.height > 0 {
                        self.native.retained.push_back(NativeRow::from(
                            Buffer::empty(Rect::new(0, 0, width, 1)).content,
                        ));
                    }
                    self.native.entry += 1;
                    self.native.commit_layout = None;
                    self.native.commit_full_rows = false;
                } else {
                    self.native.commit_layout = Some(Arc::new(EntryLayout::owned(width, lines)));
                    self.native.commit_full_rows = true;
                }
                self.native.row = 0;
            }
            self.native.revision += 1;
            self.native_preview = None;
        }
        self.native.width = width;
    }

    fn native_height(&self, state: &NativeState) -> usize {
        let mut height = 0;
        for entry in self.entries[state.entry..]
            .iter()
            .chain(self.activity.as_ref().and_then(Activity::summary))
            .enumerate()
        {
            let (offset, entry) = entry;
            let rows = if offset == 0 {
                state.commit_layout.as_ref().or(entry.layout.as_ref())
            } else {
                entry.layout.as_ref()
            }
            .expect("layout initialized")
            .height;
            if rows > 0 {
                height += rows + 1;
            }
        }
        height.saturating_sub(1).saturating_sub(state.row)
    }

    fn native_frontier(&self, exiting: bool) -> usize {
        // Temporary argument previews must not be frozen into native history on exit either.
        let mut frontier = self
            .argument_previews
            .values()
            .copied()
            .min()
            .unwrap_or(self.entries.len());
        if crate::render_worker::enabled()
            && let Some(index) = self
                .entries
                .iter()
                .enumerate()
                .skip(self.native.entry)
                .find_map(|(index, entry)| {
                    (matches!(entry.kind, EntryKind::Assistant | EntryKind::Think)
                        && !entry.render.exact
                        && !(index == self.native.entry && self.native.commit_layout.is_some()))
                    .then_some(index)
                })
        {
            frontier = frontier.min(index);
        }
        if exiting {
            return frontier;
        }
        for index in self
            .assistant
            .iter()
            .chain(self.thinking.iter())
            .chain(self.running_tools.iter().map(|(_, index)| index))
            // A background process may still be queried after it finishes; the original card is not frozen before the current turn wraps up.
            .chain(self.background_bash.values())
        {
            frontier = frontier.min(*index);
        }
        // Consecutive reads may also merge into one summary, so the group head cannot be frozen before the whole group closes.
        if self.has_live_activity() {
            if let Some(offset) =
                self.entries
                    .get(self.native.entry..frontier)
                    .and_then(|entries| {
                        entries
                            .iter()
                            .position(super::TranscriptEntry::awaits_subagent_injection)
                    })
            {
                frontier = self.native.entry + offset;
            }
            let mut index = self.entries.len();
            while index > 0 && self.entries[index - 1].is_argument_preview() {
                index -= 1;
            }
            while index > 0 && self.entries[index - 1].tool.as_deref() == Some("read") {
                index -= 1;
            }
            frontier = frontier.min(index);
        }
        frontier
    }

    /// Prepare at most 64 lines at a time; the caller must acknowledge after the terminal output succeeds before the source cursor advances.
    pub fn next_native_batch(
        &mut self,
        width: u16,
        height: u16,
        exiting: bool,
    ) -> Option<NativeBatch> {
        if width == 0 || height == 0 {
            return None;
        }
        self.prepare_native_layout(width);
        let capacity = usize::from(height);
        let mut overflow = (self.native.retained.len() + self.native_height(&self.native))
            .saturating_sub(capacity);
        // A frame that produces no batch must not pay for the state clone; draining still
        // decides first, because retained rows have to leave the screen before anything is
        // committed.
        let draining = overflow > 0 && !self.native.retained.is_empty();
        let frontier = if draining {
            self.native.entry
        } else {
            self.native_frontier(exiting)
        };
        if !draining && ((overflow == 0 && self.native.row == 0) || self.native.entry >= frontier) {
            return None;
        }
        let mut next = self.native.clone();
        let mut rows = Vec::new();
        if draining {
            for _ in 0..overflow.min(64).min(next.retained.len()) {
                rows.push(next.retained.pop_front().expect("retained row"));
            }
        } else {
            // Skip zero-height entries (such as hidden read-group members or completed todo calls)
            // without wasting a frame emitting an empty batch before the next visible entry.
            while next.entry < frontier
                && next.row == 0
                && next.commit_layout.is_none()
                && self.entries[next.entry]
                    .layout
                    .as_ref()
                    .expect("layout initialized")
                    .height
                    == 0
            {
                next.entry += 1;
            }
            if next.entry < frontier {
                let entry = &self.entries[next.entry];
                if next.commit_layout.is_none() {
                    next.commit_layout = entry.layout.clone();
                }
                let entry_height = next
                    .commit_layout
                    .as_ref()
                    .expect("layout initialized")
                    .height;
                // Group members without a body produce no separator line.
                let span = if entry_height == 0 {
                    0
                } else {
                    entry_height
                        + usize::from(
                            next.entry + 1 < self.entries.len() || self.activity.is_some(),
                        )
                };
                let count = span.saturating_sub(next.row).min(64);
                if count > 0 {
                    let area = Rect::new(0, 0, width, count as u16);
                    let mut buffer = Buffer::empty(area);
                    Self::render_entry_layouts(
                        std::iter::once((
                            entry,
                            next.commit_layout.as_deref(),
                            next.commit_full_rows,
                        )),
                        &mut buffer,
                        area,
                        next.row,
                        false,
                    );
                    for row in buffer.content.chunks(usize::from(width)) {
                        next.retained.push_back(NativeRow::from(row));
                    }
                    next.row += count;
                }
                if next.row >= span {
                    next.entry += 1;
                    next.row = 0;
                    next.commit_layout = None;
                    next.commit_full_rows = false;
                }
                overflow =
                    (next.retained.len() + self.native_height(&next)).saturating_sub(capacity);
                for _ in 0..overflow.min(next.retained.len()) {
                    rows.push(next.retained.pop_front().expect("retained row"));
                }
            }
        }
        Some(NativeBatch {
            generation: self.native_generation,
            revision: self.native.revision,
            next,
            rows,
        })
    }

    pub fn preview_native_batch(&mut self, batch: &NativeBatch) {
        // Row buffers are shared, so the preview only bumps row refcounts.
        self.native_preview = Some(batch.next.clone());
    }

    pub fn acknowledge_native_batch(&mut self, batch: NativeBatch) {
        assert_eq!(
            batch.generation, self.native_generation,
            "history batch belongs to another session"
        );
        assert_eq!(
            batch.revision, self.native.revision,
            "history batch is stale"
        );
        self.native = batch.next;
        self.native.revision += 1;
        self.native_preview = None;
    }

    pub fn draw_native(&mut self, frame: &mut Frame, area: Rect) {
        self.draw_native_inner(frame, area, true, false);
    }

    /// Renders native history when `next_native_batch` already ran `prepare_native_layout` for
    /// `area.width` in the same frame, avoiding a duplicate layout pass over all tail entries.
    pub fn draw_native_prepared(&mut self, frame: &mut Frame, area: Rect) {
        let needs_prepare = self.native.width != area.width;
        self.draw_native_inner(frame, area, needs_prepare, false);
    }

    /// Renders native history on an input-priority frame without re-running `Ticket::layout` or
    /// locking the background layout worker for entries that already have a width-matched layout.
    pub fn draw_native_reuse_cached(&mut self, frame: &mut Frame, area: Rect) {
        self.draw_native_inner(frame, area, true, true);
    }

    fn draw_native_inner(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        prepare: bool,
        reuse_cached: bool,
    ) {
        self.viewport_width = area.width;
        self.viewport_bottom = area.bottom();
        self.viewport_height = usize::from(area.height);
        if area.width == 0 || area.height == 0 {
            return;
        }
        if prepare {
            self.prepare_native_layout_inner(area.width, reuse_cached);
        }
        let state = self.native_preview.as_ref().unwrap_or(&self.native);
        let live = self.native_height(state);
        let retained = state
            .retained
            .len()
            .min(self.viewport_height.saturating_sub(live));
        for (row, cells) in state
            .retained
            .iter()
            .skip(state.retained.len() - retained)
            .enumerate()
        {
            crate::surface::copy_row(
                cells,
                frame.buffer_mut(),
                area.x,
                area.y + row as u16,
                area.width,
            );
        }
        let tail = Rect::new(
            area.x,
            area.y + retained as u16,
            area.width,
            area.height - retained as u16,
        );
        Self::render_entry_layouts(
            self.entries[state.entry..]
                .iter()
                .enumerate()
                .map(|(offset, entry)| {
                    (
                        entry,
                        if offset == 0 {
                            state.commit_layout.as_deref()
                        } else {
                            None
                        },
                        offset == 0 && state.commit_full_rows,
                    )
                })
                .chain(
                    self.activity
                        .as_ref()
                        .and_then(Activity::summary)
                        .map(|entry| (entry, None, false)),
                ),
            frame.buffer_mut(),
            tail,
            state.row + live.saturating_sub(usize::from(tail.height)),
            false,
        );
    }
}

fn cell_line(cells: &[ratatui::buffer::Cell]) -> Line<'static> {
    let end = cells
        .iter()
        .rposition(|cell| !cell.symbol().trim().is_empty())
        .map_or(0, |index| index + 1);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut index = 0;
    while index < end {
        let cell = &cells[index];
        let text = cell.symbol();
        let style = cell.style();
        let columns = if text.len() == 1 && !text.as_bytes()[0].is_ascii_control() {
            1
        } else {
            Span::raw(text).width().max(1)
        };
        if let Some(last) = spans.last_mut().filter(|last| last.style == style) {
            last.content.to_mut().push_str(text);
        } else {
            spans.push(Span::styled(text.to_owned(), style));
        }
        index += columns;
    }
    Line::from(spans).style(
        cells
            .first()
            .map_or_else(Default::default, |cell| cell.style()),
    )
}

fn reflow_row(cells: &[ratatui::buffer::Cell], width: u16) -> Vec<Line<'static>> {
    let line = cell_line(cells);
    let style = line.style;
    wrap_block(line, width, "")
        .into_iter()
        .map(|line| line.style(style))
        .collect()
}
