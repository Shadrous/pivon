//! Summon bar and the composer controls shared by every surface.

use super::Root;
use crate::assets::Icon;
use crate::components::*;
use crate::state::Mode;
use crate::theme::*;
use gpui::{div, prelude::*, px, Context, Div, MouseButton, SharedString, Window};

/// Drag handle that moves the window.
pub(crate) fn grip(id: &'static str, vertical: bool, cx: &Context<Root>) -> impl IntoElement {
    let muted = cx.theme().ink_muted;
    div()
        .id(id)
        .flex_none()
        .w(px(20.))
        .h(CONTROL_MD)
        .flex()
        .items_center()
        .justify_center()
        .cursor_grab()
        .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
        .child(icon(
            if vertical {
                Icon::GripVertical
            } else {
                Icon::Grip
            },
            muted,
            px(14.),
        ))
}

/// A compact two-state chip (Thinking, Web).
pub(crate) fn chip(
    id: &'static str,
    glyph: Icon,
    label: &'static str,
    on: bool,
    on_toggle: impl Fn(&mut gpui::App) + 'static,
    cx: &Context<Root>,
) -> impl IntoElement {
    let theme = *cx.theme();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_1)
        .h(CONTROL_SM)
        .px(SPACE_2)
        .rounded(RADIUS_SM)
        .border_1()
        .text_size(TEXT_CAPTION)
        .cursor_pointer()
        .when(on, |el| {
            el.bg(theme.accent_soft)
                .border_color(theme.accent)
                .text_color(theme.accent)
        })
        .when(!on, |el| {
            el.border_color(theme.stroke)
                .text_color(theme.ink_muted)
                .hover(move |s| s.bg(theme.surface_hover))
        })
        .on_click(move |_, _, cx| on_toggle(cx))
        .child(icon(
            glyph,
            if on { theme.accent } else { theme.ink_muted },
            px(12.),
        ))
        .child(label)
}

impl Root {
    pub(crate) fn mode_toggles(&self, cx: &Context<Self>) -> Div {
        let config = &self.state.read(cx).config;
        let thinking = !config.disable_thinking;
        let web = config.internet_enabled;
        let s1 = self.state.clone();
        let s2 = self.state.clone();
        div()
            .flex()
            .gap(SPACE_1)
            .child(chip(
                "toggle-thinking",
                Icon::Thinking,
                "Thinking",
                thinking,
                move |cx| {
                    s1.update(cx, |s, cx| {
                        s.update_quick_config(|c| c.disable_thinking = thinking, cx)
                    })
                },
                cx,
            ))
            .child(chip(
                "toggle-web",
                Icon::Globe,
                "Web",
                web,
                move |cx| {
                    s2.update(cx, |s, cx| {
                        s.update_quick_config(|c| c.internet_enabled = !web, cx)
                    })
                },
                cx,
            ))
    }

    /// Send, or Stop while the displayed session is generating.
    pub(crate) fn send_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let generating = self
            .state
            .read(cx)
            .active_stream()
            .is_some_and(|s| s.generating);
        let state = self.state.clone();
        let composer = self.composer.clone();
        if generating {
            Button::icon("stop", Icon::Stop)
                .standard()
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.stop(cx)))
        } else {
            Button::icon("send", Icon::Send)
                .accent()
                .on_click(move |_, _, cx| {
                    let text = composer.read(cx).text().to_string();
                    if state.update(cx, |s, cx| s.submit(text, cx)) {
                        composer.update(cx, |i, cx| i.clear(cx));
                    }
                })
        }
    }

    /// Composer box used by the tray and the docked window.
    pub(crate) fn composer_box(&self, cx: &Context<Self>) -> Div {
        let theme = *cx.theme();
        div()
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .p(SPACE_2)
            .rounded(RADIUS_LG)
            .border_1()
            .border_color(theme.stroke)
            .bg(theme.surface_raised)
            .child(self.composer.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(self.mode_toggles(cx))
                    .child(div().flex_1())
                    .child(self.send_button(cx)),
            )
    }

    pub(crate) fn status_line(&self, cx: &Context<Self>) -> Div {
        let theme = *cx.theme();
        let state = self.state.read(cx);
        let status = &state.status;
        let (tone, label) = if let Some(error) = &status.storage_error {
            (Tone::Critical, format!("Storage unavailable: {error}"))
        } else if let Some(error) = &status.lifecycle_error {
            (Tone::Critical, error.clone())
        } else if status.is_sleeping {
            (Tone::Neutral, "Sleeping".to_string())
        } else if status.is_model_loaded {
            (Tone::Success, "Ready".to_string())
        } else {
            (Tone::Neutral, "Model loads on first message".to_string())
        };
        let mut detail = Vec::new();
        if let Some(mb) = status.vram_allocated_mb {
            detail.push(format!("{:.1} GB VRAM", mb as f64 / 1024.0));
        }
        if state.config.auto_sleep_enabled {
            detail.push(format!(
                "sleeps after {} min idle",
                state.config.sleep_inactivity_minutes
            ));
        }
        if status.is_summarizing {
            detail.push("summarizing history".into());
        }
        let sleeping = status.is_sleeping;
        let s = self.state.clone();
        div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(badge(tone, label, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(caption(detail.join(" · "), cx)),
            )
            .child(
                Button::new("sleep", if sleeping { "Wake" } else { "Sleep" })
                    .with_icon(if sleeping { Icon::Sun } else { Icon::Moon })
                    .subtle()
                    .small()
                    .on_click(move |_, _, cx| s.update(cx, |s, cx| s.toggle_sleep(cx))),
            )
            .text_color(theme.ink_muted)
    }

    pub(crate) fn render_bar(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = *cx.theme();
        let to_dock = self.state.clone();
        let to_settings = self.state.clone();
        let generating = self.state.read(cx).active_stream().is_some();
        let to_working = self.state.clone();
        div().size_full().p(px(6.)).child(
            div()
                .size_full()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .px(SPACE_2)
                .rounded(RADIUS_XL)
                .bg(theme.surface_raised)
                .border_1()
                .border_color(theme.stroke)
                .shadow_lg()
                .child(grip("bar-grip", true, cx))
                .child(div().flex_1().min_w_0().child(self.composer.clone()))
                .child(self.mode_toggles(cx))
                .when(generating, |el| {
                    el.child(
                        Button::icon("show-working", Icon::ChevronRight)
                            .subtle()
                            .on_click(move |_, _, cx| {
                                to_working.update(cx, |s, cx| s.set_mode(Mode::Working, cx))
                            }),
                    )
                })
                .child(
                    Button::icon("bar-dock", Icon::Dock)
                        .subtle()
                        .on_click(move |_, _, cx| {
                            to_dock.update(cx, |s, cx| s.set_mode(Mode::Docked, cx))
                        }),
                )
                .child(
                    Button::icon("bar-settings", Icon::Settings)
                        .subtle()
                        .on_click(move |_, _, cx| {
                            to_settings.update(cx, |s, cx| s.open_settings(cx))
                        }),
                )
                .child(self.send_button(cx)),
        )
    }

    /// Used/total context with a breakdown on click.
    pub(crate) fn context_meter(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let state = self.state.read(cx);
        let Some(stats) = state.context.clone() else {
            return div();
        };
        let used = if stats.request_accounted {
            stats.request_total_tokens
        } else {
            stats.assembled_tokens
        };
        let total = stats.total_context.max(1);
        let short = |n: usize| {
            if n >= 1000 {
                format!("{:.1}K", n as f64 / 1000.0)
            } else {
                n.to_string()
            }
        };
        let open = self.show_context;
        let rows: Vec<(&str, usize)> = vec![
            ("System prompt", stats.system_tokens),
            ("Tool schemas", stats.tool_schema_tokens),
            ("Loaded skills", stats.skills_tokens),
            ("Conversation", stats.convo_tokens),
            ("Summaries", stats.summary_tokens),
            ("Memories", stats.explicit_memory_tokens),
            ("Retrieved knowledge", stats.injected_tokens),
            (
                "Reserved for the answer",
                stats.effective_generation_reserve,
            ),
        ];
        div()
            .relative()
            .child(
                div()
                    .id("context-meter")
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .cursor_pointer()
                    .on_click(cx.listener(|root, _, _, cx| {
                        root.show_context = !root.show_context;
                        cx.notify();
                    }))
                    .child(meter(used as f32 / total as f32, px(56.), cx))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(TEXT_CAPTION)
                            .text_color(theme.ink_muted)
                            .child(format!("{} / {}", short(used), short(total))),
                    ),
            )
            .when(open, |el| {
                el.child(
                    div()
                        .absolute()
                        .top(px(28.))
                        .right_0()
                        .w(px(280.))
                        .p(SPACE_3)
                        .flex()
                        .flex_col()
                        .gap(SPACE_1)
                        .rounded(RADIUS_MD)
                        .bg(theme.surface_raised)
                        .border_1()
                        .border_color(theme.stroke)
                        .shadow_lg()
                        .child(strong("Context window"))
                        .children(rows.into_iter().map(|(label, value)| {
                            div()
                                .flex()
                                .text_size(TEXT_CAPTION)
                                .child(div().flex_1().text_color(theme.ink_muted).child(label))
                                .child(div().font_family(FONT_MONO).child(value.to_string()))
                        }))
                        .child(caption(
                            format!(
                                "{} of {} messages included{}",
                                stats.included_history_messages,
                                stats.total_branch_messages,
                                if stats.request_fits_context || !stats.request_accounted {
                                    ""
                                } else {
                                    ". The next request does not fit."
                                }
                            ),
                            cx,
                        )),
                )
            })
    }
}

pub(crate) fn id(prefix: &str, value: impl std::fmt::Display) -> SharedString {
    SharedString::from(format!("{prefix}-{value}"))
}
