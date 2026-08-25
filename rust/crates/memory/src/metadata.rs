use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// A stored document record in the metadata database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentMetadata {
    pub id: String,
    pub path: String,
    pub sha256_hash: String,
    pub chunk_count: usize,
    pub updated_at: u64,
}

/// A stored chunk record in the metadata database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkMetadata {
    pub id: String,
    pub doc_id: String,
    pub doc_path: String,
    pub chunk_index: usize,
    pub content: String,
    pub start_line: usize,
    pub end_line: usize,
    pub token_count: usize,
    pub created_at: u64,
}

/// An unindexed raw chunk ready to be inserted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chunk {
    pub id: String,
    pub chunk_index: usize,
    pub content: String,
    pub start_line: usize,
    pub end_line: usize,
    pub token_count: usize,
}

/// Thread-safe SQLite metadata and document chunk store.
#[derive(Clone)]
pub struct MetadataStore {
    conn: Arc<Mutex<Connection>>,
}

impl MetadataStore {
    /// Open or create an SQLite metadata database at the given path.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create database directory: {:?}", parent))?;
        }

        let conn = Connection::open(path)
            .with_context(|| format!("Failed to open SQLite database at {:?}", path))?;

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };

        store.init_schema()?;
        Ok(store)
    }

    /// Open an in-memory SQLite database (used for testing).
    pub fn open_in_memory() -> Result<Self> {
        let conn =
            Connection::open_in_memory().context("Failed to open in-memory SQLite database")?;

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };

        store.init_schema()?;
        Ok(store)
    }

    /// Initialize SQLite tables and indexes.
    fn init_schema(&self) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        conn.execute_batch(
            "
            PRAGMA foreign_keys = ON;
            PRAGMA journal_mode = WAL;

            CREATE TABLE IF NOT EXISTS documents (
                id TEXT PRIMARY KEY,
                path TEXT UNIQUE NOT NULL,
                sha256_hash TEXT NOT NULL,
                chunk_count INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS chunks (
                id TEXT PRIMARY KEY,
                doc_id TEXT NOT NULL,
                chunk_index INTEGER NOT NULL,
                content TEXT NOT NULL,
                start_line INTEGER NOT NULL,
                end_line INTEGER NOT NULL,
                token_count INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                FOREIGN KEY(doc_id) REFERENCES documents(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_chunks_doc_id ON chunks(doc_id);

            -- Core SQLite Tables per Technical Contract
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                created_at INTEGER NOT NULL,
                title TEXT
            );

            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                role TEXT NOT NULL,
                content TEXT,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS source_trust (
                domain TEXT PRIMARY KEY,
                trust_score REAL NOT NULL,
                total_ratings INTEGER NOT NULL
            );
            ",
        )?;

        Ok(())
    }

    /// Get current Unix timestamp in seconds.
    fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    /// Retrieve the stored SHA-256 hash for a document by path.
    pub fn get_document_hash(&self, path: &str) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare("SELECT sha256_hash FROM documents WHERE path = ?1")?;
        let mut rows = stmt.query(params![path])?;

        if let Some(row) = rows.next()? {
            let hash: String = row.get(0)?;
            Ok(Some(hash))
        } else {
            Ok(None)
        }
    }

    /// Insert or update a document and its associated chunks.
    pub fn insert_or_update_document(
        &self,
        doc_id: &str,
        path: &str,
        sha256_hash: &str,
        chunks: &[Chunk],
    ) -> Result<Vec<String>> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let tx = conn.transaction()?;
        let now = Self::now_secs();

        // 1. Delete existing document if present (cascades to chunks)
        let mut old_chunk_ids = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT c.id FROM chunks c JOIN documents d ON c.doc_id = d.id WHERE d.path = ?1",
            )?;
            let rows = stmt.query_map(params![path], |r| r.get::<_, String>(0))?;
            for r in rows {
                old_chunk_ids.push(r?);
            }
        }

        tx.execute("DELETE FROM documents WHERE path = ?1", params![path])?;

        // 2. Insert new document
        tx.execute(
            "INSERT INTO documents (id, path, sha256_hash, chunk_count, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![doc_id, path, sha256_hash, chunks.len() as i64, now as i64],
        )?;

        // 3. Insert chunks
        {
            let mut stmt = tx.prepare(
                "INSERT INTO chunks (id, doc_id, chunk_index, content, start_line, end_line, token_count, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;

            for chunk in chunks {
                stmt.execute(params![
                    &chunk.id,
                    doc_id,
                    chunk.chunk_index as i64,
                    &chunk.content,
                    chunk.start_line as i64,
                    chunk.end_line as i64,
                    chunk.token_count as i64,
                    now as i64,
                ])?;
            }
        }

        tx.commit()?;
        Ok(old_chunk_ids)
    }

    /// Delete a document and its chunks by file path. Returns deleted chunk IDs.
    pub fn delete_document_by_path(&self, path: &str) -> Result<Vec<String>> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let tx = conn.transaction()?;

        let mut chunk_ids = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT c.id FROM chunks c JOIN documents d ON c.doc_id = d.id WHERE d.path = ?1",
            )?;
            let rows = stmt.query_map(params![path], |r| r.get::<_, String>(0))?;
            for r in rows {
                chunk_ids.push(r?);
            }
        }

        tx.execute("DELETE FROM documents WHERE path = ?1", params![path])?;
        tx.commit()?;

        Ok(chunk_ids)
    }

    /// Retrieve a single chunk with its document metadata by chunk ID.
    pub fn get_chunk(&self, chunk_id: &str) -> Result<Option<ChunkMetadata>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare(
            "SELECT c.id, c.doc_id, d.path, c.chunk_index, c.content, c.start_line, c.end_line, c.token_count, c.created_at
             FROM chunks c
             JOIN documents d ON c.doc_id = d.id
             WHERE c.id = ?1",
        )?;

        let mut rows = stmt.query(params![chunk_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(ChunkMetadata {
                id: row.get(0)?,
                doc_id: row.get(1)?,
                doc_path: row.get(2)?,
                chunk_index: row.get::<_, i64>(3)? as usize,
                content: row.get(4)?,
                start_line: row.get::<_, i64>(5)? as usize,
                end_line: row.get::<_, i64>(6)? as usize,
                token_count: row.get::<_, i64>(7)? as usize,
                created_at: row.get::<_, i64>(8)? as u64,
            }))
        } else {
            Ok(None)
        }
    }

    /// Retrieve multiple chunks by their IDs preserving order.
    pub fn get_chunks_by_ids(&self, chunk_ids: &[String]) -> Result<Vec<ChunkMetadata>> {
        let mut results = Vec::with_capacity(chunk_ids.len());
        for id in chunk_ids {
            if let Some(chunk) = self.get_chunk(id)? {
                results.push(chunk);
            }
        }
        Ok(results)
    }

    /// Total count of indexed documents.
    pub fn count_documents(&self) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let count: i64 = conn.query_row("SELECT COUNT(*) FROM documents", [], |r| r.get(0))?;
        Ok(count as usize)
    }

    /// Total count of indexed chunks.
    pub fn count_chunks(&self) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let count: i64 = conn.query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))?;
        Ok(count as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_metadata_store_in_memory_crud() {
        let store = MetadataStore::open_in_memory().unwrap();

        assert_eq!(store.count_documents().unwrap(), 0);
        assert_eq!(store.count_chunks().unwrap(), 0);

        let chunks = vec![
            Chunk {
                id: "c1".to_string(),
                chunk_index: 0,
                content: "fn main() { println!(\"Hello\"); }".to_string(),
                start_line: 1,
                end_line: 1,
                token_count: 8,
            },
            Chunk {
                id: "c2".to_string(),
                chunk_index: 1,
                content: "fn helper() -> bool { true }".to_string(),
                start_line: 2,
                end_line: 2,
                token_count: 6,
            },
        ];

        let old_ids = store
            .insert_or_update_document("doc_1", "src/main.rs", "hash_abc_123", &chunks)
            .unwrap();
        assert!(old_ids.is_empty());

        assert_eq!(store.count_documents().unwrap(), 1);
        assert_eq!(store.count_chunks().unwrap(), 2);

        // Check hash retrieval
        let hash = store.get_document_hash("src/main.rs").unwrap();
        assert_eq!(hash.as_deref(), Some("hash_abc_123"));

        // Hydrate chunk
        let chunk_meta = store.get_chunk("c1").unwrap().unwrap();
        assert_eq!(chunk_meta.doc_path, "src/main.rs");
        assert_eq!(chunk_meta.start_line, 1);
        assert_eq!(chunk_meta.content, "fn main() { println!(\"Hello\"); }");

        // Hydrate multiple chunks
        let hydrated = store
            .get_chunks_by_ids(&["c1".to_string(), "c2".to_string()])
            .unwrap();
        assert_eq!(hydrated.len(), 2);
        assert_eq!(hydrated[0].id, "c1");
        assert_eq!(hydrated[1].id, "c2");

        // Delete document
        let deleted_ids = store.delete_document_by_path("src/main.rs").unwrap();
        assert_eq!(deleted_ids.len(), 2);
        assert_eq!(store.count_documents().unwrap(), 0);
        assert_eq!(store.count_chunks().unwrap(), 0);
    }
}
