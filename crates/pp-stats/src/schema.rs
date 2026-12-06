use anyhow::Result;
use pp_config::config::HookEvent;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

/// Expected shape of tables, indexes and added columns; `schema_current` uses it to decide read-only
/// whether the structure needs upgrading.
const TABLES: [&str; 5] = [
    "requests",
    "request_contexts",
    "request_tools",
    "tool_calls",
    "hook_runs",
];
const INDEXES: [&str; 8] = [
    "requests_time",
    "requests_failed_time",
    "requests_session",
    "tool_calls_time",
    "request_tools_request",
    "hook_runs_time",
    "hook_runs_event",
    "hook_runs_session",
];
const COLUMNS: [(&str, &[&str]); 2] = [
    (
        "requests",
        &[
            "cache_write_tokens",
            "reasoning_tokens",
            "cost_json",
            "rate_json",
        ],
    ),
    ("tool_calls", &["result_chars"]),
];
/// Retired indexes that must be dropped from legacy databases.
const DEPRECATED_INDEXES: [&str; 1] = ["tool_calls_error_time"];

/// Creates tables and indexes, upgrades legacy constraints, adds columns and refreshes planner
/// statistics when the structure changes.
///
/// `PRAGMA user_version` is never read or written. The schema itself identifies needed upgrades,
/// and historical rows are preserved. When the structure is complete, opening the database only
/// performs a read-only probe.
pub(super) fn ensure_schema(conn: &mut Connection) -> Result<()> {
    if schema_current(conn)? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS requests (
            id INTEGER PRIMARY KEY, request_key TEXT NOT NULL UNIQUE, timestamp INTEGER NOT NULL,
            model TEXT NOT NULL, provider TEXT NOT NULL, model_reference TEXT NOT NULL, api TEXT NOT NULL,
            project TEXT NOT NULL, cwd TEXT NOT NULL, purpose TEXT NOT NULL,
            session_file TEXT, entry_id TEXT, duration_ms REAL NOT NULL, ttft_ms REAL,
            input_tokens INTEGER, output_tokens INTEGER, cached_tokens INTEGER,
            status TEXT NOT NULL CHECK(status IN ('ok','failed','aborted')), stop_reason TEXT, error_message TEXT,
            cache_write_tokens INTEGER, reasoning_tokens INTEGER, cost_json TEXT, rate_json TEXT
        );
        CREATE TABLE IF NOT EXISTS request_contexts (
            request_id INTEGER PRIMARY KEY REFERENCES requests(id),
            request_json TEXT NOT NULL, skills_json TEXT
        );
        CREATE TABLE IF NOT EXISTS request_tools (
            request_id INTEGER NOT NULL REFERENCES requests(id),
            tool TEXT NOT NULL, args_chars INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS tool_calls (
            id INTEGER PRIMARY KEY, request_key TEXT, session_file TEXT NOT NULL, call_id TEXT NOT NULL,
            tool TEXT NOT NULL, timestamp INTEGER NOT NULL,
            status TEXT NOT NULL CHECK(status IN ('ok','error','cancelled')),
            error_message TEXT, duration_ms REAL NOT NULL, result_chars INTEGER, UNIQUE(session_file, call_id)
        );",
    )?;
    let mut changed = ensure_hook_runs(&tx)?;
    for (name, ddl) in [
        (
            "requests_time",
            "CREATE INDEX IF NOT EXISTS requests_time ON requests(timestamp DESC,id DESC)",
        ),
        (
            "requests_failed_time",
            "CREATE INDEX IF NOT EXISTS requests_failed_time ON requests(timestamp DESC,id DESC) WHERE status='failed'",
        ),
        (
            "requests_session",
            "CREATE INDEX IF NOT EXISTS requests_session ON requests(session_file)",
        ),
        (
            "tool_calls_time",
            "CREATE INDEX IF NOT EXISTS tool_calls_time ON tool_calls(timestamp DESC,id DESC)",
        ),
        (
            "request_tools_request",
            "CREATE INDEX IF NOT EXISTS request_tools_request ON request_tools(request_id)",
        ),
        (
            "hook_runs_time",
            "CREATE INDEX IF NOT EXISTS hook_runs_time ON hook_runs(timestamp DESC,id DESC)",
        ),
        (
            "hook_runs_event",
            "CREATE INDEX IF NOT EXISTS hook_runs_event ON hook_runs(event,timestamp DESC)",
        ),
        (
            "hook_runs_session",
            "CREATE INDEX IF NOT EXISTS hook_runs_session ON hook_runs(session_file)",
        ),
    ] {
        changed |= !index_exists(&tx, name)?;
        tx.execute_batch(ddl)?;
    }
    // `tool_calls_error_time` once served the tool failure list of the Errors page; that list and its
    // aggregation are gone, so legacy databases drop it here idempotently instead of keeping a
    // deprecated index that only slows writes down.
    if index_exists(&tx, "tool_calls_error_time")? {
        tx.execute_batch("DROP INDEX IF EXISTS tool_calls_error_time;")?;
        changed = true;
    }
    let mut requests = table_columns(&tx, "requests")?;
    changed |= ensure_column(
        &tx,
        "requests",
        &mut requests,
        "cache_write_tokens",
        "INTEGER",
    )?;
    changed |= ensure_column(
        &tx,
        "requests",
        &mut requests,
        "reasoning_tokens",
        "INTEGER",
    )?;
    changed |= ensure_column(&tx, "requests", &mut requests, "cost_json", "TEXT")?;
    changed |= ensure_column(&tx, "requests", &mut requests, "rate_json", "TEXT")?;
    let mut tool_calls = table_columns(&tx, "tool_calls")?;
    changed |= ensure_column(
        &tx,
        "tool_calls",
        &mut tool_calls,
        "result_chars",
        "INTEGER",
    )?;
    if changed {
        // Give the planner statistics only when the new structure first appears; later opens never
        // write to the database.
        tx.execute_batch("ANALYZE requests; ANALYZE tool_calls; ANALYZE hook_runs;")?;
    }
    tx.commit()?;
    Ok(())
}

fn hook_event_check() -> String {
    let events = HookEvent::ALL
        .map(|event| format!("'{}'", event.as_str()))
        .join(",");
    format!("CHECK(event IN ({events}))")
}

fn hook_runs_schema(conn: &Connection) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type='table' AND name='hook_runs'",
        [],
        |row| row.get(0),
    )
    .optional()
}

fn ensure_hook_runs(tx: &Transaction<'_>) -> Result<bool> {
    let event_check = hook_event_check();
    // Recheck inside the write transaction in case another process has already upgraded the table.
    let schema = hook_runs_schema(tx)?;
    if schema
        .as_ref()
        .is_some_and(|sql| sql.contains(&event_check))
    {
        return Ok(false);
    }
    let table = if schema.is_some() {
        "hook_runs_new"
    } else {
        "hook_runs"
    };
    tx.execute_batch(&format!(
        "CREATE TABLE {table} (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            timestamp INTEGER NOT NULL,
            session_file TEXT NOT NULL,
            project TEXT NOT NULL,
            cwd TEXT NOT NULL,
            event TEXT NOT NULL {event_check},
            tool TEXT,
            status TEXT NOT NULL CHECK(status IN ('ok','blocked','error')),
            modified INTEGER NOT NULL DEFAULT 0,
            duration_ms REAL NOT NULL
        );"
    ))?;
    if schema.is_some() {
        // SQLite requires rebuilding the table to change a CHECK constraint. Preserve the sequence
        // even if the highest IDs have been deleted. The caller recreates the indexes before commit.
        tx.execute_batch(
            "INSERT INTO hook_runs_new
                 (id,timestamp,session_file,project,cwd,event,tool,status,modified,duration_ms)
             SELECT id,timestamp,session_file,project,cwd,event,tool,status,modified,duration_ms
             FROM hook_runs;
             UPDATE sqlite_sequence
             SET seq=max(seq,COALESCE((SELECT seq FROM sqlite_sequence WHERE name='hook_runs'),0))
             WHERE name='hook_runs_new';
             DROP TABLE hook_runs;
             ALTER TABLE hook_runs_new RENAME TO hook_runs;",
        )?;
    }
    Ok(true)
}

/// Read-only check that tables, indexes, added columns and the hook event constraint are all ready
/// and that retired indexes are gone.
fn schema_current(conn: &Connection) -> Result<bool> {
    let mut tables = Vec::with_capacity(TABLES.len());
    let mut indexes = Vec::with_capacity(INDEXES.len());
    {
        let mut statement = conn.prepare("SELECT type,name FROM sqlite_master")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let kind: String = row.get(0)?;
            let name: String = row.get(1)?;
            match kind.as_str() {
                "table" => tables.push(name),
                "index" => indexes.push(name),
                _ => {}
            }
        }
    }
    let missing = TABLES
        .iter()
        .any(|expected| !tables.iter().any(|table| table == expected))
        || INDEXES
            .iter()
            .any(|expected| !indexes.iter().any(|index| index == expected))
        || DEPRECATED_INDEXES
            .iter()
            .any(|retired| indexes.iter().any(|index| index == retired));
    if missing {
        return Ok(false);
    }
    for (table, expected) in COLUMNS {
        let columns = table_columns(conn, table)?;
        if expected
            .iter()
            .any(|column| !columns.iter().any(|name| name == column))
        {
            return Ok(false);
        }
    }
    Ok(hook_runs_schema(conn)?.is_some_and(|sql| sql.contains(&hook_event_check())))
}

fn index_exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1",
        [name],
        |_| Ok(()),
    )
    .optional()
    .map(|found| found.is_some())
}

pub(super) fn table_columns(conn: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(columns)
}

pub(super) fn ensure_column(
    conn: &Connection,
    table: &str,
    columns: &mut Vec<String>,
    column: &str,
    kind: &str,
) -> rusqlite::Result<bool> {
    if columns.iter().any(|name| name == column) {
        return Ok(false);
    }
    conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))?;
    columns.push(column.to_owned());
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::*;
    use super::*;
    use crate::{
        COLUMNS, CostSnapshot, Range, RateSnapshot, SessionScope, Store, ToolCall, ToolStatus,
        activity, latest_sql, session_requests_sql,
    };
    use rusqlite::params;
    use serde_json::{Value, json};
    use std::path::Path;

    #[test]
    fn stats_schema_upgrades_legacy_hook_events_without_losing_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stats.db");
        let store = open_store(&path).unwrap();
        store
            .conn
            .execute_batch(
                "DROP TABLE hook_runs;
                 CREATE TABLE hook_runs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    timestamp INTEGER NOT NULL,
                    session_file TEXT NOT NULL,
                    project TEXT NOT NULL,
                    cwd TEXT NOT NULL,
                    event TEXT NOT NULL CHECK(event IN ('UserPromptSubmit','PreToolUse','PostToolUse','PostToolUseFailure','Stop')),
                    tool TEXT,
                    status TEXT NOT NULL CHECK(status IN ('ok','blocked','error')),
                    modified INTEGER NOT NULL DEFAULT 0,
                    duration_ms REAL NOT NULL
                 );
                 CREATE INDEX hook_runs_time ON hook_runs(timestamp DESC,id DESC);
                 CREATE INDEX hook_runs_event ON hook_runs(event,timestamp DESC);
                 CREATE INDEX hook_runs_session ON hook_runs(session_file);
                 INSERT INTO hook_runs VALUES
                    (3,1000,'/sessions/old.zst','project','/work/project','PreToolUse','Bash','blocked',1,2.5),
                    (9,1001,'/sessions/old.zst','project','/work/project','Stop',NULL,'ok',0,1.0);
                 DELETE FROM hook_runs WHERE id=9;",
            )
            .unwrap();
        drop(store);

        let mut store = open_store(&path).unwrap();
        store
            .hook(&crate::HookRun {
                session_file: Path::new("/sessions/new.zst"),
                cwd: Path::new("/work/project"),
                event: pp_config::config::HookEvent::SessionStart,
                tool: None,
                status: crate::HookStatus::Ok,
                modified: false,
                timestamp: 2000,
                duration_ms: 4.0,
            })
            .unwrap();
        drop(store);

        let store = open_store(&path).unwrap();
        let mut statement = store
            .conn
            .prepare("SELECT id,event,status,tool,modified,duration_ms FROM hook_runs ORDER BY id")
            .unwrap();
        let runs = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, bool>(4)?,
                    row.get::<_, f64>(5)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            runs,
            [
                (
                    3,
                    "PreToolUse".into(),
                    "blocked".into(),
                    Some("Bash".into()),
                    true,
                    2.5
                ),
                (10, "SessionStart".into(), "ok".into(), None, false, 4.0),
            ]
        );
    }

    #[test]
    fn stats_schema_index_restore_and_idempotency() {
        {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("stats.db");
            let mut store = open_store(&path).unwrap();
            for (key, status) in [
                ("failed-one", "failed"),
                ("ok", "ok"),
                ("aborted", "aborted"),
                ("failed-two", "failed"),
            ] {
                let mut record = fixture(key, 1000);
                record.status = status.into();
                record.error_message = (status == "failed").then(|| format!("{key} error"));
                store
                    .insert(&record, &json!({"text":format!("{key} full output")}))
                    .unwrap();
            }
            store
                .link("failed-one", Path::new("/missing/session.jsonl"))
                .unwrap();
            let errors = store.errors(Range::All, 2000, 50).unwrap();
            assert_eq!(errors["requests"].as_array().unwrap().len(), 2);
            let latest = serde_json::to_value(store.latest(0, 2000, 500).unwrap()).unwrap();
            let details = (1..=4)
                .map(|id| store.detail(id).unwrap().unwrap())
                .collect::<Vec<_>>();
            store
                .conn
                .execute_batch("DROP INDEX requests_failed_time;")
                .unwrap();
            drop(store);
            for _ in 0..2 {
                let store = open_store(&path).unwrap();
                assert_eq!(store.errors(Range::All, 2000, 50).unwrap(), errors);
                assert_eq!(
                    serde_json::to_value(store.latest(0, 2000, 500).unwrap()).unwrap(),
                    latest
                );
                for (id, detail) in (1..=4).zip(&details) {
                    assert_eq!(&store.detail(id).unwrap().unwrap(), detail);
                }
            }
        }
        {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("stats.db");
            let mut store = open_store(&path).unwrap();
            let mut priced = fixture("priced", 1000);
            priced.cost = Some(CostSnapshot {
                input: 0.25,
                cache_read: 0.25,
                cache_write: 0.25,
                output: 0.25,
            });
            priced.rates = Some(RateSnapshot {
                input: 2.0,
                cached_input: 0.2,
                cache_write: None,
                output: 8.0,
            });
            store.insert(&priced, &Value::Null).unwrap();
            store
                .insert(&fixture("legacy", 1001), &Value::Null)
                .unwrap();
            // Snapshots written at collection time can be read by the list and the detail views.
            assert_eq!(
            store
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM requests WHERE cost_json IS NOT NULL AND rate_json IS NOT NULL",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            1
        );
            let detail = store.detail(1).unwrap().unwrap();
            assert_eq!(detail["request"]["cost"], 1.0);
            assert_eq!(detail["request"]["cost_components"]["cache_write"], 0.25);
            assert_eq!(
                store.latest(0, 1000, 1).unwrap()[0].rates().unwrap().input,
                2.0
            );
            let session = dir.path().join("session.jsonl");
            store
                .tool(&ToolCall {
                    request_key: Some("priced"),
                    session_file: &session,
                    call_id: "call-1",
                    tool: "bash",
                    status: ToolStatus::Error,
                    error_message: Some("boom"),
                    timestamp: 1000,
                    duration_ms: 5.0,
                    result_chars: Some(12),
                })
                .unwrap();
            store
                .hook(&crate::HookRun {
                    session_file: &session,
                    cwd: dir.path(),
                    event: pp_config::config::HookEvent::PreToolUse,
                    tool: Some("bash"),
                    status: crate::HookStatus::Ok,
                    modified: false,
                    timestamp: 1000,
                    duration_ms: 4.0,
                })
                .unwrap();
            // Simulate a legacy database: the new indexes, the deprecated index and the cost snapshot
            // columns are all in an unexpected state.
            store
            .conn
            .execute_batch(
                "DROP INDEX requests_session;
                 DROP INDEX hook_runs_time;
                 DROP INDEX hook_runs_session;
                 CREATE INDEX tool_calls_error_time ON tool_calls(timestamp DESC,id DESC) WHERE status='error';
                 ALTER TABLE requests DROP COLUMN cost_json; ALTER TABLE requests DROP COLUMN rate_json;
                 ALTER TABLE tool_calls DROP COLUMN result_chars;",
            )
            .unwrap();
            drop(store);

            let store = open_store(&path).unwrap();
            assert!(
                table_columns(&store.conn, "tool_calls")
                    .unwrap()
                    .contains(&"result_chars".to_owned())
            );
            assert_eq!(
                store
                    .conn
                    .query_row(
                        "SELECT result_chars FROM tool_calls WHERE call_id='call-1'",
                        [],
                        |row| row.get::<_, Option<i64>>(0)
                    )
                    .unwrap(),
                None
            );
            let indexes = |table: &str| -> Vec<String> {
                let mut statement = store
                    .conn
                    .prepare(&format!("PRAGMA index_list({table})"))
                    .unwrap();
                statement
                    .query_map([], |row| row.get::<_, String>(1))
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap()
            };
            assert!(indexes("requests").contains(&"requests_session".to_owned()));
            assert!(indexes("requests").contains(&"requests_time".to_owned()));
            // The deprecated partial index is dropped when reopening and is never recreated.
            assert!(
                !indexes("tool_calls").contains(&"tool_calls_error_time".to_owned()),
                "a deprecated index in a legacy database must be dropped"
            );
            assert!(indexes("tool_calls").contains(&"tool_calls_time".to_owned()));
            assert!(indexes("hook_runs").contains(&"hook_runs_time".to_owned()));
            assert!(indexes("hook_runs").contains(&"hook_runs_event".to_owned()));
            assert!(indexes("hook_runs").contains(&"hook_runs_session".to_owned()));
            let columns = table_columns(&store.conn, "requests").unwrap();
            assert!(columns.iter().any(|name| name == "cost_json"));
            assert!(columns.iter().any(|name| name == "rate_json"));
            assert_eq!(
                store
                    .conn
                    .query_row("SELECT COUNT(*) FROM requests", [], |row| row
                        .get::<_, i64>(0))
                    .unwrap(),
                2
            );
            // Historical rows are kept; after adding the columns their cost snapshots are all NULL and
            // count as unpriced.
            assert_eq!(
                store
                    .conn
                    .query_row("SELECT COUNT(*) FROM requests", [], |row| row
                        .get::<_, i64>(0))
                    .unwrap(),
                2
            );
            assert_eq!(
                store
                    .conn
                    .query_row(
                        "SELECT COUNT(*) FROM requests WHERE cost_json IS NULL",
                        [],
                        |row| row.get::<_, i64>(0),
                    )
                    .unwrap(),
                2
            );
            let summary = store.analytics(Range::All, 2000).unwrap();
            assert_eq!(summary["summary"]["requests"], 2);
            assert_eq!(summary["summary"]["priced"], 0);
            assert_eq!(summary["summary"]["unpriced"], 2);
            assert!(summary["summary"]["cost"].is_null());
            // The open that completes the structure gives the planner statistics.
            for table in ["requests", "tool_calls", "hook_runs"] {
                assert!(
                    store
                        .conn
                        .query_row(
                            "SELECT COUNT(*) FROM sqlite_stat1 WHERE tbl=?1",
                            [table],
                            |row| row.get::<_, i64>(0),
                        )
                        .unwrap()
                        > 0,
                    "{table} is missing ANALYZE statistics"
                );
            }
            // The version number is no longer read or written.
            assert_eq!(
                store
                    .conn
                    .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                    .unwrap(),
                0
            );
            let structure = |store: &Store| -> Vec<String> {
                let mut statement = store
                    .conn
                    .prepare("SELECT type,name,sql FROM sqlite_master ORDER BY type,name")
                    .unwrap();
                statement
                    .query_map([], |row| {
                        Ok(format!(
                            "{}:{}:{}",
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, Option<String>>(2)?.unwrap_or_default()
                        ))
                    })
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap()
            };
            let before = structure(&store);
            drop(store);
            let store = open_store(&path).unwrap();
            // Reopening with a complete structure does not change the schema.
            assert_eq!(structure(&store), before);
        }
    }

    #[test]
    fn stats_schema_probe_and_index_query_plans() {
        {
            let fresh = || {
                let dir = tempfile::tempdir().unwrap();
                let store = open_store(&dir.path().join("stats.db")).unwrap();
                (dir, store)
            };
            // The shape of a fresh database must be detected as complete; drifting constants or DDL
            // would make steady-state opens write to the database again.
            let (_dir, store) = fresh();
            assert!(schema_current(&store.conn).unwrap());
            drop(store);
            for drift in [
                "DROP TABLE hook_runs;",
                "DROP TABLE request_contexts;",
                "DROP INDEX requests_time;",
                "DROP INDEX requests_session;",
                "DROP INDEX hook_runs_event;",
                "ALTER TABLE requests DROP COLUMN rate_json;",
                "ALTER TABLE requests DROP COLUMN cache_write_tokens;",
                "ALTER TABLE requests DROP COLUMN reasoning_tokens;",
                "ALTER TABLE tool_calls DROP COLUMN result_chars;",
                "CREATE INDEX tool_calls_error_time ON tool_calls(timestamp DESC,id DESC) WHERE status='error';",
            ] {
                let (_dir, store) = fresh();
                store.conn.execute_batch(drift).unwrap();
                assert!(!schema_current(&store.conn).unwrap(), "{drift}");
            }
        }
        {
            let dir = tempfile::tempdir().unwrap();
            let mut store = open_store(&dir.path().join("stats.db")).unwrap();
            let now = 1_800_000_000_000;
            let root = "root.zst";
            let child = "root.subagents/sessions/child.zst";
            for n in 0..200 {
                let mut record = fixture(&format!("request-{n}"), now - n * 60_000);
                // A real database holds only a few rows per session; keep a few for the root session and
                // its subagent each and put the rest into other sessions.
                record.session_file = Some(match n {
                    0..=3 => root.to_owned(),
                    4..=7 => child.to_owned(),
                    _ => format!("other-{n}.zst"),
                });
                if n % 20 == 0 {
                    record.status = "failed".into();
                    record.error_message = Some("HTTP 500".into());
                }
                store.insert(&record, &Value::Null).unwrap();
            }
            for n in 0..100 {
                let call_id = format!("call-{n}");
                let session = match n {
                    0..=3 => root.to_owned(),
                    4..=7 => child.to_owned(),
                    _ => format!("other-{n}.zst"),
                };
                store
                    .tool(&ToolCall {
                        request_key: Some("request-0"),
                        session_file: Path::new(&session),
                        call_id: &call_id,
                        tool: "bash",
                        status: if n % 10 == 0 {
                            ToolStatus::Error
                        } else {
                            ToolStatus::Ok
                        },
                        error_message: None,
                        timestamp: now - n * 60_000,
                        duration_ms: 12.0,
                        result_chars: None,
                    })
                    .unwrap();
            }
            store
                .conn
                .execute_batch("ANALYZE requests; ANALYZE tool_calls;")
                .unwrap();
            let scope =
                SessionScope::new(root.to_owned(), "root.subagents/sessions/".to_owned()).unwrap();
            let since = Range::Day.since(now);

            let latest = query_plan(&store.conn, &latest_sql(), params![since, now, 12_i64]);
            assert!(latest.contains("requests_time"), "{latest}");
            assert!(!latest.contains("SCAN requests"), "{latest}");

            let session = query_plan(
                &store.conn,
                &session_requests_sql(COLUMNS),
                params![scope.root, scope.prefix, scope.upper],
            );
            assert!(session.contains("requests_session"), "{session}");
            assert!(!session.contains("SCAN requests"), "{session}");

            let failed = query_plan(
                &store.conn,
                &activity::failed_requests_sql(),
                params![since, now, 50_i64],
            );
            assert!(failed.contains("requests_failed_time"), "{failed}");
            assert!(!failed.contains("SCAN requests"), "{failed}");

            let trace_tools = query_plan(
                &store.conn,
                &activity::trace_tools_sql(),
                params![scope.root, scope.prefix, scope.upper],
            );
            assert!(
                trace_tools.contains("sqlite_autoindex_tool_calls_1"),
                "{trace_tools}"
            );
            assert!(!trace_tools.contains("SCAN tool_calls"), "{trace_tools}");

            // `range=all` starts from the lower time bound 0; record the actual plan so the report can say
            // whether it degrades to a full table scan.
            for (name, plan) in [
                (
                    "latest",
                    query_plan(&store.conn, &latest_sql(), params![0_i64, now, 12_i64]),
                ),
                (
                    "failed",
                    query_plan(
                        &store.conn,
                        &activity::failed_requests_sql(),
                        params![0_i64, now, 50_i64],
                    ),
                ),
            ] {
                eprintln!("range=all {name} plan:\n{plan}");
            }
        }
    }

    /// Fetches the plan text of `EXPLAIN QUERY PLAN` (the `detail` column).
    fn query_plan(conn: &Connection, sql: &str, parameters: impl rusqlite::Params) -> String {
        let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        statement
            .query_map(parameters, |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join("\n")
    }
}
