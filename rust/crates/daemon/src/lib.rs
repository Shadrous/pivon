pub mod dreamer;
pub mod journal;
pub mod resource;
pub mod scheduler;
pub mod sleep_wake;
pub mod windows;

#[cfg(test)]
mod test_fixtures;

pub use dreamer::{DreamReport, Dreamer};
pub use journal::{AppJournal, JournalEntry, JournalEventType};
pub use resource::{ResourceMonitor, VramSnapshot};
pub use scheduler::TaskScheduler;
pub use sleep_wake::SleepWakeController;
pub use windows::{is_autostart_enabled, is_start_minimized_enabled, set_autostart_registry};

use anyhow::{Context, Result};
use pivon_core::config::PivonConfig;
use pivon_core::RuntimeCoordinator;
use pivon_memory::MetadataStore;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing::info;

/// Master Daemon Coordinator managing hardware telemetry, sleep/wake transitions, background watchdog, and task scheduling.
pub struct PivonDaemon {
    resource_monitor: Arc<ResourceMonitor>,
    sleep_wake_controller: Arc<SleepWakeController>,
    task_scheduler: Arc<TaskScheduler>,
    metadata_store: MetadataStore,
    journal: Arc<AppJournal>,
    shutdown_token: CancellationToken,
    watchdog_handle: Option<tokio::task::JoinHandle<()>>,
    scheduler_handle: Option<tokio::task::JoinHandle<()>>,
}

impl PivonDaemon {
    /// Construct a new PivonDaemon coordinator instance.
    pub fn new(poll_interval_ms: u64, inactivity_timeout_secs: u64) -> Result<Self> {
        let config = PivonConfig::default();
        Self::new_with_config(poll_interval_ms, inactivity_timeout_secs, &config)
    }

    /// Construct a daemon coordinator from the live application configuration.
    pub fn new_with_config(
        poll_interval_ms: u64,
        inactivity_timeout_secs: u64,
        config: &PivonConfig,
    ) -> Result<Self> {
        Self::new_with_config_and_store(poll_interval_ms, inactivity_timeout_secs, config, None)
    }

    /// Construct a daemon with an explicitly supplied scheduler store.
    ///
    /// Read-only API tests use an in-memory store so hardware status queries
    /// cannot create or mutate a persistent database. Production callers pass
    /// `None` to use the configured durable store.
    pub fn new_with_config_and_store(
        poll_interval_ms: u64,
        inactivity_timeout_secs: u64,
        config: &PivonConfig,
        scheduler_store: Option<MetadataStore>,
    ) -> Result<Self> {
        Self::new_with_config_and_store_and_runtime(
            poll_interval_ms,
            inactivity_timeout_secs,
            config,
            scheduler_store,
            None,
        )
    }

    /// Construct a daemon with explicitly shared application runtime services.
    pub fn new_with_config_and_store_and_runtime(
        poll_interval_ms: u64,
        inactivity_timeout_secs: u64,
        config: &PivonConfig,
        scheduler_store: Option<MetadataStore>,
        runtime_services: Option<Arc<RuntimeCoordinator>>,
    ) -> Result<Self> {
        let journal = Arc::new(AppJournal::for_data_dir(config.resolve_data_dir()));
        let resource_monitor = Arc::new(ResourceMonitor::new(
            poll_interval_ms,
            config.heavy_load_threshold_mb,
        ));
        let sleep_wake_controller = Arc::new(SleepWakeController::new(
            inactivity_timeout_secs,
            journal.clone(),
        ));
        let scheduler_db_path = config.resolve_data_dir().join("db").join("pivon.db");
        let scheduler_store = match scheduler_store {
            Some(store) => store,
            None => match runtime_services.as_ref() {
                Some(runtime) => runtime.services().metadata_store(),
                None => MetadataStore::open(&scheduler_db_path).with_context(|| {
                    format!(
                        "failed to open configured scheduler storage at {}",
                        scheduler_db_path.display()
                    )
                })?,
            },
        };
        let metadata_store = scheduler_store.clone();
        let mut task_scheduler = TaskScheduler::new_with_config(
            Some(scheduler_store),
            Some(sleep_wake_controller.clone()),
            Some(resource_monitor.clone()),
            Some(journal.clone()),
            config,
        )?;
        if let Some(runtime_services) = runtime_services {
            task_scheduler = task_scheduler.with_runtime_services(runtime_services);
        }
        let task_scheduler = Arc::new(task_scheduler);
        let shutdown_token = CancellationToken::new();

        Ok(Self {
            resource_monitor,
            sleep_wake_controller,
            task_scheduler,
            metadata_store,
            journal,
            shutdown_token,
            watchdog_handle: None,
            scheduler_handle: None,
        })
    }

    /// Access the hardware resource monitor.
    pub fn resource_monitor(&self) -> Arc<ResourceMonitor> {
        self.resource_monitor.clone()
    }

    /// Access the sleep/wake controller.
    pub fn sleep_wake_controller(&self) -> Arc<SleepWakeController> {
        self.sleep_wake_controller.clone()
    }

    /// Access the background task scheduler.
    pub fn task_scheduler(&self) -> Arc<TaskScheduler> {
        self.task_scheduler.clone()
    }

    /// Access the telemetry journal.
    pub fn journal(&self) -> Arc<AppJournal> {
        self.journal.clone()
    }

    /// Start the background resource monitor, auto-sleep watchdog, and scheduled task loop.
    pub fn start(&mut self, config: &PivonConfig) {
        if self.watchdog_handle.is_some() {
            info!("Daemon watchdog is already running.");
            return;
        }

        self.journal.record_event(
            JournalEventType::DaemonStarted,
            "Pivon daemon watchdog service started.",
        );

        self.resource_monitor
            .set_vram_pressure_threshold_mb(config.heavy_load_threshold_mb);
        self.task_scheduler.set_config(config);

        let dreamer = Arc::new(Dreamer::new(
            self.metadata_store.clone(),
            self.journal.clone(),
            config.clone(),
        ));
        let handle = self
            .sleep_wake_controller
            .clone()
            .start_watchdog_with_dreamer(
                self.resource_monitor.clone(),
                config.clone(),
                self.shutdown_token.clone(),
                Some(dreamer),
            );
        self.watchdog_handle = handle;

        let sched_handle = self.task_scheduler.clone().start();
        self.scheduler_handle = sched_handle;

        info!("Daemon and task scheduler started successfully.");
    }

    /// Stop the background watchdog and scheduler tasks.
    pub fn stop(&mut self) {
        self.shutdown_token.cancel();
        self.task_scheduler.stop();
        if let Some(handle) = self.watchdog_handle.take() {
            handle.abort();
        }
        if let Some(handle) = self.scheduler_handle.take() {
            handle.abort();
        }
        self.journal.record_event(
            JournalEventType::DaemonStopped,
            "Pivon daemon watchdog service stopped.",
        );
        info!("Daemon stopped.");
    }
}

impl Drop for PivonDaemon {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestRoot(std::path::PathBuf);

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let Ok(temp_root) = std::env::temp_dir().canonicalize() else {
                return;
            };
            let Ok(target) = self.0.canonicalize() else {
                return;
            };
            let expected_prefix = format!("pivon-test-package-journal-{}-", std::process::id());
            let has_expected_prefix = target
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(|name| name.starts_with(&expected_prefix));
            if target.parent() == Some(temp_root.as_path()) && has_expected_prefix {
                let _ = std::fs::remove_dir_all(target);
            }
        }
    }

    #[test]
    fn daemon_journal_uses_configured_root_when_package_has_flutter_data() {
        const FIXTURE_ROOT_ENV: &str = "PIVON_DAEMON_JOURNAL_TEST_ROOT";

        if let Some(fixture_root) = std::env::var_os(FIXTURE_ROOT_ENV) {
            let fixture_root = std::path::PathBuf::from(fixture_root);
            let package_data = std::env::current_dir()
                .expect("read isolated package directory")
                .join("data");
            let configured_data_root = fixture_root.join("LocalAppData/Pivon/data");
            let config = PivonConfig {
                data_dir: configured_data_root.clone(),
                ..PivonConfig::default()
            };
            let store = MetadataStore::open_in_memory().expect("open isolated scheduler store");
            let daemon = PivonDaemon::new_with_config_and_store(100, 10, &config, Some(store))
                .expect("construct daemon with configured data root");

            daemon.journal.record_event(
                JournalEventType::Error {
                    message: "journal path regression fixture".to_string(),
                },
                "journal path regression fixture",
            );

            assert!(
                configured_data_root.join("logs/daemon.log").is_file(),
                "daemon logs must be written under config.resolve_data_dir()"
            );
            assert!(
                !package_data.join("logs").exists(),
                "Flutter's package data directory must not receive daemon logs"
            );
            return;
        }

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let fixture_root = std::env::temp_dir().join(format!(
            "pivon-test-package-journal-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(fixture_root.join("package/data/flutter_assets"))
            .expect("create portable Flutter data fixture");
        let _fixture_root = TestRoot(fixture_root.clone());

        let package_root = fixture_root.join("package");
        let package_data = package_root.join("data");
        std::fs::write(package_data.join("app.so"), b"fixture AOT library")
            .expect("write Flutter AOT fixture");
        std::fs::write(package_data.join("icudtl.dat"), b"fixture ICU data")
            .expect("write Flutter ICU fixture");

        let status = std::process::Command::new(
            std::env::current_exe().expect("locate isolated daemon test executable"),
        )
        .arg("--exact")
        .arg("tests::daemon_journal_uses_configured_root_when_package_has_flutter_data")
        .env(FIXTURE_ROOT_ENV, &fixture_root)
        .current_dir(&package_root)
        .status()
        .expect("run portable package fixture in isolated child process");
        assert!(
            status.success(),
            "isolated daemon journal fixture failed with status {status}"
        );
    }

    #[tokio::test]
    async fn test_daemon_lifecycle() {
        let config = PivonConfig::default();
        let store = MetadataStore::open_in_memory().expect("open isolated scheduler store");
        let mut daemon = PivonDaemon::new_with_config_and_store(100, 10, &config, Some(store))
            .expect("construct isolated daemon");

        daemon.start(&config);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let snapshot = daemon.resource_monitor().poll_gpu_vram().ok();
        if let Some(snapshot) = snapshot {
            assert!(snapshot.total_mb > 0);
        }

        daemon.stop();
    }
}
