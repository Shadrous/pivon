//! Tray grown from the summon bar while an answer streams.

use super::bar::grip;
use super::Root;
use crate::assets::Icon;
use crate::components::*;
use crate::state::Mode;
use crate::theme::*;
use gpui::{div, prelude::*, Context, Window};

impl Root {
    pub(crate) fn render_working(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = *cx.theme();
        let title = self.state.read(cx).active_title();
        let s_dock = self.state.clone();
        let s_bar = self.state.clone();
        let s_settings = self.state.clone();
        div().size_full().p(gpui::px(2.)).child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .rounded(RADIUS_LG)
                .overflow_hidden()
                .bg(theme.surface)
                .border_1()
                .border_color(theme.stroke)
                .shadow_lg()
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(SPACE_2)
                        .h(gpui::px(48.))
                        .px(SPACE_3)
                        .border_b_1()
                        .border_color(theme.stroke)
                        .child(grip("working-grip", false, cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .child(strong(title)),
                        )
                        .child(self.context_meter(cx))
                        .child(
                            Button::icon("working-settings", Icon::Settings)
                                .subtle()
                                .on_click(move |_, _, cx| {
                                    s_settings.update(cx, |s, cx| s.open_settings(cx))
                                }),
                        )
                        .child(Button::icon("working-dock", Icon::Dock).subtle().on_click(
                            move |_, _, cx| s_dock.update(cx, |s, cx| s.set_mode(Mode::Docked, cx)),
                        ))
                        .child(
                            Button::icon("working-collapse", Icon::Minus)
                                .subtle()
                                .on_click(move |_, _, cx| {
                                    s_bar.update(cx, |s, cx| s.set_mode(Mode::InputBar, cx))
                                }),
                        ),
                )
                .child(
                    scroll_column("working-scroll")
                        .flex_1()
                        .p(SPACE_4)
                        .child(self.render_transcript(false, cx)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .gap(SPACE_2)
                        .p(SPACE_3)
                        .border_t_1()
                        .border_color(theme.stroke)
                        .child(self.composer_box(cx))
                        .child(self.status_line(cx)),
                ),
        )
    }
}
