use pp_config::config::{IconMode, Theme};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct LayoutKey {
    pub(super) width: u16,
    appearance: (Theme, IconMode),
}

impl LayoutKey {
    pub(super) fn current(width: u16) -> Self {
        Self {
            width,
            appearance: crate::themes::current(),
        }
    }
}

/// Stores only the latest layout. The caller determines when its inputs change.
pub(super) struct RenderCache<K, V> {
    entry: Option<(K, V)>,
}

impl<K, V> Default for RenderCache<K, V> {
    fn default() -> Self {
        Self { entry: None }
    }
}

impl<K: Eq, V> RenderCache<K, V> {
    pub(super) fn get_or_insert_with(&mut self, key: K, build: impl FnOnce() -> V) -> &V {
        if self
            .entry
            .as_ref()
            .is_some_and(|(cached, _)| *cached != key)
        {
            self.clear();
        }
        &self.entry.get_or_insert_with(|| (key, build())).1
    }

    pub(super) fn clear(&mut self) {
        self.entry = None;
    }
}
