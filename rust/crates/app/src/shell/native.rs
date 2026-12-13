//! Native window control. GPUI 0.2 can resize a window but not move it, so on
//! macOS the shell drives the NSWindow directly (frames animate through Core
//! Animation; GPUI follows along through its move and resize callbacks).
//! Other platforms report `false` and the shell reopens the window instead.

use gpui::{Bounds, Pixels, Window};

/// How a frame change moves: growing springs past the target and settles
/// (Bead's grow spring, about 3% overshoot); retracting lands fast with no
/// bounce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    Grow,
    Retract,
}

impl Curve {
    // Only the macOS imp below calls this; on other platforms the stub
    // animate_frame ignores the curve.
    #[cfg(target_os = "macos")]
    pub fn seconds(self) -> f64 {
        match self {
            Curve::Grow => 0.5,
            Curve::Retract => 0.34,
        }
    }
}

/// Animate `window` to `bounds` (GPUI's top-left screen coordinates).
/// Returns false when this platform cannot move windows.
pub fn animate_frame(window: &Window, bounds: Bounds<Pixels>, curve: Curve) -> bool {
    imp::animate_frame(window, bounds, Some(curve))
}

/// Move and resize `window` at once, without animating.
pub fn set_frame(window: &Window, bounds: Bounds<Pixels>) -> bool {
    imp::animate_frame(window, bounds, None)
}

/// Turn a pop-up window into the island: no title bar outline, rounded
/// corners or shadow of its own (the island draws its shape), and free to sit
/// over the menu bar.
pub fn make_island(window: &Window) {
    imp::make_island(window)
}

/// The mouse position in GPUI's top-left screen coordinates.
pub fn mouse_location() -> Option<gpui::Point<Pixels>> {
    imp::mouse_location()
}

/// Whether the left mouse button is held down right now, wherever the mouse is.
pub fn left_button_down() -> bool {
    imp::left_button_down()
}

/// Size of the camera housing at the top of `display`, when it has one.
pub fn notch(display: Bounds<Pixels>) -> Option<gpui::Size<Pixels>> {
    imp::notch(display)
}

/// The part of `display` (GPUI's top-left coordinates) that windows may use:
/// on macOS the screen's visible frame, which leaves out the menu bar and the
/// Dock wherever it sits and however large it is. `None` where unknown.
pub fn visible_area(display: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    imp::visible_area(display)
}

/// Give keyboard focus back to the app used before Pivon.
pub fn deactivate_app() {
    imp::deactivate_app()
}

/// Make the window key and bring it forward if Pivon is the active app;
/// otherwise only bring it forward. Returns whether it was made key. The
/// activity check and the key change happen in one call, so the app cannot
/// turn inactive in between (see `Shell::focus`).
pub fn focus_window(window: &Window) -> bool {
    imp::focus_window(window)
}

/// Show or hide the app's Dock icon (macOS activation policy). Floating
/// surfaces behave like a menu-bar utility; full windows like a regular app.
pub fn set_dock_icon(visible: bool) {
    imp::set_dock_icon(visible)
}

/// Move the window with the mouse from the current mouse-down (GPUI's
/// `start_window_move` does nothing on macOS).
pub fn begin_drag(window: &Window) {
    imp::begin_drag(window)
}

/// Keep a floating window above other apps' windows, or let it drop behind
/// them like a normal window.
pub fn set_on_top(window: &Window, on_top: bool) {
    imp::set_on_top(window, on_top)
}

/// Whether windows can be moved and animated here.
pub const SUPPORTED: bool = cfg!(target_os = "macos");

#[cfg(target_os = "macos")]
// objc 0.2's macros test `feature = "cargo-clippy"`, unknown to this crate.
#[allow(unexpected_cfgs)]
mod imp {
    use gpui::{Bounds, Pixels, Window};
    use objc::runtime::{Object, Sel, BOOL, YES};
    use objc::{class, msg_send, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NSPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NSSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NSRect {
        origin: NSPoint,
        size: NSSize,
    }

    unsafe impl objc::Encode for NSPoint {
        fn encode() -> objc::Encoding {
            let encoding = format!(
                "{{CGPoint={}{}}}",
                f64::encode().as_str(),
                f64::encode().as_str()
            );
            unsafe { objc::Encoding::from_str(&encoding) }
        }
    }

    unsafe impl objc::Encode for NSRect {
        fn encode() -> objc::Encoding {
            let encoding = format!(
                "{{CGRect={{CGPoint={}{}}}{{CGSize={}{}}}}}",
                f64::encode().as_str(),
                f64::encode().as_str(),
                f64::encode().as_str(),
                f64::encode().as_str()
            );
            unsafe { objc::Encoding::from_str(&encoding) }
        }
    }

    pub fn deactivate_app() {
        unsafe {
            let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
            let _: () = msg_send![app, deactivate];
        }
    }

    fn app_is_active() -> bool {
        unsafe {
            let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
            let active: BOOL = msg_send![app, isActive];
            active == objc::runtime::YES
        }
    }

    pub fn set_dock_icon(visible: bool) {
        // NSApplicationActivationPolicyRegular = 0, Accessory = 1.
        let policy: isize = if visible { 0 } else { 1 };
        unsafe {
            let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
            let _: BOOL = msg_send![app, setActivationPolicy: policy];
        }
    }

    fn primary_height() -> Option<f64> {
        unsafe {
            let screens: *mut Object = msg_send![class!(NSScreen), screens];
            let count: usize = msg_send![screens, count];
            if count == 0 {
                return None;
            }
            let primary: *mut Object = msg_send![screens, objectAtIndex: 0usize];
            let frame: NSRect = msg_send![primary, frame];
            Some(frame.size.height)
        }
    }

    /// AppKit rects grow up from the primary screen's bottom-left; GPUI's
    /// grow down from its top-left.
    fn flip(r: NSRect, primary_height: f64) -> Bounds<Pixels> {
        use gpui::{point, px, size};
        Bounds::new(
            point(
                px(r.origin.x as f32),
                px((primary_height - r.origin.y - r.size.height) as f32),
            ),
            size(px(r.size.width as f32), px(r.size.height as f32)),
        )
    }

    /// The NSScreen showing `display` (GPUI coordinates).
    fn screen_for(display: Bounds<Pixels>) -> Option<(*mut Object, f64)> {
        let primary_height = primary_height()?;
        unsafe {
            let screens: *mut Object = msg_send![class!(NSScreen), screens];
            let count: usize = msg_send![screens, count];
            for index in 0..count {
                let screen: *mut Object = msg_send![screens, objectAtIndex: index];
                let frame: NSRect = msg_send![screen, frame];
                let frame = flip(frame, primary_height);
                let close = |a: Pixels, b: Pixels| (f32::from(a) - f32::from(b)).abs() < 1.0;
                if close(frame.origin.x, display.origin.x)
                    && close(frame.origin.y, display.origin.y)
                    && close(frame.size.width, display.size.width)
                {
                    return Some((screen, primary_height));
                }
            }
        }
        None
    }

    pub fn visible_area(display: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        let (screen, primary_height) = screen_for(display)?;
        let visible: NSRect = unsafe { msg_send![screen, visibleFrame] };
        Some(flip(visible, primary_height))
    }

    pub fn notch(display: Bounds<Pixels>) -> Option<gpui::Size<Pixels>> {
        let (screen, _) = screen_for(display)?;
        unsafe {
            // macOS 12+: the menu bar areas left and right of the housing.
            let responds: BOOL = msg_send![screen, respondsToSelector: sel!(auxiliaryTopLeftArea)];
            if responds != YES {
                return None;
            }
            let frame: NSRect = msg_send![screen, frame];
            let left: NSRect = msg_send![screen, auxiliaryTopLeftArea];
            let right: NSRect = msg_send![screen, auxiliaryTopRightArea];
            if left.size.width <= 0.0 || right.size.width <= 0.0 {
                return None;
            }
            let width = frame.size.width - left.size.width - right.size.width;
            let height = left.size.height.max(right.size.height);
            (width > 0.0 && height > 0.0)
                .then(|| gpui::size(gpui::px(width as f32), gpui::px(height as f32)))
        }
    }

    pub fn mouse_location() -> Option<gpui::Point<Pixels>> {
        let primary_height = primary_height()?;
        let location: NSPoint = unsafe { msg_send![class!(NSEvent), mouseLocation] };
        Some(gpui::point(
            gpui::px(location.x as f32),
            gpui::px((primary_height - location.y) as f32),
        ))
    }

    pub fn left_button_down() -> bool {
        let buttons: usize = unsafe { msg_send![class!(NSEvent), pressedMouseButtons] };
        buttons & 1 == 1
    }

    pub fn make_island(window: &Window) {
        // Borderless (no title bar mask) non-activating panel. GPUI's panel
        // class can still become key, so the composer keeps typing focus.
        const NONACTIVATING_PANEL: usize = 1 << 7;
        const FULL_SIZE_CONTENT_VIEW: usize = 1 << 15;
        let Some(ns_window) = ns_window(window) else {
            return;
        };
        let Some(view) = ns_view(window) else {
            return;
        };
        unsafe {
            let _: () =
                msg_send![ns_window, setStyleMask: NONACTIVATING_PANEL | FULL_SIZE_CONTENT_VIEW];
            // A new style mask rebuilds the window frame and leaves the window
            // itself first responder, so keys would never reach GPUI's view.
            let _: BOOL = msg_send![ns_window, makeFirstResponder: view];
            let no: BOOL = objc::runtime::NO;
            let _: () = msg_send![ns_window, setHasShadow: no];
            let _: () = msg_send![ns_window, setMovable: no];
            // Panels hide when their app loses focus by default, which made
            // the island vanish instead of resting at its edge.
            let _: () = msg_send![ns_window, setHidesOnDeactivate: no];
        }
    }

    /// GPUI's own view, which takes keys and text input.
    fn ns_view(window: &Window) -> Option<*mut Object> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return None;
        };
        Some(appkit.ns_view.as_ptr() as *mut Object)
    }

    fn ns_window(window: &Window) -> Option<*mut Object> {
        let view = ns_view(window)?;
        let ns_window: *mut Object = unsafe { msg_send![view, window] };
        (!ns_window.is_null()).then_some(ns_window)
    }

    pub fn begin_drag(window: &Window) {
        let Some(ns_window) = ns_window(window) else {
            return;
        };
        unsafe {
            let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
            let event: *mut Object = msg_send![app, currentEvent];
            if !event.is_null() {
                let _: () = msg_send![ns_window, performWindowDragWithEvent: event];
            }
        }
    }

    pub fn focus_window(window: &Window) -> bool {
        let Some(ns_window) = ns_window(window) else {
            return true;
        };
        unsafe {
            if !app_is_active() {
                let _: () = msg_send![ns_window, orderFrontRegardless];
                return false;
            }
            let _: () = msg_send![ns_window, makeKeyAndOrderFront: std::ptr::null_mut::<Object>()];
        }
        true
    }

    pub fn set_on_top(window: &Window, on_top: bool) {
        // NSPopUpWindowLevel (what GPUI gives pop-ups) or NSNormalWindowLevel.
        let level: isize = if on_top { 101 } else { 0 };
        if let Some(ns_window) = ns_window(window) {
            unsafe {
                let _: () = msg_send![ns_window, setLevel: level];
            }
        }
    }

    pub fn animate_frame(
        window: &Window,
        bounds: Bounds<Pixels>,
        curve: Option<super::Curve>,
    ) -> bool {
        let Some(ns_window) = ns_window(window) else {
            return false;
        };
        let Some(primary_height) = primary_height() else {
            return false;
        };
        let x = f64::from(f32::from(bounds.origin.x));
        let y = f64::from(f32::from(bounds.origin.y));
        let width = f64::from(f32::from(bounds.size.width));
        let height = f64::from(f32::from(bounds.size.height));
        let frame = NSRect {
            origin: NSPoint {
                x,
                y: primary_height - (y + height),
            },
            size: NSSize { width, height },
        };
        let display: BOOL = YES;
        unsafe {
            let Some(curve) = curve else {
                let _: () = msg_send![ns_window, setFrame: frame display: display];
                return true;
            };
            let _: () = msg_send![class!(NSAnimationContext), beginGrouping];
            let context: *mut Object = msg_send![class!(NSAnimationContext), currentContext];
            let _: () = msg_send![context, setDuration: curve.seconds()];
            // Grow: past the target and back (y above 1). Retract: a quick,
            // soft landing with no bounce.
            let points = match curve {
                super::Curve::Grow => (0.3f32, 1.18f32, 0.42f32, 1.0f32),
                super::Curve::Retract => (0.25f32, 0.9f32, 0.3f32, 1.0f32),
            };
            // `functionWithControlPoints::::` has unnamed parts, which
            // `msg_send!` cannot spell, so send it by selector.
            let timing: Result<*mut Object, _> = objc::Message::send_message(
                class!(CAMediaTimingFunction),
                Sel::register("functionWithControlPoints::::"),
                points,
            );
            if let Ok(timing) = timing {
                let _: () = msg_send![context, setTimingFunction: timing];
            }
            let animator: *mut Object = msg_send![ns_window, animator];
            let _: () = msg_send![animator, setFrame: frame display: display];
            let _: () = msg_send![class!(NSAnimationContext), endGrouping];
        }
        true
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use gpui::{Bounds, Pixels, Window};

    pub fn animate_frame(_: &Window, _: Bounds<Pixels>, _: Option<super::Curve>) -> bool {
        false
    }

    pub fn visible_area(_: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        None
    }

    pub fn notch(_: Bounds<Pixels>) -> Option<gpui::Size<Pixels>> {
        None
    }

    pub fn mouse_location() -> Option<gpui::Point<Pixels>> {
        None
    }

    pub fn left_button_down() -> bool {
        false
    }

    pub fn make_island(_: &Window) {}

    pub fn deactivate_app() {}

    pub fn set_dock_icon(_: bool) {}

    pub fn begin_drag(window: &Window) {
        window.start_window_move();
    }

    pub fn set_on_top(_: &Window, _: bool) {}

    pub fn focus_window(window: &Window) -> bool {
        window.activate_window();
        true
    }
}
