#![allow(unexpected_cfgs)]

pub mod bridge;
pub mod chat;
pub mod engine_setup;
pub mod export;
mod frb_generated; /* AUTO INJECTED BY flutter_rust_bridge. This line may not be accurate, and you can change it according to your needs. */
pub mod memory;
pub mod search;
pub mod searxng;
pub mod settings;
pub mod setup;
pub mod skills;
pub mod system;

#[cfg(test)]
mod test_support;

pub use chat::{
    allocate_stream_id, approve_tool, branch_session, cancel_stream, create_session,
    get_all_tool_definitions, get_context_stats, get_session_tree, list_sessions,
    send_message_stream, switch_session, StreamEvent,
};
pub use export::{
    clear_all_conversations, export_debug_log_to_desktop, export_full_backup_to_file,
    get_full_backup_operation_status, get_storage_stats, reset_trust_scores, resolve_desktop_dir,
    restore_full_backup_from_file, validate_full_backup_file, wipe_vector_cache,
    BackupOperationKind, BackupOperationPhase, BackupOperationStatus,
};
pub use memory::{forget_memory, list_memories, remember_memory, update_memory};
pub use search::{
    delete_trusted_domain, execute_deep_search, get_domain_trust, index_folder,
    list_trusted_domains, record_domain_rating, search_knowledge_base, set_domain_trust,
};
pub use settings::{
    estimate_vram_usage, get_config, get_hardware_profile, save_config, validate_context_length,
    HardwareProfile,
};
pub use skills::{SkillCatalog, SkillManifest};
pub use system::{
    cancel_scheduled_task, get_active_agent_tasks, get_daemon_journal_entries, get_system_status,
    get_vram_snapshot, is_autostart_enabled, is_daemon_sleeping, is_start_minimized_enabled,
    list_scheduled_tasks, schedule_task, set_autostart, set_scheduled_task_enabled, trigger_sleep,
    trigger_wake, SystemStatus,
};
