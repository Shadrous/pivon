use anyhow::Result;
use pivon_core::process::ProcessRegistry;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use std::time::{Duration, Instant};
#[cfg(test)]
use tokio::sync::Mutex;
use tracing::{debug, warn};

pub use pivon_core::hardware::VramSnapshot;

/// Observed external pressure that reached the debounce threshold.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HeavyLoadObservation {
    pub external_used_mb: u64,
    /// The threshold used for this observation, automatic or set by hand.
    pub threshold_mb: u64,
    pub gpu_utilization_pct: Option<u32>,
    pub consecutive_polls: u32,
    /// The macOS memory-pressure level behind this observation (2 warning,
    /// 4 critical); `None` where the memory threshold decided.
    #[serde(default)]
    pub memory_pressure: Option<u32>,
}

/// One coalesced hardware sample shared by every reader of a monitor.
///
/// Readers within one poll interval reuse it -- including a failed reading,
/// so concurrent callers cannot trigger a retry storm. It is keyed by the
/// engine identity observed at capture time and is never served after that
/// identity changes or the interval expires.
struct SharedSample {
    captured_at: Instant,
    engine_identity: Option<u32>,
    result: std::result::Result<VramSnapshot, String>,
}

/// Hardware Resource Monitor tracking GPU VRAM pressure and gaming load.
pub struct ResourceMonitor {
    poll_interval: Duration,
    /// Hand-set threshold in MiB; 0 means automatic.
    vram_pressure_threshold_mb: AtomicU64,
    consecutive_heavy_polls: Arc<AtomicU32>,
    shared_sample: std::sync::Mutex<Option<SharedSample>>,
    #[cfg(test)]
    mock_snapshot: Arc<Mutex<Option<VramSnapshot>>>,
    #[cfg(test)]
    mock_pressure: AtomicU32,
    #[cfg(test)]
    mock_poll_count: AtomicUsize,
    #[cfg(test)]
    mock_poll_error: std::sync::Mutex<Option<String>>,
    /// u64::MAX means use the live server PID; 0 means no engine.
    #[cfg(test)]
    mock_engine_identity: AtomicU64,
}

fn llama_pid() -> Option<u32> {
    ProcessRegistry::global().live_server_pid()
}

impl ResourceMonitor {
    /// Construct a monitor. `vram_pressure_threshold_mb` is the hand-set
    /// external VRAM threshold; `None` works it out from the card
    /// ([`automatic_heavy_load_threshold_mb`]).
    pub fn new(poll_interval_ms: u64, vram_pressure_threshold_mb: Option<u64>) -> Self {
        Self {
            poll_interval: Duration::from_millis(poll_interval_ms),
            vram_pressure_threshold_mb: AtomicU64::new(vram_pressure_threshold_mb.unwrap_or(0)),
            consecutive_heavy_polls: Arc::new(AtomicU32::new(0)),
            shared_sample: std::sync::Mutex::new(None),
            #[cfg(test)]
            mock_snapshot: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            mock_pressure: AtomicU32::new(0),
            #[cfg(test)]
            mock_poll_count: AtomicUsize::new(0),
            #[cfg(test)]
            mock_poll_error: std::sync::Mutex::new(None),
            #[cfg(test)]
            mock_engine_identity: AtomicU64::new(u64::MAX),
        }
    }

    /// Polling interval for background watchdog tasks.
    pub fn poll_interval(&self) -> Duration {
        self.poll_interval
    }

    /// Hand-set external VRAM threshold in MiB; `None` is automatic.
    pub fn vram_pressure_threshold_mb(&self) -> Option<u64> {
        Some(self.vram_pressure_threshold_mb.load(Ordering::Relaxed)).filter(|&mb| mb > 0)
    }

    /// Update the external VRAM threshold used by the live load detector.
    pub fn set_vram_pressure_threshold_mb(&self, threshold_mb: Option<u64>) {
        self.vram_pressure_threshold_mb
            .store(threshold_mb.unwrap_or(0), Ordering::Relaxed);
    }

    /// Configure a synthetic snapshot for unit testing.
    ///
    /// Reconfiguring the fixture invalidates any coalesced sample so the
    /// next poll observes the new snapshot.
    #[cfg(test)]
    #[doc(hidden)]
    pub async fn set_mock_snapshot(&self, snapshot: Option<VramSnapshot>) {
        {
            let mut lock = self.mock_snapshot.lock().await;
            *lock = snapshot;
        }
        self.invalidate_shared_snapshot();
    }

    /// Drop any coalesced sample; the next poll refreshes from hardware.
    /// Engine swap/sleep callers can use this, and the engine-identity key
    /// also invalidates automatically when the live PID changes or goes away.
    pub fn invalidate_shared_snapshot(&self) {
        let mut guard = self
            .shared_sample
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
    }

    /// Engine identity keying the shared sample: the live server PID.
    fn current_engine_identity(&self) -> Option<u32> {
        #[cfg(test)]
        let mocked_identity = self.mock_engine_identity.load(Ordering::Relaxed);
        #[cfg(test)]
        if mocked_identity != u64::MAX {
            return (mocked_identity > 0).then_some(mocked_identity as u32);
        }
        llama_pid()
    }

    /// Configure the engine identity used as the shared-sample key in tests.
    #[cfg(test)]
    #[doc(hidden)]
    pub fn set_mock_engine_identity(&self, pid: Option<u32>) {
        self.mock_engine_identity
            .store(pid.map_or(0, u64::from), Ordering::Relaxed);
    }

    /// Force refreshes to fail in tests (None restores mock/hardware reads).
    #[cfg(test)]
    #[doc(hidden)]
    pub fn set_mock_poll_error(&self, error: Option<&str>) {
        {
            let mut guard = self
                .mock_poll_error
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = error.map(str::to_string);
        }
        self.invalidate_shared_snapshot();
    }

    /// Number of uncached refresh attempts (success or failure) in tests.
    #[cfg(test)]
    #[doc(hidden)]
    pub fn mock_poll_count(&self) -> usize {
        self.mock_poll_count.load(Ordering::SeqCst)
    }

    /// Dynamically detect installed GPU name via NVML.
    pub fn detect_gpu_name() -> String {
        #[cfg(not(target_os = "macos"))]
        if let Some(name) = pivon_core::hardware::detect_gpu_name() {
            return name;
        }
        "GPU telemetry unavailable".to_string()
    }

    /// Poll the GPU for current VRAM usage, external VRAM pressure, and utilization.
    ///
    /// Every reader of this monitor (watchdog, scheduler, Dreamer, API VRAM
    /// status) shares one timestamped sample per poll interval: concurrent
    /// and repeated reads within the interval coalesce onto a single
    /// uncached refresh, including a failed reading. An expired sample or a
    /// sample captured for a different engine identity is refreshed, never
    /// served as current; a failed refresh is returned as an error, never
    /// as a stale snapshot or a zeroed one.
    pub fn poll_gpu_vram(&self) -> Result<VramSnapshot> {
        let engine_identity = self.current_engine_identity();
        // Hold the cache lock across the refresh so concurrent readers
        // coalesce onto this one sample instead of each polling hardware.
        let mut cache = self
            .shared_sample
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(sample) = cache.as_ref() {
            if sample.engine_identity == engine_identity
                && sample.captured_at.elapsed() < self.poll_interval
            {
                return match &sample.result {
                    Ok(snapshot) => Ok(snapshot.clone()),
                    Err(message) => Err(anyhow::Error::msg(message.clone())),
                };
            }
        }

        #[cfg(test)]
        self.mock_poll_count.fetch_add(1, Ordering::SeqCst);

        let result = self.poll_gpu_vram_uncached();
        *cache = Some(SharedSample {
            captured_at: Instant::now(),
            engine_identity,
            result: match &result {
                Ok(snapshot) => Ok(snapshot.clone()),
                Err(error) => Err(format!("{error:#}")),
            },
        });
        result
    }

    /// One uncached hardware (or mock) reading; see poll_gpu_vram.
    fn poll_gpu_vram_uncached(&self) -> Result<VramSnapshot> {
        #[cfg(test)]
        {
            let guard = self
                .mock_poll_error
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(message) = guard.as_ref() {
                return Err(anyhow::anyhow!("{message}"));
            }
        }

        #[cfg(test)]
        if let Ok(guard) = self.mock_snapshot.try_lock() {
            if let Some(ref mock) = *guard {
                return Ok(mock.clone());
            }
        }

        #[cfg(target_os = "macos")]
        {
            pivon_core::hardware::unified_memory_snapshot(llama_pid())
                .ok_or_else(|| anyhow::anyhow!("shared memory telemetry unavailable"))
        }

        #[cfg(not(target_os = "macos"))]
        {
            pivon_core::hardware::poll_gpu_vram_snapshot(llama_pid())
        }
    }

    /// The macOS memory-pressure level, or a test value.
    fn memory_pressure_level(&self) -> Option<u32> {
        // Tests see only the mock, so they behave the same on every machine.
        #[cfg(test)]
        {
            Some(self.mock_pressure.load(Ordering::Relaxed)).filter(|level| *level > 0)
        }
        #[cfg(not(test))]
        pivon_core::hardware::macos_memory_pressure_level()
    }

    /// Set a synthetic macOS pressure level for unit tests (0 clears it).
    #[cfg(test)]
    pub fn set_mock_pressure(&self, level: u32) {
        self.mock_pressure.store(level, Ordering::Relaxed);
    }
    /// Return an attributed heavy-load observation after three consecutive polls
    /// using the monitor's own debounce counter.
    pub fn observe_heavy_load(&self) -> Result<Option<HeavyLoadObservation>> {
        self.observe_heavy_load_with_counter(&self.consecutive_heavy_polls)
    }

    /// Return an attributed heavy-load observation after three consecutive polls
    /// using a caller-owned debounce counter so independent subsystems do not race.
    pub fn observe_heavy_load_with_counter(
        &self,
        counter: &AtomicU32,
    ) -> Result<Option<HeavyLoadObservation>> {
        let snapshot = match self.poll_gpu_vram() {
            Ok(s) => s,
            Err(error) => {
                counter.store(0, Ordering::SeqCst);
                warn!(
                    "Failed to poll GPU VRAM: {}. Heavy-load debounce cleared.",
                    error
                );
                return Err(error);
            }
        };

        let Some(external_used_mb) = snapshot.external_used_mb else {
            counter.store(0, Ordering::SeqCst);
            return Ok(None);
        };

        // Shared memory without a hand-set threshold: the OS pressure level
        // decides (warning or critical), since other programs holding half of
        // the memory is normal there.
        let pressure = (self.vram_pressure_threshold_mb().is_none())
            .then(|| self.memory_pressure_level())
            .flatten();
        let (is_heavy, threshold_mb, memory_pressure) = if let Some(level) = pressure {
            (level >= 2, 0, Some(level))
        } else {
            let Some(threshold_mb) = self
                .vram_pressure_threshold_mb()
                .or_else(|| automatic_heavy_load_threshold_mb(snapshot.total_mb))
            else {
                // No card size to work from: never guess heavy load.
                counter.store(0, Ordering::SeqCst);
                return Ok(None);
            };
            // Utilization without process attribution is intentionally not
            // enough to label external gaming or heavy load.
            (external_used_mb > threshold_mb, threshold_mb, None)
        };

        if is_heavy {
            let count = counter.fetch_add(1, Ordering::SeqCst) + 1;
            debug!(
                "Heavy external load detected ({}/3 polls): external={}MB (limit {}MB), pressure={:?}, gpu_util={:?}%",
                count, external_used_mb, threshold_mb, memory_pressure, snapshot.gpu_utilization_pct
            );
            if count >= 3 {
                return Ok(Some(HeavyLoadObservation {
                    external_used_mb,
                    threshold_mb,
                    gpu_utilization_pct: snapshot.gpu_utilization_pct,
                    consecutive_polls: count,
                    memory_pressure,
                }));
            }
        } else {
            counter.store(0, Ordering::SeqCst);
        }
        Ok(None)
    }

    pub fn is_gaming_or_heavy_load(&self) -> bool {
        self.observe_heavy_load()
            .is_ok_and(|observation| observation.is_some())
    }

    /// Single-poll heavy-load check without mutating the watchdog's 3-poll
    /// debounce counter (used by `TaskScheduler` so an `agent_prompt` due
    /// during active gaming does not wake the model on poll 1).
    pub fn is_currently_under_heavy_load(&self) -> bool {
        let Ok(snapshot) = self.poll_gpu_vram() else {
            return false;
        };
        let Some(external_used_mb) = snapshot.external_used_mb else {
            return false;
        };
        let pressure = (self.vram_pressure_threshold_mb().is_none())
            .then(|| self.memory_pressure_level())
            .flatten();
        if let Some(level) = pressure {
            return level >= 2;
        }
        let Some(threshold_mb) = self
            .vram_pressure_threshold_mb()
            .or_else(|| automatic_heavy_load_threshold_mb(snapshot.total_mb))
        else {
            return false;
        };
        external_used_mb > threshold_mb
    }

    pub fn is_gaming_or_heavy_load_with_counter(&self, counter: &AtomicU32) -> bool {
        self.observe_heavy_load_with_counter(counter)
            .is_ok_and(|observation| observation.is_some())
    }

    /// Retrieve the current consecutive heavy load poll count.
    pub fn consecutive_heavy_polls(&self) -> u32 {
        self.consecutive_heavy_polls.load(Ordering::SeqCst)
    }

    /// Reset debounce counter.
    pub fn reset_debounce(&self) {
        self.consecutive_heavy_polls.store(0, Ordering::SeqCst);
    }
}

/// Other programs using more than half of the card's memory count as heavy
/// load: at that point a game or other GPU work and the model no longer fit
/// together comfortably. `None` when the card's size is unknown.
pub fn automatic_heavy_load_threshold_mb(card_total_mb: u64) -> Option<u64> {
    (card_total_mb > 0).then_some(card_total_mb / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn external(total_mb: u64, external_mb: u64) -> VramSnapshot {
        VramSnapshot {
            total_mb,
            used_mb: external_mb,
            free_mb: total_mb.saturating_sub(external_mb),
            external_used_mb: Some(external_mb),
            llama_server_used_mb: Some(0),
            gpu_utilization_pct: Some(80),
            sampled_at_unix_ms: 1,
        }
    }

    #[tokio::test]
    async fn automatic_threshold_is_half_of_the_card() {
        assert_eq!(automatic_heavy_load_threshold_mb(6144), Some(3072));
        assert_eq!(automatic_heavy_load_threshold_mb(24_576), Some(12_288));
        assert_eq!(automatic_heavy_load_threshold_mb(0), None);

        let monitor = ResourceMonitor::new(1000, None);
        // 2.5 GB of other programs on a 6 GB card is not heavy load...
        monitor.set_mock_snapshot(Some(external(6144, 2500))).await;
        for _ in 0..3 {
            assert!(!monitor.is_gaming_or_heavy_load());
        }
        // ...but the same 2.5 GB counts on a 4 GB card.
        monitor.set_mock_snapshot(Some(external(4096, 2500))).await;
        assert!(!monitor.is_gaming_or_heavy_load());
        assert!(!monitor.is_gaming_or_heavy_load());
        let observation = monitor.observe_heavy_load().unwrap().unwrap();
        assert_eq!(observation.threshold_mb, 2048);

        // Unknown card size never reports heavy load.
        monitor.reset_debounce();
        monitor.set_mock_snapshot(Some(external(0, 9000))).await;
        for _ in 0..3 {
            assert!(!monitor.is_gaming_or_heavy_load());
        }

        // A hand-set threshold wins.
        monitor.set_vram_pressure_threshold_mb(Some(4000));
        assert_eq!(monitor.vram_pressure_threshold_mb(), Some(4000));
        monitor.set_mock_snapshot(Some(external(4096, 2500))).await;
        for _ in 0..3 {
            assert!(!monitor.is_gaming_or_heavy_load());
        }
    }

    #[tokio::test]
    async fn shared_memory_uses_the_pressure_level() {
        let monitor = ResourceMonitor::new(1000, None);
        // 12 GB of other programs on a 16 GB Mac is normal at level 1.
        monitor
            .set_mock_snapshot(Some(external(16_384, 12_000)))
            .await;
        monitor.set_mock_pressure(1);
        for _ in 0..3 {
            assert!(!monitor.is_gaming_or_heavy_load());
        }
        // Warning pressure for three polls is heavy load.
        monitor.set_mock_pressure(2);
        assert!(!monitor.is_gaming_or_heavy_load());
        assert!(!monitor.is_gaming_or_heavy_load());
        let observation = monitor.observe_heavy_load().unwrap().unwrap();
        assert_eq!(observation.memory_pressure, Some(2));
        // A hand-set threshold replaces the pressure level.
        monitor.reset_debounce();
        monitor.set_vram_pressure_threshold_mb(Some(13_000));
        for _ in 0..3 {
            assert!(!monitor.is_gaming_or_heavy_load());
        }
    }

    #[tokio::test]
    async fn test_resource_monitor_mock_and_debounce() {
        let monitor = ResourceMonitor::new(1000, Some(4000));
        assert_eq!(monitor.consecutive_heavy_polls(), 0);

        monitor
            .set_mock_snapshot(Some(VramSnapshot {
                total_mb: 6144,
                used_mb: 5500,
                free_mb: 644,
                external_used_mb: None,
                llama_server_used_mb: None,
                gpu_utilization_pct: Some(99),
                sampled_at_unix_ms: 4,
            }))
            .await;
        assert!(!monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 0);

        // Normal snapshot: 2680 MB Pivon, 500 MB external, 20% GPU util
        monitor
            .set_mock_snapshot(Some(VramSnapshot {
                total_mb: 6144,
                used_mb: 3180,
                free_mb: 2964,
                external_used_mb: Some(500),
                llama_server_used_mb: Some(2680),
                gpu_utilization_pct: Some(20),
                sampled_at_unix_ms: 1,
            }))
            .await;

        assert!(!monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 0);

        // Heavy external load: 4500 MB external VRAM (game launched)
        monitor
            .set_mock_snapshot(Some(VramSnapshot {
                total_mb: 6144,
                used_mb: 5500,
                free_mb: 644,
                external_used_mb: Some(4500),
                llama_server_used_mb: Some(1000),
                gpu_utilization_pct: Some(90),
                sampled_at_unix_ms: 2,
            }))
            .await;

        // Poll 1: heavy detected, but debounce requires 3
        assert!(!monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 1);

        // Poll 2: heavy detected, count is 2
        assert!(!monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 2);

        // Poll 3: confirmed heavy load!
        assert!(monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 3);

        // Normal snapshot clears debounce counter
        monitor
            .set_mock_snapshot(Some(VramSnapshot {
                total_mb: 6144,
                used_mb: 2680,
                free_mb: 3464,
                external_used_mb: Some(0),
                llama_server_used_mb: Some(2680),
                gpu_utilization_pct: Some(5),
                sampled_at_unix_ms: 3,
            }))
            .await;

        assert!(!monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 0);
    }

    #[tokio::test]
    async fn simultaneous_readers_share_one_refresh_per_interval_including_failures() {
        let monitor = ResourceMonitor::new(1000, None);
        monitor.set_mock_engine_identity(Some(4242));
        monitor
            .set_mock_snapshot(Some(external(6144, 500)))
            .await;

        let first = monitor.poll_gpu_vram().expect("first poll");
        let second = monitor.poll_gpu_vram().expect("second poll");
        let third = monitor.poll_gpu_vram().expect("third poll");
        assert_eq!(first, second);
        assert_eq!(second, third);
        assert_eq!(
            monitor.mock_poll_count(),
            1,
            "readers within one interval must coalesce onto one refresh"
        );

        // A failed reading is coalesced for the interval too: no retry storm.
        monitor.set_mock_poll_error(Some("telemetry unavailable"));
        let failure = monitor
            .poll_gpu_vram()
            .expect_err("forced poll failure must propagate as an error");
        assert!(failure.to_string().contains("telemetry unavailable"), "{failure}");
        let cached_failure = monitor
            .poll_gpu_vram()
            .expect_err("cached failure must stay an error within the interval");
        assert!(cached_failure.to_string().contains("telemetry unavailable"));
        assert_eq!(
            monitor.mock_poll_count(),
            2,
            "the failed reading must be refreshed only once per interval"
        );
    }

    #[tokio::test]
    async fn shared_snapshot_expires_after_the_configured_interval() {
        let monitor = ResourceMonitor::new(250, None);
        monitor.set_mock_engine_identity(Some(4242));
        monitor
            .set_mock_snapshot(Some(external(6144, 500)))
            .await;

        monitor.poll_gpu_vram().expect("first poll");
        monitor.poll_gpu_vram().expect("second poll");
        assert_eq!(monitor.mock_poll_count(), 1);

        tokio::time::sleep(Duration::from_millis(300)).await;
        monitor.poll_gpu_vram().expect("poll after expiry");
        assert_eq!(
            monitor.mock_poll_count(),
            2,
            "an expired sample must be refreshed, never served as current"
        );
    }

    #[tokio::test]
    async fn engine_identity_change_invalidates_shared_snapshot_within_interval() {
        let monitor = ResourceMonitor::new(1000, None);
        monitor.set_mock_engine_identity(Some(111));
        monitor
            .set_mock_snapshot(Some(external(6144, 500)))
            .await;

        monitor.poll_gpu_vram().expect("first poll");
        monitor.poll_gpu_vram().expect("second poll");
        assert_eq!(monitor.mock_poll_count(), 1);

        // Engine swap: a different live PID invalidates even inside the TTL.
        monitor.set_mock_engine_identity(Some(222));
        monitor.poll_gpu_vram().expect("poll after swap");
        assert_eq!(monitor.mock_poll_count(), 2);

        // Sleep/unload: no live engine is a different identity again.
        monitor.set_mock_engine_identity(None);
        monitor.poll_gpu_vram().expect("poll after unload");
        assert_eq!(monitor.mock_poll_count(), 3);
    }

    #[tokio::test]
    async fn unknown_telemetry_propagates_as_unknown_not_zero() {
        let monitor = ResourceMonitor::new(1000, None);
        monitor.set_mock_engine_identity(Some(4242));
        monitor
            .set_mock_snapshot(Some(VramSnapshot {
                total_mb: 6144,
                used_mb: 5500,
                free_mb: 644,
                external_used_mb: None,
                llama_server_used_mb: None,
                gpu_utilization_pct: None,
                sampled_at_unix_ms: 4,
            }))
            .await;

        let snapshot = monitor.poll_gpu_vram().expect("unknown telemetry poll");
        assert_eq!(snapshot.external_used_mb, None, "missing must not become zero");
        assert_eq!(
            snapshot.llama_server_used_mb, None,
            "missing must not become zero"
        );

        // A failed refresh is an error, not a stale or zeroed snapshot.
        monitor.set_mock_poll_error(Some("telemetry unavailable"));
        assert!(monitor.poll_gpu_vram().is_err());
    }
}
