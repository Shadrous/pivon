use super::*;

fn screen(notch: Option<(f32, f32)>) -> Screen {
    Screen {
        display: Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))),
        area: Bounds::new(point(px(0.), px(25.)), size(px(1440.), px(800.))),
        notch: notch.map(|(w, h)| size(px(w), px(h))),
    }
}

#[test]
fn top_island_is_centred_and_flush_with_the_display_top() {
    let s = screen(None);
    for shape in [
        Shape::Rest { label: 0 },
        Shape::Card { content: 90 },
        Shape::Stage,
    ] {
        let b = island_bounds(shape, Edge::Top, 0.1, &s);
        assert_eq!(b.origin.y, px(0.));
        assert_eq!(b.origin.x + b.size.width / 2.0, px(720.));
    }
}

#[test]
fn top_island_wraps_the_housing() {
    let s = screen(Some((200., 38.)));
    let rest = island_size(Shape::Rest { label: 0 }, Edge::Top, &s);
    assert!(rest.width > px(200.));
    assert_eq!(rest.height, px(38.));
    let card = island_size(Shape::Card { content: 90 }, Edge::Top, &s);
    assert!(card.width >= px(360.));
}

#[test]
fn side_islands_sit_flush_at_the_dropped_height() {
    let s = screen(None);
    let left = island_bounds(Shape::Card { content: 90 }, Edge::Left, 0.5, &s);
    assert_eq!(left.origin.x, px(0.));
    assert_eq!(left.origin.y + left.size.height / 2.0, px(425.));
    let right = island_bounds(Shape::Rest { label: 70 }, Edge::Right, 0.25, &s);
    assert_eq!(right.origin.x + right.size.width, px(1440.));
    assert_eq!(right.origin.y + right.size.height / 2.0, px(225.));
}

#[test]
fn side_islands_stay_on_screen() {
    let s = screen(None);
    let low = island_bounds(Shape::Stage, Edge::Left, 1.0, &s);
    assert!(low.origin.y + low.size.height <= px(825. - 8.));
    let high = island_bounds(Shape::Card { content: 90 }, Edge::Right, 0.0, &s);
    assert_eq!(high.origin.y, px(25. + 8.));
}

#[test]
fn stage_never_runs_past_the_dock() {
    let s = screen(None);
    let stage = island_bounds(Shape::Stage, Edge::Top, 0.5, &s);
    assert!(stage.origin.y + stage.size.height <= px(825.));
}

#[test]
fn a_drop_merges_with_the_nearest_edge_but_never_the_bottom() {
    let s = screen(None);
    assert_eq!(nearest_edge(point(px(700.), px(40.)), &s).0, Edge::Top);
    let (edge, along) = nearest_edge(point(px(60.), px(425.)), &s);
    assert_eq!(edge, Edge::Left);
    assert!((along - 0.5).abs() < 0.01);
    assert_eq!(nearest_edge(point(px(1400.), px(300.)), &s).0, Edge::Right);
    // Right above the Dock, nearer the bottom than any other edge.
    let (edge, along) = nearest_edge(point(px(500.), px(820.)), &s);
    assert_eq!(edge, Edge::Left);
    assert!(along > 0.99);
}

#[test]
fn edges_parse_with_top_as_the_default() {
    assert_eq!(Edge::from_config("left"), Edge::Left);
    assert_eq!(Edge::from_config("RIGHT"), Edge::Right);
    assert_eq!(Edge::from_config("never"), Edge::Top);
    assert_eq!(Edge::from_config(""), Edge::Top);
}

#[test]
fn growth_follows_the_shape_sizes() {
    assert!(Shape::Rest { label: 0 }.grows_to(Shape::Card { content: 90 }));
    assert!(Shape::Card { content: 90 }.grows_to(Shape::Stage));
    assert!(Shape::Card { content: 90 }.grows_to(Shape::Card { content: 110 }));
    assert!(!Shape::Stage.grows_to(Shape::Rest { label: 70 }));
}

#[test]
fn full_windows_shrink_to_small_screens() {
    let small = Bounds::new(point(px(0.), px(0.)), size(px(1000.), px(700.)));
    let docked = window_bounds(Mode::Docked, small);
    assert_eq!(docked.size, size(px(984.), px(684.)));
    assert_eq!(docked.origin, point(px(8.), px(8.)));
}

#[test]
fn the_card_is_a_thin_rim_around_its_measured_content() {
    let s = screen(None);
    let side = island_size(Shape::Card { content: 90 }, Edge::Left, &s);
    assert_eq!(side.height, px(90. + 2. * CARD_OUTLINE));
    // At the top the content clears the menu bar or housing first.
    let notched = screen(Some((180., 37.)));
    let top = island_size(Shape::Card { content: 90 }, Edge::Top, &notched);
    assert_eq!(top.height, px(37. + 90. + CARD_OUTLINE));
    assert_eq!(card_inset_top(Edge::Top, &notched), 37.);
}

#[test]
fn the_resting_pill_is_as_wide_as_its_label() {
    let plain = screen(None);
    let short = island_size(Shape::Rest { label: 60 }, Edge::Left, &plain);
    let long = island_size(Shape::Rest { label: 120 }, Edge::Left, &plain);
    assert_eq!(short.width, px(60. + 52.));
    assert_eq!(long.width - short.width, px(60.));

    // Under a notch the label gets a whole wing beside it.
    let notched = screen(Some((200., 38.)));
    let top = island_size(Shape::Rest { label: 60 }, Edge::Top, &notched);
    assert_eq!(top.width, px(200. + 2. * (14. + 18. + 60. + 10.)));
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
}

fn screen_on(display: Bounds<Pixels>, area: Bounds<Pixels>, notch: Option<(f32, f32)>) -> Screen {
    Screen {
        display,
        area,
        notch: notch.map(|(w, h)| size(px(w), px(h))),
    }
}

#[test]
fn released_display_prefers_the_display_at_negative_x() {
    let primary = rect(0., 0., 1440., 900.);
    let secondary = rect(-1920., 0., 1920., 1080.);
    let displays = [(1u32, primary), (2, secondary)];
    let frame = rect(-1500., 100., 400., 200.);
    assert_eq!(released_display(frame, &displays, 1), Some(2));

    let s = screen_on(secondary, rect(-1920., 25., 1920., 1000.), None);
    let b = island_bounds(Shape::Card { content: 90 }, Edge::Top, 0.5, &s);
    assert_eq!(b.origin.y, px(0.));
    assert_eq!(b.origin.x + b.size.width / 2.0, px(-960.));
}

#[test]
fn released_display_prefers_the_display_above_primary() {
    let primary = rect(0., 0., 1440., 900.);
    let above = rect(0., -900., 1440., 900.);
    let displays = [(1u32, primary), (2, above)];
    let frame = rect(500., -700., 400., 200.);
    assert_eq!(released_display(frame, &displays, 1), Some(2));

    let s = screen_on(above, rect(0., -875., 1440., 800.), None);
    let b = island_bounds(Shape::Card { content: 90 }, Edge::Top, 0.5, &s);
    assert_eq!(b.origin.y, px(-900.));
    assert_eq!(b.origin.x + b.size.width / 2.0, px(720.));
}

#[test]
fn released_display_in_a_gap_uses_greatest_overlap_then_primary() {
    let primary = rect(0., 0., 1000., 800.);
    let secondary = rect(1200., 0., 1000., 800.);
    let displays = [(1u32, primary), (2, secondary)];
    // Centre (1150, 400) sits in the 1000..1200 gap; the frame overlaps
    // the secondary three times as much as the primary.
    let frame = rect(950., 300., 400., 200.);
    assert_eq!(overlap_area(frame, primary), 50. * 200.);
    assert_eq!(overlap_area(frame, secondary), 150. * 200.);
    assert_eq!(released_display(frame, &displays, 1), Some(2));

    // A frame in the gap touching neither display falls back to primary.
    let stranded = rect(1050., 300., 100., 100.);
    assert_eq!(released_display(stranded, &displays, 1), Some(1));
}

#[test]
fn missing_retained_display_falls_back_to_primary_and_clamps_there() {
    let primary = rect(0., 0., 1440., 900.);
    let secondary = rect(-1920., 0., 1920., 1080.);
    let both = [(1u32, primary), (2, secondary)];
    assert_eq!(resolve_display(&both, Some(2), 1), Some(2));
    assert_eq!(resolve_display(&both, None, 1), Some(1));

    // The retained display was unplugged: only the primary remains.
    let only_primary = [(1u32, primary)];
    assert_eq!(resolve_display(&only_primary, Some(2), 1), Some(1));
    assert_eq!(resolve_display(&only_primary, Some(99), 1), Some(1));

    // Placement on the fallback screen clamps onto the primary.
    let s = screen(None);
    let b = island_bounds(Shape::Card { content: 90 }, Edge::Top, 0.5, &s);
    assert_eq!(b.origin.y, px(0.));
    assert_eq!(b.origin.x + b.size.width / 2.0, px(720.));
    assert!(b.origin.x >= px(0.));
}

#[test]
fn top_island_wraps_the_secondary_displays_notch() {
    let secondary = rect(-1920., 0., 1920., 1080.);
    let s = screen_on(
        secondary,
        rect(-1920., 25., 1920., 1000.),
        Some((200., 38.)),
    );
    let rest = island_bounds(Shape::Rest { label: 0 }, Edge::Top, 0.5, &s);
    assert_eq!(rest.size.height, px(38.));
    assert!(rest.size.width > px(200.));
    assert_eq!(rest.origin.x + rest.size.width / 2.0, px(-960.));
    assert_eq!(rest.origin.y, px(0.));
    assert_eq!(card_inset_top(Edge::Top, &s), 38.);
}

#[test]
fn side_edge_uses_the_released_displays_area() {
    let secondary = rect(-1920., 0., 1920., 1080.);
    let s = screen_on(secondary, rect(-1920., 25., 1920., 1000.), None);
    let left = island_bounds(Shape::Card { content: 90 }, Edge::Left, 0.5, &s);
    assert_eq!(left.origin.x, px(-1920.));
    let right = island_bounds(Shape::Card { content: 90 }, Edge::Right, 0.5, &s);
    assert_eq!(right.origin.x + right.size.width, px(0.));

    let (edge, along) = nearest_edge(point(px(-1860.), px(525.)), &s);
    assert_eq!(edge, Edge::Left);
    assert!((along - 0.5).abs() < 0.01);
}

#[test]
fn one_display_is_always_the_released_display() {
    let only = rect(0., 0., 1440., 900.);
    let displays = [(7u32, only)];
    let centred = rect(500., 100., 400., 200.);
    assert_eq!(released_display(centred, &displays, 7), Some(7));
    let far_away = rect(5000., 5000., 400., 200.);
    assert_eq!(released_display(far_away, &displays, 7), Some(7));
    assert_eq!(resolve_display(&displays, Some(3), 7), Some(7));
    assert_eq!(resolve_display(&displays, None, 7), Some(7));
}
