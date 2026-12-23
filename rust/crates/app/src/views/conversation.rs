//! One conversation renderer for the working tray and the docked window:
//! persisted turns, the live stream, tool activity, approvals and sources.

use super::Root;
use crate::assets::Icon;
use crate::components::*;
use crate::state::stream::{friendly_tool_name, SessionStream, ToolActivity};
use crate::state::transcript::{ToolCallView, TranscriptItem};
use crate::theme::*;
use gpui::{
    div, prelude::*, px, AnyElement, ClipboardItem, Context, Div, FontWeight, SharedString,
};
use pivon_memory::SourceEvidence;

const MAX_TOOL_OUTPUT: usize = 4000;

const READ_ONLY_FOLD_TOOLS: &[&str] = &[
    "web_search",
    "search",
    "knowledge_search",
    "read_file",
    "ripgrep_search",
    "read_result",
    "page_reader",
    "recall_history",
];

/// Detect a contiguous run of read-only tool requests/results with >= 3 tool
/// calls (`1.20` UI expandable disclosure).
fn folded_read_only_run(items: &[TranscriptItem], start: usize) -> Option<(usize, usize)> {
    let mut i = start;
    let mut calls = 0usize;
    while i < items.len() {
        match &items[i] {
            TranscriptItem::ToolRequest { calls: c, .. }
                if !c.is_empty()
                    && c.iter()
                        .all(|call| READ_ONLY_FOLD_TOOLS.contains(&call.name.as_str())) =>
            {
                calls += c.len();
                i += 1;
            }
            TranscriptItem::ToolResult { name, outcome, .. }
                if READ_ONLY_FOLD_TOOLS.contains(&name.as_str())
                    && matches!(
                        outcome,
                        None | Some(pivon_memory::ToolOutcomeStatus::VerifiedSuccess)
                    ) =>
            {
                i += 1;
            }
            _ => break,
        }
    }
    (calls >= 3).then_some((i, calls))
}

fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

fn pretty_args(args: &str) -> String {
    serde_json::from_str::<serde_json::Value>(args)
        .ok()
        .and_then(|v| serde_json::to_string_pretty(&v).ok())
        .unwrap_or_else(|| args.to_string())
}

impl Root {
    /// `docked` enables per-message actions that need room (branching).
    pub(crate) fn render_transcript(&mut self, docked: bool, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let items = state.transcript.clone();
        let live = state.streams.get(&state.active_session).cloned();
        let terminal = state.terminal_status.get(&state.active_session).cloned();
        let streaming = live.is_some();
        let suggestions: Vec<_> = state
            .memory_suggestions
            .iter()
            .filter(|m| m.source_session_id.as_deref() == Some(state.active_session.as_str()))
            .cloned()
            .collect();
        let theme = *cx.theme();
        let mut column = div().flex().flex_col().gap(SPACE_4).w_full();
        if items.is_empty() && live.is_none() {
            column = column.child(div().py(SPACE_6).flex().justify_center().child(body_muted(
                "No messages in this conversation yet. Send one to begin.",
                cx,
            )));
        }
        let mut index = 0;
        while index < items.len() {
            if let Some((end, call_count)) = folded_read_only_run(&items, index) {
                column = column.child(self.render_folded_investigation(
                    index,
                    call_count,
                    &items[index..end],
                    cx,
                ));
                index = end;
            } else {
                column = column.child(self.render_item(index, &items[index], docked, cx));
                index += 1;
            }
        }
        if let Some(stream) = live {
            column = column.child(self.render_live(&stream, cx));
        }
        if let Some(status) = terminal {
            column = column.child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(icon(Icon::Info, theme.ink_muted, px(14.)))
                    .child(caption(status, cx)),
            );
        }
        if !streaming {
            for suggestion in suggestions {
                column = column.child(self.render_memory_suggestion(&suggestion, cx));
            }
        }
        column
    }

    /// "Remember this?" under the answer, for one background suggestion.
    fn render_memory_suggestion(
        &mut self,
        record: &pivon_memory::MemoryRecord,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = *cx.theme();
        let text = record.text.clone().unwrap_or_default();
        let (dismiss, save) = (self.state.clone(), self.state.clone());
        let (dismiss_id, save_id) = (record.id.clone(), record.id.clone());
        div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .p(SPACE_3)
            .rounded(RADIUS_MD)
            .border_1()
            .border_color(theme.stroke)
            .bg(theme.surface_raised)
            .child(icon(Icon::Memory, theme.ink_muted, px(14.)))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(SPACE_1)
                    .child(caption("Remember this for later conversations?", cx))
                    .child(strong(format!("\u{201c}{text}\u{201d}"))),
            )
            .child(
                Button::new(
                    SharedString::from(format!("suggestion-dismiss-{}", record.id)),
                    "Dismiss",
                )
                .small()
                .on_click(move |_, _, cx| {
                    let id = dismiss_id.clone();
                    dismiss.update(cx, |s, cx| s.resolve_memory_suggestion(id, false, cx))
                }),
            )
            .child(
                Button::new(
                    SharedString::from(format!("suggestion-save-{}", record.id)),
                    "Save",
                )
                .accent()
                .small()
                .on_click(move |_, _, cx| {
                    let id = save_id.clone();
                    save.update(cx, |s, cx| s.resolve_memory_suggestion(id, true, cx))
                }),
            )
    }

    fn render_item(
        &mut self,
        index: usize,
        item: &TranscriptItem,
        docked: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let highlighted = self.state.read(cx).highlighted_message_id.clone();
        let theme = *cx.theme();
        match item {
            TranscriptItem::User {
                id,
                content,
                scrubbed,
                ..
            } => {
                if *scrubbed {
                    return any(caption("Turn permanently deleted.", cx));
                }
                let is_hi = highlighted.as_deref() == Some(id.as_str()) && !id.is_empty();
                let mut wrap = div().flex().flex_col();
                if is_hi {
                    wrap = wrap
                        .p(SPACE_2)
                        .rounded(RADIUS_MD)
                        .border_1()
                        .border_color(theme.accent);
                }
                any(wrap.child(user_bubble(content, cx)))
            }
            TranscriptItem::Assistant {
                id,
                content,
                thought,
                sources,
                scrubbed,
            } => {
                if *scrubbed {
                    return any(caption("Turn permanently deleted.", cx));
                }
                let key = if id.is_empty() {
                    format!("local-{index}")
                } else {
                    id.clone()
                };
                let is_hi = highlighted.as_deref() == Some(id.as_str()) && !id.is_empty();
                let mut el = div().flex().flex_col().gap(SPACE_2);
                if is_hi {
                    el = el
                        .p(SPACE_2)
                        .rounded(RADIUS_MD)
                        .border_1()
                        .border_color(theme.accent);
                }
                if let Some(thought) = thought {
                    el = el.child(self.thought_disclosure(&key, thought, false, cx));
                }
                el = el.child(markdown::render(&format!("md-{key}"), content, cx));
                if !sources.is_empty() {
                    if let Some(chips) = self.provenance_chips(&key, sources, cx) {
                        el = el.child(chips);
                    }
                    el = el.child(self.sources_panel(&key, sources, cx));
                }
                if docked {
                    return any(div()
                        .group(message_group(&key))
                        .relative()
                        .pr(px(36.))
                        .child(el)
                        .child(self.message_menu(&key, id, content, cx)));
                }
                let copied = content.clone();
                any(el.child(
                    div().flex().child(
                        Button::new(SharedString::from(format!("copy-{key}")), "Copy")
                            .with_icon(Icon::Copy)
                            .subtle()
                            .small()
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))
                            }),
                    ),
                ))
            }
            TranscriptItem::ToolRequest { id, calls } => {
                let key = format!("req-{id}-{index}");
                any(self.tool_request(&key, calls, cx))
            }
            TranscriptItem::ToolResult {
                name,
                output,
                outcome,
            } => {
                let key = format!("res-{index}");
                any(self.tool_result(&key, name, output, *outcome, cx))
            }
        }
    }

    /// The three-dot menu to the right of an answer in the window.
    fn message_menu(&self, key: &str, id: &str, content: &str, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let open = self.message_menu.as_deref() == Some(key);
        let toggle_key = key.to_string();
        let toggle = cx.listener(move |root, _: &gpui::ClickEvent, _, cx| {
            // A click on the button while its menu is open first closes the
            // menu (outside it); don't reopen it straight away.
            let just_closed = root.message_menu_closed.take().is_some_and(|(key, at)| {
                key == toggle_key && at.elapsed() < std::time::Duration::from_millis(400)
            });
            root.message_menu = (!just_closed).then(|| toggle_key.clone());
            cx.notify();
        });
        div()
            .absolute()
            .top_0()
            .right_0()
            .child(
                div()
                    .when(!open, |el| {
                        el.opacity(0.45)
                            .group_hover(message_group(key), |s| s.opacity(1.))
                    })
                    .child(
                        Button::icon(SharedString::from(format!("more-{key}")), Icon::More)
                            .small()
                            .on_click(toggle),
                    ),
            )
            .when(open, |el| {
                let generating = self
                    .state
                    .read(cx)
                    .active_stream()
                    .is_some_and(|stream| stream.generating);
                let content = content.to_string();
                let copy = cx.listener(move |root, _: &gpui::ClickEvent, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(content.clone()));
                    root.message_menu = None;
                    cx.notify();
                });
                let branch_id = id.to_string();
                let branch = cx.listener(move |root, _: &gpui::ClickEvent, _, cx| {
                    root.message_menu = None;
                    root.state
                        .update(cx, |s, cx| s.branch_from(branch_id.clone(), cx));
                    cx.notify();
                });
                let closed_key = key.to_string();
                let menu = div()
                    .id(SharedString::from(format!("message-menu-{key}")))
                    .p(SPACE_1)
                    .flex()
                    .flex_col()
                    .items_start()
                    .rounded(RADIUS_MD)
                    .bg(theme.surface_raised)
                    .border_1()
                    .border_color(theme.stroke)
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(cx.listener(move |root, _, _, cx| {
                        root.message_menu = None;
                        root.message_menu_closed =
                            Some((closed_key.clone(), std::time::Instant::now()));
                        cx.notify();
                    }))
                    .child(
                        Button::new(SharedString::from(format!("copy-{key}")), "Copy")
                            .with_icon(Icon::Copy)
                            .subtle()
                            .small()
                            .on_click(copy),
                    )
                    .when(!id.is_empty(), |el| {
                        el.child(
                            Button::new(
                                SharedString::from(format!("branch-{key}")),
                                "Branch from here",
                            )
                            .with_icon(Icon::Branch)
                            .subtle()
                            .small()
                            .disabled(generating)
                            .on_click(branch),
                        )
                    });
                el.child(
                    div().absolute().top(px(28.)).right_0().child(
                        gpui::deferred(
                            gpui::anchored()
                                .anchor(gpui::Corner::TopRight)
                                .snap_to_window_with_margin(px(8.))
                                .child(menu),
                        )
                        .with_priority(1),
                    ),
                )
            })
    }

    fn disclosure_with_tone(
        &self,
        key: String,
        leading: Icon,
        leading_color: Option<gpui::Hsla>,
        label: impl Into<SharedString>,
        body: impl FnOnce() -> AnyElement,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = *cx.theme();
        let open = self.expanded.contains(&key);
        let toggle_key = key.clone();
        let icon_color = leading_color.unwrap_or(theme.ink_muted);
        let text_color = leading_color.unwrap_or(theme.ink_muted);
        div()
            .flex()
            .flex_col()
            .gap(SPACE_1)
            .child(
                div()
                    .id(SharedString::from(format!("disc-{key}")))
                    .flex()
                    .items_center()
                    .gap(SPACE_1)
                    .h(px(24.))
                    .px(SPACE_1)
                    .rounded(RADIUS_SM)
                    .cursor_pointer()
                    .text_size(TEXT_CAPTION)
                    .text_color(text_color)
                    .hover(move |s| s.bg(theme.surface_hover).text_color(theme.ink))
                    .on_click(
                        cx.listener(move |root, _, _, cx| root.toggle(toggle_key.clone(), cx)),
                    )
                    .child(icon(leading, icon_color, px(13.)))
                    .child(label.into())
                    .child(icon(
                        if open {
                            Icon::ChevronUp
                        } else {
                            Icon::ChevronDown
                        },
                        theme.ink_muted,
                        px(11.),
                    )),
            )
            .when(open, |el| {
                el.child(
                    div()
                        .ml(SPACE_2)
                        .pl(SPACE_3)
                        .border_l_2()
                        .border_color(theme.stroke)
                        .child(body()),
                )
            })
    }

    fn disclosure(
        &self,
        key: String,
        leading: Icon,
        label: impl Into<SharedString>,
        body: impl FnOnce() -> AnyElement,
        cx: &mut Context<Self>,
    ) -> Div {
        self.disclosure_with_tone(key, leading, None, label, body, cx)
    }

    fn thought_disclosure(
        &self,
        key: &str,
        thought: &str,
        live: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let thought = thought.to_string();
        let label = if live {
            "Thinking…"
        } else {
            "Thought process"
        };
        let muted = cx.theme().ink_muted;
        self.disclosure(
            format!("thought-{key}"),
            Icon::Thinking,
            label,
            move || {
                any(div()
                    .text_size(TEXT_CAPTION)
                    .line_height(px(18.))
                    .text_color(muted)
                    .child(thought))
            },
            cx,
        )
    }

    fn tool_request(&self, key: &str, calls: &[ToolCallView], cx: &mut Context<Self>) -> Div {
        let label = tool_request_label(calls);
        let calls = calls.to_vec();
        let muted = cx.theme().ink_muted;
        self.disclosure(
            key.to_string(),
            Icon::Search,
            label,
            move || {
                any(div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_2)
                    .children(calls.into_iter().map(move |call| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(SPACE_1)
                            .child(
                                div()
                                    .text_size(TEXT_CAPTION)
                                    .text_color(muted)
                                    .child(friendly_tool_name(&call.name)),
                            )
                            .child(mono(clip(&pretty_args(&call.arguments), MAX_TOOL_OUTPUT)))
                    })))
            },
            cx,
        )
    }

    fn tool_result(
        &self,
        key: &str,
        name: &str,
        output: &str,
        outcome: Option<pivon_memory::ToolOutcomeStatus>,
        cx: &mut Context<Self>,
    ) -> Div {
        let batch_id = (name == "file_batch")
            .then(|| extract_batch_id(output))
            .flatten();
        let undo_status = batch_id
            .as_ref()
            .and_then(|id| self.state.read(cx).batch_undo_status.get(id).cloned());
        let output = clip(output, MAX_TOOL_OUTPUT);
        let theme = *cx.theme();
        let leading_color = tool_result_color(outcome, &theme);
        let disclosure = self.disclosure_with_tone(
            key.to_string(),
            tool_result_icon(outcome),
            leading_color,
            tool_result_label(name, outcome),
            move || any(mono(output)),
            cx,
        );
        if let Some(batch_id) = batch_id {
            let state = self.state.clone();
            let undo_id = batch_id.clone();
            let busy = undo_status.as_deref() == Some("Undoing…");
            let mut row = div().flex().items_center().gap(SPACE_2).child(
                Button::new(SharedString::from(format!("undo-{batch_id}")), "Undo batch")
                    .subtle()
                    .small()
                    .disabled(busy)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.undo_file_batch(undo_id.clone(), cx))
                    }),
            );
            if let Some(status) = undo_status {
                row = row.child(caption(status, cx));
            }
            div()
                .flex()
                .flex_col()
                .gap(SPACE_1)
                .child(disclosure)
                .child(row)
        } else {
            disclosure
        }
    }

    /// Expandable disclosure for a folded read-only investigation burst (`1.20`).
    fn render_folded_investigation(
        &self,
        start_index: usize,
        call_count: usize,
        slice: &[TranscriptItem],
        cx: &mut Context<Self>,
    ) -> Div {
        let muted = cx.theme().ink_muted;
        let rows: Vec<(String, String)> = slice
            .iter()
            .filter_map(|item| match item {
                TranscriptItem::ToolRequest { calls, .. } => {
                    let args = calls
                        .iter()
                        .map(|c| clip(&pretty_args(&c.arguments), 400))
                        .collect::<Vec<_>>()
                        .join("\n");
                    Some((tool_request_label(calls), args))
                }
                TranscriptItem::ToolResult {
                    name,
                    output,
                    outcome,
                } => Some((
                    tool_result_label(name, *outcome),
                    clip(output, MAX_TOOL_OUTPUT),
                )),
                _ => None,
            })
            .collect();
        self.disclosure(
            format!("folded-investigation-{start_index}"),
            Icon::Search,
            format!("Investigated {call_count} sources"),
            move || {
                any(div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_2)
                    .children(rows.into_iter().map(move |(title, body)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(SPACE_1)
                            .child(div().text_size(TEXT_CAPTION).text_color(muted).child(title))
                            .child(mono(body))
                    })))
            },
            cx,
        )
    }

    fn tool_activity(
        &self,
        stream_id: u64,
        index: usize,
        tool: &ToolActivity,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = *cx.theme();
        let (tone, status) = live_tool_badge(tool.outcome, tool.success);
        let leading_icon = match tool.outcome {
            Some(_) => tool_result_icon(tool.outcome),
            None => Icon::Search,
        };
        let leading_color = tool_result_color(tool.outcome, &theme).unwrap_or(theme.ink_muted);
        let args = serde_json::to_string_pretty(&tool.arguments).unwrap_or_default();
        let output = tool.output.clone().map(|o| clip(&o, MAX_TOOL_OUTPUT));
        let key = format!("live-tool-{stream_id}-{index}");
        let open = self.expanded.contains(&key);
        let toggle = key.clone();
        div()
            .flex()
            .flex_col()
            .gap(SPACE_1)
            .px(SPACE_2)
            .py(px(5.))
            .rounded(RADIUS_SM)
            .border_1()
            .border_color(theme.stroke)
            .bg(theme.surface_raised)
            .child(
                div()
                    .id(SharedString::from(key.clone()))
                    .flex()
                    .items_center()
                    .gap(SPACE_1)
                    .cursor_pointer()
                    .on_click(cx.listener(move |root, _, _, cx| root.toggle(toggle.clone(), cx)))
                    .child(icon(leading_icon, leading_color, px(13.)))
                    .child(
                        div()
                            .flex_1()
                            .text_size(TEXT_CAPTION)
                            .child(friendly_tool_name(&tool.name)),
                    )
                    .child(badge(tone, status, cx))
                    .child(icon(
                        if open {
                            Icon::ChevronUp
                        } else {
                            Icon::ChevronDown
                        },
                        theme.ink_muted,
                        px(11.),
                    )),
            )
            .when(open, |el| {
                el.child(caption("Arguments", cx))
                    .child(mono(args))
                    .when_some(output, |el, output| {
                        el.child(caption("Output", cx)).child(mono(output))
                    })
            })
    }

    fn approval_card(&self, stream: &SessionStream, cx: &mut Context<Self>) -> Option<Div> {
        let approval = stream.approval.as_ref()?;
        let theme = *cx.theme();
        let preview_text = approval_preview(&approval.tool_name, &approval.arguments);
        let busy = stream.resolving_approval || stream.approval_decision.is_some();
        let allow_blocked = file_batch_preview_blocked(&approval.tool_name, &approval.arguments);
        let deny = self.state.clone();
        let approve = self.state.clone();
        Some(
            callout(Tone::Caution, cx)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .child(icon(Icon::Warning, theme.caution, px(16.)))
                        .child(strong(format!(
                            "Allow {}?",
                            friendly_tool_name(&approval.tool_name)
                        ))),
                )
                .child(body_muted(
                    if matches!(approval.tool_name.as_str(), "search" | "web_search") {
                        "This web search runs after reading local or external content. Review the query before sending."
                    } else {
                        "This action changes files, settings or other state. Review it before it runs."
                    },
                    cx,
                ))
                .child(
                    div()
                        .p(SPACE_2)
                        .rounded(RADIUS_SM)
                        .bg(theme.surface_sunken)
                        .child(mono(preview_text)),
                )
                .when_some(stream.approval_error.clone(), |el, error| {
                    el.child(
                        div()
                            .text_size(TEXT_CAPTION)
                            .text_color(theme.critical)
                            .child(error),
                    )
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(SPACE_2)
                        .when(stream.resolving_approval, |el| {
                            el.child(caption("Sending decision…", cx))
                        })
                        .when_some(stream.approval_decision, |el, approved| {
                            el.child(caption(
                                if approved {
                                    "Approved. Waiting for the tool…"
                                } else {
                                    "Denied."
                                },
                                cx,
                            ))
                        })
                        .child(
                            Button::new("approval-deny", "Deny")
                                .disabled(busy)
                                .on_click(move |_, _, cx| {
                                    deny.update(cx, |s, cx| s.resolve_approval(false, cx))
                                }),
                        )
                        .child(
                            Button::new("approval-allow", "Allow")
                                .accent()
                                .disabled(busy || allow_blocked)
                                .on_click(move |_, _, cx| {
                                    approve.update(cx, |s, cx| s.resolve_approval(true, cx))
                                }),
                        ),
                ),
        )
    }

    fn render_live(&mut self, stream: &SessionStream, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let key = format!("stream-{}", stream.stream_id);
        let mut el = div()
            .flex()
            .flex_col()
            .gap(SPACE_3)
            .child(user_bubble(&stream.prompt, cx));
        let has_thought = !stream.thought.trim().is_empty();
        if has_thought {
            el = el.child(self.thought_disclosure(&key, &stream.thought, stream.thinking, cx));
        }
        for (index, tool) in stream.tools.iter().enumerate() {
            el = el.child(self.tool_activity(stream.stream_id, index, tool, cx));
        }
        if let Some(card) = self.approval_card(stream, cx) {
            el = el.child(card);
        }
        if stream.response.trim().is_empty() {
            // "Thinking…" always opens the thinking so far. Until the model
            // writes some, or when it writes none, it is only working.
            if stream.generating && !(stream.thinking && has_thought) {
                el = el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .child(icon(Icon::Thinking, theme.accent, px(14.)))
                        .child(body_muted("Working…", cx)),
                );
            }
        } else {
            el = el.child(markdown::render(&format!("md-{key}"), &stream.response, cx));
        }
        let sources = stream.sources();
        if !sources.is_empty() {
            el = el.child(self.sources_panel(&key, &sources, cx));
        }
        el
    }

    /// Clickable provenance chips for personal-history recall (`pivon://history/...`),
    /// explicit memories, and local notes. Clicking opens the Provenance Inspector
    /// with exact excerpt, timestamp, scope controls (`Session`/`Project`/`Global`),
    /// and `Forget` (`Forget = Deletion`).
    fn provenance_chips(
        &self,
        key: &str,
        sources: &[SourceEvidence],
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let local_sources: Vec<(usize, &SourceEvidence)> = sources
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.url.starts_with("pivon://history/")
                    || s.provider == "episodic_recall"
                    || s.provider == "local_rag"
                    || s.domain == "conversation-history"
                    || s.domain == "local-knowledge"
            })
            .collect();
        if local_sources.is_empty() {
            return None;
        }
        let theme = *cx.theme();
        let mut row = div().flex().flex_wrap().items_center().gap(SPACE_1);
        for (idx, source) in local_sources {
            let state = self.state.clone();
            let src = source.clone();
            let glyph = if source.url.starts_with("pivon://history/") {
                Icon::Memory
            } else {
                Icon::Book
            };
            let label = if source.title.trim().is_empty() {
                clip(&source.url, 36)
            } else {
                clip(&source.title, 42)
            };
            row = row.child(
                div()
                    .id(SharedString::from(format!("prov-chip-{key}-{idx}")))
                    .flex()
                    .items_center()
                    .gap(SPACE_1)
                    .px(SPACE_2)
                    .py(px(3.))
                    .rounded(RADIUS_SM)
                    .border_1()
                    .border_color(theme.stroke)
                    .bg(theme.surface_raised)
                    .cursor_pointer()
                    .text_size(TEXT_CAPTION)
                    .text_color(theme.ink)
                    .hover(move |s| s.bg(theme.surface_hover).border_color(theme.accent))
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.open_provenance(src.clone(), cx));
                    })
                    .child(icon(glyph, theme.accent, px(12.)))
                    .child(label),
            );
        }
        Some(row)
    }

    pub(crate) fn sources_panel(
        &self,
        key: &str,
        sources: &[SourceEvidence],
        cx: &mut Context<Self>,
    ) -> Div {
        let open_key = format!("sources-{key}");
        let open = self.expanded.contains(&open_key);
        let theme = *cx.theme();
        let state = self.state.read(cx);
        let prefs = state.domain_prefs.clone();
        let busy = state.domain_prefs_busy;
        let error = state.domain_prefs_error.clone();
        let toggle = open_key.clone();
        let mut el = div().flex().flex_col().gap(SPACE_2).child(
            div()
                .id(SharedString::from(format!("disc-{open_key}")))
                .flex()
                .items_center()
                .gap(SPACE_2)
                .h(CONTROL_SM)
                .px(SPACE_2)
                .rounded(RADIUS_SM)
                .cursor_pointer()
                .text_size(TEXT_CAPTION)
                .text_color(theme.ink_muted)
                .hover(move |s| s.bg(theme.surface_hover).text_color(theme.ink))
                .on_click(cx.listener(move |root, _, _, cx| root.toggle(toggle.clone(), cx)))
                .child(icon(Icon::Globe, theme.ink_muted, px(14.)))
                .child(format!("Sources ({})", sources.len()))
                .child(icon(
                    if open {
                        Icon::ChevronUp
                    } else {
                        Icon::ChevronDown
                    },
                    theme.ink_muted,
                    px(12.),
                )),
        );
        if !open {
            return el;
        }
        if let Some(error) = error {
            el = el.child(
                div()
                    .text_size(TEXT_CAPTION)
                    .text_color(theme.critical)
                    .child(error),
            );
        }
        for (index, source) in sources.iter().enumerate() {
            let domain = source.domain.trim().to_lowercase();
            let preference = prefs.get(&domain).copied();
            let id = format!("{key}-{index}");
            let url = source.url.clone();
            let link_ok = url.starts_with("http://") || url.starts_with("https://");
            let vote =
                |value: Option<i8>, label: &str, glyph: Icon, active: bool, disabled: bool| {
                    let state = self.state.clone();
                    let domain = domain.clone();
                    Button::icon(SharedString::from(format!("pref-{label}-{id}")), glyph)
                        .subtle()
                        .small()
                        .selected(active)
                        .disabled(disabled)
                        .on_click(move |_, _, cx| {
                            state.update(cx, |s, cx| s.set_domain_pref(domain.clone(), value, cx))
                        })
                };
            el = el.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_1)
                    .p(SPACE_3)
                    .rounded(RADIUS_MD)
                    .border_1()
                    .border_color(theme.stroke)
                    .bg(theme.surface_raised)
                    .child(
                        div()
                            .id(SharedString::from(format!("src-{id}")))
                            .flex()
                            .gap(SPACE_2)
                            .items_start()
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(TEXT_CAPTION)
                                    .text_color(theme.ink_muted)
                                    .child(format!("[{}]", index + 1)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(TEXT_BODY)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if link_ok { theme.accent } else { theme.ink })
                                    .child(if source.title.trim().is_empty() {
                                        source.domain.clone()
                                    } else {
                                        source.title.clone()
                                    }),
                            )
                            .when(link_ok, |el| {
                                el.cursor_pointer().on_click(move |_, _, cx| {
                                    if let Err(error) = pivon_api::desktop::open_source_url(&url) {
                                        crate::state::notify_error(
                                            cx,
                                            format!("Could not open source link: {error:#}"),
                                        );
                                    }
                                })
                            }),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(TEXT_CAPTION)
                            .text_color(theme.ink_muted)
                            .child(source.domain.clone()),
                    )
                    .when(!source.snippet.trim().is_empty(), |el| {
                        el.child(caption(clip(source.snippet.trim(), 320), cx))
                    })
                    .when(source.preference_available, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(SPACE_1)
                                .child(div().flex_1().child(caption(
                                    if busy {
                                        "Saving…".to_string()
                                    } else {
                                        format!(
                                            "Domain preference: {}",
                                            match preference {
                                                Some(1) => "prefer",
                                                Some(-1) => "avoid",
                                                _ => "none",
                                            }
                                        )
                                    },
                                    cx,
                                )))
                                .child(vote(
                                    Some(1),
                                    "up",
                                    Icon::ArrowUp,
                                    preference == Some(1),
                                    busy,
                                ))
                                .child(vote(
                                    Some(-1),
                                    "down",
                                    Icon::ArrowDown,
                                    preference == Some(-1),
                                    busy,
                                ))
                                .child(vote(
                                    None,
                                    "clear",
                                    Icon::Close,
                                    false,
                                    busy || preference.is_none(),
                                )),
                        )
                    })
                    .when(!source.preference_available, |el| {
                        el.child(caption(
                            if source.url.starts_with("pivon://history/")
                                || source.provider == "episodic_recall"
                            {
                                "Local history"
                            } else {
                                "Local knowledge"
                            },
                            cx,
                        ))
                    }),
            );
        }
        el.when(sources.iter().any(|s| s.preference_available), |el| {
            el.child(caption(
                "Votes apply to the whole domain and update every matching card.",
                cx,
            ))
        })
    }
}

/// Hovering any part of an answer brings up its menu button.
fn message_group(key: &str) -> SharedString {
    SharedString::from(format!("message-{key}"))
}

fn user_bubble(content: &str, cx: &mut Context<Root>) -> Div {
    let theme = *cx.theme();
    // A column aligned to the end: a row would let the bubble shrink below
    // its text's width and wrap a short message one letter per line.
    div().flex().flex_col().items_end().min_w_0().child(
        // A share of the pane, not a fixed width: the island is narrower than
        // a fixed cap, and long text must wrap rather than run off the edge.
        div()
            .max_w(gpui::relative(0.85))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(18.))
            .rounded_br(px(6.))
            .bg(theme.surface_hover)
            .text_size(TEXT_BODY)
            .line_height(px(20.))
            .child(content.to_string()),
    )
}

fn extract_batch_id(output: &str) -> Option<String> {
    let first = output.lines().next()?;
    let rest = first.strip_prefix("Batch ")?;
    let id = rest.split_whitespace().next()?;
    id.starts_with("batch_").then(|| id.to_string())
}

pub(super) fn file_batch_preview_blocked(tool_name: &str, arguments: &serde_json::Value) -> bool {
    if tool_name != "file_batch" {
        return false;
    }
    !arguments
        .get("resolved_preview")
        .and_then(|p| p.get("ok"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

pub(super) fn approval_preview(tool: &str, arguments: &serde_json::Value) -> String {
    let preview = (tool == "file_batch")
        .then(|| format_file_batch_preview(arguments))
        .flatten()
        .unwrap_or_else(|| serde_json::to_string_pretty(arguments).unwrap_or_default());
    clip(&preview, MAX_TOOL_OUTPUT)
}

fn format_file_batch_preview(arguments: &serde_json::Value) -> Option<String> {
    let preview = arguments.get("resolved_preview")?;
    if !preview.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        let err = preview
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Preview validation failed");
        return Some(format!("Preview blocked: {err}"));
    }
    let steps = preview.get("steps")?.as_array()?;
    let mut lines = vec![format!("Resolved file plan ({} step(s)):", steps.len())];
    for step in steps {
        let op = step.get("op").and_then(|v| v.as_str()).unwrap_or("op");
        let src = step.get("src").and_then(|v| v.as_str()).unwrap_or("?");
        let dst = step.get("dst").and_then(|v| v.as_str()).unwrap_or("?");
        let renamed = step
            .get("renamed_from_collision")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let skipped = step
            .get("skipped_collision")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let note = if skipped {
            " [skip collision]"
        } else if renamed {
            " [renamed to avoid collision]"
        } else {
            ""
        };
        lines.push(format!("- {op} {src} -> {dst}{note}"));
    }
    Some(lines.join("\n"))
}

fn tool_request_label(calls: &[ToolCallView]) -> String {
    let names: Vec<String> = calls.iter().map(|c| friendly_tool_name(&c.name)).collect();
    if names.is_empty() {
        "Requested a tool".to_string()
    } else {
        format!("Used {}", names.join(", "))
    }
}

fn live_tool_badge(
    outcome: Option<pivon_memory::ToolOutcomeStatus>,
    success: Option<bool>,
) -> (Tone, &'static str) {
    match outcome {
        Some(pivon_memory::ToolOutcomeStatus::VerifiedSuccess) => (Tone::Success, "Done"),
        Some(pivon_memory::ToolOutcomeStatus::PendingReview) => (Tone::Caution, "Pending review"),
        Some(pivon_memory::ToolOutcomeStatus::Denied) => (Tone::Critical, "Denied"),
        Some(pivon_memory::ToolOutcomeStatus::Failed) => (Tone::Critical, "Failed"),
        Some(pivon_memory::ToolOutcomeStatus::Cancelled) => (Tone::Neutral, "Cancelled"),
        Some(pivon_memory::ToolOutcomeStatus::Unverified) => (Tone::Caution, "Unverified"),
        None => match success {
            None => (Tone::Accent, "Running"),
            Some(true) => (Tone::Success, "Done"),
            Some(false) => (Tone::Critical, "Failed"),
        },
    }
}

fn tool_result_color(
    outcome: Option<pivon_memory::ToolOutcomeStatus>,
    theme: &Theme,
) -> Option<gpui::Hsla> {
    match outcome {
        Some(pivon_memory::ToolOutcomeStatus::VerifiedSuccess) | None => None,
        Some(
            pivon_memory::ToolOutcomeStatus::PendingReview
            | pivon_memory::ToolOutcomeStatus::Unverified,
        ) => Some(theme.caution),
        Some(pivon_memory::ToolOutcomeStatus::Denied | pivon_memory::ToolOutcomeStatus::Failed) => {
            Some(theme.critical)
        }
        Some(pivon_memory::ToolOutcomeStatus::Cancelled) => Some(theme.ink_muted),
    }
}

fn tool_result_icon(outcome: Option<pivon_memory::ToolOutcomeStatus>) -> Icon {
    match outcome {
        Some(pivon_memory::ToolOutcomeStatus::VerifiedSuccess) => Icon::Check,
        Some(pivon_memory::ToolOutcomeStatus::PendingReview) => Icon::Clock,
        Some(pivon_memory::ToolOutcomeStatus::Denied) => Icon::Warning,
        Some(pivon_memory::ToolOutcomeStatus::Failed) => Icon::Error,
        Some(pivon_memory::ToolOutcomeStatus::Cancelled) => Icon::Close,
        Some(pivon_memory::ToolOutcomeStatus::Unverified) | None => Icon::Info,
    }
}

fn tool_result_label(name: &str, outcome: Option<pivon_memory::ToolOutcomeStatus>) -> String {
    let base = friendly_tool_name(name);
    match outcome {
        Some(pivon_memory::ToolOutcomeStatus::VerifiedSuccess) => format!("{base} result"),
        Some(pivon_memory::ToolOutcomeStatus::PendingReview) => format!("{base} · Pending review"),
        Some(pivon_memory::ToolOutcomeStatus::Denied) => format!("{base} · Denied"),
        Some(pivon_memory::ToolOutcomeStatus::Failed) => format!("{base} · Failed"),
        Some(pivon_memory::ToolOutcomeStatus::Cancelled) => format!("{base} · Cancelled"),
        Some(pivon_memory::ToolOutcomeStatus::Unverified) => format!("{base} · Unverified"),
        None => format!("{base} result"),
    }
}

#[cfg(test)]
mod batch_ui_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn formats_resolved_file_batch_preview_with_collision_rename() {
        let args = json!({
            "resolved_preview": {
                "ok": true,
                "steps": [{
                    "op": "copy",
                    "src": "/ws/inbox/budget_2026.txt",
                    "dst": "/ws/archive/budget_2026_1.txt",
                    "renamed_from_collision": true,
                    "skipped_collision": false
                }]
            }
        });
        let text = format_file_batch_preview(&args).unwrap();
        assert!(text.contains("budget_2026_1.txt [renamed to avoid collision]"));
        assert_eq!(
            extract_batch_id("Batch batch_abc123 (completed): 1 applied, 0 skipped, 0 failed."),
            Some("batch_abc123".to_string())
        );
    }

    #[test]
    fn disables_allow_button_after_failed_file_batch_preview() {
        let failed = json!({
            "resolved_preview": {
                "ok": false,
                "error": "destination already exists"
            }
        });
        assert!(file_batch_preview_blocked("file_batch", &failed));
        assert!(
            file_batch_preview_blocked("file_batch", &json!({})),
            "missing resolved_preview must fail closed"
        );

        let ok = json!({
            "resolved_preview": {
                "ok": true,
                "steps": []
            }
        });
        assert!(!file_batch_preview_blocked("file_batch", &ok));
        assert!(!file_batch_preview_blocked("write_file", &failed));
    }

    #[test]
    fn outcome_badges_and_folding_never_hide_failures_or_denials() {
        use pivon_memory::ToolOutcomeStatus;
        assert!(matches!(
            live_tool_badge(Some(ToolOutcomeStatus::VerifiedSuccess), Some(true)),
            (Tone::Success, "Done")
        ));
        assert!(matches!(
            live_tool_badge(Some(ToolOutcomeStatus::PendingReview), Some(true)),
            (Tone::Caution, "Pending review")
        ));
        assert!(matches!(
            live_tool_badge(Some(ToolOutcomeStatus::Denied), Some(false)),
            (Tone::Critical, "Denied")
        ));
        assert!(matches!(
            live_tool_badge(Some(ToolOutcomeStatus::Failed), Some(false)),
            (Tone::Critical, "Failed")
        ));
        assert!(matches!(
            live_tool_badge(Some(ToolOutcomeStatus::Cancelled), Some(false)),
            (Tone::Neutral, "Cancelled")
        ));
        assert!(matches!(
            live_tool_badge(Some(ToolOutcomeStatus::Unverified), Some(true)),
            (Tone::Caution, "Unverified")
        ));
        assert_eq!(
            tool_result_label("write_file", Some(ToolOutcomeStatus::Denied)),
            "Write file · Denied"
        );
        assert_eq!(
            tool_result_label("read_file", Some(ToolOutcomeStatus::Unverified)),
            "Read file · Unverified"
        );

        let items = vec![
            TranscriptItem::ToolRequest {
                id: "1".into(),
                calls: vec![
                    ToolCallView {
                        id: "c1".into(),
                        name: "read_file".into(),
                        arguments: "{}".into(),
                    },
                    ToolCallView {
                        id: "c2".into(),
                        name: "read_file".into(),
                        arguments: "{}".into(),
                    },
                    ToolCallView {
                        id: "c3".into(),
                        name: "read_file".into(),
                        arguments: "{}".into(),
                    },
                ],
            },
            TranscriptItem::ToolResult {
                name: "read_file".into(),
                output: "denied".into(),
                outcome: Some(ToolOutcomeStatus::Denied),
            },
        ];
        // The request has 3 calls, but the Denied ToolResult is NOT folded into it.
        assert_eq!(folded_read_only_run(&items, 0), Some((1, 3)));
    }
}
