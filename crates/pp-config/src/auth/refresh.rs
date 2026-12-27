//! Serial subscription discovery, independent of foreground requests and interactive login.
use super::{Provider, StoreLock, now, service};
use crate::agent_store::AgentStore;
use crate::model_state::SharedModels;
use anyhow::Result;
use pp_core::cancellation::{CancellationToken, check};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

const INTERVAL: u64 = 5 * 60 * 60;
const RESCAN: u64 = 5 * 60;

pub struct Worker {
    cancellation: CancellationToken,
    thread: thread::Thread,
    updates: mpsc::Receiver<()>,
}

impl Worker {
    pub fn start(dir: PathBuf, models: SharedModels) -> std::io::Result<Self> {
        Self::spawn(dir, models, |dir, provider, token| {
            service::discover_and_save(dir, provider, token, true).map(|_| ())
        })
    }

    fn spawn(
        dir: PathBuf,
        models: SharedModels,
        mut discover: impl FnMut(&Path, Provider, &CancellationToken) -> Result<()> + Send + 'static,
    ) -> std::io::Result<Self> {
        let cancellation = CancellationToken::new();
        let token = cancellation.clone();
        let (sender, updates) = mpsc::sync_channel(1);
        let handle = thread::Builder::new()
            .name("pp-model-refresh".into())
            .spawn(move || {
                let mut failures = BTreeMap::new();
                while !token.is_cancelled() {
                    let delay = refresh_due(&dir, &models, &token, &mut failures, |provider| {
                        discover(&dir, provider, &token)?;
                        // One pending event covers every committed change since the last read.
                        let _ = sender.try_send(());
                        Ok(())
                    })
                    .unwrap_or(RESCAN);
                    if !token.is_cancelled() {
                        thread::park_timeout(Duration::from_secs(delay));
                    }
                }
            })?;
        Ok(Self {
            cancellation,
            thread: handle.thread().clone(),
            updates,
        })
    }

    pub fn updated(&self) -> bool {
        self.updates.try_recv().is_ok()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancellation.cancel();
        self.thread.unpark();
    }
}

pub(super) fn due(
    db: &AgentStore,
    provider: Provider,
    generation: &str,
    time: u64,
) -> Result<bool> {
    let statuses = db.subscription_status()?;
    let status = statuses
        .get(&provider)
        .filter(|s| s.generation == generation)
        .ok_or_else(|| anyhow::anyhow!("Authorization changed; retry model discovery."))?;
    Ok(remaining(status.refreshed_at, time) == 0)
}

fn remaining(last: Option<u64>, time: u64) -> u64 {
    last.map_or(0, |last| {
        (INTERVAL + 1).saturating_sub(time.saturating_sub(last))
    })
}

fn refresh_due(
    dir: &Path,
    models: &SharedModels,
    token: &CancellationToken,
    failures: &mut BTreeMap<Provider, (String, u64)>,
    mut refresh: impl FnMut(Provider) -> Result<()>,
) -> Result<u64> {
    let path = dir.join("agent.db");
    let statuses = match models.current() {
        Some(state) => state
            .agent_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscription_status()?,
        None => AgentStore::open(&path)?.subscription_status()?,
    };
    let mut delay = RESCAN;
    let mut lock = None;
    for provider in Provider::ALL {
        check(token)?;
        let Some(status) = statuses.get(&provider).filter(|s| !s.generation.is_empty()) else {
            continue;
        };
        let generation = &status.generation;
        let time = now();
        let last_failure = failures
            .get(&provider)
            .filter(|(id, _)| id == generation)
            .map(|(_, timestamp)| *timestamp);
        let wait = remaining(status.refreshed_at.max(last_failure), time);
        if wait > 0 {
            delay = delay.min(wait);
            continue;
        }
        // Serialize jobs across pp processes without taking auth.lock during discovery.
        if lock.is_none() {
            lock = Some(StoreLock::acquire_named(
                &path,
                "models-refresh.lock",
                "model refresh",
                "invalid model directory",
                token,
            )?);
        }
        match refresh(provider) {
            Ok(()) => {
                failures.remove(&provider);
            }
            Err(_) => {
                check(token)?;
                failures.insert(provider, (generation.clone(), now()));
                tracing::warn!(
                    provider = provider.id(),
                    "Subscription model refresh failed"
                );
            }
        }
    }
    Ok(delay)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{Credential, models::Model};

    fn login(dir: &Path, provider: Provider, key: &str) {
        service::commit_login(
            dir,
            provider,
            Credential::api_key(key.into()),
            &CancellationToken::new(),
        )
        .unwrap();
    }

    fn found(id: &str) -> BTreeMap<String, Model> {
        BTreeMap::from([(
            id.into(),
            Model {
                model: id.into(),
                protocol: None,
                context_window: None,
                efforts: None,
            },
        )])
    }

    #[test]
    fn only_refresh_after_five_hours_for_the_same_authorization() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        login(dir, Provider::Glm, "fixture");
        service::discover_with(dir, Provider::Glm, &CancellationToken::new(), false, |_| {
            Ok(found("one"))
        })
        .unwrap();
        let db = AgentStore::open(&dir.join("agent.db")).unwrap();
        let catalog = db.subscription_models().unwrap();
        let entry = &catalog.providers["glm"];
        let at = entry.refreshed_at.unwrap();
        for (elapsed, expected) in [(0, false), (17_999, false), (18_000, false), (18_001, true)] {
            assert_eq!(
                due(&db, Provider::Glm, &entry.generation, at + elapsed).unwrap(),
                expected
            );
        }
        assert!(due(&db, Provider::Glm, "new-account", at).is_err());
        assert!(due(&db, Provider::Zai, "missing", at).is_err());
    }

    #[test]
    fn serial_refresh_keeps_failed_cache_and_publishes_before_next_provider_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let token = CancellationToken::new();
        let path = dir.path().join("agent.db");
        for provider in [
            Provider::Zai,
            Provider::Glm,
            Provider::CommandCode,
            Provider::GithubCopilot,
        ] {
            login(dir.path(), provider, "fixture");
        }
        for provider in [Provider::Zai, Provider::GithubCopilot] {
            service::discover_with(dir.path(), provider, &token, false, |_| Ok(found("cached")))
                .unwrap();
        }
        let mut catalog = AgentStore::open(&path)
            .unwrap()
            .subscription_models()
            .unwrap();
        catalog.providers.get_mut("zai").unwrap().refreshed_at = Some(1);
        AgentStore::open(&path)
            .unwrap()
            .save_subscription_models(catalog)
            .unwrap();
        let models = SharedModels::default();
        models
            .get_or_load(
                &dir.path().join("settings.yml"),
                &dir.path().join("models.yml"),
            )
            .unwrap();
        let (send, started) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let timeout = Duration::from_secs(5);
        let worker = Worker::spawn(dir.path().into(), models, move |dir, provider, token| {
            service::discover_with(dir, provider, token, true, |_| {
                send.send(provider)?;
                match provider {
                    Provider::Zai => anyhow::bail!("offline"),
                    Provider::Glm => Ok(found("new")),
                    Provider::CommandCode => {
                        wait.recv_timeout(timeout)?;
                        Ok(found("last"))
                    }
                    _ => panic!("unexpected request"),
                }
            })?;
            Ok(())
        })
        .unwrap();
        for expected in [Provider::Zai, Provider::Glm, Provider::CommandCode] {
            assert_eq!(started.recv_timeout(timeout).unwrap(), expected);
        }
        assert!(worker.updated());
        let catalog = AgentStore::open(&path)
            .unwrap()
            .subscription_models()
            .unwrap();
        assert_eq!(catalog.providers["zai"].refreshed_at, Some(1));
        assert!(catalog.providers["zai"].models.contains_key("cached"));
        assert!(catalog.providers["glm"].models.contains_key("new"));
        assert!(!catalog.providers.contains_key("command-code"));
        resume.send(()).unwrap();
        worker.updates.recv_timeout(timeout).unwrap();
        assert!(
            AgentStore::open(&path)
                .unwrap()
                .subscription_models()
                .unwrap()
                .providers["command-code"]
                .models
                .contains_key("last")
        );
    }

    #[test]
    fn failed_insert_rolls_back_previous_models_and_refresh_time() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let token = CancellationToken::new();
        let provider = Provider::Glm;
        let path = dir.join("agent.db");
        login(dir, provider, "fixture");
        service::discover_with(dir, provider, &token, false, |_| Ok(found("cached"))).unwrap();
        let mut catalog = AgentStore::open(&path)
            .unwrap()
            .subscription_models()
            .unwrap();
        catalog.providers.get_mut("glm").unwrap().refreshed_at = Some(1);
        AgentStore::open(&path)
            .unwrap()
            .save_subscription_models(catalog)
            .unwrap();
        let result = service::discover_with(dir, provider, &token, true, |_| {
            let mut models = found("first");
            let mut invalid = found("second");
            invalid.get_mut("second").unwrap().context_window = Some(u64::MAX);
            models.extend(invalid);
            Ok(models)
        });
        assert!(result.is_err());
        let cached = AgentStore::open(&path)
            .unwrap()
            .subscription_models()
            .unwrap();
        assert_eq!(cached.providers["glm"].refreshed_at, Some(1));
        assert!(cached.providers["glm"].models.contains_key("cached"));
    }

    #[test]
    fn background_discovery_discards_results_after_manual_refresh_or_logout() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let token = CancellationToken::new();
        let provider = Provider::Glm;
        let path = dir.join("agent.db");
        login(dir, provider, "fixture");
        service::discover_with(dir, provider, &token, true, |_| {
            service::discover_with(dir, provider, &token, false, |_| Ok(found("manual")))?;
            Ok(found("stale"))
        })
        .unwrap();
        service::discover_with(dir, provider, &token, true, |_| panic!("already refreshed"))
            .unwrap();
        assert!(
            AgentStore::open(&path)
                .unwrap()
                .subscription_models()
                .unwrap()
                .providers["glm"]
                .models
                .contains_key("manual")
        );
        login(dir, provider, "different-account");
        let result = service::discover_with(dir, provider, &token, true, |_| {
            service::logout(dir, provider, &token)?;
            Ok(found("stale"))
        });
        assert!(result.is_err());
        assert!(
            AgentStore::open(&path)
                .unwrap()
                .subscription_models()
                .unwrap()
                .providers
                .is_empty()
        );
    }
}
