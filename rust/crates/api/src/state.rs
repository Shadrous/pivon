//! Single owner for `pivon-api` runtime state.
//!
//! All long-lived configuration, runtime coordinators, stream/approval maps,
//! daemon handle, and background operation registries live inside [`ApiState`]
//! rather than scattered module-level statics.
//!
//! # Lock ordering
//! 1. `config_transition` -> `config` -> `runtime_coordinator`
//! 2. `daemon_init` -> `daemon`
//! 3. `active_streams` -> `tool_approvals` (prefer releasing before acquiring another lock)

use crate::chat::CachedMcpTools;
use crate::engine_setup::InstallOperation;
use crate::export::BackupOperationRegistry;
use crate::setup::download::ModelDownloadOperation;
use pivon_core::config::PivonConfig;
use pivon_core::context::ContextManager;
use pivon_core::debug::DebugRecorder;
use pivon_core::RuntimeCoordinator;
use pivon_daemon::PivonDaemon;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// Consolidated runtime state for the Pivon API layer.
///
/// Production desktop callers share [`ApiState::global()`]; tests or embedded
/// callers can construct independent instances with [`ApiState::new()`] or
/// [`ApiState::with_config()`].
pub struct ApiState {
    // Settings & config transition
    pub(crate) config: OnceLock<Mutex<PivonConfig>>,
    pub(crate) config_transition: Mutex<()>,

    // Chat, inference runtime, and tool streams
    pub(crate) context_manager: OnceLock<Mutex<ContextManager>>,
    pub(crate) runtime_coordinator: OnceLock<Arc<RuntimeCoordinator>>,
    pub(crate) tool_approvals: Mutex<HashMap<String, oneshot::Sender<bool>>>,
    pub(crate) active_streams: Mutex<HashMap<u64, CancellationToken>>,
    pub(crate) foreground_chat: Mutex<Option<u64>>,
    pub(crate) active_debug: Mutex<DebugRecorder>,
    pub(crate) stream_counter: AtomicU64,
    pub(crate) mcp_tools: Mutex<Option<CachedMcpTools>>,
    pub(crate) mcp_policy_hook_registered: OnceLock<()>,

    // Background daemon & scheduler
    pub(crate) daemon: OnceLock<Mutex<PivonDaemon>>,
    pub(crate) daemon_init: Mutex<()>,
    pub(crate) task_counter: AtomicU64,

    // Backup / restore operations
    pub(crate) next_restore_stage: AtomicU64,
    pub(crate) next_backup_operation: AtomicU64,
    pub(crate) backup_operations: Mutex<BackupOperationRegistry>,

    // Engine install operations
    pub(crate) next_install_id: AtomicU64,
    pub(crate) installs: Mutex<HashMap<u64, InstallOperation>>,

    // Model download operations
    pub(crate) next_model_download_id: AtomicU64,
    pub(crate) model_downloads: Mutex<HashMap<u64, ModelDownloadOperation>>,
}

impl Default for ApiState {
    fn default() -> Self {
        Self::new()
    }
}

impl ApiState {
    /// Create a fresh, isolated `ApiState` with no initialized global services.
    pub fn new() -> Self {
        Self {
            config: OnceLock::new(),
            config_transition: Mutex::new(()),
            context_manager: OnceLock::new(),
            runtime_coordinator: OnceLock::new(),
            tool_approvals: Mutex::new(HashMap::new()),
            active_streams: Mutex::new(HashMap::new()),
            foreground_chat: Mutex::new(None),
            active_debug: Mutex::new(DebugRecorder::new()),
            stream_counter: AtomicU64::new(1),
            mcp_tools: Mutex::new(None),
            mcp_policy_hook_registered: OnceLock::new(),
            daemon: OnceLock::new(),
            daemon_init: Mutex::new(()),
            task_counter: AtomicU64::new(1),
            next_restore_stage: AtomicU64::new(1),
            next_backup_operation: AtomicU64::new(1),
            backup_operations: Mutex::new(BackupOperationRegistry::new()),
            next_install_id: AtomicU64::new(1),
            installs: Mutex::new(HashMap::new()),
            next_model_download_id: AtomicU64::new(1),
            model_downloads: Mutex::new(HashMap::new()),
        }
    }

    /// Create an isolated `ApiState` pre-seeded with `config`.
    pub fn with_config(config: PivonConfig) -> Self {
        let state = Self::new();
        let _ = state.config.set(Mutex::new(config));
        state
    }

    /// Process-default `ApiState` used by the desktop UI and free-function API.
    pub fn global() -> &'static Self {
        static DEFAULT_STATE: OnceLock<ApiState> = OnceLock::new();
        DEFAULT_STATE.get_or_init(ApiState::new)
    }

    /// Allocate a unique stream ID and register its cancellation token.
    pub fn allocate_stream_id(&self) -> u64 {
        let id = self.stream_counter.fetch_add(1, Ordering::Relaxed);
        let mut streams = self.active_streams.lock().unwrap();
        streams.insert(id, CancellationToken::new());
        id
    }

    /// Cancel an active stream and drop any pending tool approvals for it.
    pub fn cancel_stream(&self, stream_id: u64) -> bool {
        let cancelled = {
            let streams = self.active_streams.lock().unwrap();
            if let Some(token) = streams.get(&stream_id) {
                token.cancel();
                true
            } else {
                false
            }
        };
        if cancelled {
            let prefix = format!("{stream_id}:");
            let mut approvals = self.tool_approvals.lock().unwrap();
            approvals.retain(|key, _| !key.starts_with(&prefix));
        }
        cancelled
    }

    /// Cancel all active streams and clear pending tool approvals.
    pub fn cancel_all_streams(&self) {
        let tokens: Vec<CancellationToken> = {
            let streams = self.active_streams.lock().unwrap();
            streams.values().cloned().collect()
        };
        for token in tokens {
            token.cancel();
        }
        self.tool_approvals.lock().unwrap().clear();
    }

    pub(crate) fn config_snapshot(&self) -> PivonConfig {
        if let Some(lock) = self.config.get() {
            return lock.lock().unwrap().clone();
        }
        if std::ptr::eq(self, Self::global()) {
            crate::settings::get_config()
        } else {
            PivonConfig::default()
        }
    }

    /// Remove cached MCP tool wrappers and shut down their app-owned transports.
    pub(crate) fn clear_cached_mcp_tools(&self) {
        let cached = self
            .mcp_tools
            .lock()
            .ok()
            .and_then(|mut cached| cached.take());
        if let Some(entry) = cached {
            for tool in entry.tools {
                tool.shutdown();
            }
        }
    }
}

pub(crate) fn api_state() -> &'static ApiState {
    ApiState::global()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_api_states_do_not_share_streams_or_config() {
        let cfg_a = PivonConfig {
            context_length: 8192,
            ..Default::default()
        };
        let cfg_b = PivonConfig {
            context_length: 32768,
            ..Default::default()
        };

        let state_a = ApiState::with_config(cfg_a);
        let state_b = ApiState::with_config(cfg_b);

        assert_eq!(
            state_a.config.get().unwrap().lock().unwrap().context_length,
            8192
        );
        assert_eq!(
            state_b.config.get().unwrap().lock().unwrap().context_length,
            32768
        );

        let stream_a = state_a.allocate_stream_id();
        let stream_b = state_b.allocate_stream_id();
        assert_eq!(stream_a, 1);
        assert_eq!(stream_b, 1);

        assert!(state_a.cancel_stream(stream_a));
        assert!(state_a
            .active_streams
            .lock()
            .unwrap()
            .get(&stream_a)
            .unwrap()
            .is_cancelled());
        assert!(!state_b
            .active_streams
            .lock()
            .unwrap()
            .get(&stream_b)
            .unwrap()
            .is_cancelled());
    }
}
