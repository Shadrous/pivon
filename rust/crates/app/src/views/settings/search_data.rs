use super::*;

impl SettingsView {
    pub(super) fn search(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let theme = *cx.theme();
        let this = cx.entity().downgrade();
        let mut out = vec![any(self.heading("Search and sources", cx))];
        let dec = this.clone();
        let inc = this.clone();
        let weight = (d.trust_weight * 100.0).round() as i64;
        out.push(any(card(cx).child(detail_row(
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
                                move || pivon_api::search::delete_trusted_domain(domain),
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
            any(self.heading("Memory", cx)),
            any(card(cx)
                .child(self.switch_row(
                    "learning",
                    "Suggest memories from conversations",
                    "",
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
                                v.edit(cx, |c| c.explicit_memory_token_cap = (c.explicit_memory_token_cap + 128).min(pivon_core::config::MAX_EXPLICIT_MEMORY_TOKEN_CAP))
                            });
                        },
                        cx,
                    ),
                    cx,
                ))
                .child(divider(cx))
                .child(setting_row(
                    "Saved memories and suggestions",
                    None,
                    Button::new("open-memory", "Open memory").on_click(move |_, _, cx| app.update(cx, |s, cx| s.show_section(LibrarySection::Memory, cx))),
                    cx,
                ))),
        ]
    }

    pub(super) fn data(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = *cx.theme();
        let _ = window;
        let mut out = vec![any(self.heading("Data and backup", cx))];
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
                    "The restore was saved, but the app did not finish refreshing. Do not import again; restart Pivon.".to_string(),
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

        out.push(any(self.file_batches_card(cx)));

        let mut maintenance = card(cx)
            .child(strong("Conversation index"))
            .child(detail_row(
                "Rebuild conversation index",
                Some("Re-indexes all non-forgotten conversation turns for history recall (distinct from background Dreamer passes).".into()),
                Button::new(
                    "rebuild-episodic-index",
                    if self.index_rebuild_busy {
                        "Rebuilding…"
                    } else {
                        "Rebuild index"
                    },
                )
                .disabled(self.index_rebuild_busy)
                .on_click(cx.listener(|v, _, _, cx| v.rebuild_episodic_index(cx))),
                cx,
            ));
        if let Some((ok, msg)) = &self.index_rebuild_status {
            maintenance = maintenance.child(badge(
                if *ok { Tone::Success } else { Tone::Critical },
                msg.clone(),
                cx,
            ));
        }
        out.push(any(maintenance));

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
            zone = zone.child(detail_row(
                title,
                Some(help.into()),
                Button::new(id, button).critical().on_click(cx.listener(
                    move |v, _, w, cx| match id {
                        "wipe-vectors" => state::run_or_toast(
                            cx,
                            "Could not clear the cache",
                            pivon_api::export::wipe_vector_cache,
                            |n, cx| state::notify(cx, format!("Cleared {n} vector cache file(s).")),
                        ),
                        "reset-trust" => state::run_or_toast(
                            cx,
                            "Could not reset scores",
                            pivon_api::export::reset_trust_scores,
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

    pub(super) fn load_file_batches(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(|| pivon_api::export::list_file_batches(10)).await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(batches) => {
                        view.file_batches = batches;
                        view.batch_error = None;
                    }
                    Err(error) => {
                        view.batch_error = Some(format!("Could not load file batches: {error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn inspect_file_batch(&mut self, batch_id: String, cx: &mut Context<Self>) {
        self.batch_busy = true;
        self.batch_error = None;
        self.batch_undo_report = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result =
                runtime::blocking(move || pivon_api::export::get_file_batch(&batch_id)).await;
            let _ = this.update(cx, |view, cx| {
                view.batch_busy = false;
                match result {
                    Ok(Some(detail)) => view.selected_batch = Some(detail),
                    Ok(None) => view.batch_error = Some("File batch not found.".into()),
                    Err(error) => view.batch_error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn undo_selected_batch(&mut self, batch_id: String, cx: &mut Context<Self>) {
        if self.batch_busy {
            return;
        }
        self.batch_busy = true;
        self.batch_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let id_for_detail = batch_id.clone();
            let result = runtime::blocking(move || {
                let report = pivon_api::export::undo_file_batch(&batch_id)?;
                let detail = pivon_api::export::get_file_batch(&id_for_detail)?;
                let list = pivon_api::export::list_file_batches(10)?;
                Ok::<_, anyhow::Error>((report, detail, list))
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                view.batch_busy = false;
                match result {
                    Ok((report, detail, list)) => {
                        state::notify(cx, format!("Reverted {} file step(s).", report.reverted));
                        view.batch_undo_report = Some(report);
                        view.selected_batch = detail;
                        view.file_batches = list;
                        view.app.update(cx, |s, cx| s.refresh_interrupted_batch(cx));
                    }
                    Err(error) => {
                        view.batch_error = Some(format!("Safe undo failed: {error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn rebuild_episodic_index(&mut self, cx: &mut Context<Self>) {
        if self.index_rebuild_busy {
            return;
        }
        self.index_rebuild_busy = true;
        self.index_rebuild_status = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result =
                runtime::blocking(|| pivon_api::memory::rebuild_episodic_index(None)).await;
            let _ = this.update(cx, |view, cx| {
                view.index_rebuild_busy = false;
                match result {
                    Ok(count) => {
                        let msg = format!("Rebuilt conversation index ({count} turn(s)).");
                        view.index_rebuild_status = Some((true, msg.clone()));
                        state::notify(cx, msg);
                    }
                    Err(error) => {
                        let msg = format!("Index rebuild failed: {error:#}");
                        view.index_rebuild_status = Some((false, msg.clone()));
                        state::notify_error(cx, msg);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn file_batches_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut c = card(cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(strong("File batches"))
                    .child(div().flex_1())
                    .child(
                        Button::new("refresh-batches", "Refresh")
                            .small()
                            .disabled(self.batch_busy)
                            .on_click(cx.listener(|v, _, _, cx| v.load_file_batches(cx))),
                    ),
            )
            .child(caption(
                "Step-journaled file moves and copies. Interrupted batches can be inspected and safely undone without overwriting external edits.",
                cx,
            ));

        if let Some(error) = &self.batch_error {
            c = c.child(error_text(error.clone(), cx));
        }
        if self.file_batches.is_empty() {
            c = c.child(caption("No file batches recorded.", cx));
        } else {
            for (idx, run) in self.file_batches.iter().enumerate() {
                let tone = match run.status.as_str() {
                    "completed" => Tone::Success,
                    "in_progress" | "interrupted" => Tone::Caution,
                    "failed" => Tone::Critical,
                    _ => Tone::Neutral,
                };
                let id = run.batch_id.clone();
                let selected = self
                    .selected_batch
                    .as_ref()
                    .is_some_and(|(r, _)| r.batch_id == run.batch_id);
                c = c.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .child(mono(run.batch_id.clone()))
                        .child(badge(tone, run.status.clone(), cx))
                        .child(div().flex_1())
                        .child(
                            Button::new(
                                SharedString::from(format!("inspect-batch-{idx}")),
                                if selected { "Selected" } else { "Inspect" },
                            )
                            .small()
                            .disabled(self.batch_busy)
                            .on_click(cx.listener(
                                move |v, _, _, cx| {
                                    v.inspect_file_batch(id.clone(), cx);
                                },
                            )),
                        ),
                );
            }
        }

        if let Some((run, steps)) = &self.selected_batch {
            let applied = steps.iter().filter(|s| s.status == "applied").count();
            let remaining = steps.len().saturating_sub(applied);
            let batch_id = run.batch_id.clone();
            let mut detail = callout(Tone::Neutral, cx).child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(strong(format!("Batch {}", run.batch_id)))
                    .child(caption(
                        format!(
                            "{applied} completed move(s), {remaining} remaining/other ({} total)",
                            steps.len()
                        ),
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(
                        Button::new("undo-selected-batch", "Safe Undo")
                            .small()
                            .critical()
                            .disabled(self.batch_busy || applied == 0)
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.undo_selected_batch(batch_id.clone(), cx);
                            })),
                    ),
            );
            for step in steps.iter().take(12) {
                detail = detail.child(caption(
                    format!(
                        "#{} [{}] {} → {} ({})",
                        step.step_index + 1,
                        step.status,
                        step.src_path,
                        step.dst_path,
                        step.op_kind
                    ),
                    cx,
                ));
            }
            if steps.len() > 12 {
                detail = detail.child(caption(
                    format!("…and {} more step(s).", steps.len() - 12),
                    cx,
                ));
            }
            c = c.child(detail);
        }

        if let Some(report) = &self.batch_undo_report {
            let mut summary = callout(Tone::Success, cx).child(strong(format!(
                "Undo report: {} reverted ({} prior applied, {} unexecuted)",
                report.reverted, report.prior_applied, report.prior_unexecuted
            )));
            if !report.preserved_external_edits.is_empty() {
                summary = summary.child(caption(
                    format!(
                        "Preserved external edits: {}",
                        report.preserved_external_edits.join(", ")
                    ),
                    cx,
                ));
            }
            if !report.uncertain_ownership.is_empty() {
                summary = summary.child(caption(
                    format!(
                        "Uncertain ownership (skipped): {}",
                        report.uncertain_ownership.join(", ")
                    ),
                    cx,
                ));
            }
            if !report.skipped_conflicts.is_empty() {
                summary = summary.child(caption(
                    format!("Skipped conflicts: {}", report.skipped_conflicts.join(", ")),
                    cx,
                ));
            }
            c = c.child(summary);
        }

        c
    }

    pub(super) fn shortcuts(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = *cx.theme();
        let check = self.validate_shortcuts(cx);
        let mut out = vec![any(self.heading("Shortcuts", cx))];
        out.push(any(card(cx)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_1)
                    .child(div().text_size(TEXT_BODY).child("Show or hide Pivon"))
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
                            .child("Switch between island and docked window"),
                    )
                    .child(caption("Works while Pivon is focused.", cx))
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
                ("Escape", "Close settings or return to the island"),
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
