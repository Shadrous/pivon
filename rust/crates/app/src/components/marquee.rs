//! One line of text that slides back and forth when it doesn't fit, so a long
//! title stays readable without wrapping or an ellipsis.

use gpui::{
    canvas, div, prelude::*, px, Animation, AnimationExt, App, ElementId, Pixels, SharedString,
    Window,
};
use std::time::Duration;

/// Slide speed and the pause at each end.
const SPEED_PX_PER_S: f32 = 28.0;
const PAUSE_S: f32 = 1.4;

#[derive(Default)]
struct Widths {
    container: Pixels,
    text: Pixels,
}

#[derive(IntoElement)]
pub struct Marquee {
    id: ElementId,
    text: SharedString,
}

/// Single-line text that scrolls when wider than its container. Style the
/// text (weight, size, color) on a parent.
pub fn marquee(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Marquee {
    Marquee {
        id: id.into(),
        text: text.into(),
    }
}

impl RenderOnce for Marquee {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let widths = window.use_keyed_state(self.id.clone(), cx, |_, _| Widths::default());
        let (container, text) = {
            let w = widths.read(cx);
            (w.container, w.text)
        };
        let overflow = f32::from(text) - f32::from(container);
        // Widths come from the previous frame; update only on change so the
        // measurement settles after one extra frame.
        let measure = |which: fn(&mut Widths) -> &mut Pixels| {
            let widths = widths.clone();
            canvas(
                move |bounds, _, cx| {
                    widths.update(cx, |w, cx| {
                        let slot = which(w);
                        if (f32::from(*slot) - f32::from(bounds.size.width)).abs() > 0.5 {
                            *slot = bounds.size.width;
                            cx.notify();
                        }
                    })
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        };
        let line = div()
            .relative()
            .flex_none()
            .whitespace_nowrap()
            .child(self.text.clone())
            .child(measure(|w| &mut w.text));
        let line = if overflow > 1.0 && container > px(0.) {
            let slide = overflow / SPEED_PX_PER_S;
            let total = 2.0 * (slide + PAUSE_S);
            let (pause, slide_part) = (PAUSE_S / total, slide / total);
            line.with_animation(
                (self.id.clone(), self.text.to_string()),
                Animation::new(Duration::from_secs_f32(total)).repeat(),
                move |el, t| {
                    // Hold, slide left, hold, slide back.
                    let progress = if t < pause {
                        0.0
                    } else if t < pause + slide_part {
                        (t - pause) / slide_part
                    } else if t < 2.0 * pause + slide_part {
                        1.0
                    } else {
                        1.0 - (t - 2.0 * pause - slide_part) / slide_part
                    };
                    let eased = progress * progress * (3.0 - 2.0 * progress);
                    el.left(px(-overflow * eased))
                },
            )
            .into_any_element()
        } else {
            line.into_any_element()
        };
        div()
            .relative()
            .flex()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .child(measure(|w| &mut w.container))
            .child(line)
    }
}
