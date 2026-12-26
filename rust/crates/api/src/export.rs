use anyhow::{Context, Result};
use chrono::Local;
use pivon_core::debug::DebugSnapshot;
use pivon_memory::{MetadataStore, StorageStats};
use std::fs;
use std::path::{Path, PathBuf};
use tracing::info;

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
    let safe_sid: String = sid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let timestamp_str = Local::now().format("%Y%m%d_%H%M%S").to_string();
    let target_path = resolve_desktop_dir().join(format!(
        "pivon_debug_session_{}_{}.md",
        safe_sid, timestamp_str
    ));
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

                if let Some(th) = thought {
                    if !th.trim().is_empty() {
                        md.push_str("<details open>\n<summary><b>🧠 Reasoning & Thought Process</b></summary>\n\n");
                        md.push_str("```text\n");
                        md.push_str(th.trim());
                        md.push_str("\n```\n</details>\n\n");
                    }
                }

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

    // Recent daemon journal entries, when the daemon has already been
    // initialized in this process. Exporting never constructs a daemon
    // solely to read its journal.
    if let Some(daemon) = crate::state::api_state().daemon.get() {
        let entries = daemon.journal().recent_entries(20);
        if !entries.is_empty() {
            md.push_str("## \u{1f4d3} Recent Daemon Journal Entries\n\n");
            for entry in entries.iter().rev() {
                md.push_str(&format!(
                    "- `{}` {:?}: {}\n",
                    entry.iso_time, entry.event, entry.details
                ));
            }
            md.push('\n');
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

/// Delete every record and count in the usage journal.
pub fn clear_usage_journal() -> Result<()> {
    crate::chat::open_usage_journal(&crate::settings::get_config())?.clear()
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
