use anyhow::{Context, Result};
use chrono::Local;
use piertanova_memory::{MetadataStore, StorageStats};
use serde_json::Value;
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
    #[cfg(test)]
    return MetadataStore::open_in_memory();

    #[cfg(not(test))]
    let config = crate::settings::get_config();
    #[cfg(not(test))]
    let db_path = config.data_dir.join("db").join("piertanova.db");
    #[cfg(not(test))]
    MetadataStore::open(&db_path)
}

/// Export full debug log containing every conversation turn, full reasoning/thought streams,
/// tool calls, and runtime metrics directly to the user's Desktop as Markdown (.md).
pub fn export_debug_log_to_desktop(
    session_id: Option<&str>,
    in_memory_messages: Option<&[Value]>,
    active_thought: Option<&str>,
) -> Result<String> {
    let desktop_dir = resolve_desktop_dir();
    let now = Local::now();
    let timestamp_str = now.format("%Y%m%d_%H%M%S").to_string();
    let date_human = now.format("%Y-%m-%d %H:%M:%S").to_string();

    let sid = session_id.unwrap_or("active");
    let file_name = format!("piertanova_debug_session_{}_{}.md", sid, timestamp_str);
    let target_path = desktop_dir.join(&file_name);

    let mut md = String::new();
    md.push_str("# 🪵 Piertanova Session Debug Log\n\n");
    md.push_str(
        "> **Diagnostic Transcript with Full Thought Processes & Tool Execution Traces**\n\n",
    );

    md.push_str("## 📋 Session Metadata\n\n");
    md.push_str("| Property | Value |\n");
    md.push_str("|---|---|\n");
    md.push_str(&format!("| **Session ID** | `{}` |\n", sid));
    md.push_str(&format!("| **Export Timestamp** | `{}` |\n", date_human));

    let config = crate::settings::get_config();
    let hw = crate::settings::get_hardware_profile();
    let snap = crate::system::get_vram_snapshot().ok();

    md.push_str(&format!("| **Active Model** | `{}` |\n", config.model_file));
    md.push_str(&format!("| **GPU Accelerator** | `{}` |\n", hw.gpu_name));
    if let Some(snap) = snap {
        md.push_str(&format!(
            "| **VRAM Status** | {} MB Used / {} MB Total ({}% GPU Load) |\n",
            snap.used_mb, snap.total_mb, snap.gpu_utilization_pct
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
        if !config.disable_thinking {
            "Enabled"
        } else {
            "Suppressed"
        }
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
    if let Some(msgs) = in_memory_messages {
        if let Ok(store) = get_metadata_store() {
            if let Ok(sql_md) = store.export_session_markdown(sid) {
                md.push_str("### Persisted Session\n\n");
                md.push_str(&sql_md);
                md.push_str("\n---\n\n");
            }
        }
        md.push_str("*Transcript scope: persisted session plus Rust-owned live diagnostics.*\n\n");
        if !msgs.is_empty() {
            for (idx, msg) in msgs.iter().enumerate() {
                let role = msg
                    .get("role")
                    .and_then(|r| r.as_str())
                    .unwrap_or("unknown");
                let content = msg.get("content").and_then(|c| c.as_str()).unwrap_or("");
                let thought = msg.get("thought").and_then(|t| t.as_str());
                let tools = msg.get("tools").and_then(|t| t.as_array());

                let role_header = match role {
                    "user" => "👤 User Turn",
                    "assistant" => "🤖 Assistant Turn (Piertanova)",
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
        if let Ok(sql_md) = store.export_session_markdown(sid) {
            md.push_str(&sql_md);
        }
    }

    // Append active/uncommitted thought stream if present
    if let Some(at) = active_thought {
        if !at.trim().is_empty() {
            md.push_str("### ⚡ Active Thought Buffer (Uncommitted)\n\n");
            md.push_str("<details open>\n<summary><b>🧠 Live Thinking Stream</b></summary>\n\n");
            md.push_str("```text\n");
            md.push_str(at.trim());
            md.push_str("\n```\n</details>\n\n---\n\n");
        }
    }

    md.push_str("\n*End of Debug Log — Generated by Piertanova Core.*\n");

    fs::write(&target_path, md)
        .with_context(|| format!("Failed to write debug log to {}", target_path.display()))?;

    info!(
        "Exported session debug log to Desktop: {}",
        target_path.display()
    );
    Ok(target_path.to_string_lossy().to_string())
}

/// Export full SQLite backup to a specified file or default timestamped file in Desktop/data.
pub fn export_full_backup_to_file(dest_path: Option<&Path>) -> Result<PathBuf> {
    let store = get_metadata_store()?;
    let json_str = store.export_full_backup_json()?;

    let target_file = match dest_path {
        Some(p) => p.to_path_buf(),
        None => {
            let desktop = resolve_desktop_dir();
            let timestamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
            desktop.join(format!("piertanova_full_backup_{}.json", timestamp))
        }
    };

    if let Some(parent) = target_file.parent() {
        let _ = fs::create_dir_all(parent);
    }

    fs::write(&target_file, json_str)
        .with_context(|| format!("Failed to write backup JSON to {}", target_file.display()))?;

    info!("Full database backup written to: {}", target_file.display());
    Ok(target_file)
}

/// Retrieve live database storage statistics.
pub fn get_storage_stats() -> Result<StorageStats> {
    let store = get_metadata_store()?;
    store.get_storage_stats()
}

/// Wipe TurboVec vector store cache from `data/vectors/`.
pub fn wipe_vector_cache() -> Result<usize> {
    let config = crate::settings::get_config();
    let vectors_dir = config.resolve_data_dir().join("vectors");
    let mut deleted_count = 0;

    if vectors_dir.exists() {
        for entry in fs::read_dir(&vectors_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_file()
                && path.extension().map(|e| e == "bin").unwrap_or(false)
                && fs::remove_file(&path).is_ok()
            {
                deleted_count += 1;
            }
        }
    }

    info!(
        "Wiped {} vector cache index file(s) from {}",
        deleted_count,
        vectors_dir.display()
    );
    Ok(deleted_count)
}

/// Reset source trust graph to initial curated domain seeds.
pub fn reset_trust_scores() -> Result<usize> {
    let store = get_metadata_store()?;
    store.reset_trust_scores_to_curated()
}

/// Clear all conversation history (sessions, messages, summaries).
pub fn clear_all_conversations() -> Result<()> {
    let store = get_metadata_store()?;
    store.clear_session_history()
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
        let in_memory = vec![
            serde_json::json!({
                "role": "user",
                "content": "What is the time?"
            }),
            serde_json::json!({
                "role": "assistant",
                "content": "The time is 14:00.",
                "thought": "I should answer the user's question about current time.",
                "tools": [
                    {
                        "tool_name": "get_current_time",
                        "arguments": {},
                        "output": "14:00 Local Time"
                    }
                ]
            }),
        ];

        let path_res = export_debug_log_to_desktop(
            Some("test_sess_debug"),
            Some(&in_memory),
            Some("Active pondering thoughts..."),
        );

        assert!(path_res.is_ok());
        let log_path = path_res.unwrap();
        assert!(log_path.ends_with(".md"));
        assert!(Path::new(&log_path).exists());

        // Read content and verify thought presence
        let content = fs::read_to_string(&log_path).unwrap();
        assert!(content.contains("I should answer the user's question about current time."));
        assert!(content.contains("get_current_time"));
        assert!(content.contains("Active pondering thoughts..."));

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
}
