//! The Rust services run on tokio; GPUI has its own executors. Work is spawned
//! on one shared tokio runtime and awaited from GPUI tasks through a oneshot.

use std::future::Future;
use std::sync::OnceLock;

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

pub fn handle() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("piertanova-rt")
            .build()
            .expect("tokio runtime")
    })
}

/// Run a future on the tokio runtime and get its output from any executor.
pub fn run<F>(future: F) -> impl Future<Output = F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let (tx, rx) = futures::channel::oneshot::channel();
    handle().spawn(async move {
        let _ = tx.send(future.await);
    });
    async move { rx.await.expect("tokio task dropped") }
}

/// Run blocking service code (SQLite, file system) off the UI thread.
pub fn blocking<F, T>(f: F) -> impl Future<Output = T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = futures::channel::oneshot::channel();
    handle().spawn_blocking(move || {
        let _ = tx.send(f());
    });
    async move { rx.await.expect("blocking task dropped") }
}
