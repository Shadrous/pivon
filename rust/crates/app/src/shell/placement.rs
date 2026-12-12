//! Window geometry: the island on its screen edge, and the centred windows.
//! Pure so it can be tested.

use crate::state::Mode;
use gpui::{point, px, size, Bounds, Pixels, Point, Size};

const INSET: f32 = 8.0;
const DOCKED: (f32, f32) = (1240.0, 820.0);
const SETTINGS: (f32, f32) = (900.0, 640.0);

/// The black rim around the summon card's composer on a side edge, and
/// below it on every edge.
pub const CARD_OUTLINE: f32 = 6.0;
/// Content height assumed for the summon card until it has been measured.
pub const CARD_CONTENT_GUESS: u16 = 96;

/// Resting pill on a side edge: space before the pip, from the free end to
/// the label's end, and the pip with its gap to the label.
const PILL_LEAD: f32 = 16.0;
const PILL_TAIL: f32 = 18.0;
const PILL_PIP: f32 = 10.0 + 8.0;
/// At the top edge the pill's content starts closer to its end and keeps a
/// little air before the notch.
const PILL_LEAD_TOP: f32 = 14.0;
const PILL_TAIL_TOP: f32 = 10.0;

/// Screen edge the island is fused to. The bottom stays free for the Dock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Top,
    Left,
    Right,
}

impl Edge {
    pub fn from_config(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "left" => Edge::Left,
            "right" => Edge::Right,
            _ => Edge::Top,
        }
    }

    pub fn as_config(self) -> &'static str {
        match self {
            Edge::Top => "top",
            Edge::Left => "left",
            Edge::Right => "right",
        }
    }
}

/// What the island is showing, which sets its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Resting while another app has focus: a dot (`label` 0), or a pill
    /// naming what is happening, sized to its label `label` points wide.
    Rest { label: u16 },
    /// The summon card: a thin rim around content `content` points tall
    /// (the composer, and the model list when open), as measured on screen.
    Card { content: u16 },
    /// The conversation stage.
    Stage,
}

impl Shape {
    pub fn for_mode(mode: Mode) -> Self {
        match mode {
            Mode::Working => Shape::Stage,
            _ => Shape::Card {
                content: CARD_CONTENT_GUESS,
            },
        }
    }

    pub fn is_rest(self) -> bool {
        matches!(self, Shape::Rest { .. })
    }

    /// Whether going from `self` to `to` makes the island bigger.
    pub fn grows_to(self, to: Shape) -> bool {
        let rank = |s: Shape| match s {
            Shape::Rest { label: 0 } => 0u32,
            Shape::Rest { .. } => 1,
            Shape::Card { content } => 2 + u32::from(content),
            Shape::Stage => u32::MAX,
        };
        rank(to) > rank(self)
    }
}

/// The display the island lives on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    /// The whole display (the island at the top sits flush with it).
    pub display: Bounds<Pixels>,
    /// The part windows may use: no menu bar, no Dock.
    pub area: Bounds<Pixels>,
    /// The camera housing at the top, when there is one.
    pub notch: Option<Size<Pixels>>,
}

/// Fallback for the area windows may occupy when the OS cannot report it
/// (see `native::visible_area`): the display minus a typical menu bar or taskbar.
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
    let width = px(width).min(area.size.width - px(2.0 * INSET));
    let height = px(height).min(area.size.height - px(2.0 * INSET));
    Bounds::new(
        point(
            area.origin.x + (area.size.width - width) / 2.0,
            area.origin.y + (area.size.height - height) / 2.0,
        ),
        size(width, height),
    )
}

/// Bounds of the full windows (history and settings).
pub fn window_bounds(mode: Mode, area: Bounds<Pixels>) -> Bounds<Pixels> {
    match mode {
        Mode::Settings => centered(area, SETTINGS.0, SETTINGS.1),
        _ => centered(area, DOCKED.0, DOCKED.1),
    }
}

/// Height of the island's resting band at the top: the housing's height when
/// there is one, so the island reads as the housing grown wider.
fn top_band(screen: &Screen) -> f32 {
    screen
        .notch
        .map(|n| f32::from(n.height))
        .unwrap_or(32.0)
        .max(28.0)
}

/// Space between the top of the island and the card's content.
pub fn card_inset_top(edge: Edge, screen: &Screen) -> f32 {
    if edge == Edge::Top {
        top_band(screen)
    } else {
        CARD_OUTLINE
    }
}

pub fn island_size(shape: Shape, edge: Edge, screen: &Screen) -> Size<Pixels> {
    let notch_width = screen.notch.map(|n| f32::from(n.width)).unwrap_or(0.0);
    let (width, height) = match (shape, edge) {
        (Shape::Rest { label: 0 }, Edge::Top) => {
            ((notch_width + 2.0 * 28.0).max(72.0), top_band(screen))
        }
        (Shape::Rest { label }, Edge::Top) => {
            // The label sits in the wing left of the notch; without a notch
            // the pill just holds it.
            let label = f32::from(label);
            let width = if notch_width > 0.0 {
                notch_width + 2.0 * (PILL_LEAD_TOP + PILL_PIP + label + PILL_TAIL_TOP)
            } else {
                PILL_LEAD_TOP + PILL_PIP + label + PILL_LEAD_TOP
            };
            (width, top_band(screen))
        }
        (Shape::Rest { label: 0 }, _) => (44.0, 36.0),
        (Shape::Rest { label }, _) => (PILL_LEAD + PILL_PIP + f32::from(label) + PILL_TAIL, 36.0),
        (Shape::Card { content }, edge) => {
            // At the top the content hangs below the housing or menu bar;
            // on a side it has only the rim above it.
            let above = card_inset_top(edge, screen);
            let height = above + f32::from(content) + CARD_OUTLINE;
            let width = if edge == Edge::Top {
                (notch_width + 200.0).max(420.0)
            } else {
                400.0
            };
            (width, height)
        }
        (Shape::Stage, _) => {
            let tall = f32::from(screen.area.size.height) * 0.86;
            ((notch_width + 160.0).max(460.0), tall.min(760.0))
        }
    };
    // Never wider or taller than the room the edge leaves.
    let max_width = f32::from(screen.area.size.width) - 2.0 * INSET;
    let max_height = match edge {
        Edge::Top => {
            f32::from(screen.area.origin.y + screen.area.size.height - screen.display.origin.y)
                - INSET
        }
        _ => f32::from(screen.area.size.height) - 2.0 * INSET,
    };
    size(px(width.min(max_width)), px(height.min(max_height)))
}

/// Where the island sits: flush with `edge`, centred on the top edge (around
/// the housing), or at `along` (0 top, 1 bottom) of a side edge.
pub fn island_bounds(shape: Shape, edge: Edge, along: f32, screen: &Screen) -> Bounds<Pixels> {
    let size = island_size(shape, edge, screen);
    let area = screen.area;
    let origin = match edge {
        Edge::Top => point(
            screen.display.origin.x + (screen.display.size.width - size.width) / 2.0,
            screen.display.origin.y,
        ),
        Edge::Left | Edge::Right => {
            let x = if edge == Edge::Left {
                area.origin.x
            } else {
                area.origin.x + area.size.width - size.width
            };
            let center = area.origin.y + area.size.height * along.clamp(0.0, 1.0);
            let top = area.origin.y + px(INSET);
            let bottom = area.origin.y + area.size.height - px(INSET) - size.height;
            let y = (center - size.height / 2.0).min(bottom).max(top);
            point(x, y)
        }
    };
    Bounds::new(origin, size)
}

/// The edge a dropped island merges with: whichever of top, left and right is
/// nearest its centre, and how far along that edge it was let go.
pub fn nearest_edge(center: Point<Pixels>, screen: &Screen) -> (Edge, f32) {
    let area = screen.area;
    let top = f32::from(center.y - screen.display.origin.y);
    let left = f32::from(center.x - area.origin.x);
    let right = f32::from(area.origin.x + area.size.width - center.x);
    let along = (f32::from(center.y - area.origin.y) / f32::from(area.size.height).max(1.0))
        .clamp(0.0, 1.0);
    if top <= left && top <= right {
        (Edge::Top, 0.5)
    } else if left <= right {
        (Edge::Left, along)
    } else {
        (Edge::Right, along)
    }
}

/// Area of the frame covered by one display, in square points; 0 when the
/// frame does not touch it.
pub fn overlap_area(frame: Bounds<Pixels>, display: Bounds<Pixels>) -> f32 {
    let left = f32::from(frame.origin.x).max(f32::from(display.origin.x));
    let right = (f32::from(frame.origin.x) + f32::from(frame.size.width))
        .min(f32::from(display.origin.x) + f32::from(display.size.width));
    let top = f32::from(frame.origin.y).max(f32::from(display.origin.y));
    let bottom = (f32::from(frame.origin.y) + f32::from(frame.size.height))
        .min(f32::from(display.origin.y) + f32::from(display.size.height));
    let width = right - left;
    let height = bottom - top;
    if width > 0.0 && height > 0.0 {
        width * height
    } else {
        0.0
    }
}

/// The display a released frame belongs to: the one containing its centre,
/// else the one it overlaps most (a frame dropped in a gap between
/// displays), else the primary. The first display wins ties. None only
/// when there are no displays.
pub fn released_display<T: Copy + PartialEq>(
    frame: Bounds<Pixels>,
    displays: &[(T, Bounds<Pixels>)],
    primary: T,
) -> Option<T> {
    let center = frame.center();
    if let Some((id, _)) = displays.iter().find(|(_, bounds)| bounds.contains(&center)) {
        return Some(*id);
    }
    let mut greatest: Option<(T, f32)> = None;
    for (id, bounds) in displays {
        let area = overlap_area(frame, *bounds);
        let wins = match greatest {
            None => area > 0.0,
            Some((_, best)) => area > best,
        };
        if wins {
            greatest = Some((*id, area));
        }
    }
    if let Some((id, _)) = greatest {
        return Some(id);
    }
    displays
        .iter()
        .find(|(id, _)| *id == primary)
        .map(|(id, _)| *id)
        .or_else(|| displays.first().map(|(id, _)| *id))
}

/// The display to place on: the retained ID while that display exists,
/// otherwise the primary (or the first display when the primary is not
/// listed). None only when there are no displays.
pub fn resolve_display<T: Copy + PartialEq>(
    displays: &[(T, Bounds<Pixels>)],
    retained: Option<T>,
    primary: T,
) -> Option<T> {
    if let Some(id) = retained {
        if displays.iter().any(|(known, _)| *known == id) {
            return Some(id);
        }
    }
    displays
        .iter()
        .find(|(id, _)| *id == primary)
        .map(|(id, _)| *id)
        .or_else(|| displays.first().map(|(id, _)| *id))
}

#[cfg(test)]
mod tests;
