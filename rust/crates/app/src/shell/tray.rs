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

    /// A 32px accent disc with the latch-orange notch from the logo.
    fn icon() -> tray_icon::Icon {
        const N: u32 = 32;
        let mut rgba = Vec::with_capacity((N * N * 4) as usize);
        for y in 0..N {
            for x in 0..N {
                let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
                let d = (dx * dx + dy * dy).sqrt();
                let pixel = if d > 15.0 {
                    [0, 0, 0, 0]
                } else if dx > 4.0 && dy.abs() < 3.0 {
                    [0xb0, 0x5c, 0x00, 0xff]
                } else {
                    [0x25, 0x56, 0xd1, 0xff]
                };
                rgba.extend_from_slice(&pixel);
            }
        }
        tray_icon::Icon::from_rgba(rgba, N, N).expect("valid icon")
    }

    impl Tray {
        pub fn new() -> Option<Self> {
            let menu = Menu::new();
            let show = MenuItem::new("Show Piertanova", true, None);
            let quit = MenuItem::new("Quit", true, None);
            menu.append_items(&[&show, &quit]).ok()?;
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("Piertanova")
                .with_icon(icon())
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
