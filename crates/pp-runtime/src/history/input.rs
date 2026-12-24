use super::schema::{Store, unavailable};
use anyhow::{Result, ensure};
use rusqlite::Transaction;

pub const INPUT_HISTORY_LIMIT: usize = 200;

/// Keep the newest submissions by insertion order, even if the clock moves backwards.
pub(super) fn trim_inputs(tx: &Transaction<'_>) -> Result<()> {
    tx.execute(
        "DELETE FROM input_history WHERE id <= (
            SELECT id FROM input_history ORDER BY id DESC LIMIT 1 OFFSET ?1
         )",
        [INPUT_HISTORY_LIMIT as i64],
    )
    .map_err(unavailable)?;
    Ok(())
}

const BLANK_INPUT: &str = "History input text is blank.";

/// One accepted persistent input body; `id` is an increasing cursor for paged reads.
pub struct InputEntry {
    pub id: i64,
    pub text: String,
    pub images: Vec<crate::user_input::Image>,
    pub created_at_ms: i64,
}

impl Store {
    #[cfg(test)]
    pub(crate) fn append_input(&mut self, text: &str, created_at_ms: i64) -> Result<i64> {
        self.append_input_images(text, &[], created_at_ms)
    }

    /// Repeated submissions are separate events. Append and eviction commit together.
    pub fn append_input_images(
        &mut self,
        text: &str,
        images: &[crate::user_input::Image],
        created_at_ms: i64,
    ) -> Result<i64> {
        ensure!(!text.trim().is_empty(), BLANK_INPUT);
        let images = serde_json::to_string(images).map_err(unavailable)?;
        let tx = self.conn.transaction().map_err(unavailable)?;
        tx.execute(
            "INSERT INTO input_history(text,created_at_ms,images) VALUES (?1,?2,?3)",
            rusqlite::params![text, created_at_ms, images],
        )
        .map_err(unavailable)?;
        let id = tx.last_insert_rowid();
        trim_inputs(&tx)?;
        tx.commit().map_err(unavailable)?;
        Ok(id)
    }

    /// Returns the latest global page before the exclusive cursor, oldest first.
    pub fn load_inputs(&self, before_id: Option<i64>, limit: usize) -> Result<Vec<InputEntry>> {
        let limit = limit.min(INPUT_HISTORY_LIMIT);
        let mut statement = self
            .conn
            .prepare(
                "SELECT id,text,images,created_at_ms FROM input_history
                 WHERE ?1 IS NULL OR id<?1
                 ORDER BY id DESC LIMIT ?2",
            )
            .map_err(unavailable)?;
        let rows = statement
            .query_map(rusqlite::params![before_id, limit as i64], |row| {
                Ok(InputEntry {
                    id: row.get(0)?,
                    text: row.get(1)?,
                    images: serde_json::from_str(&row.get::<_, String>(2)?)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    created_at_ms: row.get(3)?,
                })
            })
            .map_err(unavailable)?;
        let mut entries = Vec::with_capacity(limit);
        for entry in rows {
            entries.push(entry.map_err(unavailable)?);
        }
        entries.reverse();
        Ok(entries)
    }

    /// Searches recent input history across projects, newest first, deduplicating identical text.
    /// Multi-word queries require every whitespace-separated term to appear (ASCII case-insensitive).
    pub fn search_inputs(&self, query: &str, limit: usize) -> Result<Vec<InputEntry>> {
        let limit = limit.min(INPUT_HISTORY_LIMIT);
        let terms: Vec<String> = query
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .collect();
        let mut statement = self
            .conn
            .prepare(
                "SELECT id,text,images,created_at_ms FROM input_history ORDER BY id DESC LIMIT ?1",
            )
            .map_err(unavailable)?;
        let rows = statement
            .query_map([INPUT_HISTORY_LIMIT as i64], |row| {
                Ok(InputEntry {
                    id: row.get(0)?,
                    text: row.get(1)?,
                    images: serde_json::from_str(&row.get::<_, String>(2)?)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    created_at_ms: row.get(3)?,
                })
            })
            .map_err(unavailable)?;
        let mut seen = std::collections::HashSet::new();
        let mut results = Vec::new();
        for row in rows {
            let entry = row.map_err(unavailable)?;
            if !terms.is_empty() {
                let lower = entry.text.to_ascii_lowercase();
                if !terms.iter().all(|term| lower.contains(term.as_str())) {
                    continue;
                }
            }
            if !seen.insert(entry.text.clone()) {
                continue;
            }
            results.push(entry);
            if results.len() >= limit {
                break;
            }
        }
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{count, temp_store};
    use super::*;

    #[test]
    fn input_history_pagination_and_repeated_submissions() {
        let (_root, mut store) = temp_store("history.db");
        // Include an ideographic space to check Unicode whitespace rejection.
        for text in ["", "   ", "\n\t ", "  \u{3000}  "] {
            let error = store.append_input(text, 0).unwrap_err();
            assert_eq!(error.to_string(), BLANK_INPUT);
        }
        let mut ids = Vec::new();
        for text in ["first slash", "second", "duplicate", "duplicate", "fifth"] {
            ids.push(store.append_input(text, 1000).unwrap());
        }
        let page = store.load_inputs(None, 3).unwrap();
        assert_eq!(
            page.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            ids[2..]
        );
        assert_eq!(
            page.iter()
                .map(|entry| entry.text.as_str())
                .collect::<Vec<_>>(),
            ["duplicate", "duplicate", "fifth"]
        );
        let older = store.load_inputs(Some(page[0].id), 3).unwrap();
        assert_eq!(
            older
                .iter()
                .map(|entry| entry.text.as_str())
                .collect::<Vec<_>>(),
            ["first slash", "second"]
        );
        assert!(store.load_inputs(Some(ids[0]), 10).unwrap().is_empty());
        assert!(store.load_inputs(None, 0).unwrap().is_empty());
    }

    #[test]
    fn input_history_caps_writes_across_connections() {
        let (root, mut store) = temp_store("history.db");
        let mut other = Store::open(&root.path().join("history.db")).unwrap();
        for index in 0..205 {
            let writer = if index % 2 == 0 {
                &mut store
            } else {
                &mut other
            };
            writer
                .append_input(&format!("line {index}"), 3000 - index)
                .unwrap();
        }
        assert_eq!(
            count(&store.conn, "SELECT COUNT(*) FROM input_history"),
            200
        );
        let first = store.load_inputs(None, 100).unwrap();
        assert_eq!(first.len(), 100);
        assert_eq!(first[0].text, "line 105");
        assert_eq!(first[99].text, "line 204");
        let second = other.load_inputs(Some(first[0].id), 100).unwrap();
        assert_eq!(second.len(), 100);
        assert_eq!(second[0].text, "line 5");
        assert_eq!(second[99].text, "line 104");
        assert!(
            other
                .load_inputs(Some(second[0].id), 100)
                .unwrap()
                .is_empty()
        );
    }
}

#[cfg(test)]
mod image_input_tests {
    use super::super::schema::SCHEMA;
    use super::*;
    #[test]
    fn sqlite_image_history_migrates_v1_and_roundtrips_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let conn = pp_core::sqlite::open(&path).unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute(
            "INSERT INTO input_history(cwd,text,created_at_ms) VALUES ('/project','old',1)",
            [],
        )
        .unwrap();
        drop(conn);
        let mut store = Store::open(&path).unwrap();
        let images = vec![crate::user_input::Image {
            marker: "[图片 1]".into(),
            summary: "fixture 2x3".into(),
            data_url: "data:image/png;base64,AA==".into(),
            source_range: None,
        }];
        store.append_input_images("[图片 1]", &images, 2).unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        let entries = store.load_inputs(None, 100).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].text, "old");
        assert!(entries[0].images.is_empty());
        assert_eq!(entries[1].images, images);
        let version: i64 = store
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 4);
    }
}
