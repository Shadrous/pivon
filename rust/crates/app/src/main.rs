//! Pivon desktop app: a GPUI frontend over the Rust services in
//! `pivon_api`. The UI renders state and forwards intent; it owns no
//! inference, storage, policy or lifecycle logic.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod assets;
mod components;
mod provision;
mod runtime;
mod shell;
mod state;
mod theme;
mod views;

use gpui::{AppContext, Application};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "setup") {
        if let Err(error) = runtime::handle().block_on(provision::run(&args[2..])) {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return;
    }
    let start_minimized = std::env::args().any(|a| a == "--minimized");
    let _instance = match shell::instance::acquire() {
        Ok(Some(guard)) => guard,
        Ok(None) => return,
        Err(error) => {
            eprintln!("Pivon could not set up its single-instance guard: {error}");
            std::process::exit(1);
        }
    };
    // Start the async runtime before the UI so the first call does not pay for it.
    let _ = runtime::handle();
    runtime::stop_services_on_signal();
    runtime::stop_services_on_panic();

    let app = Application::new().with_assets(assets::Assets);
    app.on_reopen(|cx| {
        if let Some(handle) = cx.try_global::<state::AppStateHandle>() {
            let state = handle.0.clone();
            state.update(cx, |s, cx| s.set_mode(s.mode, cx));
        }
    });
    app.run(move |cx| {
        cx.on_app_quit(|_cx| {
            // GPUI 0.2.2 polls returned quit futures for only 100 ms before
            // exiting, which can cut short child-process shutdown on OS-driven
            // quits (Cmd+Q, Dock quit, session logout). Run the bounded
            // shutdown synchronously inside the observer so every managed
            // engine finishes stopping before GPUI exits; graceful `quit_now`
            // already marks shutdown complete and returns immediately here.
            runtime::handle().block_on(async {
                let stop = async {
                    if let Err(error) = pivon_api::desktop::shutdown_for_signal().await {
                        eprintln!("Pivon: stopping services on quit failed: {error:#}");
                    }
                };
                if tokio::time::timeout(std::time::Duration::from_secs(10), stop)
                    .await
                    .is_err()
                {
                    eprintln!("Pivon: services did not stop within 10 s");
                }
            });
            async {}
        })
        .detach();
        cx.set_global(theme::Theme::for_appearance(cx.window_appearance()));
        let state = cx.new(state::AppState::new);
        cx.set_global(state::AppStateHandle(state.clone()));
        state.update(cx, |s, cx| s.boot(cx));
        let shell = cx.new(|cx| shell::Shell::new(state, start_minimized, cx));
        cx.set_global(ShellHandle(shell));
    });
}

struct ShellHandle(#[allow(dead_code)] gpui::Entity<shell::Shell>);
impl gpui::Global for ShellHandle {}
