use anyhow::{anyhow, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::info;

const NOTIFICATION_SUBMISSION_TIMEOUT: Duration = Duration::from_secs(15);
const NOTIFICATION_CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);
const NOTIFICATION_POLL_INTERVAL: Duration = Duration::from_millis(25);

pub use piertanova_core::windows::{
    is_autostart_enabled, is_start_minimized_enabled, set_autostart_registry,
};

pub(crate) trait NotificationChild: Send {
    fn try_wait(&mut self) -> std::io::Result<Option<bool>>;
    fn kill(&mut self) -> std::io::Result<()>;
}

pub(crate) trait NotificationChildFactory: Send + Sync {
    fn spawn(&self, title: &str, message: &str) -> std::io::Result<Box<dyn NotificationChild>>;
}

#[cfg(any(windows, target_os = "macos"))]
struct ProcessNotificationChild {
    child: std::process::Child,
}

#[cfg(any(windows, target_os = "macos"))]
impl NotificationChild for ProcessNotificationChild {
    fn try_wait(&mut self) -> std::io::Result<Option<bool>> {
        self.child
            .try_wait()
            .map(|status| status.map(|status| status.success()))
    }

    fn kill(&mut self) -> std::io::Result<()> {
        self.child.kill()
    }
}

struct SystemNotificationChildFactory;

impl NotificationChildFactory for SystemNotificationChildFactory {
    fn spawn(&self, title: &str, message: &str) -> std::io::Result<Box<dyn NotificationChild>> {
        #[cfg(windows)]
        {
            let child = std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-WindowStyle",
                    "Hidden",
                    "-Command",
                    "$ErrorActionPreference='Stop'; $notify=$null; try { Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; $notify=New-Object System.Windows.Forms.NotifyIcon; $notify.Icon=[System.Drawing.SystemIcons]::Information; $notify.Visible=$true; $notify.ShowBalloonTip(10000, $env:PIERTANOVA_NOTIFICATION_TITLE, $env:PIERTANOVA_NOTIFICATION_MESSAGE, [System.Windows.Forms.ToolTipIcon]::Info); Start-Sleep -Seconds 10; } catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 } finally { if ($null -ne $notify) { try { $notify.Dispose() } catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 } } }; exit 0",
                ])
                .env("PIERTANOVA_NOTIFICATION_TITLE", title)
                .env("PIERTANOVA_NOTIFICATION_MESSAGE", message)
                .spawn()?;
            Ok(Box::new(ProcessNotificationChild { child }))
        }

        // macOS Notification Center. The title and message travel as
        // arguments, never inside the script, so their text cannot run as
        // AppleScript.
        #[cfg(target_os = "macos")]
        {
            let child = std::process::Command::new("/usr/bin/osascript")
                .args([
                    "-e",
                    "on run argv",
                    "-e",
                    "display notification (item 2 of argv) with title (item 1 of argv)",
                    "-e",
                    "end run",
                    title,
                    message,
                ])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .spawn()?;
            Ok(Box::new(ProcessNotificationChild { child }))
        }

        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (title, message);
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "desktop notifications are unavailable on this platform",
            ))
        }
    }
}

struct NotificationWorkerOwner {
    child: Arc<Mutex<Box<dyn NotificationChild>>>,
    completed: Arc<AtomicBool>,
}

impl Drop for NotificationWorkerOwner {
    fn drop(&mut self) {
        if !self.completed.load(Ordering::SeqCst) {
            if let Ok(mut child) = self.child.lock() {
                let _ = child.kill();
            }
        }
    }
}

async fn submit_notification(
    factory: &dyn NotificationChildFactory,
    title: &str,
    message: &str,
    submission_timeout: Duration,
    cleanup_timeout: Duration,
) -> Result<()> {
    let child = factory
        .spawn(title, message)
        .map_err(|error| anyhow!("failed to submit desktop notification: {error}"))?;

    // The worker owns the child from its first status check through observed
    // exit. It polls off the async runtime so timeout handling can still kill
    // the same child through the shared owner.
    let child = Arc::new(Mutex::new(child));
    let completed = Arc::new(AtomicBool::new(false));
    let _owner = NotificationWorkerOwner {
        child: Arc::clone(&child),
        completed: Arc::clone(&completed),
    };
    let worker_child = Arc::clone(&child);
    let worker_completed = Arc::clone(&completed);
    let worker_started = std::time::Instant::now();
    let mut worker = tokio::task::spawn_blocking(move || loop {
        if worker_started.elapsed() >= submission_timeout + cleanup_timeout {
            return Err(anyhow!(
                "notification submission timed out; notifier cleanup uncertain after bounded wait"
            ));
        }
        let mut child = worker_child
            .lock()
            .map_err(|_| anyhow!("notification child lock poisoned; cleanup uncertain"))?;
        let status = match child.try_wait() {
            Ok(status) => status,
            Err(error) => {
                let cleanup = child.kill();
                return Err(anyhow!(
                    "notification child status failed; cleanup uncertain: {error}; stop result: {cleanup:?}"
                ));
            }
        };
        drop(child);
        if let Some(success) = status {
            worker_completed.store(true, Ordering::SeqCst);
            return if success {
                info!("notification submission process completed");
                Ok(())
            } else {
                Err(anyhow!(
                    "notification submission process exited unsuccessfully"
                ))
            };
        }
        std::thread::sleep(NOTIFICATION_POLL_INTERVAL);
    });

    match tokio::time::timeout(submission_timeout, &mut worker).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err(anyhow!("notification process worker failed: {error}")),
        Err(_) => {
            let kill_child = Arc::clone(&child);
            let kill_result = tokio::task::spawn_blocking(move || {
                kill_child
                    .lock()
                    .map_err(|_| anyhow!("notification child lock poisoned; cleanup uncertain"))?
                    .kill()
                    .map_err(|error| {
                        anyhow!("failed to stop timed-out notifier; cleanup uncertain: {error}")
                    })
            })
            .await
            .map_err(|error| {
                anyhow!("notifier cleanup worker failed; cleanup uncertain: {error}")
            })?;

            match tokio::time::timeout(cleanup_timeout, &mut worker).await {
                Ok(Ok(_)) if kill_result.is_ok() && completed.load(Ordering::SeqCst) => Err(anyhow!(
                    "notification submission timed out and the notifier was stopped; submission failed"
                )),
                Ok(Ok(result)) if kill_result.is_ok() => Err(anyhow!(
                    "notification submission timed out; notifier cleanup uncertain: {result:?}"
                )),
                Ok(Ok(_)) => Err(anyhow!(
                    "notification submission timed out; notifier cleanup failed: {}",
                    kill_result.unwrap_err()
                )),
                Ok(Err(error)) => Err(anyhow!(
                    "notification submission timed out; notifier cleanup uncertain: {error}"
                )),
                Err(_) => Err(anyhow!(
                    "notification submission timed out; notifier cleanup uncertain after bounded wait"
                )),
            }
        }
    }
}

/// Submit an OS notification and await bounded process acknowledgement.
/// Success means the owned notifier script completed its submission path, not
/// that Windows displayed the toast or that the user saw it.
pub async fn show_tray_notification(title: &str, message: &str) -> Result<()> {
    info!("OS Notification: [{}] {}", title, message);
    show_tray_notification_with_factory(&SystemNotificationChildFactory, title, message).await
}

pub(crate) async fn show_tray_notification_with_factory(
    factory: &dyn NotificationChildFactory,
    title: &str,
    message: &str,
) -> Result<()> {
    submit_notification(
        factory,
        title,
        message,
        NOTIFICATION_SUBMISSION_TIMEOUT,
        NOTIFICATION_CLEANUP_TIMEOUT,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct FakeNotificationChild {
        completion_after_polls: usize,
        polls: usize,
        completion: bool,
        killed: Arc<AtomicBool>,
        wait_observed: Arc<AtomicBool>,
        fail_status: bool,
        fail_kill: bool,
    }

    impl NotificationChild for FakeNotificationChild {
        fn try_wait(&mut self) -> std::io::Result<Option<bool>> {
            if self.fail_status {
                return Err(std::io::Error::other("injected status failure"));
            }
            self.polls += 1;
            if self.killed.load(Ordering::SeqCst) {
                self.wait_observed.store(true, Ordering::SeqCst);
                return Ok(Some(false));
            }
            if self.polls >= self.completion_after_polls {
                self.wait_observed.store(true, Ordering::SeqCst);
                return Ok(Some(self.completion));
            }
            Ok(None)
        }

        fn kill(&mut self) -> std::io::Result<()> {
            if self.fail_kill {
                return Err(std::io::Error::other("injected kill failure"));
            }
            self.killed.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    struct FakeNotificationFactory {
        child: Mutex<Option<FakeNotificationChild>>,
        spawn_error: Option<String>,
    }

    impl NotificationChildFactory for FakeNotificationFactory {
        fn spawn(
            &self,
            _title: &str,
            _message: &str,
        ) -> std::io::Result<Box<dyn NotificationChild>> {
            if let Some(error) = &self.spawn_error {
                return Err(std::io::Error::other(error.clone()));
            }
            let child = self
                .child
                .lock()
                .unwrap()
                .take()
                .expect("fake notification child should be available");
            Ok(Box::new(child))
        }
    }

    #[tokio::test]
    async fn notification_wrapper_reports_spawn_and_startup_failures() {
        let failed_spawn = FakeNotificationFactory {
            child: Mutex::new(None),
            spawn_error: Some("injected spawn failure".to_string()),
        };
        assert!(submit_notification(
            &failed_spawn,
            "title",
            "message",
            Duration::from_secs(1),
            Duration::from_millis(100)
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("injected spawn failure"));

        let failed_startup = FakeNotificationFactory {
            child: Mutex::new(Some(FakeNotificationChild {
                completion_after_polls: 1,
                polls: 0,
                completion: false,
                killed: Arc::new(AtomicBool::new(false)),
                wait_observed: Arc::new(AtomicBool::new(false)),
                fail_status: false,
                fail_kill: false,
            })),
            spawn_error: None,
        };
        assert!(submit_notification(
            &failed_startup,
            "title",
            "message",
            Duration::from_secs(1),
            Duration::from_millis(100)
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("exited unsuccessfully"));
    }

    #[tokio::test]
    async fn notification_wrapper_reports_delayed_failure_and_owned_success() {
        let failed_child = FakeNotificationChild {
            completion_after_polls: 3,
            polls: 0,
            completion: false,
            killed: Arc::new(AtomicBool::new(false)),
            wait_observed: Arc::new(AtomicBool::new(false)),
            fail_status: false,
            fail_kill: false,
        };
        let failed_observed = Arc::clone(&failed_child.wait_observed);
        let failed = FakeNotificationFactory {
            child: Mutex::new(Some(failed_child)),
            spawn_error: None,
        };
        assert!(submit_notification(
            &failed,
            "title",
            "message",
            Duration::from_secs(1),
            Duration::from_millis(100)
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("exited unsuccessfully"));
        assert!(failed_observed.load(Ordering::SeqCst));

        let successful_child = FakeNotificationChild {
            completion_after_polls: 3,
            polls: 0,
            completion: true,
            killed: Arc::new(AtomicBool::new(false)),
            wait_observed: Arc::new(AtomicBool::new(false)),
            fail_status: false,
            fail_kill: false,
        };
        let success_observed = Arc::clone(&successful_child.wait_observed);
        let factory = FakeNotificationFactory {
            child: Mutex::new(Some(successful_child)),
            spawn_error: None,
        };

        assert!(submit_notification(
            &factory,
            "title",
            "message",
            Duration::from_secs(1),
            Duration::from_millis(100)
        )
        .await
        .is_ok());
        assert!(success_observed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn notification_timeout_kills_child_and_reports_uncertain_cleanup() {
        let timed_out_child = FakeNotificationChild {
            completion_after_polls: usize::MAX,
            polls: 0,
            completion: true,
            killed: Arc::new(AtomicBool::new(false)),
            wait_observed: Arc::new(AtomicBool::new(false)),
            fail_status: false,
            fail_kill: false,
        };
        let killed = Arc::clone(&timed_out_child.killed);
        let observed = Arc::clone(&timed_out_child.wait_observed);
        let factory = FakeNotificationFactory {
            child: Mutex::new(Some(timed_out_child)),
            spawn_error: None,
        };
        assert!(submit_notification(
            &factory,
            "title",
            "message",
            Duration::from_millis(20),
            Duration::from_millis(200)
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("timed out"));
        assert!(killed.load(Ordering::SeqCst));
        assert!(observed.load(Ordering::SeqCst));

        let cleanup_failure = FakeNotificationFactory {
            child: Mutex::new(Some(FakeNotificationChild {
                completion_after_polls: usize::MAX,
                polls: 0,
                completion: true,
                killed: Arc::new(AtomicBool::new(false)),
                wait_observed: Arc::new(AtomicBool::new(false)),
                fail_status: false,
                fail_kill: true,
            })),
            spawn_error: None,
        };
        assert!(submit_notification(
            &cleanup_failure,
            "title",
            "message",
            Duration::from_millis(20),
            Duration::from_millis(20)
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("cleanup uncertain"));
    }

    #[test]
    fn test_autostart_queries_do_not_mutate_or_require_notifications() {
        let _ = is_autostart_enabled();
        let _ = is_start_minimized_enabled();
    }

    #[tokio::test]
    async fn successful_kill_without_observed_exit_remains_uncertain() {
        struct UnobservableChild(bool);
        impl NotificationChild for UnobservableChild {
            fn try_wait(&mut self) -> std::io::Result<Option<bool>> {
                if self.0 {
                    Err(std::io::Error::other("exit inspection unavailable"))
                } else {
                    Ok(None)
                }
            }
            fn kill(&mut self) -> std::io::Result<()> {
                self.0 = true;
                Ok(())
            }
        }
        struct Factory;
        impl NotificationChildFactory for Factory {
            fn spawn(&self, _: &str, _: &str) -> std::io::Result<Box<dyn NotificationChild>> {
                Ok(Box::new(UnobservableChild(false)))
            }
        }
        let error = submit_notification(
            &Factory,
            "title",
            "message",
            Duration::from_millis(20),
            Duration::from_secs(1),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("cleanup uncertain"), "{error}");
        assert!(!error.contains("notifier was stopped"), "{error}");
    }
}
