//! Debug and session exports.
//!
//! Deletion scope: forgetting a turn is a logical deletion of that turn's
//! linked records. Exports assembled here filter scrubbed rows out before
//! any text is rendered, so a legacy scrubbed row with populated fields
//! cannot leak through a debug or session export. This does not claim
//! erasure of independent paraphrases elsewhere, backups, previously
//! exported files, or forensic disk residue.

use anyhow::{Context, Result};
use chrono::Local;
use pivon_core::debug::DebugSnapshot;
use pivon_memory::{MessageRecord, MetadataStore, StorageStats, SummaryRecord};
use serde_json::Value;
use std::collections::BTreeSet;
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

fn attachment_names(json: Option<&str>) -> Vec<(String, String)> {
    let Some(list) = json.and_then(|json| serde_json::from_str::<Value>(json).ok()) else {
        return Vec::new();
    };
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some((
                item.get("name")?.as_str()?.to_string(),
                item.get("kind")
                    .and_then(|kind| kind.as_str())
                    .unwrap_or("file")
                    .to_string(),
            ))
        })
        .collect()
}

/// Trimmed, non-empty contents of scrubbed rows, used to keep stale
/// diagnostic snapshots from re-rendering a deleted turn.
fn scrubbed_contents(messages: &[MessageRecord]) -> BTreeSet<String> {
    messages
        .iter()
        .filter(|message| message.scrubbed)
        .filter_map(|message| message.content.as_deref())
        .map(str::trim)
        .filter(|content| !content.is_empty())
        .map(str::to_string)
        .collect()
}

fn snapshot_message_is_scrubbed(message: &Value, scrubbed: &BTreeSet<String>) -> bool {
    let content = message
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    !content.is_empty() && scrubbed.contains(content)
}

fn snapshot_tool_is_scrubbed(tool: &Value, scrubbed: &BTreeSet<String>) -> bool {
    let output = tool
        .get("output")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    !output.is_empty() && scrubbed.contains(output)
}

fn thought_is_scrubbed(thought: &str, scrubbed: &BTreeSet<String>) -> bool {
    let thought = thought.trim();
    !thought.is_empty()
        && scrubbed
            .iter()
            .any(|content| !content.is_empty() && thought.contains(content.as_str()))
}

/// Session Markdown assembled only from non-scrubbed rows. Scrubbed rows
/// are filtered before any content, attachment, tool-call or tool-name text
/// is rendered, so populated legacy fields on a scrubbed row cannot leak.
fn filtered_session_markdown(
    session_id: &str,
    session_title: &str,
    created_at: u64,
    messages: &[MessageRecord],
    summaries: &[SummaryRecord],
) -> String {
    let live_messages: Vec<&MessageRecord> =
        messages.iter().filter(|message| !message.scrubbed).collect();
    let mut md = String::new();
    md.push_str(&format!("# Conversation Log: {}\n\n", session_title));
    md.push_str(&format!(
        "- **Session ID:** `{}`\n- **Created:** {}\n- **Messages:** {}\n\n---\n\n",
        session_id,
        created_at,
        live_messages.len()
    ));

    if !summaries.is_empty() {
        md.push_str("## Consolidated Memory Summaries\n\n");
        for summary in summaries {
            let lvl = if summary.level == 2 {
                "Executive Synopsis"
            } else {
                "Block Summary"
            };
            md.push_str(&format!(
                "> **Level {} ({})** ({} tokens; method: {}; degraded: {}):\n>\n",
                summary.level, lvl, summary.token_count, summary.method, summary.degraded
            ));
            for line in summary.summary_text.lines() {
                md.push_str(&format!("> {}\n", line));
            }
            md.push('\n');
        }
        md.push_str("---\n\n## Conversation Transcript\n\n");
    }

    for msg in &live_messages {
        let role_name = match msg.role.as_str() {
            "user" => "👤 User",
            "assistant" => "🤖 Pivon",
            "tool" => "🔧 Tool Output",
            "system" => "⚙️ System",
            _ => msg.role.as_str(),
        };

        md.push_str(&format!("### {}\n\n", role_name));

        if let Some(ref content) = msg.content {
            md.push_str(content);
            md.push_str("\n\n");
        }

        for (name, kind) in attachment_names(msg.attachments_json.as_deref()) {
            md.push_str(&format!("📎 Attached {kind}: {name}\n\n"));
        }

        if let Some(ref tool_calls) = msg.tool_calls_json {
            md.push_str(
                "<details>\n<summary><b>🛠️ Tool Invocations</b></summary>\n\n```json\n",
            );
            md.push_str(tool_calls);
            md.push_str("\n```\n</details>\n\n");
        }

        if msg.role == "tool" {
            if let Some(ref name) = msg.name {
                md.push_str(&format!("*Tool Name: `{}`*\n\n", name));
            }
        }

        md.push_str("---\n\n");
    }

    md
}

fn session_export_markdown(store: &MetadataStore, session_id: &str) -> Result<String> {
    let session = store
        .get_session(session_id)?
        .ok_or_else(|| anyhow::anyhow!("Session '{}' not found", session_id))?;
    let messages = store.get_strict_branch_messages(session_id, None)?;
    let summaries = store.get_summaries(session_id, None)?;
    Ok(filtered_session_markdown(
        &session.id,
        &session.title,
        session.created_at,
        &messages,
        &summaries,
    ))
}

/// Export full debug log containing every conversation turn, full reasoning/thought streams,
/// tool calls, and runtime metrics directly to the user's Desktop as Markdown (.md).
/// Scrubbed rows are filtered before rendering, and stale diagnostic
/// snapshot entries matching scrubbed contents are skipped.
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

    let mut scrubbed_contents_set: BTreeSet<String> = BTreeSet::new();
    // 1. Prefer Rust-owned live diagnostics, while retaining the complete
    // persisted session when a session identifier is available.
    if let Some(snapshot) = diagnostics {
        if let Ok(store) = get_metadata_store() {
            if let Ok(messages) = store.get_strict_branch_messages(session_id, None) {
                scrubbed_contents_set = scrubbed_contents(&messages);
            }
            if let Ok(sql_md) = session_export_markdown(&store, session_id) {
                md.push_str("### Persisted Session\n\n");
                md.push_str(&sql_md);
                md.push_str("\n---\n\n");
            }
        }
        md.push_str("*Transcript scope: persisted session plus Rust-owned live diagnostics.*\n\n");
        if !snapshot.messages().is_empty() {
            for (idx, msg) in snapshot.messages().iter().enumerate() {
                // A late diagnostic snapshot can still carry a turn deleted
                // from the store; scrubbed contents never render here.
                if snapshot_message_is_scrubbed(msg, &scrubbed_contents_set) {
                    continue;
                }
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
                            if snapshot_tool_is_scrubbed(t, &scrubbed_contents_set) {
                                continue;
                            }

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
        if let Ok(sql_md) = session_export_markdown(&store, session_id) {
            md.push_str(&sql_md);
        }
    }

    // Append active/uncommitted thought stream if present. It is part of the
    // same session-bound snapshot, never a separately selected global value.
    if let Some(at) = diagnostics.map(|snapshot| snapshot.active_thought()) {
        if !at.trim().is_empty() && !thought_is_scrubbed(at, &scrubbed_contents_set) {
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
/// files externally edited after the batch ran. Undo revalidates journaled
/// paths under the batch session's runtime path policy (the same derivation
/// chat uses for turn policies) and fails closed, without mutating anything,
/// when that policy cannot be resolved for the batch's session.
pub fn undo_file_batch(batch_id: &str) -> Result<pivon_tools::file_batch::BatchUndoReport> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = runtime.metadata_store();
    let config = runtime.config();
    let Some((run, _steps)) = store.get_file_batch(batch_id)? else {
        anyhow::bail!("No file batch found with id '{batch_id}'");
    };
    let Some(session_id) = run.session_id.as_deref() else {
        anyhow::bail!(
            "Refusing to undo file batch '{batch_id}': batch has no session, so no runtime path policy can be resolved for it"
        );
    };
    if store.get_session(session_id)?.is_none() {
        anyhow::bail!(
            "Refusing to undo file batch '{batch_id}': session '{session_id}' no longer exists, so its runtime path policy cannot be resolved"
        );
    }
    let (_project_id, workspace_root, granted_files) =
        crate::projects::resolve_session_workspace(&store, config, session_id);
    // Same gating as chat turn policies: confinement off means no policy,
    // in which case hash-proven undo remains the only guard.
    let path_policy = config.confine_tools.then(|| {
        pivon_tools::PathPolicy::new(workspace_root.clone())
            .with_extra_read_files(granted_files.clone())
    });
    pivon_tools::file_batch::undo_batch_with_policy(&store, batch_id, path_policy.as_ref())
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
        fs::create_dir_all(&work_dir).unwrap();
        // Journal canonical paths, mirroring policy-resolved production
        // plans, so per-session policy revalidation in undo accepts them.
        let work_dir = fs::canonicalize(&work_dir).unwrap();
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
        // Bind the batch to a session in the work-dir project so undo
        // resolves that project's runtime path policy for this batch.
        let project = store
            .add_or_touch_project("batch-work", &work_dir.display().to_string())
            .unwrap();
        store
            .create_session(
                "batch_interrupted_five_session",
                None,
                "batch test",
                Some(&project.id),
            )
            .unwrap();
        store
            .create_file_batch(
                &pivon_memory::FileBatchRunRecord {
                    batch_id: batch_id.to_string(),
                    session_id: Some("batch_interrupted_five_session".to_string()),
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

    fn p1_record(
        id: &str,
        parent: Option<&str>,
        role: &str,
        content: &str,
        scrubbed: bool,
    ) -> MessageRecord {
        MessageRecord {
            id: id.to_string(),
            session_id: "p1-session".to_string(),
            parent_message_id: parent.map(str::to_string),
            role: role.to_string(),
            content: Some(content.to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed,
            token_count: 8,
            created_at: 1,
        }
    }

    #[test]
    fn p1_fixture_scrubbed_rows_absent_from_session_export_sibling_and_adjacent_remain() {
        const MARKER: &str = "P1_DELETED_MARKER_7F3A9C";
        let mut malformed_assistant = p1_record(
            "p1-malformed-assistant",
            Some("p1-root"),
            "assistant",
            &format!("Calling writer for {MARKER}"),
            true,
        );
        malformed_assistant.tool_calls_json = Some(format!(
            r#"[{{"id":"p1-call-1","type":"function","function":{{"name":"write_file","arguments":"{{\"path\":\"{MARKER}.txt\"}}"}}}}]"#
        ));
        malformed_assistant.sources_json = Some(format!(
            r#"[{{"source_id":"history:p1-malformed-assistant","snippet":"{MARKER}"}}]"#
        ));
        let mut malformed_tool_1 = p1_record(
            "p1-malformed-tool-1",
            Some("p1-malformed-assistant"),
            "tool",
            &format!("Wrote {MARKER} to note.txt"),
            true,
        );
        malformed_tool_1.name = Some("write_file".to_string());
        malformed_tool_1.tool_call_id = Some("p1-call-1".to_string());
        malformed_tool_1.attachments_json =
            Some(r#"[{"id":"p1-shared-attachment","name":"note.txt"}]"#.to_string());
        let mut malformed_tool_2 = p1_record(
            "p1-malformed-tool-2",
            Some("p1-malformed-tool-1"),
            "tool",
            &format!("shell echoed {MARKER}"),
            true,
        );
        malformed_tool_2.name = Some("shell_exec".to_string());
        malformed_tool_2.tool_call_id = Some("p1-call-2".to_string());
        let mut sibling_assistant = p1_record(
            "p1-sibling-assistant",
            Some("p1-sibling-user"),
            "assistant",
            "sibling calling",
            false,
        );
        sibling_assistant.tool_calls_json = Some(
            r#"[{"id":"p1-sibling-call","name":"write_file","arguments":"{}"}]"#.to_string(),
        );
        let mut sibling_tool = p1_record(
            "p1-sibling-tool",
            Some("p1-sibling-assistant"),
            "tool",
            "Sibling wrote independently",
            false,
        );
        sibling_tool.name = Some("write_file".to_string());
        sibling_tool.tool_call_id = Some("p1-sibling-call".to_string());

        let messages = vec![
            p1_record("p1-root", None, "user", "root context", false),
            p1_record(
                "p1-deleted-user",
                Some("p1-root"),
                "user",
                &format!("the code is {MARKER}"),
                true,
            ),
            p1_record(
                "p1-adjacent-assistant",
                Some("p1-deleted-user"),
                "assistant",
                "valid adjacent turn",
                false,
            ),
            malformed_assistant,
            malformed_tool_1,
            malformed_tool_2,
            p1_record(
                "p1-followup-assistant",
                Some("p1-malformed-tool-2"),
                "assistant",
                "done",
                false,
            ),
            p1_record(
                "p1-sibling-user",
                Some("p1-root"),
                "user",
                "sibling request",
                false,
            ),
            sibling_assistant,
            sibling_tool,
        ];

        let md = filtered_session_markdown("p1-session", "P1 Snapshot", 1, &messages, &[]);
        assert!(
            !md.contains(MARKER),
            "session export leaked scrubbed marker:\n{md}"
        );
        assert!(
            !md.contains("note.txt"),
            "session export leaked scrubbed tool payload:\n{md}"
        );
        for retained in [
            "root context",
            "valid adjacent turn",
            "done",
            "sibling request",
            "sibling calling",
            "Sibling wrote independently",
            "p1-sibling-call",
        ] {
            assert!(md.contains(retained), "retained text missing: {retained}");
        }
    }

    #[test]
    fn p1_fixture_stale_snapshot_of_scrubbed_turn_never_renders_in_debug_export() {
        const MARKER: &str = "P1_DELETED_MARKER_7F3A9C";
        let messages = vec![
            p1_record("p1-root", None, "user", "root context", false),
            p1_record(
                "p1-deleted-user",
                Some("p1-root"),
                "user",
                &format!("the code is {MARKER}"),
                true,
            ),
            p1_record(
                "p1-malformed-tool-1",
                Some("p1-malformed-assistant"),
                "tool",
                &format!("Wrote {MARKER} to note.txt"),
                true,
            ),
            p1_record(
                "p1-sibling-user",
                Some("p1-root"),
                "user",
                "sibling request",
                false,
            ),
        ];
        let scrubbed = scrubbed_contents(&messages);

        let stale_message = serde_json::json!({
            "role": "user",
            "content": format!("the code is {MARKER}"),
        });
        assert!(snapshot_message_is_scrubbed(&stale_message, &scrubbed));
        let sibling_message = serde_json::json!({
            "role": "user",
            "content": "sibling request",
        });
        assert!(!snapshot_message_is_scrubbed(&sibling_message, &scrubbed));

        let stale_tool = serde_json::json!({
            "tool_name": "write_file",
            "output": format!("Wrote {MARKER} to note.txt"),
        });
        assert!(snapshot_tool_is_scrubbed(&stale_tool, &scrubbed));
        let sibling_tool = serde_json::json!({
            "tool_name": "write_file",
            "output": "Sibling wrote independently",
        });
        assert!(!snapshot_tool_is_scrubbed(&sibling_tool, &scrubbed));

        assert!(thought_is_scrubbed(
            &format!("reasoning about the code is {MARKER}"),
            &scrubbed
        ));
        assert!(!thought_is_scrubbed("ordinary reasoning", &scrubbed));
    }

    #[test]
    fn p1_fixture_maintenance_session_exports_exclude_legacy_scrubbed_rows() {
        const MARKER: &str = "P1_DELETED_MARKER_7F3A9C";
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("p1-session", None, "P1 Snapshot", None)
            .unwrap();

        let mut deleted_user = p1_record(
            "p1-deleted-user",
            Some("p1-root"),
            "user",
            &format!("the code is {MARKER}"),
            true,
        );
        deleted_user.sources_json = Some(format!(
            r#"[{{"source_id":"history:p1-deleted-user","snippet":"{MARKER}"}}]"#
        ));
        let mut malformed_assistant = p1_record(
            "p1-malformed-assistant",
            Some("p1-adjacent-assistant"),
            "assistant",
            &format!("Calling writer for {MARKER}"),
            true,
        );
        malformed_assistant.tool_calls_json = Some(format!(
            r#"[{{"id":"p1-call-1","type":"function","function":{{"name":"write_file","arguments":"{{\"path\":\"{MARKER}.txt\"}}"}}}}]"#
        ));
        let mut malformed_tool_1 = p1_record(
            "p1-malformed-tool-1",
            Some("p1-malformed-assistant"),
            "tool",
            &format!("Wrote {MARKER} to note.txt"),
            true,
        );
        malformed_tool_1.name = Some("write_file".to_string());
        malformed_tool_1.tool_call_id = Some("p1-call-1".to_string());
        malformed_tool_1.attachments_json =
            Some(r#"[{"id":"p1-shared-attachment","name":"note.txt"}]"#.to_string());
        let mut malformed_tool_2 = p1_record(
            "p1-malformed-tool-2",
            Some("p1-malformed-tool-1"),
            "tool",
            &format!("shell echoed {MARKER}"),
            true,
        );
        malformed_tool_2.name = Some("shell_exec".to_string());
        malformed_tool_2.tool_call_id = Some("p1-call-2".to_string());
        let mut sibling_assistant = p1_record(
            "p1-sibling-assistant",
            Some("p1-sibling-user"),
            "assistant",
            "sibling calling",
            false,
        );
        sibling_assistant.tool_calls_json = Some(
            r#"[{"id":"p1-sibling-call","name":"write_file","arguments":"{}"}]"#.to_string(),
        );
        let mut sibling_tool = p1_record(
            "p1-sibling-tool",
            Some("p1-sibling-assistant"),
            "tool",
            "Sibling wrote independently",
            false,
        );
        sibling_tool.name = Some("write_file".to_string());
        sibling_tool.tool_call_id = Some("p1-sibling-call".to_string());

        // One linear lineage so the strict branch (leaf = last message)
        // contains every row below; scrubbed rows stay populated (legacy).
        let mut messages = vec![
            p1_record("p1-root", None, "user", "root context", false),
            deleted_user,
            p1_record(
                "p1-adjacent-assistant",
                Some("p1-deleted-user"),
                "assistant",
                "valid adjacent turn",
                false,
            ),
            malformed_assistant,
            malformed_tool_1,
            malformed_tool_2,
            p1_record(
                "p1-followup-assistant",
                Some("p1-malformed-tool-2"),
                "assistant",
                "done",
                false,
            ),
            p1_record(
                "p1-sibling-user",
                Some("p1-followup-assistant"),
                "user",
                "sibling request",
                false,
            ),
            sibling_assistant,
            sibling_tool,
        ];
        for (idx, message) in messages.iter_mut().enumerate() {
            message.created_at = idx as u64 + 1;
            store.add_session_message(message).unwrap();
        }

        let md = store.export_session_markdown("p1-session").unwrap();
        let json = store.export_session_json("p1-session").unwrap();
        for (label, text) in [("markdown", &md), ("json", &json)] {
            assert!(
                !text.contains(MARKER),
                "maintenance {label} export leaked scrubbed marker"
            );
            assert!(
                !text.contains("note.txt"),
                "maintenance {label} export leaked scrubbed tool payload"
            );
            for retained in [
                "root context",
                "valid adjacent turn",
                "done",
                "sibling request",
                "sibling calling",
                "Sibling wrote independently",
            ] {
                assert!(
                    text.contains(retained),
                    "maintenance {label} export lost retained text: {retained}"
                );
            }
        }
        assert!(json.contains("p1-sibling-tool"), "sibling tool retained in json");
        assert!(json.contains("p1-adjacent-assistant"), "adjacent retained in json");
    }
}
