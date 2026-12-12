//! Composer controls shared by the island and the window: chips, the
//! thinking menu, Send, the status line and the context meter.

use super::Root;
use crate::assets::Icon;
use crate::components::*;
use crate::theme::*;
use gpui::{div, prelude::*, px, Context, Div, SharedString};
use pivon_api::desktop::ThinkingMode;

/// A compact two-state chip (Think, Web, Loop): text on a pill, filled when on.
pub(crate) fn chip(
    id: &'static str,
    label: impl Into<SharedString>,
    on: bool,
    on_toggle: impl Fn(&mut gpui::App) + 'static,
    cx: &Context<Root>,
) -> impl IntoElement {
    let theme = *cx.theme();
    let label = label.into();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .h(CONTROL_SM)
        .px(px(10.))
        .rounded_full()
        .text_size(TEXT_CAPTION)
        .font_weight(gpui::FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .when(on, |el| el.bg(theme.surface_hover).text_color(theme.ink))
        .when(!on, |el| {
            el.text_color(theme.ink_muted)
                .hover(move |s| s.bg(theme.surface_hover))
        })
        .on_click(move |_, _, cx| on_toggle(cx))
        .child(label)
}

impl Root {
    /// Think and Web chips. `compact` is the summon card: it has no room for
    /// the thinking menu, so the chip steps through the modes there; the
    /// stage and the window open the menu with the mode and level.
    pub(crate) fn mode_toggles(&self, compact: bool, cx: &Context<Self>) -> Div {
        let state = self.state.read(cx);
        let config = &state.config;
        let mode = config.thinking_mode();
        let web = config.internet_enabled;
        let loop_chip = state.active_loop_head.clone();
        let s1 = self.state.clone();
        let s2 = self.state.clone();
        let s3 = self.state.clone();
        let label: &'static str = "Think";
        let toggle_menu = cx.listener(|root, _: &gpui::ClickEvent, _, cx| {
            // A click on the chip while the menu is open first closes it
            // (outside the menu); don't reopen it straight away.
            let just_closed = root
                .thinking_menu_closed
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(400));
            root.show_thinking_menu = !root.show_thinking_menu && !just_closed;
            cx.notify();
        });
        let thinking_chip = chip(
            "toggle-thinking",
            label,
            mode != ThinkingMode::Off,
            move |cx| {
                if compact {
                    let next = match mode {
                        ThinkingMode::On => ThinkingMode::Off,
                        ThinkingMode::Off => ThinkingMode::On,
                    };
                    s1.update(cx, |s, cx| {
                        s.update_quick_config(|c| c.set_thinking_mode(next), cx)
                    })
                }
            },
            cx,
        );
        div()
            .flex()
            .gap(SPACE_1)
            .child(
                div()
                    .relative()
                    .child(if compact {
                        thinking_chip.into_any_element()
                    } else {
                        div()
                            .id("thinking-menu-anchor")
                            .on_click(toggle_menu)
                            .child(thinking_chip)
                            .into_any_element()
                    })
                    .when(!compact && self.show_thinking_menu, |el| {
                        el.child(self.thinking_menu(cx))
                    }),
            )
            .child(chip(
                "toggle-web",
                "Web",
                web,
                move |cx| {
                    s2.update(cx, |s, cx| {
                        s.update_quick_config(|c| c.internet_enabled = !web, cx)
                    })
                },
                cx,
            ))
            .when_some(loop_chip, |el, info| {
                let on = info.depth.is_active(info.max_loops);
                el.child(chip(
                    "toggle-loop-depth",
                    info.label,
                    on,
                    move |cx| {
                        s3.update(cx, |s, cx| s.cycle_loop_depth(cx));
                    },
                    cx,
                ))
            })
    }

    /// Mode (On, Off) and, unless off, the level. Opens upward from
    /// the composer, painted above everything else.
    fn thinking_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let config = &self.state.read(cx).config;
        let modes = vec![
            (ThinkingMode::On, SharedString::from("On")),
            (ThinkingMode::Off, SharedString::from("Off")),
        ];
        let levels: Vec<(u8, SharedString)> = ["Quick", "Balanced", "Deep"]
            .iter()
            .zip(1u8..)
            .map(|(name, level)| (level, SharedString::from(*name)))
            .collect();
        let set_mode = self.state.clone();
        let set_level = self.state.clone();
        let off = config.disable_thinking;
        // A floating box shrinks its children to their narrowest, which
        // would wrap each choice onto its own line.
        let row = |mut control: Div| {
            control.style().flex_wrap = Some(gpui::FlexWrap::NoWrap);
            control
        };
        gpui::deferred(
            div()
                .id("thinking-menu")
                .absolute()
                .bottom(px(30.))
                .left_0()
                .p(SPACE_2)
                .flex()
                .flex_col()
                .gap(SPACE_2)
                .rounded(RADIUS_MD)
                .bg(theme.surface_raised)
                .border_1()
                .border_color(theme.stroke)
                .shadow_lg()
                .occlude()
                // On the menu itself: it is painted on its own layer, outside
                // its parent's bounds.
                .on_mouse_down_out(cx.listener(|root, _, _, cx| {
                    if root.show_thinking_menu {
                        root.show_thinking_menu = false;
                        root.thinking_menu_closed = Some(std::time::Instant::now());
                        cx.notify();
                    }
                }))
                .child(row(segmented(
                    "thinking-mode",
                    modes,
                    &config.thinking_mode(),
                    move |mode, _, cx| {
                        set_mode.update(cx, |s, cx| {
                            s.update_quick_config(|c| c.set_thinking_mode(mode), cx)
                        })
                    },
                    cx,
                )))
                .when(!off, |el| {
                    el.child(row(segmented(
                        "thinking-level",
                        levels,
                        &config.normalized_thinking_level(),
                        move |level, _, cx| {
                            set_level.update(cx, |s, cx| {
                                s.update_quick_config(|c| c.thinking_level = level, cx)
                            })
                        },
                        cx,
                    )))
                }),
        )
        .with_priority(1)
    }

    fn answer_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let state = self.state.clone();
        let composer = self.composer.clone();
        let needs_files = !state.read(cx).draft_file_refs.is_empty();
        let help = if needs_files {
            "Use Send to read the referenced files."
        } else {
            "Send once without tools or live host details. Keep the current thinking setting."
        };
        let button = Button::new("answer-now", "Answer now")
            .small()
            .disabled(needs_files)
            .on_click(move |_, _, cx| {
                let text = composer.read(cx).text().to_string();
                // Cleared on UserMessageRecorded acceptance by the root
                // observer, not at spawn, so rejection can restore it.
                let _ = state.update(cx, |s, cx| s.submit_draft(text, true, cx));
            });
        div()
            .id("answer-now-help")
            .child(button)
            .tooltip(move |_, cx| cx.new(|_| Tip(help.into())).into())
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
                    // Cleared on UserMessageRecorded acceptance by the root
                    // observer, not at spawn, so rejection can restore it.
                    let _ = state.update(cx, |s, cx| s.submit(text, cx));
                })
        }
    }

    /// The composer well: the text, the Think, Web and model chips, and
    /// Send. `compact` is the summon card, which also carries its own
    /// controls (sleep, window, settings) here, and is moved by dragging
    /// the empty stretch of the chip row.
    pub(crate) fn composer_box(&self, compact: bool, cx: &Context<Self>) -> Div {
        let theme = *cx.theme();
        let spacer = div().flex_1().h(CONTROL_SM);
        let spacer = if compact {
            let state = self.state.clone();
            spacer.on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                state.update(cx, |_, cx| cx.emit(crate::state::AppEvent::DragStart));
                cx.stop_propagation();
            })
        } else {
            spacer
        };
        div()
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(6.))
            .pt(px(10.))
            .pb(px(8.))
            .pl(SPACE_4)
            .pr(px(8.))
            .rounded(RADIUS_WELL)
            .bg(theme.surface_sunken)
            // Selecting text must not move the island the card sits in.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // Files dropped anywhere on the composer are attached.
            .on_drop({
                let state = self.state.clone();
                move |paths: &gpui::ExternalPaths, _, cx| {
                    let paths = paths.paths().to_vec();
                    state.update(cx, |s, cx| s.attach_paths(paths, cx));
                }
            })
            .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(theme.surface_hover))
            .when(
                !self.state.read(cx).draft_attachments.is_empty()
                    || !self.state.read(cx).draft_file_refs.is_empty(),
                |el| el.child(self.attachment_chips(cx)),
            )
            .when_some(self.command_palette(cx), |el, palette| el.child(palette))
            .child(self.composer.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1)
                    .child(self.attach_button(cx))
                    .child(self.mode_toggles(compact, cx))
                    .child(self.model_chip(compact, cx))
                    .child(spacer)
                    .when(compact, |el| el.child(self.card_controls(cx)))
                    .when(
                        !self
                            .state
                            .read(cx)
                            .active_stream()
                            .is_some_and(|s| s.generating),
                        |el| el.child(self.answer_button(cx)),
                    )
                    .child(self.send_button(cx)),
            )
    }

    /// `/` composer auto-suggest popup (`1.17`) surfacing slash commands
    /// and `/wf` saved workflows.
    fn command_palette(&self, cx: &Context<Self>) -> Option<Div> {
        let draft = self.composer.read(cx).text().to_string();
        let token_start = draft
            .char_indices()
            .rfind(|(_, c)| c.is_whitespace())
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        let token = &draft[token_start..];
        if !token.starts_with('/') {
            return None;
        }

        let state = self.state.read(cx);
        let items = pivon_core::workflows::suggest_palette_items(
            token,
            &state.workflows,
            &[],
            &[],
            &[],
            7,
        );
        if items.is_empty() {
            return None;
        }

        let theme = *cx.theme();
        let prefix = draft[..token_start].to_string();
        let composer = self.composer.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .p(px(4.))
                .rounded(RADIUS_MD)
                .border_1()
                .border_color(theme.stroke)
                .bg(theme.surface_raised)
                .children(items.into_iter().enumerate().map(move |(idx, item)| {
                    let kind_icon = match item.kind {
                        pivon_core::workflows::PaletteKind::Command => Icon::Clock,
                        pivon_core::workflows::PaletteKind::Workflow => Icon::Thinking,
                    };
                    let replacement = format!("{prefix}{}", item.insert_text);
                    let composer = composer.clone();
                    let badge = item.kind.badge();
                    div()
                        .id(SharedString::from(format!("palette-item-{idx}")))
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .px(SPACE_2)
                        .py(px(5.))
                        .rounded(RADIUS_SM)
                        .cursor_pointer()
                        .hover(move |s| s.bg(theme.surface_hover))
                        .on_click(move |_, _, cx| {
                            let text = replacement.clone();
                            composer.update(cx, |input, cx| input.set_text(text, cx));
                        })
                        .child(icon(kind_icon, theme.ink_muted, px(13.)))
                        .child(
                            div()
                                .text_size(TEXT_CAPTION)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.ink)
                                .whitespace_nowrap()
                                .child(item.title),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(TEXT_CAPTION)
                                .text_color(theme.ink_muted)
                                .child(item.description),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.ink_muted)
                                .whitespace_nowrap()
                                .child(badge),
                        )
                })),
        )
    }

    /// `+`: attach media or non-media files (path references / durable read grants).
    fn attach_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let modalities = self.state.read(cx).input_modalities;
        let tip: SharedString = if modalities.any() {
            format!("Attach {} or reference any document/code file", modalities.describe()).into()
        } else {
            "Reference documents or code files (tools read them on demand; outside files get durable read-only access).".into()
        };
        let state = self.state.clone();
        div()
            .id("attach")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(CONTROL_SM)
            .rounded_full()
            .cursor_pointer()
            .hover(move |s| s.bg(theme.surface_hover))
            .on_click(move |_, _, cx| {
                let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: true,
                    prompt: Some("Attach or reference files".into()),
                });
                let state = state.clone();
                cx.spawn(async move |cx| {
                    let Ok(Ok(Some(paths))) = paths.await else {
                        return;
                    };
                    let _ = state.update(cx, |s, cx| s.attach_paths(paths, cx));
                })
                .detach();
            })
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into())
            .child(icon(Icon::Plus, theme.ink_muted, px(14.)))
    }

    /// The draft's attachments as removable chips above the text. One the
    /// model cannot read is marked.
    fn attachment_chips(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let state = self.state.read(cx);
        let modalities = state.input_modalities;
        div()
            .flex()
            .flex_wrap()
            .gap(SPACE_1)
            .children(state.draft_attachments.iter().map(|attachment| {
                let readable = modalities.accepts(attachment.kind);
                let remove = {
                    let state = self.state.clone();
                    let id = attachment.id.clone();
                    move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
                        state.update(cx, |s, cx| s.remove_attachment(&id, cx))
                    }
                };
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .h(CONTROL_SM)
                    .max_w(px(220.))
                    .pl(px(10.))
                    .pr(px(4.))
                    .rounded_full()
                    .bg(theme.surface_hover)
                    .text_size(TEXT_CAPTION)
                    .text_color(if readable { theme.ink } else { theme.caution })
                    .child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(format!("{} · {}", attachment.kind.label(), attachment.name)),
                    )
                    .child(
                        div()
                            .id(id("remove-attachment", &attachment.id))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(18.))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(move |s| s.bg(theme.stroke))
                            .on_click(remove)
                            .child(icon(Icon::Close, theme.ink_muted, px(10.))),
                    )
            }))
            .children(state.draft_file_refs.iter().enumerate().map(|(idx, file_ref)| {
                let remove = {
                    let state = self.state.clone();
                    let path = file_ref.path.clone();
                    move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
                        state.update(cx, |s, cx| s.remove_draft_file_ref(&path, cx))
                    }
                };
                let tip: SharedString = if file_ref.is_outside_project {
                    format!("{} (read-only grant)", file_ref.path.display()).into()
                } else {
                    file_ref.path.display().to_string().into()
                };
                div()
                    .id(SharedString::from(format!("draft-file-ref-{idx}")))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .h(CONTROL_SM)
                    .max_w(px(240.))
                    .pl(px(8.))
                    .pr(px(4.))
                    .rounded_full()
                    .bg(theme.surface_raised)
                    .border_1()
                    .border_color(theme.stroke)
                    .text_size(TEXT_CAPTION)
                    .text_color(theme.ink)
                    .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into())
                    .child(icon(Icon::File, theme.ink_muted, px(12.)))
                    .child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(file_ref.name.clone()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("remove-file-ref-{idx}")))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(18.))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(move |s| s.bg(theme.stroke))
                            .on_click(remove)
                            .child(icon(Icon::Close, theme.ink_muted, px(10.))),
                    )
            }))
    }

    /// Sleep or wake, the window, and settings: the summon card's controls.
    fn card_controls(&self, cx: &Context<Self>) -> Div {
        let theme = *cx.theme();
        let sleeping = self.state.read(cx).status.is_sleeping;
        let s_sleep = self.state.clone();
        let s_window = self.state.clone();
        let s_settings = self.state.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .text_color(theme.ink_muted)
            .child(
                Button::icon("card-sleep", if sleeping { Icon::Sun } else { Icon::Moon })
                    .subtle()
                    .small()
                    .on_click(move |_, _, cx| s_sleep.update(cx, |s, cx| s.toggle_sleep(cx))),
            )
            .child(
                Button::icon("card-window", Icon::Dock)
                    .subtle()
                    .small()
                    .on_click(move |_, _, cx| {
                        s_window.update(cx, |s, cx| s.set_mode(crate::state::Mode::Docked, cx))
                    }),
            )
            .child(
                Button::icon("card-settings", Icon::Settings)
                    .subtle()
                    .small()
                    .on_click(move |_, _, cx| s_settings.update(cx, |s, cx| s.open_settings(cx))),
            )
    }

    /// The model chip: an icon that opens the model list. In the card the
    /// list opens inside it (the card grows to fit); elsewhere it floats
    /// above the composer.
    fn model_chip(&self, compact: bool, cx: &Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let open = self.show_model_menu;
        let toggle = cx.listener(|root, _: &gpui::ClickEvent, _, cx| {
            let just_closed = root
                .model_menu_closed
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(400));
            root.show_model_menu = !root.show_model_menu && !just_closed;
            if root.show_model_menu {
                root.show_thinking_menu = false;
                root.scan_models(cx);
            }
            cx.notify();
        });
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id("model-chip")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(CONTROL_SM)
                    .rounded_full()
                    .cursor_pointer()
                    .when(open, |el| el.bg(theme.surface_hover))
                    .hover(move |s| s.bg(theme.surface_hover))
                    .on_click(toggle)
                    .child(icon(
                        Icon::Model,
                        if open { theme.ink } else { theme.ink_muted },
                        px(14.),
                    )),
            )
            .when(open && !compact, |el| el.child(self.model_popover(cx)))
    }

    /// Refresh the model files offered in the list (llama.cpp only; other
    /// engines pick their model in settings).
    pub(crate) fn scan_models(&mut self, cx: &mut Context<Self>) {
        let llama = self.state.read(cx).config.engine.kind.is_llama_server();
        if !llama {
            self.models.clear();
            return;
        }
        cx.spawn(async move |this, cx| {
            let models = crate::runtime::blocking(pivon_api::desktop::scan_models)
                .await
                .unwrap_or_default();
            let _ = this.update(cx, |root, cx| {
                root.models = models;
                cx.notify();
            });
        })
        .detach();
    }

    /// The model rows: the selected one checked; picking another loads it.
    pub(crate) fn model_rows(&self, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let theme = *cx.theme();
        let config = &self.state.read(cx).config;
        let current = config.model_file.clone();
        let mut names = self.models.clone();
        if names.is_empty() && !current.is_empty() {
            names.push(current.clone());
        }
        let mut list = scroll_column("model-rows").max_h(px(184.)).gap(px(2.));
        for name in names {
            let selected = name == current;
            let pick = cx.listener({
                let name = name.clone();
                move |root, _: &gpui::ClickEvent, _, cx| {
                    root.show_model_menu = false;
                    let name = name.clone();
                    root.state.update(cx, |s, cx| s.select_model(name, cx));
                    cx.notify();
                }
            });
            list = list.child(
                div()
                    .id(id("model", &name))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(SPACE_2)
                    .h(px(28.))
                    .px(SPACE_2)
                    .rounded(RADIUS_SM)
                    .cursor_pointer()
                    .text_size(TEXT_CAPTION)
                    .whitespace_nowrap()
                    .hover(move |s| s.bg(theme.surface_hover))
                    .on_click(pick)
                    .child(div().flex_none().w(px(14.)).when(selected, |el| {
                        el.child(icon(Icon::Check, theme.accent, px(14.)))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(if selected { theme.ink } else { theme.ink_muted })
                            .child(super::island::short_model_name(std::path::Path::new(&name))),
                    )
                    .when_some(
                        super::island::model_variant(std::path::Path::new(&name)),
                        |el, variant| {
                            el.child(
                                div()
                                    .flex_none()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.))
                                    .text_color(theme.ink_muted)
                                    .child(variant),
                            )
                        },
                    ),
            );
        }
        list
    }

    /// The list as it opens inside the summon card, above the composer.
    pub(crate) fn model_list(&self, cx: &Context<Self>) -> Div {
        let theme = *cx.theme();
        div()
            .flex_none()
            .p(px(4.))
            .rounded(RADIUS_WELL)
            .bg(theme.surface_sunken)
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.model_rows(cx))
    }

    /// The list floating above the composer in the stage and the window.
    fn model_popover(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        gpui::deferred(
            div()
                .id("model-menu")
                .absolute()
                .bottom(px(30.))
                .left_0()
                .w(px(220.))
                .p(px(4.))
                .rounded(RADIUS_MD)
                .bg(theme.surface_raised)
                .border_1()
                .border_color(theme.stroke)
                .shadow_lg()
                .occlude()
                .on_mouse_down_out(cx.listener(|root, _, _, cx| {
                    if root.show_model_menu {
                        root.show_model_menu = false;
                        root.model_menu_closed = Some(std::time::Instant::now());
                        cx.notify();
                    }
                }))
                .child(self.model_rows(cx)),
        )
        .with_priority(1)
    }

    pub(crate) fn status_line(&self, cx: &Context<Self>) -> Div {
        let theme = *cx.theme();
        let state = self.state.read(cx);
        let status = &state.status;
        let waiting = state.active_stream().is_some_and(|s| s.generating);
        // Errors get a short badge; their full text leads the one-line detail.
        let mut detail = Vec::new();
        let (tone, label) = if let Some(error) = &status.storage_error {
            detail.push(format!("Storage unavailable: {error}"));
            (Tone::Critical, "Storage error")
        } else if let Some(error) = &status.lifecycle_error {
            detail.push(error.clone());
            (Tone::Critical, "Engine error")
        } else if waiting && (status.is_sleeping || !status.is_model_loaded) {
            (Tone::Caution, "Starting model…")
        } else if status.is_sleeping {
            (Tone::Neutral, "Sleeping")
        } else if status.is_model_loaded {
            (Tone::Success, "Ready")
        } else {
            (Tone::Neutral, "Loads on first message")
        };
        if let Some(mb) = status.vram_allocated_mb {
            detail.push(format!("{:.1} GB VRAM", mb as f64 / 1024.0));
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
            .child(div().flex_none().child(badge(tone, label, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(caption(detail.join(" · "), cx).truncate()),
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

    /// Used/total context with a breakdown on click.
    pub(crate) fn context_meter(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let state = self.state.read(cx);
        let Some(stats) = state.context.clone() else {
            return div();
        };
        // What the request sends. The room kept free for thinking and the
        // reply is not text in the window, so it is listed apart, never
        // counted as used.
        let used = stats.assembled_tokens;
        // Before the first request only the planned reserve is known.
        let reserve = if stats.request_accounted {
            stats.effective_generation_reserve
        } else {
            stats.generation_reserve
        };
        let total = stats.total_context.max(1);
        let free = total.saturating_sub(used).saturating_sub(reserve);
        let open = self.show_context;
        let rows: Vec<(&str, usize)> = vec![
            ("System prompt", stats.system_tokens),
            ("Tool schemas", stats.tool_schema_tokens),
            ("Loaded skills", stats.skills_tokens),
            ("Conversation", stats.convo_tokens),
            ("Summaries", stats.summary_tokens),
            ("Memories", stats.explicit_memory_tokens),
            ("Retrieved knowledge", stats.injected_tokens),
        ];
        let room: Vec<(&str, usize)> = vec![
            ("Kept free for thinking and the reply", reserve),
            ("Free for more conversation", free),
        ];
        div()
            .relative()
            .on_mouse_down_out(cx.listener(|root, _, _, cx| {
                if root.show_context {
                    root.show_context = false;
                    cx.notify();
                }
            }))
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
                            .child(format!("{} / {}", short_tokens(used), short_tokens(total))),
                    ),
            )
            .when(open, |el| {
                el.child(
                    gpui::deferred(
                        div()
                            .id("context-breakdown")
                            .occlude()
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
                            .child(div().my(SPACE_1).h(px(1.)).bg(theme.stroke))
                            .children(room.into_iter().map(|(label, value)| {
                                div()
                                    .flex()
                                    .text_size(TEXT_CAPTION)
                                    .text_color(theme.ink_muted)
                                    .child(div().flex_1().child(label))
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
                    .with_priority(1),
                )
            })
    }
}

/// "1.5K tokens" style label for a thinking budget.
pub(crate) fn short_tokens(tokens: usize) -> String {
    if tokens >= 1000 {
        let thousands = tokens as f64 / 1000.0;
        if (thousands.fract() * 10.0).round() == 0.0 {
            format!("{thousands:.0}K")
        } else {
            format!("{thousands:.1}K")
        }
    } else {
        tokens.to_string()
    }
}

pub(crate) fn id(prefix: &str, value: impl std::fmt::Display) -> SharedString {
    SharedString::from(format!("{prefix}-{value}"))
}
