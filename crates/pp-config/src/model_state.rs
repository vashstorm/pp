//! The single in-process authority for model resolution: `a` (manual override, memory only) takes precedence over `b` (configuration default).
//!
//! `main::run` builds the single instance as `Arc<ModelState>` (or installs it lazily through [`SharedModels`]) and injects it explicitly into
//! `Bootstrap`, `Agent` and the UI; no global statics are used.
//!
//! Constraints:
//! - `a` is never written to disk and is dropped when the process exits; a restart falls back to `b`.
//! - Readers (`resolve`/`catalog_snapshot`/`revision`) only copy the result under the read lock and never do I/O while holding it.
//! - Write entry points (`set_override`/`clear_override`/`set_default`/`set_role`/`reload_models`)
//!   validate and run the `agent.db` transaction outside the lock, then publish under a short write lock; a single writer must call them
//!   serially (the `model_control::Service` thread or the CLI main thread).
//! - Invariants: `resolve() == a.unwrap_or(b)`; `a.is_some() ⇒ a != b`;
//!   while `a.is_none()`, `resolve()` follows `b`.

use std::{
    path::Path,
    sync::{Arc, Mutex, RwLock},
};

use anyhow::{Result, ensure};
use pp_core::model::{ModelSource, ThinkLevel};

use crate::config::{ModelCatalog, ModelRole, ModelRoles, RoleAssignment};

/// Complete snapshot of one model selection: the full configuration reference plus the resolved effort level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub reference: String,
    pub effort: ThinkLevel,
}

struct Inner {
    catalog: ModelCatalog,
    /// `a`: manual override; memory only.
    override_selection: Option<Selection>,
    revision: u64,
}

pub struct ModelState {
    // Serialize catalog replacement with preference saves without blocking snapshot readers on I/O.
    catalog_update: Mutex<()>,
    inner: RwLock<Inner>,
}

impl ModelState {
    pub fn from_catalog(catalog: ModelCatalog) -> Self {
        Self {
            catalog_update: Mutex::new(()),
            inner: RwLock::new(Inner {
                catalog,
                override_selection: None,
                revision: 0,
            }),
        }
    }

    pub fn shared(catalog: ModelCatalog) -> Arc<Self> {
        Arc::new(Self::from_catalog(catalog))
    }

    pub fn load(settings_path: &Path, models_path: &Path) -> Result<Arc<Self>> {
        Ok(Self::shared(ModelCatalog::from_files(
            settings_path,
            models_path,
        )?))
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(|error| error.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Inner> {
        self.inner
            .write()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub fn revision(&self) -> u64 {
        self.read().revision
    }

    /// Configuration snapshot; callers refresh it at request boundaries instead of cloning per request.
    pub fn catalog_snapshot(&self) -> ModelCatalog {
        self.read().catalog.clone()
    }

    pub(crate) fn agent_store(&self) -> Arc<Mutex<crate::agent_store::AgentStore>> {
        Arc::clone(&self.read().catalog.agent_store)
    }

    pub fn model_roles(&self) -> ModelRoles {
        self.read().catalog.model_roles().clone()
    }

    pub fn default_think_level(&self) -> ThinkLevel {
        self.read().catalog.default_think_level()
    }

    pub fn favorite_models(&self) -> Vec<String> {
        self.read().catalog.favorite_models().to_vec()
    }

    /// `b`: configuration default (enabled DEFAULT role → `preferences.default_model` → first available model).
    pub fn default_selection(&self) -> Result<Selection> {
        Self::default_selection_of(&self.read().catalog)
    }

    fn default_selection_of(catalog: &ModelCatalog) -> Result<Selection> {
        let reference = catalog.default_reference().to_owned();
        let config = catalog.resolve(&reference)?;
        let effort = catalog
            .model_roles()
            .get(&ModelRole::Default)
            .filter(|assignment| {
                assignment.enabled
                    && assignment.model == reference
                    && config.thinking.supports(assignment.effort)
            })
            .map(|assignment| assignment.effort)
            .unwrap_or_else(|| {
                config
                    .thinking
                    .effective_default(catalog.default_think_level())
            });
        Ok(Selection { reference, effort })
    }

    /// `a`: manual override; `None` means following the configuration default.
    pub fn override_selection(&self) -> Option<Selection> {
        self.read().override_selection.clone()
    }

    pub fn source(&self) -> ModelSource {
        if self.read().override_selection.is_some() {
            ModelSource::Override
        } else {
            ModelSource::Default
        }
    }

    /// The single resolution exit: `a.unwrap_or(b)`; returns an error when the model is unavailable instead of silently degrading.
    pub fn resolve(&self) -> Result<Selection> {
        let inner = self.read();
        if let Some(selection) = &inner.override_selection {
            let config = inner.catalog.resolve(&selection.reference)?;
            ensure!(
                config.thinking.supports(selection.effort),
                "override thinking level is not supported by the selected model"
            );
            return Ok(selection.clone());
        }
        Self::default_selection_of(&inner.catalog)
    }

    /// Resolves a switch into a full selection, reusing the existing target-effort policy:
    /// the model's explicit `defaultLevel` first → keep the current level (when the target model supports it) → that model's effective default level.
    pub fn resolve_reference(
        &self,
        reference: &str,
        current: Option<ThinkLevel>,
    ) -> Result<Selection> {
        let inner = self.read();
        let config = inner.catalog.resolve(reference)?;
        let effort = config.thinking.explicit_default().unwrap_or_else(|| {
            current
                .filter(|level| config.thinking.supports(*level))
                .unwrap_or_else(|| {
                    config
                        .thinking
                        .effective_default(inner.catalog.default_think_level())
                })
        });
        Ok(Selection {
            reference: reference.to_owned(),
            effort,
        })
    }

    /// Writes `a`; an override identical to `b` is not recorded. Returns whether an override was recorded.
    pub fn set_override(&self, selection: Selection) -> Result<bool> {
        {
            let inner = self.read();
            let config = inner.catalog.resolve(&selection.reference)?;
            ensure!(
                config.thinking.supports(selection.effort),
                "model {} does not support effort {}; options: {}",
                selection.reference,
                selection.effort.as_str(),
                config
                    .thinking
                    .levels()
                    .map(ThinkLevel::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            if Self::default_selection_of(&inner.catalog).is_ok_and(|default| default == selection)
            {
                drop(inner);
                self.clear_override()?;
                return Ok(false);
            }
        }
        let mut inner = self.write();
        inner.override_selection = Some(selection);
        inner.revision += 1;
        Ok(true)
    }

    /// Clears `a` (back to `b`). Returns whether an override was actually cleared.
    pub fn clear_override(&self) -> Result<bool> {
        let mut inner = self.write();
        let changed = inner.override_selection.take().is_some();
        if changed {
            inner.revision += 1;
        }
        Ok(changed)
    }

    /// Manual effort level: changes only the in-memory override level, never writes the configuration file.
    pub fn set_override_effort(&self, effort: ThinkLevel) -> Result<()> {
        let mut inner = self.write();
        let Some(selection) = inner.override_selection.clone() else {
            return Ok(());
        };
        let config = inner.catalog.resolve(&selection.reference)?;
        ensure!(
            config.thinking.supports(effort),
            "thinking level is not supported by the current model"
        );
        if selection.effort != effort {
            inner.override_selection = Some(Selection {
                reference: selection.reference,
                effort,
            });
            Self::reconcile_override(&mut inner);
            inner.revision += 1;
        }
        Ok(())
    }

    /// Saves the global default model (writes `b`, persists to `agent.db`).
    pub fn set_default(&self, reference: &str) -> Result<()> {
        self.mutate(|catalog| catalog.save_default_model(reference))
    }

    /// Saves the global default effort level (writes `b`).
    pub fn save_default_think_level(&self, level: ThinkLevel) -> Result<()> {
        self.mutate(|catalog| catalog.save_default_think_level(level))
    }

    /// Saves a role configuration; the DEFAULT role is `b`.
    pub fn set_role(
        &self,
        role: ModelRole,
        assignment: Option<RoleAssignment>,
    ) -> Result<ModelRoles> {
        self.mutate(|catalog| catalog.save_model_role(role, assignment))?;
        Ok(self.model_roles())
    }

    pub fn toggle_favorite_model(&self, reference: &str) -> Result<Vec<String>> {
        self.mutate(|catalog| catalog.toggle_favorite_model(reference).map(|_| ()))?;
        Ok(self.favorite_models())
    }

    pub fn reload_models(&self) -> Result<()> {
        self.mutate(ModelCatalog::reload_models)
    }

    pub fn model_usage(&self) -> Result<std::collections::BTreeMap<String, u64>> {
        self.read().catalog.model_usage()
    }

    /// Write entry point: validate/persist outside the lock, and only swap the snapshot and bump the revision inside it.
    fn mutate(&self, update: impl FnOnce(&mut ModelCatalog) -> Result<()>) -> Result<()> {
        let _update = self
            .catalog_update
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut next = self.catalog_snapshot();
        update(&mut next)?;
        let mut inner = self.write();
        inner.catalog = next;
        inner.revision += 1;
        Self::reconcile_override(&mut inner);
        Ok(())
    }

    /// Fixes `a` up after the catalog or defaults change: the override is dropped when the model is unavailable or matches `b`.
    fn reconcile_override(inner: &mut Inner) {
        let Some(selection) = inner.override_selection.clone() else {
            return;
        };
        let available = inner
            .catalog
            .resolve(&selection.reference)
            .is_ok_and(|config| config.thinking.supports(selection.effort));
        let duplicates_default =
            Self::default_selection_of(&inner.catalog).is_ok_and(|default| default == selection);
        if !available || duplicates_default {
            inner.override_selection = None;
        }
    }
}

/// Install slot for the single in-process model state: reused once loading succeeds, so rebuilding the Agent during auth/login never loses `a`.
#[derive(Clone, Default)]
pub struct SharedModels {
    slot: Arc<RwLock<Option<Arc<ModelState>>>>,
}

impl SharedModels {
    pub fn install(&self, state: Arc<ModelState>) {
        *self.slot.write().unwrap_or_else(|error| error.into_inner()) = Some(state);
    }

    pub fn current(&self) -> Option<Arc<ModelState>> {
        self.slot
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Reuses the installed state; otherwise loads and installs it. A failed load installs nothing and callers may retry.
    pub fn get_or_load(&self, settings_path: &Path, models_path: &Path) -> Result<Arc<ModelState>> {
        if let Some(state) = self.current() {
            return Ok(state);
        }
        let state = ModelState::load(settings_path, models_path)?;
        let mut slot = self.slot.write().unwrap_or_else(|error| error.into_inner());
        Ok(slot.get_or_insert(state).clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, Arc<ModelState>) {
        let dir = tempfile::tempdir().unwrap();
        write_models(&dir);
        fs::write(
            dir.path().join("settings.yml"),
            "default_model: fixture/one\nedit: replace\n",
        )
        .unwrap();
        let catalog = ModelCatalog::from_files(
            &dir.path().join("settings.yml"),
            &dir.path().join("models.yml"),
        )
        .unwrap();
        (dir, ModelState::shared(catalog))
    }

    fn write_models(dir: &tempfile::TempDir) {
        fs::write(
            dir.path().join("models.yml"),
            r#"providers:
  fixture:
    api_key: fixture-key
    models:
      one: {model: one}
      two: {model: two, thinking: {efforts: [low, high], defaultLevel: low}}
"#,
        )
        .unwrap();
    }

    fn selection(reference: &str, effort: ThinkLevel) -> Selection {
        Selection {
            reference: reference.into(),
            effort,
        }
    }

    #[test]
    fn override_clears_whenever_it_matches_the_configuration_default() {
        {
            let (_dir, state) = fixture();
            assert_eq!(state.source(), ModelSource::Default);
            assert_eq!(
                state.resolve().unwrap(),
                selection("fixture/one", ThinkLevel::None)
            );

            let two = state
                .resolve_reference("fixture/two", None)
                .expect("resolution succeeds");
            assert_eq!(two, selection("fixture/two", ThinkLevel::Low));
            assert!(state.set_override(two.clone()).unwrap());
            assert_eq!(state.source(), ModelSource::Override);
            assert_eq!(state.resolve().unwrap(), two);

            // An override identical to the configuration default is not recorded.
            assert!(
                !state
                    .set_override(selection("fixture/one", ThinkLevel::None))
                    .unwrap()
            );
            assert_eq!(state.source(), ModelSource::Default);
            assert_eq!(state.override_selection(), None);
            assert_eq!(
                state.resolve().unwrap(),
                selection("fixture/one", ThinkLevel::None)
            );
        }

        {
            let (_dir, state) = fixture();
            assert!(
                state
                    .set_override(selection("fixture/two", ThinkLevel::Low))
                    .unwrap()
            );
            // The new default differs from the override: the override survives and keeps applying.
            state.set_default("fixture/one").unwrap();
            assert_eq!(state.source(), ModelSource::Override);
            assert_eq!(
                state.resolve().unwrap(),
                selection("fixture/two", ThinkLevel::Low)
            );

            // The new default equals the override: the override is cleared and the source falls back to the configuration default.
            state.set_default("fixture/two").unwrap();
            assert_eq!(state.source(), ModelSource::Default);
            assert_eq!(
                state.resolve().unwrap(),
                selection("fixture/two", ThinkLevel::Low)
            );
        }

        {
            let (_dir, state) = fixture();
            // Make the default model fixture/two, which supports multiple effort levels (default level low).
            state.set_default("fixture/two").unwrap();
            state.save_default_think_level(ThinkLevel::Low).unwrap();
            assert_eq!(state.source(), ModelSource::Default);

            // First set an override with the same model as the default but a different level, then move the level back to the default low.
            state
                .set_override(selection("fixture/two", ThinkLevel::High))
                .unwrap();
            assert_eq!(state.source(), ModelSource::Override);

            state.set_override_effort(ThinkLevel::Low).unwrap();
            assert_eq!(state.source(), ModelSource::Default);

            // No phantom override is left behind to hijack later global default changes.
            state.set_default("fixture/one").unwrap();
            assert_eq!(
                state.resolve().unwrap(),
                selection("fixture/one", ThinkLevel::Low)
            );
        }

        {
            let (_dir, state) = fixture();
            // Enabled DEFAULT role effort must override models.yml defaultLevel (fixture/two has defaultLevel: low).
            let mut role = RoleAssignment {
                enabled: true,
                model: "fixture/two".into(),
                effort: ThinkLevel::High,
                fallback: None,
            };
            state
                .set_role(ModelRole::Default, Some(role.clone()))
                .unwrap();
            assert_eq!(
                state.default_selection().unwrap(),
                selection("fixture/two", ThinkLevel::High)
            );
            assert_eq!(
                state.resolve().unwrap(),
                selection("fixture/two", ThinkLevel::High)
            );
            // An override identical to the DEFAULT role (including its explicit effort) is not recorded,
            // while an override matching models.yml defaultLevel (low != high) IS recorded.
            assert!(
                !state
                    .set_override(selection("fixture/two", ThinkLevel::High))
                    .unwrap()
            );
            assert_eq!(state.source(), ModelSource::Default);
            assert!(
                state
                    .set_override(selection("fixture/two", ThinkLevel::Low))
                    .unwrap()
            );
            assert_eq!(state.source(), ModelSource::Override);

            // Disabling DEFAULT role falls back to preferences.default_model (fixture/one) / effective_default.
            role.enabled = false;
            state.set_role(ModelRole::Default, Some(role)).unwrap();
            assert_eq!(
                state.default_selection().unwrap(),
                selection("fixture/one", ThinkLevel::None)
            );
        }
    }

    #[test]
    fn reload_models_drops_unavailable_override_and_keeps_snapshot_on_failure() {
        {
            let (dir, state) = fixture();
            assert!(
                state
                    .set_override(selection("fixture/two", ThinkLevel::Low))
                    .unwrap()
            );
            fs::write(
                dir.path().join("models.yml"),
                r#"providers:
  fixture:
    api_key: fixture-key
    models:
      one: {model: one}
"#,
            )
            .unwrap();
            state.reload_models().unwrap();
            assert_eq!(state.override_selection(), None);
            assert_eq!(
                state.resolve().unwrap(),
                selection("fixture/one", ThinkLevel::None)
            );
        }

        {
            let (dir, state) = fixture();
            assert!(
                state
                    .set_override(selection("fixture/two", ThinkLevel::Low))
                    .unwrap()
            );
            fs::write(dir.path().join("models.yml"), "providers: []\n").unwrap();
            assert!(state.reload_models().is_err());
            // A failure leaves the in-memory snapshot untouched: the override keeps applying and is never silently replaced.
            assert_eq!(
                state.resolve().unwrap(),
                selection("fixture/two", ThinkLevel::Low)
            );
            assert_eq!(state.source(), ModelSource::Override);
        }
    }

    #[test]
    fn revision_tracks_writes_and_is_shared() {
        let (_dir, state) = fixture();
        let clone = Arc::clone(&state);
        let start = state.revision();
        assert!(
            clone
                .set_override(selection("fixture/two", ThinkLevel::High))
                .unwrap()
        );
        assert_eq!(state.revision(), start + 1);
        clone.set_override_effort(ThinkLevel::Low).unwrap();
        assert_eq!(state.revision(), start + 2);
        clone.clear_override().unwrap();
        assert_eq!(state.revision(), start + 3);
        // No change means no revision bump.
        clone.clear_override().unwrap();
        assert_eq!(state.revision(), start + 3);
    }

    #[test]
    fn concurrent_readers_observe_consistent_snapshots() {
        let (_dir, state) = fixture();
        let writer = Arc::clone(&state);
        // The writer only alternates between two candidates: the override fixture/two@low, or the configuration default fixture/one@none.
        let overridden = selection("fixture/two", ThinkLevel::Low);
        let default = selection("fixture/one", ThinkLevel::None);
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let state = Arc::clone(&state);
                let (overridden, default) = (overridden.clone(), default.clone());
                std::thread::spawn(move || {
                    for _ in 0..64 {
                        let resolved = state.resolve().unwrap();
                        assert!(
                            resolved == overridden || resolved == default,
                            "{resolved:?} is not a candidate snapshot published by the writer"
                        );
                        // An override only writes `a`; the catalog snapshot `b` always points at the configuration default.
                        assert_eq!(state.catalog_snapshot().default_reference(), "fixture/one");
                    }
                })
            })
            .collect();
        for _ in 0..16 {
            writer.set_override(overridden.clone()).unwrap();
            writer.clear_override().unwrap();
        }
        for worker in workers {
            worker.join().unwrap();
        }
    }

    #[test]
    fn shared_models_install_once_and_reuse_state() {
        let (dir, state) = fixture();
        let shared = SharedModels::default();
        assert!(shared.current().is_none());
        let installed = shared
            .get_or_load(
                &dir.path().join("settings.yml"),
                &dir.path().join("models.yml"),
            )
            .unwrap();
        installed
            .set_override(selection("fixture/two", ThinkLevel::Low))
            .unwrap();
        let again = shared
            .get_or_load(
                &dir.path().join("settings.yml"),
                &dir.path().join("models.yml"),
            )
            .unwrap();
        assert!(Arc::ptr_eq(&installed, &again));
        assert_eq!(
            again.resolve().unwrap(),
            selection("fixture/two", ThinkLevel::Low)
        );
        shared.install(Arc::clone(&state));
        assert!(Arc::ptr_eq(&shared.current().unwrap(), &state));
    }
}
