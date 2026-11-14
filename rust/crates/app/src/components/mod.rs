//! Latch components for GPUI: buttons, switches, badges, segmented choices,
//! meters, cards and text helpers. Every color and size comes from the theme.

pub mod input;
pub mod markdown;

use crate::assets::Icon;
use crate::theme::*;
use gpui::{
    div, prelude::*, px, svg, AnyElement, App, ClickEvent, Div, ElementId, Hsla, SharedString,
    Stateful, Window,
};

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
type ToggleHandler = Box<dyn Fn(bool, &mut Window, &mut App) + 'static>;

pub fn icon(icon: Icon, color: Hsla, size: gpui::Pixels) -> impl IntoElement {
    svg()
        .path(icon.path())
        .size(size)
        .flex_none()
        .text_color(color)
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Variant {
    Accent,
    #[default]
    Standard,
    Subtle,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Size {
    Sm,
    #[default]
    Md,
    Lg,
}

impl Size {
    fn height(self) -> gpui::Pixels {
        match self {
            Size::Sm => CONTROL_SM,
            Size::Md => CONTROL_MD,
            Size::Lg => CONTROL_LG,
        }
    }
}

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: Option<SharedString>,
    icon: Option<Icon>,
    variant: Variant,
    size: Size,
    disabled: bool,
    selected: bool,
    full_width: bool,
    critical: bool,
    on_click: Option<ClickHandler>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: Some(label.into()),
            icon: None,
            variant: Variant::Standard,
            size: Size::Md,
            disabled: false,
            selected: false,
            full_width: false,
            critical: false,
            on_click: None,
        }
    }

    /// Icon-only button.
    pub fn icon(id: impl Into<ElementId>, icon: Icon) -> Self {
        let mut button = Self::new(id, "");
        button.label = None;
        button.icon = Some(icon);
        button.variant = Variant::Subtle;
        button
    }

    pub fn with_icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn accent(mut self) -> Self {
        self.variant = Variant::Accent;
        self
    }
    pub fn subtle(mut self) -> Self {
        self.variant = Variant::Subtle;
        self
    }
    pub fn standard(mut self) -> Self {
        self.variant = Variant::Standard;
        self
    }
    pub fn size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }
    pub fn small(self) -> Self {
        self.size(Size::Sm)
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    /// Pressed/toggled-on or current-page state.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }
    /// Destructive standard button: critical text.
    pub fn critical(mut self) -> Self {
        self.critical = true;
        self
    }
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let height = self.size.height();
        let icon_only = self.label.is_none();
        let (bg, hover, border, fg) = if self.disabled {
            (
                theme.surface_sunken,
                theme.surface_sunken,
                theme.surface_sunken,
                theme.ink_disabled,
            )
        } else {
            match self.variant {
                Variant::Accent => (
                    theme.accent,
                    theme.accent_hover,
                    theme.accent,
                    theme.on_accent,
                ),
                Variant::Standard => (
                    theme.surface_raised,
                    theme.surface_hover,
                    theme.stroke,
                    if self.critical {
                        theme.critical
                    } else {
                        theme.ink
                    },
                ),
                Variant::Subtle if self.selected => (
                    theme.accent_soft,
                    theme.accent_soft,
                    theme.accent_soft,
                    theme.accent,
                ),
                Variant::Subtle => (
                    gpui::transparent_black(),
                    theme.surface_hover,
                    gpui::transparent_black(),
                    if self.critical {
                        theme.critical
                    } else {
                        theme.ink
                    },
                ),
            }
        };
        let border = if self.selected && self.variant == Variant::Standard {
            theme.accent
        } else {
            border
        };
        let text_size = if self.size == Size::Sm {
            TEXT_CAPTION
        } else {
            TEXT_BODY
        };
        let mut el = div()
            .id(self.id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(SPACE_2)
            .h(height)
            .rounded(RADIUS_SM)
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_color(fg)
            .text_size(text_size)
            .when(self.variant == Variant::Accent, |el| {
                el.font_weight(gpui::FontWeight::SEMIBOLD)
            })
            .when(icon_only, |el| el.w(height))
            .when(!icon_only, |el| {
                el.px(if self.size == Size::Sm {
                    SPACE_2
                } else if self.size == Size::Lg {
                    SPACE_4
                } else {
                    SPACE_3
                })
            })
            .when(self.full_width, |el| el.w_full())
            .when(!self.disabled, |el| {
                el.hover(move |style| style.bg(hover)).cursor_pointer()
            });
        if let Some(i) = self.icon {
            el = el.child(icon(i, fg, px(16.)));
        }
        if let Some(label) = self.label {
            el = el.child(div().whitespace_nowrap().child(label));
        }
        if let (Some(handler), false) = (self.on_click, self.disabled) {
            el = el.on_click(move |event, window, cx| {
                cx.stop_propagation();
                handler(event, window, cx)
            });
        }
        el
    }
}

/// Latch toggle switch with a label.
#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    label: SharedString,
    checked: bool,
    disabled: bool,
    on_toggle: Option<ToggleHandler>,
}

impl Switch {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, checked: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked,
            disabled: false,
            on_toggle: None,
        }
    }
    pub fn on_toggle(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let (track, border, thumb) = if self.checked {
            (theme.accent, theme.accent, theme.on_accent)
        } else {
            (theme.surface_sunken, theme.stroke_control, theme.ink_muted)
        };
        let checked = self.checked;
        let mut el = div()
            .id(self.id)
            .flex()
            .items_center()
            .gap(SPACE_3)
            .text_size(TEXT_BODY)
            .text_color(if self.disabled {
                theme.ink_disabled
            } else {
                theme.ink
            })
            .child(
                div()
                    .flex_none()
                    .w(px(40.))
                    .h(px(20.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(border)
                    .bg(track)
                    .child(
                        div()
                            .absolute()
                            .top(px(3.))
                            .left(if checked { px(23.) } else { px(3.) })
                            .size(px(12.))
                            .rounded(px(6.))
                            .bg(thumb),
                    ),
            )
            .child(self.label);
        if let (Some(handler), false) = (self.on_toggle, self.disabled) {
            el = el
                .cursor_pointer()
                .on_click(move |_, window, cx| handler(!checked, window, cx));
        }
        el
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Accent,
    Success,
    Caution,
    Critical,
}

impl Tone {
    pub fn color(self, theme: &Theme) -> Hsla {
        match self {
            Tone::Neutral => theme.ink_muted,
            Tone::Accent => theme.accent,
            Tone::Success => theme.success,
            Tone::Caution => theme.caution,
            Tone::Critical => theme.critical,
        }
    }
    pub fn icon(self) -> Option<Icon> {
        match self {
            Tone::Success => Some(Icon::Check),
            Tone::Caution => Some(Icon::Warning),
            Tone::Critical => Some(Icon::Error),
            _ => None,
        }
    }
}

/// Status word paired with an icon (Latch InfoBadge).
pub fn badge(tone: Tone, label: impl Into<SharedString>, cx: &App) -> Div {
    let theme = cx.theme();
    let color = tone.color(theme);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_1)
        .h(px(22.))
        .px(SPACE_2)
        .rounded(RADIUS_XS)
        .border_1()
        .border_color(theme.stroke)
        .bg(theme.surface_raised)
        .text_size(TEXT_CAPTION)
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(color)
        .whitespace_nowrap()
        .when_some(tone.icon(), |el, i| el.child(icon(i, color, px(12.))))
        .child(label.into())
}

/// Horizontal fill meter (`fraction` 0..=1).
pub fn meter(fraction: f32, width: gpui::Pixels, cx: &App) -> Div {
    let theme = cx.theme();
    let fraction = fraction.clamp(0., 1.);
    let color = if fraction > 0.9 {
        theme.caution
    } else {
        theme.accent
    };
    div()
        .flex_none()
        .w(width)
        .h(px(6.))
        .rounded(px(3.))
        .bg(theme.surface_sunken)
        .overflow_hidden()
        .child(div().h_full().w(width * fraction).bg(color))
}

/// A row of mutually exclusive choices. `options` are (value, label).
pub fn segmented<T: Clone + PartialEq + 'static>(
    id: impl Into<SharedString>,
    options: Vec<(T, SharedString)>,
    selected: &T,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let theme = *cx.theme();
    let id: SharedString = id.into();
    let on_select = std::rc::Rc::new(on_select);
    div()
        .flex()
        .flex_wrap()
        .gap(px(2.))
        .p(px(2.))
        .rounded(RADIUS_SM)
        .bg(theme.surface_sunken)
        .children(
            options
                .into_iter()
                .enumerate()
                .map(|(index, (value, label))| {
                    let active = &value == selected;
                    let on_select = on_select.clone();
                    div()
                        .id(ElementId::Name(format!("{id}-{index}").into()))
                        .h(px(28.))
                        .px(SPACE_3)
                        .flex()
                        .items_center()
                        .rounded(px(5.))
                        .text_size(TEXT_BODY)
                        .cursor_pointer()
                        .when(active, |el| {
                            el.bg(theme.surface_raised)
                                .text_color(theme.ink)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .border_1()
                                .border_color(theme.stroke)
                        })
                        .when(!active, |el| {
                            el.text_color(theme.ink_muted)
                                .hover(move |s| s.text_color(theme.ink))
                        })
                        .on_click(move |_, window, cx| on_select(value.clone(), window, cx))
                        .child(label)
                }),
        )
}

/// Card on surface-raised with a hairline edge.
pub fn card(cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .flex_col()
        .gap(SPACE_3)
        .p(SPACE_4)
        .rounded(RADIUS_MD)
        .border_1()
        .border_color(theme.stroke)
        .bg(theme.surface_raised)
}

/// Callout used for approvals, errors and suggestions.
pub fn callout(tone: Tone, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .px(SPACE_4)
        .py(SPACE_3)
        .rounded(RADIUS_MD)
        .border_1()
        .border_color(if tone == Tone::Neutral {
            theme.stroke
        } else {
            theme.stroke_control
        })
        .bg(theme.surface_raised)
}

pub fn caption(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(TEXT_CAPTION)
        .line_height(px(16.))
        .text_color(cx.theme().ink_muted)
        .child(text.into())
}

pub fn body_muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(TEXT_BODY)
        .line_height(px(20.))
        .text_color(cx.theme().ink_muted)
        .child(text.into())
}

pub fn strong(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(TEXT_BODY)
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(text.into())
}

pub fn subtitle(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(TEXT_SUBTITLE)
        .line_height(px(28.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(text.into())
}

pub fn title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(TEXT_TITLE)
        .line_height(px(36.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(text.into())
}

pub fn mono(text: impl Into<SharedString>) -> Div {
    div()
        .font_family(FONT_MONO)
        .text_size(px(13.))
        .child(text.into())
}

/// A labelled settings row: label + help on the left, control on the right.
pub fn setting_row(
    label: impl Into<SharedString>,
    help: Option<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap(SPACE_4)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(div().text_size(TEXT_BODY).child(label.into()))
                .when_some(help, |el, help| el.child(caption(help, cx))),
        )
        .child(control)
}

pub fn divider(cx: &App) -> Div {
    div().h(px(1.)).w_full().bg(cx.theme().stroke)
}

/// Numeric stepper used where a slider would be (temperature, limits).
pub fn stepper(
    id: impl Into<SharedString>,
    value: SharedString,
    on_decrement: impl Fn(&mut Window, &mut App) + 'static,
    on_increment: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let id: SharedString = id.into();
    div()
        .flex()
        .items_center()
        .gap(SPACE_1)
        .child(
            Button::icon(ElementId::Name(format!("{id}-dec").into()), Icon::Minus)
                .standard()
                .small()
                .on_click(move |_, w, cx| on_decrement(w, cx)),
        )
        .child(
            div()
                .min_w(px(56.))
                .flex()
                .justify_center()
                .font_family(FONT_MONO)
                .text_size(px(13.))
                .text_color(cx.theme().ink)
                .child(value),
        )
        .child(
            Button::icon(ElementId::Name(format!("{id}-inc").into()), Icon::Plus)
                .standard()
                .small()
                .on_click(move |_, w, cx| on_increment(w, cx)),
        )
}

/// Scrollable column helper.
pub fn scroll_column(id: impl Into<ElementId>) -> Stateful<Div> {
    div().id(id).flex().flex_col().min_h_0().overflow_y_scroll()
}

pub fn any(el: impl IntoElement) -> AnyElement {
    el.into_any_element()
}
