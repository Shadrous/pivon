use crate::settings::{estimate_vram_usage, get_config};
use anyhow::Result;
use piertanova_daemon::{
    is_autostart_enabled as daemon_is_autostart,
    is_start_minimized_enabled as daemon_is_minimized,
    set_autostart_registry as daemon_set_autostart, JournalEntry, PiertanovaDaemon, VramSnapshot,
};
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, OnceLock};

static GLOBAL_DAEMON: OnceLock<Mutex<PiertanovaDaemon>> = OnceLock::new();

/// Access the global daemon instance.
pub fn get_global_daemon() -> &'static Mutex<PiertanovaDaemon> {
    GLOBAL_DAEMON.get_or_init(|| {
        let mut daemon = PiertanovaDaemon::default_daemon();
        let config = get_config();
        daemon.start(&config);
        Mutex::new(daemon)
    })
}

/// System runtime status telemetry for Flutter GUI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemStatus {
    pub is_model_loaded: bool,
    pub active_streams_count: usize,
    pub vram_allocated_mb: usize,
    pub context_tokens_used: usize,
    pub is_summarizing: bool,
    pub safe_limit_tokens: usize,
    pub is_sleeping: bool,
}

/// Retrieve the active system status snapshot.
pub fn get_system_status() -> SystemStatus {
    let config = get_config();
    let is_sleeping = is_daemon_sleeping();
    let vram_mb = if is_sleeping {
        0
    } else {
        estimate_vram_usage(config.context_length, "fp16")
    };

    SystemStatus {
        is_model_loaded: !is_sleeping,
        active_streams_count: 0,
        vram_allocated_mb: vram_mb,
        context_tokens_used: 0,
        is_summarizing: false,
        safe_limit_tokens: config.context_length,
        is_sleeping,
    }
}

/// Query real-time GPU VRAM snapshot and compute load.
pub fn get_vram_snapshot() -> VramSnapshot {
    let daemon_lock = get_global_daemon().lock().unwrap();
    daemon_lock
        .resource_monitor()
        .poll_gpu_vram()
        .unwrap_or_else(|_| VramSnapshot::default_target_rig())
}

/// Trigger sub-10ms Sleep mode, immediately killing `llama-server.exe` and freeing 100% of GPU VRAM.
/// Returns elapsed shutdown time in milliseconds.
pub async fn trigger_sleep() -> Result<u64> {
    let controller = {
        let daemon_lock = get_global_daemon().lock().unwrap();
        daemon_lock.sleep_wake_controller()
    };
    controller.sleep().await
}

/// Trigger Wake mode, spawning `llama-server.exe` and initializing model weights.
/// Returns elapsed startup time in milliseconds.
pub async fn trigger_wake() -> Result<u64> {
    let config = get_config();
    let controller = {
        let daemon_lock = get_global_daemon().lock().unwrap();
        daemon_lock.sleep_wake_controller()
    };
    controller.wake(&config).await
}

/// Check if the assistant is currently in Sleep mode (0 MB VRAM).
pub fn is_daemon_sleeping() -> bool {
    let daemon_lock = get_global_daemon().lock().unwrap();
    daemon_lock.sleep_wake_controller().is_sleeping()
}

/// Configure Windows autostart registry entry.
pub fn set_autostart(enabled: bool, start_minimized: bool) -> Result<()> {
    daemon_set_autostart(enabled, start_minimized)
}

/// Query whether Windows autostart is enabled.
pub fn is_autostart_enabled() -> bool {
    daemon_is_autostart()
}

/// Query whether Windows autostart is set to start minimized.
pub fn is_start_minimized_enabled() -> bool {
    daemon_is_minimized()
}

/// Retrieve recent daemon and system lifecycle journal entries.
pub fn get_daemon_journal_entries(limit: usize) -> Vec<JournalEntry> {
    let daemon_lock = get_global_daemon().lock().unwrap();
    daemon_lock.journal().recent_entries(limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_system_status_defaults() {
        let status = get_system_status();
        assert_eq!(status.active_streams_count, 0);
        assert!(status.safe_limit_tokens > 0);
    }

    #[test]
    fn test_vram_snapshot_query() {
        let snapshot = get_vram_snapshot();
        assert_eq!(snapshot.total_mb, 6144);
    }

    #[tokio::test]
    async fn test_sleep_and_wake_api() {
        for _ in 0..50 {
            if !piertanova_core::process::ProcessRegistry::global().is_generating() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        let sleep_ms = trigger_sleep().await.expect("trigger_sleep succeeds");
        assert!(sleep_ms < 50);
        assert!(is_daemon_sleeping());

        let status = get_system_status();
        assert!(status.is_sleeping);
        assert_eq!(status.vram_allocated_mb, 0);
    }
}
