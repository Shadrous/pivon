//! Knowledge base: embedding readiness, folder indexing and passage search.

use crate::assets::Icon;
use crate::components::input::{InputEvent, TextInput};
use crate::components::*;
use crate::runtime;
use crate::state::AppState;
use crate::theme::*;
use gpui::{div, prelude::*, px, Context, Entity, PathPromptOptions, Subscription, Window};
use piertanova_memory::embedder::EmbeddingBackendStatus;
use piertanova_memory::retriever::{IngestionStats, SearchResult};

pub struct KnowledgeView {
    app: Entity<AppState>,
    query: Entity<TextInput>,
    status: Option<Result<EmbeddingBackendStatus, String>>,
    indexing: Option<String>,
    index_result: Option<Result<IngestionStats, String>>,
    searching: bool,
    results: Option<(String, Result<Vec<SearchResult>, String>)>,
    _subs: Vec<Subscription>,
}

impl KnowledgeView {
    pub fn new(app: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| TextInput::new(cx, "Ask about a file or topic"));
        let subs = vec![cx.subscribe(&query, |view, _, event, cx| {
            if let InputEvent::Submit = event {
                view.search(cx);
            }
        })];
        let mut view = Self {
            app,
            query,
            status: None,
            indexing: None,
            index_result: None,
            searching: false,
            results: None,
            _subs: subs,
        };
        view.refresh(cx);
        view
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.status = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::run(piertanova_api::desktop::embedding_status()).await;
            let _ = this.update(cx, |view, cx| {
                view.status = Some(result.map_err(|e| format!("{e:#}")));
                cx.notify();
            });
        })
        .detach();
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        if self.indexing.is_some() {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Index".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let path = path.display().to_string();
            let _ = this.update(cx, |view, cx| {
                view.indexing = Some(path.clone());
                view.index_result = None;
                cx.notify();
            });
            let result = runtime::run(piertanova_api::search::index_folder(path)).await;
            let _ = this.update(cx, |view, cx| {
                view.indexing = None;
                view.index_result = Some(result.map_err(|e| format!("{e:#}")));
                view.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).text().trim().to_string();
        if query.is_empty() || self.searching {
            return;
        }
        self.searching = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::run(piertanova_api::search::search_knowledge_base(
                query.clone(),
                5,
            ))
            .await;
            let _ = this.update(cx, |view, cx| {
                view.searching = false;
                view.results = Some((query, result.map_err(|e| format!("{e:#}"))));
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for KnowledgeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let (tone, label, help) = match &self.status {
            None => (
                Tone::Neutral,
                "Checking",
                "Checking the embedding backend…".to_string(),
            ),
            Some(Err(e)) => (
                Tone::Critical,
                "Unavailable",
                format!("The runtime could not report embedding readiness: {e}"),
            ),
            Some(Ok(EmbeddingBackendStatus::Ready)) => (
                Tone::Success,
                "Ready",
                "Indexing and search use the configured embedding backend.".into(),
            ),
            Some(Ok(EmbeddingBackendStatus::Starting)) => (
                Tone::Accent,
                "Starting",
                "The embedding backend is starting.".into(),
            ),
            Some(Ok(EmbeddingBackendStatus::Missing(why))) => (
                Tone::Caution,
                "Needs setup",
                format!("Choose or install the embedding model in setup before indexing. {why}"),
            ),
            Some(Ok(EmbeddingBackendStatus::Failed(why))) => (
                Tone::Critical,
                "Failed",
                format!("The embedding backend could not start: {why}"),
            ),
        };
        let app = self.app.clone();
        let mut index = card(cx)
            .child(strong("Index a folder"))
            .child(body_muted("Piertanova reads supported local files and lists any it could not index. Indexing only happens when you ask.", cx))
            .child(div().flex().child(
                Button::new("index-folder", if self.indexing.is_some() { "Indexing…" } else { "Choose folder…" })
                    .with_icon(Icon::Folder)
                    .accent()
                    .disabled(self.indexing.is_some())
                    .on_click(cx.listener(|v, _, _, cx| v.choose_folder(cx))),
            ));
        if let Some(path) = &self.indexing {
            index = index.child(caption(format!("Indexing {path}…"), cx));
        }
        match &self.index_result {
            Some(Ok(stats)) => {
                index = index.child(badge(
                    Tone::Success,
                    format!(
                        "{} indexed · {} skipped · {} removed · {} failed · {} chunks · {:.1} s",
                        stats.files_indexed,
                        stats.files_skipped,
                        stats.files_removed,
                        stats.files_failed,
                        stats.chunks_created,
                        stats.elapsed_ms as f64 / 1000.0
                    ),
                    cx,
                ));
                for failure in stats.failures.iter().take(10) {
                    index = index.child(caption(failure.clone(), cx));
                }
            }
            Some(Err(e)) => {
                index = index.child(
                    div()
                        .text_size(TEXT_CAPTION)
                        .text_color(theme.critical)
                        .child(format!("Indexing failed: {e}")),
                )
            }
            None => {}
        }
        let mut search = card(cx).child(strong("Search knowledge")).child(
            div()
                .flex()
                .gap(SPACE_2)
                .child(div().flex_1().child(self.query.clone()))
                .child(
                    Button::new(
                        "kb-search",
                        if self.searching {
                            "Searching…"
                        } else {
                            "Search"
                        },
                    )
                    .disabled(self.searching)
                    .on_click(cx.listener(|v, _, _, cx| v.search(cx))),
                ),
        );
        match &self.results {
            None => search = search.child(body_muted("Search runs against content you have indexed on this device.", cx)),
            Some((query, Err(e))) => search = search.child(div().text_size(TEXT_CAPTION).text_color(theme.critical).child(format!("Search for \u{201c}{query}\u{201d} failed: {e}"))),
            Some((query, Ok(results))) if results.is_empty() => {
                search = search.child(body_muted(format!("No passages match \u{201c}{query}\u{201d}. Try other words or index another folder."), cx))
            }
            Some((query, Ok(results))) => {
                search = search.child(caption(format!("Results for \u{201c}{query}\u{201d}"), cx));
                for result in results {
                    search = search.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(SPACE_1)
                            .p(SPACE_3)
                            .rounded(RADIUS_MD)
                            .bg(theme.surface_sunken)
                            .child(div().flex().gap(SPACE_2)
                                .child(div().flex_1().font_family(FONT_MONO).text_size(TEXT_CAPTION).child(format!("{}:{}-{}", result.doc_path, result.start_line, result.end_line)))
                                .child(caption(format!("{:.2}", result.score), cx)))
                            .child(div().text_size(TEXT_BODY).line_height(px(20.)).child(result.content.chars().take(600).collect::<String>())),
                    );
                }
            }
        }
        scroll_column("knowledge")
            .flex_1()
            .w_full()
            .p(SPACE_6)
            .gap(SPACE_4)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_1)
                    .child(title("Knowledge"))
                    .child(body_muted(
                        "Index local folders and search what they contain.",
                        cx,
                    )),
            )
            .child(
                card(cx)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_2)
                            .child(strong("Embedding backend"))
                            .child(badge(tone, label, cx))
                            .child(div().flex_1())
                            .child(
                                Button::icon("kb-refresh", Icon::Refresh)
                                    .subtle()
                                    .small()
                                    .on_click(cx.listener(|v, _, _, cx| v.refresh(cx))),
                            ),
                    )
                    .child(body_muted(help, cx))
                    .when(
                        matches!(
                            self.status,
                            Some(Ok(EmbeddingBackendStatus::Missing(_)))
                                | Some(Ok(EmbeddingBackendStatus::Failed(_)))
                        ),
                        |el| {
                            el.child(div().flex().child(
                                Button::new("kb-setup", "Open setup").small().on_click(
                                    move |_, _, cx| app.update(cx, |s, cx| s.open_settings(cx)),
                                ),
                            ))
                        },
                    ),
            )
            .child(index)
            .child(search)
    }
}
