//! Docked window: navigation rail, sessions, and the conversation or a
//! library section.

use super::composer::id;
use super::Root;
use crate::assets::Icon;
use crate::components::*;
use crate::state::{Modal, Mode, Section};
use crate::theme::*;
use gpui::{div, prelude::*, px, AnyElement, Context, Div, FontWeight, MouseButton, Window};

const RAIL: [(Section, Icon, &str); 5] = [
    (Section::Chat, Icon::Chat, "Chat"),
    (Section::Knowledge, Icon::Book, "Knowledge"),
    (Section::Memory, Icon::Memory, "Memory"),
    (Section::Skills, Icon::Skills, "Skills"),
    (Section::Schedule, Icon::Clock, "Scheduled Tasks"),
];

/// Window chrome: a draggable title strip above `content`.
pub(crate) fn frame(content: AnyElement, root: &Root, cx: &mut Context<Root>) -> Div {
    let theme = *cx.theme();
    let to_bar = root.state.clone();
    let hide = root.state.clone();
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme.surface)
        .child(
            div()
                .id("title-strip")
                .flex()
                .flex_none()
                .items_center()
                .h(px(40.))
                .pl(if cfg!(target_os = "macos") {
                    px(84.)
                } else {
                    SPACE_3
                })
                .pr(SPACE_2)
                .gap(SPACE_2)
                .border_b_1()
                .border_color(theme.stroke)
                .on_mouse_down(MouseButton::Left, |event, window, _| {
                    if event.click_count == 2 {
                        window.zoom_window();
                    } else {
                        crate::shell::native::begin_drag(window);
                    }
                })
                .child(icon(Icon::Chat, theme.accent, px(16.)))
                .child(
                    div()
                        .text_size(TEXT_BODY)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Pivon"),
                )
                .child(div().flex_1())
                .child(
                    Button::icon("strip-bar", Icon::Minus)
                        .subtle()
                        .small()
                        .on_click(move |_, _, cx| {
                            to_bar.update(cx, |s, cx| s.set_mode(Mode::InputBar, cx))
                        }),
                )
                .when(!cfg!(target_os = "macos"), |el| {
                    el.child(
                        Button::icon("strip-hide", Icon::Close)
                            .subtle()
                            .small()
                            .on_click(move |_, _, cx| hide.update(cx, |s, cx| s.hide(cx))),
                    )
                }),
        )
        .child(div().flex().flex_col().flex_1().min_h_0().child(content))
}

impl Root {
    fn rail(&self, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let current = self.state.read(cx).section;
        let settings = self.state.clone();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .w(px(64.))
            .py(SPACE_3)
            .gap(SPACE_1)
            .border_r_1()
            .border_color(theme.stroke)
            .children(RAIL.iter().map(|(section, glyph, label)| {
                let state = self.state.clone();
                let section = *section;
                let active = section == current;
                div()
                    .id(id("rail", label))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(2.))
                    .w(px(56.))
                    .py(SPACE_2)
                    .rounded(RADIUS_MD)
                    .cursor_pointer()
                    .when(active, |el| el.bg(theme.accent_soft))
                    .when(!active, |el| el.hover(move |s| s.bg(theme.surface_hover)))
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.show_section(section, cx)))
                    .child(icon(
                        *glyph,
                        if active {
                            theme.accent
                        } else {
                            theme.ink_muted
                        },
                        px(18.),
                    ))
                    .child(
                        div()
                            .text_size(px(10.))
                            .line_height(px(12.))
                            .text_center()
                            .text_color(if active {
                                theme.accent
                            } else {
                                theme.ink_muted
                            })
                            .child(*label),
                    )
            }))
            .child(div().flex_1())
            .child(
                Button::icon("rail-settings", Icon::Settings)
                    .subtle()
                    .on_click(move |_, _, cx| settings.update(cx, |s, cx| s.open_settings(cx))),
            )
    }

    fn sessions(&self, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let state = self.state.read(cx);
        let active = state.active_session.clone();
        let titles: std::collections::HashMap<String, String> = state
            .sessions
            .iter()
            .map(|s| (s.id.clone(), s.title.clone()))
            .collect();
        let streaming: std::collections::HashSet<String> = state
            .streams
            .iter()
            .filter(|(_, s)| !s.terminal)
            .map(|(k, _)| k.clone())
            .collect();
        let day_start = {
            let now = chrono::Local::now();
            let midnight = now.date_naive().and_hms_opt(0, 0, 0).unwrap_or_default();
            midnight
                .and_local_timezone(chrono::Local)
                .single()
                .map(|t| t.timestamp() as u64)
                .unwrap_or(0)
        };
        let sessions = state.sessions.clone();
        let new_session = self.state.clone();
        let mut list = scroll_column("sessions").flex_1().px(SPACE_2).gap(px(2.));
        let mut heading = None;
        for session in sessions {
            let ts = if session.updated_at > 10_000_000_000 {
                session.updated_at / 1000
            } else {
                session.updated_at
            };
            let group = if ts >= day_start { "Today" } else { "Earlier" };
            if heading != Some(group) {
                heading = Some(group);
                list = list.child(
                    div()
                        .pt(SPACE_3)
                        .pb(SPACE_1)
                        .px(SPACE_2)
                        .child(caption(group, cx)),
                );
            }
            let selected = session.id == active;
            let select = self.state.clone();
            let rename = self.state.clone();
            let delete = self.state.clone();
            let dialog = self.dialog_input.clone();
            let sid = session.id.clone();
            let title = session.title.clone();
            let parent = session
                .parent_session_id
                .as_ref()
                .and_then(|p| titles.get(p))
                .cloned();
            let busy = streaming.contains(&session.id);
            list = list.child(
                div()
                    .id(id("session", &session.id))
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .px(SPACE_2)
                    .py(px(6.))
                    .rounded(RADIUS_SM)
                    .cursor_pointer()
                    .when(selected, |el| {
                        el.bg(theme.surface_raised)
                            .border_1()
                            .border_color(theme.stroke)
                    })
                    .when(!selected, |el| el.hover(move |s| s.bg(theme.surface_hover)))
                    .on_click({
                        let sid = sid.clone();
                        move |_, _, cx| select.update(cx, |s, cx| s.select_session(sid.clone(), cx))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(TEXT_BODY)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(session.title.clone()),
                            )
                            .when_some(parent, |el, parent| {
                                el.child(caption(format!("Branched from {parent}"), cx))
                            })
                            .when(session.is_summarizing, |el| {
                                el.child(caption("Summarizing…", cx))
                            }),
                    )
                    .when(busy, |el| {
                        el.child(icon(Icon::Thinking, theme.accent, px(12.)))
                    })
                    .when(selected, |el| {
                        let sid2 = sid.clone();
                        let title2 = title.clone();
                        el.child(
                            Button::icon(id("rename", &sid), Icon::More)
                                .subtle()
                                .small()
                                .on_click(move |_, window, cx| {
                                    dialog.update(cx, |i, cx| i.set_text(title.clone(), cx));
                                    dialog.read(cx).focus(window);
                                    rename.update(cx, |s, cx| {
                                        s.modal = Some(Modal::RenameSession {
                                            session_id: sid.clone(),
                                        });
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::icon(id("delete", &sid2), Icon::Trash)
                                .subtle()
                                .small()
                                .on_click(move |_, _, cx| {
                                    delete.update(cx, |s, cx| {
                                        s.modal = Some(Modal::DeleteSession {
                                            session_id: sid2.clone(),
                                            title: title2.clone(),
                                        });
                                        cx.notify();
                                    });
                                }),
                        )
                    }),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(260.))
            .border_r_1()
            .border_color(theme.stroke)
            .child(
                div().p(SPACE_3).child(
                    Button::new("new-session", "New conversation")
                        .with_icon(Icon::Plus)
                        .full_width()
                        .on_click(move |_, _, cx| {
                            new_session.update(cx, |s, cx| s.new_session(cx))
                        }),
                ),
            )
            .child(list)
    }

    fn chat_pane(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let title = self.state.read(cx).active_title();
        let handoff_state = self.state.clone();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(SPACE_3)
                    .h(px(52.))
                    .px(SPACE_6)
                    .border_b_1()
                    .border_color(theme.stroke)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(TEXT_SUBTITLE)
                            .line_height(px(28.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(marquee("docked-title", title)),
                    )
                    .child(
                        Button::new("open-handoff-brief", "Handoff Brief")
                            .subtle()
                            .small()
                            .on_click(move |_, _, cx| {
                                handoff_state.update(cx, |s, cx| s.open_handoff_brief(cx));
                            }),
                    )
                    .child(self.context_meter(cx)),
            )
            .child(
                scroll_column("docked-scroll").flex_1().child(
                    // A centred row whose column grows to 760: auto margins
                    // alone shrank the column to its content, so a short
                    // chat sat narrow and off-centre until a long one
                    // widened it.
                    div().flex().justify_center().child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(760.))
                            .px(SPACE_6)
                            .py(SPACE_5)
                            .child(self.render_transcript(true, cx)),
                    ),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .px(SPACE_6)
                    .pb(SPACE_4)
                    .pt(SPACE_2)
                    .child(
                        div()
                            .w_full()
                            .max_w(px(760.))
                            .flex()
                            .flex_col()
                            .gap(SPACE_2)
                            .child(self.composer_box(false, cx))
                            .child(self.status_line(cx)),
                    ),
            )
    }

    pub(crate) fn render_docked(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state = self.state.read(cx);
        let section = state.section;
        let interrupted_batch = if !state.interrupted_batch_dismissed {
            state.interrupted_batch.clone()
        } else {
            None
        };
        let main = if section == Section::Chat {
            any(div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(self.sessions(cx))
                .child(self.chat_pane(cx)))
        } else {
            self.library.view(section)
        };
        let theme = *cx.theme();
        let banner = interrupted_batch.map(|batch| {
            let batch_id = batch.batch_id.clone();
            let open_state = self.state.clone();
            let dismiss_state = self.state.clone();
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(SPACE_2)
                .px(SPACE_4)
                .py(SPACE_2)
                .border_b_1()
                .border_color(theme.stroke)
                .bg(theme.surface_raised)
                .child(icon(Icon::Warning, theme.caution, px(16.)))
                .child(div().flex_1().child(caption(
                    format!(
                        "Interrupted file batch ({}) — inspect or safely undo changes in Settings > Data and backup.",
                        batch.batch_id
                    ),
                    cx,
                )))
                .child(
                    Button::new("inspect-interrupted-batch", "Inspect in Settings")
                        .small()
                        .on_click(move |_, _, cx| {
                            open_state.update(cx, |s, cx| {
                                s.open_batch_in_settings(batch_id.clone(), cx);
                            });
                        }),
                )
                .child(
                    Button::icon("dismiss-interrupted-batch", Icon::Close)
                        .subtle()
                        .small()
                        .on_click(move |_, _, cx| {
                            dismiss_state.update(cx, |s, cx| s.dismiss_interrupted_batch(cx));
                        }),
                )
        });
        let body = div().flex().flex_1().min_h_0().child(self.rail(cx)).child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .when_some(banner, |el, banner| el.child(banner))
                .child(main),
        );
        frame(any(body), self, cx)
    }
}
