use super::*;
use pivon_api::mcp::{self, McpCatalogItem, McpTrustTier};
use pivon_api::ApiState;

impl SettingsView {
    pub(super) fn load_extensions(&mut self, cx: &mut Context<Self>) {
        self.extensions_loading = true;
        self.extensions_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(|| mcp::list_catalog(ApiState::global())).await;
            let _ = this.update(cx, |view, cx| {
                view.extensions_loading = false;
                match result {
                    Ok(items) => {
                        view.extensions = items;
                        view.extensions_error = None;
                    }
                    Err(err) => {
                        view.extensions_error = Some((None, format!("{err:#}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn install_extension(&mut self, id: String, cx: &mut Context<Self>) {
        if self.extensions_busy.is_some() {
            return;
        }
        self.extensions_busy = Some(id.clone());
        self.extensions_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let id_for_run = id.clone();
            let result = runtime::run(async move {
                mcp::install_mcp(ApiState::global(), &id_for_run).await?;
                mcp::list_catalog(ApiState::global())
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                view.extensions_busy = None;
                match result {
                    Ok(items) => {
                        view.extensions = items;
                        view.extensions_error = None;
                    }
                    Err(err) => {
                        view.extensions_error = Some((Some(id), format!("{err:#}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_extension(&mut self, id: String, enabled: bool, cx: &mut Context<Self>) {
        if self.extensions_busy.is_some() {
            return;
        }
        self.extensions_busy = Some(id.clone());
        self.extensions_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let id_for_run = id.clone();
            let result = runtime::blocking(move || {
                mcp::set_mcp_enabled(ApiState::global(), &id_for_run, enabled)?;
                mcp::list_catalog(ApiState::global())
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                view.extensions_busy = None;
                match result {
                    Ok(items) => {
                        view.extensions = items;
                        view.extensions_error = None;
                    }
                    Err(err) => {
                        view.extensions_error = Some((Some(id), format!("{err:#}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn uninstall_extension(&mut self, id: String, cx: &mut Context<Self>) {
        if self.extensions_busy.is_some() {
            return;
        }
        self.extensions_busy = Some(id.clone());
        self.extensions_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let id_for_run = id.clone();
            let result = runtime::blocking(move || {
                mcp::uninstall_mcp(ApiState::global(), &id_for_run)?;
                mcp::list_catalog(ApiState::global())
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                view.extensions_busy = None;
                match result {
                    Ok(items) => {
                        view.extensions = items;
                        view.extensions_error = None;
                    }
                    Err(err) => {
                        view.extensions_error = Some((Some(id), format!("{err:#}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn extensions(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = vec![any(self.heading("Extensions", cx))];

        let mut catalog_card = card(cx).child(detail_row(
            "Curated MCP extensions",
            Some("Local tool extensions verified by Pivon.".into()),
            Button::new("extensions-refresh", "Refresh")
                .subtle()
                .small()
                .disabled(self.extensions_loading || self.extensions_busy.is_some())
                .on_click(cx.listener(|view, _, _, cx| view.load_extensions(cx))),
            cx,
        ));

        if let Some((None, error)) = self.extensions_error.clone() {
            catalog_card = catalog_card
                .child(divider(cx))
                .child(self.error_text(error, cx));
        }

        if self.extensions_loading && self.extensions.is_empty() {
            catalog_card = catalog_card
                .child(divider(cx))
                .child(body_muted("Loading extensions…", cx));
        } else if self.extensions.is_empty() {
            catalog_card = catalog_card
                .child(divider(cx))
                .child(body_muted("No curated extensions available.", cx));
        } else {
            let items = self.extensions.clone();
            for item in items {
                catalog_card = catalog_card
                    .child(divider(cx))
                    .child(self.extension_row(item, cx));
            }
        }

        out.push(any(catalog_card));
        out
    }

    fn extension_row(&self, item: McpCatalogItem, cx: &mut Context<Self>) -> impl IntoElement {
        let busy_any = self.extensions_busy.is_some();
        let is_busy = self.extensions_busy.as_deref() == Some(item.id.as_str());
        let item_error = self
            .extensions_error
            .as_ref()
            .and_then(|(err_id, msg)| (err_id.as_deref() == Some(item.id.as_str())).then_some(msg.clone()));

        let mut badges = div().flex().flex_wrap().items_center().gap(SPACE_1);
        if item.installed {
            if item.enabled {
                badges = badges.child(badge(Tone::Success, "Installed", cx));
            } else {
                badges = badges.child(badge(Tone::Neutral, "Disabled", cx));
            }
        }
        if item.offline_safe {
            badges = badges.child(badge(Tone::Neutral, "Offline", cx));
        }
        if item.trust_tier == McpTrustTier::CuratedLocalReadOnly {
            badges = badges.child(badge(Tone::Neutral, "Read-only", cx));
        }
        if item.dev_binary {
            badges = badges.child(badge(Tone::Accent, "Dev", cx));
        }

        let risk_hint = match item.trust_tier {
            McpTrustTier::CuratedLocalReadOnly => None,
            McpTrustTier::CuratedLocalMutating => {
                Some("Tools from this extension can make local changes and ask for your approval before running.")
            }
            McpTrustTier::UntrustedExternal => {
                Some("External extension: runs with unrestricted capability and requires approval for actions.")
            }
        };

        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(SPACE_2)
            .child(div().text_size(TEXT_BODY).font_weight(FontWeight::MEDIUM).child(item.name.clone()))
            .when_some(risk_hint, |el, text| {
                el.child(hint(
                    SharedString::from(format!("ext-hint-{}", item.id)),
                    text.into(),
                    cx,
                ))
            })
            .child(badges);

        let info = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .flex_1()
            .min_w(px(220.))
            .child(header)
            .child(caption(item.description.clone(), cx))
            .when_some(item_error, |el, err| el.child(self.error_text(err, cx)));

        let id_install = item.id.clone();
        let id_toggle = item.id.clone();
        let id_remove = item.id.clone();
        let this = cx.entity().downgrade();

        let controls = if item.installed {
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    Switch::new(
                        SharedString::from(format!("ext-toggle-{}", item.id)),
                        "",
                        item.enabled,
                    )
                    .on_toggle(move |on, _, cx| {
                        let id_toggle = id_toggle.clone();
                        let _ = this.update(cx, |view, cx| {
                            view.toggle_extension(id_toggle, on, cx);
                        });
                    }),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("ext-remove-{}", item.id)),
                        if is_busy { "Working…" } else { "Remove" },
                    )
                    .subtle()
                    .small()
                    .critical()
                    .disabled(busy_any)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.uninstall_extension(id_remove.clone(), cx);
                    })),
                )
        } else {
            div().flex().items_center().gap(SPACE_2).child(
                Button::new(
                    SharedString::from(format!("ext-install-{}", item.id)),
                    if is_busy { "Installing…" } else { "Install" },
                )
                .accent()
                .small()
                .disabled(busy_any)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.install_extension(id_install.clone(), cx);
                })),
            )
        };

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(SPACE_4)
            .child(info)
            .child(div().flex_none().child(controls))
    }
}
