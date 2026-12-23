//! Root view: picks the surface for the current mode and layers toasts and
//! dialogs over it. Surfaces share one composer so a draft survives a switch.

mod composer;
mod conversation;
mod dialogs;
mod docked;
mod engine;
pub mod island;
pub mod library;
pub mod settings;
pub mod setup;

pub use island::Island;

use crate::components::input::{InputEvent, TextInput};
use crate::components::*;
use crate::shell::hotkey::Binding;
use crate::state::{AppState, Mode, Section};
use crate::theme::*;
use gpui::{
    actions, div, prelude::*, px, App, Context, Entity, FocusHandle, KeyBinding, ScrollHandle,
    Subscription, Window,
};
use std::collections::HashSet;

actions!(pivon, [Escape, ToggleDock, NewSession]);

/// Install app shortcuts. The dock shortcut comes from the saved label.
pub fn bind_keys(dock_label: &str, cx: &mut App) {
    cx.clear_key_bindings();
    crate::components::input::bind_keys(cx);
    let dock = Binding::parse(dock_label)
        .map(|b| b.keystroke())
        .unwrap_or_else(|_| "ctrl-d".into());
    cx.bind_keys([
        KeyBinding::new("escape", Escape, Some("Root")),
        KeyBinding::new(&dock, ToggleDock, Some("Root")),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-n"
            } else {
                "ctrl-n"
            },
            NewSession,
            Some("Root"),
        ),
    ]);
}

pub struct Root {
    pub(crate) state: Entity<AppState>,
    pub(crate) composer: Entity<TextInput>,
    pub(crate) dialog_input: Entity<TextInput>,
    pub(crate) handoff_input: Entity<TextInput>,
    handoff_revision: u64,
    pub(crate) settings: Option<Entity<settings::SettingsView>>,
    pub(crate) library: library::Library,
    /// Expanded disclosure ids (thoughts, sources, tool details).
    pub(crate) expanded: HashSet<String>,
    pub(crate) show_context: bool,
    pub(crate) sidebar_collapsed: bool,
    pub(crate) show_sidebar_filter: bool,
    pub(crate) sidebar_filter: Entity<TextInput>,
    pub(crate) collapsed_projects: HashSet<String>,
    /// The composer's thinking menu (mode and level) is open.
    pub(crate) show_thinking_menu: bool,
    /// When an outside click last closed the thinking menu.
    pub(crate) thinking_menu_closed: Option<std::time::Instant>,
    /// The composer's model list is open.
    pub(crate) show_model_menu: bool,
    /// When an outside click last closed the model list.
    pub(crate) model_menu_closed: Option<std::time::Instant>,
    /// The message whose actions menu is open.
    pub(crate) message_menu: Option<String>,
    /// The message menu an outside click last closed, and when.
    pub(crate) message_menu_closed: Option<(String, std::time::Instant)>,
    /// Scroll position of the window's conversation.
    pub(crate) transcript_scroll: ScrollHandle,
    /// What the window's conversation showed when last drawn.
    transcript_shown: TranscriptShown,
    /// Model files found when the list was last opened.
    pub(crate) models: Vec<String>,
    /// The island's edge and shape, set by the shell.
    pub(crate) island: Island,
    /// Natural height of the summon card's content, measured each paint;
    /// the shell sizes the card to it.
    pub(crate) card_content_height: std::rc::Rc<std::cell::Cell<f32>>,
    focus: FocusHandle,
    dock_label: String,
    last_session: String,
    _subscriptions: Vec<Subscription>,
}

/// The parts of a conversation that decide whether its view moves.
#[derive(Clone, Default, PartialEq)]
struct TranscriptShown {
    session: String,
    messages: usize,
    stream: Option<u64>,
}

impl TranscriptShown {
    /// Go to the end for another conversation or a new prompt. Otherwise stay
    /// with new text only while the reader is already at the end.
    fn moves_to_end(&self, now: &Self, at_end: bool) -> bool {
        let new_prompt = now.stream.is_some() && now.stream != self.stream;
        now.session != self.session
            || new_prompt
            || (at_end && (now != self || now.stream.is_some()))
    }
}

/// A rejected send goes back above anything typed since.
fn with_returned_prompt(sent: &str, typed_since: &str) -> String {
    if typed_since.trim().is_empty() {
        sent.to_string()
    } else {
        format!("{sent}\n{typed_since}")
    }
}

impl Root {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| TextInput::new(cx, "Ask anything").multiline(1, 8).bare());
        let dialog_input = cx.new(|cx| TextInput::new(cx, ""));
        let handoff_input = cx.new(|cx| {
            TextInput::new(cx, "Edit or redact Markdown before copying or exporting…")
                .multiline(10, 18)
                .enter_inserts_newline()
        });
        let sidebar_filter = cx.new(|cx| TextInput::new(cx, "Filter projects & chats…"));
        let dock_label = state.read(cx).config.hotkey_dock.clone();
        let last_session = state.read(cx).active_session.clone();
        bind_keys(&dock_label, cx);
        let subscriptions = vec![
            cx.observe(&state, |root, state, cx| {
                if state.read(cx).returned_prompt.is_some() {
                    if let Some(sent) = state.update(cx, |s, _| s.returned_prompt.take()) {
                        root.composer.update(cx, |input, cx| {
                            let text = with_returned_prompt(&sent, input.text());
                            input.set_text(text, cx);
                        });
                    }
                }
                let s = state.read(cx);
                let mode = s.mode;
                let active_session = s.active_session.clone();
                let dock = s.config.hotkey_dock.clone();
                let handoff_sync = match &s.modal {
                    Some(crate::state::Modal::HandoffBrief {
                        draft: Some(draft),
                        revision,
                        ..
                    }) => Some((draft.clone(), *revision)),
                    _ => None,
                };
                if mode != Mode::Settings && root.settings.is_some() {
                    root.settings = None;
                }
                if active_session != root.last_session {
                    root.last_session = active_session;
                    root.expanded.clear();
                    root.message_menu = None;
                }
                if dock != root.dock_label {
                    root.dock_label = dock.clone();
                    bind_keys(&dock, cx);
                }
                if let Some((mut draft, revision)) = handoff_sync {
                    if revision != root.handoff_revision {
                        let md = if root.handoff_revision == 0 {
                            pivon_api::render_handoff_markdown(&draft)
                        } else {
                            let current = root.handoff_input.read(cx).text().to_string();
                            pivon_api::sync_handoff_markdown_excerpts(&current, &mut draft)
                        };
                        root.handoff_revision = revision;
                        root.handoff_input
                            .update(cx, |input, cx| input.set_text(md, cx));
                    }
                } else {
                    root.handoff_revision = 0;
                    // Stale Markdown must not survive into the next brief:
                    // opening (still loading) and closing both land here.
                    if !root.handoff_input.read(cx).text().is_empty() {
                        root.handoff_input.update(cx, |input, cx| input.clear(cx));
                    }
                }
                cx.notify();
            }),
            cx.subscribe(&composer, |root, input, event, cx| match event {
                InputEvent::Submit => {
                    let text = input.read(cx).text().to_string();
                    let sent = root.state.update(cx, |s, cx| s.submit(text, cx));
                    if sent {
                        input.update(cx, |i, cx| i.clear(cx));
                    }
                }
                InputEvent::Escape => root.state.update(cx, |s, cx| s.escape(cx)),
                InputEvent::Changed => cx.notify(),
                InputEvent::PastedImage(bytes) => {
                    let bytes = bytes.clone();
                    root.state
                        .update(cx, |s, cx| s.attach_bytes("pasted image".into(), bytes, cx));
                }
            }),
            cx.subscribe(&dialog_input, |root, input, event, cx| match event {
                InputEvent::Submit => {
                    let modal = root.state.read(cx).modal.clone();
                    if let Some(crate::state::Modal::RenameSession { session_id }) = modal {
                        let title = input.read(cx).text().trim().to_string();
                        if !title.is_empty() {
                            root.state
                                .update(cx, |s, cx| s.rename_session(session_id, title, cx));
                        }
                    }
                }
                InputEvent::Escape => root.state.update(cx, |s, cx| s.escape(cx)),
                _ => {}
            }),
            cx.subscribe(&sidebar_filter, |_, _, event, cx| {
                if matches!(event, InputEvent::Changed | InputEvent::Submit) {
                    cx.notify();
                }
            }),
        ];
        Self {
            state,
            composer,
            dialog_input,
            handoff_input,
            handoff_revision: 0,
            settings: None,
            library: library::Library::default(),
            expanded: HashSet::new(),
            show_context: false,
            sidebar_collapsed: false,
            show_sidebar_filter: false,
            sidebar_filter,
            collapsed_projects: HashSet::new(),
            show_thinking_menu: false,
            thinking_menu_closed: None,
            show_model_menu: false,
            model_menu_closed: None,
            message_menu: None,
            message_menu_closed: None,
            transcript_scroll: ScrollHandle::new(),
            transcript_shown: TranscriptShown::default(),
            models: Vec::new(),
            island: Island::default(),
            card_content_height: Default::default(),
            focus: cx.focus_handle(),
            dock_label,
            last_session,
            _subscriptions: subscriptions,
        }
    }

    /// Called for every newly opened window.
    pub fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.observe_window_appearance(window, |root, window, cx| {
            let floating = matches!(root.state.read(cx).mode, Mode::InputBar | Mode::Working);
            cx.set_global(Theme::for_surface(floating, window.appearance()));
            cx.notify();
        })
        .detach();
        let active = self.state.clone();
        cx.observe_window_activation(window, move |_, window, cx| {
            let is_active = window.is_window_active();
            active.update(cx, |_, cx| {
                cx.emit(crate::state::AppEvent::WindowActive(is_active))
            });
        })
        .detach();
        let state = self.state.clone();
        window.on_window_should_close(cx, move |_, cx| {
            state.update(cx, |s, cx| s.hide(cx));
            false
        });
        self.focus_primary(window, cx);
    }

    pub fn focus_primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.state.read(cx).mode;
        if self.state.read(cx).modal.is_some() {
            self.dialog_input.read(cx).focus(window);
        } else if matches!(mode, Mode::InputBar | Mode::Working | Mode::Docked) {
            self.composer.read(cx).focus(window);
        } else {
            window.focus(&self.focus);
        }
    }

    pub fn toggle(&mut self, id: impl Into<String>, cx: &mut Context<Self>) {
        let id = id.into();
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        cx.notify();
    }

    /// Keep the end of the window's conversation in view.
    fn follow_transcript(&mut self, cx: &Context<Self>) {
        let state = self.state.read(cx);
        let now = TranscriptShown {
            session: state.active_session.clone(),
            messages: state.transcript.len(),
            stream: state.active_stream().map(|stream| stream.stream_id),
        };
        let below = self.transcript_scroll.max_offset().height + self.transcript_scroll.offset().y;
        if self.transcript_shown.moves_to_end(&now, below < px(32.)) {
            self.transcript_scroll.scroll_to_bottom();
        }
        self.transcript_shown = now;
    }

    fn ensure_panels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let (mode, section) = (state.mode, state.section);
        if mode == Mode::Settings && self.settings.is_none() {
            let app_state = self.state.clone();
            self.settings = Some(cx.new(|cx| settings::SettingsView::new(app_state, window, cx)));
        }
        if let Some(settings) = self.settings.as_ref().filter(|_| mode == Mode::Settings) {
            let (setup, batch) = self.state.update(cx, |s, _| {
                (
                    std::mem::take(&mut s.pending_settings_setup),
                    s.pending_settings_batch.take(),
                )
            });
            if let Some(batch) = batch {
                settings.update(cx, |v, cx| v.open_file_batch(batch, cx));
            } else if setup {
                settings.update(cx, |v, cx| v.open_setup(cx));
            }
        }
        if mode == Mode::Docked && section != Section::Chat {
            self.library.ensure(section, self.state.clone(), window, cx);
        }
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_panels(window, cx);
        let theme = *cx.theme();
        let state = self.state.read(cx);
        let mode = state.mode;
        let has_modal = state.modal.is_some();
        let surface = match mode {
            Mode::InputBar | Mode::Working => any(self.render_island(window, cx)),
            Mode::Docked => any(self.render_docked(window, cx)),
            Mode::Settings => match &self.settings {
                Some(settings) => any(settings.clone()),
                None => any(div()),
            },
        };
        let floating = matches!(mode, Mode::InputBar | Mode::Working);
        div()
            .id("root")
            .key_context("Root")
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|root, _: &Escape, _, cx| root.state.update(cx, |s, cx| s.escape(cx))),
            )
            .on_action(cx.listener(|root, _: &ToggleDock, _, cx| {
                root.state.update(cx, |s, cx| s.toggle_dock(cx))
            }))
            .on_action(cx.listener(|root, _: &NewSession, _, cx| {
                root.state.update(cx, |s, cx| s.new_session(cx))
            }))
            .size_full()
            .relative()
            .font_family(if cfg!(windows) {
                "Segoe UI Variable Text"
            } else {
                ".SystemUIFont"
            })
            .text_color(theme.ink)
            .when(!floating, |el| el.bg(theme.surface))
            .child(surface)
            .when(has_modal, |el| el.child(self.render_dialog(window, cx)))
            .when(
                !(floating && self.island.shape.is_rest())
                    && self.state.read(cx).mode != Mode::InputBar,
                |el| el.child(self.render_toasts(cx)),
            )
    }
}

impl Root {
    fn toast_card(
        &self,
        toast: crate::state::Toast,
        full_width: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = *cx.theme();
        let state = self.state.clone();
        let color = toast.tone.color(&theme);
        div()
            .id(("toast", toast.id as usize))
            .map(|el| {
                if full_width {
                    el.w_full()
                } else {
                    el.max_w(px(420.))
                }
            })
            .flex()
            .items_start()
            .gap(SPACE_2)
            .px(SPACE_3)
            .py(SPACE_2)
            .rounded(RADIUS_WELL)
            .bg(theme.surface_raised)
            .border_1()
            .border_color(color.opacity(0.45))
            .shadow_md()
            .text_size(TEXT_CAPTION)
            .text_color(theme.ink)
            .cursor_pointer()
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.dismiss_toast(toast.id, cx)))
            .when_some(toast.tone.icon(), |el, i| {
                el.child(div().pt(px(2.)).flex_none().child(icon(i, color, px(13.))))
            })
            .child(div().flex_1().min_w_0().child(toast.message.clone()))
            .child(div().pt(px(2.)).flex_none().child(icon(
                crate::assets::Icon::Close,
                theme.ink_muted,
                px(12.),
            )))
    }

    pub(super) fn render_inline_toasts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let toasts = self.state.read(cx).toasts.clone();
        div().w_full().flex().flex_col().gap(SPACE_1).children(
            toasts
                .into_iter()
                .map(|toast| self.toast_card(toast, true, cx)),
        )
    }

    fn render_toasts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let floating = matches!(self.state.read(cx).mode, Mode::InputBar | Mode::Working);
        let toasts = self.state.read(cx).toasts.clone();
        div()
            .absolute()
            .bottom(SPACE_3)
            .right(SPACE_3)
            .left(SPACE_3)
            .flex()
            .flex_col()
            .items_end()
            .gap(SPACE_2)
            .children(
                toasts
                    .into_iter()
                    .map(|toast| self.toast_card(toast, floating, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{with_returned_prompt, TranscriptShown};

    #[test]
    fn a_rejected_prompt_never_replaces_newer_typing() {
        assert_eq!(with_returned_prompt("first", " "), "first");
        assert_eq!(with_returned_prompt("first", "second"), "first\nsecond");
    }

    #[test]
    fn the_window_follows_the_end_unless_the_reader_scrolled_up() {
        let shown = |session: &str, messages, stream| TranscriptShown {
            session: session.into(),
            messages,
            stream,
        };
        let idle = shown("a", 4, None);
        assert!(idle.moves_to_end(&shown("b", 0, None), false));
        assert!(idle.moves_to_end(&shown("a", 4, Some(1)), false));
        let live = shown("a", 4, Some(1));
        assert!(live.moves_to_end(&live, true));
        assert!(!live.moves_to_end(&live, false));
        // Expanding something in a finished conversation leaves it in place.
        assert!(!idle.moves_to_end(&idle, true));
    }
}
