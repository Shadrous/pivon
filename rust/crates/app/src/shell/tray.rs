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

    /// The logo: a disc with the latch notch. On macOS a menu-bar template
    /// (black ring and notch on transparent, 18 pt at 2x) so the system
    /// draws it like every other menu-bar icon; elsewhere the colored disc.
    fn icon() -> tray_icon::Icon {
        let template = cfg!(target_os = "macos");
        let n: u32 = if template { 36 } else { 32 };
        let c = (n as f32 - 1.0) / 2.0;
        let outer = n as f32 / 2.0 - if template { 3.0 } else { 1.0 };
        let mut rgba = Vec::with_capacity((n * n * 4) as usize);
        for y in 0..n {
            for x in 0..n {
                let (dx, dy) = (x as f32 - c, y as f32 - c);
                let d = (dx * dx + dy * dy).sqrt();
                // Notch: a bar from the center to the right edge.
                let notch = dx > 0.0 && dy.abs() < n as f32 / 14.0 && d <= outer;
                let pixel = if template {
                    let ring = d <= outer && d >= outer - n as f32 / 9.0;
                    if ring || notch {
                        [0, 0, 0, 0xff]
                    } else {
                        [0, 0, 0, 0]
                    }
                } else if d > outer {
                    [0, 0, 0, 0]
                } else if dx > 4.0 && dy.abs() < 3.0 {
                    [0xb0, 0x5c, 0x00, 0xff]
                } else {
                    [0x25, 0x56, 0xd1, 0xff]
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
