use crate::trust::bayesian::{DEFAULT_NEUTRAL_PRIOR, MAX_TRUST_SCORE, MIN_TRUST_SCORE};
use crate::trust::seeds::{get_curated_seed_domains, TrustTier};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tracing::{debug, info};

const TRUST_TABLE_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS domain_trust (
        domain TEXT PRIMARY KEY,
        trust_score REAL NOT NULL
    );
    CREATE TABLE IF NOT EXISTS domain_preferences (
        domain TEXT PRIMARY KEY,
        preference INTEGER NOT NULL CHECK (preference IN (-1, 1))
    );
    CREATE INDEX IF NOT EXISTS idx_domain_trust_score ON domain_trust(trust_score DESC);
";

fn initialize_schema(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    crate::metadata::schema::enable_wal_with_retry(conn)?;
    conn.execute_batch("PRAGMA synchronous = NORMAL;")?;
    conn.execute_batch(TRUST_TABLE_SCHEMA)?;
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
#[serde(deny_unknown_fields)]
pub struct TrustRecord {
    pub domain: String,
    pub trust_score: f64,
    pub tier: String,
    pub badge_color: String,
}

/// An explicit user preference for sources from a normalized domain.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DomainPreference {
    pub domain: String,
    pub preference: i8,
}

impl TrustRecord {
    pub fn new(domain: String, trust_score: f64) -> Self {
        let tier = TrustTier::from_score(trust_score);
        Self {
            domain,
            trust_score: (trust_score * 100.0).round() / 100.0,
            tier: tier.label().to_string(),
            badge_color: tier.badge_color_hex().to_string(),
        }
    }

    pub fn neutral(domain: String) -> Self {
        Self::new(domain, DEFAULT_NEUTRAL_PRIOR)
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
}

impl TrustStore {
    fn conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| anyhow::anyhow!("trust store lock poisoned"))
    }

    /// Share the active metadata connection, including isolated fixture stores.
    pub fn from_metadata_store(metadata: &crate::MetadataStore) -> Result<Self> {
        {
            let conn = metadata
                .conn
                .lock()
                .map_err(|_| anyhow::anyhow!("metadata connection lock poisoned"))?;
            initialize_schema(&conn)?;
        }
        let store = Self {
            conn: metadata.conn.clone(),
        };
        store.ensure_seeded()?;
        Ok(store)
    }

    /// Share the existing metadata connection without seeding curated trust
    /// rows. Preference reads and writes do not need to alter prior data.
    pub fn from_metadata_store_for_domain_preferences(
        metadata: &crate::MetadataStore,
    ) -> Result<Self> {
        Ok(Self {
            conn: metadata.conn.clone(),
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
        };

        // Seed initial domains if empty
        store.ensure_seeded()?;

        Ok(store)
    }

    /// Open in-memory store for testing
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        initialize_schema(&conn)?;

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.ensure_seeded()?;
        Ok(store)
    }

    /// Read the explicit user preference for a domain, stored apart from
    /// the domain's trust score.
    pub fn get_domain_preference(&self, raw_domain: &str) -> Result<Option<DomainPreference>> {
        let domain = normalize_preference_domain(raw_domain)?;
        if domain.is_empty() {
            return Ok(None);
        }
        let conn = self.conn()?;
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

    /// Replace (or clear) a user's preference. Repeating the same value is
    /// idempotent and does not touch the trust score.
    pub fn set_domain_preference(
        &self,
        raw_domain: &str,
        preference: Option<i8>,
    ) -> Result<Option<DomainPreference>> {
        let domain = normalize_preference_domain(raw_domain)?;
        if preference.is_some_and(|value| !matches!(value, -1 | 1)) {
            anyhow::bail!("Domain preference must be -1, 1, or clear.");
        }
        let conn = self.conn()?;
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
        let conn = self.conn()?;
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
        let conn = self.conn()?;
        let count: i64 =
            conn.query_row("SELECT COUNT(*) FROM domain_trust;", [], |row| row.get(0))?;

        if count == 0 {
            debug!("Seeding initial curated domains into domain_trust table...");
            let mut stmt = conn.prepare(
                "INSERT OR IGNORE INTO domain_trust (domain, trust_score) VALUES (?1, ?2);",
            )?;
            for (domain, score) in get_curated_seed_domains() {
                stmt.execute(params![domain, score])?;
            }
            info!(
                "Successfully seeded {} domains into domain_trust.",
                get_curated_seed_domains().len()
            );
        }
        Ok(())
    }

    /// Looks up the trust record for a given domain or URL.
    /// If not present, returns a neutral (5.0) record.
    pub fn get_domain_trust(&self, raw_domain: &str) -> Result<TrustRecord> {
        let domain = normalize_domain(raw_domain);
        if domain.is_empty() {
            return Ok(TrustRecord::neutral(String::new()));
        }

        let conn = self.conn()?;
        let mut stmt =
            conn.prepare("SELECT domain, trust_score FROM domain_trust WHERE domain = ?1;")?;

        let result = stmt.query_row(params![domain], |row| {
            Ok(TrustRecord::new(row.get(0)?, row.get(1)?))
        });

        match result {
            Ok(record) => Ok(record),
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                // If it's a subdomain, attempt fallback to root domain (e.g. blog.example.com -> example.com)
                if let Some(root) = domain.split_once('.').map(|(_, rest)| rest) {
                    if root.contains('.') {
                        let mut root_stmt = conn.prepare(
                            "SELECT domain, trust_score FROM domain_trust WHERE domain = ?1;",
                        )?;
                        if let Ok(root_record) = root_stmt.query_row(params![root], |row| {
                            Ok(TrustRecord::new(domain.clone(), row.get(1)?))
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

    /// Explicitly sets or overrides a domain's trust score.
    pub fn set_domain_trust(&self, raw_domain: &str, score: f64) -> Result<TrustRecord> {
        let domain = normalize_domain(raw_domain);
        if domain.is_empty() {
            anyhow::bail!("Cannot set trust for empty domain.");
        }
        validate_score(score)?;

        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO domain_trust (domain, trust_score) VALUES (?1, ?2)
             ON CONFLICT(domain) DO UPDATE SET trust_score = excluded.trust_score;",
            params![domain, score],
        )?;

        Ok(TrustRecord::new(domain, score))
    }

    /// Lists domains from the trust store with pagination and optional search filter.
    pub fn list_domains(
        &self,
        limit: usize,
        offset: usize,
        search: Option<&str>,
    ) -> Result<Vec<TrustRecord>> {
        let conn = self.conn()?;
        let pattern = search
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|q| format!("%{}%", q.to_lowercase()));
        let mut stmt = conn.prepare(
            "SELECT domain, trust_score
             FROM domain_trust
             WHERE (?1 IS NULL OR domain LIKE ?1)
             ORDER BY trust_score DESC, domain ASC
             LIMIT ?2 OFFSET ?3;",
        )?;
        let rows = stmt.query_map(params![pattern, limit as i64, offset as i64], |row| {
            Ok(TrustRecord::new(row.get(0)?, row.get(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Delete a domain from the trust database.
    pub fn delete_domain(&self, raw_domain: &str) -> Result<bool> {
        let domain = normalize_domain(raw_domain);
        if domain.is_empty() {
            return Ok(false);
        }
        let conn = self.conn()?;
        let affected = conn.execute(
            "DELETE FROM domain_trust WHERE domain = ?1;",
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

    fn unique_db_path(label: &str) -> std::path::PathBuf {
        static NEXT_PATH: AtomicU64 = AtomicU64::new(1);
        std::env::temp_dir().join(format!(
            "pivon-trust-{label}-{}-{}.db",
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

        // Set a manual score
        let rated = store
            .set_domain_trust("random-new-tech-blog.io", 6.0)
            .unwrap();
        assert_eq!(rated.trust_score, 6.0);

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
    fn test_manual_score_survives_seeding() {
        let store = TrustStore::open_in_memory().unwrap();
        let rated = store
            .set_domain_trust("feedback-preserved.invalid", 9.0)
            .unwrap();
        store.ensure_seeded().unwrap();
        assert_eq!(
            store
                .get_domain_trust("feedback-preserved.invalid")
                .unwrap(),
            rated
        );
    }

    #[test]
    fn test_invalid_ratings_are_rejected_without_persisting_a_row() {
        let store = TrustStore::open_in_memory().unwrap();
        for rating in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, 10.1] {
            assert!(store
                .set_domain_trust("invalid-rating.invalid", rating)
                .is_err());
        }

        let record = store.get_domain_trust("invalid-rating.invalid").unwrap();
        assert_eq!(record.trust_score, DEFAULT_NEUTRAL_PRIOR);
    }

    #[test]
    fn test_read_paths_succeed_under_query_only_mode() {
        let store = TrustStore::open_in_memory().unwrap();
        store.set_domain_trust("readonly.example", 8.5).unwrap();
        {
            let conn = store.conn().unwrap();
            conn.execute_batch("PRAGMA query_only = ON;").unwrap();
        }
        let record = store.get_domain_trust("readonly.example").unwrap();
        assert_eq!(record.domain, "readonly.example");
        assert_eq!(record.trust_score, 8.5);
        let listed = store.list_domains(20, 0, Some("readonly")).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].domain, "readonly.example");
    }

    #[test]
    fn test_delete_domain_accepts_urls_with_ports_and_paths() {
        let store = TrustStore::open_in_memory().unwrap();
        store
            .set_domain_trust("https://crates.io:443/crates/tokio", 9.0)
            .unwrap();
        assert!(store
            .delete_domain("https://crates.io:443/crates/tokio")
            .unwrap());
        let after = store.get_domain_trust("crates.io").unwrap();
        assert_eq!(after.trust_score, DEFAULT_NEUTRAL_PRIOR);
    }
}
