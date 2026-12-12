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
use pivon_memory::{
    FileGrantRecord, MemoryRecord, MessageRecord, ProjectRecord, ScheduledTaskRecord, SessionRecord,
};
use std::collections::{BTreeSet, HashMap, HashSet};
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
    ProvenanceDetail {
        title: String,
        url: String,
        snippet: String,
        session_id: Option<String>,
        message_id: Option<String>,
        detail: Option<pivon_api::MessageProvenanceDetail>,
        loading: bool,
        error: Option<String>,
    },
    ForgetProvenance {
        message_id: String,
        label: String,
        busy: bool,
        error: Option<String>,
    },
    HandoffBrief {
        draft: Option<pivon_api::HandoffBriefDraft>,
        loading: bool,
        exporting: bool,
        error: Option<String>,
        revision: u64,
    },
    ProjectGrants {
        project_id: Option<String>,
        project_name: String,
    },
    RemoveProject {
        project_id: String,
        name: String,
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

/// A submitted draft held until the api accepts it (UserMessageRecorded)
/// or a pre-persistence failure hands it back. The text travels with the
/// original session and stream so a session switch cannot redirect it.
struct InflightDraft {
    session_id: String,
    stream_id: u64,
    text: String,
    attachments: Vec<MessageAttachment>,
    file_refs: Vec<pivon_api::projects::DraftFileReference>,
    /// Untitled-session title, spawned only on acceptance.
    pending_title: Option<String>,
}

/// A rejected draft whose origin session was not displayed when the
/// failure landed; restored when that session is shown again.
struct HeldDraft {
    stream_id: u64,
    text: String,
    attachments: Vec<MessageAttachment>,
    file_refs: Vec<pivon_api::projects::DraftFileReference>,
}

pub struct AppState {
    pub mode: Mode,
    mode_before_settings: Mode,
    pub section: Section,
    pub config: PivonConfig,
    pub hardware: Option<HardwareProfile>,
    pub status: StatusOverview,
    pub projects: Vec<ProjectRecord>,
    pub active_project_id: Option<String>,
    pub active_file_grants: Vec<FileGrantRecord>,
    pub all_file_grants: Vec<FileGrantRecord>,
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
    /// Most recent `in_progress` / `interrupted` file batch detected for recovery.
    pub interrupted_batch: Option<pivon_memory::FileBatchRunRecord>,
    pub interrupted_batch_dismissed: bool,
    pub pending_settings_batch: Option<String>,
    /// Incremented whenever the Schedule tab is opened or a chat turn mutates schedules.
    pub schedule_revision: u64,
    /// Message ID highlighted by "Jump to turn" from a provenance chip.
    pub highlighted_message_id: Option<String>,
    pub context: Option<ContextStats>,
    pub skills: Vec<SkillManifest>,
    pub workflows: Vec<pivon_memory::workflows::WorkflowRecord>,
    pub skill_sources: Vec<pivon_api::skills::SkillSourceStatus>,
    skill_ops: HashSet<String>,
    pub pending_settings_setup: bool,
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
    /// Non-media files attached as lightweight path references (durable read-only
    /// grants when outside the active project folder).
    pub draft_file_refs: Vec<pivon_api::projects::DraftFileReference>,
    /// Submitted draft awaiting persistence acceptance, if any.
    inflight_draft: Option<InflightDraft>,
    /// Rejected drafts parked per origin session while it is hidden.
    held_drafts: HashMap<String, HeldDraft>,
    /// Held text to show when its session is displayed: session -> (stream, text).
    pub pending_held_text: HashMap<String, (u64, String)>,
    /// Accepted text the composer clears once if unedited: session -> (stream, text).
    pub pending_accepted_clear: HashMap<String, (u64, String)>,
    /// Partial answers committed while another session was displayed,
    /// merged back on switch-back load (never as verified records).
    retained_local_items: HashMap<String, Vec<TranscriptItem>>,
    /// What the chat model reads besides text.
    pub input_modalities: InputModalities,
    /// Verified curated Loop Head chip for the active model + engine, if any.
    pub active_loop_head: Option<pivon_api::loop_heads::ActiveLoopHeadChip>,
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
            projects: Vec::new(),
            active_project_id: None,
            active_file_grants: Vec::new(),
            all_file_grants: Vec::new(),
            sessions: Vec::new(),
            active_session: String::new(),
            records: Vec::new(),
            local_items: Vec::new(),
            transcript: Vec::new(),
            thoughts: Vec::new(),
            streams: HashMap::new(),
            terminal_status: HashMap::new(),
            batch_undo_status: HashMap::new(),
            interrupted_batch: None,
            interrupted_batch_dismissed: false,
            pending_settings_batch: None,
            schedule_revision: 0,
            highlighted_message_id: None,
            context: None,
            skills: Vec::new(),
            workflows: Vec::new(),
            skill_sources: Vec::new(),
            skill_ops: HashSet::new(),
            pending_settings_setup: false,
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
            draft_file_refs: Vec::new(),
            inflight_draft: None,
            held_drafts: HashMap::new(),
            pending_held_text: HashMap::new(),
            pending_accepted_clear: HashMap::new(),
            retained_local_items: HashMap::new(),
            input_modalities: InputModalities::default(),
            active_loop_head: None,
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
        self.refresh_active_loop_head(cx);
        self.refresh_interrupted_batch(cx);
        cx.spawn(async move |this, cx| {
            let setup = runtime::run(pivon_api::setup::get_setup_status()).await;
            let loaded = runtime::blocking(|| -> anyhow::Result<_> {
                let hardware = pivon_api::settings::get_hardware_profile();
                let projects = pivon_api::projects::list_projects().unwrap_or_default();
                let all_file_grants =
                    pivon_api::projects::list_all_file_grants().unwrap_or_default();
                let sessions = chat::list_sessions()?;
                let session = serialized(|| chat::open_empty_session(None))?;
                let context = chat::get_context_stats().ok();
                let skills = SkillCatalog::scan_snapshot();
                let workflows = pivon_api::workflows::list_workflows().unwrap_or_default();
                Ok((
                    hardware,
                    projects,
                    all_file_grants,
                    sessions,
                    session,
                    context,
                    skills,
                    workflows,
                ))
            })
            .await;
            let status = runtime::run(desktop::status_overview()).await;
            let _ = this.update(cx, |state, cx| {
                state.status = status;
                match setup {
                    Ok(setup) => {
                        state.setup_status = Some(setup);
                        state.setup_error = None;
                    }
                    Err(error) => {
                        state.setup_error = Some(format!("{error:#}"));
                    }
                }
                match loaded {
                    Ok((
                        hardware,
                        projects,
                        all_file_grants,
                        sessions,
                        session,
                        context,
                        skills,
                        workflows,
                    )) => {
                        state.hardware = Some(hardware);
                        state.projects = projects;
                        state.all_file_grants = all_file_grants;
                        state.sessions = std::iter::once(session.clone())
                            .chain(sessions.into_iter().filter(|s| s.id != session.id))
                            .collect();
                        state.active_session = session.id;
                        state.active_project_id = session.project_id;
                        state.sync_active_file_grants();
                        state.records.clear();
                        state.local_items.clear();
                        state.rebuild_transcript();
                        state.context = context;
                        state.skills = skills.skills;
                        state.skill_sources = skills.sources;
                        state.workflows = workflows;
                    }
                    Err(error) => {
                        state.error(format!("Could not open conversations. {error:#}"), cx)
                    }
                }
                state.load_domain_prefs(cx);
                if state
                    .setup_status
                    .as_ref()
                    .is_some_and(|setup| setup.local_chat_ready)
                {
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

    /// Re-read setup status after an installation or configuration change.
    pub fn refresh_setup_status(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let setup = runtime::run(pivon_api::setup::get_setup_status()).await;
            let _ = this.update(cx, |state, cx| {
                match setup {
                    Ok(setup) => {
                        state.setup_status = Some(setup);
                        state.setup_error = None;
                        state.config = pivon_api::settings::get_config();
                        state.refresh_input_modalities(cx);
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

    /// The Settings draft (held by the root view) survives exactly while
    /// Settings is the mode: leaving the mode drops it, staying keeps it.
    /// Keep-running relies on this; explicit Cancel/Save close as before.
    pub(crate) fn settings_draft_retained(mode: Mode) -> bool {
        mode == Mode::Settings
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
        if section == Section::Schedule {
            self.schedule_revision = self.schedule_revision.wrapping_add(1);
        }
        if self.mode != Mode::Docked {
            self.set_mode(Mode::Docked, cx);
        }
        cx.notify();
    }

    pub fn refresh_interrupted_batch(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let found = runtime::blocking(|| {
                pivon_api::export::list_file_batches(10)
                    .ok()
                    .and_then(|runs| {
                        runs.into_iter()
                            .find(|r| r.status == "in_progress" || r.status == "interrupted")
                    })
            })
            .await;
            let _ = this.update(cx, |state, cx| {
                if state.interrupted_batch != found {
                    if found.is_some() {
                        state.interrupted_batch_dismissed = false;
                    }
                    state.interrupted_batch = found;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn dismiss_interrupted_batch(&mut self, cx: &mut Context<Self>) {
        self.interrupted_batch_dismissed = true;
        cx.notify();
    }

    pub fn open_batch_in_settings(&mut self, batch_id: String, cx: &mut Context<Self>) {
        self.pending_settings_batch = Some(batch_id);
        self.open_settings(cx);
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

    /// Trimmed contents of scrubbed rows in `records`. A legacy scrubbed row
    /// may still carry populated text; the flag alone drives every filter
    /// below, never the (possibly NULLed) fields.
    fn scrubbed_texts(records: &[MessageRecord]) -> BTreeSet<String> {
        records
            .iter()
            .filter(|record| record.scrubbed)
            .filter_map(|record| record.content.as_deref())
            .map(|content| content.trim().to_string())
            .filter(|content| !content.is_empty())
            .collect()
    }

    fn scrubbed_answer_texts(records: &[MessageRecord]) -> BTreeSet<String> {
        records
            .iter()
            .filter(|record| record.scrubbed && record.role == "assistant")
            .filter_map(|record| record.content.as_deref())
            .map(|content| content.trim().to_string())
            .filter(|content| !content.is_empty())
            .collect()
    }

    /// Records as safe to display: scrubbed rows keep identity and the flag
    /// but lose every text-bearing field, so neither their own rendering nor
    /// a later answer's evidence collection in `transcript::build` can read
    /// deleted text, sources or tool payloads from them.
    fn live_records_for_display(records: &[MessageRecord]) -> Vec<MessageRecord> {
        records
            .iter()
            .map(|record| {
                if !record.scrubbed {
                    return record.clone();
                }
                let mut live = record.clone();
                live.content = None;
                live.name = None;
                live.tool_call_id = None;
                live.tool_calls_json = None;
                live.sources_json = None;
                live.attachments_json = None;
                live.tool_outcome = None;
                live
            })
            .collect()
    }

    fn thoughts_without_scrubbed_answers(
        thoughts: &[(String, String)],
        scrubbed_answers: &BTreeSet<String>,
    ) -> Vec<(String, String)> {
        thoughts
            .iter()
            .filter(|(answer, _)| !scrubbed_answers.contains(answer.trim()))
            .cloned()
            .collect()
    }

    fn local_item_is_scrubbed(item: &TranscriptItem, scrubbed: &BTreeSet<String>) -> bool {
        match item {
            TranscriptItem::User { content, .. } => scrubbed.contains(content.trim()),
            TranscriptItem::Assistant { content, .. } => scrubbed.contains(content.trim()),
            _ => false,
        }
    }

    /// True only when `message_id` belongs to the turn still generating in
    /// its own session: the persisted user prompt equal to the live stream's
    /// prompt, or any record from that prompt onward in the branch.
    fn message_turn_is_active(
        records: &[MessageRecord],
        streams: &HashMap<String, SessionStream>,
        message_id: &str,
    ) -> bool {
        let Some((target_idx, target)) = records
            .iter()
            .enumerate()
            .find(|(_, record)| record.id == message_id)
        else {
            return false;
        };
        let Some(stream) = streams.get(&target.session_id) else {
            return false;
        };
        if !stream.generating || stream.terminal {
            return false;
        }
        let Some((prompt_idx, _)) = records.iter().enumerate().rev().find(|(_, record)| {
            record.session_id == target.session_id
                && record.role == "user"
                && record.content.as_deref().map(str::trim) == Some(stream.prompt.trim())
        }) else {
            return false;
        };
        target_idx >= prompt_idx
    }

    fn rebuild_transcript(&mut self) {
        let scrubbed = Self::scrubbed_texts(&self.records);
        let scrubbed_answers = Self::scrubbed_answer_texts(&self.records);
        if !scrubbed_answers.is_empty() {
            self.thoughts =
                Self::thoughts_without_scrubbed_answers(&self.thoughts, &scrubbed_answers);
        }
        if !scrubbed.is_empty() {
            self.local_items
                .retain(|item| !Self::local_item_is_scrubbed(item, &scrubbed));
        }
        let thoughts = self.thoughts.clone();
        let live_records = Self::live_records_for_display(&self.records);
        let mut items = transcript::build(&live_records, |content| {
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
                        if let Some(retained) = state.retained_local_items.remove(&session_id) {
                            state.local_items
                                .extend(Self::retained_items_to_keep(&state.records, retained));
                        }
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

    fn sync_active_file_grants(&mut self) {
        self.active_file_grants = self
            .all_file_grants
            .iter()
            .filter(|g| g.project_id == self.active_project_id)
            .cloned()
            .collect();
    }

    pub fn active_project_name(&self) -> String {
        self.active_project_id
            .as_deref()
            .and_then(|pid| self.projects.iter().find(|p| p.id == pid))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "General".to_string())
    }

    pub fn add_project(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        self.selection_generation += 1;
        let generation = self.selection_generation;
        cx.spawn(async move |this, cx| {
            let res = runtime::blocking(move || {
                serialized(|| -> anyhow::Result<_> {
                    let project = pivon_api::projects::add_project(&path)?;
                    let projects = pivon_api::projects::list_projects()?;
                    let session = chat::open_empty_session(Some(project.id.clone()))?;
                    let sessions = chat::list_sessions()?;
                    let grants = pivon_api::projects::list_all_file_grants().unwrap_or_default();
                    Ok((project, projects, session, sessions, grants))
                })
            })
            .await;
            let _ = this.update(cx, |state, cx| match res {
                Ok((project, projects, session, sessions, grants)) => {
                    state.projects = projects;
                    state.sessions = sessions;
                    state.all_file_grants = grants;
                    state.section = Section::Chat;
                    if generation == state.selection_generation {
                        let gen = state.display_session(session.id.clone(), cx);
                        state.load_messages(session.id, gen, cx);
                    }
                    state.toast(
                        format!("Added project “{}”.", project.name),
                        Tone::Success,
                        cx,
                    );
                }
                Err(error) => state.error(format!("Could not add project: {error:#}"), cx),
            });
        })
        .detach();
    }

    pub fn remove_project(&mut self, project_id: String, cx: &mut Context<Self>) {
        let was_active = self.active_project_id.as_deref() == Some(project_id.as_str());
        cx.spawn(async move |this, cx| {
            let res = runtime::blocking(move || {
                serialized(|| -> anyhow::Result<_> {
                    pivon_api::projects::remove_project(&project_id)?;
                    let projects = pivon_api::projects::list_projects()?;
                    let sessions = chat::list_sessions()?;
                    let grants = pivon_api::projects::list_all_file_grants().unwrap_or_default();
                    Ok((projects, sessions, grants))
                })
            })
            .await;
            let _ = this.update(cx, |state, cx| {
                match res {
                    Ok((projects, sessions, grants)) => {
                        state.projects = projects;
                        state.sessions = sessions;
                        state.all_file_grants = grants;
                        if was_active {
                            state.active_project_id = None;
                        }
                        state.sync_active_file_grants();
                        state.modal = None;
                        state.toast(
                            "Project removed from sidebar. Files on disk and conversations in General were kept.",
                            Tone::Neutral,
                            cx,
                        );
                    }
                    Err(error) => state.error(format!("Could not remove project: {error:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh_file_grants(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let grants = runtime::blocking(|| {
                pivon_api::projects::list_all_file_grants().unwrap_or_default()
            })
            .await;
            let _ = this.update(cx, |state, cx| {
                state.all_file_grants = grants;
                state.sync_active_file_grants();
                cx.notify();
            });
        })
        .detach();
    }

    pub fn revoke_file_grant(&mut self, grant_id: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let res = runtime::blocking(move || -> anyhow::Result<_> {
                pivon_api::projects::revoke_file_grant(&grant_id)?;
                let grants = pivon_api::projects::list_all_file_grants()?;
                Ok((grant_id, grants))
            })
            .await;
            let _ = this.update(cx, |state, cx| {
                match res {
                    Ok((revoked_id, grants)) => {
                        state.all_file_grants = grants;
                        state.sync_active_file_grants();
                        state
                            .draft_file_refs
                            .retain(|r| r.grant_id.as_deref() != Some(revoked_id.as_str()));
                        state.toast("File read grant revoked.", Tone::Neutral, cx);
                    }
                    Err(error) => state.error(format!("Could not revoke grant: {error:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn remove_draft_file_ref(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        self.draft_file_refs.retain(|r| r.path != path);
        cx.notify();
    }

    pub fn grant_files_to_project(
        &mut self,
        project_id: Option<String>,
        paths: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        for path in paths {
            if path.is_dir() {
                self.toast(
                    "Folders can be added via Projects (+) in the sidebar.",
                    Tone::Neutral,
                    cx,
                );
                continue;
            }
            let pid = project_id.clone();
            cx.spawn(async move |this, cx| {
                let res = runtime::blocking(move || {
                    pivon_api::projects::grant_or_reference_file(pid.as_deref(), &path)
                })
                .await;
                let _ = this.update(cx, |state, cx| match res {
                    Ok(file_ref) => {
                        state.refresh_file_grants(cx);
                        if file_ref.is_outside_project {
                            state.toast(
                                format!("Granted read-only access to {}.", file_ref.name),
                                Tone::Success,
                                cx,
                            );
                        } else {
                            state.toast(
                                format!("{} is already inside this project folder.", file_ref.name),
                                Tone::Neutral,
                                cx,
                            );
                        }
                    }
                    Err(error) => state.error(format!("{error:#}"), cx),
                });
            })
            .detach();
        }
    }

    fn display_session(&mut self, session_id: String, cx: &mut Context<Self>) -> u64 {
        self.selection_generation += 1;
        self.active_project_id = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .and_then(|s| s.project_id.clone());
        self.sync_active_file_grants();
        if let Some(held) = self.held_drafts.remove(&session_id) {
            self.restore_pins(&held.attachments, &held.file_refs);
            self.pending_held_text
                .insert(session_id.clone(), (held.stream_id, held.text));
        }
        self.active_session = session_id;
        self.records.clear();
        self.local_items.clear();
        self.rebuild_transcript();
        cx.notify();
        self.selection_generation
    }

    pub fn select_session(&mut self, session_id: String, cx: &mut Context<Self>) {
        let previous_session = self.active_session.clone();
        self.section = Section::Chat;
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
                        if !previous_session.is_empty()
                            && previous_session != session_id
                            && state.sessions.iter().any(|s| s.id == previous_session)
                        {
                            let restored = state.display_session(previous_session.clone(), cx);
                            state.load_messages(previous_session, restored, cx);
                        }
                        state.error(format!("Could not select session: {error:#}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub fn new_session(&mut self, cx: &mut Context<Self>) {
        let project_id = self.active_project_id.clone();
        self.new_session_in_project(project_id, cx);
    }

    pub fn new_session_in_project(&mut self, project_id: Option<String>, cx: &mut Context<Self>) {
        self.selection_generation += 1;
        let generation = self.selection_generation;
        self.section = Section::Chat;
        cx.spawn(async move |this, cx| {
            let created =
                runtime::blocking(move || serialized(move || chat::open_empty_session(project_id)))
                    .await;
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
                        let renamed_id = record.id.clone();
                        if let Some(slot) = state.sessions.iter_mut().find(|s| s.id == renamed_id) {
                            *slot = record;
                        }
                        if matches!(
                            &state.modal,
                            Some(Modal::RenameSession { session_id }) if session_id == &renamed_id
                        ) {
                            state.modal = None;
                        }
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
                        state.retained_local_items.remove(&deletion.deleted_session_id);
                        state.held_drafts.remove(&deletion.deleted_session_id);
                        state.pending_held_text.remove(&deletion.deleted_session_id);
                        state
                            .pending_accepted_clear
                            .remove(&deletion.deleted_session_id);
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
        if self
            .streams
            .get(&self.active_session)
            .is_some_and(|s| s.generating)
        {
            self.toast(
                "Wait for the current answer to finish before branching.",
                Tone::Caution,
                cx,
            );
            return;
        }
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

    /// Explicit persistence acceptance: only the api's UserMessageRecorded
    /// (emitted after the user turn is stored and mark_sent drops the
    /// pins) accepts a sent draft. Token/thought/tool receipt never does.
    fn turn_accepted(event: &StreamEvent) -> bool {
        matches!(event, StreamEvent::UserMessageRecorded { .. })
    }

    /// Plan restoring an in-flight draft after a pre-persistence failure.
    /// The submission owned the pins throughout the flight (chips were
    /// drained from the composer at submit, so they could not be removed
    /// mid-flight) and no pin was dropped, so restored chips simply take
    /// ownership back. An attachment already back in the draft was
    /// re-added during the flight and carries its own import pin; the
    /// in-flight pin is then redundant and must be released exactly once.
    fn inflight_restore_plan(
        draft_attachments: &[MessageAttachment],
        draft_file_refs: &[pivon_api::projects::DraftFileReference],
        sent_attachments: &[MessageAttachment],
        sent_file_refs: &[pivon_api::projects::DraftFileReference],
    ) -> (
        Vec<MessageAttachment>,
        Vec<String>,
        Vec<pivon_api::projects::DraftFileReference>,
    ) {
        let mut attachments = Vec::new();
        let mut redundant_pins = Vec::new();
        for attachment in sent_attachments {
            if draft_attachments.iter().any(|a| a.id == attachment.id) {
                redundant_pins.push(attachment.id.clone());
            } else {
                attachments.push(attachment.clone());
            }
        }
        let file_refs = sent_file_refs
            .iter()
            .filter(|f| !draft_file_refs.iter().any(|r| r.path == f.path))
            .cloned()
            .collect();
        (attachments, redundant_pins, file_refs)
    }

    /// Hand in-flight pins back to the draft (see inflight_restore_plan).
    fn restore_pins(
        &mut self,
        sent_attachments: &[MessageAttachment],
        sent_file_refs: &[pivon_api::projects::DraftFileReference],
    ) {
        let (attachments, redundant_pins, file_refs) = Self::inflight_restore_plan(
            &self.draft_attachments,
            &self.draft_file_refs,
            sent_attachments,
            sent_file_refs,
        );
        self.draft_attachments.extend(attachments);
        self.draft_file_refs.extend(file_refs);
        if !redundant_pins.is_empty() {
            runtime::handle()
                .spawn_blocking(move || pivon_api::attachments::release_drafts(&redundant_pins));
        }
    }

    /// Take the in-flight draft only for its own (session, stream) pair.
    /// Taking consumes it, so restoration happens at most once.
    fn take_inflight_draft(
        slot: &mut Option<InflightDraft>,
        session_id: &str,
        stream_id: u64,
    ) -> Option<InflightDraft> {
        let taken = slot.take()?;
        (taken.session_id == session_id && taken.stream_id == stream_id).then_some(taken)
    }

    /// Acceptance settlement: release the deferred untitled rename, if any.
    fn settle_accepted_inflight(
        slot: &mut Option<InflightDraft>,
        session_id: &str,
        stream_id: u64,
    ) -> Option<String> {
        Self::take_inflight_draft(slot, session_id, stream_id)
            .and_then(|draft| draft.pending_title)
    }

    /// A held text may replace the composer content of its origin session
    /// only when that content is empty or still the submitted text;
    /// later edits there always win.
    pub(crate) fn held_text_should_apply(current: &str, held_text: &str) -> bool {
        current.is_empty() || current == held_text
    }

    /// Drop retained items the loaded records already carry (same role and
    /// content); keep partials records do not have, without verifying them.
    fn retained_items_to_keep(
        records: &[MessageRecord],
        retained: Vec<TranscriptItem>,
    ) -> Vec<TranscriptItem> {
        fn carries(records: &[MessageRecord], role: &str, content: &str) -> bool {
            records.iter().any(|record| {
                record.role == role
                    && record.content.as_deref().unwrap_or("").trim() == content.trim()
            })
        }
        retained
            .into_iter()
            .filter(|item| match item {
                TranscriptItem::User { content, .. } => !carries(records, "user", content),
                TranscriptItem::Assistant { content, .. } => {
                    !carries(records, "assistant", content)
                }
                _ => true,
            })
            .collect()
    }

    /// Acceptance (UserMessageRecorded only): the deferred rename spawns
    /// now, and the composer clears the submitted text once if unedited.
    fn on_turn_accepted(
        &mut self,
        session_id: &str,
        stream_id: u64,
        submitted_text: &str,
        cx: &mut Context<Self>,
    ) {
        let title =
            Self::settle_accepted_inflight(&mut self.inflight_draft, session_id, stream_id);
        self.pending_accepted_clear.insert(
            session_id.to_string(),
            (stream_id, submitted_text.to_string()),
        );
        if let Some(title) = title {
            self.rename_session(session_id.to_string(), title, cx);
        }
    }

    /// Pre-persistence failure: restore text and pins once, to the origin
    /// session. When that session is not displayed, park the draft as held
    /// instead of merging it into the displayed session's draft.
    fn restore_inflight_draft(
        &mut self,
        session_id: &str,
        stream_id: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) =
            Self::take_inflight_draft(&mut self.inflight_draft, session_id, stream_id)
        else {
            return;
        };
        if session_id == self.active_session {
            self.restore_pins(&slot.attachments, &slot.file_refs);
        } else {
            self.held_drafts.insert(
                session_id.to_string(),
                HeldDraft {
                    stream_id: slot.stream_id,
                    text: slot.text,
                    attachments: slot.attachments,
                    file_refs: slot.file_refs,
                },
            );
        }
        cx.notify();
    }

    /// Send a prompt in the displayed session. Returns false (keeping the
    /// draft) when it cannot be sent.
    pub fn submit(&mut self, prompt: String, cx: &mut Context<Self>) -> bool {
        self.submit_draft(prompt, false, cx)
    }

    pub fn submit_draft(
        &mut self,
        prompt: String,
        answer_only: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if answer_only && !self.draft_file_refs.is_empty() {
            self.toast("Use Send to read referenced files.", Tone::Caution, cx);
            return false;
        }
        let submitted_text = prompt.clone();
        let mut prompt = prompt.trim().to_string();
        let attachments = self.draft_attachments.clone();
        let file_refs = self.draft_file_refs.clone();
        if prompt.is_empty() && attachments.is_empty() && file_refs.is_empty() {
            return false;
        }
        if self.setup_status.as_ref().is_some_and(|setup| {
            setup.engine_kind.is_managed()
                && (setup.inference_runtime.installed == Some(false)
                    || setup.inference_model.installed == Some(false))
        }) {
            self.pending_settings_setup = true;
            self.open_settings(cx);
            return false;
        }
        if prompt.is_empty() && !file_refs.is_empty() {
            prompt = "Please inspect the referenced file(s).".to_string();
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
        if !attachments.is_empty() {
            // Reject an over-context draft while it is still pinned as ours;
            // once the chat runs, its fit check could lose it.
            let config =
                pivon_api::desktop::effective_config(&ChatOptions::from_config(&self.config));
            let counter = pivon_core::TokenCounter::new(&config.server_host, config.server_port);
            let fixed = counter.estimate_text(&config.submission_prompt(answer_only))
                + config.effective_max_tokens();
            if let Err(error) = pivon_api::attachments::check_fits(
                &config,
                &attachments,
                counter.estimate_text(&prompt) + 8,
                fixed,
            ) {
                self.error(format!("{error:#}"), cx);
                return false;
            }
        }
        let session_id = self.active_session.clone();
        let untitled = self
            .sessions
            .iter()
            .any(|s| s.id == session_id && chat::is_untitled(&s.title));
        // Deferred until UserMessageRecorded acceptance: a
        // pre-persistence rejection must not rename the session for a
        // message that was never sent.
        let pending_title = if untitled {
            let title_source = if prompt == "Please inspect the referenced file(s)." {
                file_refs
                    .first()
                    .map(|f| f.name.as_str())
                    .unwrap_or(prompt.as_str())
            } else {
                prompt.as_str()
            };
            chat::title_from_message(title_source)
        } else {
            None
        };
        let stream_id = chat::allocate_stream_id();
        let options = ChatOptions {
            answer_only,
            ..ChatOptions::from_config(&self.config)
        };
        self.terminal_status.remove(&session_id);
        // Below, the draft transfers to this submission as sole pin owner
        // until the api signals persistence (UserMessageRecorded); an early
        // failure hands it back instead of losing it.
        self.unreadable_warned = false;
        let referenced_paths: Vec<std::path::PathBuf> =
            file_refs.iter().map(|f| f.path.clone()).collect();
        let mut preview = transcript::with_attachment_names(&prompt, &attachments);
        if !file_refs.is_empty() {
            let names: Vec<&str> = file_refs.iter().map(|f| f.name.as_str()).collect();
            if preview.is_empty() {
                preview = format!("[Files: {}]", names.join(", "));
            } else {
                preview = format!("{}\n[Files: {}]", preview, names.join(", "));
            }
        }
        let sent_attachments = attachments.clone();
        let sent_file_refs = file_refs.clone();
        // Single-owner transfer: chips leave the composer now, so they
        // cannot be removed (releasing the only pin) while the send is in
        // flight, and a pre-persistence failure can restore them safely —
        // their pins were never dropped. Acceptance (persistence) simply
        // keeps them out; mark_sent in the api drops the pins.
        let sent_ids: Vec<&str> = sent_attachments.iter().map(|a| a.id.as_str()).collect();
        self.draft_attachments
            .retain(|a| !sent_ids.contains(&a.id.as_str()));
        let sent_paths: Vec<&std::path::PathBuf> = sent_file_refs.iter().map(|f| &f.path).collect();
        self.draft_file_refs
            .retain(|f| !sent_paths.contains(&&f.path));
        self.inflight_draft = Some(InflightDraft {
            session_id: session_id.clone(),
            stream_id,
            text: submitted_text.clone(),
            attachments: sent_attachments.clone(),
            file_refs: sent_file_refs.clone(),
            pending_title,
        });
        self.streams.insert(
            session_id.clone(),
            SessionStream::new(stream_id, preview, !self.config.disable_thinking),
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
                    referenced_paths,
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
            let mut accepted = false;
            while let Some(message) = rx.next().await {
                let just_accepted =
                    matches!(&message, StreamMsg::Event(event) if Self::turn_accepted(event));
                accepted |= just_accepted;
                // The API's guard emits a generic stream error before the
                // rejected call returns its actionable error, e.g. a fit failure.
                if !accepted && matches!(&message, StreamMsg::Event(StreamEvent::Error { .. })) {
                    continue;
                }
                let alive = this.update(cx, |state, cx| {
                    if just_accepted
                        && state
                            .streams
                            .get(&session_id)
                            .is_some_and(|s| s.stream_id == stream_id)
                    {
                        state.on_turn_accepted(&session_id, stream_id, &submitted_text, cx);
                    }
                    let Some(stream) = state.streams.get_mut(&session_id) else {
                        return true;
                    };
                    if stream.stream_id != stream_id {
                        return true;
                    }
                    let completed =
                        matches!(&message, StreamMsg::Event(StreamEvent::Completed { .. }));
                    let terminal = match message {
                        StreamMsg::Event(event) => stream.apply(event),
                        StreamMsg::Done(result) => {
                            stream.closed_early(result.err());
                            true
                        }
                    };
                    if terminal {
                        if !accepted {
                            state.restore_inflight_draft(&session_id, stream_id, cx);
                        }
                        state.commit_stream(&session_id, completed, cx);
                    }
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
                    if !accepted {
                        // Channel closed before any outcome: the turn was
                        // never accepted, so hand the draft back once.
                        state.restore_inflight_draft(&session_id, stream_id, cx);
                    }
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
        // A completion landing after its turn was deleted (a reload raced
        // the stream) must not resurrect the answer or its cached thought.
        let response_scrubbed = self.active_session == session_id
            && Self::scrubbed_answer_texts(&self.records).contains(response.as_str());
        if !thought.is_empty() && !response.is_empty() && !response_scrubbed {
            self.thoughts.push((response.clone(), thought.clone()));
            if self.thoughts.len() > 64 {
                self.thoughts.remove(0);
            }
        }
        if stream.context.is_some() && self.active_session == session_id {
            self.context = stream.context.clone();
        }
        if stream
            .tools
            .iter()
            .any(|t| matches!(t.name.as_str(), "schedule_task" | "cancel_scheduled_task"))
        {
            self.schedule_revision = self.schedule_revision.wrapping_add(1);
        }
        if stream.tools.iter().any(|t| t.name == "file_batch") {
            self.refresh_interrupted_batch(cx);
        }
        let assistant = if response.is_empty() || response_scrubbed {
            None
        } else {
            Some(TranscriptItem::Assistant {
                id: String::new(),
                content: response,
                thought: (!thought.is_empty()).then_some(thought),
                sources: stream.sources(),
                scrubbed: false,
            })
        };
        if self.active_session == session_id {
            self.local_items.push(TranscriptItem::User {
                id: String::new(),
                content: stream.prompt.clone(),
                scrubbed: false,
            });
            if let Some(item) = assistant {
                self.local_items.push(item);
            }
            self.rebuild_transcript();
            if completed {
                let generation = self.selection_generation;
                self.load_messages(session_id.to_string(), generation, cx);
                if self.config.conversation_memory_learning_enabled {
                    self.watch_memory_suggestions(session_id.to_string(), cx);
                }
            }
        } else if !completed {
            // Cancelled/errored (or rejected) while another session was
            // displayed: keep the partial answer for switch-back without
            // recording it as a completed turn. Only the assistant part
            // is retained; the user turn reloads from records, so keeping
            // it here would show it twice.
            if let Some(item) = assistant {
                self.retained_local_items
                    .entry(session_id.to_string())
                    .or_default()
                    .push(item);
            }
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
                    let scrubbed_ids: HashSet<String> = state
                        .records
                        .iter()
                        .filter(|record| record.scrubbed)
                        .map(|record| record.id.clone())
                        .collect();
                    let fresh: Vec<MemoryRecord> = candidates
                        .into_iter()
                        .filter(|record| !known.contains(&record.id))
                        .filter(|record| {
                            record
                                .source_message_id
                                .as_deref()
                                .map_or(true, |source| !scrubbed_ids.contains(source))
                        })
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

    /// The (session, request) pair every surface presents first when more
    /// than one stream is waiting: oldest stream first, then session and
    /// request IDs as a deterministic tie-break. HashMap iteration order
    /// must never decide which approval a strip or the island opens.
    pub(crate) fn pending_approval_target(
        streams: &HashMap<String, SessionStream>,
    ) -> Option<(String, String)> {
        let mut candidates: Vec<(u64, String, String)> = streams
            .iter()
            .filter_map(|(session_id, stream)| {
                let approval = stream.approval.as_ref()?;
                if stream.terminal || approval.request_id.trim().is_empty() {
                    return None;
                }
                Some((
                    stream.stream_id,
                    session_id.clone(),
                    approval.request_id.clone(),
                ))
            })
            .collect();
        candidates.sort();
        candidates
            .into_iter()
            .next()
            .map(|(_, session_id, request_id)| (session_id, request_id))
    }

    /// Whether an approval arriving in this mode may navigate to its session.
    /// Only the floating island surfaces open for an approval; Settings and
    /// Docked keep the user's place and show the request in their own strip.
    pub(crate) fn approval_arrival_selects_session(mode: Mode) -> bool {
        matches!(mode, Mode::InputBar | Mode::Working)
    }

    /// Validate a displayed (session, request) pair at click time and mark
    /// it resolving, returning the stream ID the async completion must
    /// still match. Stale, terminal, already-decided and duplicate clicks
    /// (including a request replaced by a newer one) are refused.
    pub(crate) fn begin_approval_resolution(
        streams: &mut HashMap<String, SessionStream>,
        session_id: &str,
        request_id: &str,
    ) -> Option<u64> {
        if request_id.trim().is_empty() {
            return None;
        }
        let stream = streams.get_mut(session_id)?;
        if stream.terminal
            || stream.resolving_approval
            || stream.approval_decision.is_some()
            || stream
                .approval
                .as_ref()
                .map(|a| a.request_id.as_str())
                != Some(request_id)
        {
            return None;
        }
        stream.resolving_approval = true;
        stream.approval_error = None;
        Some(stream.stream_id)
    }

    /// Apply the backend verdict only if the same (session, stream,
    /// request) is still the live pending approval. A replaced or finished
    /// request's late completion leaves the current request untouched.
    pub(crate) fn complete_approval_resolution(
        streams: &mut HashMap<String, SessionStream>,
        session_id: &str,
        stream_id: u64,
        request_id: &str,
        approved: bool,
        error: Option<String>,
    ) -> bool {
        let Some(stream) = streams.get_mut(session_id) else {
            return false;
        };
        if stream.stream_id != stream_id
            || stream.approval.as_ref().map(|a| a.request_id.as_str()) != Some(request_id)
        {
            return false;
        }
        stream.resolving_approval = false;
        match error {
            None => {
                stream.approval_decision = Some(approved);
                stream.approval_error = None;
            }
            Some(error) => stream.approval_error = Some(error),
        }
        true
    }

    /// Resolve the approval the caller displayed, identified by the exact
    /// (session, request) pair captured when that card/strip was rendered.
    /// Never reads the active session: answering B must not require (or
    /// cause) navigating away from A, and a stale pair decides nothing.
    pub fn resolve_approval(
        &mut self,
        session_id: String,
        request_id: String,
        approved: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(stream_id) =
            Self::begin_approval_resolution(&mut self.streams, &session_id, &request_id)
        else {
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking({
                let request_id = request_id.clone();
                move || chat::approve_tool(request_id, approved)
            })
            .await;
            let _ = this.update(cx, |state, cx| {
                let applied = Self::complete_approval_resolution(
                    &mut state.streams,
                    &session_id,
                    stream_id,
                    &request_id,
                    approved,
                    result.err().map(|error| format!("{error:#}")),
                );
                if applied {
                    cx.notify();
                }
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

    /// Save the full settings form. Rebinds the summon shortcut when it changed,
    /// and loads a newly selected llama.cpp/Bonsai model so the save applies.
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
            let previous = pivon_api::settings::get_config();
            let hotkey = candidate.hotkey_summon.clone();
            let model_changed = candidate.model_file != previous.model_file
                || candidate.model_path != previous.model_path;
            let reload_with = candidate.clone();
            let result = runtime::run(desktop::save_settings(candidate)).await;
            let reload =
                if result.is_ok() && model_changed && reload_with.engine.kind.is_llama_server() {
                    Some(
                        runtime::run(async move {
                            desktop::switch_model(&previous, &reload_with).await
                        })
                        .await,
                    )
                } else {
                    None
                };
            let reload_error = match &reload {
                Some(Err(error)) => Some(format!("{error:#}")),
                _ => None,
            };
            this.update(cx, |state, cx| {
                state.config = pivon_api::settings::get_config();
                state.refresh_setup_status(cx);
                state.refresh_active_loop_head(cx);
                if let Ok(effects) = &result {
                    if effects.summon_hotkey_changed {
                        cx.emit(AppEvent::RebindSummon(hotkey));
                    }
                }
                if let Some(error) = &reload_error {
                    state.error(
                        format!("Settings saved, but the new model did not load: {error}"),
                        cx,
                    );
                }
                cx.notify();
            })?;
            match reload {
                Some(Err(error)) => Err(error),
                _ => result.map(|_| ()),
            }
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

    /// Re-read whether the active model + engine has a verified curated Loop Head attached.
    pub fn refresh_active_loop_head(&mut self, cx: &mut Context<Self>) {
        let config = self.config.clone();
        cx.spawn(async move |this, cx| {
            let chip =
                runtime::blocking(move || pivon_api::loop_heads::active_loop_head_chip(&config))
                    .await;
            let _ = this.update(cx, |state, cx| {
                if state.active_loop_head != chip {
                    state.active_loop_head = chip;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Cycle the active model's Loop Head depth (`Off -> 2× -> 4× -> Off`) and
    /// transparently restart the managed server when toggling `Off` <-> active.
    pub fn cycle_loop_depth(&mut self, cx: &mut Context<Self>) {
        let Some(chip) = self.active_loop_head.clone() else {
            return;
        };
        if self.streams.values().any(|s| !s.terminal) {
            self.error("Change Loop depth after the current answer finishes.", cx);
            return;
        }
        let next = chip.depth.cycle(chip.max_loops);
        let model_file = self.config.model_file.clone();
        let mut selection = self.config.loop_head_config();
        selection.depth = next;
        self.config.set_loop_head_config(&model_file, selection);
        if let Some(active) = self.active_loop_head.as_mut() {
            active.depth = next;
            active.label = format!("Loop: {}", next.label(active.max_loops));
        }
        cx.notify();
        let previous = self.quick_save.take();
        self.quick_save = Some(cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let result = runtime::run(async move {
                pivon_api::loop_heads::set_model_loop_depth(&model_file, next).await
            })
            .await;
            let status = runtime::run(desktop::status_overview()).await;
            let _ = this.update(cx, |state, cx| {
                state.status = status;
                match result {
                    Ok(saved) => state.config = saved,
                    Err(error) => {
                        state.config = pivon_api::settings::get_config();
                        state.error(format!("Could not update Loop Head depth: {error:#}"), cx);
                    }
                }
                state.refresh_active_loop_head(cx);
                cx.notify();
            });
        }));
    }

    /// Store picked or dropped files and add them to the draft:
    /// - Model-native media -> multimodal attachment store
    /// - All other files -> durable per-file read grant + lightweight path reference chip
    pub fn attach_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        const ALL_MEDIA_EXTS: &[&str] = &[
            "png", "jpg", "jpeg", "gif", "webp", "wav", "mp3", "flac", "ogg", "m4a", "mp4", "mov",
            "webm",
        ];
        let allowed_extensions = pivon_api::attachments::picker_extensions(self.input_modalities);
        let project_id = self.active_project_id.clone();
        for path in paths {
            if path.is_dir() {
                self.toast(
                    "Folders can be added via Projects (+) in the sidebar.",
                    Tone::Neutral,
                    cx,
                );
                continue;
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase());
            let is_media = ext.as_deref().is_some_and(|e| ALL_MEDIA_EXTS.contains(&e));
            if is_media {
                if !allowed_extensions.is_empty()
                    && ext
                        .as_deref()
                        .is_some_and(|e| allowed_extensions.contains(&e))
                {
                    let job = runtime::blocking(move || pivon_api::attachments::import_file(&path));
                    self.add_attachment(job, cx);
                } else {
                    let accepted = self.input_modalities.describe();
                    let msg = if accepted.is_empty() {
                        "This model reads text only. Choose a multimodal model to attach images or audio.".to_string()
                    } else {
                        format!("This model can't read that media type; it reads {accepted}.")
                    };
                    self.toast(msg, Tone::Caution, cx);
                }
                continue;
            }

            let pid = project_id.clone();
            cx.spawn(async move |this, cx| {
                let res = runtime::blocking(move || {
                    let file_ref =
                        pivon_api::projects::grant_or_reference_file(pid.as_deref(), &path)?;
                    let office_enabled = if file_ref.is_office_doc {
                        pivon_api::projects::is_office_mcp_enabled()
                    } else {
                        true
                    };
                    Ok::<_, anyhow::Error>((file_ref, office_enabled))
                })
                .await;
                let _ = this.update(cx, |state, cx| match res {
                    Ok((file_ref, office_enabled)) => {
                        if !state.draft_file_refs.iter().any(|r| r.path == file_ref.path) {
                            let name = file_ref.name.clone();
                            let outside = file_ref.is_outside_project;
                            let is_office = file_ref.is_office_doc;
                            state.draft_file_refs.push(file_ref);
                            if outside {
                                state.refresh_file_grants(cx);
                            }
                            if is_office && !office_enabled {
                                state.toast(
                                    format!(
                                        "Granted read access to {name}. Enable Office Documents in Settings → Extensions to parse Office/PDF files."
                                    ),
                                    Tone::Caution,
                                    cx,
                                );
                            } else if outside {
                                state.toast(
                                    format!("Granted read-only access to {name}."),
                                    Tone::Neutral,
                                    cx,
                                );
                            }
                            cx.notify();
                        }
                    }
                    Err(error) => state.error(format!("{error:#}"), cx),
                });
            })
            .detach();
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
                state.refresh_setup_status(cx);
                state.refresh_active_loop_head(cx);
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

    /// Re-read sessions after stored history changed underneath (wipe, or
    /// background changes). Starts a fresh conversation when the displayed one is gone.
    pub fn reload_sessions(&mut self, cx: &mut Context<Self>) {
        let active = self.active_session.clone();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(move || {
                serialized(|| -> anyhow::Result<_> {
                    let mut sessions = chat::list_sessions()?;
                    let mut next = active.clone();
                    if !sessions.iter().any(|s| s.id == active) {
                        let created =
                            chat::create_session(Some(chat::UNTITLED_SESSION.into()), None)?;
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
        // Dismiss the quit modal and hide, but leave the mode untouched:
        // in Settings the root keeps its SettingsView (and its unsaved
        // draft) while hidden, so reopening resumes the draft. Explicit
        // Cancel/Save still close Settings and discard/apply as before.
        self.modal = None;
        cx.notify();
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

    // -- M4 provenance & handoff brief --------------------------------------

    /// Parse `pivon://history/<session_id>/<message_id>` provenance URLs.
    pub fn parse_history_provenance_url(url: &str) -> Option<(String, String)> {
        let rest = url.strip_prefix("pivon://history/")?;
        let (sid, mid) = rest.split_once('/')?;
        if sid.is_empty() || mid.is_empty() {
            return None;
        }
        Some((sid.to_string(), mid.to_string()))
    }

    pub fn open_provenance(
        &mut self,
        source: pivon_memory::SourceEvidence,
        cx: &mut Context<Self>,
    ) {
        let parsed = Self::parse_history_provenance_url(&source.url);
        let (session_id, message_id) = match &parsed {
            Some((s, m)) => (Some(s.clone()), Some(m.clone())),
            None => (None, None),
        };
        let loading = parsed.is_some();
        self.modal = Some(Modal::ProvenanceDetail {
            title: source.title.clone(),
            url: source.url.clone(),
            snippet: source.snippet.clone(),
            session_id: session_id.clone(),
            message_id: message_id.clone(),
            detail: None,
            loading,
            error: None,
        });
        cx.notify();

        if let Some((sid, mid)) = parsed {
            cx.spawn(async move |this, cx| {
                let result =
                    runtime::blocking(move || pivon_api::get_message_provenance(sid, mid)).await;
                let _ = this.update(cx, |state, cx| {
                    if let Some(Modal::ProvenanceDetail {
                        detail,
                        loading,
                        error,
                        ..
                    }) = state.modal.as_mut()
                    {
                        *loading = false;
                        match result {
                            Ok(found) => *detail = found,
                            Err(e) => {
                                *error = Some(format!("Could not load turn provenance: {e:#}"))
                            }
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub fn save_provenance_to_scope(
        &mut self,
        text: String,
        scope: pivon_memory::MemoryScope,
        source_session_id: Option<String>,
        source_message_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let scope_label = match &scope {
            pivon_memory::MemoryScope::Session { .. } => "Session",
            pivon_memory::MemoryScope::Project { .. } => "Project",
            pivon_memory::MemoryScope::Global => "Global",
        };
        let key: String = text
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == ' ')
            .take(36)
            .collect::<String>()
            .trim()
            .replace(' ', "_")
            .to_lowercase();
        let key = if key.is_empty() {
            "recalled_fact".to_string()
        } else {
            key
        };
        let new_mem = pivon_memory::NewMemory {
            scope,
            key,
            text,
            provenance: pivon_memory::MemoryProvenance::ExplicitUser,
            source_session_id,
            source_message_id,
        };
        cx.spawn(async move |this, cx| {
            let res = runtime::blocking(move || pivon_api::remember_memory(new_mem)).await;
            let _ = this.update(cx, |state, cx| match res {
                Ok(_) => state.toast(format!("Saved to {scope_label} memory."), Tone::Success, cx),
                Err(e) => state.error(format!("Could not save memory: {e:#}"), cx),
            });
        })
        .detach();
    }

    /// Drop every in-memory copy of a just-deleted turn: its cached thought
    /// (keyed by answer text), local and retained rendered items carrying
    /// its text, paired tool texts, and memory suggestions sourced from it
    /// or its paired tools. Records refresh via the reload that follows a
    /// successful delete; this runs before that reload so the text is gone
    /// from view state even if the reload is still in flight. On failure
    /// nothing here runs and the user's view is preserved.
    fn drop_deleted_message_caches(&mut self, message_id: &str) {
        let mut affected_ids: HashSet<String> = HashSet::from([message_id.to_string()]);
        let mut affected_texts: BTreeSet<String> = BTreeSet::new();
        let mut target_session: Option<String> = None;
        if let Some(target_idx) = self.records.iter().position(|r| r.id == message_id) {
            let target = self.records[target_idx].clone();
            target_session = Some(target.session_id.clone());
            if let Some(content) = target
                .content
                .as_deref()
                .map(str::trim)
                .filter(|content| !content.is_empty())
            {
                affected_texts.insert(content.to_string());
            }
            if target.role == "assistant" {
                let call_ids: HashSet<String> = target
                    .tool_calls_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                    .and_then(|value| value.as_array().cloned())
                    .map(|calls| {
                        calls
                            .iter()
                            .filter_map(|call| {
                                call.get("id").and_then(|id| id.as_str()).map(str::to_string)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !call_ids.is_empty() {
                    for record in &self.records {
                        if record.role == "tool"
                            && record
                                .tool_call_id
                                .as_ref()
                                .is_some_and(|id| call_ids.contains(id))
                        {
                            affected_ids.insert(record.id.clone());
                            if let Some(content) = record
                                .content
                                .as_deref()
                                .map(str::trim)
                                .filter(|content| !content.is_empty())
                            {
                                affected_texts.insert(content.to_string());
                            }
                        }
                    }
                }
            }
        }
        if !affected_texts.is_empty() {
            self.thoughts
                .retain(|(answer, _)| !affected_texts.contains(answer.trim()));
            self.local_items
                .retain(|item| !Self::local_item_is_scrubbed(item, &affected_texts));
            if let Some(session_id) = &target_session {
                if let Some(items) = self.retained_local_items.get_mut(session_id) {
                    items.retain(|item| !Self::local_item_is_scrubbed(item, &affected_texts));
                }
            }
        }
        self.memory_suggestions.retain(|record| {
            record
                .source_message_id
                .as_deref()
                .map_or(true, |source| !affected_ids.contains(source))
        });
    }

    pub fn confirm_forget_provenance(&mut self, message_id: String, cx: &mut Context<Self>) {
        if let Some(Modal::ForgetProvenance { busy, error, .. }) = self.modal.as_mut() {
            if *busy {
                return;
            }
            *busy = true;
            *error = None;
            cx.notify();
        }
        // Refuse deletion of the turn still generating: its late completion
        // (stream commit, cached thought, in-flight reasoning) could
        // otherwise restore the deleted text after the delete lands.
        if Self::message_turn_is_active(&self.records, &self.streams, &message_id) {
            if let Some(Modal::ForgetProvenance { busy, error, .. }) = self.modal.as_mut() {
                *busy = false;
                *error = Some(
                    "This turn is still generating. Wait for it to finish before deleting it."
                        .to_string(),
                );
            }
            cx.notify();
            return;
        }
        let deleted_id = message_id.clone();
        let active_sid = self.active_session.clone();
        cx.spawn(async move |this, cx| {
            let res = runtime::blocking(move || pivon_api::forget_message(message_id)).await;
            let _ = this.update(cx, |state, cx| match res {
                Ok(true) => {
                    state.drop_deleted_message_caches(&deleted_id);
                    state.modal = None;
                    state.highlighted_message_id = None;
                    state.toast(
                        "Permanently deleted turn and linked memory.",
                        Tone::Success,
                        cx,
                    );
                    if !active_sid.is_empty() {
                        state.select_session(active_sid, cx);
                    }
                }
                Ok(false) => {
                    state.modal = None;
                    state.toast("Turn was already removed.", Tone::Neutral, cx);
                }
                Err(e) => {
                    if let Some(Modal::ForgetProvenance { busy, error, .. }) = state.modal.as_mut()
                    {
                        *busy = false;
                        *error = Some(format!("Forget failed: {e:#}"));
                    }
                }
            });
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    pub fn open_handoff_brief(&mut self, cx: &mut Context<Self>) {
        let sid = if self.active_session.is_empty() {
            None
        } else {
            Some(self.active_session.clone())
        };
        self.modal = Some(Modal::HandoffBrief {
            draft: None,
            loading: true,
            exporting: false,
            error: None,
            revision: 0,
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = runtime::blocking(move || pivon_api::build_handoff_brief(sid)).await;
            let _ = this.update(cx, |state, cx| {
                if let Some(Modal::HandoffBrief {
                    draft,
                    loading,
                    error,
                    revision,
                    ..
                }) = state.modal.as_mut()
                {
                    *loading = false;
                    match res {
                        Ok(built) => {
                            *draft = Some(built);
                            *revision = revision.saturating_add(1);
                        }
                        Err(e) => *error = Some(format!("Could not build Handoff Brief: {e:#}")),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn toggle_handoff_excerpt(
        &mut self,
        excerpt_id: &str,
        current_markdown: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(Modal::HandoffBrief {
            draft: Some(draft),
            revision,
            ..
        }) = self.modal.as_mut()
        {
            pivon_api::capture_handoff_excerpt_edits(current_markdown, draft);
            if let Some(ex) = draft.excerpts.iter_mut().find(|e| e.id == excerpt_id) {
                ex.selected = !ex.selected;
                *revision = revision.saturating_add(1);
                cx.notify();
            }
        }
    }

    pub fn export_handoff_brief(
        &mut self,
        title: String,
        markdown: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(Modal::HandoffBrief {
            exporting, error, ..
        }) = self.modal.as_mut()
        {
            if *exporting {
                return;
            }
            *exporting = true;
            *error = None;
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            let res = runtime::blocking(move || {
                pivon_api::export_handoff_brief_to_desktop(&title, &markdown)
            })
            .await;
            let _ = this.update(cx, |state, cx| {
                if let Some(Modal::HandoffBrief {
                    exporting, error, ..
                }) = state.modal.as_mut()
                {
                    *exporting = false;
                    if let Err(e) = &res {
                        *error = Some(format!("Export failed: {e:#}"));
                    }
                }
                if let Ok(path) = res {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.display().to_string());
                    state.toast(format!("Exported to Desktop: {name}"), Tone::Success, cx);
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
        if source.is_empty() {
            return;
        }
        let label = source.clone();
        self.toast(format!("Installing {label}…"), Tone::Neutral, cx);
        self.run_skill_install(source.clone(), label, cx, async move {
            desktop::install_skill(&source, None, None)
                .await
                .map(|_| ())
        });
    }

    pub fn install_skill(&mut self, skill: SkillManifest, cx: &mut Context<Self>) {
        let key = Self::skill_key(&skill);
        let name = skill.name.clone();
        self.run_skill_install(key, name, cx, async move {
            desktop::install_catalog_skill(&skill).await.map(|_| ())
        });
    }

    fn run_skill_install<Fut>(
        &mut self,
        key: String,
        label: String,
        cx: &mut Context<Self>,
        work: Fut,
    ) where
        Fut: std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        if !self.skill_ops.insert(key.clone()) {
            return;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::run(work).await;
            let _ = this.update(cx, |state, cx| {
                state.skill_ops.remove(&key);
                match result {
                    Ok(()) => state.toast(format!("Installed {label}"), Tone::Success, cx),
                    Err(error) => state.error(format!("Could not install {label}: {error:#}"), cx),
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

#[cfg(test)]
mod draft_ownership_tests {
    use super::*;

    fn attachment(id: &str) -> MessageAttachment {
        MessageAttachment {
            id: id.to_string(),
            name: "x.png".to_string(),
            mime: "image/png".to_string(),
            kind: pivon_core::attachments::MediaKind::Image,
            bytes: 1,
            width: None,
            height: None,
            duration_ms: None,
        }
    }

    fn file_ref(path: &str) -> pivon_api::projects::DraftFileReference {
        pivon_api::projects::DraftFileReference {
            path: std::path::PathBuf::from(path),
            name: "f.txt".to_string(),
            grant_id: None,
            is_outside_project: false,
            is_office_doc: false,
        }
    }

    fn inflight_draft(
        session_id: &str,
        stream_id: u64,
        text: &str,
        title: Option<&str>,
    ) -> Option<InflightDraft> {
        Some(InflightDraft {
            session_id: session_id.to_string(),
            stream_id,
            text: text.to_string(),
            attachments: vec![attachment("a")],
            file_refs: vec![file_ref("/tmp/f.txt")],
            pending_title: title.map(|t| t.to_string()),
        })
    }

    fn record(role: &str, content: &str) -> MessageRecord {
        MessageRecord {
            id: "m1".into(),
            session_id: "session-a".into(),
            parent_message_id: None,
            role: role.into(),
            content: Some(content.into()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            token_count: 0,
            created_at: 0,
            scrubbed: false,
        }
    }

    #[test]
    fn rejection_restores_text_and_pins_to_origin_session_once() {
        let mut slot = inflight_draft("session-a", 7, "  hello a  ", None);
        // A session switch during flight cannot redirect restoration:
        // only the origin (session, stream) pair may take the draft.
        let mut foreign = inflight_draft("session-a", 7, "hello a", None);
        assert!(
            AppState::take_inflight_draft(&mut foreign, "session-b", 7).is_none(),
            "foreign session cannot take the draft"
        );
        let restored =
            AppState::take_inflight_draft(&mut slot, "session-a", 7).expect("origin takes it");
        assert_eq!(restored.text, "  hello a  ");
        assert_eq!(restored.attachments.len(), 1);
        assert_eq!(restored.file_refs.len(), 1);
        assert!(
            AppState::take_inflight_draft(&mut slot, "session-a", 7).is_none(),
            "restored exactly once"
        );
        // Pins hand back to the origin draft via the existing plan.
        let (push, redundant, refs) = AppState::inflight_restore_plan(
            &[],
            &[],
            &restored.attachments,
            &restored.file_refs,
        );
        assert_eq!(push.len(), 1);
        assert!(redundant.is_empty(), "in-flight pins transfer to the draft");
        assert_eq!(refs.len(), 1);
    }

    #[test]
    fn held_text_applies_to_origin_without_overwriting_later_edits() {
        assert!(AppState::held_text_should_apply("", "orig"));
        assert!(AppState::held_text_should_apply("orig", "orig"));
        assert!(
            !AppState::held_text_should_apply("later edits", "orig"),
            "later edits in the origin composer win"
        );
    }

    #[test]
    fn untitled_rename_released_only_on_acceptance() {
        let mut slot = inflight_draft("session-a", 7, "hi", Some("Hi title"));
        assert_eq!(
            AppState::settle_accepted_inflight(&mut slot, "session-a", 7).as_deref(),
            Some("Hi title")
        );
        assert!(
            AppState::settle_accepted_inflight(&mut slot, "session-a", 7).is_none(),
            "rename released at most once"
        );
        let mut wrong = inflight_draft("session-a", 7, "hi", Some("Hi title"));
        assert!(
            AppState::settle_accepted_inflight(&mut wrong, "session-b", 7).is_none(),
            "foreign session acceptance never renames"
        );
        // Rejection takes the slot without settling: no rename is spawned.
        let mut rejected = inflight_draft("session-a", 8, "hi", Some("Hi title"));
        let restored =
            AppState::take_inflight_draft(&mut rejected, "session-a", 8).expect("restored");
        assert_eq!(restored.text, "hi");
    }

    #[test]
    fn cancelled_partial_survives_switch_back_without_verified_completion() {
        let partial = TranscriptItem::Assistant {
            id: String::new(),
            content: "part".to_string(),
            thought: None,
            sources: vec![],
            scrubbed: false,
        };
        // Post-acceptance cancel: records carry the user turn only, so the
        // partial answer is kept for display on switch-back.
        let records = vec![record("user", "question")];
        let kept = AppState::retained_items_to_keep(&records, vec![partial.clone()]);
        assert_eq!(kept.len(), 1, "partial survives switch-back");
        // Verified completion already carries the same answer: no duplicate.
        let verified = vec![record("user", "question"), record("assistant", "part")];
        assert!(
            AppState::retained_items_to_keep(&verified, vec![partial]).is_empty(),
            "recorded completion is not duplicated"
        );
        // A retained user item the records already carry is dropped too.
        let retained_user = vec![TranscriptItem::User {
            id: String::new(),
            content: "question".to_string(),
            scrubbed: false,
        }];
        assert!(
            AppState::retained_items_to_keep(&records, retained_user).is_empty()
        );
    }

    #[test]
    fn keep_running_keeps_settings_mode_so_draft_survives_explicit_close_discards() {
        // Keep-running leaves the mode untouched, so a Settings session
        // stays in Settings and its draft is retained across hide/reopen.
        let mode_after_keep_running = Mode::Settings;
        assert!(AppState::settings_draft_retained(mode_after_keep_running));
        // Explicit close (Cancel/Save) returns to a non-Settings mode,
        // which is exactly when the root drops the Settings draft.
        assert!(!AppState::settings_draft_retained(Mode::InputBar));
        assert!(!AppState::settings_draft_retained(Mode::Working));
        assert!(!AppState::settings_draft_retained(Mode::Docked));
        assert!(AppState::settings_draft_retained(Mode::Settings));
    }

    #[test]
    fn token_receipt_is_not_acceptance() {
        assert!(!AppState::turn_accepted(&StreamEvent::Token {
            delta: "hi".to_string()
        }));
        assert!(!AppState::turn_accepted(&StreamEvent::ThoughtDelta {
            delta: "hm".to_string()
        }));
        assert!(!AppState::turn_accepted(&StreamEvent::Completed {
            full_content: String::new()
        }));
        assert!(AppState::turn_accepted(&StreamEvent::UserMessageRecorded {
            message_id: "m1".to_string()
        }));
    }

    #[test]
    fn restore_plan_hands_pins_back_without_repinning() {
        let sent = vec![attachment("a"), attachment("b")];
        let (push, redundant, _) = AppState::inflight_restore_plan(&[], &[], &sent, &[]);
        assert_eq!(push.len(), 2);
        assert!(redundant.is_empty(), "in-flight pins transfer to the draft");
    }

    #[test]
    fn restore_plan_releases_only_the_redundant_inflight_pin() {
        // Same file re-added during the flight: the draft chip carries its
        // own import pin, so the in-flight pin is redundant exactly once.
        let draft = vec![attachment("a")];
        let sent = vec![attachment("a"), attachment("b")];
        let sent_refs = vec![file_ref("/tmp/f.txt")];
        let (push, redundant, refs) =
            AppState::inflight_restore_plan(&draft, &[], &sent, &sent_refs);
        assert_eq!(
            push.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["b"]
        );
        assert_eq!(redundant, vec!["a".to_string()]);
        assert_eq!(refs.len(), 1);
        // A file-ref already drafted is not duplicated.
        let (_, redundant2, refs2) =
            AppState::inflight_restore_plan(&draft, &sent_refs, &sent, &sent_refs);
        assert!(refs2.is_empty());
        assert_eq!(redundant2, vec!["a".to_string()]);
    }

    #[test]
    fn approval_pair_targeting_two_session_fixture() {
        fn stream_with(stream_id: u64, request_id: Option<&str>) -> SessionStream {
            let mut stream = SessionStream::new(stream_id, "prompt".to_string(), false);
            if let Some(request_id) = request_id {
                stream.approval = Some(crate::state::stream::PendingApproval {
                    request_id: request_id.to_string(),
                    tool_name: "write_file".to_string(),
                    arguments: serde_json::Value::Null,
                });
            }
            stream
        }

        fn replace_request(
            streams: &mut HashMap<String, SessionStream>,
            session: &str,
            request_id: &str,
        ) {
            let stream = streams.get_mut(session).expect("fixture session");
            stream.approval = Some(crate::state::stream::PendingApproval {
                request_id: request_id.to_string(),
                tool_name: "write_file".to_string(),
                arguments: serde_json::Value::Null,
            });
            stream.resolving_approval = false;
            stream.approval_decision = None;
            stream.approval_error = None;
        }

        // A is displayed (its Settings draft sits behind Mode::Settings);
        // B is the only pending approval. Arrival in Settings/Docked must
        // not navigate, so A and its draft are never swapped away.
        let active_session = "session-a".to_string();
        let settings_draft = "unsaved edit".to_string();
        let mut streams: HashMap<String, SessionStream> = HashMap::new();
        streams.insert("session-a".to_string(), stream_with(1, None));
        streams.insert(
            "session-b".to_string(),
            stream_with(2, Some("req-b1")),
        );
        assert_eq!(
            AppState::pending_approval_target(&streams),
            Some(("session-b".to_string(), "req-b1".to_string()))
        );
        assert!(!AppState::approval_arrival_selects_session(Mode::Settings));
        assert!(!AppState::approval_arrival_selects_session(Mode::Docked));
        assert!(AppState::approval_arrival_selects_session(Mode::InputBar));
        assert!(AppState::approval_arrival_selects_session(Mode::Working));

        // Allow B through its displayed pair: B exactly once, A untouched,
        // and no navigation away from A.
        assert_eq!(
            AppState::begin_approval_resolution(&mut streams, "session-b", "req-b1"),
            Some(2)
        );
        assert_eq!(
            AppState::begin_approval_resolution(&mut streams, "session-b", "req-b1"),
            None,
            "duplicate click refused"
        );
        assert!(AppState::complete_approval_resolution(
            &mut streams,
            "session-b",
            2,
            "req-b1",
            true,
            None,
        ));
        assert_eq!(streams["session-b"].approval_decision, Some(true));
        assert!(!streams["session-b"].resolving_approval);
        assert_eq!(
            AppState::begin_approval_resolution(&mut streams, "session-b", "req-b1"),
            None,
            "resolved pair refused"
        );
        assert!(streams["session-a"].approval.is_none());
        assert_eq!(streams["session-a"].approval_decision, None);
        assert_eq!(active_session, "session-a");
        assert_eq!(settings_draft, "unsaved edit");

        // Both pending now. The presented target is deterministic (A's
        // older stream first), but an explicit B pair still decides B.
        replace_request(&mut streams, "session-b", "req-b2");
        replace_request(&mut streams, "session-a", "req-a1");
        assert_eq!(
            AppState::pending_approval_target(&streams),
            Some(("session-a".to_string(), "req-a1".to_string()))
        );
        assert_eq!(
            AppState::begin_approval_resolution(&mut streams, "session-b", "req-b2"),
            Some(2)
        );
        assert!(AppState::complete_approval_resolution(
            &mut streams,
            "session-b",
            2,
            "req-b2",
            false,
            None,
        ));
        assert_eq!(streams["session-b"].approval_decision, Some(false));
        assert_eq!(
            streams["session-a"]
                .approval
                .as_ref()
                .map(|a| a.request_id.as_str()),
            Some("req-a1")
        );
        assert_eq!(streams["session-a"].approval_decision, None);
        assert!(!streams["session-a"].resolving_approval);

        // Stale click after B's request is replaced affects neither.
        replace_request(&mut streams, "session-b", "req-b3");
        assert_eq!(
            AppState::begin_approval_resolution(&mut streams, "session-b", "req-b2"),
            None
        );
        assert_eq!(streams["session-b"].approval_decision, None);
        assert!(!streams["session-b"].resolving_approval);

        // Late completion for a replaced in-flight request is dropped and
        // leaves the replacement (and A) untouched; a new click is needed.
        assert_eq!(
            AppState::begin_approval_resolution(&mut streams, "session-b", "req-b3"),
            Some(2)
        );
        replace_request(&mut streams, "session-b", "req-b4");
        assert!(!AppState::complete_approval_resolution(
            &mut streams,
            "session-b",
            2,
            "req-b3",
            true,
            None,
        ));
        assert_eq!(
            streams["session-b"]
                .approval
                .as_ref()
                .map(|a| a.request_id.as_str()),
            Some("req-b4")
        );
        assert_eq!(streams["session-b"].approval_decision, None);
        assert_eq!(streams["session-a"].approval_decision, None);

        // Error completion leaves the pair decidable only by a fresh
        // click, and a terminal stream refuses its live-looking pair.
        assert_eq!(
            AppState::begin_approval_resolution(&mut streams, "session-b", "req-b4"),
            Some(2)
        );
        assert!(AppState::complete_approval_resolution(
            &mut streams,
            "session-b",
            2,
            "req-b4",
            true,
            Some("boom".to_string()),
        ));
        assert_eq!(streams["session-b"].approval_decision, None);
        assert_eq!(streams["session-b"].approval_error.as_deref(), Some("boom"));
        streams
            .get_mut("session-a")
            .expect("fixture session")
            .terminal = true;
        assert_eq!(
            AppState::begin_approval_resolution(&mut streams, "session-a", "req-a1"),
            None
        );
        assert_eq!(active_session, "session-a");
        assert_eq!(settings_draft, "unsaved edit");
    }

    #[test]
    fn pending_approval_target_is_deterministic_with_id_tiebreak() {
        let mut streams: HashMap<String, SessionStream> = HashMap::new();
        for (session, request) in [("session-d", "req-d"), ("session-c", "req-c")] {
            let mut stream = SessionStream::new(7, "prompt".to_string(), false);
            stream.approval = Some(crate::state::stream::PendingApproval {
                request_id: request.to_string(),
                tool_name: "write_file".to_string(),
                arguments: serde_json::Value::Null,
            });
            streams.insert(session.to_string(), stream);
        }
        assert_eq!(
            AppState::pending_approval_target(&streams),
            Some(("session-c".to_string(), "req-c".to_string()))
        );
        assert_eq!(
            AppState::pending_approval_target(&HashMap::new()),
            None
        );
        for stream in streams.values_mut() {
            stream.terminal = true;
        }
        assert_eq!(AppState::pending_approval_target(&streams), None);
    }

    fn source_json(url: &str) -> String {
        format!(
            r#"[{{"source_id":"1","url":"{url}","title":"t","snippet":"s","domain":"example.org","provider":"searxng","relevance_score":0.5,"rank_score":0.5,"domain_prior_score":0.0,"legacy_rating_count":0,"domain_preference":null,"preference_available":true}}]"#
        )
    }

    #[test]
    fn p1_fixture_scrubbed_display_helpers_keep_sibling_thought_and_drop_deleted_evidence() {
        const MARKER: &str = "P1_DELETED_MARKER_7F3A9C";
        let mut deleted = record("assistant", &format!("Calling writer for {MARKER}"));
        deleted.id = "p1-malformed-assistant".to_string();
        deleted.scrubbed = true;
        deleted.tool_calls_json = Some(
            r#"[{"id":"p1-call-1","function":{"name":"write_file","arguments":"{}"}}]"#
                .to_string(),
        );
        deleted.sources_json = Some(source_json("https://example.org/deleted"));
        let mut deleted_tool = record("tool", &format!("Wrote {MARKER} to note.txt"));
        deleted_tool.id = "p1-malformed-tool-1".to_string();
        deleted_tool.scrubbed = true;
        deleted_tool.tool_call_id = Some("p1-call-1".to_string());
        deleted_tool.sources_json = Some(source_json("https://example.org/deleted"));
        let mut sibling_tool = record("tool", "Sibling wrote independently");
        sibling_tool.id = "p1-sibling-tool".to_string();
        sibling_tool.tool_call_id = Some("p1-sibling-call".to_string());
        sibling_tool.sources_json = Some(source_json("https://example.org/sibling"));
        let mut sibling_assistant = record("assistant", "");
        sibling_assistant.id = "p1-sibling-assistant".to_string();
        sibling_assistant.tool_calls_json = Some(
            r#"[{"id":"p1-sibling-call","function":{"name":"write_file","arguments":"{}"}}]"#
                .to_string(),
        );

        let mut sibling_answer = record("assistant", "sibling calling");
        sibling_answer.id = "p1-sibling-answer".to_string();

        let records = vec![
            record("user", "root context"),
            deleted,
            deleted_tool,
            record("assistant", "done"),
            record("user", "sibling request"),
            sibling_assistant,
            sibling_tool,
            sibling_answer,
        ];

        let live = AppState::live_records_for_display(&records);
        for scrubbed in live.iter().filter(|record| record.scrubbed) {
            assert_eq!(scrubbed.content, None);
            assert_eq!(scrubbed.tool_calls_json, None);
            assert_eq!(scrubbed.sources_json, None);
            assert_eq!(scrubbed.tool_call_id, None);
        }
        assert_eq!(
            live.last().unwrap().content.as_deref(),
            Some("Sibling wrote independently")
        );

        let thoughts = vec![
            (
                format!("Calling writer for {MARKER}"),
                "deleted thought".to_string(),
            ),
            ("sibling calling".to_string(), "sibling thought".to_string()),
            ("done".to_string(), "followup thought".to_string()),
        ];
        let kept = AppState::thoughts_without_scrubbed_answers(
            &thoughts,
            &AppState::scrubbed_answer_texts(&records),
        );
        assert_eq!(
            kept,
            vec![
                ("sibling calling".to_string(), "sibling thought".to_string()),
                ("done".to_string(), "followup thought".to_string()),
            ]
        );

        let items = crate::state::transcript::build(&live, |_| None);
        for item in &items {
            match item {
                TranscriptItem::User { content, .. }
                | TranscriptItem::Assistant { content, .. } => {
                    assert!(!content.contains(MARKER), "rendered scrubbed marker");
                }
                _ => {}
            }
        }
        let sibling_urls: Vec<String> = items
            .iter()
            .filter_map(|item| match item {
                TranscriptItem::Assistant {
                    id, sources, ..
                } if id == "p1-sibling-answer" => Some(sources),
                _ => None,
            })
            .flat_map(|sources| sources.iter().map(|source| source.url.clone()))
            .collect();
        assert!(
            sibling_urls.iter().any(|url| url == "https://example.org/sibling"),
            "sibling evidence retained"
        );
        assert!(
            items.iter().all(|item| match item {
                TranscriptItem::Assistant { sources, .. } => sources
                    .iter()
                    .all(|source| source.url != "https://example.org/deleted"),
                _ => true,
            }),
            "deleted evidence dropped from every answer"
        );
    }

    #[test]
    fn stale_thought_completion_cannot_resurrect_deleted_answer() {
        let mut deleted = record("assistant", "answer-x");
        deleted.id = "p1-adjacent-assistant".to_string();
        deleted.scrubbed = true;
        let records = vec![deleted];
        let answers = AppState::scrubbed_answer_texts(&records);

        let mut thoughts = vec![
            ("answer-x".to_string(), "thought-x".to_string()),
            ("answer-y".to_string(), "thought-y".to_string()),
        ];
        thoughts = AppState::thoughts_without_scrubbed_answers(&thoughts, &answers);
        assert_eq!(thoughts, vec![("answer-y".to_string(), "thought-y".to_string())]);

        // Simulated stale completion: the late commit pushes the deleted
        // answer's thought again; the next rebuild filter drops it again.
        thoughts.push(("answer-x".to_string(), "late thought".to_string()));
        let again = AppState::thoughts_without_scrubbed_answers(&thoughts, &answers);
        assert_eq!(again, thoughts[..1]);
    }

    #[test]
    fn active_turn_guard_refuses_only_the_generating_turn() {
        let mut root = record("user", "root context");
        root.id = "p1-root".to_string();
        let mut prompt = record("user", "prompt-x");
        prompt.id = "p1-deleted-user".to_string();
        let mut adjacent = record("assistant", "valid adjacent turn");
        adjacent.id = "p1-adjacent-assistant".to_string();
        let records = vec![root, prompt, adjacent];

        let mut streams: HashMap<String, SessionStream> = HashMap::new();
        streams.insert(
            "session-a".to_string(),
            SessionStream::new(7, "prompt-x".to_string(), false),
        );
        assert!(AppState::message_turn_is_active(
            &records,
            &streams,
            "p1-deleted-user"
        ));
        assert!(!AppState::message_turn_is_active(
            &records,
            &streams,
            "p1-root"
        ));
        assert!(!AppState::message_turn_is_active(
            &records,
            &streams,
            "p1-missing"
        ));

        let mut foreign: HashMap<String, SessionStream> = HashMap::new();
        foreign.insert(
            "session-b".to_string(),
            SessionStream::new(7, "prompt-x".to_string(), false),
        );
        assert!(!AppState::message_turn_is_active(
            &records,
            &foreign,
            "p1-deleted-user"
        ));

        streams.get_mut("session-a").unwrap().terminal = true;
        assert!(!AppState::message_turn_is_active(
            &records,
            &streams,
            "p1-deleted-user"
        ));
        assert!(!AppState::message_turn_is_active(
            &records,
            &HashMap::new(),
            "p1-deleted-user"
        ));
    }
}
