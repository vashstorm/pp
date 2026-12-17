use super::{Handler, HookProtocol, Matcher, Runner};
use anyhow::{Result, ensure};
use pp_config::config::{CommandHook, HookEvent};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone)]
pub struct HookListing {
    pub enabled: bool,
    pub groups: Vec<HookEventGroup>,
}

#[derive(Clone)]
pub struct HookEventGroup {
    pub event: HookEvent,
    pub entries: Vec<HookEntry>,
}

#[derive(Clone)]
pub struct HookEntry {
    pub command: String,
    pub args: Option<Vec<String>>,
    pub matcher: String,
    pub plugin_name: Option<String>,
    pub native: Option<NativeHook>,
    pub enabled: bool,
}

#[derive(Clone)]
pub struct NativeHook {
    pub id: String,
    pub project: bool,
}

#[derive(Clone, Copy)]
pub(super) struct NativeSource<'a> {
    pub path: &'a Path,
    pub project: bool,
}

impl NativeSource<'_> {
    pub(super) fn identify(
        self,
        event: HookEvent,
        matcher: &Option<String>,
        hook: &CommandHook,
        occurrences: &mut BTreeMap<[u8; 32], usize>,
    ) -> Result<NativeHook> {
        // Keep overrides attached to a command when other entries move. Count exact
        // duplicates separately and avoid storing command text or arguments in settings.
        let identity = serde_json::to_vec(&(
            self.project,
            self.path.as_os_str().as_encoded_bytes(),
            event,
            matcher,
            hook,
        ))?;
        let digest = pp_core::sha256(&identity);
        let occurrence = occurrences.entry(digest).or_default();
        *occurrence += 1;
        let fingerprint: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        Ok(NativeHook {
            id: format!("{fingerprint}-{occurrence}"),
            project: self.project,
        })
    }
}

impl Handler {
    pub(super) fn enabled(&self, disabled: &BTreeSet<String>) -> bool {
        self.native
            .as_ref()
            .is_none_or(|native| !disabled.contains(&native.id))
    }
}

impl Runner {
    pub(crate) fn listing(&self, enabled: bool) -> HookListing {
        let disabled = self.disabled.read().unwrap_or_else(|err| err.into_inner());
        let groups = HookEvent::ALL
            .into_iter()
            .zip(&self.events)
            .filter(|(_, groups)| !groups.is_empty())
            .map(|(event, groups)| {
                let mut entries = Vec::new();
                for group in groups {
                    let matcher = match &group.matcher {
                        Matcher::All => "*".to_owned(),
                        Matcher::Names(names) => names.join("|"),
                        Matcher::Pattern(pattern) => pattern.as_str().to_owned(),
                    };
                    let plugin_name = match &group.protocol {
                        HookProtocol::Native => None,
                        HookProtocol::PluginHandler { plugin_name, .. } => Some(plugin_name),
                    };
                    entries.extend(group.handlers.iter().map(|handler| HookEntry {
                        command: handler.command.clone(),
                        args: handler.args.clone(),
                        matcher: matcher.clone(),
                        plugin_name: plugin_name.cloned(),
                        native: handler.native.clone(),
                        enabled: handler.enabled(&disabled),
                    }));
                }
                HookEventGroup { event, entries }
            })
            .collect();
        HookListing { enabled, groups }
    }

    pub(crate) fn set_enabled(&self, settings: &Path, id: &str, enabled: bool) -> Result<()> {
        ensure!(
            self.events
                .iter()
                .flatten()
                .flat_map(|group| &group.handlers)
                .any(|handler| handler
                    .native
                    .as_ref()
                    .is_some_and(|native| native.id == id)),
            "The selected native hook is no longer available."
        );
        let disabled = pp_config::config::set_hook_enabled(settings, id, enabled)?;
        *self.disabled.write().unwrap_or_else(|err| err.into_inner()) = disabled;
        Ok(())
    }
}
