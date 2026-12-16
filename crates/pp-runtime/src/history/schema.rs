use anyhow::{Result, ensure};
use rusqlite::{Connection, TransactionBehavior};
use std::path::Path;

pub(super) const UNAVAILABLE: &str = "History database unavailable.";
const SCHEMA_VERSION: i64 = 4;
const UNSUPPORTED_VERSION: &str = "History database schema version is not supported.";
const CORRUPT: &str = "History database is corrupt.";

/// Beyond `sessions`/`session_prompts`, the two FTS virtual tables are also required schema; an existing
/// user_version=1 file missing any of them is rejected as corrupt, never rebuilt as an empty database.
const REQUIRED_TABLES: &[&str] = &[
    "input_history",
    "sessions",
    "session_prompts",
    "session_fts",
    "prompt_fts",
];

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS input_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    cwd TEXT NOT NULL,
    text TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    rowid INTEGER PRIMARY KEY,
    session_id TEXT NOT NULL UNIQUE,
    cwd TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_secs INTEGER NOT NULL,
    updated_at_nanos INTEGER NOT NULL,
    summary TEXT NOT NULL,
    preview TEXT NOT NULL,
    bytes INTEGER NOT NULL CHECK(bytes>=0),
    done INTEGER NOT NULL CHECK(done IN (0,1)),
    device INTEGER NOT NULL,
    inode INTEGER NOT NULL,
    summary_folded TEXT NOT NULL,
    preview_folded TEXT NOT NULL,
    cwd_folded TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS session_prompts (
    rowid INTEGER PRIMARY KEY,
    session_rowid INTEGER NOT NULL REFERENCES sessions(rowid) ON DELETE CASCADE,
    entry_offset INTEGER NOT NULL CHECK(entry_offset>=0),
    text TEXT NOT NULL,
    text_folded TEXT NOT NULL,
    UNIQUE(session_rowid,entry_offset)
);
CREATE INDEX IF NOT EXISTS input_history_cwd_id ON input_history(cwd,id DESC);
CREATE INDEX IF NOT EXISTS sessions_cwd_updated
    ON sessions(cwd,updated_at_secs DESC,updated_at_nanos DESC,session_id DESC);
CREATE INDEX IF NOT EXISTS sessions_updated
    ON sessions(updated_at_secs DESC,updated_at_nanos DESC,session_id DESC);
CREATE VIRTUAL TABLE IF NOT EXISTS session_fts USING fts5(
    summary_folded,preview_folded,cwd_folded,session_id,
    content='sessions',content_rowid='rowid',tokenize='trigram'
);
CREATE VIRTUAL TABLE IF NOT EXISTS prompt_fts USING fts5(
    text_folded,
    content='session_prompts',content_rowid='rowid',tokenize='trigram'
);
CREATE TRIGGER IF NOT EXISTS sessions_ai AFTER INSERT ON sessions BEGIN
    INSERT INTO session_fts(rowid,summary_folded,preview_folded,cwd_folded,session_id)
    VALUES (new.rowid,new.summary_folded,new.preview_folded,new.cwd_folded,new.session_id);
END;
CREATE TRIGGER IF NOT EXISTS sessions_au AFTER UPDATE OF
    summary_folded,preview_folded,cwd_folded,session_id ON sessions BEGIN
    INSERT INTO session_fts(session_fts,rowid,summary_folded,preview_folded,cwd_folded,session_id)
    VALUES ('delete',old.rowid,old.summary_folded,old.preview_folded,old.cwd_folded,old.session_id);
    INSERT INTO session_fts(rowid,summary_folded,preview_folded,cwd_folded,session_id)
    VALUES (new.rowid,new.summary_folded,new.preview_folded,new.cwd_folded,new.session_id);
END;
CREATE TRIGGER IF NOT EXISTS sessions_ad AFTER DELETE ON sessions BEGIN
    INSERT INTO session_fts(session_fts,rowid,summary_folded,preview_folded,cwd_folded,session_id)
    VALUES ('delete',old.rowid,old.summary_folded,old.preview_folded,old.cwd_folded,old.session_id);
END;
CREATE TRIGGER IF NOT EXISTS session_prompts_ai AFTER INSERT ON session_prompts BEGIN
    INSERT INTO prompt_fts(rowid,text_folded) VALUES (new.rowid,new.text_folded);
END;
CREATE TRIGGER IF NOT EXISTS session_prompts_au AFTER UPDATE OF text_folded ON session_prompts BEGIN
    INSERT INTO prompt_fts(prompt_fts,rowid,text_folded) VALUES ('delete',old.rowid,old.text_folded);
    INSERT INTO prompt_fts(rowid,text_folded) VALUES (new.rowid,new.text_folded);
END;
CREATE TRIGGER IF NOT EXISTS session_prompts_ad AFTER DELETE ON session_prompts BEGIN
    INSERT INTO prompt_fts(prompt_fts,rowid,text_folded) VALUES ('delete',old.rowid,old.text_folded);
END;";

// A foreign key not tied to derived rows, so rebuilding or resyncing the index cannot lose the user's pin preferences.
const PIN_SCHEMA: &str = "CREATE TABLE session_pins (session_id TEXT PRIMARY KEY NOT NULL);";

pub struct Store {
    /// `src/agent/persistence/index.rs` later needs to run per-file transactions on the same connection.
    pub(crate) conn: Connection,
}

pub(super) fn unavailable<E>(_: E) -> anyhow::Error {
    anyhow::anyhow!(UNAVAILABLE)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut conn = pp_core::sqlite::open(path).map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(unavailable)?;
        ensure!((0..=SCHEMA_VERSION).contains(&version), UNSUPPORTED_VERSION);
        if version != 0 {
            for table in REQUIRED_TABLES
                .iter()
                .copied()
                .chain((version >= 3).then_some("session_pins"))
            {
                ensure!(
                    conn.query_row(
                        "SELECT 1 FROM sqlite_master WHERE name=?1 AND type='table'",
                        [table],
                        |_| Ok(()),
                    )
                    .is_ok(),
                    CORRUPT
                );
            }
        }
        if version < SCHEMA_VERSION {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(unavailable)?;
            // Another process may have finished the upgrade while we waited for the lock.
            let version: i64 = tx
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .map_err(unavailable)?;
            ensure!((0..=SCHEMA_VERSION).contains(&version), UNSUPPORTED_VERSION);
            if version == 0 {
                let existing: i64 = tx
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('input_history',
                         'sessions','session_prompts','session_fts','prompt_fts')",
                        [],
                        |row| row.get(0),
                    )
                    .map_err(unavailable)?;
                ensure!(existing == 0, CORRUPT);
                tx.execute_batch(SCHEMA).map_err(unavailable)?;
            }
            if version < 2 {
                tx.execute_batch(
                    "ALTER TABLE input_history ADD COLUMN images TEXT NOT NULL DEFAULT '[]';",
                )
                .map_err(unavailable)?;
            }
            if version < 3 {
                tx.execute_batch(PIN_SCHEMA).map_err(unavailable)?;
            }
            if version < 4 {
                // Trim before rewriting the table so discarded image snapshots are never copied.
                tx.execute_batch("DROP INDEX IF EXISTS input_history_cwd_id;")
                    .map_err(unavailable)?;
                super::input::trim_inputs(&tx)?;
                tx.execute_batch("ALTER TABLE input_history DROP COLUMN cwd;")
                    .map_err(unavailable)?;
            }
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)
                .map_err(unavailable)?;
            tx.commit().map_err(unavailable)?;
        }
        Ok(Self { conn })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn input_history_migrates_v3_across_projects_and_preserves_pins() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("history.db");
        let mut conn = pp_core::sqlite::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute_batch(SCHEMA).unwrap();
        tx.execute_batch("ALTER TABLE input_history ADD COLUMN images TEXT NOT NULL DEFAULT '[]';")
            .unwrap();
        tx.execute_batch(PIN_SCHEMA).unwrap();
        tx.execute_batch("INSERT INTO session_pins VALUES ('pinned'); PRAGMA user_version=3;")
            .unwrap();
        for id in 1..=202 {
            let project = if id % 2 == 0 { "/a" } else { "/b" };
            tx.execute(
                "INSERT INTO input_history(cwd,text,created_at_ms) VALUES (?1,?2,0)",
                rusqlite::params![project, format!("{project}-{id}")],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        drop(conn);

        let mut store = Store::open(&path).unwrap();
        assert_eq!(
            super::super::fixtures::count(&store.conn, "SELECT COUNT(*) FROM input_history"),
            200
        );
        let entries = store.load_inputs(None, 200).unwrap();
        assert_eq!(entries[0].text, "/b-3");
        assert_eq!(entries[1].text, "/a-4");
        assert_eq!(entries[199].text, "/a-202");
        assert_eq!(store.append_input("next", 0).unwrap(), 203);
        assert_eq!(
            super::super::fixtures::count(
                &store.conn,
                "SELECT COUNT(*) FROM session_pins WHERE session_id='pinned'"
            ),
            1
        );
    }

    #[test]
    fn sqlite_open_rejects_corruption_and_foreign_schema() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("history.db");
        let bytes = b"not-sqlite fixture-private-credential";
        std::fs::write(&path, bytes).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
        let error = Store::open(&path).err().unwrap();
        assert!(!format!("{error:#}").contains("fixture-private-credential"));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);

        // A recognized-but-foreign or newer-version database is unavailable, not silently migrated.
        {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("history.db");
            {
                let store = Store::open(&path).unwrap();
                store
                    .conn
                    .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                    .unwrap();
            }
            let error = Store::open(&path).err().unwrap();
            assert_eq!(error.to_string(), UNSUPPORTED_VERSION);

            let foreign = root.path().join("foreign.db");
            fs::write(&foreign, "not a database at all").unwrap();
            fs::set_permissions(&foreign, fs::Permissions::from_mode(0o600)).unwrap();
            let error = Store::open(&foreign).err().unwrap();
            assert_eq!(error.to_string(), UNAVAILABLE);
        }
    }
}
