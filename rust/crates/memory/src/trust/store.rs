use crate::trust::bayesian::{
    calculate_bayesian_score, DEFAULT_NEUTRAL_PRIOR, DEFAULT_PRIOR_WEIGHT, MAX_TRUST_SCORE,
    MIN_TRUST_SCORE,
};
use crate::trust::seeds::{get_curated_seed_domains, TrustTier};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::{debug, info};

const TRUST_SCHEMA_VERSION: i64 = 1;

const TRUST_TABLE_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS source_trust (
        domain TEXT PRIMARY KEY,
        trust_score REAL NOT NULL,
        total_ratings INTEGER NOT NULL,
        feedback_sum REAL NOT NULL DEFAULT 0.0,
        feedback_count INTEGER NOT NULL DEFAULT 0,
        prior_score REAL NOT NULL DEFAULT 5.0,
        prior_weight REAL NOT NULL DEFAULT 3.0,
        statistics_version INTEGER NOT NULL DEFAULT 1
    );
    CREATE TABLE IF NOT EXISTS domain_preferences (
        domain TEXT PRIMARY KEY,
        preference INTEGER NOT NULL CHECK (preference IN (-1, 1))
    );
    CREATE INDEX IF NOT EXISTS idx_source_trust_score ON source_trust(trust_score DESC);
";

fn initialize_schema(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;",
    )?;
    conn.execute_batch(TRUST_TABLE_SCHEMA)?;
    migrate_legacy_schema(conn)
}

fn migrate_legacy_schema(conn: &Connection) -> Result<()> {
    let mut columns = HashSet::new();
    let mut statement = conn.prepare("PRAGMA table_info(source_trust)")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    for column in rows {
        columns.insert(column?);
    }

    for (name, definition) in [
        ("feedback_sum", "REAL NOT NULL DEFAULT 0.0"),
        ("feedback_count", "INTEGER NOT NULL DEFAULT 0"),
        ("prior_score", "REAL NOT NULL DEFAULT 5.0"),
        ("prior_weight", "REAL NOT NULL DEFAULT 3.0"),
        ("statistics_version", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        if !columns.contains(name) {
            conn.execute(
                &format!("ALTER TABLE source_trust ADD COLUMN {name} {definition}"),
                [],
            )?;
        }
    }

    // Old rows stored a smoothed score and a mixed-purpose count. Individual
    // historical ratings cannot be reconstructed, so retain that score as an
    // explicit legacy prior and start actual feedback statistics at zero.
    conn.execute(
        "UPDATE source_trust
         SET prior_score = trust_score,
             prior_weight = CASE WHEN total_ratings > 0 THEN CAST(total_ratings AS REAL) ELSE ?1 END,
             feedback_sum = 0.0,
             feedback_count = 0,
             total_ratings = 0,
             statistics_version = ?2
         WHERE statistics_version = 0;",
        params![DEFAULT_PRIOR_WEIGHT, TRUST_SCHEMA_VERSION],
    )?;

    Ok(())
}

fn migrate_legacy_rows(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE source_trust
         SET prior_score = trust_score,
             prior_weight = CASE WHEN total_ratings > 0 THEN CAST(total_ratings AS REAL) ELSE ?1 END,
             feedback_sum = 0.0,
             feedback_count = 0,
             total_ratings = 0,
             statistics_version = ?2
         WHERE statistics_version = 0;",
        params![DEFAULT_PRIOR_WEIGHT, TRUST_SCHEMA_VERSION],
    )?;
    Ok(())
}

fn validate_score(score: f64) -> Result<()> {
    if !score.is_finite() || !(MIN_TRUST_SCORE..=MAX_TRUST_SCORE).contains(&score) {
        anyhow::bail!(
            "Trust score must be finite and between {MIN_TRUST_SCORE} and {MAX_TRUST_SCORE} (got {score})"
        );
    }
    Ok(())
}

/// Represents a stored domain trust record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrustRecord {
    pub domain: String,
    pub trust_score: f64,
    pub total_ratings: i64,
    pub tier: String,
    pub badge_color: String,
}

/// An explicit user preference for sources from a normalized domain.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DomainPreference {
    pub domain: String,
    pub preference: i8,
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

/// Validate a user-supplied domain or URL and return its normalized host.
/// This deliberately rejects ambiguous bare paths, credentials, and ports.
pub fn normalize_preference_domain(input: &str) -> Result<String> {
    let value = input.trim();
    if value.is_empty() || value.chars().any(char::is_whitespace) {
        anyhow::bail!("Domain must be a non-empty host or HTTP(S) URL without whitespace.");
    }
    let url = if value.contains("://") {
        reqwest::Url::parse(value).context("Domain preference URL is invalid")?
    } else {
        if value.contains(['/', '?', '#', '@', ':']) {
            anyhow::bail!("Domain must be a host without a path, credentials, or port.");
        }
        reqwest::Url::parse(&format!("https://{value}"))
            .context("Domain preference host is invalid")?
    };
    let authority = value
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(value)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let explicit_port = authority.rsplit_once(':').is_some_and(|(_, suffix)| {
        !suffix.is_empty() && suffix.chars().all(|ch| ch.is_ascii_digit())
    });
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || explicit_port
        || (!value.contains("://") && url.path() != "/")
    {
        anyhow::bail!("Domain preference must identify a host without credentials or port.");
    }
    let domain = normalize_domain(url.host_str().unwrap_or_default());
    if domain.is_empty() {
        anyhow::bail!("Domain preference host is empty.");
    }
    Ok(domain)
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
        let db_path = {
            let conn = metadata
                .conn
                .lock()
                .map_err(|_| anyhow::anyhow!("metadata connection lock poisoned"))?;
            initialize_schema(&conn)?;
            conn.path()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(":memory:"))
        };
        let store = Self {
            conn: metadata.conn.clone(),
            db_path,
        };
        store.ensure_seeded()?;
        Ok(store)
    }

    /// Share the existing metadata connection without seeding curated trust
    /// rows. Preference reads and writes do not need to alter prior data.
    pub fn from_metadata_store_for_domain_preferences(
        metadata: &crate::MetadataStore,
    ) -> Result<Self> {
        let conn = metadata
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("metadata connection lock poisoned"))?;
        let db_path = conn
            .path()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(":memory:"));
        drop(conn);
        Ok(Self {
            conn: metadata.conn.clone(),
            db_path,
        })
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
        initialize_schema(&conn)?;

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
        initialize_schema(&conn)?;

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

    /// Read the explicit user preference for a domain. Curated priors and
    /// aggregate historical ratings are stored independently.
    pub fn get_domain_preference(&self, raw_domain: &str) -> Result<Option<DomainPreference>> {
        let domain = normalize_preference_domain(raw_domain)?;
        if domain.is_empty() {
            return Ok(None);
        }
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("trust store lock poisoned"))?;
        conn.query_row(
            "SELECT domain, preference FROM domain_preferences WHERE domain = ?1",
            params![domain],
            |row| {
                Ok(DomainPreference {
                    domain: row.get(0)?,
                    preference: row.get(1)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// Read the curated or explicitly migrated prior independently of ratings.
    pub fn get_domain_prior_score(&self, raw_domain: &str) -> Result<Option<f64>> {
        let domain = normalize_preference_domain(raw_domain)?;
        if domain.is_empty() {
            return Ok(None);
        }
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("trust store lock poisoned"))?;
        conn.query_row(
            "SELECT prior_score FROM source_trust WHERE domain = ?1",
            params![domain],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    /// Replace (or clear) a user's preference. Repeating the same value is
    /// idempotent and does not touch aggregate trust history.
    pub fn set_domain_preference(
        &self,
        raw_domain: &str,
        preference: Option<i8>,
    ) -> Result<Option<DomainPreference>> {
        let domain = normalize_preference_domain(raw_domain)?;
        if preference.is_some_and(|value| !matches!(value, -1 | 1)) {
            anyhow::bail!("Domain preference must be -1, 1, or clear.");
        }
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("trust store lock poisoned"))?;
        if let Some(value) = preference {
            conn.execute(
                "INSERT INTO domain_preferences (domain, preference) VALUES (?1, ?2)
                 ON CONFLICT(domain) DO UPDATE SET preference = excluded.preference",
                params![domain, value],
            )?;
            Ok(Some(DomainPreference {
                domain,
                preference: value,
            }))
        } else {
            conn.execute(
                "DELETE FROM domain_preferences WHERE domain = ?1",
                params![domain],
            )?;
            Ok(None)
        }
    }

    /// List explicitly preferred domains in stable normalized order.
    pub fn list_domain_preferences(&self) -> Result<Vec<DomainPreference>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("trust store lock poisoned"))?;
        let mut statement =
            conn.prepare("SELECT domain, preference FROM domain_preferences ORDER BY domain ASC")?;
        let rows = statement.query_map([], |row| {
            Ok(DomainPreference {
                domain: row.get(0)?,
                preference: row.get(1)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Seed default curated domains if the table is currently empty.
    pub fn ensure_seeded(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        migrate_legacy_rows(&conn)?;
        let count: i64 =
            conn.query_row("SELECT COUNT(*) FROM source_trust;", [], |row| row.get(0))?;

        if count == 0 {
            debug!("Seeding initial curated domains into source_trust table...");
            let mut stmt = conn.prepare(
                "INSERT OR IGNORE INTO source_trust (
                    domain, trust_score, total_ratings, feedback_sum, feedback_count,
                    prior_score, prior_weight, statistics_version
                 ) VALUES (?1, ?2, 0, 0.0, 0, ?2, ?3, ?4);",
            )?;

            for (domain, score, weight) in get_curated_seed_domains() {
                stmt.execute(params![domain, score, weight as f64, TRUST_SCHEMA_VERSION])?;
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
        migrate_legacy_rows(&conn)?;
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
        validate_score(new_rating)?;

        let conn = self.conn.lock().unwrap();
        migrate_legacy_rows(&conn)?;
        let initial_score =
            calculate_bayesian_score(DEFAULT_NEUTRAL_PRIOR, DEFAULT_PRIOR_WEIGHT, new_rating, 1);
        conn.execute(
            "INSERT INTO source_trust (
                domain, trust_score, total_ratings, feedback_sum, feedback_count,
                prior_score, prior_weight, statistics_version
             ) VALUES (?1, ?2, 1, ?3, 1, ?4, ?5, ?6)
             ON CONFLICT(domain) DO UPDATE SET
                 trust_score = round(
                     (source_trust.prior_score * source_trust.prior_weight
                         + source_trust.feedback_sum + excluded.feedback_sum)
                     / (source_trust.prior_weight
                         + source_trust.feedback_count + excluded.feedback_count), 2
                 ),
                 total_ratings = source_trust.feedback_count + excluded.feedback_count,
                 feedback_sum = source_trust.feedback_sum + excluded.feedback_sum,
                 feedback_count = source_trust.feedback_count + excluded.feedback_count,
                 statistics_version = ?6;",
            params![
                domain,
                initial_score,
                new_rating,
                DEFAULT_NEUTRAL_PRIOR,
                DEFAULT_PRIOR_WEIGHT,
                TRUST_SCHEMA_VERSION,
            ],
        )?;

        let mut stmt = conn.prepare(
            "SELECT domain, trust_score, total_ratings FROM source_trust WHERE domain = ?1;",
        )?;
        Ok(stmt.query_row(params![domain], |row| {
            Ok(TrustRecord::new(row.get(0)?, row.get(1)?, row.get(2)?))
        })?)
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
        validate_score(score)?;

        let prior_weight = count.unwrap_or(20);
        if prior_weight < 0 {
            anyhow::bail!("Trust prior weight cannot be negative.");
        }

        let conn = self.conn.lock().unwrap();
        migrate_legacy_rows(&conn)?;
        conn.execute(
            "INSERT INTO source_trust (
                domain, trust_score, total_ratings, feedback_sum, feedback_count,
                prior_score, prior_weight, statistics_version
             ) VALUES (?1, ?2, 0, 0.0, 0, ?2, ?3, ?4)
             ON CONFLICT(domain) DO UPDATE SET
                 trust_score = excluded.trust_score,
                 total_ratings = 0,
                 feedback_sum = 0.0,
                 feedback_count = 0,
                 prior_score = excluded.prior_score,
                 prior_weight = excluded.prior_weight,
                 statistics_version = excluded.statistics_version;",
            params![domain, score, prior_weight as f64, TRUST_SCHEMA_VERSION],
        )?;

        Ok(TrustRecord::new(domain, score, 0))
    }

    /// Lists domains from the trust store with pagination and optional search filter.
    pub fn list_domains(
        &self,
        limit: usize,
        offset: usize,
        search: Option<&str>,
    ) -> Result<Vec<TrustRecord>> {
        let conn = self.conn.lock().unwrap();
        migrate_legacy_rows(&conn)?;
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
        let domain = normalize_preference_domain(raw_domain)?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("trust store lock poisoned"))?;
        migrate_legacy_rows(&conn)?;
        let affected = conn.execute(
            "DELETE FROM source_trust WHERE domain = ?1;",
            params![domain],
        )?;
        conn.execute(
            "DELETE FROM domain_preferences WHERE domain = ?1",
            params![domain],
        )?;
        Ok(affected > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    fn unique_db_path(label: &str) -> PathBuf {
        static NEXT_PATH: AtomicU64 = AtomicU64::new(1);
        std::env::temp_dir().join(format!(
            "piertanova-trust-{label}-{}-{}.db",
            std::process::id(),
            NEXT_PATH.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn remove_db_files(path: &Path) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
    }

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

    #[test]
    fn explicit_domain_preference_replaces_clears_and_reopens_without_rating_mutation() {
        let path = unique_db_path("domain-preference");
        let store = TrustStore::open(&path).unwrap();
        let before = store.get_domain_trust("preferences.example").unwrap();

        let up = store
            .set_domain_preference("https://www.preferences.example/article", Some(1))
            .unwrap()
            .unwrap();
        assert_eq!(up.domain, "preferences.example");
        assert_eq!(up.preference, 1);
        store
            .set_domain_preference("preferences.example", Some(1))
            .unwrap();
        let down = store
            .set_domain_preference("preferences.example", Some(-1))
            .unwrap()
            .unwrap();
        assert_eq!(down.preference, -1);
        assert_eq!(store.list_domain_preferences().unwrap(), vec![down.clone()]);
        drop(store);

        let reopened = TrustStore::open(&path).unwrap();
        assert_eq!(
            reopened
                .get_domain_preference("preferences.example")
                .unwrap(),
            Some(down)
        );
        assert_eq!(
            reopened.get_domain_trust("preferences.example").unwrap(),
            before
        );
        assert!(reopened
            .set_domain_preference("preferences.example", None)
            .unwrap()
            .is_none());
        assert!(reopened
            .get_domain_preference("preferences.example")
            .unwrap()
            .is_none());
        assert!(reopened
            .set_domain_preference("https://user@bad.example", Some(1))
            .is_err());
        assert!(reopened
            .set_domain_preference("bad.example:443", Some(1))
            .is_err());
        assert!(reopened
            .set_domain_preference("bad.example/path", Some(1))
            .is_err());
        drop(reopened);
        remove_db_files(&path);
    }

    #[test]
    fn test_record_rating_does_not_reapply_prior_to_feedback() {
        let store = TrustStore::open_in_memory().expect("Should open in-memory store");

        store
            .record_rating("bayesian-regression.invalid", 10.0)
            .unwrap();
        let second = store
            .record_rating("bayesian-regression.invalid", 1.0)
            .unwrap();

        assert_eq!(second.total_ratings, 2);
        assert_eq!(second.trust_score, 5.2);
    }

    #[test]
    fn test_legacy_schema_preserves_score_as_prior_not_feedback() {
        let path = unique_db_path("legacy");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE source_trust (
                    domain TEXT PRIMARY KEY,
                    trust_score REAL NOT NULL,
                    total_ratings INTEGER NOT NULL
                );
                 INSERT INTO source_trust (domain, trust_score, total_ratings)
                 VALUES ('legacy.example', 8.4, 12);",
            )
            .unwrap();
        }

        let store = TrustStore::open(&path).unwrap();
        let migrated = store.get_domain_trust("legacy.example").unwrap();
        assert_eq!(migrated.trust_score, 8.4);
        assert_eq!(migrated.total_ratings, 0);

        let conn = store.conn.lock().unwrap();
        let stats: (f64, f64, f64, i64) = conn
            .query_row(
                "SELECT prior_score, prior_weight, feedback_sum, feedback_count
                 FROM source_trust WHERE domain = 'legacy.example'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(stats, (8.4, 12.0, 0.0, 0));
        drop(conn);
        remove_db_files(&path);
    }

    #[test]
    fn test_seed_strength_is_not_feedback_and_feedback_survives_seeding() {
        let store = TrustStore::open_in_memory().unwrap();
        let rated = store
            .record_rating("feedback-preserved.invalid", 9.0)
            .unwrap();
        store.ensure_seeded().unwrap();
        assert_eq!(
            store
                .get_domain_trust("feedback-preserved.invalid")
                .unwrap(),
            rated
        );

        let seeded = store.get_domain_trust("doc.rust-lang.org").unwrap();
        assert_eq!(seeded.total_ratings, 0);
        let after_feedback = store.record_rating("doc.rust-lang.org", 1.0).unwrap();
        assert_eq!(after_feedback.total_ratings, 1);
        assert_eq!(after_feedback.trust_score, 9.82);
    }

    #[test]
    fn test_invalid_ratings_are_rejected_without_persisting_a_row() {
        let store = TrustStore::open_in_memory().unwrap();
        for rating in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, 10.1] {
            assert!(store
                .record_rating("invalid-rating.invalid", rating)
                .is_err());
        }

        let record = store.get_domain_trust("invalid-rating.invalid").unwrap();
        assert_eq!(record.trust_score, DEFAULT_NEUTRAL_PRIOR);
        assert_eq!(record.total_ratings, 0);
    }

    #[test]
    fn test_ratings_persist_across_store_restart() {
        let path = unique_db_path("restart");
        {
            let store = TrustStore::open(&path).unwrap();
            store.record_rating("restart.example", 10.0).unwrap();
        }
        {
            let store = TrustStore::open(&path).unwrap();
            let record = store.record_rating("restart.example", 1.0).unwrap();
            assert_eq!(record.total_ratings, 2);
            assert_eq!(record.trust_score, 5.2);
        }
        remove_db_files(&path);
    }

    #[test]
    fn test_concurrent_independent_stores_atomically_accumulate_feedback() {
        let path = unique_db_path("concurrent");
        let seed_store = TrustStore::open(&path).unwrap();
        seed_store
            .set_domain_trust("concurrent.example", 5.0, Some(3))
            .unwrap();
        drop(seed_store);

        let mut handles = Vec::new();
        for _ in 0..16 {
            let path = path.clone();
            handles.push(thread::spawn(move || {
                let store = TrustStore::open(&path).unwrap();
                store
                    .record_rating("https://WWW.concurrent.example./path", 10.0)
                    .unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let store = TrustStore::open(&path).unwrap();
        let record = store.get_domain_trust("concurrent.example").unwrap();
        assert_eq!(record.total_ratings, 16);
        assert_eq!(record.trust_score, 9.21);
        remove_db_files(&path);
    }
}
