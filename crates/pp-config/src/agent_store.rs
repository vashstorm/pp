//! Preference and authorization storage for agent.db (`~/.pp/agent/agent.db`).
//!
//! `pp_core::sqlite::open` owns safe opening, WAL/foreign keys/FULL/250ms; this module owns only
//! agent.db's fixed schema and domain operations. Every storage/authorization error is converted into a fixed domain message
//! without SQL parameters, tokens or bodies; no generic key/value interface and no cross-database transactions.

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{collections::BTreeMap, path::Path};

use crate::config::ModelPreferences;
use crate::config::ModelRole;
use crate::config::ModelRoles;
use crate::config::RoleAssignment;
use crate::models::ModelThinking;
use pp_core::model::ThinkLevel;

mod migration;
mod subscriptions;
pub use migration::{initialize, initialize_store};
pub use subscriptions::import_subscription_models;

const UNAVAILABLE: &str = "Agent database unavailable.";
const UNSUPPORTED_VERSION: &str = "Agent database schema version is not supported.";
const SCHEMA_VERSION: i64 = 5;

static USAGE_WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Fixed redacted warning for failed logical request usage counting; same once pattern as `stats::warn`.
pub fn warn_usage_unavailable() {
    tracing::warn!(event = "model_usage_unavailable");
    if !USAGE_WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!("warning: model usage accounting unavailable; model tasks are unaffected");
    }
}

pub struct AgentStore {
    // Used only by this module and its submodules (migration); this struct owns the connection exclusively and never shares it across threads.
    conn: Connection,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS preferences (
    id INTEGER PRIMARY KEY CHECK(id=1),
    default_model TEXT NULL,
    think_level TEXT NOT NULL CHECK(think_level IN ('none','low','medium','high','xhigh','max'))
);
INSERT OR IGNORE INTO preferences(id, default_model, think_level) VALUES (1, NULL, 'none');
CREATE TABLE IF NOT EXISTS favorite_models (
    model_reference TEXT PRIMARY KEY,
    position INTEGER NOT NULL UNIQUE CHECK(position>=0)
);
CREATE TABLE IF NOT EXISTS model_roles (
    role TEXT PRIMARY KEY CHECK(role IN ('default','fast','slow','vision','plan','review','explorer')),
    enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
    model_reference TEXT NULL,
    fallback_reference TEXT NULL,
    fallback_effort TEXT NULL CHECK(fallback_effort IS NULL OR fallback_effort IN ('none','low','medium','high','xhigh','max')),
    effort TEXT NOT NULL CHECK(effort IN ('none','low','medium','high','xhigh','max')),
    CHECK((fallback_reference IS NULL) = (fallback_effort IS NULL)),
    CHECK(enabled=0 OR model_reference IS NOT NULL)
);
CREATE TABLE IF NOT EXISTS model_usage (
    model_reference TEXT PRIMARY KEY,
    request_count INTEGER NOT NULL DEFAULT 0 CHECK(request_count>=0)
);
CREATE TABLE IF NOT EXISTS migration_state (
    id INTEGER PRIMARY KEY CHECK(id=1),
    stage TEXT NOT NULL CHECK(stage IN ('imported','ready'))
);";

const AUTH_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS auth_credentials (
    provider TEXT PRIMARY KEY CHECK(provider IN ('github-copilot','openai-codex','kimi-code','glm','zai','command-code','opencode-zen','opencode-go')),
    generation TEXT NOT NULL,
    access_token TEXT NOT NULL,
    refresh_token TEXT NULL,
    expires_at INTEGER NULL CHECK(expires_at>=0),
    account_id TEXT NULL,
    api_endpoint TEXT NULL,
    device_id TEXT NULL
);";

fn unavailable<E>(_: E) -> anyhow::Error {
    anyhow::anyhow!(UNAVAILABLE)
}

fn rebuild_table(
    tx: &rusqlite::Transaction<'_>,
    table: &str,
    legacy: &str,
    schema: &str,
    cols: &str,
) -> Result<()> {
    tx.execute_batch(&format!("ALTER TABLE {table} RENAME TO {legacy};"))
        .map_err(unavailable)?;
    tx.execute_batch(schema).map_err(unavailable)?;
    tx.execute_batch(&format!(
        "INSERT INTO {table}({cols}) SELECT {cols} FROM {legacy}; DROP TABLE {legacy};"
    ))
    .map_err(unavailable)
}

fn set_migration_pragmas(conn: &Connection, enabled: bool) -> Result<()> {
    let foreign_keys = if enabled { "OFF" } else { "ON" };
    let legacy_alter = if enabled { "ON" } else { "OFF" };
    conn.pragma_update(None, "legacy_alter_table", legacy_alter)
        .map_err(unavailable)?;
    conn.pragma_update(None, "foreign_keys", foreign_keys)
        .map_err(unavailable)
}

impl AgentStore {
    pub fn open(path: &Path) -> Result<Self> {
        let mut conn = pp_core::sqlite::open(path).map_err(unavailable)?;
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(unavailable)?;
        ensure!((0..=SCHEMA_VERSION).contains(&version), UNSUPPORTED_VERSION);
        if version < SCHEMA_VERSION {
            // SQLite 3.26+ rewrites referencing foreign keys during ALTER TABLE RENAME unless
            // legacy_alter_table is enabled, and DROP TABLE would then cascade-delete rows from
            // subscription_catalogs/subscription_models when foreign_keys is ON. Toggle both at the
            // connection level outside the transaction and always restore them afterward.
            set_migration_pragmas(&conn, true)?;
            let migrate_result = (|| -> Result<()> {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(unavailable)?;
                // Re-read the version under the write lock to avoid racing concurrent initialization.
                let version: i64 = tx
                    .pragma_query_value(None, "user_version", |row| row.get(0))
                    .map_err(unavailable)?;
                ensure!((0..=SCHEMA_VERSION).contains(&version), UNSUPPORTED_VERSION);
                if version == 0 {
                    tx.execute_batch(SCHEMA).map_err(unavailable)?;
                    tx.execute_batch(AUTH_SCHEMA).map_err(unavailable)?;
                } else if (1..SCHEMA_VERSION).contains(&version) {
                    // SQLite cannot extend a CHECK constraint directly; rebuild the authorization table in the same transaction and keep every credential.
                    rebuild_table(
                        &tx,
                        "auth_credentials",
                        "auth_credentials_legacy",
                        AUTH_SCHEMA,
                        "provider, generation, access_token, refresh_token, expires_at, account_id, api_endpoint, device_id",
                    )?;
                }
                if version == 1 || version == 2 {
                    rebuild_table(
                        &tx,
                        "model_roles",
                        "model_roles_v2",
                        SCHEMA,
                        "role,enabled,model_reference,effort",
                    )?;
                }
                if version == 3 {
                    // SQLite cannot extend a CHECK constraint directly; rebuild the roles table and keep the primary/fallback configuration intact.
                    rebuild_table(
                        &tx,
                        "model_roles",
                        "model_roles_v3",
                        SCHEMA,
                        "role,enabled,model_reference,effort,fallback_reference,fallback_effort",
                    )?;
                }
                if version < SCHEMA_VERSION {
                    tx.pragma_update(None, "user_version", SCHEMA_VERSION)
                        .map_err(unavailable)?;
                }
                // Run foreign_key_check inside the transaction before commit so any violation
                // rolls back the schema and user_version changes cleanly.
                let fk_violation: Option<String> = tx
                    .query_row("PRAGMA foreign_key_check", [], |row| row.get(0))
                    .optional()
                    .map_err(unavailable)?;
                ensure!(fk_violation.is_none(), UNAVAILABLE);
                tx.commit().map_err(unavailable)?;
                Ok(())
            })();
            let restore_result = set_migration_pragmas(&conn, false);
            migrate_result?;
            restore_result?;
        }
        Ok(Self { conn })
    }

    /// Opens `agent.db` for best-effort `model_usage` counter updates: uses `synchronous = NORMAL`
    /// on this dedicated WAL connection (matching `stats.db`), while leaving `AgentStore::open`
    /// and all credential/preference writes on `synchronous = FULL`.
    pub fn open_for_usage(path: &Path) -> Result<Self> {
        let store = Self::open(path)?;
        let _ = store.conn.pragma_update(None, "synchronous", "NORMAL");
        Ok(store)
    }

    pub(crate) fn preferences(&self) -> Result<ModelPreferences> {
        read_preferences(&self.conn)
    }

    /// Reads the persisted authorization; calls `Credential::validate` per provider.
    pub(crate) fn load_auth(&self) -> Result<crate::auth::Store> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT provider, generation, access_token, refresh_token, expires_at,
                        account_id, api_endpoint, device_id FROM auth_credentials",
            )
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                ))
            })
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        let mut credentials = BTreeMap::new();
        for row in rows {
            let (
                provider,
                generation,
                access_token,
                refresh_token,
                expires_at,
                account_id,
                api_endpoint,
                device_id,
            ) = row.map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
            let provider = crate::auth::Provider::ALL
                .into_iter()
                .find(|candidate| candidate.id() == provider)
                .ok_or_else(|| anyhow::anyhow!(UNAVAILABLE))?;
            let credential = crate::auth::Credential {
                generation,
                access_token,
                refresh_token,
                expires_at: expires_at.map(|value| value as u64),
                account_id,
                api_endpoint,
                device_id,
            };
            credential.validate(provider)?;
            credentials.insert(provider, credential);
        }
        Ok(crate::auth::Store { credentials })
    }

    /// Delete only departed authorizations so token renewal preserves their subscription models.
    pub(crate) fn save_auth(&mut self, store: &crate::auth::Store) -> Result<()> {
        for (provider, credential) in &store.credentials {
            credential.validate(*provider)?;
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        for provider in crate::auth::Provider::ALL {
            let generation = store
                .credentials
                .get(&provider)
                .map(|c| c.generation.as_str());
            tx.execute(
                "DELETE FROM auth_credentials WHERE provider=?1 AND generation IS NOT ?2",
                params![provider.id(), generation],
            )
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        }
        for (provider, credential) in &store.credentials {
            let expires_at = credential
                .expires_at
                .map(|value| i64::try_from(value).map_err(|_| anyhow::anyhow!(UNAVAILABLE)))
                .transpose()?;
            tx.execute(
                "INSERT INTO auth_credentials(provider, generation, access_token, refresh_token,
                                              expires_at, account_id, api_endpoint, device_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(provider) DO UPDATE SET
                    access_token=excluded.access_token, refresh_token=excluded.refresh_token,
                    expires_at=excluded.expires_at, account_id=excluded.account_id,
                    api_endpoint=excluded.api_endpoint, device_id=excluded.device_id",
                params![
                    provider.id(),
                    credential.generation,
                    credential.access_token,
                    credential.refresh_token,
                    expires_at,
                    credential.account_id,
                    credential.api_endpoint,
                    credential.device_id,
                ],
            )
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        }
        tx.commit().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        Ok(())
    }

    /// Saves the default model and, inside the transaction, syncs the effort of the enabled Default Role using the supplied model capabilities.
    pub fn set_default_model(
        &mut self,
        reference: &str,
        thinking: ModelThinking,
    ) -> Result<ModelPreferences> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        let role: Option<(String, String)> = tx
            .query_row(
                "SELECT r.effort,p.think_level FROM model_roles r CROSS JOIN preferences p
             WHERE r.role='default' AND r.enabled=1 AND p.id=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        let default_role = role
            .map(|(effort, global)| -> Result<ThinkLevel> {
                let effort = effort.parse().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
                let global = global.parse().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
                Ok(if thinking.supports(effort) {
                    effort
                } else {
                    thinking.effective_default(global)
                })
            })
            .transpose()?;
        tx.execute(
            "UPDATE preferences SET default_model=?1 WHERE id=1",
            params![reference],
        )
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        if let Some(effort) = default_role {
            tx.execute(
                "UPDATE model_roles SET model_reference=?1, effort=?2 WHERE role='default'",
                params![reference, effort.as_str()],
            )
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        }
        let updated = read_preferences(&tx)?;
        tx.commit().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        Ok(updated)
    }

    /// Saves the global effort; the enabled Default Role model read inside the transaction is validated through the `validate` callback and its effort synced.
    pub(crate) fn set_default_effort(
        &mut self,
        level: ThinkLevel,
        validate: impl FnOnce(&str, ThinkLevel) -> Result<()>,
    ) -> Result<ModelPreferences> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        let reference: Option<String> = tx
            .query_row(
                "SELECT model_reference FROM model_roles WHERE role='default' AND enabled=1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        if let Some(reference) = &reference {
            validate(reference, level)?;
        }
        tx.execute(
            "UPDATE preferences SET think_level=?1 WHERE id=1",
            params![level.as_str()],
        )
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        if reference.is_some() {
            tx.execute(
                "UPDATE model_roles SET effort=?1 WHERE role=?2",
                params![level.as_str(), role_name(ModelRole::Default)],
            )
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        }
        let updated = read_preferences(&tx)?;
        tx.commit().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        Ok(updated)
    }

    /// Saves or removes a single Role row; the caller validates the availability of the assignment and favorite references.
    pub(crate) fn set_model_role(
        &mut self,
        role: ModelRole,
        assignment: Option<&RoleAssignment>,
    ) -> Result<ModelPreferences> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        match assignment {
            Some(assignment) => {
                assignment.validate()?;
                tx.execute(
                    "INSERT INTO model_roles(role, enabled, model_reference, effort, fallback_reference, fallback_effort)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(role) DO UPDATE SET
                        enabled=excluded.enabled,
                        model_reference=excluded.model_reference,
                        effort=excluded.effort,
                        fallback_reference=excluded.fallback_reference,
                        fallback_effort=excluded.fallback_effort",
                    params![
                        role_name(role),
                        assignment.enabled as i64,
                        (!assignment.model.is_empty()).then_some(&assignment.model),
                        assignment.effort.as_str(),
                        assignment.fallback.as_ref().map(|f| &f.model),
                        assignment.fallback.as_ref().map(|f| f.effort.as_str()),
                    ],
                )
                .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
            }
            None => {
                tx.execute(
                    "DELETE FROM model_roles WHERE role=?1",
                    params![role_name(role)],
                )
                .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
            }
        }
        let updated = read_preferences(&tx)?;
        tx.commit().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        Ok(updated)
    }

    /// Toggles a favorite while keeping the original order; favorite_models is updated only after re-reading the current favorites inside the transaction.
    pub(crate) fn toggle_favorite(&mut self, reference: &str) -> Result<ModelPreferences> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        let removed = tx
            .execute(
                "DELETE FROM favorite_models WHERE model_reference=?1",
                params![reference],
            )
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        if removed == 0 {
            tx.execute(
                "INSERT INTO favorite_models(model_reference,position)
                 VALUES (?1,(SELECT COALESCE(MAX(position),-1)+1 FROM favorite_models))",
                params![reference],
            )
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        }
        let updated = read_preferences(&tx)?;
        tx.commit().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        Ok(updated)
    }

    /// Atomically increments the usage count of one logical model request; independent of whether the stats write succeeds.
    pub fn increment_model_usage(&mut self, reference: &str) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        tx.execute(
            "INSERT INTO model_usage(model_reference, request_count) VALUES (?1, 1)
             ON CONFLICT(model_reference) DO UPDATE SET request_count=request_count+1",
            params![reference],
        )
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        tx.commit().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        Ok(())
    }

    pub fn model_usage(&self) -> Result<BTreeMap<String, u64>> {
        let mut statement = self
            .conn
            .prepare("SELECT model_reference, request_count FROM model_usage")
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
            })
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        let mut usage = BTreeMap::new();
        for row in rows {
            let (reference, count) = row.map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
            usage.insert(reference, count);
        }
        Ok(usage)
    }
}

fn role_name(role: ModelRole) -> &'static str {
    match role {
        ModelRole::Default => "default",
        ModelRole::Fast => "fast",
        ModelRole::Slow => "slow",
        ModelRole::Vision => "vision",
        ModelRole::Plan => "plan",
        ModelRole::Review => "review",
        ModelRole::Explorer => "explorer",
    }
}

fn parse_role(name: &str) -> Option<ModelRole> {
    ModelRole::ALL
        .into_iter()
        .find(|&role| role_name(role) == name)
}

fn read_preferences(conn: &Connection) -> Result<ModelPreferences> {
    let (default_model, think_level): (Option<String>, String) = conn
        .query_row(
            "SELECT default_model, think_level FROM preferences WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    let think_level: ThinkLevel = think_level
        .parse()
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    Ok(ModelPreferences {
        default_model,
        favorite_models: read_favorites(conn)?,
        model_roles: read_roles(conn)?,
        think_level,
    })
}

fn read_favorites(conn: &Connection) -> Result<Vec<String>> {
    let mut statement = conn
        .prepare("SELECT model_reference FROM favorite_models ORDER BY position")
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    let mut favorites = Vec::new();
    for row in rows {
        favorites.push(row.map_err(|_| anyhow::anyhow!(UNAVAILABLE))?);
    }
    Ok(favorites)
}

fn read_roles(conn: &Connection) -> Result<ModelRoles> {
    let mut statement = conn
        .prepare("SELECT role, enabled, model_reference, effort, fallback_reference, fallback_effort FROM model_roles")
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    let mut roles = ModelRoles::new();
    for row in rows {
        let (name, enabled, model, effort, fallback, fallback_effort) =
            row.map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        let role = parse_role(&name).ok_or_else(|| anyhow::anyhow!(UNAVAILABLE))?;
        let effort: ThinkLevel = effort.parse().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        roles.insert(
            role,
            RoleAssignment {
                fallback: match (fallback, fallback_effort) {
                    (Some(model), Some(effort)) => Some(crate::config::RoleModel {
                        model,
                        effort: effort.parse().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?,
                    }),
                    (None, None) => None,
                    _ => return Err(anyhow::anyhow!(UNAVAILABLE)),
                },
                enabled: enabled != 0,
                model: model.unwrap_or_default(),
                effort,
            },
        );
    }
    Ok(roles)
}

#[cfg(test)]
mod tests;
