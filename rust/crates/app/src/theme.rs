//! Latch design tokens (light and dark). Values match the Latch design system;
//! the theme follows the OS appearance.

use gpui::{px, rgb, rgba, App, Global, Hsla, Pixels, WindowAppearance};

/// The full Latch token set; not every token is used by every surface.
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
    pub fn light() -> Self {
        Self {
            dark: false,
            canvas: rgb(0xdde1e8).into(),
            surface: rgb(0xf3f4f7).into(),
            surface_raised: rgb(0xffffff).into(),
            surface_sunken: rgb(0xe8eaef).into(),
            surface_hover: rgb(0xe9ebf0).into(),
            stroke: rgb(0xd5d8df).into(),
            stroke_control: rgb(0x7b818d).into(),
            ink: rgb(0x15171c).into(),
            ink_muted: rgb(0x565c67).into(),
            ink_disabled: rgb(0x9aa0aa).into(),
            accent: rgb(0x2556d1).into(),
            accent_hover: rgb(0x1e47b0).into(),
            on_accent: rgb(0xffffff).into(),
            accent_soft: rgb(0xe1e8fc).into(),
            latch: rgb(0xb05c00).into(),
            latch_soft: rgba(0xb05c0029).into(),
            on_latch: rgb(0xffffff).into(),
            success: rgb(0x0a7266).into(),
            caution: rgb(0x7a5d00).into(),
            critical: rgb(0xc0301b).into(),
            on_critical: rgb(0xffffff).into(),
            focus: rgb(0x15171c).into(),
            scrim: rgba(0x0c0e1266).into(),
            mat_glossy: rgba(0xffffffd6).into(),
            mat_matte: rgba(0xf0f1f4f0).into(),
            mat_opaque: rgb(0xf6f7f9).into(),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            canvas: rgb(0x0c0e12).into(),
            surface: rgb(0x1b1d22).into(),
            surface_raised: rgb(0x25282e).into(),
            surface_sunken: rgb(0x141619).into(),
            surface_hover: rgb(0x2d3037).into(),
            stroke: rgb(0x363a42).into(),
            stroke_control: rgb(0x8a909c).into(),
            ink: rgb(0xf2f3f5).into(),
            ink_muted: rgb(0xa8aeb9).into(),
            ink_disabled: rgb(0x5e636c).into(),
            accent: rgb(0x86a6ff).into(),
            accent_hover: rgb(0xa3bcff).into(),
            on_accent: rgb(0x0a1330).into(),
            accent_soft: rgb(0x1e2947).into(),
            latch: rgb(0xffb547).into(),
            latch_soft: rgba(0xffb5472e).into(),
            on_latch: rgb(0x2a1700).into(),
            success: rgb(0x5fd6c4).into(),
            caution: rgb(0xf0cd55).into(),
            critical: rgb(0xff8f78).into(),
            on_critical: rgb(0x2b0700).into(),
            focus: rgb(0xffffff).into(),
            scrim: rgba(0x0000008c).into(),
            mat_glossy: rgba(0x282b32e6).into(),
            mat_matte: rgba(0x1b1d22f2).into(),
            mat_opaque: rgb(0x202227).into(),
        }
    }

    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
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

// Spacing (4px scale), radii and sizes from Latch.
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
pub const RADIUS_XL: Pixels = px(20.);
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
