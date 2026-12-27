//! Discovered models belong to one authorization. Replace a provider's complete list atomically.
use super::{AgentStore, UNAVAILABLE};
use crate::auth::{
    self, Provider, StoreLock,
    models::{Catalog, Entry, Model},
};
use crate::models::Protocol;
use anyhow::{Result, ensure};
use pp_core::cancellation::CancellationToken;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::{collections::BTreeMap, path::Path};

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS subscription_catalogs (
    provider TEXT PRIMARY KEY REFERENCES auth_credentials(provider) ON DELETE CASCADE,
    generation TEXT NOT NULL CHECK(length(generation)>0),
    refreshed_at INTEGER NOT NULL CHECK(refreshed_at>=0)
);
CREATE TABLE IF NOT EXISTS subscription_models (
    provider TEXT NOT NULL REFERENCES subscription_catalogs(provider) ON DELETE CASCADE,
    model_id TEXT NOT NULL,
    model TEXT NOT NULL,
    protocol TEXT CHECK(protocol IN ('completion','response')),
    context_window INTEGER CHECK(context_window>0),
    efforts TEXT,
    PRIMARY KEY(provider, model_id)
) WITHOUT ROWID;";

pub(crate) struct SubscriptionStatus {
    pub generation: String,
    pub refreshed_at: Option<u64>,
}

fn provider(id: &str) -> Result<Provider> {
    Provider::ALL
        .into_iter()
        .find(|p| p.id() == id)
        .ok_or_else(|| anyhow::anyhow!(UNAVAILABLE))
}

impl AgentStore {
    // Existing installations may not have discovered any models yet. Read paths, including
    // doctor, must not create tables. The first successful write creates both in its transaction.
    fn has_catalogs(&self) -> rusqlite::Result<bool> {
        self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='subscription_catalogs')",
            [], |r| r.get(0))
    }

    pub(crate) fn subscription_status(&self) -> Result<BTreeMap<Provider, SubscriptionStatus>> {
        let read = || -> Result<_> {
            let sql = if self.has_catalogs()? {
                "SELECT a.provider,a.generation,c.refreshed_at FROM auth_credentials a
                 LEFT JOIN subscription_catalogs c ON c.provider=a.provider AND c.generation=a.generation"
            } else {
                "SELECT provider,generation,NULL FROM auth_credentials"
            };
            let mut stmt = self.conn.prepare(sql)?;
            let mut rows = stmt.query([])?;
            let mut statuses = BTreeMap::new();
            while let Some(row) = rows.next()? {
                statuses.insert(
                    provider(&row.get::<_, String>(0)?)?,
                    SubscriptionStatus {
                        generation: row.get(1)?,
                        refreshed_at: row
                            .get::<_, Option<i64>>(2)?
                            .map(u64::try_from)
                            .transpose()?,
                    },
                );
            }
            Ok(statuses)
        };
        read().map_err(|_| anyhow::anyhow!(UNAVAILABLE))
    }

    pub fn subscription_models(&self) -> Result<Catalog> {
        let read = || -> Result<_> {
            let mut catalog = Catalog::default();
            if !self.has_catalogs()? {
                return Ok(catalog);
            }
            let mut stmt = self.conn.prepare(
                "SELECT c.provider,c.generation,c.refreshed_at,m.model_id,m.model,m.protocol,
                        m.context_window,m.efforts
                 FROM subscription_catalogs c
                 JOIN auth_credentials a ON a.provider=c.provider AND a.generation=c.generation
                 JOIN subscription_models m ON m.provider=c.provider",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let auth = provider(&id)?;
                let entry = match catalog.providers.entry(id) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => e.insert(Entry {
                        auth,
                        generation: row.get(1)?,
                        refreshed_at: Some(u64::try_from(row.get::<_, i64>(2)?)?),
                        protocol: auth.protocol(),
                        models: BTreeMap::new(),
                    }),
                };
                let protocol = match row.get::<_, Option<String>>(5)?.as_deref() {
                    None => None,
                    Some("completion") => Some(Protocol::Completion),
                    Some("response") => Some(Protocol::Response),
                    _ => anyhow::bail!(UNAVAILABLE),
                };
                let efforts = row
                    .get::<_, Option<String>>(7)?
                    .map(|json| serde_json::from_str(&json))
                    .transpose()?;
                entry.models.insert(
                    row.get(3)?,
                    Model {
                        model: row.get(4)?,
                        protocol,
                        context_window: row
                            .get::<_, Option<i64>>(6)?
                            .map(u64::try_from)
                            .transpose()?,
                        efforts,
                    },
                );
            }
            catalog.validate()?;
            Ok(catalog)
        };
        read().map_err(|_| anyhow::anyhow!(UNAVAILABLE))
    }

    /// Only the providers included in the update change. The caller holds auth.lock.
    pub fn save_subscription_models(&mut self, catalog: Catalog) -> Result<()> {
        self.write_subscriptions(catalog, false).map(|_| ())
    }

    fn write_subscriptions(
        &mut self,
        mut catalog: Catalog,
        import: bool,
    ) -> Result<(usize, usize)> {
        catalog.validate()?;
        let write = || -> Result<_> {
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(TABLES)?;
            let mut counts = (0, 0);
            for (id, entry) in catalog.providers {
                let authorized: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM auth_credentials WHERE provider=?1 AND generation=?2)",
                    params![id,entry.generation], |r| r.get(0))?;
                if import {
                    let existing = tx
                        .query_row(
                            "SELECT generation FROM subscription_catalogs WHERE provider=?1",
                            [&id],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()?;
                    if !authorized || existing.as_ref() == Some(&entry.generation) {
                        continue;
                    }
                }
                ensure!(authorized, UNAVAILABLE);
                tx.execute("DELETE FROM subscription_catalogs WHERE provider=?1", [&id])?;
                tx.execute("INSERT INTO subscription_catalogs(provider,generation,refreshed_at) VALUES (?1,?2,?3)",
                    params![id,entry.generation,i64::try_from(entry.refreshed_at.unwrap_or_else(auth::now))?])?;
                let mut insert = tx.prepare(
                    "INSERT INTO subscription_models(provider,model_id,model,protocol,context_window,efforts)
                     VALUES (?1,?2,?3,?4,?5,?6)")?;
                for (model_id, model) in entry.models {
                    let efforts = model
                        .efforts
                        .map(|levels| serde_json::to_string(&levels))
                        .transpose()?;
                    insert.execute(params![
                        id,
                        model_id,
                        model.model,
                        model.protocol.map(|p| p.to_string()),
                        model.context_window.map(i64::try_from).transpose()?,
                        efforts
                    ])?;
                    counts.1 += 1;
                }
                counts.0 += 1;
            }
            tx.commit()?;
            Ok(counts)
        };
        write().map_err(|_| anyhow::anyhow!(UNAVAILABLE))
    }
}

/// Explicit offline import only. Normal startup and discovery never consult the legacy file.
pub fn import_subscription_models(dir: &Path) -> Result<(usize, usize)> {
    let db = dir.join("agent.db");
    let path = dir.join("models-sub.yml");
    ensure!(
        db.symlink_metadata().is_ok_and(|m| m.is_file()),
        "An initialized agent.db is required."
    );
    let _lock = StoreLock::acquire(&db, &CancellationToken::new())?;
    let Some(mut catalog) = auth::read_yaml::<Catalog>(&path, "subscription models")
        .map_err(|_| anyhow::anyhow!("Cannot read legacy subscription models."))?
    else {
        return Ok((0, 0));
    };
    let modified = path
        .symlink_metadata()?
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    for entry in catalog.providers.values_mut() {
        entry.refreshed_at.get_or_insert(modified);
    }
    // The standalone importer only adds subscription tables. It must not upgrade unrelated schema.
    let conn = pp_core::sqlite::open(&db).map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    AgentStore { conn }.write_subscriptions(catalog, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{Credential, Store};
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn import_only_matches_current_login_and_preserves_newer_rows_on_rerun() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.db");
        let source = dir.path().join("models-sub.yml");
        let mut db = AgentStore::open(&path).unwrap();
        let mut credentials = Store::default();
        for provider in [Provider::CommandCode, Provider::Glm] {
            let mut credential = Credential::api_key("fixture".into());
            credential.generation = "current".into();
            credentials.credentials.insert(provider, credential);
        }
        db.save_auth(&credentials).unwrap();
        fs::write(
            &source,
            r#"providers:
  command-code:
    auth: command-code
    generation: current
    refreshed_at: 12345
    protocol: completion
    models:
      one: {model: upstream, protocol: response, context_window: 80000, efforts: [low, high]}
      two: {model: other}
  glm: {auth: glm, generation: stale, protocol: completion, models: {old: {model: old}}}
  zai: {auth: zai, generation: current, protocol: completion, models: {old: {model: old}}}
"#,
        )
        .unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(db.subscription_models().unwrap().providers.is_empty());
        assert_eq!(import_subscription_models(dir.path()).unwrap(), (1, 2));
        let status = db.subscription_status().unwrap();
        assert_eq!(status[&Provider::CommandCode].refreshed_at, Some(12345));
        assert_eq!(status[&Provider::Glm].refreshed_at, None);
        let mut catalog = db.subscription_models().unwrap();
        let entry = catalog.providers.get_mut("command-code").unwrap();
        assert_eq!(entry.models["one"].context_window, Some(80000));
        assert_eq!(entry.models["one"].protocol, Some(Protocol::Response));
        assert_eq!(entry.models["one"].efforts.as_ref().unwrap().len(), 2);
        entry.models.remove("one");
        entry.refreshed_at = Some(12346);
        db.save_subscription_models(catalog).unwrap();
        credentials
            .credentials
            .get_mut(&Provider::CommandCode)
            .unwrap()
            .access_token = "renewed".into();
        db.save_auth(&credentials).unwrap();
        assert_eq!(import_subscription_models(dir.path()).unwrap(), (0, 0));
        let catalog = db.subscription_models().unwrap();
        let current = &catalog.providers["command-code"];
        assert_eq!(current.refreshed_at, Some(12346));
        assert_eq!(current.models.keys().collect::<Vec<_>>(), ["two"]);
        fs::write(&source, "providers: [invalid-secret").unwrap();
        let error = import_subscription_models(dir.path()).unwrap_err();
        assert!(!format!("{error:#}").contains("invalid-secret"));
        assert_eq!(db.subscription_models().unwrap().providers.len(), 1);
    }
}
