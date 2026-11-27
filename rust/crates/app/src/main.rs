//! Pivon desktop app: a GPUI frontend over the Rust services in
//! `pivon_api`. The UI renders state and forwards intent; it owns no
//! inference, storage, policy or lifecycle logic.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod assets;
mod components;
mod runtime;
mod shell;
mod state;
mod theme;
mod views;

use gpui::{AppContext, Application};

fn main() {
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
        cx.set_global(theme::Theme::for_appearance(cx.window_appearance()));
        let state = cx.new(|cx| state::AppState::new(start_minimized, cx));
        cx.set_global(state::AppStateHandle(state.clone()));
        state.update(cx, |s, cx| s.boot(cx));
        let shell = cx.new(|cx| shell::Shell::new(state, start_minimized, cx));
        cx.set_global(ShellHandle(shell));
    });
}

struct ShellHandle(#[allow(dead_code)] gpui::Entity<shell::Shell>);
impl gpui::Global for ShellHandle {}
