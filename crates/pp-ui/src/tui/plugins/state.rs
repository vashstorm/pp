use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::path::PathBuf;

use pp_config::plugins::{LoadedPlugin, MarketplacePlugin, PluginOrigin, PluginRegistry};

use super::Tab;
use crate::tui::worker_bridge::PreparedPluginItem;

#[derive(Clone, Debug)]
pub(super) struct MarketplaceInfo {
    pub name: String,
    pub source: String,
    pub description: Option<String>,
    pub owner: Option<String>,
    pub path: PathBuf,
    pub auto_update: bool,
    pub updated_at_ms: u64,
    pub last_error: Option<String>,
    pub plugin_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConfirmKind {
    UninstallPlugin,
    RemoveMarketplace,
}

#[derive(Clone, Debug)]
pub(super) enum Modal {
    DiscoverDetail {
        target: String,
        action_idx: usize,
    },
    InstalledDetail {
        name: String,
        action_idx: usize,
    },
    MarketplaceDetail {
        name: String,
        action_idx: usize,
    },
    ConfirmInstall {
        batch_id: u64,
        items: Vec<PreparedPluginItem>,
        failed: Vec<(String, String)>,
        scroll: u16,
    },
    ConfirmAction {
        kind: ConfirmKind,
        target: String,
    },
    AddMarketplace {
        input: String,
    },
}

pub(super) fn marketplace_plugin_key(entry: &MarketplacePlugin) -> String {
    format!("{}@{}", entry.name, entry.marketplace)
}

pub(super) fn matches_query(haystack: &[Option<&str>], query: &str) -> bool {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    haystack.iter().flatten().any(|text| {
        let lower = text.to_ascii_lowercase();
        q.split_whitespace().all(|part| lower.contains(part))
    })
}

pub(super) fn sort_discover_indices(items: &[MarketplacePlugin], indices: &mut [usize]) {
    indices.sort_by(|&a, &b| {
        let left = &items[a];
        let right = &items[b];
        match (left.install_count, right.install_count) {
            (Some(lc), Some(rc)) => rc.cmp(&lc),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
        .then_with(|| left.name.cmp(&right.name))
        .then_with(|| left.marketplace.cmp(&right.marketplace))
    });
}

impl super::Panel {
    pub(in crate::tui) fn list(registry: &PluginRegistry) -> Self {
        let mut panel = Self::empty();
        panel.apply_snapshot(registry);
        panel
    }

    pub(in crate::tui) fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.searching = false;
        self.modal = None;
        self.error = None;
    }

    pub(in crate::tui) fn apply_snapshot(&mut self, registry: &PluginRegistry) {
        let prev_discover = self.current_discover_item().map(marketplace_plugin_key);
        let prev_installed = self.current_installed_item().map(|p| p.name.clone());
        let prev_mkt_idx = self.marketplaces_selected;

        self.loaded = registry.entries().to_vec();
        self.marketplace_plugins = registry.marketplace_plugins().to_vec();

        let mut marketplaces: Vec<MarketplaceInfo> = registry
            .marketplaces()
            .values()
            .map(|record| {
                let plugin_count = self
                    .marketplace_plugins
                    .iter()
                    .filter(|entry| entry.marketplace == record.name)
                    .count();
                MarketplaceInfo {
                    name: record.name.clone(),
                    source: record.source.clone(),
                    description: record.description.clone(),
                    owner: record.owner.clone(),
                    path: record.path.clone(),
                    auto_update: record.auto_update,
                    updated_at_ms: record.updated_at_ms,
                    last_error: record.last_error.clone(),
                    plugin_count,
                }
            })
            .collect();
        marketplaces.sort_by(|a, b| a.name.cmp(&b.name));
        self.marketplaces = marketplaces;
        self.diagnostics = registry.structured_diagnostics().to_vec();
        self.plugins_dir = registry.plugins_dir().to_path_buf();
        self.needs_official_bootstrap = registry.needs_official_bootstrap();

        if let Some(filter) = &self.marketplace_filter
            && !self.marketplaces.iter().any(|m| m.name == *filter)
        {
            self.marketplace_filter = None;
        }

        let valid_targets: BTreeSet<String> = self
            .marketplace_plugins
            .iter()
            .filter(|entry| !entry.installed && entry.unsupported_reason.is_none())
            .map(marketplace_plugin_key)
            .collect();
        self.selected_discover
            .retain(|key| valid_targets.contains(key));

        self.refresh_discover_matches(prev_discover.as_deref());
        self.refresh_installed_matches(prev_installed.as_deref());

        let mkt_rows = self.marketplaces.len() + 1;
        self.marketplaces_selected = prev_mkt_idx.min(mkt_rows.saturating_sub(1));
        self.errors_scroll = self
            .errors_scroll
            .min(self.diagnostics.len().saturating_sub(1));

        if matches!(
            self.modal,
            Some(
                Modal::ConfirmInstall { .. }
                    | Modal::ConfirmAction { .. }
                    | Modal::AddMarketplace { .. }
            )
        ) {
            self.modal = None;
        }
        self.busy = false;
        self.error = None;
    }

    pub(in crate::tui) fn open_confirm_install(
        &mut self,
        batch_id: u64,
        items: Vec<PreparedPluginItem>,
        failed: Vec<(String, String)>,
    ) {
        self.busy = false;
        if items.is_empty() {
            let summary = failed
                .into_iter()
                .map(|(target, err)| format!("{target}: {err}"))
                .collect::<Vec<_>>()
                .join("; ");
            self.set_error(if summary.is_empty() {
                "No plugins staged for installation.".to_owned()
            } else {
                summary
            });
            return;
        }
        self.error = None;
        self.modal = Some(Modal::ConfirmInstall {
            batch_id,
            items,
            failed,
            scroll: 0,
        });
    }

    pub(in crate::tui) fn pending_install_batch_id(&self) -> Option<u64> {
        match &self.modal {
            Some(Modal::ConfirmInstall { batch_id, .. }) => Some(*batch_id),
            _ => None,
        }
    }

    pub(super) fn refresh_discover_matches(&mut self, preserve_key: Option<&str>) {
        let query = self.discover_query.trim().to_owned();
        let mut matches: Vec<usize> = self
            .marketplace_plugins
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                self.marketplace_filter
                    .as_deref()
                    .is_none_or(|mkt| entry.marketplace == mkt)
                    && (query.is_empty() || {
                        let tags_joined = entry.tags.join(" ");
                        matches_query(
                            &[
                                Some(entry.name.as_str()),
                                entry.display_name.as_deref(),
                                entry.description.as_deref(),
                                entry.category.as_deref(),
                                entry.author.as_deref(),
                                Some(entry.marketplace.as_str()),
                                (!tags_joined.is_empty()).then_some(tags_joined.as_str()),
                            ],
                            &query,
                        )
                    })
            })
            .map(|(idx, _)| idx)
            .collect();
        sort_discover_indices(&self.marketplace_plugins, &mut matches);
        self.discover_matches = matches;
        self.discover_selected = preserve_key
            .and_then(|key| {
                self.discover_matches
                    .iter()
                    .position(|&idx| marketplace_plugin_key(&self.marketplace_plugins[idx]) == key)
            })
            .unwrap_or_else(|| {
                self.discover_selected
                    .min(self.discover_matches.len().saturating_sub(1))
            });
        if self.discover_matches.is_empty() {
            self.discover_scroll = 0;
        }
    }

    pub(super) fn refresh_installed_matches(&mut self, preserve_name: Option<&str>) {
        let query = self.installed_query.trim().to_owned();
        self.installed_matches = self
            .loaded
            .iter()
            .enumerate()
            .filter(|(_, plugin)| {
                query.is_empty()
                    || matches_query(
                        &[
                            Some(plugin.name.as_str()),
                            plugin.display_name.as_deref(),
                            plugin.description.as_deref(),
                            plugin.marketplace.as_deref(),
                            plugin.author.as_deref(),
                        ],
                        &query,
                    )
            })
            .map(|(idx, _)| idx)
            .collect();
        self.installed_selected = preserve_name
            .and_then(|name| {
                self.installed_matches
                    .iter()
                    .position(|&idx| self.loaded[idx].name == name)
            })
            .unwrap_or_else(|| {
                self.installed_selected
                    .min(self.installed_matches.len().saturating_sub(1))
            });
        if self.installed_matches.is_empty() {
            self.installed_scroll = 0;
        }
    }

    pub(super) fn current_discover_item(&self) -> Option<&MarketplacePlugin> {
        self.discover_matches
            .get(self.discover_selected)
            .and_then(|&idx| self.marketplace_plugins.get(idx))
    }

    pub(super) fn current_installed_item(&self) -> Option<&LoadedPlugin> {
        self.installed_matches
            .get(self.installed_selected)
            .and_then(|&idx| self.loaded.get(idx))
    }

    pub(super) fn current_marketplace(&self) -> Option<&MarketplaceInfo> {
        if self.marketplaces_selected == 0 {
            None
        } else {
            self.marketplaces.get(self.marketplaces_selected - 1)
        }
    }

    pub(super) fn discover_count_for_marketplace(&self, marketplace: Option<&str>) -> usize {
        let query = self.discover_query.trim();
        self.marketplace_plugins
            .iter()
            .filter(|entry| {
                marketplace.is_none_or(|mkt| entry.marketplace == mkt)
                    && (query.is_empty() || {
                        let tags_joined = entry.tags.join(" ");
                        matches_query(
                            &[
                                Some(entry.name.as_str()),
                                entry.display_name.as_deref(),
                                entry.description.as_deref(),
                                entry.category.as_deref(),
                                entry.author.as_deref(),
                                Some(entry.marketplace.as_str()),
                                (!tags_joined.is_empty()).then_some(tags_joined.as_str()),
                            ],
                            query,
                        )
                    })
            })
            .count()
    }

    pub(super) fn cycle_marketplace_filter(&mut self) {
        if self.marketplaces.is_empty() {
            self.marketplace_filter = None;
            return;
        }
        let next = match &self.marketplace_filter {
            None => Some(self.marketplaces[0].name.clone()),
            Some(current) => {
                let pos = self.marketplaces.iter().position(|m| m.name == *current);
                match pos {
                    Some(idx) if idx + 1 < self.marketplaces.len() => {
                        Some(self.marketplaces[idx + 1].name.clone())
                    }
                    _ => None,
                }
            }
        };
        self.marketplace_filter = next;
        self.discover_selected = 0;
        self.discover_scroll = 0;
        self.refresh_discover_matches(None);
    }

    pub(super) fn set_marketplace_filter(&mut self, name: Option<String>) {
        self.marketplace_filter = name;
        self.discover_selected = 0;
        self.discover_scroll = 0;
        self.refresh_discover_matches(None);
    }

    pub(super) fn installed_detail_actions(&self, plugin: &LoadedPlugin) -> Vec<&'static str> {
        let mut actions = vec![if plugin.enabled {
            "Disable plugin"
        } else {
            "Enable plugin"
        }];
        if plugin.origin == PluginOrigin::Installed {
            actions.push("Update plugin");
            actions.push("Uninstall plugin");
        }
        actions.push("Back");
        actions
    }

    pub(super) fn marketplace_detail_actions(&self, mkt: &MarketplaceInfo) -> Vec<&'static str> {
        vec![
            "Browse in Discover",
            "Update marketplace",
            if mkt.auto_update {
                "Disable auto-update"
            } else {
                "Enable auto-update"
            },
            "Remove marketplace",
            "Back",
        ]
    }
}
