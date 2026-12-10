//! Workspace projects and durable per-file read-only grants.

use crate::chat::get_runtime_services;
use anyhow::{bail, Result};
use pivon_core::config::PivonConfig;
use pivon_memory::{FileGrantRecord, MetadataStore, ProjectRecord};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// A non-media file attached to a composer draft by path reference.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DraftFileReference {
    pub path: PathBuf,
    pub name: String,
    pub grant_id: Option<String>,
    pub is_outside_project: bool,
    pub is_office_doc: bool,
}

/// List all registered sidebar projects ordered by most recently opened.
pub fn list_projects() -> Result<Vec<ProjectRecord>> {
    let runtime = get_runtime_services()?;
    runtime.metadata_store().list_projects()
}

/// Register a directory as a sidebar project (or touch `last_opened_at` if already registered).
pub fn add_project(root_path: &Path) -> Result<ProjectRecord> {
    if !root_path.exists() {
        bail!("Project folder '{}' does not exist.", root_path.display());
    }
    let canonical = std::fs::canonicalize(root_path).map_err(|e| {
        anyhow::anyhow!(
            "Failed to resolve project folder '{}': {}",
            root_path.display(),
            e
        )
    })?;
    if !canonical.is_dir() {
        bail!("'{}' is not a folder.", canonical.display());
    }
    let name = canonical
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| canonical.display().to_string());
    let runtime = get_runtime_services()?;
    runtime
        .metadata_store()
        .add_or_touch_project(&name, &canonical.to_string_lossy())
}

/// Rename a registered project.
pub fn rename_project(project_id: &str, name: &str) -> Result<ProjectRecord> {
    let runtime = get_runtime_services()?;
    runtime.metadata_store().rename_project(project_id, name)
}

/// Remove a project from the sidebar, preserving its conversations in General
/// and cascading its project-scoped file grants.
pub fn remove_project(project_id: &str) -> Result<bool> {
    let runtime = get_runtime_services()?;
    let removed = runtime.metadata_store().remove_project(project_id)?;
    crate::state::api_state().clear_cached_mcp_tools();
    Ok(removed)
}

/// List durable file grants for one project (`Some(id)`) or General (`None`).
pub fn list_file_grants(project_id: Option<&str>) -> Result<Vec<FileGrantRecord>> {
    let runtime = get_runtime_services()?;
    runtime.metadata_store().list_file_grants(project_id)
}

/// List all durable file grants across every project and General.
pub fn list_all_file_grants() -> Result<Vec<FileGrantRecord>> {
    let runtime = get_runtime_services()?;
    runtime.metadata_store().list_all_file_grants()
}

/// Validate a non-media file for the active project (or General) and persist a
/// durable exact-file read-only grant if the file lives outside the workspace root.
pub fn grant_or_reference_file(
    project_id: Option<&str>,
    path: &Path,
) -> Result<DraftFileReference> {
    let canonical = pivon_tools::path_policy::validate_file_grant_path(path)?;
    let name = canonical
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| canonical.display().to_string());
    let is_office_doc = is_office_document(&canonical);

    let runtime = get_runtime_services()?;
    let config = runtime.config();
    let store = runtime.metadata_store();

    let workspace_root = project_id
        .and_then(|pid| store.get_project(pid).ok().flatten())
        .map(|p| PathBuf::from(p.root_path))
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| config.resolve_project_folder());

    let inside = pivon_tools::PathPolicy::new(workspace_root).allows_existing_read(&canonical);
    if inside {
        return Ok(DraftFileReference {
            path: canonical,
            name,
            grant_id: None,
            is_outside_project: false,
            is_office_doc,
        });
    }

    let grant = store.grant_file_read(project_id, &canonical.to_string_lossy())?;
    crate::state::api_state().clear_cached_mcp_tools();
    Ok(DraftFileReference {
        path: canonical,
        name,
        grant_id: Some(grant.id),
        is_outside_project: true,
        is_office_doc,
    })
}

/// Revoke a durable file grant and invalidate cached MCP transports so the OS
/// sandbox drops the literal read rule on next spawn.
pub fn revoke_file_grant(grant_id: &str) -> Result<bool> {
    let runtime = get_runtime_services()?;
    let revoked = runtime.metadata_store().revoke_file_grant(grant_id)?;
    crate::state::api_state().clear_cached_mcp_tools();
    Ok(revoked)
}

/// Resolve `(project_id, workspace_root, granted_read_files)` for a session.
pub fn resolve_session_workspace(
    store: &MetadataStore,
    config: &PivonConfig,
    session_id: &str,
) -> (Option<String>, PathBuf, Vec<PathBuf>) {
    let project_id = store
        .get_session(session_id)
        .ok()
        .flatten()
        .and_then(|s| s.project_id);
    let workspace_root = project_id
        .as_deref()
        .and_then(|pid| store.get_project(pid).ok().flatten())
        .map(|p| PathBuf::from(p.root_path))
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| config.resolve_project_folder());
    let granted_files = store
        .list_file_grants(project_id.as_deref())
        .unwrap_or_default()
        .into_iter()
        .map(|g| PathBuf::from(g.canonical_path))
        .filter(|p| p.is_file())
        .collect();
    (project_id, workspace_root, granted_files)
}

/// Returns `true` when `path` is an Office/PDF document handled by `office-docs` MCP.
pub fn is_office_document(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "pdf" | "docx" | "xlsx" | "pptx" | "doc" | "xls" | "ppt" | "odt" | "ods" | "odp" | "rtf"
    )
}

/// Returns `true` when the curated `office-docs` MCP is installed and enabled.
pub fn is_office_mcp_enabled() -> bool {
    let config = crate::settings::get_config();
    pivon_core::mcp_catalog::list_catalog_entries(&config)
        .unwrap_or_default()
        .into_iter()
        .any(|entry| entry.entry.id == "office-docs" && entry.installed && entry.enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn office_document_extension_detection() {
        assert!(is_office_document(Path::new("/tmp/Q3.xlsx")));
        assert!(is_office_document(Path::new("/tmp/Report.PDF")));
        assert!(is_office_document(Path::new("/tmp/notes.docx")));
        assert!(is_office_document(Path::new("/tmp/deck.pptx")));
        assert!(!is_office_document(Path::new("/tmp/main.rs")));
        assert!(!is_office_document(Path::new("/tmp/photo.png")));
    }
}
