//! Modal dialogs over the current surface.

use super::Root;
use crate::assets::Icon;
use crate::components::*;
use crate::state::Modal;
use crate::theme::*;
use gpui::{div, prelude::*, px, Context, Div, Window};

impl Root {
    pub(crate) fn render_dialog(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = *cx.theme();
        let modal = self.state.read(cx).modal.clone();
        let body = match modal {
            Some(Modal::RenameSession { session_id }) => self.rename_dialog(session_id, cx),
            Some(Modal::DeleteSession { session_id, title }) => {
                self.delete_dialog(session_id, title, cx)
            }
            Some(Modal::QuitWithTasks { tasks, busy, error }) => {
                self.quit_dialog(tasks, busy, error, cx)
            }
            None => div(),
        };
        div()
            .id("scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(SPACE_4)
            .bg(theme.scrim)
            .occlude()
            .child(
                div()
                    .w(px(460.))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap(SPACE_4)
                    .p(SPACE_6)
                    .rounded(RADIUS_LG)
                    .bg(theme.surface_raised)
                    .border_1()
                    .border_color(theme.stroke)
                    .shadow_lg()
                    .child(body),
            )
    }

    fn dialog_buttons(&self, confirm: Button, cx: &Context<Self>) -> Div {
        let _ = cx;
        let state = self.state.clone();
        div()
            .flex()
            .justify_end()
            .gap(SPACE_2)
            .child(
                Button::new("dialog-cancel", "Cancel").on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| {
                        s.modal = None;
                        cx.notify();
                    })
                }),
            )
            .child(confirm)
    }

    fn rename_dialog(&self, session_id: String, cx: &mut Context<Self>) -> Div {
        let state = self.state.clone();
        let input = self.dialog_input.clone();
        div()
            .flex()
            .flex_col()
            .gap(SPACE_4)
            .child(subtitle("Rename conversation"))
            .child(self.dialog_input.clone())
            .child(
                self.dialog_buttons(
                    Button::new("dialog-rename", "Rename")
                        .accent()
                        .on_click(move |_, _, cx| {
                            let title = input.read(cx).text().trim().to_string();
                            if title.is_empty() {
                                return;
                            }
                            state.update(cx, |s, cx| {
                                s.rename_session(session_id.clone(), title, cx)
                            });
                        }),
                    cx,
                ),
            )
    }

    fn delete_dialog(&self, session_id: String, title: String, cx: &mut Context<Self>) -> Div {
        let state = self.state.clone();
        let input = self.dialog_input.clone();
        let typed = self.dialog_input.read(cx).text().trim() == "DELETE";
        div()
            .flex()
            .flex_col()
            .gap(SPACE_3)
            .child(subtitle("Delete conversation?"))
            .child(body_muted(
                format!(
                    "\u{201c}{title}\u{201d} and its messages, summaries, session memories and pending memory suggestions are removed for good. Branches made from it stay."
                ),
                cx,
            ))
            .child(caption("Type DELETE to confirm.", cx))
            .child(self.dialog_input.clone())
            .child(self.dialog_buttons(
                Button::new("dialog-delete", "Delete").critical().disabled(!typed).on_click(move |_, _, cx| {
                    let confirmation = input.read(cx).text().trim().to_string();
                    state.update(cx, |s, cx| s.delete_session(session_id.clone(), confirmation, cx));
                }),
                cx,
            ))
    }

    fn quit_dialog(
        &self,
        tasks: Vec<piertanova_memory::ScheduledTaskRecord>,
        busy: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = *cx.theme();
        let keep = self.state.clone();
        let quit = self.state.clone();
        let count = tasks.len();
        div()
            .flex()
            .flex_col()
            .gap(SPACE_3)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(icon(Icon::Warning, theme.caution, px(18.)))
                    .child(subtitle("Agent tasks are scheduled")),
            )
            .child(body_muted(
                format!(
                    "Quitting stops {count} agent task{}. Scheduled system commands keep running through the OS; agent prompts need Piertanova running.",
                    if count == 1 { "" } else { "s" }
                ),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_2)
                    .max_h(px(220.))
                    .children(tasks.into_iter().take(8).map(|task| {
                        div()
                            .flex()
                            .flex_col()
                            .p(SPACE_2)
                            .rounded(RADIUS_SM)
                            .bg(theme.surface_sunken)
                            .child(div().text_size(TEXT_BODY).child(if task.description.is_empty() { task.payload.clone() } else { task.description.clone() }))
                            .child(caption(format!("{} · {}", task.schedule_type, task.schedule_expr), cx))
                    })),
            )
            .when_some(error, |el, error| el.child(div().text_size(TEXT_CAPTION).text_color(theme.critical).child(error)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(SPACE_2)
                    .child(Button::new("quit-keep", "Keep running in tray").disabled(busy).on_click(move |_, _, cx| keep.update(cx, |s, cx| s.keep_running(cx))))
                    .child(
                        Button::new("quit-now", if busy { "Quitting…" } else { "Stop tasks and quit" })
                            .critical()
                            .disabled(busy)
                            .on_click(move |_, _, cx| quit.update(cx, |s, cx| s.quit_now(cx))),
                    ),
            )
    }
}
