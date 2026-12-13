//! Notification-area icon with Show and Quit.

// Linux stub constructs no actions; variants used on macOS/Windows.
#[allow(dead_code)]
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

    /// Pivon's "Pivoted P" monogram: vertical stem + detached pivoted D-bowl.
    ///
    /// On macOS, rendered as a smooth SDF 44x44 (@2x Retina, 22pt) monochrome
    /// template image so AppKit tints it cleanly for both light and dark menu bars.
    /// Elsewhere, rendered on a matte obsidian badge with warm ivory stem and
    /// terracotta-copper pivoted bowl.
    fn icon() -> tray_icon::Icon {
        let template = cfg!(target_os = "macos");
        let n: u32 = if template { 44 } else { 32 };
        let half = n as f32 / 2.0;
        let scale = if template {
            n as f32 * 0.52
        } else {
            n as f32 * 0.46
        };
        let aa = 1.25 / scale;

        let bowl_cy = -0.22f32;
        let bowl_r_outer = 0.34f32;
        let bowl_r_inner = 0.145f32;
        let bowl_cx = 0.12f32;
        let bowl_left = -0.13f32;

        let mut rgba = Vec::with_capacity((n * n * 4) as usize);
        for y in 0..n {
            let ny = (y as f32 + 0.5 - half) / scale;
            for x in 0..n {
                let nx = (x as f32 + 0.5 - half) / scale;
                let mark_scale = if template { 1.0 } else { 0.72 };
                let mx = nx / mark_scale;
                let my = ny / mark_scale;
                let aa_m = aa / mark_scale;

                let stem_d = sd_rounded_box(mx - (-0.34), my, 0.12, 0.56, 0.075);

                let dy = my - bowl_cy;
                let d_outer = if mx >= bowl_cx {
                    (mx - bowl_cx).hypot(dy) - bowl_r_outer
                } else {
                    let half_w = (bowl_cx - bowl_left) * 0.5;
                    let mid_x = (bowl_cx + bowl_left) * 0.5;
                    sd_rounded_box(mx - mid_x, dy, half_w + 0.08, bowl_r_outer, 0.065)
                        .max(bowl_left - mx)
                };
                let d_inner = if mx >= bowl_cx {
                    (mx - bowl_cx).hypot(dy) - bowl_r_inner
                } else {
                    dy.abs() - bowl_r_inner
                };
                let bowl_d = if mx < bowl_left + 0.06 {
                    let tip_top = sd_rounded_box(
                        mx - (bowl_left + 0.06),
                        my - (-0.4625),
                        0.06,
                        0.0975,
                        0.055,
                    );
                    let tip_bot =
                        sd_rounded_box(mx - (bowl_left + 0.06), my - 0.0225, 0.06, 0.0975, 0.055);
                    tip_top.min(tip_bot)
                } else {
                    d_outer.max(-d_inner)
                };

                let stem_a = 1.0 - smoothstep(-aa_m, aa_m, stem_d);
                let bowl_a = 1.0 - smoothstep(-aa_m, aa_m, bowl_d);

                let pixel = if template {
                    let a = stem_a.max(bowl_a);
                    [0, 0, 0, (a * 255.0).round() as u8]
                } else {
                    let dist_c = nx.hypot(ny);
                    let bg_a = 1.0 - smoothstep(1.0 - aa, 1.0 + aa, dist_c);
                    if bg_a <= 0.0 {
                        [0, 0, 0, 0]
                    } else {
                        let mut r = 18.0f32 + (242.0 - 18.0) * stem_a;
                        let mut g = 18.0f32 + (240.0 - 18.0) * stem_a;
                        let mut b = 21.0f32 + (236.0 - 21.0) * stem_a;
                        r += (234.0 - r) * bowl_a;
                        g += (128.0 - g) * bowl_a;
                        b += (64.0 - b) * bowl_a;
                        [
                            r.round() as u8,
                            g.round() as u8,
                            b.round() as u8,
                            (bg_a * 255.0).round() as u8,
                        ]
                    }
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
