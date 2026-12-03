//! Modal dialogs over the current surface.

use super::Root;
use crate::assets::Icon;
use crate::components::*;
use crate::state::Modal;
use crate::theme::*;
use chrono::{DateTime, Utc};
use gpui::{div, prelude::*, px, ClipboardItem, Context, Div, FontWeight, SharedString, Window};
use pivon_memory::MemoryScope;

impl Root {
    pub(crate) fn render_dialog(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = *cx.theme();
        let modal = self.state.read(cx).modal.clone();
        let wide = matches!(
            modal,
            Some(Modal::HandoffBrief { .. } | Modal::ProvenanceDetail { .. })
        );
        let body = match modal {
            Some(Modal::RenameSession { session_id }) => self.rename_dialog(session_id, cx),
            Some(Modal::DeleteSession { session_id, title }) => {
                self.delete_dialog(session_id, title, cx)
            }
            Some(Modal::QuitWithTasks { tasks, busy, error }) => {
                self.quit_dialog(tasks, busy, error, cx)
            }
            Some(Modal::ProvenanceDetail {
                title,
                url,
                snippet,
                session_id,
                message_id,
                detail,
                loading,
                error,
            }) => self.provenance_dialog(
                title, url, snippet, session_id, message_id, detail, loading, error, cx,
            ),
            Some(Modal::ForgetProvenance {
                message_id,
                label,
                busy,
                error,
            }) => self.forget_provenance_dialog(message_id, label, busy, error, cx),
            Some(Modal::HandoffBrief {
                draft,
                loading,
                exporting,
                error,
                ..
            }) => self.handoff_brief_dialog(draft, loading, exporting, error, cx),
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
                    .w(if wide { px(680.) } else { px(460.) })
                    .max_w_full()
                    .max_h(px(640.))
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
        tasks: Vec<pivon_memory::ScheduledTaskRecord>,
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
                    "Quitting stops {count} agent task{}. Scheduled system commands keep running through the OS; agent prompts need Pivon running.",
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

    #[allow(clippy::too_many_arguments)]
    fn provenance_dialog(
        &self,
        title: String,
        url: String,
        snippet: String,
        session_id: Option<String>,
        message_id: Option<String>,
        detail: Option<pivon_api::MessageProvenanceDetail>,
        loading: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = *cx.theme();
        let active_session = self.state.read(cx).active_session.clone();
        let project_root = self
            .state
            .read(cx)
            .config
            .resolve_project_folder()
            .to_string_lossy()
            .to_string();

        let excerpt_text = detail
            .as_ref()
            .and_then(|d| d.content.clone())
            .filter(|c| !c.trim().is_empty())
            .unwrap_or_else(|| snippet.clone());

        let meta_line = if let Some(d) = &detail {
            let ts = DateTime::<Utc>::from_timestamp(d.created_at as i64, 0)
                .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
                .unwrap_or_else(|| format!("ts:{}", d.created_at));
            let suffix = if d.scrubbed {
                " · permanently deleted"
            } else if d.turn_index < d.total_branch_turns {
                " · earlier turn in branch"
            } else {
                " · latest turn"
            };
            format!("Turn #{} ({}) · {}{}", d.turn_index, d.role, ts, suffix)
        } else if loading {
            "Loading originating turn…".to_string()
        } else {
            url.clone()
        };

        let close_state = self.state.clone();
        let mut scope_row = div().flex().flex_wrap().items_center().gap(SPACE_2);

        if !excerpt_text.trim().is_empty() {
            let scopes: [(&str, MemoryScope); 3] = [
                (
                    "Session",
                    MemoryScope::Session {
                        session_id: active_session.clone(),
                    },
                ),
                (
                    "Project",
                    MemoryScope::Project {
                        project_root: project_root.clone(),
                    },
                ),
                ("Global", MemoryScope::Global),
            ];
            scope_row = scope_row.child(caption("Save to scope:", cx));
            for (label, scope) in scopes {
                let st = self.state.clone();
                let txt = excerpt_text.clone();
                let sid = session_id.clone();
                let mid = message_id.clone();
                scope_row = scope_row.child(
                    Button::new(SharedString::from(format!("prov-scope-{label}")), label)
                        .subtle()
                        .small()
                        .on_click(move |_, _, cx| {
                            st.update(cx, |s, cx| {
                                s.save_provenance_to_scope(
                                    txt.clone(),
                                    scope.clone(),
                                    sid.clone(),
                                    mid.clone(),
                                    cx,
                                )
                            });
                        }),
                );
            }
        }

        if let Some(mid) = message_id.clone() {
            let jump_state = self.state.clone();
            let jump_mid = mid.clone();
            let forget_state = self.state.clone();
            let forget_label = title.clone();
            scope_row = scope_row
                .child(div().flex_1())
                .child(
                    Button::new("prov-jump-turn", "Highlight turn")
                        .subtle()
                        .small()
                        .on_click(move |_, _, cx| {
                            jump_state.update(cx, |s, cx| {
                                s.highlighted_message_id = Some(jump_mid.clone());
                                s.modal = None;
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Button::new("prov-forget", "Forget")
                        .critical()
                        .small()
                        .on_click(move |_, _, cx| {
                            forget_state.update(cx, |s, cx| {
                                s.modal = Some(Modal::ForgetProvenance {
                                    message_id: mid.clone(),
                                    label: forget_label.clone(),
                                    busy: false,
                                    error: None,
                                });
                                cx.notify();
                            });
                        }),
                );
        }

        div()
            .flex()
            .flex_col()
            .gap(SPACE_3)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(icon(Icon::Memory, theme.accent, px(16.)))
                    .child(subtitle(title)),
            )
            .child(caption(meta_line, cx))
            .when_some(error, |el, err| {
                el.child(
                    div()
                        .text_size(TEXT_CAPTION)
                        .text_color(theme.critical)
                        .child(err),
                )
            })
            .child(
                div()
                    .p(SPACE_3)
                    .rounded(RADIUS_MD)
                    .bg(theme.surface_sunken)
                    .border_1()
                    .border_color(theme.stroke)
                    .max_h(px(260.))
                    .overflow_hidden()
                    .text_size(TEXT_BODY)
                    .child(if excerpt_text.trim().is_empty() {
                        "[Turn content was permanently deleted.]".to_string()
                    } else {
                        excerpt_text
                    }),
            )
            .child(scope_row)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .child(
                        Button::new("prov-close", "Close").on_click(move |_, _, cx| {
                            close_state.update(cx, |s, cx| {
                                s.modal = None;
                                cx.notify();
                            });
                        }),
                    ),
            )
    }

    fn forget_provenance_dialog(
        &self,
        message_id: String,
        label: String,
        busy: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = *cx.theme();
        let confirm_state = self.state.clone();
        div()
            .flex()
            .flex_col()
            .gap(SPACE_3)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(icon(Icon::Trash, theme.critical, px(18.)))
                    .child(subtitle("Permanently forget this turn?")),
            )
            .child(body_muted(
                format!(
                    "Forgetting \u{201c}{label}\u{201d} permanently deletes both any linked saved memory AND the originating conversation turn from SQLite, FTS5 lexical search, and episodic vector indexes. It will not resurface even after a full index rebuild."
                ),
                cx,
            ))
            .when_some(error, |el, err| {
                el.child(div().text_size(TEXT_CAPTION).text_color(theme.critical).child(err))
            })
            .child(self.dialog_buttons(
                Button::new(
                    "confirm-forget-provenance",
                    if busy { "Deleting…" } else { "Permanently delete" },
                )
                .critical()
                .disabled(busy)
                .on_click(move |_, _, cx| {
                    confirm_state.update(cx, |s, cx| {
                        s.confirm_forget_provenance(message_id.clone(), cx)
                    });
                }),
                cx,
            ))
    }

    fn handoff_brief_dialog(
        &self,
        draft: Option<pivon_api::HandoffBriefDraft>,
        loading: bool,
        exporting: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = *cx.theme();
        let close_state = self.state.clone();
        let copy_input = self.handoff_input.clone();
        let copy_state = self.state.clone();
        let export_input = self.handoff_input.clone();
        let export_state = self.state.clone();
        let session_title = draft
            .as_ref()
            .map(|d| d.session_title.clone())
            .unwrap_or_else(|| "session".to_string());

        let mut root = div()
            .flex()
            .flex_col()
            .gap(SPACE_3)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(subtitle("Handoff Brief (Local-to-Cloud Escape Hatch)"))
                    .child(caption("Offline only · redact before copying", cx)),
            )
            .when_some(error, |el, err| {
                el.child(
                    div()
                        .text_size(TEXT_CAPTION)
                        .text_color(theme.critical)
                        .child(err),
                )
            });

        if loading {
            root = root.child(body_muted("Assembling verified facts and excerpts…", cx));
        } else if let Some(draft) = draft {
            // Excerpt toggle strip
            if !draft.excerpts.is_empty() {
                let mut chips = div().flex().flex_wrap().gap(SPACE_1);
                for ex in &draft.excerpts {
                    let st = self.state.clone();
                    let input = self.handoff_input.clone();
                    let ex_id = ex.id.clone();
                    let selected = ex.selected;
                    chips = chips.child(
                        Button::new(
                            SharedString::from(format!("handoff-ex-{ex_id}")),
                            format!("{} {}", if selected { "✓" } else { "○" }, ex.label),
                        )
                        .subtle()
                        .small()
                        .selected(selected)
                        .on_click(move |_, _, cx| {
                            let current_md = input.read(cx).text().to_string();
                            st.update(cx, |s, cx| {
                                s.toggle_handoff_excerpt(&ex_id, &current_md, cx)
                            });
                        }),
                    );
                }
                root = root.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(SPACE_1)
                        .child(
                            div()
                                .text_size(TEXT_CAPTION)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.ink_muted)
                                .child("Selected Excerpts (click to include/exclude):"),
                        )
                        .child(chips),
                );
            }

            // Editable Markdown preview
            root = root.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_1)
                    .child(caption("Editable Markdown preview:", cx))
                    .child(self.handoff_input.clone()),
            );
        }

        root.child(
            div()
                .flex()
                .justify_end()
                .gap(SPACE_2)
                .child(
                    Button::new("handoff-close", "Close").on_click(move |_, _, cx| {
                        close_state.update(cx, |s, cx| {
                            s.modal = None;
                            cx.notify();
                        });
                    }),
                )
                .child(
                    Button::new("handoff-copy", "Copy Markdown")
                        .with_icon(Icon::Copy)
                        .disabled(loading)
                        .on_click(move |_, _, cx| {
                            let md = copy_input.read(cx).text().to_string();
                            cx.write_to_clipboard(ClipboardItem::new_string(md));
                            copy_state.update(cx, |s, cx| {
                                s.toast("Handoff Brief copied to clipboard.", Tone::Success, cx)
                            });
                        }),
                )
                .child(
                    Button::new(
                        "handoff-export",
                        if exporting {
                            "Exporting…"
                        } else {
                            "Export .md"
                        },
                    )
                    .accent()
                    .disabled(loading || exporting)
                    .on_click(move |_, _, cx| {
                        let md = export_input.read(cx).text().to_string();
                        export_state.update(cx, |s, cx| {
                            s.export_handoff_brief(session_title.clone(), md, cx)
                        });
                    }),
                ),
        )
    }
}
