//! Window geometry for each surface. Pure so it can be tested.

use crate::state::Mode;
use gpui::{point, px, size, Bounds, Pixels};

pub const LATCH_INSET: f32 = 8.0;
const BAR: (f32, f32) = (660.0, 82.0);
const WORKING_WIDTH: f32 = 440.0;
const DOCKED: (f32, f32) = (1240.0, 820.0);
const SETTINGS: (f32, f32) = (740.0, 600.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Latch {
    Right,
    Left,
    Never,
}

impl Latch {
    pub fn from_config(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "left" => Latch::Left,
            "never" => Latch::Never,
            _ => Latch::Right,
        }
    }
}

/// The area windows may occupy: the display minus the OS menu bar or taskbar.
pub fn work_area(display: Bounds<Pixels>) -> Bounds<Pixels> {
    let (top, bottom) = if cfg!(target_os = "macos") {
        (32.0, 8.0)
    } else {
        (0.0, 48.0)
    };
    Bounds::new(
        point(display.origin.x, display.origin.y + px(top)),
        size(display.size.width, display.size.height - px(top + bottom)),
    )
}

fn centered(area: Bounds<Pixels>, width: f32, height: f32) -> Bounds<Pixels> {
    let width = px(width).min(area.size.width - px(2.0 * LATCH_INSET));
    let height = px(height).min(area.size.height - px(2.0 * LATCH_INSET));
    Bounds::new(
        point(
            area.origin.x + (area.size.width - width) / 2.0,
            area.origin.y + (area.size.height - height) / 2.0,
        ),
        size(width, height),
    )
}

pub fn bounds_for(mode: Mode, latch: Latch, area: Bounds<Pixels>) -> Bounds<Pixels> {
    match mode {
        Mode::InputBar => {
            let mut bounds = centered(area, BAR.0, BAR.1);
            bounds.origin.y = area.origin.y + area.size.height / 3.0 - bounds.size.height / 2.0;
            bounds
        }
        Mode::Working => {
            let height = area.size.height - px(2.0 * LATCH_INSET);
            let width = px(WORKING_WIDTH);
            let x = match latch {
                Latch::Right => area.origin.x + area.size.width - width - px(LATCH_INSET),
                Latch::Left => area.origin.x + px(LATCH_INSET),
                Latch::Never => return centered(area, WORKING_WIDTH, 720.0),
            };
            Bounds::new(
                point(x, area.origin.y + px(LATCH_INSET)),
                size(width, height),
            )
        }
        Mode::Docked => centered(area, DOCKED.0, DOCKED.1),
        Mode::Settings => centered(area, SETTINGS.0, SETTINGS.1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1032.)))
    }

    #[test]
    fn bar_sits_at_a_third_of_the_screen() {
        let b = bounds_for(Mode::InputBar, Latch::Right, area());
        assert_eq!(b.size, size(px(660.), px(82.)));
        assert_eq!(b.origin.x, px(630.));
        assert_eq!(b.origin.y, px(344.) - px(41.));
    }

    #[test]
    fn working_latches_to_the_chosen_edge() {
        let right = bounds_for(Mode::Working, Latch::Right, area());
        assert_eq!(right.origin.x, px(1920. - 440. - 8.));
        assert_eq!(right.size.height, px(1032. - 16.));
        let left = bounds_for(Mode::Working, Latch::Left, area());
        assert_eq!(left.origin.x, px(8.));
        let never = bounds_for(Mode::Working, Latch::Never, area());
        assert_eq!(never.origin.x, px(740.));
    }

    #[test]
    fn large_surfaces_shrink_to_small_screens() {
        let small = Bounds::new(point(px(0.), px(0.)), size(px(1000.), px(700.)));
        let docked = bounds_for(Mode::Docked, Latch::Right, small);
        assert_eq!(docked.size, size(px(984.), px(684.)));
        assert_eq!(docked.origin, point(px(8.), px(8.)));
    }

    #[test]
    fn latch_parsing_defaults_to_right() {
        assert_eq!(Latch::from_config("left"), Latch::Left);
        assert_eq!(Latch::from_config("NEVER"), Latch::Never);
        assert_eq!(Latch::from_config(""), Latch::Right);
    }
}
