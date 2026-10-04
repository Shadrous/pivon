use std::sync::OnceLock;

/// Serializes only daemon tests that mutate the process-global inference lifecycle.
pub(crate) async fn global_lifecycle_guard() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await
}
