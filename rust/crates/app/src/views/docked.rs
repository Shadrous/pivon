//! Docked window: unified Projects sidebar and the conversation or library section.

use super::composer::id;
use super::Root;
use crate::assets::Icon;
use crate::components::*;
use crate::state::{AppState, Modal, Mode, Section};
use crate::theme::*;
use gpui::{
    div, prelude::*, px, AnyElement, Context, Div, FontWeight, MouseButton, SharedString, Window,
};
use pivon_memory::SessionRecord;
use std::collections::{HashMap, HashSet};

const NAV_ITEMS: [(Section, Icon, &str); 4] = [
    (Section::Schedule, Icon::Clock, "Scheduled Tasks"),
    (Section::Skills, Icon::Skills, "Skills"),
    (Section::Knowledge, Icon::Book, "Knowledge"),
    (Section::Memory, Icon::Memory, "Memory"),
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
                .child(
                    Button::icon("strip-toggle-sidebar", Icon::Dock)
                        .subtle()
                        .small()
                        .on_click(cx.listener(|root, _, _, cx| {
                            root.sidebar_collapsed = !root.sidebar_collapsed;
                            cx.notify();
                        })),
                )
                .child(
                    Button::icon("strip-toggle-filter", Icon::Search)
                        .subtle()
                        .small()
                        .on_click(cx.listener(|root, _, window, cx| {
                            root.sidebar_collapsed = false;
                            root.show_sidebar_filter = !root.show_sidebar_filter;
                            if root.show_sidebar_filter {
                                root.sidebar_filter.read(cx).focus(window);
                            } else {
                                root.sidebar_filter.update(cx, |i, cx| i.clear(cx));
                            }
                            cx.notify();
                        })),
                )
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
    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let state = self.state.read(cx);
        let current_section = state.section;
        let active_session = state.active_session.clone();
        let projects = state.projects.clone();
        let sessions = state.sessions.clone();
        let all_grants = state.all_file_grants.clone();
        let filter_query = self
            .sidebar_filter
            .read(cx)
            .text()
            .trim()
            .to_ascii_lowercase();

        let titles: HashMap<String, String> = sessions
            .iter()
            .map(|s| (s.id.clone(), s.title.clone()))
            .collect();
        let streaming: HashSet<String> = state
            .streams
            .iter()
            .filter(|(_, s)| !s.terminal)
            .map(|(k, _)| k.clone())
            .collect();
        let mut grant_counts: HashMap<Option<String>, usize> = HashMap::new();
        for grant in &all_grants {
            *grant_counts.entry(grant.project_id.clone()).or_insert(0) += 1;
        }

        let new_session_state = self.state.clone();
        let settings_state = self.state.clone();
        let add_project_state = self.state.clone();

        let mut tree = scroll_column("projects-tree")
            .flex_1()
            .px(SPACE_2)
            .pb(SPACE_2)
            .gap(px(2.));

        let mut project_ids = HashSet::new();
        for project in &projects {
            project_ids.insert(project.id.clone());
            let project_matches = filter_query.is_empty()
                || project.name.to_ascii_lowercase().contains(&filter_query);
            let mut project_sessions: Vec<&SessionRecord> = sessions
                .iter()
                .filter(|s| s.project_id.as_deref() == Some(project.id.as_str()))
                .filter(|s| project_matches || s.title.to_ascii_lowercase().contains(&filter_query))
                .collect();
            project_sessions.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
            if !filter_query.is_empty() && !project_matches && project_sessions.is_empty() {
                continue;
            }

            let collapsed =
                filter_query.is_empty() && self.collapsed_projects.contains(&project.id);
            let grants_count = grant_counts
                .get(&Some(project.id.clone()))
                .copied()
                .unwrap_or(0);
            tree = tree.child(self.project_group(
                Some(project.id.clone()),
                project.name.clone(),
                grants_count,
                collapsed,
                &project_sessions,
                &active_session,
                current_section == Section::Chat,
                &titles,
                &streaming,
                cx,
            ));
        }

        let mut general_sessions: Vec<&SessionRecord> = sessions
            .iter()
            .filter(|s| {
                s.project_id
                    .as_ref()
                    .is_none_or(|pid| !project_ids.contains(pid))
            })
            .filter(|s| {
                filter_query.is_empty()
                    || "general".contains(&filter_query)
                    || s.title.to_ascii_lowercase().contains(&filter_query)
            })
            .collect();
        general_sessions.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
        if !general_sessions.is_empty() || projects.is_empty() || filter_query.is_empty() {
            let collapsed =
                filter_query.is_empty() && self.collapsed_projects.contains("__general__");
            let grants_count = grant_counts.get(&None).copied().unwrap_or(0);
            tree = tree.child(self.project_group(
                None,
                "General".to_string(),
                grants_count,
                collapsed,
                &general_sessions,
                &active_session,
                current_section == Section::Chat,
                &titles,
                &streaming,
                cx,
            ));
        }

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(268.))
            .border_r_1()
            .border_color(theme.stroke)
            .child(
                div().p(SPACE_3).pb(SPACE_2).child(
                    div()
                        .id("sidebar-new-conversation")
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .h(px(34.))
                        .px(SPACE_3)
                        .rounded(RADIUS_MD)
                        .bg(theme.surface_raised)
                        .border_1()
                        .border_color(theme.stroke)
                        .cursor_pointer()
                        .hover(move |s| s.bg(theme.surface_hover))
                        .on_click(move |_, _, cx| {
                            new_session_state.update(cx, |s, cx| s.new_session(cx))
                        })
                        .child(icon(Icon::Plus, theme.ink, px(14.)))
                        .child(
                            div()
                                .text_size(TEXT_BODY)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.ink)
                                .child("New Conversation"),
                        ),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px(SPACE_2)
                    .pb(SPACE_2)
                    .gap(px(2.))
                    .children(NAV_ITEMS.iter().map(|(section, glyph, label)| {
                        let nav_state = self.state.clone();
                        let section = *section;
                        let active = section == current_section;
                        div()
                            .id(id("sidebar-nav", label))
                            .flex()
                            .items_center()
                            .gap(SPACE_2)
                            .h(px(30.))
                            .px(SPACE_2)
                            .rounded(RADIUS_SM)
                            .cursor_pointer()
                            .when(active, |el| el.bg(theme.surface_hover))
                            .when(!active, |el| el.hover(move |s| s.bg(theme.surface_hover)))
                            .on_click(move |_, _, cx| {
                                nav_state.update(cx, |s, cx| s.show_section(section, cx))
                            })
                            .child(icon(
                                *glyph,
                                if active { theme.ink } else { theme.ink_muted },
                                px(15.),
                            ))
                            .child(
                                div()
                                    .text_size(TEXT_BODY)
                                    .font_weight(if active {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if active { theme.ink } else { theme.ink_muted })
                                    .child(*label),
                            )
                    })),
            )
            .when(self.show_sidebar_filter, |el| {
                el.child(
                    div()
                        .px(SPACE_3)
                        .pb(SPACE_2)
                        .child(self.sidebar_filter.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1)
                    .px(SPACE_3)
                    .pt(SPACE_2)
                    .pb(SPACE_1)
                    .child(
                        div()
                            .flex_1()
                            .text_size(TEXT_CAPTION)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink_muted)
                            .child("Projects"),
                    )
                    .child(
                        Button::icon("add-project-folder", Icon::Plus)
                            .subtle()
                            .small()
                            .on_click(move |_, _, cx| {
                                let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
                                    files: false,
                                    directories: true,
                                    multiple: false,
                                    prompt: Some("Add project folder".into()),
                                });
                                let state = add_project_state.clone();
                                cx.spawn(async move |cx| {
                                    let Ok(Ok(Some(paths))) = paths.await else {
                                        return;
                                    };
                                    let Some(path) = paths.into_iter().next() else {
                                        return;
                                    };
                                    let _ = state.update(cx, |s, cx| s.add_project(path, cx));
                                })
                                .detach();
                            }),
                    )
                    .child(
                        Button::icon("toggle-projects-filter", Icon::Search)
                            .subtle()
                            .small()
                            .on_click(cx.listener(|root, _, window, cx| {
                                root.show_sidebar_filter = !root.show_sidebar_filter;
                                if root.show_sidebar_filter {
                                    root.sidebar_filter.read(cx).focus(window);
                                } else {
                                    root.sidebar_filter.update(cx, |i, cx| i.clear(cx));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(tree)
            .child(
                div()
                    .border_t_1()
                    .border_color(theme.stroke)
                    .p(SPACE_2)
                    .child(
                        div()
                            .id("sidebar-settings")
                            .flex()
                            .items_center()
                            .gap(SPACE_2)
                            .h(px(32.))
                            .px(SPACE_2)
                            .rounded(RADIUS_SM)
                            .cursor_pointer()
                            .hover(move |s| s.bg(theme.surface_hover))
                            .on_click(move |_, _, cx| {
                                settings_state.update(cx, |s, cx| s.open_settings(cx))
                            })
                            .child(icon(Icon::Settings, theme.ink_muted, px(15.)))
                            .child(
                                div()
                                    .text_size(TEXT_BODY)
                                    .text_color(theme.ink)
                                    .child("Settings"),
                            ),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn project_group(
        &self,
        project_id: Option<String>,
        name: String,
        grants_count: usize,
        collapsed: bool,
        sessions: &[&SessionRecord],
        active_session: &str,
        chat_section_active: bool,
        titles: &HashMap<String, String>,
        streaming: &HashSet<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = *cx.theme();
        let collapse_key = project_id
            .clone()
            .unwrap_or_else(|| "__general__".to_string());
        let new_chat_pid = project_id.clone();
        let new_chat_state = self.state.clone();
        let grants_pid = project_id.clone();
        let grants_name = name.clone();
        let grants_state = self.state.clone();
        let remove_info = project_id.clone().map(|pid| (pid, name.clone()));
        let remove_state = self.state.clone();

        let header = div()
            .id(SharedString::from(format!("project-header-{collapse_key}")))
            .flex()
            .items_center()
            .gap(SPACE_2)
            .h(px(28.))
            .px(SPACE_2)
            .mt(SPACE_1)
            .rounded(RADIUS_SM)
            .cursor_pointer()
            .hover(move |s| s.bg(theme.surface_hover))
            .on_click(cx.listener({
                let key = collapse_key.clone();
                move |root, _, _, cx| {
                    if !root.collapsed_projects.remove(&key) {
                        root.collapsed_projects.insert(key.clone());
                    }
                    cx.notify();
                }
            }))
            .child(icon(Icon::Folder, theme.ink_muted, px(14.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(TEXT_BODY)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.ink_muted)
                    .child(name),
            )
            .when(grants_count > 0, |el| {
                el.child(
                    div()
                        .id(SharedString::from(format!("project-grants-{collapse_key}")))
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .px(px(6.))
                        .h(px(18.))
                        .rounded_full()
                        .bg(theme.surface_raised)
                        .border_1()
                        .border_color(theme.stroke)
                        .text_size(px(11.))
                        .text_color(theme.ink_muted)
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            grants_state.update(cx, |s, cx| {
                                s.modal = Some(Modal::ProjectGrants {
                                    project_id: grants_pid.clone(),
                                    project_name: grants_name.clone(),
                                });
                                cx.notify();
                            });
                        })
                        .child(icon(Icon::File, theme.ink_muted, px(10.)))
                        .child(grants_count.to_string()),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!(
                        "project-new-chat-{collapse_key}"
                    )))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(20.))
                    .rounded(RADIUS_SM)
                    .cursor_pointer()
                    .hover(move |s| s.bg(theme.surface_hover))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        new_chat_state.update(cx, |s, cx| {
                            s.new_session_in_project(new_chat_pid.clone(), cx)
                        });
                    })
                    .child(icon(Icon::Plus, theme.ink_muted, px(12.))),
            )
            .when_some(remove_info, |el, (pid, pname)| {
                el.child(
                    div()
                        .id(SharedString::from(format!("project-remove-{pid}")))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(20.))
                        .rounded(RADIUS_SM)
                        .cursor_pointer()
                        .hover(move |s| s.bg(theme.surface_hover))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            remove_state.update(cx, |s, cx| {
                                s.modal = Some(Modal::RemoveProject {
                                    project_id: pid.clone(),
                                    name: pname.clone(),
                                });
                                cx.notify();
                            });
                        })
                        .child(icon(Icon::Close, theme.ink_muted, px(11.))),
                )
            });

        let mut group = div().flex().flex_col().gap(px(1.)).child(header);
        if !collapsed {
            let mut list = div().flex().flex_col().pl(SPACE_3).gap(px(2.));
            for session in sessions {
                let selected = chat_section_active && session.id == active_session;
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
                let age = format_relative_age(session.updated_at);
                list = list.child(
                    div()
                        .id(id("session", &session.id))
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .px(SPACE_2)
                        .py(px(6.))
                        .rounded(RADIUS_MD)
                        .cursor_pointer()
                        .when(selected, |el| {
                            el.bg(theme.surface_raised)
                                .border_1()
                                .border_color(theme.stroke)
                        })
                        .when(!selected, |el| el.hover(move |s| s.bg(theme.surface_hover)))
                        .on_click({
                            let sid = sid.clone();
                            move |_, _, cx| {
                                select.update(cx, |s, cx| s.select_session(sid.clone(), cx))
                            }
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
                                        .text_color(if selected {
                                            theme.ink
                                        } else {
                                            theme.ink_muted
                                        })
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
                            el.child(div().size(px(8.)).rounded_full().bg(theme.latch))
                        })
                        .when(!busy && !selected, |el| {
                            el.child(
                                div()
                                    .flex_none()
                                    .text_size(TEXT_CAPTION)
                                    .text_color(theme.ink_muted)
                                    .child(age.clone()),
                            )
                        })
                        .when(selected, |el| {
                            let sid2 = sid.clone();
                            let title2 = title.clone();
                            el.when(!busy, |el| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .text_size(TEXT_CAPTION)
                                        .text_color(theme.ink_muted)
                                        .child(age),
                                )
                            })
                            .child(
                                Button::icon(id("rename", &sid), Icon::More)
                                    .subtle()
                                    .small()
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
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
                                        cx.stop_propagation();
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
            group = group.child(list);
        }
        group
    }

    fn chat_pane(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let state = self.state.read(cx);
        let title = state.active_title();
        let project_name = state.active_project_name();
        let project_id = state.active_project_id.clone();
        let grants_count = state.active_file_grants.len();
        let grants_state = self.state.clone();
        let handoff_state = self.state.clone();
        let workspace_label = if grants_count > 0 {
            format!(
                "{project_name} · {grants_count} {}",
                if grants_count == 1 { "file" } else { "files" }
            )
        } else {
            project_name.clone()
        };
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
                        div()
                            .id("active-workspace-pill")
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(5.))
                            .h(CONTROL_SM)
                            .px(SPACE_2)
                            .rounded_full()
                            .bg(theme.surface_sunken)
                            .border_1()
                            .border_color(theme.stroke)
                            .cursor_pointer()
                            .hover(move |s| s.bg(theme.surface_hover))
                            .on_click(move |_, _, cx| {
                                grants_state.update(cx, |s, cx| {
                                    s.modal = Some(Modal::ProjectGrants {
                                        project_id: project_id.clone(),
                                        project_name: project_name.clone(),
                                    });
                                    cx.notify();
                                });
                            })
                            .child(icon(Icon::Folder, theme.ink_muted, px(12.)))
                            .child(
                                div()
                                    .text_size(TEXT_CAPTION)
                                    .text_color(theme.ink_muted)
                                    .child(workspace_label),
                            ),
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
        // A pending approval elsewhere never navigates Docked by itself:
        // it gets this strip, and only the explicit Review click below
        // opens that conversation's exact approval card. When the pending
        // session is already the Chat being shown, its card is in the
        // transcript and no strip is needed.
        let pending_approval_session = AppState::pending_approval_target(&state.streams)
            .map(|(session_id, _request_id)| session_id)
            .filter(|session_id| {
                !(section == Section::Chat && session_id == &state.active_session)
            });
        let main = if section == Section::Chat {
            any(self.chat_pane(cx))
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
                        "Interrupted file batch ({}) — inspect or safely undo changes in Settings > Data.",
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
        let approval_banner = pending_approval_session.map(|session_id| {
            let review_state = self.state.clone();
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
                    "A tool is waiting for your approval.",
                    cx,
                )))
                .child(
                    Button::new("docked-approval-review", "Review approval")
                        .small()
                        .on_click(move |_, _, cx| {
                            review_state.update(cx, |s, cx| {
                                s.select_session(session_id.clone(), cx)
                            });
                        }),
                )
        });
        let body = div()
            .flex()
            .flex_1()
            .min_h_0()
            .when(!self.sidebar_collapsed, |el| el.child(self.sidebar(cx)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .when_some(banner, |el, banner| el.child(banner))
                    .when_some(approval_banner, |el, banner| el.child(banner))
                    .child(main),
            );
        frame(any(body), self, cx)
    }
}

fn format_relative_age(updated_at: u64) -> String {
    let ts = if updated_at > 10_000_000_000 {
        updated_at / 1000
    } else {
        updated_at
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let diff = now.saturating_sub(ts);
    if diff < 90 {
        "now".to_string()
    } else if diff < 3600 {
        format!("{}m", diff / 60)
    } else if diff < 86_400 {
        format!("{}h", diff / 3600)
    } else {
        format!("{}d", diff / 86_400)
    }
}
