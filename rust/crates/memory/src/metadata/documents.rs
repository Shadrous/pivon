use super::{
    escape_like_pattern, Chunk, ChunkMetadata, DocumentMetadata, MetadataStore,
    VectorPublicationState,
};
use anyhow::{Context, Result};
use rusqlite::{params, Transaction};

impl MetadataStore {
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

    /// Retrieve the durable document record for a normalized source path.
    pub fn get_document(&self, path: &str) -> Result<Option<DocumentMetadata>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let mut stmt = conn.prepare(
            "SELECT id, path, sha256_hash, chunk_count, updated_at FROM documents WHERE path = ?1",
        )?;
        let mut rows = stmt.query(params![path])?;
        if let Some(row) = rows.next()? {
            Ok(Some(DocumentMetadata {
                id: row.get(0)?,
                path: row.get(1)?,
                sha256_hash: row.get(2)?,
                chunk_count: row.get::<_, i64>(3)? as usize,
                updated_at: row.get::<_, i64>(4)? as u64,
            }))
        } else {
            Ok(None)
        }
    }

    /// Retrieve all chunk IDs belonging to a document path.
    pub fn get_chunk_ids_for_document(&self, path: &str) -> Result<Vec<String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let mut stmt = conn.prepare(
            "SELECT c.id FROM chunks c JOIN documents d ON c.doc_id = d.id WHERE d.path = ?1",
        )?;
        let rows = stmt.query_map(params![path], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Return the durable metadata/vector publication marker.
    pub fn get_vector_publication_state(&self) -> Result<VectorPublicationState> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let (committed_generation, pending_generation, dirty): (i64, Option<i64>, i64) = conn
            .query_row(
                "SELECT generation, pending_generation, dirty FROM vector_index_state WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
        Ok(VectorPublicationState {
            committed_generation: u64::try_from(committed_generation)
                .context("Stored vector index generation is negative")?,
            pending_generation: pending_generation
                .map(|generation| {
                    u64::try_from(generation)
                        .context("Stored pending vector generation is negative")
                })
                .transpose()?,
            dirty: dirty != 0,
        })
    }

    /// Return the last generation committed by the durable vector index.
    pub fn get_vector_generation(&self) -> Result<u64> {
        Ok(self.get_vector_publication_state()?.committed_generation)
    }

    fn mark_vector_dirty_transaction(tx: &Transaction<'_>) -> Result<()> {
        tx.execute(
            "UPDATE vector_index_state
             SET dirty = 1,
                 pending_generation = COALESCE(pending_generation, generation + 1)
             WHERE id = 1",
            [],
        )?;
        Ok(())
    }

    /// Mark metadata as awaiting vector publication in its own transaction.
    pub fn mark_vector_dirty(&self) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let tx = conn.transaction()?;
        Self::mark_vector_dirty_transaction(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Commit the generation marker after the vector file has been replaced.
    pub fn commit_vector_generation(&self, generation: u64) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE vector_index_state
             SET generation = ?1, pending_generation = NULL, dirty = 0
             WHERE id = 1",
            params![i64::try_from(generation).context("Vector generation exceeds SQLite range")?],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// List document records whose normalized path is below a directory.
    pub fn list_documents_under_path(&self, directory: &str) -> Result<Vec<DocumentMetadata>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let directory = directory.trim_end_matches(['/', '\\']);
        let prefix = format!("{directory}/");
        let escaped_prefix = escape_like_pattern(&prefix);
        let mut stmt = conn.prepare(
            "SELECT id, path, sha256_hash, chunk_count, updated_at \
             FROM documents \
             WHERE path = ?1 OR path LIKE ?2 ESCAPE '\\'",
        )?;
        let rows = stmt.query_map(params![directory, format!("{escaped_prefix}%")], |row| {
            Ok(DocumentMetadata {
                id: row.get(0)?,
                path: row.get(1)?,
                sha256_hash: row.get(2)?,
                chunk_count: row.get::<_, i64>(3)? as usize,
                updated_at: row.get::<_, i64>(4)? as u64,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// List every registered source document in stable path order.
    pub fn list_documents(&self) -> Result<Vec<DocumentMetadata>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let mut stmt = conn.prepare(
            "SELECT id, path, sha256_hash, chunk_count, updated_at
             FROM documents ORDER BY path",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(DocumentMetadata {
                id: row.get(0)?,
                path: row.get(1)?,
                sha256_hash: row.get(2)?,
                chunk_count: row.get::<_, i64>(3)? as usize,
                updated_at: row.get::<_, i64>(4)? as u64,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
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

        // The metadata transaction is the first durable boundary. A committed
        // dirty marker means the matching vector generation is not yet safe.
        Self::mark_vector_dirty_transaction(&tx)?;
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

        let deleted = tx.execute("DELETE FROM documents WHERE path = ?1", params![path])?;
        if deleted > 0 {
            // Deletions follow the same dirty-metadata/pending-vector protocol
            // as inserts and updates.
            Self::mark_vector_dirty_transaction(&tx)?;
        }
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
