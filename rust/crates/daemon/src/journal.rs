use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tracing::{info, warn};

/// Types of system and daemon lifecycle events.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum JournalEventType {
    SleepInitiated,
    SleepCompleted {
        duration_ms: u64,
    },
    WakeInitiated,
    WakeCompleted {
        duration_ms: u64,
    },
    VramPressureDetected {
        external_mb: u64,
        limit_mb: u64,
    },
    GamingDetected {
        gpu_util_pct: Option<u32>,
    },
    InactivityTimeoutTriggered {
        inactive_secs: u64,
    },
    ScheduledTaskExecuted {
        task_id: String,
    },
    ScheduledTaskFailed {
        task_id: String,
    },
    ScheduledTaskDelayed {
        task_id: String,
        reason: String,
    },
    DreamCycleCompleted {
        embedded: usize,
        tool_outcomes_indexed: usize,
        deduped: usize,
        reconciled: usize,
        duration_ms: u64,
    },
    DaemonStarted,
    DaemonStopped,
    Error {
        message: String,
    },
}

/// A single recorded journal entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JournalEntry {
    pub timestamp_ms: i64,
    pub iso_time: String,
    pub event: JournalEventType,
    pub details: String,
}

/// In-memory telemetry journal with anomaly persistence to disk.
pub struct AppJournal {
    entries: Arc<Mutex<VecDeque<JournalEntry>>>,
    max_entries: usize,
    log_file_path: PathBuf,
}

impl AppJournal {
    /// Construct a new AppJournal with configured in-memory capacity and log path.
    pub fn new(max_entries: usize, log_file_path: impl Into<PathBuf>) -> Self {
        let path = log_file_path.into();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        Self {
            entries: Arc::new(Mutex::new(VecDeque::with_capacity(max_entries))),
            max_entries,
            log_file_path: path,
        }
    }

    /// Construct a journal beneath the supplied configured data directory.
    pub fn for_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self::new(500, data_dir.as_ref().join("logs/daemon.log"))
    }

    /// Record a lifecycle event into the in-memory journal and log anomalies to disk.
    pub fn record_event(&self, event: JournalEventType, details: impl Into<String>) {
        let now = Utc::now();
        let timestamp_ms = now.timestamp_millis();
        let iso_time = now.to_rfc3339();
        let details_str = details.into();

        let entry = JournalEntry {
            timestamp_ms,
            iso_time,
            event: event.clone(),
            details: details_str.clone(),
        };

        // 1. In-memory circular buffer
        if let Ok(mut lock) = self.entries.lock() {
            if lock.len() >= self.max_entries {
                lock.pop_front();
            }
            lock.push_back(entry);
        }

        // 2. Check for latency spikes or error conditions requiring disk logging
        let mut should_write_disk = false;
        match &event {
            JournalEventType::SleepCompleted { duration_ms } if *duration_ms > 50 => {
                warn!(
                    "Sleep latency anomaly: {} ms (>50 ms threshold)",
                    duration_ms
                );
                should_write_disk = true;
            }
            JournalEventType::WakeCompleted { duration_ms } if *duration_ms > 3000 => {
                warn!(
                    "Wake latency anomaly: {} ms (>3000 ms threshold)",
                    duration_ms
                );
                should_write_disk = true;
            }
            JournalEventType::Error { .. } => {
                should_write_disk = true;
            }
            JournalEventType::SleepCompleted { .. }
            | JournalEventType::WakeCompleted { .. }
            | JournalEventType::GamingDetected { .. }
            | JournalEventType::VramPressureDetected { .. } => {
                info!("Journal event: {:?} - {}", event, details_str);
            }
            _ => {}
        }

        if should_write_disk {
            self.write_disk_entry(&event, &details_str);
        }
    }

    fn write_disk_entry(&self, event: &JournalEventType, details: &str) {
        if let Some(parent) = self.log_file_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_file_path)
        {
            let line = format!("[{}] [{:?}] {}\n", Utc::now().to_rfc3339(), event, details);
            let _ = file.write_all(line.as_bytes());
        }
    }

    /// Retrieve the most recent N journal entries.
    pub fn recent_entries(&self, limit: usize) -> Vec<JournalEntry> {
        if let Ok(lock) = self.entries.lock() {
            lock.iter().rev().take(limit).cloned().collect()
        } else {
            Vec::new()
        }
    }

    /// Clear in-memory history.
    pub fn clear(&self) {
        if let Ok(mut lock) = self.entries.lock() {
            lock.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestRoot(PathBuf);

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn test_journal_in_memory_and_capacity() {
        let temp_dir = std::env::temp_dir().join(format!(
            "pivon-journal-test-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&temp_dir).expect("create unique journal test root");
        let _root = TestRoot(temp_dir.clone());
        let log_path = temp_dir.join("test_daemon.log");
        let journal = AppJournal::new(5, log_path);

        for i in 0..10 {
            journal.record_event(
                JournalEventType::SleepCompleted {
                    duration_ms: i * 10,
                },
                format!("Sleep test {}", i),
            );
        }

        let entries = journal.recent_entries(10);
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].details, "Sleep test 9");
        assert_eq!(entries[4].details, "Sleep test 5");
    }
}
