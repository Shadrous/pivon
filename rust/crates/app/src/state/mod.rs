//! Frontend state: which surface is showing, the displayed session, live
//! streams per session, and transient UI (toasts, dialogs). Every decision
//! about inference, storage, policy or lifecycle is delegated to
//! `pivon_api`; this module only sequences calls and keeps view state.

pub mod stream;
pub mod transcript;

use crate::components::Tone;
use crate::runtime;
use futures::StreamExt;
use gpui::{App, Context, Entity, EventEmitter, Global, SharedString, Task};
use pivon_api::chat::{self, StreamEvent};
use pivon_api::desktop::{self, ChatOptions, StatusOverview};
use pivon_api::settings::HardwareProfile;
use pivon_api::setup::SetupStatusDto;
use pivon_api::skills::{SkillCatalog, SkillManifest};
use pivon_core::attachments::{InputModalities, MessageAttachment};
use pivon_core::config::PivonConfig;
use pivon_core::context::ContextStats;
use pivon_memory::{MemoryRecord, MessageRecord, ScheduledTaskRecord, SessionRecord};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;
use stream::SessionStream;
use transcript::TranscriptItem;

/// Session mutations are serialized so a late switch cannot make Rust's active
/// session disagree with the latest selection.
static SESSION_OPS: Mutex<()> = Mutex::new(());

fn serialized<T>(f: impl FnOnce() -> T) -> T {
    let _guard = SESSION_OPS.lock().unwrap_or_else(|p| p.into_inner());
    f()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The island's summon card.
    InputBar,
    /// The island's conversation stage.
    Working,
    /// Full docked window: sessions, library, tasks.
    Docked,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Chat,
    Knowledge,
    Memory,
    Skills,
    Schedule,
}

#[derive(Clone)]
pub struct Toast {
    pub id: u64,
    pub message: SharedString,
    pub tone: Tone,
}

#[derive(Clone)]
pub enum Modal {
    RenameSession {
        session_id: String,
    },
    DeleteSession {
        session_id: String,
        title: String,
    },
    QuitWithTasks {
        tasks: Vec<ScheduledTaskRecord>,
        busy: bool,
        error: Option<String>,
    },
}

pub enum AppEvent {
    /// The surface changed; the window shell re-presents it.
    ModeChanged,
    /// Rest the island at its edge, or hide to the tray when resting is off.
    Hide,
    /// The saved summon shortcut changed.
    RebindSummon(String),
    /// The floating window gained or lost focus (another app took it).
    WindowActive(bool),
    /// The resting island was clicked: grow back to the surface.
    Expand,
    /// A mouse-down on the island's drag area: it may be moved to an edge.
    DragStart,
}

pub struct AppState {
    pub mode: Mode,
    mode_before_settings: Mode,
    pub section: Section,
    pub config: PivonConfig,
    pub hardware: Option<HardwareProfile>,
    pub status: StatusOverview,
    pub sessions: Vec<SessionRecord>,
    pub active_session: String,
    records: Vec<MessageRecord>,
    local_items: Vec<TranscriptItem>,
    pub transcript: Vec<TranscriptItem>,
    thoughts: Vec<(String, String)>,
    pub streams: HashMap<String, SessionStream>,
    pub terminal_status: HashMap<String, String>,
    /// Undo status messages keyed by `file_batch` ID (`batch_<uuid>`).
    pub batch_undo_status: HashMap<String, String>,
    pub context: Option<ContextStats>,
    pub skills: Vec<SkillManifest>,
    pub workflows: Vec<pivon_memory::workflows::WorkflowRecord>,
    pub skill_sources: Vec<pivon_api::skills::SkillSourceStatus>,
    skill_ops: HashSet<String>,
    pub first_run_required: bool,
    pub setup_status: Option<SetupStatusDto>,
    pub setup_error: Option<String>,
    pub toasts: Vec<Toast>,
    next_toast: u64,
    pub modal: Option<Modal>,
    quitting: bool,
    selection_generation: u64,
    quick_save: Option<Task<()>>,
    /// Explicit user domain votes shown on every source card.
    pub domain_prefs: HashMap<String, i8>,
    pub domain_prefs_busy: bool,
    pub domain_prefs_error: Option<String>,
    /// Memory suggestions from the background pass, shown under the answer
    /// of the conversation they came from until saved or dismissed.
    pub memory_suggestions: Vec<MemoryRecord>,
    /// The model is being loaded at launch.
    pub preloading: bool,
    /// Files attached to the draft (already stored), sent with the next
    /// message.
    pub draft_attachments: Vec<MessageAttachment>,
    /// What the chat model reads besides text.
    pub input_modalities: InputModalities,
    /// Send was pressed with attachments the model cannot read and the user
    /// was told; the next press sends them as file names.
    unreadable_warned: bool,
    _status_poll: Option<Task<()>>,
}

impl EventEmitter<AppEvent> for AppState {}

pub struct AppStateHandle(pub Entity<AppState>);
impl Global for AppStateHandle {}

/// Show an error toast from anywhere.
pub fn notify_error(cx: &mut App, message: impl Into<SharedString>) {
    let message = message.into();
    if let Some(handle) = cx.try_global::<AppStateHandle>() {
        let entity = handle.0.clone();
        entity.update(cx, |state, cx| state.toast(message, Tone::Critical, cx));
    }
}

pub fn notify(cx: &mut App, message: impl Into<SharedString>) {
    let message = message.into();
    if let Some(handle) = cx.try_global::<AppStateHandle>() {
        let entity = handle.0.clone();
        entity.update(cx, |state, cx| state.toast(message, Tone::Neutral, cx));
    }
}

enum StreamMsg {
    Event(StreamEvent),
    Done(Result<String, String>),
}

impl AppState {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let status = runtime::run(desktop::status_overview()).await;
            if this
                .update(cx, |state, cx| {
                    if state.status != status {
                        state.status = status;
                        cx.notify();
                    }
                })
                .is_err()
            {
                break;
            }
        });
        Self {
            mode: Mode::InputBar,
            mode_before_settings: Mode::InputBar,
            section: Section::Chat,
            config: PivonConfig::default(),
            hardware: None,
            status: StatusOverview::default(),
            sessions: Vec::new(),
            active_session: String::new(),
            records: Vec::new(),
            local_items: Vec::new(),
            transcript: Vec::new(),
            thoughts: Vec::new(),
            streams: HashMap::new(),
            terminal_status: HashMap::new(),
            batch_undo_status: HashMap::new(),
            context: None,
            skills: Vec::new(),
            workflows: Vec::new(),
            skill_sources: Vec::new(),
            skill_ops: HashSet::new(),
            first_run_required: false,
            setup_status: None,
            setup_error: None,
            toasts: Vec::new(),
            next_toast: 1,
            modal: None,
            quitting: false,
            selection_generation: 0,
            quick_save: None,
            domain_prefs: HashMap::new(),
            domain_prefs_busy: false,
            domain_prefs_error: None,
            memory_suggestions: Vec::new(),
            preloading: false,
            draft_attachments: Vec::new(),
            input_modalities: InputModalities::default(),
            unreadable_warned: false,
            _status_poll: Some(poll),
        }
    }

    // -- toasts -------------------------------------------------------------

    pub fn toast(&mut self, message: impl Into<SharedString>, tone: Tone, cx: &mut Context<Self>) {
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push(Toast {
            id,
            message: message.into(),
            tone,
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
        cx.notify();
        let delay = if tone == Tone::Critical { 6 } else { 3 };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(delay))
                .await;
            let _ = this.update(cx, |state, cx| {
                state.toasts.retain(|toast| toast.id != id);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts.retain(|toast| toast.id != id);
        cx.notify();
    }

    fn error(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.toast(message, Tone::Critical, cx);
    }

    // -- boot ---------------------------------------------------------------

    /// Load configuration and data; every launch starts a fresh conversation.
    pub fn boot(&mut self, cx: &mut Context<Self>) {
        runtime::handle().spawn(desktop::start_managed_search());
        self.config = pivon_api::settings::get_config();
        self.refresh_input_modalities(cx);
        cx.spawn(async move |this, cx| {
            let setup = runtime::run(pivon_api::setup::get_setup_status()).await;
            let loaded = runtime::blocking(|| -> anyhow::Result<_> {
                let hardware = pivon_api::settings::get_hardware_profile();
                let sessions = chat::list_sessions()?;
                let session = serialized(chat::open_empty_session)?;
                let context = chat::get_context_stats().ok();
                let skills = SkillCatalog::scan_snapshot();
                let workflows = pivon_api::workflows::list_workflows().unwrap_or_default();
                Ok((hardware, sessions, session, context, skills, workflows))
            })
            .await;
            let status = runtime::run(desktop::status_overview()).await;
            let _ = this.update(cx, |state, cx| {
                state.status = status;
                match setup {
                    Ok(setup) => {
                        state.first_run_required = !setup.local_chat_ready;
                        state.setup_status = Some(setup);
                        state.setup_error = None;
                    }
                    Err(error) => {
                        state.first_run_required = true;
                        state.setup_error = Some(format!("{error:#}"));
                    }
                }
                match loaded {
                    Ok((hardware, sessions, session, context, skills, workflows)) => {
                        state.hardware = Some(hardware);
                        state.sessions = std::iter::once(session.clone())
                            .chain(sessions.into_iter().filter(|s| s.id != session.id))
                            .collect();
                        state.active_session = session.id;
                        state.records.clear();
                        state.local_items.clear();
                        state.rebuild_transcript();
                        state.context = context;
                        state.skills = skills.skills;
                        state.skill_sources = skills.sources;
                        state.workflows = workflows;
                    }
                    Err(error) => {
                        state.first_run_required = true;
                        state.setup_error.get_or_insert(format!("{error:#}"));
                    }
                }
                state.load_domain_prefs(cx);
                if state.first_run_required {
                    state.set_mode(Mode::Docked, cx);
                } else {
                    state.preload_model(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reload saved procedural workflows from SQLite off the UI thread.
    pub fn reload_workflows(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let workflows =
                runtime::blocking(|| pivon_api::workflows::list_workflows().unwrap_or_default())
                    .await;
            let _ = this.update(cx, |state, cx| {
                state.workflows = workflows;
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-read setup status; leaves first-run mode once local chat is ready.
    pub fn refresh_setup_status(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let setup = runtime::run(pivon_api::setup::get_setup_status()).await;
            let _ = this.update(cx, |state, cx| {
                match setup {
                    Ok(setup) => {
                        let completed = state.first_run_required && setup.local_chat_ready;
                        state.setup_status = Some(setup);
                        state.setup_error = None;
                        state.config = pivon_api::settings::get_config();
                        if completed {
                            state.first_run_required = false;
                            if state.sessions.is_empty() {
                                state.boot(cx);
                            }
                            if state.mode != Mode::Settings {
                                state.set_mode(Mode::InputBar, cx);
                            }
                        }
                    }
                    Err(error) => state.setup_error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // -- surfaces -----------------------------------------------------------

    pub fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        if self.first_run_required && !matches!(mode, Mode::Docked | Mode::Settings) {
            return;
        }
        if mode == Mode::Settings && self.mode != Mode::Settings {
            self.mode_before_settings = self.mode;
        }
        self.mode = mode;
        cx.emit(AppEvent::ModeChanged);
        cx.notify();
    }

    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.set_mode(Mode::Settings, cx);
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        let previous = self.mode_before_settings;
        self.set_mode(previous, cx);
    }

    /// Escape: leave settings, otherwise step the island down: stage to
    /// card, card to rest.
    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.modal.is_some() {
            self.modal = None;
            cx.notify();
        } else if self.mode == Mode::Settings {
            self.close_settings(cx);
        } else if self.mode == Mode::InputBar {
            self.hide(cx);
        } else {
            self.set_mode(Mode::InputBar, cx);
        }
    }

    pub fn toggle_dock(&mut self, cx: &mut Context<Self>) {
        let next = if self.mode == Mode::Docked {
            Mode::InputBar
        } else {
            Mode::Docked
        };
        self.set_mode(next, cx);
    }

    pub fn show_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        if self.mode != Mode::Docked {
            self.set_mode(Mode::Docked, cx);
        }
        cx.notify();
    }

    pub fn hide(&mut self, cx: &mut Context<Self>) {
        cx.emit(AppEvent::Hide);
    }

    // -- displayed session --------------------------------------------------

    pub fn active_stream(&self) -> Option<&SessionStream> {
        self.streams
            .get(&self.active_session)
            .filter(|s| !s.terminal)
    }

    pub fn active_title(&self) -> String {
        self.sessions
            .iter()
            .find(|s| s.id == self.active_session)
            .map(|s| s.title.clone())
            .unwrap_or_else(|| chat::UNTITLED_SESSION.into())
    }

    fn rebuild_transcript(&mut self) {
        let thoughts = self.thoughts.clone();
        let mut items = transcript::build(&self.records, |content| {
            thoughts
                .iter()
                .rev()
                .find(|(answer, _)| answer.trim() == content.trim())
                .map(|(_, thought)| thought.clone())
        });
        items.extend(self.local_items.iter().cloned());
        self.transcript = items;
    }

    fn load_messages(&mut self, session_id: String, generation: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let loaded = runtime::blocking({
                let session_id = session_id.clone();
                move || -> anyhow::Result<_> {
                    let records = chat::get_session_messages(session_id)?;
                    let context = chat::get_context_stats().ok();
                    Ok((records, context))
                }
            })
            .await;
            let _ = this.update(cx, |state, cx| {
                if state.active_session != session_id || state.selection_generation != generation {
                    return;
                }
                match loaded {
                    Ok((records, context)) => {
                        state.records = records;
                        state.local_items.clear();
                        state.rebuild_transcript();
                        if context.is_some() {
                            state.context = context;
                        }
                    }
                    Err(error) => state.error(format!("Could not load messages: {error:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn display_session(&mut self, session_id: String, cx: &mut Context<Self>) -> u64 {
        self.selection_generation += 1;
        self.active_session = session_id;
        self.records.clear();
        self.local_items.clear();
        self.rebuild_transcript();
        cx.notify();
        self.selection_generation
    }

    pub fn select_session(&mut self, session_id: String, cx: &mut Context<Self>) {
        let generation = self.display_session(session_id.clone(), cx);
        cx.spawn(async move |this, cx| {
            let switched = runtime::blocking({
                let id = session_id.clone();
                move || serialized(|| chat::switch_session(id))
            })
            .await;
            let _ = this.update(cx, |state, cx| match switched {
                Ok(_) => state.load_messages(session_id, generation, cx),
                Err(error) => {
                    if generation == state.selection_generation {
                        state.error(format!("Could not select session: {error:#}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub fn new_session(&mut self, cx: &mut Context<Self>) {
        self.selection_generation += 1;
        let generation = self.selection_generation;
        cx.spawn(async move |this, cx| {
            let created = runtime::blocking(|| serialized(chat::open_empty_session)).await;
            let _ = this.update(cx, |state, cx| match created {
                Ok(session) => {
                    state.sessions.retain(|s| s.id != session.id);
                    state.sessions.insert(0, session.clone());
                    if generation == state.selection_generation {
                        let generation = state.display_session(session.id.clone(), cx);
                        state.load_messages(session.id, generation, cx);
                    }
                }
                Err(error) => state.error(format!("Could not create session: {error:#}"), cx),
            });
        })
        .detach();
    }

    pub fn rename_session(&mut self, session_id: String, title: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let renamed =
                runtime::blocking(move || serialized(|| chat::rename_session(session_id, title)))
                    .await;
            let _ = this.update(cx, |state, cx| {
                match renamed {
                    Ok(record) => {
                        if let Some(slot) = state.sessions.iter_mut().find(|s| s.id == record.id) {
                            *slot = record;
                        }
                        state.modal = None;
                    }
                    Err(error) => state.error(format!("Could not rename session: {error:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn delete_session(
        &mut self,
        session_id: String,
        confirmation: String,
        cx: &mut Context<Self>,
    ) {
        let requested = self.selection_generation;
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(move || {
                serialized(|| -> anyhow::Result<_> {
                    let deletion = chat::delete_session(session_id, confirmation)?;
                    let sessions = chat::list_sessions()?;
                    let mut replacement = deletion.replacement_active_session_id.clone();
                    if let Some(id) = replacement.clone() {
                        if !sessions.iter().any(|s| s.id == id) {
                            replacement = sessions.first().map(|s| s.id.clone());
                            if let Some(id) = &replacement {
                                chat::switch_session(id.clone())?;
                            }
                        }
                    }
                    Ok((deletion, sessions, replacement))
                })
            })
            .await;
            let _ = this.update(cx, |state, cx| {
                match result {
                    Ok((deletion, sessions, replacement)) => {
                        state.streams.remove(&deletion.deleted_session_id);
                        state.terminal_status.remove(&deletion.deleted_session_id);
                        state.sessions = sessions;
                        state.modal = None;
                        if requested == state.selection_generation
                            || state.active_session == deletion.deleted_session_id
                        {
                            let next = replacement.clone().unwrap_or_default();
                            let generation = state.display_session(next.clone(), cx);
                            if replacement.is_some() {
                                state.load_messages(next, generation, cx);
                            } else {
                                state.context = None;
                            }
                        }
                        state.toast(
                            format!(
                                "Deleted the session and its history: {} messages, {} summaries, {} session memories.",
                                deletion.deleted_message_count,
                                deletion.deleted_summary_count,
                                deletion.deleted_memory_count
                            ),
                            Tone::Neutral,
                            cx,
                        );
                    }
                    Err(error) => state.error(format!("Could not delete session: {error:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn branch_from(&mut self, message_id: String, cx: &mut Context<Self>) {
        let source = self.active_session.clone();
        let requested = self.selection_generation;
        cx.spawn(async move |this, cx| {
            let branched = runtime::blocking(move || {
                serialized(|| -> anyhow::Result<_> {
                    chat::switch_session(source)?;
                    chat::branch_session(message_id, None)
                })
            })
            .await;
            let _ = this.update(cx, |state, cx| match branched {
                Ok(branch) => {
                    state.sessions.retain(|s| s.id != branch.id);
                    state.sessions.insert(0, branch.clone());
                    if requested == state.selection_generation {
                        let generation = state.display_session(branch.id.clone(), cx);
                        state.load_messages(branch.id, generation, cx);
                    }
                }
                Err(error) => {
                    state.error(format!("Could not branch this conversation: {error:#}"), cx)
                }
            });
        })
        .detach();
    }

    pub fn export_debug_log(&mut self, cx: &mut Context<Self>) {
        let session = self.active_session.clone();
        cx.spawn(async move |this, cx| {
            let result =
                runtime::blocking(move || desktop::export_session_debug_log(&session, None)).await;
            let _ = this.update(cx, |state, cx| match result {
                Ok(path) => {
                    state.toast(format!("Diagnostic log saved to {path}"), Tone::Success, cx)
                }
                Err(error) => state.error(
                    format!("Could not export the diagnostic log: {error:#}"),
                    cx,
                ),
            });
        })
        .detach();
    }

    // -- chat ---------------------------------------------------------------

    /// Send a prompt in the displayed session. Returns false (keeping the
    /// draft) when it cannot be sent.
    pub fn submit(&mut self, prompt: String, cx: &mut Context<Self>) -> bool {
        let prompt = prompt.trim().to_string();
        let attachments = self.draft_attachments.clone();
        if prompt.is_empty() && attachments.is_empty() {
            return false;
        }
        let unreadable = pivon_api::attachments::unreadable_kinds_for_modalities(
            self.input_modalities,
            &attachments,
        );
        if !unreadable.is_empty() && !self.unreadable_warned {
            self.unreadable_warned = true;
            self.toast(
                format!(
                    "This model can't read {}. Press Send again to send only the file names, or remove them.",
                    unreadable.join(" or ")
                ),
                Tone::Caution,
                cx,
            );
            return false;
        }
        if self.active_session.is_empty() {
            self.toast("Create or select a session first.", Tone::Caution, cx);
            return false;
        }
        if self.streams.values().any(|s| s.generating) {
            self.toast(
                "A response is still running. Your draft was not sent.",
                Tone::Caution,
                cx,
            );
            return false;
        }
        let session_id = self.active_session.clone();
        let untitled = self
            .sessions
            .iter()
            .any(|s| s.id == session_id && chat::is_untitled(&s.title));
        if untitled {
            if let Some(title) = chat::title_from_message(&prompt) {
                self.rename_session(session_id.clone(), title, cx);
            }
        }
        let stream_id = chat::allocate_stream_id();
        let options = ChatOptions::from_config(&self.config);
        self.terminal_status.remove(&session_id);
        self.draft_attachments.clear();
        self.unreadable_warned = false;
        self.streams.insert(
            session_id.clone(),
            SessionStream::new(
                stream_id,
                transcript::with_attachment_names(&prompt, &attachments),
                !self.config.disable_thinking,
            ),
        );
        if self.mode == Mode::InputBar {
            self.set_mode(Mode::Working, cx);
        }
        cx.notify();

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<StreamMsg>();
        {
            let session_id = session_id.clone();
            let prompt = prompt.clone();
            runtime::handle().spawn(async move {
                let events = tx.clone();
                let result = desktop::start_chat(
                    stream_id,
                    prompt,
                    attachments,
                    Some(session_id),
                    options,
                    move |event| {
                        let _ = events.unbounded_send(StreamMsg::Event(event));
                    },
                )
                .await;
                let _ = tx.unbounded_send(StreamMsg::Done(result.map_err(|e| format!("{e:#}"))));
            });
        }
        cx.spawn(async move |this, cx| {
            let mut finished = false;
            while let Some(message) = rx.next().await {
                let alive = this.update(cx, |state, cx| {
                    let Some(stream) = state.streams.get_mut(&session_id) else {
                        return true;
                    };
                    if stream.stream_id != stream_id {
                        return true;
                    }
                    let terminal = match message {
                        StreamMsg::Event(event) => {
                            let completed = matches!(event, StreamEvent::Completed { .. });
                            let terminal = stream.apply(event);
                            if terminal {
                                state.commit_stream(&session_id, completed, cx);
                            }
                            terminal
                        }
                        StreamMsg::Done(result) => {
                            if !stream.terminal {
                                stream.closed_early(result.err());
                                state.commit_stream(&session_id, false, cx);
                            }
                            true
                        }
                    };
                    cx.notify();
                    !terminal
                });
                match alive {
                    Ok(true) => {}
                    _ => {
                        finished = true;
                        break;
                    }
                }
            }
            if !finished {
                let _ = this.update(cx, |state, cx| {
                    if let Some(stream) = state.streams.get_mut(&session_id) {
                        if stream.stream_id == stream_id && !stream.terminal {
                            stream.closed_early(None);
                            state.commit_stream(&session_id, false, cx);
                        }
                    }
                });
            }
        })
        .detach();
        true
    }

    fn commit_stream(&mut self, session_id: &str, completed: bool, cx: &mut Context<Self>) {
        let Some(stream) = self.streams.remove(session_id) else {
            return;
        };
        match &stream.terminal_status {
            Some(status) => {
                self.terminal_status
                    .insert(session_id.to_string(), status.clone());
            }
            None => {
                self.terminal_status.remove(session_id);
            }
        }
        let response = stream.response.trim().to_string();
        let thought = stream.thought.trim().to_string();
        if !thought.is_empty() && !response.is_empty() {
            self.thoughts.push((response.clone(), thought.clone()));
            if self.thoughts.len() > 64 {
                self.thoughts.remove(0);
            }
        }
        if stream.context.is_some() && self.active_session == session_id {
            self.context = stream.context.clone();
        }
        if self.active_session != session_id {
            return;
        }
        if completed {
            let generation = self.selection_generation;
            self.local_items.push(TranscriptItem::User {
                id: String::new(),
                content: stream.prompt.clone(),
            });
            if !response.is_empty() {
                self.local_items.push(TranscriptItem::Assistant {
                    id: String::new(),
                    content: response,
                    thought: (!thought.is_empty()).then_some(thought),
                    sources: stream.sources(),
                });
            }
            self.rebuild_transcript();
            self.load_messages(session_id.to_string(), generation, cx);
            if self.config.conversation_memory_learning_enabled {
                self.watch_memory_suggestions(session_id.to_string(), cx);
            }
        } else {
            self.local_items.push(TranscriptItem::User {
                id: String::new(),
                content: stream.prompt.clone(),
            });
            if !response.is_empty() {
                self.local_items.push(TranscriptItem::Assistant {
                    id: String::new(),
                    content: response,
                    thought: (!thought.is_empty()).then_some(thought),
                    sources: stream.sources(),
                });
            }
            self.rebuild_transcript();
        }
    }

    /// Wait for the background memory pass on the turn that just finished
    /// and show what it suggests. It runs after the answer, yields to new
    /// requests, and takes a few seconds; this checks every 1.5 s for up to
    /// 45 s and stops once no attempt for the conversation is queued.
    fn watch_memory_suggestions(&mut self, session_id: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for _ in 0..30 {
                cx.background_executor()
                    .timer(Duration::from_millis(1500))
                    .await;
                let session = session_id.clone();
                let (pending, candidates) = runtime::blocking(move || {
                    let pending = pivon_api::memory::list_recent_memory_candidate_attempts()
                        .iter()
                        .any(|attempt| {
                            attempt.source_session_id == session
                                && attempt.state
                                    == pivon_core::memory_candidates::MemoryCandidateAttemptState::Queued
                        });
                    let candidates = pivon_api::memory::list_memory_candidates()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|record| record.source_session_id.as_deref() == Some(&session))
                        .collect::<Vec<_>>();
                    (pending, candidates)
                })
                .await;
                let alive = this.update(cx, |state, cx| {
                    let known: HashSet<String> =
                        state.memory_suggestions.iter().map(|m| m.id.clone()).collect();
                    let fresh: Vec<MemoryRecord> = candidates
                        .into_iter()
                        .filter(|record| !known.contains(&record.id))
                        .collect();
                    if !fresh.is_empty() {
                        state.memory_suggestions.extend(fresh);
                        cx.notify();
                    }
                });
                if alive.is_err() || !pending {
                    break;
                }
            }
        })
        .detach();
    }

    /// Save (`accept`) or dismiss a memory suggestion.
    pub fn resolve_memory_suggestion(&mut self, id: String, accept: bool, cx: &mut Context<Self>) {
        let Some(record) = self.memory_suggestions.iter().find(|m| m.id == id).cloned() else {
            return;
        };
        self.memory_suggestions.retain(|m| m.id != id);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(move || {
                if accept {
                    pivon_api::memory::accept_memory_candidate(record.id, record.scope, None, None)
                        .map(|_| ())
                } else {
                    pivon_api::memory::reject_memory_candidate(record.id).map(|_| ())
                }
            })
            .await;
            let _ = this.update(cx, |state, cx| match result {
                Ok(()) if accept => state.toast("Saved to memory.", Tone::Success, cx),
                Ok(()) => {}
                Err(error) => state.error(
                    format!("Could not update the memory suggestion: {error:#}"),
                    cx,
                ),
            });
        })
        .detach();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(stream) = self.streams.get(&self.active_session) {
            if let Err(error) = chat::cancel_stream(stream.stream_id) {
                self.error(format!("Could not stop the response: {error:#}"), cx);
            }
        }
    }

    pub fn resolve_approval(&mut self, approved: bool, cx: &mut Context<Self>) {
        let session_id = self.active_session.clone();
        let Some(stream) = self.streams.get_mut(&session_id) else {
            return;
        };
        let Some(request_id) = stream.approval.as_ref().map(|a| a.request_id.clone()) else {
            return;
        };
        if stream.resolving_approval || stream.terminal || request_id.trim().is_empty() {
            return;
        }
        stream.resolving_approval = true;
        stream.approval_error = None;
        cx.notify();
        let stream_id = stream.stream_id;
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking({
                let request_id = request_id.clone();
                move || chat::approve_tool(request_id, approved)
            })
            .await;
            let _ = this.update(cx, |state, cx| {
                let Some(stream) = state.streams.get_mut(&session_id) else {
                    return;
                };
                if stream.stream_id != stream_id
                    || stream.approval.as_ref().map(|a| &a.request_id) != Some(&request_id)
                {
                    return;
                }
                stream.resolving_approval = false;
                match result {
                    Ok(()) => {
                        stream.approval_decision = Some(approved);
                        stream.approval_error = None;
                    }
                    Err(error) => stream.approval_error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Safely undo untouched applied steps of a `file_batch` off the UI thread.
    pub fn undo_file_batch(&mut self, batch_id: String, cx: &mut Context<Self>) {
        self.batch_undo_status
            .insert(batch_id.clone(), "Undoing…".to_string());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let id_for_call = batch_id.clone();
            let result = runtime::blocking(move || pivon_api::undo_file_batch(&id_for_call)).await;
            let _ = this.update(cx, |state, cx| {
                let status_line = match result {
                    Ok(report) => {
                        let mut parts = vec![format!("Reverted {} file(s)", report.reverted)];
                        if !report.preserved_external_edits.is_empty() {
                            parts.push(format!(
                                "preserved {} external edit(s)",
                                report.preserved_external_edits.len()
                            ));
                        }
                        if !report.uncertain_ownership.is_empty() {
                            parts.push(format!(
                                "left {} file(s) with uncertain ownership",
                                report.uncertain_ownership.len()
                            ));
                        }
                        if !report.skipped_conflicts.is_empty() {
                            parts.push(format!(
                                "{} conflict(s) skipped",
                                report.skipped_conflicts.len()
                            ));
                        }
                        parts.join("; ")
                    }
                    Err(err) => format!("Undo failed: {err:#}"),
                };
                state.batch_undo_status.insert(batch_id, status_line);
                cx.notify();
            });
        })
        .detach();
    }

    // -- settings -----------------------------------------------------------

    /// Apply a quick toggle (thinking, web). Saves are queued so each merges
    /// onto the latest saved configuration.
    pub fn update_quick_config(
        &mut self,
        update: impl FnOnce(&mut PivonConfig),
        cx: &mut Context<Self>,
    ) {
        let baseline = self.config.clone();
        let mut requested = baseline.clone();
        update(&mut requested);
        self.config = requested.clone();
        cx.notify();
        let previous = self.quick_save.take();
        self.quick_save = Some(cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let result =
                runtime::run(
                    async move { desktop::save_quick_config(&baseline, &requested).await },
                )
                .await;
            let _ = this.update(cx, |state, cx| {
                match result {
                    Ok(saved) => state.config = saved,
                    Err(error) => {
                        state.config = pivon_api::settings::get_config();
                        state.error(format!("Could not save the quick setting: {error:#}"), cx);
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Save the full settings form. Rebinds the summon shortcut when it changed.
    pub fn save_settings(
        &mut self,
        candidate: PivonConfig,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        let pending = self.quick_save.take();
        cx.spawn(async move |this, cx| {
            if let Some(pending) = pending {
                pending.await;
            }
            let hotkey = candidate.hotkey_summon.clone();
            let result = runtime::run(desktop::save_settings(candidate)).await;
            this.update(cx, |state, cx| {
                state.config = pivon_api::settings::get_config();
                state.refresh_input_modalities(cx);
                if let Ok(effects) = &result {
                    if effects.summon_hotkey_changed {
                        cx.emit(AppEvent::RebindSummon(hotkey));
                    }
                }
                cx.notify();
            })?;
            result.map(|_| ())
        })
    }

    // -- attachments --------------------------------------------------------

    /// Re-read what the chat model accepts (its projector or folder config).
    /// The first read may run the engine binary, so it is off the UI thread.
    pub fn refresh_input_modalities(&mut self, cx: &mut Context<Self>) {
        let config = self.config.clone();
        cx.spawn(async move |this, cx| {
            let modalities =
                runtime::blocking(move || pivon_api::attachments::input_modalities(&config)).await;
            let _ = this.update(cx, |state, cx| {
                if state.input_modalities != modalities {
                    state.input_modalities = modalities;
                    state.unreadable_warned = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Store picked or dropped files and add them to the draft.
    pub fn attach_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        let allowed_extensions = pivon_api::attachments::picker_extensions(self.input_modalities);
        for path in paths {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase());
            if !allowed_extensions.is_empty()
                && !ext
                    .as_deref()
                    .is_some_and(|e| allowed_extensions.contains(&e))
            {
                let accepted = self.input_modalities.describe();
                self.toast(
                    format!("This model can't read that file type; it reads {accepted}."),
                    Tone::Caution,
                    cx,
                );
                continue;
            }
            let job = runtime::blocking(move || pivon_api::attachments::import_file(&path));
            self.add_attachment(job, cx);
        }
    }

    /// Store pasted bytes and add them to the draft.
    pub fn attach_bytes(&mut self, name: String, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let job = runtime::blocking(move || pivon_api::attachments::import_bytes(&name, &bytes));
        self.add_attachment(job, cx);
    }

    fn add_attachment(
        &mut self,
        job: impl std::future::Future<Output = anyhow::Result<MessageAttachment>> + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |state, cx| match result {
                Ok(attachment) if !state.input_modalities.accepts(attachment.kind) => {
                    let id = attachment.id.clone();
                    runtime::handle().spawn_blocking(move || {
                        pivon_api::attachments::release_draft(&id);
                    });
                    let accepted = state.input_modalities.describe();
                    let message = if accepted.is_empty() {
                        "This model reads text only. Choose a model that reads images or audio to attach files.".to_string()
                    } else {
                        format!(
                            "This model can't read {}; it reads {accepted}.",
                            attachment.kind.label()
                        )
                    };
                    state.toast(message, Tone::Caution, cx);
                }
                Ok(attachment) => {
                    if !state.draft_attachments.iter().any(|a| a.id == attachment.id) {
                        state.draft_attachments.push(attachment);
                        state.unreadable_warned = false;
                        cx.notify();
                    } else {
                        let id = attachment.id.clone();
                        runtime::handle().spawn_blocking(move || {
                            pivon_api::attachments::release_draft(&id);
                        });
                    }
                }
                Err(error) => state.error(format!("{error:#}"), cx),
            });
        })
        .detach();
    }

    pub fn remove_attachment(&mut self, id: &str, cx: &mut Context<Self>) {
        let before = self.draft_attachments.len();
        self.draft_attachments.retain(|a| a.id != id);
        if self.draft_attachments.len() < before {
            let id = id.to_owned();
            runtime::handle().spawn_blocking(move || {
                pivon_api::attachments::release_draft(&id);
            });
        }
        cx.notify();
    }

    // -- model lifecycle ----------------------------------------------------

    /// Make `file` the chat model and load it now. Waits for an answer in
    /// progress: the engine cannot be replaced under a running stream.
    pub fn select_model(&mut self, file: String, cx: &mut Context<Self>) {
        if file == self.config.model_file {
            return;
        }
        if self.streams.values().any(|s| !s.terminal) {
            self.error("Switch models after the current answer finishes.", cx);
            return;
        }
        let baseline = self.config.clone();
        let mut requested = baseline.clone();
        requested.model_file = file;
        self.config = requested.clone();
        self.preloading = true;
        cx.notify();
        let previous = self.quick_save.take();
        self.quick_save = Some(cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let result =
                runtime::run(async move { desktop::switch_model(&baseline, &requested).await })
                    .await;
            let status = runtime::run(desktop::status_overview()).await;
            let _ = this.update(cx, |state, cx| {
                state.preloading = false;
                state.status = status;
                state.config = pivon_api::settings::get_config();
                state.refresh_input_modalities(cx);
                if let Err(error) = result {
                    state.error(format!("Could not switch models: {error:#}"), cx);
                }
                cx.notify();
            });
        }));
    }

    pub fn toggle_sleep(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = runtime::run(desktop::toggle_sleep()).await;
            let status = runtime::run(desktop::status_overview()).await;
            let _ = this.update(cx, |state, cx| {
                state.status = status;
                // Success shows in the status pip (Asleep, Ready); only a
                // failure needs words.
                if let Err(error) = result {
                    state.error(format!("Model transition failed: {error:#}"), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Load the last used model right after launch, so the first message
    /// does not wait for it.
    fn preload_model(&mut self, cx: &mut Context<Self>) {
        self.preloading = true;
        cx.spawn(async move |this, cx| {
            let result = runtime::run(desktop::preload_model()).await;
            let status = runtime::run(desktop::status_overview()).await;
            let _ = this.update(cx, |state, cx| {
                state.preloading = false;
                state.status = status;
                state.refresh_input_modalities(cx);
                if let Err(error) = result {
                    state.error(format!("Could not switch models: {error:#}"), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh_status(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let status = runtime::run(desktop::status_overview()).await;
            let _ = this.update(cx, |state, cx| {
                state.status = status;
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-read sessions after stored history changed underneath (restore,
    /// wipe). Starts a fresh conversation when the displayed one is gone.
    pub fn reload_sessions(&mut self, cx: &mut Context<Self>) {
        let active = self.active_session.clone();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(move || {
                serialized(|| -> anyhow::Result<_> {
                    let mut sessions = chat::list_sessions()?;
                    let mut next = active.clone();
                    if !sessions.iter().any(|s| s.id == active) {
                        let created = chat::create_session(Some(chat::UNTITLED_SESSION.into()))?;
                        next = created.id.clone();
                        sessions.insert(0, created);
                    } else {
                        chat::switch_session(active)?;
                    }
                    Ok((sessions, next))
                })
            })
            .await;
            let _ = this.update(cx, |state, cx| match result {
                Ok((sessions, next)) => {
                    state.sessions = sessions;
                    let generation = state.display_session(next.clone(), cx);
                    state.load_messages(next, generation, cx);
                }
                Err(error) => state.error(format!("Could not reload conversations: {error:#}"), cx),
            });
        })
        .detach();
    }

    // -- quit ---------------------------------------------------------------

    /// Quit from the tray or window. Running agent tasks ask first.
    pub fn request_quit(&mut self, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        cx.spawn(async move |this, cx| {
            let tasks = runtime::blocking(pivon_api::system::get_active_agent_tasks).await;
            let _ = this.update(cx, |state, cx| match tasks {
                Ok(tasks) if !tasks.is_empty() => {
                    state.modal = Some(Modal::QuitWithTasks {
                        tasks,
                        busy: false,
                        error: None,
                    });
                    if state.mode == Mode::InputBar {
                        state.set_mode(Mode::Settings, cx);
                    } else {
                        cx.emit(AppEvent::ModeChanged);
                    }
                    cx.notify();
                }
                _ => state.quit_now(cx),
            });
        })
        .detach();
    }

    /// Unload the model, verify, stop services and exit. Stays open on error.
    pub fn quit_now(&mut self, cx: &mut Context<Self>) {
        self.quitting = true;
        if let Some(Modal::QuitWithTasks { busy, error, .. }) = self.modal.as_mut() {
            *busy = true;
            *error = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::run(desktop::shutdown_for_quit()).await;
            let _ = this.update(cx, |state, cx| match result {
                Ok(()) => cx.quit(),
                Err(error) => {
                    state.quitting = false;
                    let message = format!("Could not unload the model before quitting: {error:#}");
                    if let Some(Modal::QuitWithTasks { busy, error, .. }) = state.modal.as_mut() {
                        *busy = false;
                        *error = Some(message.clone());
                    }
                    state.error(message, cx);
                }
            });
        })
        .detach();
    }

    pub fn keep_running(&mut self, cx: &mut Context<Self>) {
        self.modal = None;
        if self.mode == Mode::Settings {
            self.close_settings(cx);
        }
        self.hide(cx);
    }

    // -- domain preferences -------------------------------------------------

    pub fn load_domain_prefs(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(pivon_api::search::get_domain_preferences).await;
            let _ = this.update(cx, |state, cx| {
                match result {
                    Ok(list) => {
                        state.domain_prefs = list
                            .into_iter()
                            .map(|p| (p.domain.trim().to_lowercase(), p.preference))
                            .collect();
                        state.domain_prefs_error = None;
                    }
                    Err(error) => {
                        state.domain_prefs_error =
                            Some(format!("Could not load domain preferences: {error:#}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Replace or clear the user's vote for a whole domain.
    pub fn set_domain_pref(
        &mut self,
        domain: String,
        preference: Option<i8>,
        cx: &mut Context<Self>,
    ) {
        if self.domain_prefs_busy {
            return;
        }
        let domain = domain.trim().to_lowercase();
        self.domain_prefs_busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking({
                let domain = domain.clone();
                move || pivon_api::search::set_domain_preference(domain, preference)
            })
            .await;
            let _ = this.update(cx, |state, cx| {
                state.domain_prefs_busy = false;
                match result {
                    Ok(_) => {
                        match preference {
                            Some(value) => state.domain_prefs.insert(domain, value),
                            None => state.domain_prefs.remove(&domain),
                        };
                        state.domain_prefs_error = None;
                        state.load_domain_prefs(cx);
                    }
                    Err(error) => {
                        state.error(format!("Could not save domain preference: {error:#}"), cx)
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // -- skills -------------------------------------------------------------

    pub fn reload_skills(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let snapshot = runtime::blocking(SkillCatalog::scan_snapshot).await;
            let _ = this.update(cx, |state, cx| {
                state.skills = snapshot.skills;
                state.skill_sources = snapshot.sources;
                cx.notify();
            });
        })
        .detach();
    }

    fn skill_key(skill: &SkillManifest) -> String {
        skill
            .install_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| skill.name.clone())
    }

    /// Install a skill from a path, URL or `owner/repo` the user typed.
    pub fn install_skill_from(&mut self, source: String, cx: &mut Context<Self>) {
        let source = source.trim().to_string();
        if source.is_empty() || !self.skill_ops.insert(source.clone()) {
            return;
        }
        self.toast(format!("Installing {source}…"), Tone::Neutral, cx);
        cx.spawn(async move |this, cx| {
            let result = runtime::run({
                let source = source.clone();
                async move { desktop::install_skill(&source, None, None).await }
            })
            .await;
            let _ = this.update(cx, |state, cx| {
                state.skill_ops.remove(&source);
                match result {
                    Ok(_) => state.toast(format!("Installed {source}"), Tone::Success, cx),
                    Err(error) => state.error(format!("Could not install {source}: {error:#}"), cx),
                }
                state.reload_skills(cx);
            });
        })
        .detach();
    }

    pub fn install_skill(&mut self, skill: SkillManifest, cx: &mut Context<Self>) {
        let key = Self::skill_key(&skill);
        if !self.skill_ops.insert(key.clone()) {
            return;
        }
        let name = skill.name.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result =
                runtime::run(async move { desktop::install_catalog_skill(&skill).await }).await;
            let _ = this.update(cx, |state, cx| {
                state.skill_ops.remove(&key);
                match result {
                    Ok(_) => state.toast(format!("Installed {name}"), Tone::Success, cx),
                    Err(error) => state.error(format!("Could not install {name}: {error:#}"), cx),
                }
                state.reload_skills(cx);
            });
        })
        .detach();
    }

    pub fn remove_skill(&mut self, skill: SkillManifest, cx: &mut Context<Self>) {
        let Some(path) = skill.install_path.as_ref().map(|p| p.display().to_string()) else {
            self.error("This skill has no install folder to remove.", cx);
            return;
        };
        if !self.skill_ops.insert(path.clone()) {
            self.toast(
                format!("{} is already changing", skill.name),
                Tone::Caution,
                cx,
            );
            return;
        }
        let name = skill.name.clone();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking({
                let path = path.clone();
                move || desktop::remove_skill(std::path::Path::new(&path))
            })
            .await;
            let _ = this.update(cx, |state, cx| {
                state.skill_ops.remove(&path);
                match result {
                    Ok(_) => state.toast(format!("Removed {name}"), Tone::Success, cx),
                    Err(error) => state.error(format!("Skill removal failed: {error:#}"), cx),
                }
                state.reload_skills(cx);
            });
        })
        .detach();
    }

    pub fn skill_busy(&self, skill: &SkillManifest) -> bool {
        self.skill_ops.contains(&Self::skill_key(skill))
    }
}

/// Spawn a closure on the blocking pool and report failures as a toast.
pub fn run_or_toast<T: Send + 'static>(
    cx: &mut App,
    label: &'static str,
    work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
    on_ok: impl FnOnce(T, &mut App) + 'static,
) {
    cx.spawn(async move |cx| {
        let result = runtime::blocking(work).await;
        let _ = cx.update(|cx| match result {
            Ok(value) => on_ok(value, cx),
            Err(error) => notify_error(cx, format!("{label}: {error:#}")),
        });
    })
    .detach();
}
