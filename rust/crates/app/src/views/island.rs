//! The island: one black shape fused to a screen edge. It rests as a dot (or
//! a pill naming what is happening), opens to the summon card, and grows to
//! the conversation stage. The shell sizes and moves the window; this draws
//! the shape and lays the content out at its final size, anchored to the
//! edge, so growing reveals it instead of reflowing it.

use super::Root;
use crate::assets::Icon;
use crate::components::*;
use crate::shell::placement::{Edge, Shape, CARD_OUTLINE};
use crate::state::{AppEvent, AppState, Mode};
use crate::theme::*;
use gpui::{
    canvas, div, prelude::*, pulsating_between, px, Animation, AnimationExt, Context, Div,
    FontWeight, MouseButton, Pixels, SharedString, Size, Window,
};
use std::time::Duration;

/// What the shell last told the view about the island.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Island {
    pub edge: Edge,
    pub shape: Shape,
    /// The window size this shape ends at; content is laid out at it.
    pub size: Size<Pixels>,
    /// Pulled free of its edge by a drag: rounded all round.
    pub lifted: bool,
    /// A drag just moved it, so the click its release ends is ignored.
    pub dragged: bool,
    /// Space above the summon card's content: the housing or menu bar at
    /// the top edge, the thin rim on a side.
    pub inset: Pixels,
}

impl Island {
    pub fn new(edge: Edge, shape: Shape, size: Size<Pixels>) -> Self {
        Self {
            edge,
            shape,
            size,
            lifted: false,
            dragged: false,
            inset: px(crate::shell::placement::CARD_OUTLINE),
        }
    }

    pub fn inset(mut self, inset: Pixels) -> Self {
        self.inset = inset;
        self
    }
}

impl Default for Island {
    fn default() -> Self {
        Self::new(
            Edge::Top,
            Shape::for_mode(Mode::InputBar),
            gpui::size(px(420.), px(140.)),
        )
    }
}

/// State the pip carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pip {
    Idle,
    Asleep,
    Busy,
    NeedsYou,
    Error,
}

/// Something worth showing on the resting island.
#[derive(Clone, Debug, PartialEq)]
pub struct Activity {
    pub label: SharedString,
    pub pip: Pip,
}

/// What is happening right now, if anything: an engine failure, an answer
/// waiting on the user, a tool running, thinking or answering.
pub fn activity(state: &AppState) -> Option<Activity> {
    let status = &state.status;
    if status.storage_error.is_some() || status.lifecycle_error.is_some() {
        return Some(Activity {
            label: "Engine stopped".into(),
            pip: Pip::Error,
        });
    }
    // An approval anywhere outranks mere activity elsewhere, so the pill
    // says "Needs you" for the session actually waiting on the user.
    let approval_stream = state.streams.values().find(|s| s.approval.is_some());
    let Some(stream) = approval_stream.or_else(|| state.streams.values().find(|s| s.generating))
    else {
        return state.preloading.then(|| Activity {
            label: "Updating model".into(),
            pip: Pip::Busy,
        });
    };
    let (label, pip): (SharedString, Pip) = if stream.approval.is_some() {
        ("Needs you".into(), Pip::NeedsYou)
    } else if let Some(tool) = stream.tools.iter().rev().find(|t| t.output.is_none()) {
        (tool_label(&tool.name).into(), Pip::Busy)
    } else if !stream.response.is_empty() {
        ("Answering".into(), Pip::Busy)
    } else if status.is_sleeping || !status.is_model_loaded {
        ("Waking up".into(), Pip::Busy)
    } else if stream.thinking {
        ("Thinking".into(), Pip::Busy)
    } else {
        ("Working".into(), Pip::Busy)
    };
    Some(Activity { label, pip })
}

/// The resting shape for what is happening now: a dot, or a pill as wide
/// as its label.
pub fn rest_shape(state: &AppState, cx: &gpui::App) -> Shape {
    let label = activity(state).map_or(0, |activity| {
        label_width(&activity.label, cx)
            .ceil()
            .min(f32::from(u16::MAX)) as u16
    });
    Shape::Rest { label }
}

/// Width of `text` in the island label's font, from the font's advances.
fn label_width(text: &str, cx: &gpui::App) -> f32 {
    let system = cx.text_system();
    let mut font = gpui::font(if cfg!(windows) {
        "Segoe UI Variable Text"
    } else {
        ".SystemUIFont"
    });
    font.weight = FontWeight::MEDIUM;
    let id = system.resolve_font(&font);
    let width: f32 = text
        .chars()
        .map(|ch| {
            system
                .advance(id, LABEL_SIZE, ch)
                .map_or(8.0, |size| f32::from(size.width))
        })
        .sum();
    // Room for rounding and kerning the per-glyph sum leaves out.
    width + 2.0
}

const LABEL_SIZE: Pixels = px(13.);

fn tool_label(name: &str) -> String {
    crate::state::stream::friendly_tool_name(name)
}

/// "Qwen3.5 4B" from "Qwen3.5-4B-UD-Q4_K_XL.gguf",
/// "Bonsai 2.5 27B" from "Ternary-Bonsai-2.5-27B-PTQ1_0.gguf".
pub(crate) fn short_model_name(path: &std::path::Path) -> String {
    // Not `file_stem`: MLX folder names carry dots ("Qwen3.5-4B-MLX-4bit").
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let stem = name.strip_suffix(".gguf").unwrap_or(&name).to_string();
    let tokens: Vec<&str> = stem.split(['-', '_', ' ']).collect();
    let start = if tokens
        .first()
        .is_some_and(|w| w.eq_ignore_ascii_case("ternary"))
        && tokens
            .get(1)
            .is_some_and(|w| w.eq_ignore_ascii_case("bonsai"))
    {
        1
    } else {
        0
    };
    let words: Vec<&str> = tokens[start..]
        .iter()
        .copied()
        .take_while(|w| {
            let upper = w.to_ascii_uppercase();
            let quant = |p: &str| {
                upper
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
            };
            !(upper == "UD"
                || upper == "MLX"
                || upper == "GGUF"
                || upper == "INSTRUCT"
                || quant("PTQ")
                || quant("PQ")
                || quant("TQ")
                || quant("IQ")
                || quant("Q")
                || upper.ends_with("BIT"))
        })
        .collect();
    if words.is_empty() {
        stem
    } else {
        words.join(" ")
    }
}

/// The quantization in a model's file or folder name ("Q4_K_XL", "PTQ1_0", "4bit"),
/// which tells apart two files of one model.
pub(crate) fn model_variant(path: &std::path::Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy().to_string();
    let stem = name.strip_suffix(".gguf").unwrap_or(&name).to_string();
    stem.split(['-', ' '])
        .find(|w| {
            let upper = w.to_ascii_uppercase();
            let quant = |p: &str| {
                upper
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
            };
            quant("PTQ")
                || quant("PQ")
                || quant("TQ")
                || quant("Q")
                || quant("IQ")
                || upper.ends_with("BIT")
        })
        .map(str::to_string)
}

fn pip(kind: Pip, cx: &Context<Root>) -> impl IntoElement {
    let theme = *cx.theme();
    let (color, diameter) = match kind {
        Pip::Idle => (theme.ink_muted, 8.),
        Pip::Asleep => (theme.ink_disabled, 8.),
        Pip::Busy => (theme.latch, 8.),
        Pip::NeedsYou => (theme.latch, 10.),
        Pip::Error => (theme.critical, 8.),
    };
    let dot = div()
        .flex_none()
        .size(px(diameter))
        .rounded_full()
        .bg(color);
    if kind == Pip::Busy {
        dot.with_animation(
            "pip-busy",
            Animation::new(Duration::from_millis(1400))
                .repeat()
                .with_easing(pulsating_between(0.35, 1.0)),
            |el, delta| el.opacity(delta),
        )
        .into_any_element()
    } else {
        dot.into_any_element()
    }
}

fn label(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(LABEL_SIZE)
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .truncate()
        .child(text.into())
}

impl Root {
    pub(crate) fn render_island(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = *cx.theme();
        let island = self.island;
        let radius = match island.shape {
            Shape::Rest { .. } => island.size.height / 2.0,
            Shape::Card { .. } => RADIUS_CARD,
            Shape::Stage => RADIUS_STAGE,
        };
        let content = match island.shape {
            Shape::Rest { .. } => any(self.rest_content(cx)),
            Shape::Card { .. } => any(self.card_content(cx)),
            Shape::Stage => any(self.stage_content(window, cx)),
        };
        let key = match island.shape {
            Shape::Rest { label: 0 } => "island-dot",
            Shape::Rest { .. } => "island-pill",
            Shape::Card { .. } => "island-card",
            Shape::Stage => "island-stage",
        };
        let content = div()
            .flex_none()
            .w(island.size.width)
            .h(island.size.height)
            .child(content)
            .with_animation(
                key,
                Animation::new(Duration::from_millis(220)).with_easing(gpui::ease_in_out),
                |el, delta| el.opacity(delta),
            );
        let frame = div()
            .id("island")
            .size_full()
            .flex()
            .overflow_hidden()
            .bg(theme.surface)
            .border_color(theme.stroke);
        let frame = match island.edge {
            Edge::Top => frame.items_start().justify_center(),
            Edge::Left => frame.items_center().justify_start(),
            Edge::Right => frame.items_center().justify_end(),
        };
        let frame = if island.lifted {
            frame.rounded(radius).border_1()
        } else {
            match island.edge {
                Edge::Top => frame.rounded_b(radius),
                Edge::Left => frame
                    .rounded_r(radius)
                    .border_t_1()
                    .border_b_1()
                    .border_r_1(),
                Edge::Right => frame
                    .rounded_l(radius)
                    .border_t_1()
                    .border_b_1()
                    .border_l_1(),
            }
        };
        frame.child(content)
    }

    /// Mouse-down handler for the parts of the island that move it.
    fn drag_area(&self, el: Div) -> Div {
        let state = self.state.clone();
        el.on_mouse_down(MouseButton::Left, move |_, _, cx| {
            state.update(cx, |_, cx| cx.emit(AppEvent::DragStart))
        })
    }

    /// Height of the band along the top of the island: the menu bar or
    /// housing at the top edge, a pill's height on the sides.
    fn band(&self) -> Pixels {
        match (self.island.edge, self.island.shape) {
            (_, Shape::Rest { .. }) => self.island.size.height,
            (Edge::Top, _) => self.island.size.height.min(px(38.)).max(px(32.)),
            _ => px(36.),
        }
    }

    fn status_word(&self, cx: &Context<Self>) -> (SharedString, Pip) {
        let state = self.state.read(cx);
        if let Some(activity) = activity(state) {
            return (activity.label, activity.pip);
        }
        if state.status.is_model_loaded {
            ("Ready".into(), Pip::Idle)
        } else if state.status.lifecycle_error.is_some() {
            ("Engine error".into(), Pip::NeedsYou)
        } else {
            ("Asleep".into(), Pip::Asleep)
        }
    }

    fn rest_content(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (word, kind) = self.status_word(cx);
        let busy = matches!(self.island.shape, Shape::Rest { label } if label > 0);
        let expand = self.state.clone();
        let el = div()
            .id("island-rest")
            .size_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .cursor_pointer()
            .on_click(cx.listener(move |root, _, _, cx| {
                if !root.island.dragged {
                    expand.update(cx, |_, cx| cx.emit(AppEvent::Expand));
                }
            }))
            .child(pip(kind, cx))
            .when(busy, |el| el.child(label(word)));
        let el = match (self.island.edge, busy) {
            (Edge::Top, _) => el,
            (_, false) => el.justify_center().px_0(),
            (Edge::Left, true) => el.pl(px(16.)),
            (Edge::Right, true) => el.pl(px(16.)),
        };
        let state = self.state.clone();
        el.on_mouse_down(MouseButton::Left, move |_, _, cx| {
            state.update(cx, |_, cx| cx.emit(AppEvent::DragStart))
        })
    }

    /// The band: state on the left, `right` on the right. It flanks the
    /// housing at the top edge and moves the island when dragged.
    fn wings(&self, right: impl IntoElement, cx: &mut Context<Self>) -> Div {
        let (word, kind) = self.status_word(cx);
        let theme = *cx.theme();
        self.drag_area(
            div()
                .flex_none()
                .h(self.band())
                .flex()
                .items_center()
                .justify_between()
                .gap(SPACE_3)
                .px(px(18.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_w_0()
                        .child(pip(kind, cx))
                        .child(label(word)),
                )
                .child(div().flex_none().text_color(theme.ink_muted).child(right)),
        )
    }

    /// The summon card: a thin black rim around the composer, and the
    /// model list above it while open. The rim (and the housing band at
    /// the top edge) moves the island; the shell sizes the card to the
    /// content height measured here.
    fn card_content(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let measured = self.card_content_height.clone();
        self.drag_area(
            div()
                .size_full()
                .flex()
                .flex_col()
                .pt(self.island.inset)
                .px(px(CARD_OUTLINE))
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(CARD_OUTLINE))
                        .when(self.show_model_menu, |el| el.child(self.model_list(cx)))
                        .child(self.composer_box(true, cx))
                        .when(!self.state.read(cx).toasts.is_empty(), |el| {
                            el.child(self.render_inline_toasts(cx))
                        })
                        .child(
                            canvas(
                                move |bounds, _, _| measured.set(f32::from(bounds.size.height)),
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        ),
                ),
        )
    }

    fn stage_content(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let title = self.state.read(cx).active_title();
        let s_new = self.state.clone();
        let s_window = self.state.clone();
        let s_card = self.state.clone();
        let meter = self.context_meter(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.wings(meter, cx))
            .child(
                div()
                    .flex_none()
                    .h(px(40.))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .pl(px(20.))
                    .pr(SPACE_3)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(marquee("stage-title", title)),
                    )
                    .child(
                        Button::icon("stage-new", Icon::Plus)
                            .on_click(move |_, _, cx| s_new.update(cx, |s, cx| s.new_session(cx))),
                    )
                    .child(
                        Button::icon("stage-window", Icon::Dock).on_click(move |_, _, cx| {
                            s_window.update(cx, |s, cx| s.set_mode(Mode::Docked, cx))
                        }),
                    )
                    .child(
                        Button::icon("stage-card", Icon::Minus).on_click(move |_, _, cx| {
                            s_card.update(cx, |s, cx| s.set_mode(Mode::InputBar, cx))
                        }),
                    ),
            )
            .child(
                scroll_column("stage-scroll")
                    .flex_1()
                    .px(px(20.))
                    .py(SPACE_2)
                    .text_color(theme.ink)
                    .child(self.render_transcript(false, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .px(SPACE_3)
                    .pt(SPACE_2)
                    .pb(SPACE_3)
                    .child(self.composer_box(false, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{model_variant, short_model_name};
    use std::path::Path;

    #[test]
    fn model_variants_name_the_quantization() {
        assert_eq!(
            model_variant(Path::new("Qwen3.5-4B-UD-Q4_K_XL.gguf")).as_deref(),
            Some("Q4_K_XL")
        );
        assert_eq!(
            model_variant(Path::new("Qwen3.5-4B-Q6_K.gguf")).as_deref(),
            Some("Q6_K")
        );
        assert_eq!(
            model_variant(Path::new("Qwen3.5-4B-MLX-4bit")).as_deref(),
            Some("4bit")
        );
        assert_eq!(
            model_variant(Path::new("Ternary-Bonsai-2.5-27B-PTQ1_0.gguf")).as_deref(),
            Some("PTQ1_0")
        );
        assert_eq!(
            model_variant(Path::new("Ternary-Bonsai-2.5-27B-PQ2_0.gguf")).as_deref(),
            Some("PQ2_0")
        );
        assert_eq!(
            model_variant(Path::new("Ternary-Bonsai-2.5-27B-Q2_0.gguf")).as_deref(),
            Some("Q2_0")
        );
        assert_eq!(model_variant(Path::new("custom.gguf")), None);
    }

    #[test]
    fn model_names_drop_quantization_and_format() {
        assert_eq!(
            short_model_name(Path::new("Qwen3.5-4B-UD-Q4_K_XL.gguf")),
            "Qwen3.5 4B"
        );
        assert_eq!(
            short_model_name(Path::new("LFM3-1.7B-Q8_0.gguf")),
            "LFM3 1.7B"
        );
        assert_eq!(
            short_model_name(Path::new("Qwen3.5-4B-MLX-4bit")),
            "Qwen3.5 4B"
        );
        assert_eq!(
            short_model_name(Path::new("Ternary-Bonsai-2.5-27B-PTQ1_0.gguf")),
            "Bonsai 2.5 27B"
        );
        assert_eq!(
            short_model_name(Path::new("Ternary-Bonsai-2.5-27B-PQ2_0.gguf")),
            "Bonsai 2.5 27B"
        );
    }
}
