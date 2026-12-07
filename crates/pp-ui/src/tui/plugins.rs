//! Interactive 4-tab `/plugins` manager panel (`Discover`, `Installed`, `Marketplaces`, `Errors`).

use std::collections::BTreeSet;
use std::path::PathBuf;

use pp_config::plugins::{LoadedPlugin, MarketplacePlugin, PluginDiagnostic};
use ratatui::layout::Rect;

mod input;
mod render;
mod state;
#[cfg(test)]
mod tests;

use state::{MarketplaceInfo, Modal};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::tui) enum Tab {
    Discover,
    Installed,
    Marketplaces,
    Errors,
}

impl Tab {
    pub(super) const ALL: [Self; 4] = [
        Self::Discover,
        Self::Installed,
        Self::Marketplaces,
        Self::Errors,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Discover => "Discover",
            Self::Installed => "Installed",
            Self::Marketplaces => "Marketplaces",
            Self::Errors => "Errors",
        }
    }
}

impl From<crate::commands::PluginTabArg> for Tab {
    fn from(arg: crate::commands::PluginTabArg) -> Self {
        match arg {
            crate::commands::PluginTabArg::Discover => Self::Discover,
            crate::commands::PluginTabArg::Installed => Self::Installed,
            crate::commands::PluginTabArg::Marketplaces => Self::Marketplaces,
            crate::commands::PluginTabArg::Errors => Self::Errors,
        }
    }
}

pub(super) enum Action {
    None,
    Close,
    Toggle { name: String, enabled: bool },
    PrepareInstall { targets: Vec<String> },
    CommitInstall { batch_id: u64 },
    CancelInstall { batch_id: u64 },
    UpdatePlugin { name: String },
    UninstallPlugin { name: String },
    MarketplaceAdd { spec: String },
    MarketplaceUpdate { name: Option<String> },
    MarketplaceAutoUpdate { name: String, enabled: bool },
    MarketplaceRemove { name: String },
    SyncOfficial { force: bool },
    Reload,
}

pub(super) struct Panel {
    tab: Tab,
    loaded: Vec<LoadedPlugin>,
    marketplace_plugins: Vec<MarketplacePlugin>,
    marketplaces: Vec<MarketplaceInfo>,
    diagnostics: Vec<PluginDiagnostic>,
    plugins_dir: PathBuf,
    needs_official_bootstrap: bool,

    discover_query: String,
    installed_query: String,
    searching: bool,
    marketplace_filter: Option<String>,
    selected_discover: BTreeSet<String>,

    discover_matches: Vec<usize>,
    discover_selected: usize,
    discover_scroll: usize,

    installed_matches: Vec<usize>,
    installed_selected: usize,
    installed_scroll: usize,

    marketplaces_selected: usize,
    marketplaces_scroll: usize,
    errors_scroll: usize,

    modal: Option<Modal>,
    area: Rect,
    list_area: Rect,
    search_area: Rect,
    tab_slots: Vec<(Rect, Tab)>,
    filter_slots: Vec<(Rect, Option<String>)>,

    pub(super) busy: bool,
    error: Option<String>,
}

impl Panel {
    fn empty() -> Self {
        Self {
            tab: Tab::Discover,
            loaded: Vec::new(),
            marketplace_plugins: Vec::new(),
            marketplaces: Vec::new(),
            diagnostics: Vec::new(),
            plugins_dir: PathBuf::new(),
            needs_official_bootstrap: false,
            discover_query: String::new(),
            installed_query: String::new(),
            searching: false,
            marketplace_filter: None,
            selected_discover: BTreeSet::new(),
            discover_matches: Vec::new(),
            discover_selected: 0,
            discover_scroll: 0,
            installed_matches: Vec::new(),
            installed_selected: 0,
            installed_scroll: 0,
            marketplaces_selected: 0,
            marketplaces_scroll: 0,
            errors_scroll: 0,
            modal: None,
            area: Rect::default(),
            list_area: Rect::default(),
            search_area: Rect::default(),
            tab_slots: Vec::new(),
            filter_slots: Vec::new(),
            busy: false,
            error: None,
        }
    }

    pub(super) fn set_error(&mut self, message: String) {
        self.busy = false;
        self.error = Some(pp_core::text::display_text(&message).into_owned());
    }
}
