//! Notification-area icon with Show and Quit.

// Linux has no tray icon yet, so nothing sends these there.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub enum TrayAction {
    Show,
    Quit,
}

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use super::TrayAction;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    pub struct Tray {
        _icon: TrayIcon,
        show: MenuItem,
        quit: MenuItem,
    }

    fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
        let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
        let qx = px.abs() - bx + r;
        let qy = py.abs() - by + r;
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
    }

    /// Signed distance to a closed polygon.
    fn sd_polygon(px: f32, py: f32, points: &[(f32, f32)]) -> f32 {
        let mut dist = f32::MAX;
        let mut inside = false;
        let mut prev = points[points.len() - 1];
        for &cur in points {
            let (ex, ey) = (prev.0 - cur.0, prev.1 - cur.1);
            let (wx, wy) = (px - cur.0, py - cur.1);
            let t = ((wx * ex + wy * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
            dist = dist.min((wx - ex * t).hypot(wy - ey * t));
            if (cur.1 > py) != (prev.1 > py) && wx < ex * wy / ey {
                inside = !inside;
            }
            prev = cur;
        }
        if inside {
            -dist
        } else {
            dist
        }
    }

    /// Signed distances to Pivon's "V shadow" mark on a 1024 grid centred on (0, 0):
    /// the pawn, and the V behind it whose arms end as a queen's crown.
    fn sd_mark(x: f32, y: f32) -> (f32, f32) {
        // The mark is symmetric, so only its right half is described.
        let x = x.abs();

        // Pawn, in units where its base stands on y = 0.
        const PAWN: f32 = 1.22;
        let (px, py) = (x / PAWN, (y - 438.0) / PAWN);
        const BODY: [(f32, f32); 9] = [
            (-40.0, -309.0),
            (50.0, -309.0),
            (50.0, -265.0),
            (56.6, -202.6),
            (72.0, -149.0),
            (97.2, -106.9),
            (134.0, -76.0),
            (134.0, -20.0),
            (-40.0, -20.0),
        ];
        let head = px.hypot(py + 388.0) - 98.0;
        let collar = sd_rounded_box(px, py + 287.0, 86.0, 22.0, 10.0);
        let foot = sd_rounded_box(px, py + 24.0, 164.0, 24.0, 12.0);
        let pawn = head.min(collar).min(foot).min(sd_polygon(px, py, &BODY)) * PAWN;

        // Right arm of the V, grown by 17 units for soft corners, plus two crown balls.
        const ARM: f32 = 1.12;
        let (ax, ay) = (x / ARM, y / ARM + 11.7);
        const SIDE: [(f32, f32); 7] = [
            (-40.0, 138.0),
            (0.0, 138.0),
            (184.0, -314.0),
            (254.0, -160.0),
            (372.0, -232.0),
            (80.0, 350.0),
            (-40.0, 350.0),
        ];
        let arm = sd_polygon(ax, ay, &SIDE) - 17.0;
        let balls = (ax - 376.0)
            .hypot(ay + 246.0)
            .min((ax - 186.0).hypot(ay + 328.0))
            - 46.0;
        (pawn, arm.min(balls) * ARM)
    }

    /// Tray image of the "V shadow" mark.
    ///
    /// On macOS, a 44x44 (@2x Retina, 22pt) monochrome template image that AppKit
    /// tints for light and dark menu bars, with a clear gap between the pawn and
    /// its shadow. Elsewhere, an ivory pawn and dark red shadow on a terracotta badge.
    fn icon() -> tray_icon::Icon {
        let template = cfg!(target_os = "macos");
        let n: u32 = if template { 44 } else { 32 };
        let half = n as f32 / 2.0;
        // Grid units per pixel. The badge leaves room for its rounded corners.
        let unit = if template { 1024.0 } else { 1200.0 } / n as f32;
        let coverage = |d: f32| 1.0 - smoothstep(-0.6 * unit, 0.6 * unit, d);

        let mut rgba = Vec::with_capacity((n * n * 4) as usize);
        for y in 0..n {
            let py = y as f32 + 0.5 - half;
            for x in 0..n {
                let px = x as f32 + 0.5 - half;
                let (pawn_d, shadow_d) = sd_mark(px * unit, py * unit);
                let pawn = coverage(pawn_d);
                let shadow = coverage(shadow_d);

                let pixel = if template {
                    const GAP: f32 = 45.0;
                    let a = pawn.max(shadow.min(1.0 - coverage(pawn_d - GAP)));
                    [0, 0, 0, (a * 255.0).round() as u8]
                } else {
                    let badge = sd_rounded_box(px, py, half, half, half * 0.5);
                    let a = 1.0 - smoothstep(-0.6, 0.6, badge);
                    let mix = |bg: f32, dark: f32, ivory: f32| {
                        let c = bg + (dark - bg) * shadow;
                        (c + (ivory - c) * pawn).round() as u8
                    };
                    [
                        mix(217.0, 124.0, 255.0),
                        mix(72.0, 26.0, 244.0),
                        mix(43.0, 23.0, 226.0),
                        (a * 255.0).round() as u8,
                    ]
                };
                rgba.extend_from_slice(&pixel);
            }
        }
        tray_icon::Icon::from_rgba(rgba, n, n).expect("valid icon")
    }

    impl Tray {
        pub fn new() -> Option<Self> {
            let menu = Menu::new();
            let show = MenuItem::new("Show Pivon", true, None);
            let quit = MenuItem::new("Quit", true, None);
            menu.append_items(&[&show, &quit]).ok()?;
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("Pivon")
                .with_icon(icon())
                // macOS tints template images to match the menu bar.
                .with_icon_as_template(cfg!(target_os = "macos"))
                .build()
                .ok()?;
            Some(Self {
                _icon: icon,
                show,
                quit,
            })
        }

        pub fn poll(&self) -> Option<TrayAction> {
            let mut action = None;
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id == *self.show.id() {
                    action = Some(TrayAction::Show);
                } else if event.id == *self.quit.id() {
                    return Some(TrayAction::Quit);
                }
            }
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    if cfg!(windows) {
                        action = Some(TrayAction::Show);
                    }
                }
            }
            action
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::TrayAction;
    pub struct Tray;
    impl Tray {
        pub fn new() -> Option<Self> {
            None
        }
        pub fn poll(&self) -> Option<TrayAction> {
            None
        }
    }
}

pub use imp::Tray;
