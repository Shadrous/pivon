//! Memory: review suggested memories and manage saved ones. Suggestions are
//! never used until confirmed here.

use crate::assets::Icon;
use crate::components::input::TextInput;
use crate::components::*;
use crate::runtime;
use crate::state::AppState;
use crate::theme::*;
use gpui::{div, prelude::*, px, Context, Div, Entity, SharedString, Window};
use pivon_api::memory as memory_api;
use pivon_core::memory_candidates::{MemoryCandidateAttemptState, MemoryCandidateAttemptStatus};
use pivon_memory::metadata::explicit_memory::{MemoryCandidateCorrection, MemoryProvenance};
use pivon_memory::{MemoryFilter, MemoryRecord, MemoryScope, MemoryUpdate};
use std::collections::HashMap;

#[derive(Clone, PartialEq)]
enum Editing {
    Memory(String),
    Correction(String),
}

pub struct MemoryView {
    app: Entity<AppState>,
    memories: Vec<MemoryRecord>,
    candidates: Vec<MemoryRecord>,
    attempts: Vec<MemoryCandidateAttemptStatus>,
    supersedes: HashMap<String, Option<String>>,
    load_error: Option<String>,
    status: Option<(bool, String)>,
    busy: Option<String>,
    editing: Option<Editing>,
    forgetting: Option<String>,
    edit_key: Entity<TextInput>,
    edit_text: Entity<TextInput>,
    confirm: Entity<TextInput>,
}

fn scope_label(scope: &MemoryScope) -> String {
    match scope {
        MemoryScope::Global => "Global".into(),
        MemoryScope::Project { project_root } => format!("Project · {project_root}"),
        MemoryScope::Session { .. } => "This conversation".into(),
    }
}

fn date(ts: u64) -> String {
    let secs = if ts > 10_000_000_000 { ts / 1000 } else { ts };
    chrono::DateTime::from_timestamp(secs as i64, 0)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d")
                .to_string()
        })
        .unwrap_or_default()
}

impl MemoryView {
    pub fn new(app: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let edit_key = cx.new(|cx| TextInput::new(cx, "Short title"));
        let edit_text = cx.new(|cx| TextInput::new(cx, "Enter the memory text").multiline(2, 6));
        let confirm = cx.new(|cx| TextInput::new(cx, "FORGET"));
        cx.observe(&confirm, |_, _, cx| cx.notify()).detach();
        let mut view = Self {
            app,
            memories: Vec::new(),
            candidates: Vec::new(),
            attempts: Vec::new(),
            supersedes: HashMap::new(),
            load_error: None,
            status: None,
            busy: None,
            editing: None,
            forgetting: None,
            edit_key,
            edit_text,
            confirm,
        };
        view.load(cx);
        view
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(|| -> anyhow::Result<_> {
                let memories = memory_api::list_memories(MemoryFilter::default())?;
                let candidates = memory_api::list_memory_candidates()?;
                Ok((memories, candidates, memory_api::list_recent_memory_candidate_attempts()))
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok((memories, candidates, attempts)) => {
                        view.memories = memories
                            .into_iter()
                            .filter(|m| m.state == pivon_memory::metadata::explicit_memory::MemoryState::Confirmed)
                            .collect();
                        view.candidates = candidates;
                        view.attempts = attempts;
                        view.load_error = None;
                    }
                    Err(error) => view.load_error = Some(format!("Could not load memories: {error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run(
        &mut self,
        id: String,
        done: &'static str,
        work: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(id);
        self.status = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(work).await;
            let _ = this.update(cx, |view, cx| {
                view.busy = None;
                view.status = Some(match result {
                    Ok(()) => {
                        view.editing = None;
                        view.forgetting = None;
                        (true, done.to_string())
                    }
                    Err(error) => (false, format!("{error:#}")),
                });
                view.load(cx);
            });
        })
        .detach();
    }

    fn start_edit(
        &mut self,
        editing: Editing,
        record: &MemoryRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_key.update(cx, |i, cx| {
            i.set_text(record.key.clone().unwrap_or_default(), cx)
        });
        self.edit_text.update(cx, |i, cx| {
            i.set_text(record.text.clone().unwrap_or_default(), cx)
        });
        self.edit_text.read(cx).focus(window);
        self.editing = Some(editing);
        self.forgetting = None;
        cx.notify();
    }

    fn save_edit(&mut self, record: MemoryRecord, cx: &mut Context<Self>) {
        let key = self.edit_key.read(cx).text().trim().to_string();
        let text = self.edit_text.read(cx).text().trim().to_string();
        if text.is_empty() {
            self.status = Some((false, "Enter the memory text.".into()));
            cx.notify();
            return;
        }
        let key = if key.is_empty() {
            text.chars().take(48).collect()
        } else {
            key
        };
        match self.editing.clone() {
            Some(Editing::Memory(id)) => {
                let scope = record.scope.clone();
                self.run(
                    id.clone(),
                    "Memory updated.",
                    move || {
                        memory_api::update_memory(id, MemoryUpdate { scope, key, text }).map(|_| ())
                    },
                    cx,
                )
            }
            Some(Editing::Correction(id)) => {
                let scope = record.scope.clone();
                let supersedes = self.supersedes.get(&id).cloned().flatten();
                self.run(
                    id.clone(),
                    "Memory suggestion confirmed.",
                    move || {
                        memory_api::accept_memory_candidate(
                            id,
                            scope,
                            Some(MemoryCandidateCorrection { key, text }),
                            supersedes,
                        )
                        .map(|_| ())
                    },
                    cx,
                )
            }
            None => {}
        }
    }

    fn editor(&self, record: &MemoryRecord, cx: &mut Context<Self>) -> Div {
        let record = record.clone();
        let correcting = matches!(self.editing, Some(Editing::Correction(_)));
        div()
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .child(caption("Title", cx))
            .child(self.edit_key.clone())
            .child(caption("Memory", cx))
            .child(self.edit_text.clone())
            .child(caption(
                format!("Scope stays {}.", scope_label(&record.scope)),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(SPACE_2)
                    .child(
                        Button::new("edit-cancel", "Cancel")
                            .small()
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.editing = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(
                            "edit-save",
                            if correcting {
                                "Confirm corrected memory"
                            } else {
                                "Save"
                            },
                        )
                        .accent()
                        .small()
                        .on_click(cx.listener(move |v, _, _, cx| v.save_edit(record.clone(), cx))),
                    ),
            )
    }

    fn candidate_card(&self, record: &MemoryRecord, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let id = record.id.clone();
        let busy = self.busy.as_deref() == Some(&id);
        let editing = self.editing == Some(Editing::Correction(id.clone()));
        let same_scope: Vec<MemoryRecord> = self
            .memories
            .iter()
            .filter(|m| m.scope == record.scope)
            .cloned()
            .collect();
        let chosen = self.supersedes.get(&id).cloned().flatten();
        let mut el = div()
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .p(SPACE_3)
            .rounded(RADIUS_MD)
            .border_1()
            .border_color(theme.stroke)
            .bg(theme.surface_raised)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        div().flex_1().child(strong(
                            record
                                .key
                                .clone()
                                .unwrap_or_else(|| "Suggested memory".into()),
                        )),
                    )
                    .child(badge(Tone::Accent, scope_label(&record.scope), cx)),
            )
            .child(
                div()
                    .text_size(TEXT_BODY)
                    .child(record.text.clone().unwrap_or_default()),
            )
            .child(caption(
                format!(
                    "Suggested from a conversation on {}",
                    date(record.created_at)
                ),
                cx,
            ));
        if !same_scope.is_empty() {
            let mut options: Vec<(Option<String>, SharedString)> =
                vec![(None, "Adds a new memory".into())];
            options.extend(same_scope.iter().map(|m| {
                (
                    Some(m.id.clone()),
                    SharedString::from(format!(
                        "Replaces {}",
                        m.key.clone().unwrap_or_else(|| "untitled".into())
                    )),
                )
            }));
            let this = cx.entity().downgrade();
            let cid = id.clone();
            el = el.child(segmented(
                format!("supersede-{id}"),
                options,
                &chosen,
                move |value, _, cx| {
                    let _ = this.update(cx, |v, cx| {
                        v.supersedes.insert(cid.clone(), value);
                        cx.notify();
                    });
                },
                cx,
            ));
        }
        if editing {
            return el.child(self.editor(record, cx));
        }
        let (r1, r2, r3) = (record.clone(), record.clone(), id.clone());
        el.child(
            div()
                .flex()
                .justify_end()
                .gap(SPACE_2)
                .child(
                    Button::new(SharedString::from(format!("reject-{id}")), "Reject")
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let id = r3.clone();
                            v.run(
                                id.clone(),
                                "Memory suggestion rejected.",
                                move || memory_api::reject_memory_candidate(id).map(|_| ()),
                                cx,
                            )
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("correct-{id}")), "Correct")
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.start_edit(Editing::Correction(r1.id.clone()), &r1, w, cx)
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("confirm-{id}")), "Confirm")
                        .accent()
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let id = r2.id.clone();
                            let scope = r2.scope.clone();
                            let supersedes = v.supersedes.get(&id).cloned().flatten();
                            v.run(
                                id.clone(),
                                "Memory suggestion confirmed.",
                                move || {
                                    memory_api::accept_memory_candidate(id, scope, None, supersedes)
                                        .map(|_| ())
                                },
                                cx,
                            )
                        })),
                ),
        )
    }

    fn memory_card(&self, record: &MemoryRecord, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let id = record.id.clone();
        let busy = self.busy.as_deref() == Some(&id);
        let mut el = div()
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .p(SPACE_3)
            .rounded(RADIUS_MD)
            .border_1()
            .border_color(theme.stroke)
            .bg(theme.surface_raised)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        div().flex_1().child(strong(
                            record
                                .key
                                .clone()
                                .unwrap_or_else(|| "Untitled memory".into()),
                        )),
                    )
                    .child(badge(Tone::Neutral, scope_label(&record.scope), cx)),
            )
            .child(
                div()
                    .text_size(TEXT_BODY)
                    .child(record.text.clone().unwrap_or_default()),
            )
            .child(caption(
                format!(
                    "{} · created {} · revision {}",
                    match record.provenance {
                        MemoryProvenance::ExplicitUser => "Saved on request",
                        MemoryProvenance::Conversation => "Confirmed suggestion",
                    },
                    date(record.created_at),
                    record.revision
                ),
                cx,
            ));
        if self.editing == Some(Editing::Memory(id.clone())) {
            return el.child(self.editor(record, cx));
        }
        if self.forgetting.as_deref() == Some(&id) {
            let typed = self.confirm.read(cx).text().trim() == "FORGET";
            let scope = record.scope.clone();
            let fid = id.clone();
            return el.child(
                callout(Tone::Critical, cx)
                    .child(body_muted(
                        if record.source_message_id.is_some() {
                            "Forgetting permanently erases this memory and scrubs its originating conversation turn and derived summaries so it cannot resurface. Type FORGET to confirm."
                        } else {
                            "Forgetting permanently erases this memory's text. Type FORGET to confirm."
                        },
                        cx,
                    ))
                    .child(self.confirm.clone())
                    .child(div().flex().justify_end().gap(SPACE_2)
                        .child(Button::new("forget-cancel", "Cancel").small().on_click(cx.listener(|v, _, _, cx| {
                            v.forgetting = None;
                            cx.notify();
                        })))
                        .child(Button::new("forget-go", "Forget memory").critical().small().disabled(!typed || busy).on_click(cx.listener(move |v, _, _, cx| {
                            let id = fid.clone();
                            let scope = scope.clone();
                            v.run(id.clone(), "Memory forgotten.", move || {
                                anyhow::ensure!(memory_api::forget_memory(id, scope)?, "This memory was not found.");
                                Ok(())
                            }, cx)
                        })))),
            );
        }
        let r = record.clone();
        let fid = id.clone();
        el = el.child(
            div()
                .flex()
                .justify_end()
                .gap(SPACE_2)
                .child(
                    Button::new(SharedString::from(format!("edit-{id}")), "Edit")
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.start_edit(Editing::Memory(r.id.clone()), &r, w, cx)
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("forget-{id}")), "Forget")
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.forgetting = Some(fid.clone());
                            v.editing = None;
                            v.confirm.update(cx, |i, cx| i.clear(cx));
                            v.confirm.read(cx).focus(w);
                            cx.notify();
                        })),
                ),
        );
        el
    }
}

impl Render for MemoryView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let learning = self
            .app
            .read(cx)
            .config
            .conversation_memory_learning_enabled;
        let app = self.app.clone();
        let mut page = scroll_column("memory").flex_1().w_full().p(SPACE_6).gap(SPACE_4).child(
            div()
                .flex()
                .items_end()
                .gap(SPACE_2)
                .child(div().flex_1().flex().flex_col().gap(SPACE_1).child(title("Memory")).child(body_muted(
                    "Saved memories are reviewed separately from conversation history. Forgetting a linked memory also erases its source turn.",
                    cx,
                )))
                .child(Button::icon("memory-refresh", Icon::Refresh).subtle().on_click(cx.listener(|v, _, _, cx| v.load(cx)))),
        );
        if let Some((ok, text)) = self.status.clone() {
            page = page.child(
                div()
                    .text_size(TEXT_CAPTION)
                    .text_color(if ok { theme.success } else { theme.critical })
                    .child(text),
            );
        }
        if let Some(error) = self.load_error.clone() {
            page = page.child(
                callout(Tone::Critical, cx)
                    .child(body_muted(error, cx))
                    .child(
                        Button::new("memory-retry", "Retry")
                            .small()
                            .on_click(cx.listener(|v, _, _, cx| v.load(cx))),
                    ),
            );
        }
        let mut review = card(cx).child(setting_row(
            "Suggest memories from conversations",
            None,
            Switch::new("memory-learning", "", learning).on_toggle(move |on, _, cx| {
                app.update(cx, |s, cx| {
                    s.update_quick_config(|c| c.conversation_memory_learning_enabled = on, cx)
                })
            }),
            cx,
        ));
        if self.candidates.is_empty() {
            review = review.child(body_muted("No suggestions need review.", cx));
        }
        for candidate in self.candidates.clone() {
            review = review.child(self.candidate_card(&candidate, cx));
        }
        if !self.attempts.is_empty() {
            review = review
                .child(caption("Recent suggestion checks", cx))
                .children(self.attempts.iter().take(5).map(|a| {
                    let label = match a.state {
                        MemoryCandidateAttemptState::Queued => "Queued".to_string(),
                        MemoryCandidateAttemptState::CandidatesCreated => {
                            format!("{} suggestion(s)", a.candidate_count)
                        }
                        MemoryCandidateAttemptState::NoCandidates => "Nothing to suggest".into(),
                        MemoryCandidateAttemptState::SkippedDisabled => {
                            "Skipped: suggestions off".into()
                        }
                        MemoryCandidateAttemptState::SkippedBusy => "Skipped: model busy".into(),
                        MemoryCandidateAttemptState::SkippedStale => {
                            "Skipped: conversation changed".into()
                        }
                        MemoryCandidateAttemptState::SkippedUnavailable => {
                            "Skipped: model unavailable".into()
                        }
                        MemoryCandidateAttemptState::Failed => "Failed".into(),
                    };
                    div()
                        .flex()
                        .gap(SPACE_2)
                        .text_size(TEXT_CAPTION)
                        .text_color(theme.ink_muted)
                        .child(div().w(px(110.)).child(date(a.updated_at)))
                        .child(label)
                }));
        }
        page = page.child(
            div()
                .flex()
                .flex_col()
                .gap(SPACE_2)
                .child(subtitle("Suggestions"))
                .child(review),
        );
        let mut saved = div()
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .child(subtitle("Saved memories"));
        if self.memories.is_empty() && self.load_error.is_none() {
            saved = saved.child(body_muted("No saved memories.", cx));
        }
        for memory in self.memories.clone() {
            saved = saved.child(self.memory_card(&memory, cx));
        }
        page.child(saved)
    }
}
