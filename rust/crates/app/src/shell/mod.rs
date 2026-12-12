//! Desktop shell. On macOS the floating surfaces are one island window fused
//! to a screen edge (top, left or right): it grows from a resting dot to the
//! summon card or the conversation stage and back, and merges with the
//! nearest edge when dragged. History and settings open as normal windows.
//! Other platforms reopen a window per surface. Also owns the summon
//! shortcut, the tray icon and single-instance summon requests.

pub mod hotkey;
pub mod instance;
pub mod native;
pub mod placement;
pub mod tray;

use crate::state::{self, AppEvent, AppState, Mode};
use crate::theme::Theme;
use crate::views::{Island, Root};
use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext, Bounds, Context, DisplayId, Entity, Pixels,
    Subscription, TitlebarOptions, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions,
};
use native::Curve;
use placement::{Edge, Screen, Shape};
use std::time::{Duration, Instant};

/// How often the single-instance summon file may be probed. The 120 ms poll
/// tick still runs for the hotkey, tray, approvals and card measurement;
/// only this filesystem probe is gated.
const SUMMON_PROBE_INTERVAL: Duration = Duration::from_millis(500);

/// Monotonic gate for the summon-file probe: the first check is due at
/// once, then at most one probe per SUMMON_PROBE_INTERVAL (start to
/// start), so probes can never be enqueued overlapping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SummonProbeGate {
    last_probe: Option<Duration>,
}

impl SummonProbeGate {
    fn new() -> Self {
        Self::default()
    }

    /// Whether a probe should run at elapsed (a monotonic Instant
    /// elapsed); records the probe time when it is due.
    fn take_if_due(&mut self, elapsed: Duration) -> bool {
        let due = match self.last_probe {
            None => true,
            Some(last) => elapsed
                .checked_sub(last)
                .is_some_and(|since| since >= SUMMON_PROBE_INTERVAL),
        };
        if due {
            self.last_probe = Some(elapsed);
        }
        due
    }
}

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
    /// Bumped by every presentation so a stale delayed action does nothing.
    generation: u64,
    /// What the island shows now.
    shape: Shape,
    /// The pending approval the island last opened itself for.
    opened_for: Option<(String, String)>,
    /// A drag of the island is being tracked.
    dragging: bool,
    /// The edge and position the island was last placed at, to follow a
    /// change made in Settings.
    placed: Option<(Edge, f32)>,
    /// Display chosen by the last floating drop, kept in memory only
    /// (never persisted). None until a drop, so the island follows the
    /// primary display; a missing ID falls back to primary at the next
    /// placement.
    display_id: Option<DisplayId>,
    _subscription: Subscription,
}

impl Shell {
    pub fn new(state: Entity<AppState>, start_hidden: bool, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&state, |shell, _, event, cx| match event {
            // On a later run-loop pass, never inside the click or key event
            // that changed the mode: opening a window and switching the
            // activation policy make AppKit call back into the window that is
            // still dispatching that event, which GPUI cannot re-enter.
            AppEvent::ModeChanged => shell.later(cx, Self::present),
            AppEvent::Hide => shell.later(cx, Self::hide),
            AppEvent::WindowActive(active) => shell.window_active(*active, cx),
            AppEvent::Expand => shell.wake(cx),
            AppEvent::DragStart => shell.start_drag(cx),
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
            generation: 0,
            shape: Shape::for_mode(Mode::InputBar),
            opened_for: None,
            dragging: false,
            placed: None,
            display_id: None,
            _subscription: subscription,
        };
        let label = state.read(cx).config.hotkey_summon.clone();
        shell.bind_summon(&label, cx);
        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let mut probe_gate = SummonProbeGate::new();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                // Only the filesystem probe is gated (first tick at once,
                // then at most once per 500 ms); the poll itself still
                // runs every tick, and awaiting the blocking probe below
                // keeps probes from overlapping.
                let summon_requested = if probe_gate.take_if_due(started.elapsed()) {
                    crate::runtime::blocking(instance::take_summon_request).await
                } else {
                    false
                };
                if this
                    .update(cx, |shell, cx| shell.poll(summon_requested, cx))
                    .is_err()
                {
                    break;
                }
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

    fn poll(&mut self, summon_requested: bool, cx: &mut Context<Self>) {
        let summoned = self.summon.pressed() || summon_requested;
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
        self.island_upkeep(cx);
    }

    /// Summon shortcut: show the window, or put it away when it is already
    /// shown and focused.
    fn summon_window(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = self.window {
            if self.shape.is_rest() && self.presented.is_some_and(is_floating) {
                self.wake(cx);
                return;
            }
            let active = window
                .update(cx, |_, window, _| window.is_window_active())
                .unwrap_or(false);
            if active {
                self.hide(cx);
                return;
            }
            let _ = window.update(cx, |root, window, cx| root.focus_primary(window, cx));
            self.focus(window.into(), cx);
            return;
        }
        self.present(cx);
    }

    /// Rest the island when that is on, otherwise hide to the tray.
    fn hide(&mut self, cx: &mut Context<Self>) {
        if self.presented.is_some_and(is_floating) && self.window.is_some() && self.can_rest(cx) {
            self.rest(cx);
            native::deactivate_app();
            return;
        }
        self.presented = None;
        self.generation += 1;
        // Hidden to the tray: no Dock icon until a full window opens again.
        native::set_dock_icon(false);
        if let Some(handle) = self.window.take() {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            });
        }
    }

    fn screen_for_display(display: Bounds<Pixels>) -> Screen {
        Screen {
            display,
            area: native::visible_area(display).unwrap_or_else(|| placement::work_area(display)),
            notch: native::notch(display),
        }
    }

    /// The primary display's screen: the normal-window policy, and the
    /// fallback whenever no floating display has been chosen.
    fn primary_screen(cx: &App) -> Screen {
        let display = cx
            .primary_display()
            .map(|d| d.bounds())
            .unwrap_or_else(|| Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))));
        Self::screen_for_display(display)
    }

    /// Snapshot of the current displays as (ID, bounds) pairs.
    fn display_snapshot(cx: &App) -> Vec<(DisplayId, Bounds<Pixels>)> {
        let displays = cx.displays();
        if displays.is_empty() {
            return cx
                .primary_display()
                .map(|d| vec![(d.id(), d.bounds())])
                .unwrap_or_default();
        }
        displays.iter().map(|d| (d.id(), d.bounds())).collect()
    }

    fn primary_display_id(cx: &App, displays: &[(DisplayId, Bounds<Pixels>)]) -> Option<DisplayId> {
        cx.primary_display()
            .map(|d| d.id())
            .or_else(|| displays.first().map(|d| d.0))
    }

    /// Screen of the display retained from the last floating drop, or the
    /// primary when none was chosen yet or it has gone away. A retained ID
    /// that no longer resolves is replaced by the primary here, so the
    /// next placement clamps onto the primary; an unchosen (None) display
    /// keeps following the primary.
    fn screen(&mut self, cx: &App) -> Screen {
        let displays = Self::display_snapshot(cx);
        if displays.is_empty() {
            return Self::primary_screen(cx);
        }
        let primary = Self::primary_display_id(cx, &displays).unwrap_or(displays[0].0);
        let chosen =
            placement::resolve_display(&displays, self.display_id, primary).unwrap_or(primary);
        if self.display_id.is_some() {
            self.display_id = Some(chosen);
        }
        let display = displays
            .iter()
            .find(|(id, _)| *id == chosen)
            .map(|(_, bounds)| *bounds)
            .unwrap_or(displays[0].1);
        Self::screen_for_display(display)
    }

    fn edge(&self, cx: &App) -> (Edge, f32) {
        let config = &self.state.read(cx).config;
        (
            Edge::from_config(&config.latch_position),
            config.island_along,
        )
    }

    fn island_bounds(&mut self, shape: Shape, cx: &App) -> Bounds<Pixels> {
        let (edge, along) = self.edge(cx);
        let screen = self.screen(cx);
        placement::island_bounds(shape, edge, along, &screen)
    }

    fn options(&mut self, mode: Mode, cx: &App) -> WindowOptions {
        let floating = is_floating(mode);
        // Floating windows open on the display retained from the last drop
        // (island_bounds resolves it, falling back to primary); normal
        // windows keep the primary-display policy.
        let (bounds, display_id) = if floating {
            let bounds = self.island_bounds(Shape::for_mode(mode), cx);
            let display_id = self
                .display_id
                .or_else(|| cx.primary_display().map(|d| d.id()));
            (bounds, display_id)
        } else {
            (
                placement::window_bounds(mode, Self::primary_screen(cx).area),
                cx.primary_display().map(|d| d.id()),
            )
        };
        // The island is made borderless before it is first shown, so AppKit
        // never pushes it below the menu bar (see `native::make_island`).
        let island = floating && native::SUPPORTED;
        // On macOS windows open without focus; `focus` makes them key once
        // the app is active.
        let focus = !native::SUPPORTED;
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            titlebar: if floating {
                None
            } else {
                Some(TitlebarOptions {
                    title: Some("Pivon".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.), px(14.))),
                })
            },
            focus,
            show: !island,
            kind: if floating {
                WindowKind::PopUp
            } else {
                WindowKind::Normal
            },
            is_movable: !floating,
            is_resizable: !floating,
            is_minimizable: !floating,
            window_background: if floating {
                WindowBackgroundAppearance::Transparent
            } else {
                WindowBackgroundAppearance::Opaque
            },
            window_min_size: (!floating).then(|| size(px(640.), px(480.))),
            app_id: Some("pivon".into()),
            ..Default::default()
        }
    }

    /// Run `f` on a later run-loop pass (see the subscription in `new`).
    fn later(&mut self, cx: &mut Context<Self>, f: fn(&mut Self, &mut Context<Self>)) {
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, f);
        })
        .detach();
    }

    /// Show the current surface: reshape the island in place, or open the
    /// window for it.
    fn present(&mut self, cx: &mut Context<Self>) {
        let mode = self.state.read(cx).mode;
        self.generation += 1;
        let floating = is_floating(mode);
        native::set_dock_icon(!floating);
        if let (Some(from), Some(window)) = (self.presented, self.window) {
            if floating && is_floating(from) && native::SUPPORTED {
                self.presented = Some(mode);
                let _ = window.update(cx, |_, window, _| native::set_on_top(window, true));
                self.focus(window.into(), cx);
                self.reshape(Shape::for_mode(mode), cx);
                return;
            }
        }
        if self.presented == Some(mode) && self.window.is_some() {
            if let Some(window) = self.window {
                let _ = window.update(cx, |_, window, _| window.refresh());
                self.focus(window.into(), cx);
            }
            return;
        }
        let state = self.state.clone();
        let root = self
            .root
            .get_or_insert_with(|| cx.new(|cx| Root::new(state, cx)))
            .clone();
        let options = self.options(mode, cx);
        let bounds = match options.window_bounds {
            Some(WindowBounds::Windowed(bounds)) => bounds,
            _ => Bounds::default(),
        };
        let shape = Shape::for_mode(mode);
        let (edge, _) = self.edge(cx);
        let present_screen = if floating {
            self.screen(cx)
        } else {
            Self::primary_screen(cx)
        };
        let inset = px(placement::card_inset_top(edge, &present_screen));
        let previous = self.window.take();
        if !floating {
            cx.activate(true);
        }
        match cx.open_window(options, |window, cx| {
            cx.set_global(Theme::for_surface(floating, window.appearance()));
            root.update(cx, |root, cx| {
                root.island = Island::new(edge, shape, bounds.size).inset(inset);
                root.attach(window, cx)
            });
            root.clone()
        }) {
            Ok(handle) => {
                if floating && native::SUPPORTED {
                    let _ = handle.update(cx, |root, window, cx| {
                        native::make_island(window);
                        native::set_frame(window, bounds);
                        root.focus_primary(window, cx);
                    });
                }
                self.window = Some(handle);
                self.presented = Some(mode);
                self.shape = shape;
                self.placed = floating.then(|| self.edge(cx));
                self.focus(handle.into(), cx);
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

impl Shell {
    /// Bring Pivon forward and give the window keyboard focus once macOS
    /// counts Pivon as the active app. Never earlier: GPUI 0.2 answers a
    /// window becoming key while the app is inactive by resigning it from
    /// inside the lock it holds, which re-enters that lock and freezes the
    /// app. `activate_window` sends the request from a later task, racing the
    /// activation, so opening or growing a window froze Pivon now and then.
    /// If Pivon never becomes active the window stays shown and a click
    /// focuses it.
    fn focus(&self, handle: AnyWindowHandle, cx: &mut Context<Self>) {
        let generation = self.generation;
        cx.activate(true);
        cx.spawn(async move |this, cx| {
            for _ in 0..40 {
                let still_valid = this
                    .read_with(cx, |shell, _| {
                        shell.generation == generation && !shell.shape.is_rest()
                    })
                    .unwrap_or(false);
                if !still_valid {
                    return;
                }
                let done = handle
                    .update(cx, |_, window, _| native::focus_window(window))
                    .unwrap_or(true);
                if done {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
            }
        })
        .detach();
    }
}

fn is_floating(mode: Mode) -> bool {
    matches!(mode, Mode::InputBar | Mode::Working)
}

/// The island's life: reshaping, resting, waking and being dragged to an edge.
impl Shell {
    /// Grow or retract the island to `to` on its edge. The content switches
    /// at once (laid out at its final size, anchored to the edge) and the
    /// shape grows to reveal it or retracts around it.
    fn reshape(&mut self, to: Shape, cx: &mut Context<Self>) {
        let Some(handle) = self.window else {
            return;
        };
        let target = self.island_bounds(to, cx);
        let (edge, along) = self.edge(cx);
        self.placed = Some((edge, along));
        let screen = self.screen(cx);
        let inset = px(placement::card_inset_top(edge, &screen));
        let curve = if self.shape.grows_to(to) {
            Curve::Grow
        } else {
            Curve::Retract
        };
        self.shape = to;
        let _ = handle.update(cx, |root, window, cx| {
            root.island = Island::new(edge, to, target.size).inset(inset);
            if to.is_rest() {
                root.show_thinking_menu = false;
                root.show_model_menu = false;
                root.show_context = false;
            } else {
                root.focus_primary(window, cx);
            }
            cx.notify();
            native::animate_frame(window, target, curve);
        });
    }

    fn can_rest(&self, cx: &App) -> bool {
        native::SUPPORTED && self.state.read(cx).config.edge_handle_enabled
    }

    fn rest(&mut self, cx: &mut Context<Self>) {
        let shape = crate::views::island::rest_shape(self.state.read(cx), cx);
        self.generation += 1;
        self.reshape(shape, cx);
    }

    /// Grow from rest back to the current surface.
    fn wake(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.window else {
            return;
        };
        if !self.shape.is_rest() {
            return;
        }
        // A pill naming a pending approval grows onto that approval's card,
        // even when it belongs to a background conversation. This is a
        // floating-surface path only: in Settings or Docked, waking never
        // navigates; those surfaces show the request in their own strip.
        let approval = {
            let state = self.state.read(cx);
            AppState::pending_approval_target(&state.streams).map(|(session_id, request_id)| {
                (
                    session_id.clone(),
                    request_id,
                    session_id == state.active_session,
                    state.mode,
                )
            })
        };
        if let Some((session_id, _request_id, is_active, mode)) = approval {
            if AppState::approval_arrival_selects_session(mode) {
                if !is_active {
                    self.state
                        .update(cx, |s, cx| s.select_session(session_id, cx));
                }
                if mode == Mode::InputBar {
                    self.state.update(cx, |s, cx| s.set_mode(Mode::Working, cx));
                    return;
                }
            }
        }
        let mode = self.state.read(cx).mode;
        self.generation += 1;
        let _ = handle.update(cx, |_, window, _| native::set_on_top(window, true));
        self.focus(handle.into(), cx);
        self.reshape(Shape::for_mode(mode), cx);
    }

    /// Every poll: keep the resting pill's label in step with what is
    /// happening, and open the island by itself for an approval (the only
    /// thing allowed to do that).
    fn island_upkeep(&mut self, cx: &mut Context<Self>) {
        if self.dragging {
            return;
        }
        // An approval in ANY session, not just the displayed one: the pill
        // already says "Needs you" for it, so opening must land on its card.
        // Navigation is decided by mode first: only the floating surfaces
        // may select the pending session. Settings and Docked stay put
        // (focus, session and unsaved edits are the user's); their own
        // persistent strip shows the request, so there is no toast either.
        let approval = {
            let state = self.state.read(cx);
            AppState::pending_approval_target(&state.streams).map(|(session_id, request_id)| {
                (
                    session_id.clone(),
                    request_id,
                    session_id == state.active_session,
                    state.mode,
                )
            })
        };
        if let Some((session_id, request_id, is_active, mode)) = approval {
            let pair = (session_id.clone(), request_id);
            if self.opened_for.as_ref() != Some(&pair) {
                self.opened_for = Some(pair);
                if AppState::approval_arrival_selects_session(mode) {
                    if !is_active {
                        self.state
                            .update(cx, |s, cx| s.select_session(session_id, cx));
                    }
                    if mode != Mode::Working {
                        self.state.update(cx, |s, cx| s.set_mode(Mode::Working, cx));
                    } else if self.shape.is_rest() {
                        self.wake(cx);
                    }
                }
                return;
            }
        }
        if !self.presented.is_some_and(is_floating) {
            return;
        }
        let state = self.state.read(cx);
        let edge = (
            Edge::from_config(&state.config.latch_position),
            state.config.island_along,
        );
        if self.placed.is_some_and(|placed| placed != edge) {
            self.reshape(self.shape, cx);
            return;
        }
        // The card hugs its content: the draft's rows, and the model list
        // when it is open. The view measures it on every paint.
        if let (Shape::Card { content }, Some(root)) = (self.shape, &self.root) {
            let measured = root.read(cx).card_content_height.get();
            if measured > 0.0 {
                let wanted = measured.ceil().min(f32::from(u16::MAX)) as u16;
                if wanted != content {
                    self.reshape(Shape::Card { content: wanted }, cx);
                    return;
                }
            }
        }
        // The resting pill follows its label (Thinking, Answering, a tool).
        // The label measurement only runs while resting; the edge and card
        // height updates above run on every tick regardless.
        if self.shape.is_rest() {
            let rest_shape = crate::views::island::rest_shape(state, cx);
            if self.shape != rest_shape {
                self.reshape(rest_shape, cx);
            }
        }
    }

    fn window_active(&mut self, active: bool, cx: &mut Context<Self>) {
        let Some(handle) = self.window else {
            return;
        };
        if !self.presented.is_some_and(is_floating) {
            return;
        }
        if active {
            let _ = handle.update(cx, |_, window, _| native::set_on_top(window, true));
            return;
        }
        // Wait out Pivon's own window changes (a surface switch, a dialog)
        // and act only if focus really went to another app.
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let _ = this.update(cx, |shell, cx| {
                let still_inactive = handle
                    .update(cx, |_, window, _| !window.is_window_active())
                    .unwrap_or(false);
                let state = shell.state.read(cx);
                let busy = state.modal.is_some() || !is_floating(state.mode);
                if shell.generation != generation
                    || shell.shape.is_rest()
                    || shell.dragging
                    || !still_inactive
                    || busy
                {
                    return;
                }
                if shell.can_rest(cx) {
                    shell.rest(cx);
                } else {
                    let _ = handle.update(cx, |_, window, _| native::set_on_top(window, false));
                }
            });
        })
        .detach();
    }

    /// Track a press on the island's drag area. Past a few points of travel
    /// the island lifts free of its edge and follows the mouse; on release it
    /// merges with the nearest edge (never the bottom), which is saved.
    fn start_drag(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.window else {
            return;
        };
        if self.dragging || !native::SUPPORTED {
            return;
        }
        let Some(start) = native::mouse_location() else {
            return;
        };
        let Ok(frame) = handle.update(cx, |_, window, _| window.bounds()) else {
            return;
        };
        self.dragging = true;
        let offset = start - frame.origin;
        cx.spawn(async move |this, cx| {
            let mut moved = false;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
                let mouse = native::mouse_location().unwrap_or(start);
                if !native::left_button_down() {
                    let _ = this.update(cx, |shell, cx| shell.end_drag(moved, cx));
                    return;
                }
                let travel = mouse - start;
                if !moved && f32::from(travel.x).hypot(f32::from(travel.y)) < 4.0 {
                    continue;
                }
                let lifted = !moved;
                moved = true;
                let alive = handle
                    .update(cx, |root, window, cx| {
                        if lifted {
                            root.island.lifted = true;
                            root.island.dragged = true;
                            root.show_thinking_menu = false;
                            root.show_model_menu = false;
                            root.show_context = false;
                            cx.notify();
                        }
                        native::set_frame(window, Bounds::new(mouse - offset, frame.size));
                    })
                    .is_ok();
                if !alive {
                    let _ = this.update(cx, |shell, _| shell.dragging = false);
                    return;
                }
            }
        })
        .detach();
    }

    fn end_drag(&mut self, moved: bool, cx: &mut Context<Self>) {
        self.dragging = false;
        let Some(handle) = self.window else {
            return;
        };
        if !moved {
            return;
        }
        let Ok(frame) = handle.update(cx, |_, window, _| window.bounds()) else {
            return;
        };
        // The display the frame was released on (by centre, then greatest
        // overlap, then primary) is retained in memory for later
        // reshapes; only edge/along are persisted, as before.
        let displays = Self::display_snapshot(cx);
        if let Some(primary) = Self::primary_display_id(cx, &displays) {
            self.display_id = placement::released_display(frame, &displays, primary)
                .or_else(|| displays.first().map(|d| d.0));
        }
        let screen = self.screen(cx);
        let (edge, along) = placement::nearest_edge(frame.center(), &screen);
        self.state.update(cx, |s, cx| {
            s.update_quick_config(
                |c| {
                    c.latch_position = edge.as_config().into();
                    c.island_along = along;
                },
                cx,
            )
        });
        let shape = self.shape;
        self.placed = Some((edge, along));
        let target = placement::island_bounds(shape, edge, along, &screen);
        let inset = px(placement::card_inset_top(edge, &screen));
        let _ = handle.update(cx, |root, window, cx| {
            root.island = Island::new(edge, shape, target.size).inset(inset);
            root.island.dragged = true;
            cx.notify();
            native::animate_frame(window, target, Curve::Grow);
        });
        // The release also ends a click on whatever was pressed; let it pass
        // unanswered, then accept clicks again.
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _ = handle.update(cx, |root, _, cx| {
                root.island.dragged = false;
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summon_probe_is_immediate_then_at_most_once_per_500ms() {
        let mut gate = SummonProbeGate::new();
        let mut probes = Vec::new();
        for tick in (0..=1_800).step_by(120) {
            if gate.take_if_due(Duration::from_millis(tick)) {
                probes.push(tick);
            }
        }
        assert_eq!(probes.first(), Some(&0));
        assert!(probes.windows(2).all(|pair| pair[1] - pair[0] >= 500));
        // 16 ticks at 120 ms, but only the bounded probes occur.
        assert_eq!(probes, vec![0, 600, 1_200, 1_800]);
    }

    #[test]
    fn summon_probe_delivers_one_consumed_request() {
        // Simulated request file: a probe consumes it once, as remove_file
        // does in instance::take_summon_request.
        let mut pending = false;
        let mut gate = SummonProbeGate::new();
        let mut delivered = 0;
        for tick in (0..=1_200).step_by(120) {
            if tick == 240 {
                pending = true;
            }
            if gate.take_if_due(Duration::from_millis(tick)) && pending {
                pending = false;
                delivered += 1;
            }
        }
        assert_eq!(delivered, 1);
        assert!(!pending);
    }
}
