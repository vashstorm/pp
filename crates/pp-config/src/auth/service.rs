use super::{Credential, Provider, Store, StoreLock, generation, models};
use crate::agent_store::AgentStore;
use anyhow::{Result, ensure};
use pp_core::cancellation::CancellationToken;
use pp_core::cancellation::check;
use std::{
    path::Path,
    process::{Command, Stdio},
};

pub enum Progress {
    Verification { url: String, code: String },
    Discovering,
    BrowserFailed,
}

pub struct Update {
    pub logged: Vec<Provider>,
    pub message: String,
}

pub fn list(dir: &Path) -> Result<Vec<Provider>> {
    // list has no external cancellation token; initialization only reads migration state, so an independent token is enough.
    crate::agent_store::initialize(dir, &CancellationToken::new())?;
    let store = Store::load(&dir.join("agent.db"))?;
    Ok(Provider::ALL
        .into_iter()
        .filter(|p| store.credentials.contains_key(p))
        .collect())
}

pub(crate) fn api_key_credential(provider: Provider, key: &str) -> Result<Credential> {
    ensure!(
        !key.trim().is_empty() && key.len() <= 16384,
        "API key must contain 1–16384 bytes."
    );
    let mut credential = Credential::api_key(key.trim().to_owned());
    if matches!(provider, Provider::OpencodeZen | Provider::OpencodeGo) {
        credential.device_id = Some(format!("pp-{}", generation()?));
    }
    Ok(credential)
}

pub fn login(
    dir: &Path,
    provider: Provider,
    key: Option<String>,
    cancellation: &CancellationToken,
    progress: &mut dyn FnMut(Progress),
) -> Result<Update> {
    let http = crate::auth::http::Http::new()?;
    let credential = if provider.key_url().is_some() {
        api_key_credential(provider, key.as_deref().unwrap_or_default())?
    } else {
        http.login(provider, cancellation, |url, code| {
            progress(Progress::Verification {
                url: url.to_owned(),
                code: code.to_owned(),
            });
            if open_browser(url).is_err() {
                progress(Progress::BrowserFailed);
            }
        })?
    };
    commit_login(dir, provider, credential, cancellation)?;
    discover(dir, provider, cancellation, progress)
}

pub fn commit_login(
    dir: &Path,
    provider: Provider,
    mut credential: Credential,
    cancellation: &CancellationToken,
) -> Result<()> {
    credential.validate(provider)?;
    let path = dir.join("agent.db");
    // Complete the one-time migration before acquiring the auth lock; Store::load no longer reads the old file, so no migration happens under the lock.
    crate::agent_store::initialize(dir, cancellation)?;
    let _lock = StoreLock::acquire(&path, cancellation)?;
    let mut store = Store::load(&path)?;
    // Reuse the cached generation only when identity provably matches; unknown identities are treated as a new authorization.
    credential.generation = match store.credentials.get(&provider) {
        Some(old)
            if (old.account_id.is_some() && old.account_id == credential.account_id
                || old.access_token == credential.access_token)
                && !old.generation.is_empty() =>
        {
            old.generation.clone()
        }
        _ => generation()?,
    };
    check(cancellation)?;
    store.credentials.insert(provider, credential);
    store.save(&path)
}

pub fn discover(
    dir: &Path,
    provider: Provider,
    cancellation: &CancellationToken,
    progress: &mut dyn FnMut(Progress),
) -> Result<Update> {
    progress(Progress::Discovering);
    crate::agent_store::initialize(dir, cancellation)?;
    let result = discover_and_save(dir, provider, cancellation, false);
    // A discovery failure after the authorization commits must still show the saved state; failures are never disguised as successful discovery.
    let message = match result {
        Ok(Some(count)) => {
            format!("Logged in. Discovered {count} models. Use /model to select a model.")
        }
        Ok(None) => unreachable!("manual discovery always runs"),
        Err(error) => format!(
            "Authorization saved; model discovery did not complete: {error:#}. Retry discovery in /login."
        ),
    };
    Ok(Update {
        logged: list(dir)?,
        message,
    })
}

pub(super) fn discover_and_save(
    dir: &Path,
    provider: Provider,
    cancellation: &CancellationToken,
    background: bool,
) -> Result<Option<usize>> {
    discover_with(dir, provider, cancellation, background, |credential| {
        super::http::Http::new()?.discover(provider, credential, cancellation)
    })
}

pub(super) fn discover_with(
    dir: &Path,
    provider: Provider,
    cancellation: &CancellationToken,
    background: bool,
    fetch: impl FnOnce(&Credential) -> Result<std::collections::BTreeMap<String, models::Model>>,
) -> Result<Option<usize>> {
    let path = dir.join("agent.db");
    let credential = {
        let _lock = StoreLock::acquire(&path, cancellation)?;
        let mut db = AgentStore::open(&path)?;
        let mut store = db.load_auth()?;
        let credential = store
            .credentials
            .remove(&provider)
            .ok_or_else(|| anyhow::anyhow!("Provider is logged out; use /login."))?;
        ensure!(
            !credential.generation.is_empty(),
            "Authorization needs to be renewed; use /login."
        );
        if background && !super::refresh::due(&db, provider, &credential.generation, super::now())?
        {
            return Ok(None);
        }
        if credential
            .expires_at
            .is_some_and(|expiry| expiry <= super::now().saturating_add(60))
        {
            let credential =
                super::http::Http::new()?.renew(provider, &credential, cancellation)?;
            // The refreshed token shares the same directory generation as the original authorization.
            store.credentials.insert(provider, credential);
            check(cancellation)?;
            db.save_auth(&store)?;
            store
                .credentials
                .remove(&provider)
                .expect("just-saved authorization")
        } else {
            credential
        }
    };
    let discovered = fetch(&credential)?;
    let _lock = StoreLock::acquire(&path, cancellation)?;
    let mut db = AgentStore::open(&path)?;
    if background && !super::refresh::due(&db, provider, &credential.generation, super::now())? {
        return Ok(None);
    }
    let mut catalog = models::Catalog::default();
    let count = discovered.len();
    catalog.providers.insert(
        provider.id().into(),
        models::Entry {
            auth: provider,
            generation: credential.generation,
            refreshed_at: Some(super::now()),
            protocol: provider.protocol(),
            models: discovered,
        },
    );
    check(cancellation)?;
    db.save_subscription_models(catalog)?;
    Ok(Some(count))
}

pub fn logout(dir: &Path, provider: Provider, cancellation: &CancellationToken) -> Result<Update> {
    let path = dir.join("agent.db");
    // Complete the one-time migration before acquiring the auth lock; the old auth.yml is no longer read under the lock.
    crate::agent_store::initialize(dir, cancellation)?;
    let _lock = StoreLock::acquire(&path, cancellation)?;
    let mut store = Store::load(&path)?;
    check(cancellation)?;
    store.credentials.remove(&provider);
    store.save(&path)?;
    let message = "Logged out locally.".into();
    Ok(Update {
        logged: store.credentials.keys().copied().collect(),
        message,
    })
}

pub fn open_browser(url: &str) -> Result<()> {
    let parsed =
        reqwest::Url::parse(url).map_err(|_| anyhow::anyhow!("Invalid authorization URL."))?;
    ensure!(
        parsed.scheme() == "https"
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && !url.chars().any(char::is_control),
        "Invalid authorization URL."
    );
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut child = Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| anyhow::anyhow!("Could not open browser; open the displayed URL manually."))?;
    let started = std::time::Instant::now();
    let opened = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if started.elapsed() < std::time::Duration::from_secs(3) => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    ensure!(
        opened,
        "Could not open browser; open the displayed URL manually."
    );
    Ok(())
}
