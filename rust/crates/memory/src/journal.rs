//! Content-free usage journal.
//!
//! One row per chat request with what the harness did, never what was
//! said: model, engine, route class, thinking setting, tool names, argument
//! key names, rule decision codes, error categories, turns, latency and
//! outcome. No prompts, answers, argument values or tool results.
//!
//! It lives in its own SQLite file (`data/db/usage-journal.db`), outside the
//! backed-up database. Rows older than 90 days are folded into daily counts.
//! Nothing in Pivon acts on it: it is there to be inspected, and the user can
//! clear it.

use anyhow::Result;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;

/// Days of detail rows kept before they become daily counts.
pub const DETAIL_DAYS: i64 = 90;

/// One request, without content.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RequestRecord {
    pub at_unix_ms: i64,
    /// Local date, `YYYY-MM-DD`.
    pub day: String,
    pub model: String,
    pub engine: String,
    /// structural or general.
    pub route: String,
    /// off or on:<level>.
    pub thinking: String,
    /// Tool names called, in order.
    pub tools: Vec<String>,
    /// `tool:key1,key2` per call (key names only).
    pub argument_keys: Vec<String>,
    /// Rule decision codes and stops, in order.
    pub signals: Vec<String>,
    /// Categories of failed tool calls (`invalid_arguments`, `not_found`, ...).
    pub error_categories: Vec<String>,
    pub turns: u32,
    pub latency_ms: u64,
    /// answered, error or cancelled.
    pub outcome: String,
    /// Sum of prompt tokens reported across model requests in this turn.
    #[serde(default)]
    pub prompt_tokens: Option<u64>,
    /// Sum of KV-cached prompt tokens reported across model requests in this turn.
    #[serde(default)]
    pub cached_tokens: Option<u64>,
}

pub struct UsageJournal {
    connection: Mutex<Connection>,
}

/// A folded count: day, model, route, signal, count.
#[cfg(test)]
pub type DailyCount = (String, String, String, String, i64);

impl UsageJournal {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path)?;
        connection.busy_timeout(std::time::Duration::from_secs(2))?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS request_outcomes (
                id INTEGER PRIMARY KEY,
                at_unix_ms INTEGER NOT NULL,
                day TEXT NOT NULL,
                record TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS request_outcomes_day ON request_outcomes(day);
            CREATE TABLE IF NOT EXISTS daily_counts (
                day TEXT NOT NULL,
                model TEXT NOT NULL,
                route TEXT NOT NULL,
                signal TEXT NOT NULL,
                count INTEGER NOT NULL,
                PRIMARY KEY (day, model, route, signal)
            );",
        )?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.connection
            .lock()
            .map_err(|_| anyhow::anyhow!("usage journal lock poisoned"))
    }

    /// Store one request and fold rows older than `DETAIL_DAYS` before
    /// `today` into daily counts.
    pub fn record(&self, record: &RequestRecord) -> Result<()> {
        let connection = self.lock()?;
        connection.execute(
            "INSERT INTO request_outcomes (at_unix_ms, day, record) VALUES (?1, ?2, ?3)",
            params![
                record.at_unix_ms,
                record.day,
                serde_json::to_string(record)?
            ],
        )?;
        let cutoff = record.at_unix_ms - DETAIL_DAYS * 86_400_000;
        fold_older_than(&connection, cutoff)
    }

    /// Count a signal that is not part of a request (memory Save/Dismiss).
    pub fn count_signal(&self, day: &str, model: &str, route: &str, signal: &str) -> Result<()> {
        let connection = self.lock()?;
        bump(&connection, day, model, route, signal)
    }

    /// Detail rows, oldest first.
    #[cfg(test)]
    pub fn records(&self) -> Result<Vec<RequestRecord>> {
        let connection = self.lock()?;
        let mut statement =
            connection.prepare("SELECT record FROM request_outcomes ORDER BY id")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// Folded counts: (day, model, route, signal, count).
    #[cfg(test)]
    pub fn daily_counts(&self) -> Result<Vec<DailyCount>> {
        let connection = self.lock()?;
        let mut statement = connection.prepare(
            "SELECT day, model, route, signal, count FROM daily_counts ORDER BY day, model, route, signal",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?;
        rows.map(|row| Ok(row?)).collect()
    }

    /// Delete everything (Settings > Data > Clean up).
    pub fn clear(&self) -> Result<()> {
        let connection = self.lock()?;
        connection.execute_batch("DELETE FROM request_outcomes; DELETE FROM daily_counts;")?;
        Ok(())
    }
}

fn bump(connection: &Connection, day: &str, model: &str, route: &str, signal: &str) -> Result<()> {
    connection.execute(
        "INSERT INTO daily_counts (day, model, route, signal, count) VALUES (?1, ?2, ?3, ?4, 1)
         ON CONFLICT(day, model, route, signal) DO UPDATE SET count = count + 1",
        params![day, model, route, signal],
    )?;
    Ok(())
}

fn fold_older_than(connection: &Connection, cutoff_unix_ms: i64) -> Result<()> {
    let old: Vec<(i64, String)> = {
        let mut statement =
            connection.prepare("SELECT id, record FROM request_outcomes WHERE at_unix_ms < ?1")?;
        let rows = statement.query_map([cutoff_unix_ms], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (id, text) in old {
        if let Ok(record) = serde_json::from_str::<RequestRecord>(&text) {
            bump(
                connection,
                &record.day,
                &record.model,
                &record.route,
                "request",
            )?;
            bump(
                connection,
                &record.day,
                &record.model,
                &record.route,
                &format!("outcome:{}", record.outcome),
            )?;
            for signal in &record.signals {
                bump(
                    connection,
                    &record.day,
                    &record.model,
                    &record.route,
                    signal,
                )?;
            }
            for category in &record.error_categories {
                bump(
                    connection,
                    &record.day,
                    &record.model,
                    &record.route,
                    &format!("error:{category}"),
                )?;
            }
        }
        connection.execute("DELETE FROM request_outcomes WHERE id = ?1", [id])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_kept_then_folded_into_daily_counts() {
        let dir = std::env::temp_dir().join(format!("pivon-journal-{}", std::process::id()));
        let journal = UsageJournal::open(&dir.join("usage-journal.db")).unwrap();
        let old = RequestRecord {
            at_unix_ms: 0,
            day: "1970-01-01".into(),
            model: "m.gguf".into(),
            route: "reminders".into(),
            signals: vec!["skipped_repeat".into()],
            error_categories: vec!["invalid_arguments".into()],
            outcome: "answered".into(),
            ..Default::default()
        };
        journal.record(&old).unwrap();
        let now = RequestRecord {
            at_unix_ms: 200 * 86_400_000,
            day: "1970-07-20".into(),
            ..old.clone()
        };
        journal.record(&now).unwrap();
        assert_eq!(journal.records().unwrap(), vec![now]);
        let counts = journal.daily_counts().unwrap();
        let signals: Vec<&str> = counts.iter().map(|c| c.3.as_str()).collect();
        assert_eq!(
            signals,
            vec![
                "error:invalid_arguments",
                "outcome:answered",
                "request",
                "skipped_repeat"
            ]
        );
        journal.clear().unwrap();
        assert!(journal.records().unwrap().is_empty());
        assert!(journal.daily_counts().unwrap().is_empty());
        // Windows cannot delete a database that is still open.
        drop(journal);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
