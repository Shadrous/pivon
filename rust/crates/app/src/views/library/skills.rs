//! Skills: discovered skills, their declared access, install and removal.

use crate::assets::Icon;
use crate::components::input::{InputEvent, TextInput};
use crate::components::*;
use crate::state::AppState;
use crate::theme::*;
use gpui::{div, prelude::*, Context, Div, Entity, SharedString, Subscription, Window};
use piertanova_api::skills::{SkillManifest, SkillSourcePhase};
use piertanova_tools::skills::SkillSource;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Installed,
    Available,
}

pub struct SkillsView {
    app: Entity<AppState>,
    filter: Filter,
    inspecting: Option<String>,
    source: Entity<TextInput>,
    _subs: Vec<Subscription>,
}

fn identity(skill: &SkillManifest) -> String {
    skill
        .install_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| skill.name.clone())
}

fn source_label(source: Option<&SkillSource>) -> String {
    match source {
        None => "Local file · unverified".into(),
        Some(SkillSource::Repository {
            repository,
            reference,
        }) => match reference {
            Some(r) => format!("Repository: {repository} @ {r}"),
            None => format!("Repository: {repository} (default branch)"),
        },
        Some(SkillSource::Url { url }) => format!("URL: {url}"),
        Some(SkillSource::Local { path }) => format!("Local: {} · unverified", path.display()),
    }
}

impl SkillsView {
    pub fn new(app: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = cx.new(|cx| TextInput::new(cx, "owner/repo, URL or local path"));
        let subs = vec![
            cx.observe(&app, |_, _, cx| cx.notify()),
            cx.subscribe(&source, |view, input, event, cx| {
                if let InputEvent::Submit = event {
                    let text = input.read(cx).text().to_string();
                    view.app.update(cx, |s, cx| s.install_skill_from(text, cx));
                    input.update(cx, |i, cx| i.clear(cx));
                }
            }),
        ];
        app.update(cx, |s, cx| s.reload_skills(cx));
        Self {
            app,
            filter: Filter::All,
            inspecting: None,
            source,
            _subs: subs,
        }
    }

    fn details(&self, skill: &SkillManifest, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let list = |title: &str, items: &[String], empty: &str, cx: &App| {
            div()
                .flex()
                .flex_col()
                .gap(SPACE_1)
                .child(caption(title.to_string(), cx))
                .when(items.is_empty(), |el| {
                    el.child(body_muted(empty.to_string(), cx))
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(SPACE_1)
                        .children(items.iter().map(|i| badge(Tone::Neutral, i.clone(), cx))),
                )
        };
        div()
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .pt(SPACE_2)
            .border_t_1()
            .border_color(theme.stroke)
            .child(caption(source_label(skill.source.as_ref()), cx))
            .when_some(skill.content_hash.clone(), |el, h| {
                el.child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(TEXT_CAPTION)
                        .text_color(theme.ink_muted)
                        .child(format!("SHA-256: {h}")),
                )
            })
            .child(list(
                "Declared tool access",
                &skill.tools,
                "None declared.",
                cx,
            ))
            .child(list(
                "Declared permissions",
                &skill.permissions,
                "Unknown. This skill declares no permission metadata.",
                cx,
            ))
            .when(!skill.scripts.is_empty(), |el| {
                el.child(list("Scripts", &skill.scripts, "", cx))
            })
            .when_some(
                skill
                    .declared_risk_level
                    .clone()
                    .filter(|d| *d != skill.risk_level),
                |el, declared| {
                    el.child(caption(
                        format!(
                            "The skill declares {declared} risk; Piertanova assessed {}.",
                            skill.risk_level
                        ),
                        cx,
                    ))
                },
            )
    }

    fn skill_card(&self, skill: &SkillManifest, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let id = identity(skill);
        let busy = self.app.read(cx).skill_busy(skill);
        let open = self.inspecting.as_deref() == Some(&id);
        let risk = match skill.risk_level.as_str() {
            "high" => Tone::Critical,
            "medium" => Tone::Caution,
            _ => Tone::Success,
        };
        let (install_skill, remove_skill) = (skill.clone(), skill.clone());
        let (app1, app2) = (self.app.clone(), self.app.clone());
        let toggle = id.clone();
        div()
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
                    .child(icon(Icon::Skills, theme.accent, gpui::px(18.)))
                    .child(
                        div().flex_1().min_w_0().child(strong(
                            skill
                                .display_name
                                .clone()
                                .unwrap_or_else(|| skill.name.clone()),
                        )),
                    )
                    .child(badge(risk, format!("{} risk", skill.risk_level), cx))
                    .when(skill.is_installed, |el| {
                        el.child(badge(Tone::Success, "Installed", cx))
                    }),
            )
            .child(body_muted(skill.description.clone(), cx))
            .child(caption(
                format!(
                    "{} · v{} · {}",
                    skill
                        .author
                        .clone()
                        .unwrap_or_else(|| "Unknown author".into()),
                    skill.version,
                    skill.provenance_status
                ),
                cx,
            ))
            .when(!skill.verified, |el| {
                el.child(caption("Source has not been independently verified.", cx))
            })
            .when(open, |el| el.child(self.details(skill, cx)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(SPACE_2)
                    .child(
                        Button::new(
                            SharedString::from(format!("inspect-{id}")),
                            if open { "Hide details" } else { "Inspect" },
                        )
                        .small()
                        .subtle()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.inspecting = if v.inspecting.as_deref() == Some(&toggle) {
                                None
                            } else {
                                Some(toggle.clone())
                            };
                            cx.notify();
                        })),
                    )
                    .when(skill.can_remove, |el| {
                        el.child(
                            Button::new(SharedString::from(format!("remove-{id}")), "Remove")
                                .small()
                                .critical()
                                .disabled(busy)
                                .on_click(move |_, _, cx| {
                                    app2.update(cx, |s, cx| {
                                        s.remove_skill(remove_skill.clone(), cx)
                                    })
                                }),
                        )
                    })
                    .when(!skill.is_installed || skill.can_update, |el| {
                        el.child(
                            Button::new(
                                SharedString::from(format!("install-{id}")),
                                if busy {
                                    "Working…"
                                } else if skill.is_installed {
                                    "Update"
                                } else {
                                    "Install"
                                },
                            )
                            .small()
                            .accent()
                            .disabled(busy)
                            .on_click(move |_, _, cx| {
                                app1.update(cx, |s, cx| s.install_skill(install_skill.clone(), cx))
                            }),
                        )
                    }),
            )
    }
}

use gpui::App;

impl Render for SkillsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.app.read(cx);
        let skills = state.skills.clone();
        let sources = state.skill_sources.clone();
        let installed = skills.iter().filter(|s| s.is_installed).count();
        let filter = self.filter;
        let visible: Vec<SkillManifest> = skills
            .iter()
            .filter(|s| match filter {
                Filter::All => true,
                Filter::Installed => s.is_installed,
                Filter::Available => !s.is_installed,
            })
            .cloned()
            .collect();
        let this = cx.entity().downgrade();
        let app = self.app.clone();
        let mut page = scroll_column("skills")
            .flex_1()
            .w_full()
            .p(SPACE_6)
            .gap(SPACE_4)
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(SPACE_1)
                            .child(title("Skills"))
                            .child(body_muted(
                                "Review discovered skills and the access they ask for.",
                                cx,
                            )),
                    )
                    .child(
                        Button::icon("skills-refresh", Icon::Refresh)
                            .subtle()
                            .on_click(move |_, _, cx| app.update(cx, |s, cx| s.reload_skills(cx))),
                    ),
            )
            .child(
                card(cx)
                    .child(strong("Add a skill"))
                    .child(
                        div()
                            .flex()
                            .gap(SPACE_2)
                            .child(div().flex_1().child(self.source.clone()))
                            .child(Button::new("skill-add", "Install").on_click(cx.listener(
                                |v, _, _, cx| {
                                    let text = v.source.read(cx).text().to_string();
                                    v.app.update(cx, |s, cx| s.install_skill_from(text, cx));
                                    v.source.update(cx, |i, cx| i.clear(cx));
                                },
                            ))),
                    )
                    .child(caption("Online sources need web access turned on.", cx)),
            );
        let problems: Vec<_> = sources
            .iter()
            .filter(|s| {
                matches!(
                    s.phase,
                    SkillSourcePhase::Partial | SkillSourcePhase::Unavailable
                )
            })
            .collect();
        if !problems.is_empty() {
            page = page.child(
                callout(Tone::Caution, cx)
                    .child(strong("Some skill folders could not be read"))
                    .children(problems.into_iter().map(|p| {
                        caption(
                            format!(
                                "{}: {}",
                                p.source_id,
                                p.error.clone().unwrap_or_else(|| format!("{:?}", p.phase))
                            ),
                            cx,
                        )
                    })),
            );
        }
        page = page.child(segmented(
            "skill-filter",
            vec![
                (Filter::All, format!("All  {}", skills.len()).into()),
                (Filter::Installed, format!("Installed  {installed}").into()),
                (
                    Filter::Available,
                    format!("Available  {}", skills.len() - installed).into(),
                ),
            ],
            &filter,
            move |f, _, cx| {
                let _ = this.update(cx, |v, cx| {
                    v.filter = f;
                    cx.notify();
                });
            },
            cx,
        ));
        if visible.is_empty() {
            page = page.child(body_muted(
                match filter {
                    Filter::Installed => "No installed skills.",
                    Filter::Available => "No installable skills were found.",
                    Filter::All if sources.iter().all(|s| s.phase == SkillSourcePhase::Missing) => {
                        "No skill folders exist yet. Add a skill above, then refresh."
                    }
                    Filter::All => "No skills were found in the skill folders.",
                },
                cx,
            ));
        }
        for skill in visible {
            page = page.child(self.skill_card(&skill, cx));
        }
        page
    }
}
