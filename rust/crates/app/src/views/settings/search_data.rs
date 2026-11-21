use super::*;

impl SettingsView {
    pub(super) fn search(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let theme = *cx.theme();
        let this = cx.entity().downgrade();
        let mut out = vec![any(self.heading(
            "Search and sources",
            "How web results are ranked. Scores rank results; they do not verify citations.",
            cx,
        ))];
        let dec = this.clone();
        let inc = this.clone();
        let weight = (d.trust_weight * 100.0).round() as i64;
        out.push(any(card(cx).child(setting_row(
            "Trust weighting",
            Some(format!("{weight}% source trust, {}% relevance.", 100 - weight).into()),
            stepper(
                "trust",
                format!("{:.2}", d.trust_weight).into(),
                move |_, cx| {
                    let _ = dec.update(cx, |v, cx| {
                        v.edit(cx, |c| {
                            c.trust_weight =
                                ((c.trust_weight - 0.05).max(0.0) * 100.0).round() / 100.0
                        })
                    });
                },
                move |_, cx| {
                    let _ = inc.update(cx, |v, cx| {
                        v.edit(cx, |c| {
                            c.trust_weight =
                                ((c.trust_weight + 0.05).min(1.0) * 100.0).round() / 100.0
                        })
                    });
                },
                cx,
            ),
            cx,
        ))));

        let mut prefs = card(cx)
            .child(strong("Your domain preferences"))
            .child(caption(
            "Set from the source cards under answers. Clearing one returns the domain to neutral.",
            cx,
        ));
        if self.preferences.is_empty() {
            prefs = prefs.child(body_muted("No domain preferences yet.", cx));
        }
        for pref in self.preferences.clone() {
            let app = self.app.clone();
            let view = this.clone();
            let domain = pref.domain.clone();
            prefs = prefs.child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .flex_1()
                            .font_family(FONT_MONO)
                            .text_size(px(13.))
                            .child(pref.domain.clone()),
                    )
                    .child(badge(
                        if pref.preference > 0 {
                            Tone::Success
                        } else {
                            Tone::Critical
                        },
                        if pref.preference > 0 {
                            "Prefer"
                        } else {
                            "Avoid"
                        },
                        cx,
                    ))
                    .child(
                        Button::new(
                            SharedString::from(format!("clear-pref-{}", pref.domain)),
                            "Clear",
                        )
                        .small()
                        .on_click(move |_, _, cx| {
                            app.update(cx, |s, cx| s.set_domain_pref(domain.clone(), None, cx));
                            let view = view.clone();
                            cx.spawn(async move |cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(300))
                                    .await;
                                let _ = view.update(cx, |v, cx| v.load_trust(cx));
                            })
                            .detach();
                        }),
                    ),
            );
        }
        out.push(any(prefs));

        let mut trust = card(cx)
            .child(strong("Ranking scores"))
            .child(caption("Curated priors and older aggregate ratings whose origin may not be recorded. These are not your preferences.", cx))
            .child(self.trust_filter.clone());
        if let Some(error) = self.trust_error.clone() {
            trust = trust.child(self.error_text(error, cx));
        }
        for record in self.trusted.clone() {
            let view = this.clone();
            let domain = record.domain.clone();
            trust = trust.child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .flex_1()
                            .font_family(FONT_MONO)
                            .text_size(px(13.))
                            .child(record.domain.clone()),
                    )
                    .child(
                        div()
                            .text_size(TEXT_CAPTION)
                            .text_color(theme.ink_muted)
                            .child(format!(
                                "{:.2} · {} ratings · {}",
                                record.trust_score, record.total_ratings, record.tier
                            )),
                    )
                    .child(
                        Button::icon(
                            SharedString::from(format!("del-trust-{}", record.domain)),
                            Icon::Trash,
                        )
                        .subtle()
                        .small()
                        .on_click(move |_, _, cx| {
                            let domain = domain.clone();
                            let view = view.clone();
                            state::run_or_toast(
                                cx,
                                "Could not remove the domain",
                                move || piertanova_api::search::delete_trusted_domain(domain),
                                move |_, cx| {
                                    let _ = view.update(cx, |v, cx| v.load_trust(cx));
                                },
                            );
                        }),
                    ),
            );
        }
        out.push(any(trust));
        out
    }

    pub(super) fn memory(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let this = cx.entity().downgrade();
        let dec = this.clone();
        let inc = this.clone();
        let app = self.app.clone();
        vec![
            any(self.heading("Memory", "What Piertanova keeps between conversations.", cx)),
            any(card(cx)
                .child(self.switch_row(
                    "learning",
                    "Suggest memories from conversations",
                    "After a completed turn, Piertanova may suggest facts to remember. Nothing is saved until you review it.",
                    d.conversation_memory_learning_enabled,
                    |c, v| c.conversation_memory_learning_enabled = v,
                    cx,
                ))
                .child(divider(cx))
                .child(setting_row(
                    "Memory budget",
                    Some("Most tokens of saved memories added to each request. 0 turns memory injection off.".into()),
                    stepper(
                        "memory-cap",
                        d.explicit_memory_token_cap.to_string().into(),
                        move |_, cx| {
                            let _ = dec.update(cx, |v, cx| v.edit(cx, |c| c.explicit_memory_token_cap = c.explicit_memory_token_cap.saturating_sub(128)));
                        },
                        move |_, cx| {
                            let _ = inc.update(cx, |v, cx| {
                                v.edit(cx, |c| c.explicit_memory_token_cap = (c.explicit_memory_token_cap + 128).min(piertanova_core::config::MAX_EXPLICIT_MEMORY_TOKEN_CAP))
                            });
                        },
                        cx,
                    ),
                    cx,
                ))
                .child(divider(cx))
                .child(setting_row(
                    "Saved memories and suggestions",
                    Some("Review, edit or forget what Piertanova remembers.".into()),
                    Button::new("open-memory", "Open memory").on_click(move |_, _, cx| app.update(cx, |s, cx| s.show_section(LibrarySection::Memory, cx))),
                    cx,
                ))),
        ]
    }

    pub(super) fn data(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = *cx.theme();
        let _ = window;
        let mut out = vec![any(self.heading(
            "Data and backup",
            "Everything is stored on this device.",
            cx,
        ))];
        let mut storage = card(cx).child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(strong("Storage"))
                .child(div().flex_1())
                .child(
                    Button::new("open-data", "Open data folder")
                        .with_icon(Icon::Folder)
                        .small()
                        .on_click(cx.listener(|v, _, _, cx| v.open_folder(AppFolder::Data, cx))),
                ),
        );
        match (&self.storage, &self.storage_error) {
            (Some(s), _) => {
                let rows = [
                    ("Conversations", s.session_count),
                    ("Messages", s.message_count),
                    ("Summaries", s.summary_count),
                    ("Memories", s.memory_count),
                    ("Knowledge documents", s.document_count),
                    ("Knowledge chunks", s.chunk_count),
                    ("Ranked domains", s.trust_domain_count),
                    ("Scheduled tasks", s.scheduled_task_count),
                ];
                storage =
                    storage
                        .child(div().flex().flex_wrap().gap(SPACE_2).children(
                            rows.into_iter().map(|(l, n)| {
                                div()
                                    .w(px(150.))
                                    .flex()
                                    .flex_col()
                                    .p(SPACE_2)
                                    .rounded(RADIUS_SM)
                                    .bg(theme.surface_sunken)
                                    .child(
                                        div()
                                            .text_size(TEXT_CAPTION)
                                            .text_color(theme.ink_muted)
                                            .child(l),
                                    )
                                    .child(div().font_family(FONT_MONO).child(n.to_string()))
                            }),
                        ))
                        .child(caption(
                            format!(
                                "Database size: {:.1} MB",
                                s.database_size_bytes as f64 / 1_048_576.0
                            ),
                            cx,
                        ));
            }
            (None, Some(e)) => {
                storage = storage.child(self.error_text(e.clone(), cx)).child(
                    Button::new("retry-storage", "Retry")
                        .small()
                        .on_click(cx.listener(|v, _, _, cx| v.load_storage(cx))),
                );
            }
            _ => storage = storage.child(caption("Loading storage counts…", cx)),
        }
        out.push(any(storage));

        let mut backup = card(cx)
            .child(strong("Full backup"))
            .child(body_muted("Exports conversations and branches, summaries, memories, ranking data and scheduled tasks as JSON. Models, vectors and source files are not included.", cx))
            .child(div().flex().gap(SPACE_2)
                .child(Button::new("export-backup", "Export backup").on_click(cx.listener(|v, _, _, cx| v.export_backup(cx))))
                .child(Button::new("choose-backup", if self.backup_path.is_some() { "Choose another file" } else { "Restore from backup…" }).on_click(cx.listener(|v, _, _, cx| v.choose_backup(cx)))));
        if let Some(path) = &self.backup_path {
            backup = backup.child(caption(format!("Selected: {}", path.display()), cx));
        }
        if let Some(status) = self.backup.clone() {
            let (tone, text) = match status.phase {
                BackupOperationPhase::Completed if status.kind == BackupOperationKind::Validate => (Tone::Success, format!("Backup is valid. {}", status.message)),
                BackupOperationPhase::Completed => (Tone::Success, format!("Restore completed. {}", status.message)),
                BackupOperationPhase::Failed => (Tone::Critical, status.error_message.clone().unwrap_or(status.message.clone())),
                BackupOperationPhase::CommittedNeedsRefresh => (
                    Tone::Caution,
                    "The restore was saved, but the app did not finish refreshing. Do not import again; restart Piertanova.".to_string(),
                ),
                _ => (Tone::Neutral, status.message.clone()),
            };
            backup = backup.child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(badge(
                        tone,
                        format!("{:?}", status.phase).replace('_', " "),
                        cx,
                    ))
                    .child(div().flex_1().child(caption(text, cx))),
            );
            if let Some(report) = status
                .result_json
                .as_ref()
                .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
            {
                let counts: Vec<String> = [
                    "session_count",
                    "message_count",
                    "summary_count",
                    "explicit_memory_count",
                    "trust_domain_count",
                    "scheduled_task_count",
                ]
                .iter()
                .filter_map(|k| {
                    report
                        .get(*k)
                        .and_then(|v| v.as_u64())
                        .map(|n| format!("{}: {n}", k.trim_end_matches("_count").replace('_', " ")))
                })
                .collect();
                if !counts.is_empty() {
                    backup = backup.child(caption(counts.join(" · "), cx));
                }
            }
        }
        if let Some(error) = self.backup_error.clone() {
            backup = backup.child(self.error_text(error, cx));
        }
        if self.validated_path.is_some() {
            backup = backup.child(
                callout(Tone::Caution, cx)
                    .child(body_muted("Restoring replaces the conversations, memories, ranking data and tasks stored here with the backup's contents.", cx))
                    .child(div().flex().justify_end().child(Button::new("restore-backup", "Restore backup").critical().on_click(cx.listener(|v, _, w, cx| v.ask(Confirm::RestoreBackup, w, cx))))),
            );
        }
        out.push(any(backup));

        let danger = |id: &'static str, title: &str, help: &str, button: &str| {
            (id, title.to_string(), help.to_string(), button.to_string())
        };
        let rows = [
            danger("wipe-vectors", "Clear the vector cache", "Deletes cached vector index files without touching knowledge documents. Indexes then need a rebuild.", "Clear cache"),
            danger("reset-trust", "Reset ranking scores", "Restores ranking scores to the curated defaults. Your domain preferences stay.", "Reset scores"),
            danger("wipe-chats", "Delete all conversations", "Deletes every conversation, message and summary. Global and project memories stay.", "Delete all"),
        ];
        let mut zone = card(cx).child(strong("Clean up"));
        for (id, title, help, button) in rows {
            zone = zone.child(setting_row(
                title,
                Some(help.into()),
                Button::new(id, button).critical().on_click(cx.listener(
                    move |v, _, w, cx| match id {
                        "wipe-vectors" => state::run_or_toast(
                            cx,
                            "Could not clear the cache",
                            piertanova_api::export::wipe_vector_cache,
                            |n, cx| state::notify(cx, format!("Cleared {n} vector cache file(s).")),
                        ),
                        "reset-trust" => state::run_or_toast(
                            cx,
                            "Could not reset scores",
                            piertanova_api::export::reset_trust_scores,
                            |_, cx| {
                                state::notify(
                                    cx,
                                    "Ranking scores were reset to the curated defaults.",
                                )
                            },
                        ),
                        _ => v.ask(Confirm::WipeConversations, w, cx),
                    },
                )),
                cx,
            ));
        }
        out.push(any(zone));
        out
    }

    pub(super) fn shortcuts(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = *cx.theme();
        let check = self.validate_shortcuts(cx);
        let mut out = vec![any(self.heading(
            "Shortcuts",
            "Use Ctrl, Alt or Shift with one letter, digit, Space or F1 to F11.",
            cx,
        ))];
        out.push(any(card(cx)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_1)
                    .child(div().text_size(TEXT_BODY).child("Show or hide Piertanova"))
                    .child(caption("Works from any app.", cx))
                    .child(self.summon.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(caption(format!("Saved: {}", self.saved.hotkey_summon), cx))
                    .child(div().flex_1())
                    .child(
                        Button::new("retry-summon", "Register again")
                            .small()
                            .on_click(cx.listener(|v, _, _, cx| v.retry_summon(cx))),
                    ),
            )
            .child(divider(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_1)
                    .child(
                        div()
                            .text_size(TEXT_BODY)
                            .child("Switch between bar and docked window"),
                    )
                    .child(caption("Works while Piertanova is focused.", cx))
                    .child(self.dock.clone()),
            )
            .when_some(check.err(), |el, e| {
                el.child(
                    div()
                        .text_size(TEXT_CAPTION)
                        .text_color(theme.critical)
                        .child(e),
                )
            })));
        out.push(any(card(cx).child(strong("Built in")).children(
            [
                ("Escape", "Close settings or return to the bar"),
                ("Enter", "Send"),
                ("Shift + Enter", "New line"),
                (
                    if cfg!(target_os = "macos") {
                        "Cmd + N"
                    } else {
                        "Ctrl + N"
                    },
                    "New conversation",
                ),
            ]
            .into_iter()
            .map(|(k, d)| {
                div()
                    .flex()
                    .text_size(TEXT_CAPTION)
                    .child(div().w(px(140.)).font_family(FONT_MONO).child(k))
                    .child(div().text_color(theme.ink_muted).child(d))
            }),
        )));
        out
    }
}
