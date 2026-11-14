//! Desktop shell: one window per surface, reopened at the surface's bounds
//! when the mode changes (GPUI cannot move a window), the summon shortcut,
//! the tray icon and single-instance summon requests.

pub mod hotkey;
pub mod instance;
pub mod placement;
pub mod tray;

use crate::state::{self, AppEvent, AppState, Mode};
use crate::theme::Theme;
use crate::views::Root;
use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext, Bounds, Context, Entity, Subscription,
    TitlebarOptions, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions,
};
use placement::Latch;
use std::time::Duration;

pub struct Shell {
    state: Entity<AppState>,
    root: Option<Entity<Root>>,
    window: Option<WindowHandle<Root>>,
    /// Never shown. Keeps the app alive while hidden to the tray, because some
    /// platforms quit when their last window closes.
    _anchor: Option<AnyWindowHandle>,
    summon: hotkey::Summon,
    tray: Option<tray::Tray>,
    presented: Option<Mode>,
    _subscription: Subscription,
}

impl Shell {
    pub fn new(state: Entity<AppState>, start_hidden: bool, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&state, |shell, _, event, cx| match event {
            AppEvent::ModeChanged => shell.present(cx),
            AppEvent::Hide => shell.hide(cx),
            AppEvent::RebindSummon(label) => {
                let label = label.clone();
                shell.bind_summon(&label, cx);
            }
        });
        let anchor = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(1.), px(1.)),
                    ))),
                    titlebar: None,
                    focus: false,
                    show: false,
                    kind: WindowKind::PopUp,
                    is_movable: false,
                    is_resizable: false,
                    is_minimizable: false,
                    ..Default::default()
                },
                |_, cx| cx.new(|_| gpui::Empty),
            )
            .ok()
            .map(|h| h.into());
        let mut shell = Self {
            state: state.clone(),
            root: None,
            window: None,
            _anchor: anchor,
            summon: hotkey::Summon::new(),
            tray: tray::Tray::new(),
            presented: None,
            _subscription: subscription,
        };
        let label = state.read(cx).config.hotkey_summon.clone();
        shell.bind_summon(&label, cx);
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            if this.update(cx, |shell, cx| shell.poll(cx)).is_err() {
                break;
            }
        })
        .detach();
        if !start_hidden {
            shell.present(cx);
        }
        shell
    }

    fn bind_summon(&mut self, label: &str, cx: &mut Context<Self>) {
        if let Err(error) = self.summon.bind(label) {
            state::notify_error(cx, format!("Summon shortcut unavailable: {error}"));
        }
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let summoned = self.summon.pressed() || instance::take_summon_request();
        if summoned {
            self.summon_window(cx);
        }
        if let Some(action) = self.tray.as_ref().and_then(|t| t.poll()) {
            match action {
                tray::TrayAction::Show => self.summon_window(cx),
                tray::TrayAction::Quit => {
                    self.state.update(cx, |s, cx| s.request_quit(cx));
                }
            }
        }
    }

    /// Summon shortcut: show the window, or hide it when it is already shown
    /// and focused.
    fn summon_window(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = self.window {
            let active = window
                .update(cx, |_, window, _| window.is_window_active())
                .unwrap_or(false);
            if active {
                self.hide(cx);
                return;
            }
            let _ = window.update(cx, |root, window, cx| {
                window.activate_window();
                root.focus_primary(window, cx);
            });
            cx.activate(true);
            return;
        }
        self.present(cx);
    }

    fn hide(&mut self, cx: &mut Context<Self>) {
        self.presented = None;
        if let Some(handle) = self.window.take() {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            });
        }
    }

    fn options(&self, mode: Mode, cx: &App) -> WindowOptions {
        let display = cx.primary_display();
        let area = display
            .as_ref()
            .map(|d| placement::work_area(d.bounds()))
            .unwrap_or_else(|| Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))));
        let latch = Latch::from_config(&self.state.read(cx).config.latch_position);
        let bounds = placement::bounds_for(mode, latch, area);
        let floating = matches!(mode, Mode::InputBar | Mode::Working);
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: display.map(|d| d.id()),
            titlebar: if floating {
                None
            } else {
                Some(TitlebarOptions {
                    title: Some("Piertanova".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.), px(14.))),
                })
            },
            focus: true,
            show: true,
            kind: if floating {
                WindowKind::PopUp
            } else {
                WindowKind::Normal
            },
            is_movable: true,
            is_resizable: !floating,
            is_minimizable: !floating,
            window_background: if floating {
                WindowBackgroundAppearance::Transparent
            } else {
                WindowBackgroundAppearance::Opaque
            },
            window_min_size: (!floating).then(|| size(px(640.), px(480.))),
            app_id: Some("piertanova".into()),
            ..Default::default()
        }
    }

    /// Show the current surface, reopening the window at its bounds.
    fn present(&mut self, cx: &mut Context<Self>) {
        let mode = self.state.read(cx).mode;
        if self.presented == Some(mode) && self.window.is_some() {
            if let Some(window) = self.window {
                let _ = window.update(cx, |_, window, _| window.refresh());
            }
            return;
        }
        let state = self.state.clone();
        let root = self
            .root
            .get_or_insert_with(|| cx.new(|cx| Root::new(state, cx)))
            .clone();
        let options = self.options(mode, cx);
        let previous = self.window.take();
        match cx.open_window(options, |window, cx| {
            cx.set_global(Theme::for_appearance(window.appearance()));
            root.update(cx, |root, cx| root.attach(window, cx));
            root.clone()
        }) {
            Ok(handle) => {
                self.window = Some(handle);
                self.presented = Some(mode);
                cx.activate(true);
            }
            Err(error) => {
                state::notify_error(cx, format!("Could not open the window: {error:#}"));
            }
        }
        if let Some(previous) = previous {
            cx.defer(move |cx| {
                let _ = previous.update(cx, |_, window, _| window.remove_window());
            });
        }
    }
}
