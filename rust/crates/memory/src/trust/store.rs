use crate::trust::bayesian::{
    calculate_bayesian_smoothed_score, DEFAULT_NEUTRAL_PRIOR, DEFAULT_PRIOR_WEIGHT,
    MAX_TRUST_SCORE, MIN_TRUST_SCORE,
};
use crate::trust::seeds::{get_curated_seed_domains, TrustTier};
use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tracing::{debug, info};

/// Represents a stored domain trust record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrustRecord {
    pub domain: String,
    pub trust_score: f64,
    pub total_ratings: i64,
    pub tier: String,
    pub badge_color: String,
}

impl TrustRecord {
    pub fn new(domain: String, trust_score: f64, total_ratings: i64) -> Self {
        let tier = TrustTier::from_score(trust_score);
        Self {
            domain,
            trust_score: (trust_score * 100.0).round() / 100.0,
            total_ratings,
            tier: tier.label().to_string(),
            badge_color: tier.badge_color_hex().to_string(),
        }
    }

    pub fn neutral(domain: String) -> Self {
        Self::new(domain, DEFAULT_NEUTRAL_PRIOR, 0)
    }
}

/// Normalizes any URL, host, or raw domain string into a clean lowercase domain identifier.
pub fn normalize_domain(input: &str) -> String {
    let mut s = input.trim().to_lowercase();

    // Strip URL protocols
    if let Some(pos) = s.find("://") {
        s = s[(pos + 3)..].to_string();
    }

    // Strip path, query params, and fragments
    if let Some(pos) = s.find(['/', '?', '#', ':']) {
        s = s[..pos].to_string();
    }

    // Strip leading www.
    if s.starts_with("www.") {
        s = s[4..].to_string();
    }

    s.trim_end_matches('.').to_string()
}

/// Thread-safe SQLite store for domain trust scores.
#[derive(Clone)]
pub struct TrustStore {
    conn: Arc<Mutex<Connection>>,
    db_path: PathBuf,
}

impl TrustStore {
    /// Share the active metadata connection, including isolated fixture stores.
    pub fn from_metadata_store(metadata: &crate::MetadataStore) -> Result<Self> {
        let db_path = metadata
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("metadata connection lock poisoned"))?
            .path()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(":memory:"));
        let store = Self {
            conn: metadata.conn.clone(),
            db_path,
        };
        store.ensure_seeded()?;
        Ok(store)
    }

    /// Opens or creates the SQLite trust store at the specified path.
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self> {
        let db_path_buf = db_path.as_ref().to_path_buf();
        if let Some(parent) = db_path_buf.parent() {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("Failed to create parent directory for {:?}", db_path_buf)
            })?;
        }

        let conn = Connection::open(&db_path_buf)
            .with_context(|| format!("Failed to open SQLite database at {:?}", db_path_buf))?;

        // Initialize schema
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS source_trust (
                 domain TEXT PRIMARY KEY,
                 trust_score REAL NOT NULL,
                 total_ratings INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_source_trust_score ON source_trust(trust_score DESC);",
        )?;

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: db_path_buf,
        };

        // Seed initial domains if empty
        store.ensure_seeded()?;

        Ok(store)
    }

    /// Open default database at `data/db/piertanova.db`
    pub fn open_default() -> Result<Self> {
        let default_path = PathBuf::from("data/db/piertanova.db");
        Self::open(default_path)
    }

    /// Open in-memory store for testing
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS source_trust (
                 domain TEXT PRIMARY KEY,
                 trust_score REAL NOT NULL,
                 total_ratings INTEGER NOT NULL
             );",
        )?;

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: PathBuf::from(":memory:"),
        };
        store.ensure_seeded()?;
        Ok(store)
    }

    /// Returns the database path
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Seed default curated domains if the table is currently empty.
    pub fn ensure_seeded(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let count: i64 =
            conn.query_row("SELECT COUNT(*) FROM source_trust;", [], |row| row.get(0))?;

        if count == 0 {
            debug!("Seeding initial curated domains into source_trust table...");
            let mut stmt = conn.prepare(
                "INSERT OR IGNORE INTO source_trust (domain, trust_score, total_ratings) VALUES (?1, ?2, ?3);",
            )?;

            for (domain, score, weight) in get_curated_seed_domains() {
                stmt.execute(params![domain, score, weight])?;
            }
            info!(
                "Successfully seeded {} domains into source_trust.",
                get_curated_seed_domains().len()
            );
        }
        Ok(())
    }

    /// Looks up the trust record for a given domain or URL.
    /// If not present, returns a neutral prior (5.0) record with 0 ratings.
    pub fn get_domain_trust(&self, raw_domain: &str) -> Result<TrustRecord> {
        let domain = normalize_domain(raw_domain);
        if domain.is_empty() {
            return Ok(TrustRecord::neutral(String::new()));
        }

        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT domain, trust_score, total_ratings FROM source_trust WHERE domain = ?1;",
        )?;

        let result = stmt.query_row(params![domain], |row| {
            Ok(TrustRecord::new(row.get(0)?, row.get(1)?, row.get(2)?))
        });

        match result {
            Ok(record) => Ok(record),
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                // If it's a subdomain, attempt fallback to root domain (e.g. blog.example.com -> example.com)
                if let Some(root) = domain.split_once('.').map(|(_, rest)| rest) {
                    if root.contains('.') {
                        let mut root_stmt = conn.prepare(
                            "SELECT domain, trust_score, total_ratings FROM source_trust WHERE domain = ?1;",
                        )?;
                        if let Ok(root_record) = root_stmt.query_row(params![root], |row| {
                            Ok(TrustRecord::new(domain.clone(), row.get(1)?, row.get(2)?))
                        }) {
                            return Ok(root_record);
                        }
                    }
                }
                Ok(TrustRecord::neutral(domain))
            }
            Err(e) => Err(anyhow::anyhow!("SQLite lookup error for {}: {}", domain, e)),
        }
    }

    /// Records a new rating feedback for a domain and applies Bayesian smoothing.
    pub fn record_rating(&self, raw_domain: &str, new_rating: f64) -> Result<TrustRecord> {
        let domain = normalize_domain(raw_domain);
        if domain.is_empty() {
            anyhow::bail!("Cannot record rating for empty domain.");
        }

        let current = self.get_domain_trust(&domain)?;
        let (smoothed_score, updated_count) = calculate_bayesian_smoothed_score(
            current.trust_score,
            current.total_ratings,
            new_rating,
            DEFAULT_NEUTRAL_PRIOR,
            DEFAULT_PRIOR_WEIGHT,
        );

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO source_trust (domain, trust_score, total_ratings)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(domain) DO UPDATE SET
                 trust_score = excluded.trust_score,
                 total_ratings = excluded.total_ratings;",
            params![domain, smoothed_score, updated_count],
        )?;

        Ok(TrustRecord::new(domain, smoothed_score, updated_count))
    }

    /// Explicitly sets or overrides a domain's trust score.
    pub fn set_domain_trust(
        &self,
        raw_domain: &str,
        score: f64,
        count: Option<i64>,
    ) -> Result<TrustRecord> {
        let domain = normalize_domain(raw_domain);
        if domain.is_empty() {
            anyhow::bail!("Cannot set trust for empty domain.");
        }

        let clamped = score.clamp(MIN_TRUST_SCORE, MAX_TRUST_SCORE);
        let ratings_count = count.unwrap_or(20); // default confidence

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO source_trust (domain, trust_score, total_ratings)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(domain) DO UPDATE SET
                 trust_score = excluded.trust_score,
                 total_ratings = excluded.total_ratings;",
            params![domain, clamped, ratings_count],
        )?;

        Ok(TrustRecord::new(domain, clamped, ratings_count))
    }

    /// Lists domains from the trust store with pagination and optional search filter.
    pub fn list_domains(
        &self,
        limit: usize,
        offset: usize,
        search: Option<&str>,
    ) -> Result<Vec<TrustRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut results = Vec::new();

        if let Some(query) = search.map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let pattern = format!("%{}%", query.to_lowercase());
            let mut stmt = conn.prepare(
                "SELECT domain, trust_score, total_ratings
                 FROM source_trust
                 WHERE domain LIKE ?1
                 ORDER BY trust_score DESC, domain ASC
                 LIMIT ?2 OFFSET ?3;",
            )?;
            let rows = stmt.query_map(params![pattern, limit as i64, offset as i64], |row| {
                Ok(TrustRecord::new(row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
            for r in rows {
                results.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT domain, trust_score, total_ratings
                 FROM source_trust
                 ORDER BY trust_score DESC, domain ASC
                 LIMIT ?1 OFFSET ?2;",
            )?;
            let rows = stmt.query_map(params![limit as i64, offset as i64], |row| {
                Ok(TrustRecord::new(row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
            for r in rows {
                results.push(r?);
            }
        }

        Ok(results)
    }

    /// Delete a domain from the trust database.
    pub fn delete_domain(&self, raw_domain: &str) -> Result<bool> {
        let domain = normalize_domain(raw_domain);
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute(
            "DELETE FROM source_trust WHERE domain = ?1;",
            params![domain],
        )?;
        Ok(affected > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_domain() {
        assert_eq!(
            normalize_domain("https://doc.rust-lang.org/std/vec/index.html"),
            "doc.rust-lang.org"
        );
        assert_eq!(
            normalize_domain("http://www.wikipedia.org/wiki/Rust"),
            "wikipedia.org"
        );
        assert_eq!(normalize_domain("crates.io:443/crates/tokio"), "crates.io");
        assert_eq!(normalize_domain("  GITHUB.COM  "), "github.com");
    }

    #[test]
    fn test_trust_store_in_memory_crud() {
        let store = TrustStore::open_in_memory().expect("Should open in-memory store");

        // Lookup seeded domain
        let rust_doc = store.get_domain_trust("doc.rust-lang.org").unwrap();
        assert_eq!(rust_doc.trust_score, 10.0);
        assert_eq!(rust_doc.tier, "Authoritative");

        // Lookup unknown domain
        let unknown = store
            .get_domain_trust("https://random-new-tech-blog.io/article")
            .unwrap();
        assert_eq!(unknown.trust_score, 5.0);
        assert_eq!(unknown.total_ratings, 0);

        // Record positive rating
        let rated = store.record_rating("random-new-tech-blog.io", 9.0).unwrap();
        assert_eq!(rated.trust_score, 6.0);
        assert_eq!(rated.total_ratings, 1);

        // List domains
        let list = store.list_domains(10, 0, None).unwrap();
        assert!(!list.is_empty());

        // Delete domain
        let deleted = store.delete_domain("random-new-tech-blog.io").unwrap();
        assert!(deleted);
    }
}
