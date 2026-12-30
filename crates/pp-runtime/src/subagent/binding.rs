//! `Binding` construction, model/role binding and directory access.

use anyhow::{Result, ensure};
use pp_config::config::{ModelRole, ModelRoles};
use pp_core::model::ThinkLevel;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64},
    },
};

use super::catalog::{self, Definition};
use super::worker::ConcurrencyPool;
use super::{Binding, Disk, Factory, Inner, McpTools, RootOptions, State, Validator, lock, now};

impl Binding {
    pub(crate) fn root(
        options: RootOptions,
        factory: Arc<Factory>,
        validate: Arc<Validator>,
    ) -> Result<Self> {
        let RootOptions {
            dir,
            user,
            cwd,
            model,
            thinking,
            settings,
            plan_mode,
        } = options;
        ensure!(
            settings.max_concurrency <= 32,
            "task.max_concurrency must be in 0..=32"
        );
        ensure!(
            settings.max_recursion_depth <= 8,
            "task.max_recursion_depth must not exceed 8"
        );
        if let Some(tokens) = settings.token_budget {
            ensure!(tokens > 0, "task.token_budget must be greater than zero");
        }
        if let Some(usd) = settings.cost_budget_usd {
            ensure!(
                usd.is_finite() && usd > 0.0,
                "task.cost_budget_usd must be positive and finite"
            );
        }
        let mut disk: Disk = if dir
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("pending-"))
        {
            Disk::default()
        } else {
            match fs::read(dir.join("registry.json")) {
                Ok(bytes) => serde_json::from_slice(&bytes)?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Disk::default(),
                Err(error) => return Err(error.into()),
            }
        };
        ensure!(disk.version <= 1, "unrecognized subagent storage version");
        disk.version = 1;
        for agent in disk.agents.values_mut() {
            if agent.status != "aborted" {
                agent.status = "parked".into();
            }
        }
        for run in disk.runs.values_mut() {
            ensure!(
                matches!(
                    run.status.as_str(),
                    "queued" | "running" | "completed" | "failed" | "cancelled" | "interrupted"
                ),
                "unknown subagent task status"
            );
            if matches!(run.status.as_str(), "queued" | "running") {
                match fs::read(dir.join(format!("{}.result.json", run.id))) {
                    Ok(bytes) => {
                        let result: Value = serde_json::from_slice(&bytes)?;
                        ensure!(result["ok"].is_boolean(), "invalid subagent result file");
                        run.status = if result["cancelled"] == true {
                            "cancelled"
                        } else if result["ok"] == true {
                            "completed"
                        } else {
                            "failed"
                        }
                        .into();
                        run.result = Some(result);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        run.status = "interrupted".into();
                        run.result = Some(
                            json!({"ok":false,"error":"Process interrupted; explicit follow-up required to continue, tools will not be replayed."}),
                        );
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            ensure!(
                matches!(run.status.as_str(), "queued" | "running") || run.result.is_some(),
                "terminal subagent task missing result"
            );
        }
        let inner = Arc::new(Inner {
            revision: AtomicU64::new(1),
            appends: Mutex::new(BTreeMap::new()),
            observe_errors: Mutex::new(BTreeMap::new()),
            lsp_cleanup: Mutex::new(Vec::new()),
            cleanup_errors: Mutex::new(Vec::new()),
            output_previews: Mutex::new(BTreeMap::new()),
            shell_previews: Mutex::new(BTreeMap::new()),
            model_progress: Mutex::new(BTreeMap::new()),
            runtime_models: Mutex::new(None),
            model_roles: Mutex::new(Default::default()),
            accounting: Mutex::default(),
            state: Mutex::new(State {
                disk,
                live: BTreeMap::new(),
                workers: 0,
                retiring: Default::default(),
                stopping: false,
            }),
            stopping: AtomicBool::new(false),
            changed: Condvar::new(),
            semaphore: Arc::new(ConcurrencyPool::new(settings.max_concurrency)),
            settings,
            dir: Mutex::new(dir),
            user,
            plugin_agent_sources: Mutex::new(Vec::new()),
            custom_roles_cache: Mutex::new(None),
            factory: Mutex::new(Some(factory)),
            validate,
            write_lock: Mutex::new(None),
            mcp_tools: Mutex::default(),
            plan_mode,
        });
        Ok(Self {
            inner,
            owner: "Main".into(),
            depth: 0,
            spawns: vec!["*".into()],
            model,
            thinking,
            cwd,
            readonly: false,
        })
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_root(dir: &Path) -> Result<Self> {
        Self::root(
            RootOptions {
                user: dir.to_path_buf(),
                dir: dir.to_path_buf(),
                cwd: PathBuf::from("."),
                model: "fixture-model".into(),
                thinking: ThinkLevel::None,
                settings: Default::default(),
                plan_mode: false,
            },
            Arc::new(|_, _| anyhow::bail!("fixture launch disabled")),
            Arc::new(|_| Ok(())),
        )
    }

    pub(crate) fn plan_mode(&self) -> bool {
        self.inner.plan_mode
    }
    pub(crate) fn max_concurrency(&self) -> usize {
        self.inner.semaphore.limit()
    }
    pub(crate) fn set_max_concurrency(&self, max_concurrency: usize) -> Result<()> {
        ensure!(
            max_concurrency <= 32,
            "task.max_concurrency must be in 0..=32"
        );
        self.inner.semaphore.set_limit(max_concurrency);
        Ok(())
    }
    pub(crate) fn set_runtime_models(&self, binding: Option<crate::model_control::Binding>) {
        *lock(&self.inner.runtime_models) = binding;
    }
    pub(crate) fn update_model(
        &self,
        model: &str,
        thinking: ThinkLevel,
        cost: Option<pp_config::models::ModelCost>,
    ) -> Result<()> {
        let mut state = lock(&self.inner.state);
        let previous = state.disk.agents.get(&self.owner).cloned();
        if let Some(record) = state.disk.agents.get_mut(&self.owner) {
            record.spec.model = model.into();
            record.spec.thinking = thinking;
            record.spec.cost = cost;
            record.updated_ms = now();
        }
        if let Err(error) = self.inner.save(&state) {
            if let Some(previous) = previous {
                state.disk.agents.insert(self.owner.clone(), previous);
            }
            return Err(error);
        }
        Ok(())
    }
    pub(crate) fn set_model_roles(&self, roles: pp_config::config::ModelRoles) {
        *lock(&self.inner.model_roles) = roles;
    }
    pub(super) fn model_roles(&self) -> ModelRoles {
        lock(&self.inner.runtime_models)
            .as_ref()
            .and_then(|binding| binding.registry.catalog())
            .map(|catalog| catalog.subagent_roles())
            .unwrap_or_else(|| lock(&self.inner.model_roles).clone())
    }
    pub(crate) fn allow_mcp(&self, all: Vec<String>, read_only: Vec<String>) {
        *lock(&self.inner.mcp_tools) = McpTools { all, read_only };
    }
    pub(crate) fn set_write_lock(&self, serial: Arc<Mutex<()>>) {
        *lock(&self.inner.write_lock) = Some(serial);
    }
    pub(crate) fn set_accounting(&self, ledger: Option<pp_config::task_status::Ledger>) {
        if self.depth == 0 {
            *lock(&self.inner.accounting) = ledger;
        }
    }
    pub fn directory(&self) -> PathBuf {
        self.inner.directory()
    }
    pub(crate) fn bind_session(&self, dir: &Path, id: &str) {
        if self.depth == 0 {
            let state = lock(&self.inner.state);
            if state.disk.agents.is_empty() {
                *lock(&self.inner.dir) = dir.join(format!("{id}.subagents"));
            }
        }
    }
    pub(crate) fn set_plugin_agent_sources(&self, sources: Vec<(String, PathBuf, PathBuf)>) {
        *lock(&self.inner.plugin_agent_sources) = sources;
    }
    pub(super) fn custom_roles(&self) -> Vec<Definition> {
        let plugin_sources = lock(&self.inner.plugin_agent_sources).clone();
        let fingerprint =
            catalog::fingerprint_sources(&self.cwd, &self.inner.user, &plugin_sources);
        {
            let cache = lock(&self.inner.custom_roles_cache);
            if let Some(entry) = cache.as_ref()
                && entry.cwd == self.cwd
                && entry.plugin_sources == plugin_sources
                && entry.fingerprint == fingerprint
            {
                return entry.definitions.clone();
            }
        }
        let definitions = catalog::discover(
            &self.cwd,
            &self.inner.user,
            &plugin_sources,
            &self.inner.settings,
        );
        *lock(&self.inner.custom_roles_cache) = Some(super::CustomRolesCache {
            cwd: self.cwd.clone(),
            plugin_sources,
            fingerprint,
            definitions: definitions.clone(),
        });
        definitions
    }
    pub(super) fn available_roles<'a>(
        &'a self,
        roles: &'a ModelRoles,
        custom: &'a [Definition],
    ) -> impl Iterator<Item = (&'a Definition, Option<ModelRole>)> + 'a {
        catalog::task_roles()
            .filter(|(role, _)| roles.get(role).is_some_and(|assignment| assignment.enabled))
            .map(|(role, definition)| (definition, Some(role)))
            .chain(custom.iter().map(|definition| (definition, None)))
            .filter(|(definition, _)| {
                self.spawns
                    .iter()
                    .any(|name| name == "*" || name == &definition.name)
            })
    }
}
