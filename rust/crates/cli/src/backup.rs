use anyhow::{Context, Result};
use piertanova_core::context::ContextManager;
use piertanova_memory::metadata::restore::{
    stage_full_backup_json, validate_full_backup_json, BackupValidation, RestoreImportReport,
    MAX_FULL_BACKUP_BYTES,
};
use std::fs::{self, File};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_CLI_RESTORE_STAGE: AtomicU64 = AtomicU64::new(1);

pub(crate) fn parse_cli_restore_path(raw: &str) -> Result<PathBuf> {
    let trimmed = raw.trim();
    let unquoted = if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    if unquoted.is_empty() {
        anyhow::bail!("a backup file path is required");
    }
    Ok(PathBuf::from(unquoted))
}

pub(crate) fn load_and_validate_cli_backup(
    path: &std::path::Path,
) -> Result<(Vec<u8>, BackupValidation)> {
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
    let validation = validate_full_backup_json(&bytes)?;
    Ok((bytes, validation))
}

pub(crate) fn print_cli_backup_validation(validation: &BackupValidation) {
    println!(
        "✅ Backup {} is valid: {} sessions, {} messages, {} summaries, {} trust domains, {} scheduled tasks ({} runs), and {} explicit memories ({} revision records).",
        validation.source_version,
        validation.session_count,
        validation.message_count,
        validation.summary_count,
        validation.trust_domain_count,
        validation.scheduled_task_count,
        validation.scheduled_task_run_count,
        validation.explicit_memory_count,
        validation.explicit_memory_revision_count,
    );
    println!(
        "Imported tasks remain disabled. Document indexes and vector cache are not included.\n"
    );
}

pub(crate) fn is_exact_cli_delete_confirmation(input: &str) -> bool {
    matches!(input, "DELETE" | "DELETE\n" | "DELETE\r\n")
}

#[derive(Debug)]
pub(crate) enum CliRestoreFailure {
    BeforeCommit(anyhow::Error),
    CommittedNeedsRefresh(anyhow::Error),
}

pub(crate) fn restore_cli_backup(
    bytes: &[u8],
    validated: &BackupValidation,
    confirmation: &str,
    runtime: &piertanova_core::RuntimeCoordinator,
    context_manager: &ContextManager,
    expected_data_root: &std::path::Path,
) -> std::result::Result<RestoreImportReport, CliRestoreFailure> {
    if !is_exact_cli_delete_confirmation(confirmation) {
        return Err(CliRestoreFailure::BeforeCommit(anyhow::anyhow!(
            "restore confirmation must exactly match DELETE"
        )));
    }

    let validation = validate_full_backup_json(bytes).map_err(CliRestoreFailure::BeforeCommit)?;
    if &validation != validated {
        return Err(CliRestoreFailure::BeforeCommit(anyhow::anyhow!(
            "backup validation changed before staging"
        )));
    }

    let status = runtime.status();
    let active_root = PathBuf::from(&status.active_data_dir);
    if active_root != expected_data_root
        || status.restart_required
        || status.replacement_pending
        || status.active_revision != status.saved_revision
    {
        return Err(CliRestoreFailure::BeforeCommit(anyhow::anyhow!(
            "restore target no longer matches the active runtime configuration"
        )));
    }

    println!("Restore phase: building a private database stage...");
    let stage_path = active_root.join("db").join(format!(
        ".piertanova-cli-restore-{}-{}.sqlite",
        std::process::id(),
        NEXT_CLI_RESTORE_STAGE.fetch_add(1, Ordering::Relaxed)
    ));
    let stage = CliRestoreStage(stage_path.clone());
    let report = stage_full_backup_json(&stage_path, bytes)
        .context("restore input failed staging validation")
        .map_err(CliRestoreFailure::BeforeCommit)?;
    if report.source_version != validation.source_version {
        return Err(CliRestoreFailure::BeforeCommit(anyhow::anyhow!(
            "restore validation version changed while staging"
        )));
    }

    println!("Restore phase: waiting for runtime operations to become idle...");
    let mut maintenance = runtime
        .maintenance_lease(&active_root, status.active_revision)
        .context("restore could not acquire an idle matching runtime owner")
        .map_err(CliRestoreFailure::BeforeCommit)?;

    println!("Restore phase: publishing the database transaction...");
    if let Err(error) = maintenance
        .metadata_store()
        .publish_full_backup_stage(&stage_path)
    {
        if error.committed() {
            return Err(CliRestoreFailure::CommittedNeedsRefresh(error.into()));
        }
        return Err(CliRestoreFailure::BeforeCommit(error.into()));
    }

    println!("Restore phase: refreshing memory and vector-search state...");
    if let Err(error) = maintenance.rag_pipeline().clear_cache() {
        let admission_error = maintenance.finish().err();
        let message = if let Some(admission_error) = admission_error {
            format!("database committed, but vector cache refresh failed: {error:#}; profile admission refresh also failed: {admission_error:#}")
        } else {
            format!("database committed, but vector cache refresh failed: {error:#}")
        };
        return Err(CliRestoreFailure::CommittedNeedsRefresh(anyhow::anyhow!(
            "{message}"
        )));
    }
    context_manager.reset_after_restore();
    maintenance.finish().map_err(|error| {
        CliRestoreFailure::CommittedNeedsRefresh(anyhow::anyhow!(
            "database committed, but profile admission could not return to shared mode: {error:#}"
        ))
    })?;
    drop(maintenance);
    drop(stage);
    Ok(report)
}

pub(crate) struct CliRestoreStage(pub(crate) PathBuf);

impl Drop for CliRestoreStage {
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

pub(crate) fn print_cli_restore_report(report: &RestoreImportReport) {
    println!(
        "✅ Restored backup {}: {} sessions, {} messages, {} summaries, {} trust domains, {} explicit memories. {} scheduled tasks remain disabled.",
        report.source_version,
        report.session_count,
        report.message_count,
        report.summary_count,
        report.trust_domain_count,
        report.explicit_memory_count,
        report.disabled_task_count,
    );
    println!("Document indexes and vector cache were cleared; source and model files were not imported.\n");
}
