//! Notification-area icon with Show and Quit.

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

    /// Pivon's "Orbital Pivot" brand mark: open orbital ring with rounded caps,
    /// 4-point central pivot star, and upper-right satellite dot.
    ///
    /// On macOS, rendered as a 4x4 supersampled 44x44 (@2x Retina, 22pt) monochrome
    /// template image so AppKit tints it cleanly for both light and dark menu bars.
    /// Elsewhere, rendered on a dark obsidian badge with a cobalt satellite accent.
    fn icon() -> tray_icon::Icon {
        let template = cfg!(target_os = "macos");
        let n: u32 = if template { 44 } else { 32 };
        let half = n as f32 / 2.0;
        // Leave comfortable menu-bar optical breathing room on macOS (~18pt glyph in 22pt box).
        let scale = if template {
            n as f32 * 0.40
        } else {
            n as f32 * 0.46
        };
        let aa = 1.25 / scale;

        let ring_r = 0.78f32;
        let ring_half_w = if template { 0.095f32 } else { 0.09f32 };
        let gap_center = (-32.0f32).to_radians();
        let gap_half = 33.0f32.to_radians();
        let cap1 = (
            ring_r * (gap_center - gap_half).cos(),
            ring_r * (gap_center - gap_half).sin(),
        );
        let cap2 = (
            ring_r * (gap_center + gap_half).cos(),
            ring_r * (gap_center + gap_half).sin(),
        );
        let sat = (ring_r * gap_center.cos(), ring_r * gap_center.sin());
        let sat_r = 0.135f32;
        let star_r = 0.43f32;
        let star_p = 0.64f32;

        let mut rgba = Vec::with_capacity((n * n * 4) as usize);
        for y in 0..n {
            let ny = (y as f32 + 0.5 - half) / scale;
            for x in 0..n {
                let nx = (x as f32 + 0.5 - half) / scale;
                let dist_c = nx.hypot(ny);

                // Open orbital ring with rounded caps
                let ang = ny.atan2(nx);
                let da = (ang - gap_center).sin().atan2((ang - gap_center).cos());
                let ring_d = if da.abs() >= gap_half {
                    (dist_c - ring_r).abs() - ring_half_w
                } else {
                    (nx - cap1.0)
                        .hypot(ny - cap1.1)
                        .min((nx - cap2.0).hypot(ny - cap2.1))
                        - ring_half_w
                };
                let ring_a = 1.0 - smoothstep(-aa, aa, ring_d);

                // 4-point central pivot star
                let (ax, ay) = (nx.abs(), ny.abs());
                let star_val = (ax.powf(star_p) + ay.powf(star_p)).powf(1.0 / star_p);
                let star_d = (star_val - star_r) * 0.58;
                let star_a = 1.0 - smoothstep(-aa, aa, star_d);

                // Upper-right satellite dot
                let sat_d = (nx - sat.0).hypot(ny - sat.1) - sat_r;
                let dot_a = 1.0 - smoothstep(-aa, aa, sat_d);

                let pixel = if template {
                    let a = ring_a.max(star_a).max(dot_a);
                    [0, 0, 0, (a * 255.0).round() as u8]
                } else {
                    let bg_a = 1.0 - smoothstep(1.0 - aa, 1.0 + aa, dist_c);
                    if bg_a <= 0.0 {
                        [0, 0, 0, 0]
                    } else {
                        let fg_white = ring_a.max(star_a);
                        let mut r = 14.0f32 + (246.0 - 14.0) * fg_white;
                        let mut g = 16.0f32 + (249.0 - 16.0) * fg_white;
                        let mut b = 22.0f32 + (255.0 - 22.0) * fg_white;
                        r += (87.0 - r) * dot_a;
                        g += (168.0 - g) * dot_a;
                        b += (255.0 - b) * dot_a;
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
