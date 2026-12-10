use super::{FileGrantRecord, MetadataStore, ProjectRecord};
use anyhow::Result;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_PROJECT_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_GRANT_ID: AtomicU64 = AtomicU64::new(1);

fn next_project_id(now: u64) -> String {
    let seq = NEXT_PROJECT_ID.fetch_add(1, Ordering::Relaxed);
    format!("proj_{}_{}_{}", std::process::id(), now, seq)
}

fn next_grant_id(now: u64) -> String {
    let seq = NEXT_GRANT_ID.fetch_add(1, Ordering::Relaxed);
    format!("grant_{}_{}_{}", std::process::id(), now, seq)
}

impl MetadataStore {
    /// Register a workspace project by canonical `root_path` or touch `last_opened_at`
    /// if it is already registered.
    pub fn add_or_touch_project(&self, name: &str, root_path: &str) -> Result<ProjectRecord> {
        let trimmed_name = name.trim();
        let trimmed_root = root_path.trim();
        if trimmed_name.is_empty() {
            anyhow::bail!("Project name must not be empty");
        }
        if trimmed_root.is_empty() {
            anyhow::bail!("Project root path must not be empty");
        }

        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Self::now_secs();

        if let Some(existing) = tx
            .query_row(
                "SELECT id, name, root_path, created_at, last_opened_at
                 FROM projects WHERE root_path = ?1",
                params![trimmed_root],
                project_from_row,
            )
            .optional()?
        {
            tx.execute(
                "UPDATE projects SET last_opened_at = ?1 WHERE id = ?2",
                params![now as i64, &existing.id],
            )?;
            tx.commit()?;
            return Ok(ProjectRecord {
                last_opened_at: now,
                ..existing
            });
        }

        let id = next_project_id(now);
        tx.execute(
            "INSERT INTO projects (id, name, root_path, created_at, last_opened_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, trimmed_name, trimmed_root, now as i64, now as i64],
        )?;
        tx.commit()?;

        Ok(ProjectRecord {
            id,
            name: trimmed_name.to_string(),
            root_path: trimmed_root.to_string(),
            created_at: now,
            last_opened_at: now,
        })
    }

    /// List all registered projects ordered by most recently opened.
    pub fn list_projects(&self) -> Result<Vec<ProjectRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, root_path, created_at, last_opened_at
             FROM projects ORDER BY last_opened_at DESC, name ASC",
        )?;
        let rows = stmt.query_map([], project_from_row)?;
        let mut projects = Vec::new();
        for row in rows {
            projects.push(row?);
        }
        Ok(projects)
    }

    /// Fetch a single project by ID.
    pub fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT id, name, root_path, created_at, last_opened_at
             FROM projects WHERE id = ?1",
            params![project_id],
            project_from_row,
        )
        .optional()
        .map_err(Into::into)
    }

    /// Fetch a single project by its canonical root path.
    pub fn get_project_by_root(&self, root_path: &str) -> Result<Option<ProjectRecord>> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT id, name, root_path, created_at, last_opened_at
             FROM projects WHERE root_path = ?1",
            params![root_path],
            project_from_row,
        )
        .optional()
        .map_err(Into::into)
    }

    /// Update `last_opened_at` for an existing project.
    pub fn touch_project(&self, project_id: &str) -> Result<()> {
        let conn = self.conn()?;
        let now = Self::now_secs();
        conn.execute(
            "UPDATE projects SET last_opened_at = ?1 WHERE id = ?2",
            params![now as i64, project_id],
        )?;
        Ok(())
    }

    /// Rename a registered project.
    pub fn rename_project(&self, project_id: &str, name: &str) -> Result<ProjectRecord> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            anyhow::bail!("Project name must not be empty");
        }
        let conn = self.conn()?;
        let changed = conn.execute(
            "UPDATE projects SET name = ?1 WHERE id = ?2",
            params![trimmed, project_id],
        )?;
        if changed == 0 {
            anyhow::bail!("Project '{}' not found", project_id);
        }
        drop(conn);
        self.get_project(project_id)?
            .ok_or_else(|| anyhow::anyhow!("Project '{}' disappeared after rename", project_id))
    }

    /// Remove a project from the sidebar.
    ///
    /// Existing conversations are preserved by moving them to General (`project_id = NULL`).
    /// Project-scoped `file_grants` are removed by `ON DELETE CASCADE`.
    pub fn remove_project(&self, project_id: &str) -> Result<bool> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE sessions SET project_id = NULL WHERE project_id = ?1",
            params![project_id],
        )?;
        let deleted = tx.execute("DELETE FROM projects WHERE id = ?1", params![project_id])?;
        tx.commit()?;
        Ok(deleted > 0)
    }

    /// Persist a durable read-only grant for a single canonical file path.
    /// Idempotent when the same `(project_id, canonical_path)` is already granted.
    pub fn grant_file_read(
        &self,
        project_id: Option<&str>,
        canonical_path: &str,
    ) -> Result<FileGrantRecord> {
        let trimmed_path = canonical_path.trim();
        if trimmed_path.is_empty() {
            anyhow::bail!("Granted file path must not be empty");
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(pid) = project_id {
            let exists = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
                params![pid],
                |row| row.get::<_, bool>(0),
            )?;
            if !exists {
                anyhow::bail!("Project '{}' not found", pid);
            }
        }

        let existing = match project_id {
            Some(pid) => tx
                .query_row(
                    "SELECT id, project_id, canonical_path, access, granted_at
                     FROM file_grants WHERE project_id = ?1 AND canonical_path = ?2",
                    params![pid, trimmed_path],
                    file_grant_from_row,
                )
                .optional()?,
            None => tx
                .query_row(
                    "SELECT id, project_id, canonical_path, access, granted_at
                     FROM file_grants WHERE project_id IS NULL AND canonical_path = ?1",
                    params![trimmed_path],
                    file_grant_from_row,
                )
                .optional()?,
        };
        if let Some(record) = existing {
            tx.commit()?;
            return Ok(record);
        }

        let now = Self::now_secs();
        let id = next_grant_id(now);
        tx.execute(
            "INSERT INTO file_grants (id, project_id, canonical_path, access, granted_at)
             VALUES (?1, ?2, ?3, 'read_only', ?4)",
            params![id, project_id, trimmed_path, now as i64],
        )?;
        tx.commit()?;

        Ok(FileGrantRecord {
            id,
            project_id: project_id.map(str::to_string),
            canonical_path: trimmed_path.to_string(),
            access: "read_only".to_string(),
            granted_at: now,
        })
    }

    /// List durable file grants for one project (`Some(id)`) or General (`None`).
    pub fn list_file_grants(&self, project_id: Option<&str>) -> Result<Vec<FileGrantRecord>> {
        let conn = self.conn()?;
        let mut grants = Vec::new();
        match project_id {
            Some(pid) => {
                let mut stmt = conn.prepare(
                    "SELECT id, project_id, canonical_path, access, granted_at
                     FROM file_grants WHERE project_id = ?1
                     ORDER BY granted_at DESC, canonical_path ASC",
                )?;
                let rows = stmt.query_map(params![pid], file_grant_from_row)?;
                for row in rows {
                    grants.push(row?);
                }
            }
            None => {
                let mut stmt = conn.prepare(
                    "SELECT id, project_id, canonical_path, access, granted_at
                     FROM file_grants WHERE project_id IS NULL
                     ORDER BY granted_at DESC, canonical_path ASC",
                )?;
                let rows = stmt.query_map([], file_grant_from_row)?;
                for row in rows {
                    grants.push(row?);
                }
            }
        }
        Ok(grants)
    }

    /// List all durable file grants across every project and General.
    pub fn list_all_file_grants(&self) -> Result<Vec<FileGrantRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, project_id, canonical_path, access, granted_at
             FROM file_grants ORDER BY granted_at DESC, canonical_path ASC",
        )?;
        let rows = stmt.query_map([], file_grant_from_row)?;
        let mut grants = Vec::new();
        for row in rows {
            grants.push(row?);
        }
        Ok(grants)
    }

    /// Revoke a durable file grant by ID.
    pub fn revoke_file_grant(&self, grant_id: &str) -> Result<bool> {
        let conn = self.conn()?;
        let deleted = conn.execute("DELETE FROM file_grants WHERE id = ?1", params![grant_id])?;
        Ok(deleted > 0)
    }

    /// Revoke a durable file grant by `(project_id, canonical_path)`.
    pub fn revoke_file_grant_by_path(
        &self,
        project_id: Option<&str>,
        canonical_path: &str,
    ) -> Result<bool> {
        let conn = self.conn()?;
        let deleted = match project_id {
            Some(pid) => conn.execute(
                "DELETE FROM file_grants WHERE project_id = ?1 AND canonical_path = ?2",
                params![pid, canonical_path],
            )?,
            None => conn.execute(
                "DELETE FROM file_grants WHERE project_id IS NULL AND canonical_path = ?1",
                params![canonical_path],
            )?,
        };
        Ok(deleted > 0)
    }
}

pub(super) fn project_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectRecord> {
    Ok(ProjectRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        root_path: row.get(2)?,
        created_at: row.get::<_, i64>(3)? as u64,
        last_opened_at: row.get::<_, i64>(4)? as u64,
    })
}

pub(super) fn file_grant_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FileGrantRecord> {
    Ok(FileGrantRecord {
        id: row.get(0)?,
        project_id: row.get(1)?,
        canonical_path: row.get(2)?,
        access: row.get(3)?,
        granted_at: row.get::<_, i64>(4)? as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_upsert_remove_preserves_sessions_and_cascades_grants() -> Result<()> {
        let store = MetadataStore::open_in_memory()?;
        let p1 = store.add_or_touch_project("pivon", "/tmp/pivon")?;
        let p1_again = store.add_or_touch_project("pivon-renamed", "/tmp/pivon")?;
        assert_eq!(p1.id, p1_again.id);
        assert_eq!(store.list_projects()?.len(), 1);

        let sess =
            store.create_session_in_project("s1", None, "Chat in pivon", Some(&p1.id))?;
        assert_eq!(sess.project_id.as_deref(), Some(p1.id.as_str()));

        let g1 = store.grant_file_read(Some(&p1.id), "/tmp/outside/report.pdf")?;
        let g1_dup = store.grant_file_read(Some(&p1.id), "/tmp/outside/report.pdf")?;
        assert_eq!(g1.id, g1_dup.id);
        let g_general = store.grant_file_read(None, "/tmp/outside/report.pdf")?;
        assert_ne!(g1.id, g_general.id);

        assert_eq!(store.list_file_grants(Some(&p1.id))?.len(), 1);
        assert_eq!(store.list_file_grants(None)?.len(), 1);

        assert!(store.remove_project(&p1.id)?);
        assert!(store.list_projects()?.is_empty());
        // Project-scoped grant cascaded, General grant remained.
        assert!(store.list_file_grants(Some(&p1.id))?.is_empty());
        assert_eq!(store.list_file_grants(None)?.len(), 1);
        // Session moved to General (`project_id = None`).
        let loaded_sess = store.get_session(&sess.id)?.expect("session preserved");
        assert_eq!(loaded_sess.project_id, None);

        assert!(store.revoke_file_grant(&g_general.id)?);
        assert!(store.list_file_grants(None)?.is_empty());
        Ok(())
    }
}
