//! The Rust services run on tokio; GPUI has its own executors. Work is spawned
//! on one shared tokio runtime and awaited from GPUI tasks through a oneshot.

use std::future::Future;
use std::sync::OnceLock;

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

pub fn handle() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("pivon-rt")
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

/// Poll a blocking status check on `interval` until `on_status` returns `true`
/// (terminal) or the owning entity is dropped.
pub fn poll_until<T, S, F, H>(
    cx: &mut gpui::Context<T>,
    interval: std::time::Duration,
    fetch: F,
    mut on_status: H,
) where
    T: 'static,
    S: Send + 'static,
    F: Fn() -> S + Send + Sync + 'static,
    H: FnMut(&mut T, S, &mut gpui::Context<T>) -> bool + 'static,
{
    let fetch = std::sync::Arc::new(fetch);
    cx.spawn(async move |this, cx| loop {
        cx.background_executor().timer(interval).await;
        let f = std::sync::Arc::clone(&fetch);
        let status = blocking(move || f()).await;
        let done = this
            .update(cx, |view, cx| {
                let done = on_status(view, status, cx);
                cx.notify();
                done
            })
            .unwrap_or(true);
        if done {
            break;
        }
    })
    .detach();
}

/// Stop the managed services (model server, embedder, search, daemon) when
/// the process is told to end from outside: Ctrl-C in a terminal or a
/// terminate signal. Without this the model server outlives the app and the
/// next launch finds its port taken.
pub fn stop_services_on_signal() {
    handle().spawn(async {
        wait_for_signal().await;
        let stop = async {
            if let Err(error) = pivon_api::desktop::shutdown_for_signal().await {
                eprintln!("Pivon: stopping services on exit failed: {error:#}");
            }
        };
        if tokio::time::timeout(std::time::Duration::from_secs(10), stop)
            .await
            .is_err()
        {
            eprintln!("Pivon: services did not stop within 10 s");
        }
        std::process::exit(130);
    });
}

/// On a panic, append the message and a backtrace to
/// `<data_dir>/logs/app-panic.log` (a bundled app has no terminal to show
/// it) and stop the managed services, so a crash does not leave the model
/// server holding memory.
pub fn stop_services_on_panic() {
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, Ordering};
    static STOPPING: AtomicBool = AtomicBool::new(false);
    let log = pivon_api::settings::get_cached_config()
        .lock()
        .ok()
        .map(|config| config.resolve_data_dir().join("logs").join("app-panic.log"));
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(path) = &log {
            let _ = std::fs::create_dir_all(path.parent().unwrap_or(path));
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = writeln!(
                    file,
                    "--- {} ---\n{info}\n{}",
                    chrono::Local::now().to_rfc3339(),
                    std::backtrace::Backtrace::force_capture()
                );
            }
        }
        previous(info);
        if STOPPING.swap(true, Ordering::SeqCst) {
            return;
        }
        // From a separate thread: the panicking one may be a runtime worker,
        // where blocking on the runtime itself is not allowed.
        let _ = std::thread::spawn(|| {
            handle().block_on(async {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    pivon_api::desktop::shutdown_for_signal(),
                )
                .await;
            })
        })
        .join();
    }));
}

#[cfg(unix)]
async fn wait_for_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let (Ok(mut term), Ok(mut hangup)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::hangup()),
    ) else {
        let _ = tokio::signal::ctrl_c().await;
        return;
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
        _ = hangup.recv() => {}
    }
}

#[cfg(not(unix))]
async fn wait_for_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
