//! Bead design tokens. The island is always black (`Theme::island`); the
//! history and settings windows follow the OS appearance.

use gpui::{px, rgb, rgba, App, Global, Hsla, Pixels, WindowAppearance};

/// The full token set; not every token is used by every surface.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub canvas: Hsla,
    pub surface: Hsla,
    pub surface_raised: Hsla,
    pub surface_sunken: Hsla,
    pub surface_hover: Hsla,
    pub stroke: Hsla,
    pub stroke_control: Hsla,
    pub ink: Hsla,
    pub ink_muted: Hsla,
    pub ink_disabled: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub on_accent: Hsla,
    pub accent_soft: Hsla,
    pub latch: Hsla,
    pub latch_soft: Hsla,
    pub on_latch: Hsla,
    pub success: Hsla,
    pub caution: Hsla,
    pub critical: Hsla,
    pub on_critical: Hsla,
    pub focus: Hsla,
    pub scrim: Hsla,
    /// Glossy material fill for floating bars.
    pub mat_glossy: Hsla,
    /// Matte material fill for app windows.
    pub mat_matte: Hsla,
    pub mat_opaque: Hsla,
}

impl Global for Theme {}

impl Theme {
    /// Bead, light. Windows following a light system appearance.
    pub fn light() -> Self {
        Self {
            dark: false,
            canvas: rgb(0xe9e9e5).into(),
            surface: rgb(0xfafaf8).into(),
            surface_raised: rgb(0xffffff).into(),
            surface_sunken: rgb(0xeeeeea).into(),
            surface_hover: rgb(0xe4e4df).into(),
            stroke: rgba(0x15151417).into(),
            stroke_control: rgb(0xa3a39e).into(),
            ink: rgb(0x151514).into(),
            ink_muted: rgb(0x5c5c57).into(),
            ink_disabled: rgb(0xa3a39e).into(),
            // Bead has no brand accent: the solid control is ink on fill.
            accent: rgb(0x151514).into(),
            accent_hover: rgb(0x2e2e2c).into(),
            on_accent: rgb(0xfafaf8).into(),
            accent_soft: rgb(0xe4e4df).into(),
            // The agent's tide: activity, never decoration.
            latch: rgb(0x0e7490).into(),
            latch_soft: rgba(0x0e74901f).into(),
            on_latch: rgb(0xfafaf8).into(),
            success: rgb(0x2f7a4f).into(),
            caution: rgb(0x8a6100).into(),
            critical: rgb(0xb3261e).into(),
            on_critical: rgb(0xffffff).into(),
            focus: rgb(0x151514).into(),
            scrim: rgba(0x0e0e1059).into(),
            mat_glossy: rgb(0xfafaf8).into(),
            mat_matte: rgb(0xfafaf8).into(),
            mat_opaque: rgb(0xfafaf8).into(),
        }
    }

    /// Bead, dark. Windows following a dark system appearance.
    pub fn dark() -> Self {
        Self {
            dark: true,
            canvas: rgb(0x060607).into(),
            surface: rgb(0x0e0e10).into(),
            surface_raised: rgb(0x1c1c1f).into(),
            surface_sunken: rgb(0x1c1c1f).into(),
            surface_hover: rgb(0x27272b).into(),
            stroke: rgba(0xffffff17).into(),
            stroke_control: rgb(0x64645f).into(),
            ink: rgb(0xf4f4f1).into(),
            ink_muted: rgb(0xa1a19c).into(),
            ink_disabled: rgb(0x64645f).into(),
            accent: rgb(0xf4f4f1).into(),
            accent_hover: rgb(0xdcdcd8).into(),
            on_accent: rgb(0x0e0e10).into(),
            accent_soft: rgb(0x27272b).into(),
            latch: rgb(0x4cc3e8).into(),
            latch_soft: rgba(0x4cc3e826).into(),
            on_latch: rgb(0x0e0e10).into(),
            success: rgb(0x6fcf97).into(),
            caution: rgb(0xe8c26a).into(),
            critical: rgb(0xff8a80).into(),
            on_critical: rgb(0x1a0503).into(),
            focus: rgb(0xf4f4f1).into(),
            scrim: rgba(0x0000008c).into(),
            mat_glossy: rgb(0x0e0e10).into(),
            mat_matte: rgb(0x0e0e10).into(),
            mat_opaque: rgb(0x0e0e10).into(),
        }
    }

    /// The island: pure black whatever the system appearance, so it reads
    /// as part of the screen edge and the camera housing.
    pub fn island() -> Self {
        Self {
            surface: rgb(0x000000).into(),
            ..Self::dark()
        }
    }

    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
        }
    }

    /// The island palette for the floating surfaces, the system appearance
    /// for the windows.
    pub fn for_surface(floating: bool, appearance: WindowAppearance) -> Self {
        if floating {
            Self::island()
        } else {
            Self::for_appearance(appearance)
        }
    }
}

pub trait ActiveTheme {
    fn theme(&self) -> &Theme;
}

impl ActiveTheme for App {
    fn theme(&self) -> &Theme {
        self.global::<Theme>()
    }
}

// Spacing (4px scale), radii and sizes.
pub const SPACE_1: Pixels = px(4.);
pub const SPACE_2: Pixels = px(8.);
pub const SPACE_3: Pixels = px(12.);
pub const SPACE_4: Pixels = px(16.);
pub const SPACE_5: Pixels = px(20.);
pub const SPACE_6: Pixels = px(24.);
pub const RADIUS_XS: Pixels = px(4.);
pub const RADIUS_SM: Pixels = px(6.);
pub const RADIUS_MD: Pixels = px(10.);
pub const RADIUS_LG: Pixels = px(14.);
/// Bead: wells (composer, grouped settings), the open card and the stage.
pub const RADIUS_WELL: Pixels = px(16.);
/// The summon card: the well's radius plus its 6 pt rim, so the two corners
/// run parallel.
pub const RADIUS_CARD: Pixels = px(22.);
pub const RADIUS_STAGE: Pixels = px(32.);
pub const CONTROL_SM: Pixels = px(24.);
pub const CONTROL_MD: Pixels = px(32.);
pub const CONTROL_LG: Pixels = px(40.);

// Type ramp (WinUI): caption 12/16, body 14/20, subtitle 20/28, title 28/36.
pub const TEXT_CAPTION: Pixels = px(12.);
pub const TEXT_BODY: Pixels = px(14.);
pub const TEXT_BODY_LARGE: Pixels = px(18.);
pub const TEXT_SUBTITLE: Pixels = px(20.);
pub const TEXT_TITLE: Pixels = px(28.);

pub const FONT_MONO: &str = if cfg!(windows) {
    "Cascadia Code"
} else if cfg!(target_os = "macos") {
    "Menlo"
} else {
    "monospace"
};
