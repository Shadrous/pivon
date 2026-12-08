use anyhow::{Context, Result};
use chrono::Local;
use pivon_core::debug::DebugSnapshot;
use pivon_memory::metadata::restore::{
    BackupStagePublicationError, BackupValidation, RestoreImportReport, ValidatedBackup,
    MAX_FULL_BACKUP_BYTES,
};
use pivon_memory::{MetadataStore, StorageStats};
use serde::Serialize;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use tracing::info;

const MAX_RECORDED_BACKUP_OPERATIONS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupOperationKind {
    Validate,
    Restore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupOperationPhase {
    Validating,
    Staging,
    WaitingForMaintenance,
    Publishing,
    Refreshing,
    Completed,
    Failed,
    CommittedNeedsRefresh,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackupOperationStatus {
    pub operation_id: u64,
    pub kind: BackupOperationKind,
    pub phase: BackupOperationPhase,
    pub message: String,
    pub result_json: Option<String>,
    pub error_message: Option<String>,
}

pub(crate) struct BackupOperationRegistry {
    active_operation_id: Option<u64>,
    statuses: VecDeque<BackupOperationStatus>,
}

impl BackupOperationRegistry {
    pub(crate) fn new() -> Self {
        Self {
            active_operation_id: None,
            statuses: VecDeque::new(),
        }
    }
}

fn backup_operations() -> &'static Mutex<BackupOperationRegistry> {
    &crate::state::api_state().backup_operations
}

fn record_restore_publication_failure(
    operation: &mut BackupOperationHandle,
    error: BackupStagePublicationError,
) -> (bool, anyhow::Error) {
    let committed = error.committed();
    let error = anyhow::Error::new(error).context("restore publication failed");
    operation.finish_error(&format!("{error:#}"), committed);
    (committed, error)
}

/// Return a stable per-operation status for validation/import progress polling.
pub fn get_full_backup_operation_status(operation_id: u64) -> Result<BackupOperationStatus> {
    let registry = backup_operations()
        .lock()
        .map_err(|_| anyhow::anyhow!("backup operation status lock poisoned"))?;
    registry
        .statuses
        .iter()
        .find(|status| status.operation_id == operation_id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("unknown or expired backup operation ID"))
}

pub(crate) struct BackupOperationHandle {
    operation_id: u64,
    finished: bool,
}

impl BackupOperationHandle {
    pub(crate) fn operation_id(&self) -> u64 {
        self.operation_id
    }

    pub(crate) fn set_phase(&mut self, phase: BackupOperationPhase) -> Result<()> {
        let mut registry = backup_operations()
            .lock()
            .map_err(|_| anyhow::anyhow!("backup operation status lock poisoned"))?;
        if registry.active_operation_id != Some(self.operation_id) {
            anyhow::bail!("backup operation is no longer current");
        }
        let status = registry
            .statuses
            .iter_mut()
            .find(|status| status.operation_id == self.operation_id)
            .ok_or_else(|| anyhow::anyhow!("backup operation status expired"))?;
        status.phase = phase;
        status.message = phase.message().to_owned();
        Ok(())
    }

    fn finish_success(&mut self, result_json: String) -> Result<()> {
        self.finish(BackupOperationPhase::Completed, Some(result_json), None)
    }

    fn finish_error(&mut self, error: &str, committed: bool) {
        if self.finished {
            return;
        }
        let phase = if committed {
            BackupOperationPhase::CommittedNeedsRefresh
        } else {
            BackupOperationPhase::Failed
        };
        let _ = self.finish(phase, None, Some(error.to_owned()));
    }

    fn finish(
        &mut self,
        phase: BackupOperationPhase,
        result_json: Option<String>,
        error_message: Option<String>,
    ) -> Result<()> {
        let mut registry = backup_operations()
            .lock()
            .map_err(|_| anyhow::anyhow!("backup operation status lock poisoned"))?;
        if registry.active_operation_id != Some(self.operation_id) {
            anyhow::bail!("backup operation is no longer current");
        }
        let status = registry
            .statuses
            .iter_mut()
            .find(|status| status.operation_id == self.operation_id)
            .ok_or_else(|| anyhow::anyhow!("backup operation status expired"))?;
        status.phase = phase;
        status.message = phase.message().to_owned();
        status.result_json = result_json;
        status.error_message = error_message;
        registry.active_operation_id = None;
        self.finished = true;
        Ok(())
    }
}

impl Drop for BackupOperationHandle {
    fn drop(&mut self) {
        if !self.finished {
            self.finish_error("backup operation ended before publishing a result", false);
        }
    }
}

impl BackupOperationPhase {
    fn message(self) -> &'static str {
        match self {
            Self::Validating => "Checking the selected backup",
            Self::Staging => "Preparing a private restore database",
            Self::WaitingForMaintenance => "Checking that the runtime is idle",
            Self::Publishing => "Publishing the restored database",
            Self::Refreshing => "Refreshing runtime and vector state",
            Self::Completed => "Backup operation completed",
            Self::Failed => "Backup operation failed",
            Self::CommittedNeedsRefresh => "Restore committed; runtime refresh needs retry",
        }
    }
}

pub(crate) fn begin_backup_operation(kind: BackupOperationKind) -> Result<BackupOperationHandle> {
    let mut registry = backup_operations()
        .lock()
        .map_err(|_| anyhow::anyhow!("backup operation status lock poisoned"))?;
    if registry.active_operation_id.is_some() {
        anyhow::bail!("another backup operation is already in progress");
    }
    let operation_id = crate::state::api_state()
        .next_backup_operation
        .fetch_add(1, Ordering::Relaxed);
    registry.statuses.push_back(BackupOperationStatus {
        operation_id,
        kind,
        phase: BackupOperationPhase::Validating,
        message: BackupOperationPhase::Validating.message().to_owned(),
        result_json: None,
        error_message: None,
    });
    while registry.statuses.len() > MAX_RECORDED_BACKUP_OPERATIONS {
        registry.statuses.pop_front();
    }
    registry.active_operation_id = Some(operation_id);
    Ok(BackupOperationHandle {
        operation_id,
        finished: false,
    })
}

/// Cross-platform Desktop directory resolver.
/// Tries system desktop directory, then user home/Desktop, then home dir, then fallback to local data dir.
pub fn resolve_desktop_dir() -> PathBuf {
    if let Some(desktop) = dirs::desktop_dir() {
        if desktop.exists() {
            return desktop;
        }
    }

    if let Ok(user_profile) = std::env::var("USERPROFILE") {
        let win_desktop = PathBuf::from(user_profile).join("Desktop");
        if win_desktop.exists() {
            return win_desktop;
        }
    }

    if let Ok(home) = std::env::var("HOME") {
        let unix_desktop = PathBuf::from(home).join("Desktop");
        if unix_desktop.exists() {
            return unix_desktop;
        }
    }

    if let Some(home) = dirs::home_dir() {
        let home_desktop = home.join("Desktop");
        if home_desktop.exists() {
            return home_desktop;
        }
        return home;
    }

    let local_exports = PathBuf::from("data/exports");
    let _ = fs::create_dir_all(&local_exports);
    local_exports
}

/// Helper to get the metadata store for export operations.
fn get_metadata_store() -> Result<MetadataStore> {
    crate::chat::get_runtime_services().map(|services| services.metadata_store())
}

/// Export full debug log containing every conversation turn, full reasoning/thought streams,
/// tool calls, and runtime metrics directly to the user's Desktop as Markdown (.md).
pub fn export_debug_log_to_desktop(
    session_id: Option<&str>,
    diagnostics: Option<&DebugSnapshot>,
) -> Result<String> {
    let sid = session_id.unwrap_or("active");
    let timestamp_str = Local::now().format("%Y%m%d_%H%M%S").to_string();
    let target_path =
        resolve_desktop_dir().join(format!("pivon_debug_session_{}_{}.md", sid, timestamp_str));
    export_debug_log_to_path(sid, diagnostics, &target_path)
}

pub(crate) fn export_debug_log_to_path(
    session_id: &str,
    diagnostics: Option<&DebugSnapshot>,
    target_path: &Path,
) -> Result<String> {
    let now = Local::now();
    let date_human = now.format("%Y-%m-%d %H:%M:%S").to_string();

    if let Some(snapshot) = diagnostics {
        if snapshot.session_id() != session_id {
            anyhow::bail!(
                "Diagnostic snapshot belongs to session '{}', not '{}'.",
                snapshot.session_id(),
                session_id
            );
        }
    }

    let mut md = String::new();
    md.push_str("# 🪵 Pivon Session Debug Log\n\n");
    md.push_str(
        "> **Diagnostic Transcript with Full Thought Processes & Tool Execution Traces**\n\n",
    );

    md.push_str("## 📋 Session Metadata\n\n");
    md.push_str("| Property | Value |\n");
    md.push_str("|---|---|\n");
    md.push_str(&format!("| **Session ID** | `{}` |\n", session_id));
    md.push_str(&format!("| **Export Timestamp** | `{}` |\n", date_human));

    let config = crate::settings::get_config();
    let hw = crate::settings::get_hardware_profile();
    let snap = crate::system::get_vram_snapshot().ok();

    md.push_str(&format!("| **Active Model** | `{}` |\n", config.model_file));
    md.push_str(&format!("| **GPU Accelerator** | `{}` |\n", hw.gpu_name));
    if let Some(snap) = snap {
        let gpu_load = snap
            .gpu_utilization_pct
            .map(|value| format!("{value}%"))
            .unwrap_or_else(|| "Unavailable".to_string());
        md.push_str(&format!(
            "| **VRAM Status** | {} MB Used / {} MB Total ({} GPU Load) |\n",
            snap.used_mb, snap.total_mb, gpu_load
        ));
    } else {
        md.push_str("| **VRAM Status** | Unavailable |\n");
    }
    md.push_str(&format!(
        "| **Context Ceiling** | {} tokens (Safe Limit: {} tokens) |\n",
        config.context_length, hw.safe_limit
    ));
    md.push_str(&format!(
        "| **Thinking Mode** | `{}` |\n",
        config.thinking_mode().label()
    ));
    md.push_str(&format!(
        "| **Internet / Web Tools** | `{}` |\n",
        if config.internet_enabled {
            "Online"
        } else {
            "Offline"
        }
    ));
    md.push_str("\n---\n\n");

    md.push_str("## 💬 Complete Conversation Timeline\n\n");

    // 1. Prefer Rust-owned live diagnostics, while retaining the complete
    // persisted session when a session identifier is available.
    if let Some(snapshot) = diagnostics {
        if let Ok(store) = get_metadata_store() {
            if let Ok(sql_md) = store.export_session_markdown(session_id) {
                md.push_str("### Persisted Session\n\n");
                md.push_str(&sql_md);
                md.push_str("\n---\n\n");
            }
        }
        md.push_str("*Transcript scope: persisted session plus Rust-owned live diagnostics.*\n\n");
        if !snapshot.messages().is_empty() {
            for (idx, msg) in snapshot.messages().iter().enumerate() {
                let role = msg
                    .get("role")
                    .and_then(|r| r.as_str())
                    .unwrap_or("unknown");
                let content = msg.get("content").and_then(|c| c.as_str()).unwrap_or("");
                let thought = msg.get("thought").and_then(|t| t.as_str());
                let tools = msg.get("tools").and_then(|t| t.as_array());

                let role_header = match role {
                    "user" => "👤 User Turn",
                    "assistant" => "🤖 Assistant Turn (Pivon)",
                    "tool" => "🔧 Tool Execution",
                    _ => role,
                };

                md.push_str(&format!("### Turn {}: {}\n\n", idx + 1, role_header));

                // If thought process is recorded for this assistant turn
                if let Some(th) = thought {
                    if !th.trim().is_empty() {
                        md.push_str("<details open>\n<summary><b>🧠 Reasoning & Thought Process</b></summary>\n\n");
                        md.push_str("```text\n");
                        md.push_str(th.trim());
                        md.push_str("\n```\n</details>\n\n");
                    }
                }

                // If tool calls were recorded
                if let Some(tool_list) = tools {
                    if !tool_list.is_empty() {
                        md.push_str("#### 🛠️ Tool Invocations\n\n");
                        for t in tool_list {
                            let t_call_id = t
                                .get("tool_call_id")
                                .and_then(|id| id.as_str())
                                .unwrap_or("unknown");
                            let t_name = t
                                .get("tool_name")
                                .and_then(|n| n.as_str())
                                .unwrap_or("tool");
                            let t_args = t
                                .get("arguments")
                                .map(|a| a.to_string())
                                .unwrap_or_default();
                            let t_out = t
                                .get("output")
                                .and_then(|o| o.as_str())
                                .unwrap_or("(no output)");

                            md.push_str(&format!("- **Tool:** `{}`\n", t_name));
                            md.push_str(&format!("  - **Call ID:** `{}`\n", t_call_id));
                            if !t_args.is_empty() {
                                md.push_str(&format!("  - **Arguments:** `{}`\n", t_args));
                            }
                            md.push_str("  - **Result:**\n");
                            md.push_str("    ```text\n");
                            for line in t_out.lines() {
                                md.push_str(&format!("    {}\n", line));
                            }
                            md.push_str("    ```\n");
                        }
                        md.push('\n');
                    }
                }

                if !content.is_empty() {
                    md.push_str("#### 📄 Content Output\n\n");
                    md.push_str(content);
                    md.push_str("\n\n");
                }

                md.push_str("---\n\n");
            }
        }
    } else if let Ok(store) = get_metadata_store() {
        md.push_str("*Transcript scope: persisted session only; no live diagnostic snapshot was available.*\n\n");
        if let Ok(sql_md) = store.export_session_markdown(session_id) {
            md.push_str(&sql_md);
        }
    }

    // Append active/uncommitted thought stream if present. It is part of the
    // same session-bound snapshot, never a separately selected global value.
    if let Some(at) = diagnostics.map(|snapshot| snapshot.active_thought()) {
        if !at.trim().is_empty() {
            md.push_str("### ⚡ Active Thought Buffer (Uncommitted)\n\n");
            md.push_str("<details open>\n<summary><b>🧠 Live Thinking Stream</b></summary>\n\n");
            md.push_str("```text\n");
            md.push_str(at.trim());
            md.push_str("\n```\n</details>\n\n---\n\n");
        }
    }

    md.push_str("\n*End of Debug Log — Generated by Pivon Core.*\n");

    fs::write(target_path, md)
        .with_context(|| format!("Failed to write debug log to {}", target_path.display()))?;

    info!(
        "Exported session debug log to Desktop: {}",
        target_path.display()
    );
    Ok(target_path.to_string_lossy().to_string())
}

/// Detailed summary of a full backup export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupExportSummary {
    pub path: PathBuf,
    pub copied_attachments: usize,
    pub missing_attachments: Vec<String>,
    pub workflow_count: usize,
}

/// Export full SQLite backup (including saved workflows and `.attachments` sidecar)
/// to a specified file or default timestamped file in Desktop/data.
///
/// All three sources (conversations DB, workflows DB, attachment store) are bound
/// to the same active runtime lease so a pending data-root change never mixes profiles.
pub fn export_full_backup_to_file_detailed(
    dest_path: Option<&Path>,
) -> Result<BackupExportSummary> {
    let runtime = crate::chat::get_runtime_services()?;
    let active_root = runtime.config().resolve_data_dir();
    let store = runtime.metadata_store();
    let mut payload = store.export_full_backup_payload()?;
    let workflows_path = active_root.join("db").join("workflows.sqlite");
    if workflows_path.is_file() {
        payload.workflows =
            pivon_memory::workflows::WorkflowStore::open(&workflows_path)?.list_workflows()?;
    }
    let workflow_count = payload.workflows.len();
    let attachment_ids = payload.referenced_attachment_ids();
    let json_str =
        serde_json::to_string_pretty(&payload).context("Failed to serialize full backup JSON")?;

    let target_file = match dest_path {
        Some(p) => p.to_path_buf(),
        None => {
            let desktop = resolve_desktop_dir();
            let timestamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
            desktop.join(format!("pivon_full_backup_{}.json", timestamp))
        }
    };

    if let Some(parent) = target_file.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).with_context(|| {
                format!("Failed to create backup directory {}", parent.display())
            })?;
        }
    }

    // Write the JSON to a sibling temp file and stage the sidecar attachments
    // first, then publish both together so a failure preserves any previous
    // backup JSON and sidecar intact.
    let mut temp_name = target_file.file_name().unwrap_or_default().to_os_string();
    temp_name.push(format!(".tmp-{}", std::process::id()));
    let temp_file = target_file.with_file_name(temp_name);
    fs::write(&temp_file, &json_str)
        .with_context(|| format!("Failed to write backup JSON to {}", target_file.display()))?;

    let staged_attachments = match crate::attachments::stage_ids_for_backup(
        &attachment_ids,
        &active_root.join("attachments"),
        &target_file,
    ) {
        Ok(staged) => staged,
        Err(err) => {
            let _ = fs::remove_file(&temp_file);
            return Err(err);
        }
    };

    let attachment_report = staged_attachments.publish_with_json(&temp_file, &target_file)?;

    if attachment_report.copied > 0 {
        info!(
            "Copied {} attachment files to {}",
            attachment_report.copied,
            crate::attachments::backup_folder(&target_file).display()
        );
    }
    if !attachment_report.missing_ids.is_empty() {
        tracing::warn!(
            "Backup exported with {} missing referenced attachment file(s)",
            attachment_report.missing_ids.len()
        );
    }

    info!("Full database backup written to: {}", target_file.display());
    Ok(BackupExportSummary {
        path: target_file,
        copied_attachments: attachment_report.copied,
        missing_attachments: attachment_report.missing_ids,
        workflow_count,
    })
}

/// Validate a selected portable backup without changing the active profile.
pub fn validate_full_backup_file(path: &Path) -> Result<BackupValidation> {
    let operation = begin_backup_operation(BackupOperationKind::Validate)?;
    run_full_backup_validation(path.to_path_buf(), operation)
}

pub(crate) fn run_full_backup_validation(
    path: PathBuf,
    mut operation: BackupOperationHandle,
) -> Result<BackupValidation> {
    let validation = (|| {
        operation.set_phase(BackupOperationPhase::Validating)?;
        let bytes = read_bounded_backup(&path)?;
        ValidatedBackup::parse(&bytes).map(|backup| backup.summary())
    })();
    match validation {
        Ok(validation) => {
            operation.finish_success(serde_json::to_string(&validation)?)?;
            Ok(validation)
        }
        Err(error) => {
            operation.finish_error(&format!("{error:#}"), false);
            Err(error)
        }
    }
}

/// Replace the active profile from a selected portable backup after the exact
/// destructive confirmation. Restore requires an idle, unchanged runtime root.
pub fn restore_full_backup_from_file(
    path: &Path,
    destructive_confirmation: &str,
) -> Result<RestoreImportReport> {
    let operation = begin_backup_operation(BackupOperationKind::Restore)?;
    run_full_backup_restore(
        path.to_path_buf(),
        destructive_confirmation.to_owned(),
        operation,
    )
}

pub(crate) fn run_full_backup_restore(
    path: PathBuf,
    destructive_confirmation: String,
    mut operation: BackupOperationHandle,
) -> Result<RestoreImportReport> {
    let mut committed = false;
    let result = (|| {
        if destructive_confirmation != "DELETE" {
            anyhow::bail!("restore confirmation must exactly match DELETE");
        }

        operation.set_phase(BackupOperationPhase::Validating)?;
        let bytes = read_bounded_backup(&path)?;
        // Parse and validate the whole input once before staging or acquiring active state.
        let validated = ValidatedBackup::parse(&bytes)?;
        let validation = validated.summary();
        let coordinator = crate::chat::get_runtime_coordinator()?;
        let _transition = crate::settings::config_transition()
            .lock()
            .map_err(|_| anyhow::anyhow!("configuration transition lock poisoned"))?;
        let status = coordinator.status();
        let active_root = PathBuf::from(&status.active_data_dir);
        let database_directory = active_root.join("db");
        let stage_seq = crate::state::api_state()
            .next_restore_stage
            .fetch_add(1, Ordering::Relaxed);
        let stage_path = database_directory.join(format!(
            ".pivon-restore-{}-{}.sqlite",
            std::process::id(),
            stage_seq
        ));
        let stage = RestoreStage(stage_path);
        operation.set_phase(BackupOperationPhase::Staging)?;
        let report = validated
            .stage_to(&stage.0)
            .context("restore input failed staging validation")?;
        if report.source_version != validation.source_version {
            anyhow::bail!("restore validation version changed while staging");
        }
        let backup_workflows = validated.workflows();

        operation.set_phase(BackupOperationPhase::WaitingForMaintenance)?;
        let mut maintenance = coordinator
            .maintenance_lease(&active_root, status.active_revision)
            .context("restore could not acquire an idle matching runtime owner")?;
        let store = maintenance.metadata_store();
        operation.set_phase(BackupOperationPhase::Publishing)?;
        // Open, lock, and prepare the live `workflows.sqlite` replacement
        // BEFORE committing `pivon.db`. If `workflows.sqlite` is unavailable,
        // unwritable, or fails any constraint, restore aborts here with zero
        // live mutations. If `pivon.db` publication fails, `prepared_workflows`
        // drops and rolls back automatically.
        let prepared_workflows = if let Some(workflows) = backup_workflows {
            crate::workflows::clear_cached_store();
            let workflows_path = active_root.join("db").join("workflows.sqlite");
            Some(
                pivon_memory::workflows::WorkflowStore::prepare_replace_all_at(
                    &workflows_path,
                    workflows,
                )
                .context("live workflow database could not be prepared for restore")?,
            )
        } else {
            None
        };
        if let Err(error) = store.publish_full_backup_stage(&stage.0) {
            drop(prepared_workflows);
            let (publication_committed, error) =
                record_restore_publication_failure(&mut operation, error);
            committed = publication_committed;
            return Err(error);
        }
        committed = true;
        if let Some(prepared) = prepared_workflows {
            if let Err(error) = prepared.commit() {
                let error = anyhow::anyhow!(
                    "restore committed conversation data, but committing workflows failed: {error:#}"
                );
                operation.finish_error(&format!("{error:#}"), true);
                return Err(error);
            }
        }
        // Attachment files saved beside the backup; the messages reference
        // them by content hash. Missing files show as placeholders.
        match crate::attachments::restore_from_backup_into(&path, &active_root) {
            Ok(0) => {}
            Ok(count) => info!("Restored {count} attachment files"),
            Err(error) => tracing::warn!("Attachment files were not restored: {error:#}"),
        }
        if let Err(error) = crate::attachments::remove_unreferenced_in(&store, &active_root) {
            tracing::warn!("Post-restore attachment cleanup failed: {error:#}");
        }

        // The database now carries a durable dirty marker; even if cache-file
        // removal fails, later RAG reads refuse the stale generation and require rebuild.
        operation.set_phase(BackupOperationPhase::Refreshing)?;
        let cache_error = maintenance.rag_pipeline().clear_cache().err();
        let context_error = crate::chat::reset_context_after_restore().err();
        if let Some(error) = cache_error.or(context_error) {
            let admission_error = maintenance.finish().err();
            let error = if let Some(admission_error) = admission_error {
                anyhow::anyhow!("restore committed, but runtime refresh needs retry: {error:#}; profile admission refresh also failed: {admission_error:#}")
            } else {
                anyhow::anyhow!("restore committed, but runtime refresh needs retry: {error:#}")
            };
            operation.finish_error(&format!("{error:#}"), true);
            return Err(error);
        }

        if let Err(error) = maintenance.finish() {
            let error = anyhow::anyhow!(
                "restore committed, but profile admission could not return to shared mode: {error:#}"
            );
            operation.finish_error(&format!("{error:#}"), true);
            return Err(error);
        }

        info!(
            "Restored portable backup version {}: {} sessions, {} messages; {} scheduled tasks remain disabled",
            report.source_version,
            report.session_count,
            report.message_count,
            report.disabled_task_count
        );
        operation.finish_success(serde_json::to_string(&report)?)?;
        Ok(report)
    })();

    match result {
        Ok(report) => Ok(report),
        Err(error) => {
            operation.finish_error(&format!("{error:#}"), committed);
            Err(error)
        }
    }
}

fn read_bounded_backup(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path)
        .with_context(|| format!("failed to open selected backup {}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_FULL_BACKUP_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed to read selected backup {}", path.display()))?;
    if bytes.len() > MAX_FULL_BACKUP_BYTES {
        anyhow::bail!(
            "backup exceeds the {} MiB size limit",
            MAX_FULL_BACKUP_BYTES / (1024 * 1024)
        );
    }
    Ok(bytes)
}

struct RestoreStage(PathBuf);

impl Drop for RestoreStage {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        for suffix in [
            "-wal",
            "-shm",
            "-journal",
            ".runtime.lock",
            ".runtime.lock.maintenance",
        ] {
            let mut sidecar = self.0.as_os_str().to_os_string();
            sidecar.push(suffix);
            let _ = fs::remove_file(PathBuf::from(sidecar));
        }
    }
}

/// Retrieve live database storage statistics.
pub fn get_storage_stats() -> Result<StorageStats> {
    let store = get_metadata_store()?;
    store.get_storage_stats()
}

/// Wipe the exact configured TurboVec index and invalidate the active owner.
pub fn wipe_vector_cache() -> Result<usize> {
    let services = crate::chat::get_runtime_services()?;
    let deleted_count = usize::from(services.rag_pipeline().clear_cache()?);

    info!(
        "Wiped {} configured vector cache index file at {}",
        deleted_count,
        crate::settings::get_config()
            .resolve_data_dir()
            .join("vectors")
            .join("index.tvec")
            .display()
    );
    Ok(deleted_count)
}

/// Reset source trust graph to initial curated domain seeds.
pub fn reset_trust_scores() -> Result<usize> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = runtime.metadata_store();
    store.reset_trust_scores_to_curated()
}

/// Clear all conversation history (sessions, messages, summaries).
pub fn clear_all_conversations() -> Result<()> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = runtime.metadata_store();
    store.clear_session_history()?;
    if let Err(error) = crate::attachments::remove_unreferenced(&store) {
        tracing::warn!("Failed to remove attachments after clearing conversations: {error:#}");
    }
    Ok(())
}

/// List recent step-journaled file batch operations newest-first.
pub fn list_file_batches(limit: usize) -> Result<Vec<pivon_memory::FileBatchRunRecord>> {
    let store = get_metadata_store()?;
    store.list_file_batches(limit)
}

/// Inspect a persisted file batch run and its per-step journal.
pub fn get_file_batch(
    batch_id: &str,
) -> Result<
    Option<(
        pivon_memory::FileBatchRunRecord,
        Vec<pivon_memory::FileBatchStepRecord>,
    )>,
> {
    let store = get_metadata_store()?;
    store.get_file_batch(batch_id)
}

/// Safely undo untouched applied steps of a file batch while preserving any
/// files externally edited after the batch ran.
pub fn undo_file_batch(batch_id: &str) -> Result<pivon_tools::file_batch::BatchUndoReport> {
    let store = get_metadata_store()?;
    pivon_tools::file_batch::undo_batch(&store, batch_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_BACKUP: AtomicU64 = AtomicU64::new(1);

    struct TemporaryBackup(PathBuf);

    impl TemporaryBackup {
        fn new() -> Self {
            let id = NEXT_BACKUP.fetch_add(1, Ordering::Relaxed);
            Self(std::env::temp_dir().join(format!(
                "pivon-m03-api-backup-{}-{id}.json",
                std::process::id()
            )))
        }
    }

    impl Drop for TemporaryBackup {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn test_desktop_dir_resolution() {
        let desktop = resolve_desktop_dir();
        assert!(!desktop.to_string_lossy().is_empty());
    }

    #[test]
    fn test_export_debug_log_to_desktop() {
        let mut recorder = pivon_core::debug::DebugRecorder::new();
        recorder.set_enabled(true);
        recorder.begin("test_sess_debug", 1);
        recorder.record_content(1, "The time is 14:00.");
        recorder.record_thought(1, "Active pondering thoughts...");
        recorder.record_tool(
            1,
            "call-time",
            "get_current_time",
            &serde_json::json!({}),
            Some("14:00 Local Time"),
        );
        let snapshot = match recorder.snapshot_for_session("test_sess_debug") {
            pivon_core::debug::DebugSnapshotLookup::Available(snapshot) => snapshot,
            _ => panic!("debug snapshot missing"),
        };
        let path_res = export_debug_log_to_desktop(Some("test_sess_debug"), Some(&snapshot));

        assert!(path_res.is_ok());
        let log_path = path_res.unwrap();
        assert!(log_path.ends_with(".md"));
        assert!(Path::new(&log_path).exists());

        // Read content and verify thought presence
        let content = fs::read_to_string(&log_path).unwrap();
        assert!(content.contains("Active pondering thoughts..."));
        assert!(content.contains("get_current_time"));
        assert!(content.contains("call-time"));

        // Cleanup test artifact
        let _ = fs::remove_file(&log_path);
    }

    #[test]
    fn test_storage_stats_and_reset_api() {
        let stats = get_storage_stats();
        assert!(stats.is_ok());

        let seeds = reset_trust_scores();
        assert!(seeds.is_ok());
        assert!(seeds.unwrap() > 30);
    }

    #[test]
    fn full_backup_api_writes_the_versioned_snapshot_to_the_requested_path() {
        let destination = TemporaryBackup::new();

        let exported = export_full_backup_to_file_detailed(Some(&destination.0))
            .unwrap()
            .path;

        assert_eq!(exported, destination.0);
        let json = fs::read_to_string(&exported).unwrap();
        let backup: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(backup["version"], "0.6.0");
        assert!(backup["trust_statistics"].is_array());
        assert!(backup["scheduled_task_runs"].is_array());
        assert!(backup["explicit_memories"].is_array());
        assert!(backup["explicit_memory_revisions"].is_array());
    }

    #[test]
    fn restore_stage_drop_removes_stage_owned_lock_sidecars() {
        let destination = TemporaryBackup::new();
        let stage = destination.0.with_extension("stage.sqlite");
        for suffix in [
            "",
            "-wal",
            "-shm",
            "-journal",
            ".runtime.lock",
            ".runtime.lock.maintenance",
        ] {
            let mut path = stage.as_os_str().to_os_string();
            path.push(suffix);
            fs::write(PathBuf::from(path), b"stage-owned").unwrap();
        }

        drop(RestoreStage(stage.clone()));

        assert!(!stage.exists());
        for suffix in [
            "-wal",
            "-shm",
            "-journal",
            ".runtime.lock",
            ".runtime.lock.maintenance",
        ] {
            let mut path = stage.as_os_str().to_os_string();
            path.push(suffix);
            assert!(
                !PathBuf::from(path).exists(),
                "stage sidecar {suffix} remains"
            );
        }
    }

    #[test]
    fn confirmed_file_restore_replaces_only_the_private_configured_profile() {
        const TEST_NAME: &str =
            "export::tests::confirmed_file_restore_replaces_only_the_private_configured_profile";
        if !crate::test_support::in_isolated_process_without_inherited_data_root(TEST_NAME) {
            return;
        }

        let runtime = crate::chat::get_runtime_coordinator().unwrap();
        let status = runtime.status();
        let private_root = PathBuf::from(&status.active_data_dir);
        let active_lease = runtime.services();
        let active_store = active_lease.metadata_store().clone();
        active_store
            .create_session("discarded-private-session", None, "Discarded")
            .unwrap();
        drop(active_lease);

        let backup_store = MetadataStore::open_in_memory().unwrap();
        backup_store
            .create_session("imported-private-session", None, "Imported")
            .unwrap();
        let backup_path = private_root.join("selected-backup.json");
        fs::write(
            &backup_path,
            backup_store.export_full_backup_json().unwrap(),
        )
        .unwrap();
        drop(backup_store);

        let operation = begin_backup_operation(BackupOperationKind::Restore).unwrap();
        let operation_id = operation.operation_id();
        let report = run_full_backup_restore(backup_path, "DELETE".to_owned(), operation).unwrap();
        assert_eq!(report.session_count, 1);
        assert_eq!(report.source_version, "0.6.0");
        assert_eq!(
            get_full_backup_operation_status(operation_id)
                .unwrap()
                .phase,
            BackupOperationPhase::Completed
        );

        let reopened = runtime.services();
        let sessions = reopened.metadata_store().list_sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "imported-private-session");
        assert!(active_store
            .get_session("discarded-private-session")
            .unwrap()
            .is_none());
        drop(reopened);
        drop(active_store);
        drop(runtime);
    }

    #[test]
    fn backup_operation_phases_and_terminal_results_remain_bound_to_their_ids() {
        let mut first = begin_backup_operation(BackupOperationKind::Validate).unwrap();
        let first_id = first.operation_id();
        assert_eq!(
            get_full_backup_operation_status(first_id).unwrap().phase,
            BackupOperationPhase::Validating
        );
        assert!(begin_backup_operation(BackupOperationKind::Restore).is_err());

        first.set_phase(BackupOperationPhase::Staging).unwrap();
        assert_eq!(
            get_full_backup_operation_status(first_id).unwrap().phase,
            BackupOperationPhase::Staging
        );
        first
            .finish_success("{\"validated\":true}".to_owned())
            .unwrap();

        let mut second = begin_backup_operation(BackupOperationKind::Restore).unwrap();
        let second_id = second.operation_id();
        assert_ne!(first_id, second_id);
        second.finish_error("injected precommit failure", false);

        let first_status = get_full_backup_operation_status(first_id).unwrap();
        assert_eq!(first_status.phase, BackupOperationPhase::Completed);
        assert_eq!(
            first_status.result_json.as_deref(),
            Some("{\"validated\":true}")
        );
        let second_status = get_full_backup_operation_status(second_id).unwrap();
        assert_eq!(second_status.phase, BackupOperationPhase::Failed);
        assert_eq!(
            second_status.error_message.as_deref(),
            Some("injected precommit failure")
        );

        let mut third = begin_backup_operation(BackupOperationKind::Restore).unwrap();
        let third_id = third.operation_id();
        third.set_phase(BackupOperationPhase::Publishing).unwrap();
        let (committed, error) = record_restore_publication_failure(
            &mut third,
            BackupStagePublicationError::Committed(anyhow::anyhow!(
                "injected post-commit cleanup failure"
            )),
        );
        assert!(committed);
        assert!(format!("{error:#}").contains("cleanup failure"));
        assert_eq!(
            get_full_backup_operation_status(third_id).unwrap().phase,
            BackupOperationPhase::CommittedNeedsRefresh
        );
    }

    #[test]
    fn interrupted_five_file_batch_discovery_inspection_and_safe_undo() {
        const TEST_NAME: &str =
            "export::tests::interrupted_five_file_batch_discovery_inspection_and_safe_undo";
        if !crate::test_support::in_isolated_process_without_inherited_data_root(TEST_NAME) {
            return;
        }

        let runtime = crate::chat::get_runtime_coordinator().unwrap();
        let private_root = PathBuf::from(&runtime.status().active_data_dir);
        let work_dir = private_root.join("batch-work");
        let src_dir = work_dir.join("src");
        let dst_dir = work_dir.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();

        let mut step_records = Vec::new();
        let batch_id = "batch_interrupted_five_moves";
        let now = 1_730_000_000_u64;
        for i in 0..5 {
            let src = src_dir.join(format!("file_{i}.txt"));
            let dst = dst_dir.join(format!("file_{i}.txt"));
            let content = format!("original-content-{i}");
            let hash = {
                use sha2::{Digest, Sha256};
                format!("{:x}", Sha256::digest(content.as_bytes()))
            };
            if i < 2 {
                // First 2 moves completed before interruption.
                fs::write(&dst, content.as_bytes()).unwrap();
                step_records.push(pivon_memory::FileBatchStepRecord {
                    batch_id: batch_id.to_string(),
                    step_index: i,
                    op_kind: "move".to_string(),
                    src_path: src.display().to_string(),
                    dst_path: dst.display().to_string(),
                    status: "applied".to_string(),
                    src_sha256: Some(hash.clone()),
                    dst_sha256_after: Some(hash),
                    error: None,
                    updated_at: now,
                });
            } else {
                // Remaining 3 moves never ran.
                fs::write(&src, content.as_bytes()).unwrap();
                step_records.push(pivon_memory::FileBatchStepRecord {
                    batch_id: batch_id.to_string(),
                    step_index: i,
                    op_kind: "move".to_string(),
                    src_path: src.display().to_string(),
                    dst_path: dst.display().to_string(),
                    status: "pending".to_string(),
                    src_sha256: Some(hash),
                    dst_sha256_after: None,
                    error: None,
                    updated_at: now,
                });
            }
        }

        let store = get_metadata_store().unwrap();
        store
            .create_file_batch(
                &pivon_memory::FileBatchRunRecord {
                    batch_id: batch_id.to_string(),
                    session_id: None,
                    status: "in_progress".to_string(),
                    created_at: now,
                    updated_at: now,
                },
                &step_records,
            )
            .unwrap();

        // Externally edit moved file #0 after interruption.
        let edited_bytes = b"externally-edited-bytes-\x00\x01\xff";
        fs::write(dst_dir.join("file_0.txt"), edited_bytes).unwrap();

        // Discover without knowing the ID via pivon_api::export::list_file_batches.
        let batches = list_file_batches(10).unwrap();
        assert_eq!(batches.len(), 1);
        let discovered_id = batches[0].batch_id.clone();
        assert_eq!(batches[0].status, "in_progress");

        // Inspect via get_file_batch: 2 completed, 3 unexecuted.
        let (run, steps) = get_file_batch(&discovered_id).unwrap().unwrap();
        assert_eq!(run.batch_id, discovered_id);
        assert_eq!(steps.iter().filter(|s| s.status == "applied").count(), 2);
        assert_eq!(steps.iter().filter(|s| s.status == "pending").count(), 3);

        // Undo via undo_file_batch: external edit preserved byte-for-byte, move #1 reverted.
        let report = undo_file_batch(&discovered_id).unwrap();
        assert_eq!(report.reverted, 1);
        assert_eq!(report.preserved_external_edits.len(), 1);
        assert_eq!(fs::read(dst_dir.join("file_0.txt")).unwrap(), edited_bytes);
        assert!(!src_dir.join("file_0.txt").exists());
        assert!(!dst_dir.join("file_1.txt").exists());
        assert_eq!(
            fs::read_to_string(src_dir.join("file_1.txt")).unwrap(),
            "original-content-1"
        );
    }
}
