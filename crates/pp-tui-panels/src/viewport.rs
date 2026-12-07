//! Shared vertical scroll and bounded list-selection viewports for TUI panels.

/// Vertical scroll state tracked in display rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScrollViewport {
    pub offset: usize,
    pub total: usize,
    pub visible: usize,
}

impl ScrollViewport {
    pub fn max_offset(&self) -> usize {
        self.total.saturating_sub(self.visible)
    }

    pub fn set_bounds(&mut self, total: usize, visible: usize) {
        self.total = total;
        self.visible = visible;
        self.clamp();
    }

    pub fn clamp(&mut self) {
        if self.total > 0 {
            self.offset = self.offset.min(self.max_offset());
        } else {
            self.offset = 0;
        }
    }

    pub fn scroll_up(&mut self, lines: usize) {
        self.offset = self.offset.saturating_sub(lines);
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.offset = self.offset.saturating_add(lines);
        if self.total > 0 {
            self.offset = self.offset.min(self.max_offset());
        }
    }

    pub fn scroll_by(&mut self, down: bool, lines: usize) {
        if down {
            self.scroll_down(lines);
        } else {
            self.scroll_up(lines);
        }
    }

    pub fn scroll_page_up(&mut self) {
        self.scroll_up(self.visible.max(1));
    }

    pub fn scroll_page_down(&mut self) {
        self.scroll_down(self.visible.max(1));
    }

    pub fn scroll_to_end(&mut self) {
        // Defer exact clamping to the next draw when total height is not measured yet.
        self.offset = if self.total == 0 {
            usize::MAX
        } else {
            self.max_offset()
        };
    }

    pub fn reset(&mut self) {
        self.offset = 0;
        self.total = 0;
        self.visible = 0;
    }
}

/// Clamp `offset` so `selected` stays inside `[offset, offset + visible)` within `len` items.
pub fn offset_for(offset: usize, selected: usize, visible: usize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let visible = visible.max(1);
    let selected = selected.min(len - 1);
    let mut next = offset.min(len.saturating_sub(visible));
    if selected < next {
        next = selected;
    } else if selected >= next + visible {
        next = selected + 1 - visible;
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_for_clamps_selection_and_scroll_window() {
        assert_eq!(offset_for(8, 9, 4, 5), 1);
        assert_eq!(offset_for(1, 0, 4, 5), 0);
        assert_eq!(offset_for(0, 4, 4, 5), 1);
        assert_eq!(offset_for(3, 2, 4, 0), 0);
    }
}
