pub mod attachments;
pub mod chat;
pub mod desktop;
pub mod engine_setup;
pub mod export;
pub mod handoff;
pub mod mcp;
pub mod memory;
pub mod search;
pub mod settings;
pub mod setup;
pub mod skills;
pub mod state;
pub mod system;
pub mod workflows;

pub mod searxng {
    use pivon_core::config::PivonConfig;
    use pivon_core::searxng::{self, SearxngStatus};

    pub async fn start(config: &PivonConfig) -> SearxngStatus {
        searxng::start_managed_searxng(config).await
    }

    pub async fn reconcile(config: &PivonConfig) -> SearxngStatus {
        searxng::reconcile_managed_searxng(config).await
    }

    pub async fn status() -> SearxngStatus {
        searxng::get_managed_searxng_status().await
    }

    pub async fn shutdown() -> anyhow::Result<()> {
        searxng::stop_managed_searxng().await
    }
}

pub mod learned_fixes {
    use anyhow::Result;
    use pivon_core::learned_fixes::{LearnedFix, LearnedFixStore};

    fn open_store() -> LearnedFixStore {
        let config = crate::settings::get_config();
        LearnedFixStore::open(LearnedFixStore::default_path(&config.resolve_data_dir()))
    }

    pub fn list_learned_fixes(model: Option<&str>) -> Result<Vec<LearnedFix>> {
        Ok(open_store().list_active(model))
    }

    pub fn delete_learned_fix(id: &str) -> Result<bool> {
        open_store().delete_fix(id)
    }

    pub fn reset_learned_fixes(model: Option<&str>) -> Result<usize> {
        open_store().reset(model)
    }
}

pub use state::ApiState;

#[cfg(test)]
mod test_support;

pub use chat::{
    allocate_stream_id, approve_tool, branch_session, cancel_stream, create_session,
    get_all_tool_definitions, get_context_stats, get_session_tree, list_sessions,
    send_message_stream, switch_session, StreamEvent,
};
pub use export::{
    clear_all_conversations, export_debug_log_to_desktop, export_full_backup_to_file,
    export_full_backup_to_file_detailed, get_file_batch, get_full_backup_operation_status,
    get_storage_stats, list_file_batches, reset_trust_scores, resolve_desktop_dir,
    restore_full_backup_from_file, undo_file_batch, validate_full_backup_file, wipe_vector_cache,
    BackupExportSummary, BackupOperationKind, BackupOperationPhase, BackupOperationStatus,
};
pub use handoff::{
    build_handoff_brief, build_handoff_brief_from_messages, capture_handoff_excerpt_edits,
    export_handoff_brief_to_desktop, get_message_provenance, render_handoff_markdown,
    sync_handoff_markdown_excerpts, HandoffBriefDraft, HandoffExcerpt, MessageProvenanceDetail,
};
pub use mcp::{
    install_mcp, list_catalog, set_mcp_enabled, uninstall_mcp, McpCatalogItem, McpTrustTier,
};
pub use memory::{
    forget_memory, forget_message, list_memories, rebuild_episodic_index, remember_memory,
    update_memory,
};
pub use search::{
    delete_trusted_domain, get_domain_trust, index_folder, list_trusted_domains,
    record_domain_rating, search_knowledge_base, set_domain_trust,
};
pub use settings::{get_config, get_hardware_profile, save_config, HardwareProfile};
pub use skills::{SkillCatalog, SkillManifest};
pub use system::{
    cancel_scheduled_task, get_active_agent_tasks, get_daemon_journal_entries, get_system_status,
    get_vram_snapshot, is_autostart_enabled, is_daemon_sleeping, is_start_minimized_enabled,
    list_scheduled_tasks, schedule_task, set_autostart, set_scheduled_task_enabled, trigger_sleep,
    trigger_wake, SystemStatus,
};
