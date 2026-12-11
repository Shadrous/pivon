//! Scheduled tasks: saved schedules, latest outcomes, run history, pause,
//! resume and cancel.

use crate::assets::Icon;
use crate::components::*;
use crate::runtime;
use crate::state::{self, AppState};
use crate::theme::*;
use gpui::{div, prelude::*, px, App, Context, Div, Entity, SharedString, Subscription, Window};
use pivon_api::desktop::{self, ScheduledTaskState, ScheduledTaskView};
use pivon_memory::metadata::ScheduledTaskRunRecord;
use std::collections::HashMap;

pub struct ScheduleView {
    _app: Entity<AppState>,
    tasks: Vec<ScheduledTaskView>,
    error: Option<String>,
    loading: bool,
    expanded: Option<String>,
    history: HashMap<String, Result<Vec<ScheduledTaskRunRecord>, String>>,
    busy: Option<String>,
    last_revision: u64,
    _app_sub: Subscription,
}

fn time(ts: u64) -> String {
    if ts == 0 {
        return "Not available".into();
    }
    chrono::DateTime::from_timestamp(ts as i64, 0)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "Not available".into())
}

impl ScheduleView {
    pub fn new(app: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let initial_revision = app.read(cx).schedule_revision;
        let _app_sub = cx.observe(&app, |view, app, cx| {
            let rev = app.read(cx).schedule_revision;
            if rev != view.last_revision {
                view.last_revision = rev;
                view.load(cx);
            }
        });
        let mut view = Self {
            _app: app,
            tasks: Vec::new(),
            error: None,
            loading: false,
            expanded: None,
            history: HashMap::new(),
            busy: None,
            last_revision: initial_revision,
            _app_sub,
        };
        view.load(cx);
        view
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(|| desktop::list_scheduled_tasks(false)).await;
            let _ = this.update(cx, |view, cx| {
                view.loading = false;
                match result {
                    Ok(tasks) => {
                        view.tasks = tasks;
                        view.error = None;
                    }
                    Err(error) => {
                        view.error = Some(format!("Could not refresh scheduled tasks: {error:#}"))
                    }
                }
                if let Some(id) = view.expanded.clone() {
                    view.load_history(id, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_history(&mut self, id: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking({
                let id = id.clone();
                move || desktop::list_scheduled_task_runs(&id)
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                view.history
                    .insert(id, result.map_err(|e| format!("{e:#}")));
                cx.notify();
            });
        })
        .detach();
    }

    fn act(&mut self, id: String, action: &'static str, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking({
                let id = id.clone();
                move || match action {
                    "cancel" => pivon_api::system::cancel_scheduled_task(&id),
                    "pause" => pivon_api::system::set_scheduled_task_enabled(&id, false),
                    _ => pivon_api::system::set_scheduled_task_enabled(&id, true),
                }
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = None;
                match result {
                    Ok(true) => state::notify(
                        cx,
                        match action {
                            "cancel" => {
                                "Cancellation requested. The run history shows its final state."
                            }
                            "pause" => "Task paused.",
                            _ => "Task resumed.",
                        },
                    ),
                    Ok(false) => state::notify_error(cx, "The task request was not accepted."),
                    Err(error) => state::notify_error(cx, format!("Task action failed: {error:#}")),
                }
                view.load(cx);
            });
        })
        .detach();
    }

    fn run_row(run: &ScheduledTaskRunRecord, cx: &App) -> Div {
        let theme = cx.theme();
        let tone = match run.status.as_str() {
            "success" | "succeeded" | "completed" => Tone::Success,
            "failed" => Tone::Critical,
            "needs-attention" | "needs-review" | "delayed" => Tone::Caution,
            _ => Tone::Neutral,
        };
        div()
            .flex()
            .flex_col()
            .gap(SPACE_1)
            .p(SPACE_2)
            .rounded(RADIUS_SM)
            .bg(theme.surface_sunken)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(badge(tone, run.status.clone(), cx))
                    .child(caption(
                        format!(
                            "Occurrence {} · attempt {}",
                            time(run.occurrence_at),
                            run.attempt
                        ),
                        cx,
                    )),
            )
            .when_some(run.started_at, |el, t| {
                el.child(caption(format!("Started {}", time(t)), cx))
            })
            .when_some(run.finished_at, |el, t| {
                el.child(caption(format!("Finished {}", time(t)), cx))
            })
            .when_some(run.result.clone(), |el, r| {
                el.child(
                    div()
                        .text_size(TEXT_CAPTION)
                        .child(r.chars().take(600).collect::<String>()),
                )
                .when(run.result_truncated, |el| {
                    el.child(caption("Saved result shortened.", cx))
                })
            })
            .when_some(run.error.clone(), |el, e| {
                el.child(
                    div()
                        .text_size(TEXT_CAPTION)
                        .text_color(theme.critical)
                        .child(e),
                )
            })
            .when_some(run.transcript_ref.clone(), |el, t| {
                el.child(caption(format!("Transcript: {t}"), cx))
            })
    }

    fn task_card(&self, view: &ScheduledTaskView, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let task = &view.task;
        let id = task.id.clone();
        let state = view.state();
        let tone = match state {
            ScheduledTaskState::NeedsAttention => Tone::Caution,
            ScheduledTaskState::Delayed => Tone::Caution,
            ScheduledTaskState::Enabled => Tone::Success,
            ScheduledTaskState::Cancelled | ScheduledTaskState::Removed => Tone::Neutral,
            ScheduledTaskState::CancellationRequested => Tone::Accent,
            _ => Tone::Neutral,
        };
        let open = self.expanded.as_deref() == Some(&id);
        let busy = self.busy.as_deref() == Some(&id);
        let active = !matches!(
            state,
            ScheduledTaskState::Cancelled
                | ScheduledTaskState::Removed
                | ScheduledTaskState::Completed
                | ScheduledTaskState::CancellationRequested
        );
        let next_run = view
            .next_run_at()
            .map(|ts| format!(" · next run {}", time(ts)))
            .unwrap_or_default();
        let (t1, t2, t3) = (id.clone(), id.clone(), id.clone());
        let mut el = div()
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .p(SPACE_4)
            .rounded(RADIUS_MD)
            .border_1()
            .border_color(theme.stroke)
            .bg(theme.surface_raised)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(icon(Icon::Clock, theme.accent, px(16.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(strong(if task.description.is_empty() {
                                task.payload.clone()
                            } else {
                                task.description.clone()
                            })),
                    )
                    .child(badge(Tone::Neutral, view.kind_label().to_string(), cx))
                    .child(badge(tone, state.label(), cx)),
            )
            .child(caption(
                format!(
                    "{}{next_run} · {} run(s)",
                    view.schedule_label(),
                    task.run_count
                ),
                cx,
            ))
            .child(caption(
                format!(
                    "Latest run: {}",
                    view.last_run
                        .as_ref()
                        .map(|r| r.status.clone())
                        .or(task.last_status.clone())
                        .unwrap_or_else(|| "none recorded".into())
                ),
                cx,
            ))
            .when(state == ScheduledTaskState::NeedsAttention, |el| {
                el.child(
                    callout(Tone::Caution, cx).child(body_muted(
                        view.last_run
                            .as_ref()
                            .and_then(|r| r.error.clone())
                            .unwrap_or_else(|| "This task needs your attention.".into()),
                        cx,
                    )),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(SPACE_2)
                    .child(
                        Button::new(
                            SharedString::from(format!("hist-{id}")),
                            if open { "Hide history" } else { "Run history" },
                        )
                        .small()
                        .subtle()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if v.expanded.as_deref() == Some(&t1) {
                                v.expanded = None;
                            } else {
                                v.expanded = Some(t1.clone());
                                v.load_history(t1.clone(), cx);
                            }
                            cx.notify();
                        })),
                    )
                    .when(active, |el| {
                        el.child(
                            Button::new(
                                SharedString::from(format!("toggle-{id}")),
                                if task.enabled { "Pause" } else { "Resume" },
                            )
                            .small()
                            .disabled(busy)
                            .on_click({
                                let enabled = task.enabled;
                                cx.listener(move |v, _, _, cx| {
                                    v.act(t2.clone(), if enabled { "pause" } else { "resume" }, cx)
                                })
                            }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("cancel-{id}")), "Cancel task")
                                .small()
                                .critical()
                                .disabled(busy)
                                .on_click(
                                    cx.listener(move |v, _, _, cx| v.act(t3.clone(), "cancel", cx)),
                                ),
                        )
                    }),
            );
        if open {
            el = match self.history.get(&id) {
                None => el.child(caption("Loading run history…", cx)),
                Some(Err(e)) => el.child(
                    div()
                        .text_size(TEXT_CAPTION)
                        .text_color(theme.critical)
                        .child(format!("Could not load run history: {e}")),
                ),
                Some(Ok(runs)) if runs.is_empty() => {
                    el.child(body_muted("No runs recorded yet.", cx))
                }
                Some(Ok(runs)) => el
                    .child(caption(
                        if runs.len() >= pivon_memory::metadata::MAX_SCHEDULED_RUN_HISTORY {
                            "Latest 100 runs; older ones may be omitted."
                        } else {
                            "Latest runs"
                        },
                        cx,
                    ))
                    .children(runs.iter().rev().map(|r| Self::run_row(r, cx))),
            };
        }
        el
    }
}

impl Render for ScheduleView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let mut page = scroll_column("schedule").flex_1().w_full().p(SPACE_6).gap(SPACE_4).child(
            div()
                .flex()
                .items_end()
                .gap(SPACE_2)
                .child(div().flex_1().flex().flex_col().gap(SPACE_1).child(title("Scheduled Tasks")).child(body_muted("Saved tasks, their recent outcomes and anything that needs a follow-up.", cx)))
                .child(Button::icon("schedule-refresh", Icon::Refresh).subtle().disabled(self.loading).on_click(cx.listener(|v, _, _, cx| v.load(cx)))),
        );
        if let Some(error) = self.error.clone() {
            page = page.child(
                div()
                    .text_size(TEXT_CAPTION)
                    .text_color(theme.critical)
                    .child(error),
            );
        }
        if self.tasks.is_empty() && !self.loading && self.error.is_none() {
            page = page.child(card(cx).child(strong("No scheduled tasks yet")).child(body_muted("Ask in chat to schedule something. It appears here with its schedule and run outcomes.", cx)));
        }
        for task in self.tasks.clone() {
            page = page.child(self.task_card(&task, cx));
        }
        page
    }
}
