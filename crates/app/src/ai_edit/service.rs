//! [`PipelineService`]: starts and steers AI edit runs and keeps their state.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::channel::oneshot;
use gpui_kit::{App, AppContext as _, Context, Entity, Global, SharedString, Subscription, Task};
use rushes_core::input::expand_user_path;
use rushes_core::media::{self, MediaKind};
use rushes_core::settings::{
    AgentHarness, DEFAULT_AGENT_COMMAND, DEFAULT_ANTIGRAVITY_COMMAND, DEFAULT_CODEX_COMMAND, PipelineSettings,
    data_dir, read_elevenlabs_key,
};
use rushes_core::{PipelineRun, RunEvent, RunId, RunStatus, StoreError, VideoId, VideoStatus};
use rushes_pipeline::{
    AgentConfig, AgentEvent, AgentKind, Doctor, KILL_GRACE, Phase, PhaseOutcome, PipelineError, RunContext, ToolServer,
    antigravity_models, codex_models, doctor_rushes, keep_final_cut, restore_leftover_antigravity_workspace, run_phase,
    set_aside_final_cut,
};
use serde::{Deserialize, Serialize};

use super::brief::BriefDraft;
use super::footage::FootageImports;
use super::timeline::{LogEvent, MarkerKind, PhaseKind, PhaseStarted, RunMarker, TimelineEntry, agent_time};
use crate::state::{AppEvent, AppState};
use crate::ui::sentence;

pub const INTERRUPTED: &str = "Interrupted when Rushes closed";
pub const RENDERED_WITH_ERROR: &str = "Rendered, but the agent stopped with an error.";

const STDERR_SEPARATOR: &str = "\n\nAgent output:\n";
const DRAFTS_KEY: &str = "ai_edit.brief_drafts";
const PENDING_ANTIGRAVITY_RESTORES_KEY: &str = "ai_edit.pending_antigravity_restores";
const QUIT_MARGIN: Duration = Duration::from_secs(1);
const ELEVENLABS_KEY: &str = "ELEVENLABS_API_KEY";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunError {
    VideoNotFound,
    RunNotFound,
    AlreadyRunning,
    WorkspaceRecovering,
    NoMediaFolder,
    NoFootage(PathBuf),
    NotAvailable(RunStatus),
    EmptyFeedback,
    CutNotKept,
    Store(String),
    Spawn(String),
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VideoNotFound => write!(f, "This video no longer exists."),
            Self::RunNotFound => write!(f, "This edit no longer exists."),
            Self::AlreadyRunning => write!(f, "An AI edit is already running for this video."),
            Self::WorkspaceRecovering => write!(f, "Workspace settings are still being restored. Try again in a moment."),
            Self::NoMediaFolder => write!(f, "Couldn’t create the video’s media folder. Check Settings."),
            Self::NoFootage(dir) => write!(f, "Add footage first: the agent edits raw takes in {}.", dir.display()),
            Self::NotAvailable(s) => write!(f, "This isn’t possible while the edit is {}.", s.label().to_lowercase()),
            Self::EmptyFeedback => write!(f, "Write what should change first."),
            Self::CutNotKept => write!(f, "Couldn’t move the earlier edit/final.mp4 out of the way."),
            Self::Store(_) => write!(f, "Couldn’t save the edit. Try again."),
            Self::Spawn(_) => write!(f, "Couldn’t start the agent. Try again."),
        }
    }
}

impl std::error::Error for RunError {}

impl From<StoreError> for RunError {
    fn from(error: StoreError) -> Self {
        log_line!("rushes: saving an AI edit failed: {error}");
        Self::Store(error.to_string())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LivePhase {
    pub kind: PhaseKind,
    pub started_at: DateTime<Utc>,
    pub cancelling: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setback<'a> {
    Stopped,
    Failed(&'a str),
}

struct LiveRun {
    video_id: VideoId,
    phase: LivePhase,
    cancel: Arc<AtomicBool>,
    stopped: mpsc::Receiver<()>,
}

enum AgentMessage {
    Event(AgentEvent),
    Finished { result: Result<PhaseOutcome, PipelineError>, kept: Option<PathBuf> },
}

type ModelCatalog = (String, Result<Vec<(String, String)>, String>);

pub struct PipelineService {
    state: Entity<AppState>,
    runs: Vec<PipelineRun>,
    live: HashMap<RunId, LiveRun>,
    timelines: HashMap<RunId, Vec<TimelineEntry>>,
    agent_times: RefCell<HashMap<RunId, Duration>>,
    logged_cuts: RefCell<HashMap<RunId, Vec<PathBuf>>>,
    doctor: Option<Doctor>,
    doctor_task: Option<Task<()>>,
    checked: Option<PipelineSettings>,
    catalogs: HashMap<AgentHarness, ModelCatalog>,
    catalog_tasks: HashMap<AgentHarness, Task<()>>,
    agent_env: Vec<(String, String)>,
    revealed: Option<RunId>,
    drafts: HashMap<VideoId, BriefDraft>,
    footage_imports: Entity<FootageImports>,
    pending_antigravity_restores: BTreeSet<PathBuf>,
    restoring_workspaces: HashMap<PathBuf, Task<()>>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Serialize, Deserialize)]
struct StoredDraft {
    video_id: VideoId,
    #[serde(flatten)]
    draft: BriefDraft,
}

struct GlobalPipelineService(Entity<PipelineService>);
impl Global for GlobalPipelineService {}

impl PipelineService {
    pub fn init(state: Entity<AppState>, cx: &mut App) {
        let service = cx.new(|cx| {
            let subscriptions = vec![
                cx.subscribe(&state, |this: &mut Self, _, event: &AppEvent, cx| match event {
                    AppEvent::SettingsChanged => this.on_settings_changed(cx),
                    AppEvent::DataChanged => this.forget_deleted_videos(cx),
                    _ => {}
                }),
                cx.on_app_quit(|this: &mut Self, _| {
                    this.stop_all();
                    async {}
                }),
            ];
            let mut service = Self {
                state,
                runs: Vec::new(),
                live: HashMap::new(),
                timelines: HashMap::new(),
                agent_times: RefCell::default(),
                logged_cuts: RefCell::default(),
                doctor: None,
                doctor_task: None,
                checked: None,
                catalogs: HashMap::new(),
                catalog_tasks: HashMap::new(),
                agent_env: Vec::new(),
                revealed: None,
                drafts: HashMap::new(),
                footage_imports: cx.new(|_| FootageImports::new()),
                pending_antigravity_restores: BTreeSet::new(),
                restoring_workspaces: HashMap::new(),
                _subscriptions: subscriptions,
            };
            match service.recover_interrupted(cx) {
                Ok(true) => service.state.update(cx, |s, cx| s.reload(cx)),
                Ok(false) => {}
                Err(error) => service.report(error, cx),
            }
            service.reload_runs(cx);
            service.load_drafts(cx);
            service.refresh_doctor(cx);
            service
        });
        cx.set_global(GlobalPipelineService(service));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalPipelineService>().0.clone()
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalPipelineService>().map(|g| g.0.clone())
    }

    pub fn state(&self) -> &Entity<AppState> {
        &self.state
    }

    pub fn runs(&self) -> &[PipelineRun] {
        &self.runs
    }

    pub fn video_runs(&self, video_id: VideoId) -> impl Iterator<Item = &PipelineRun> {
        self.runs.iter().filter(move |r| r.video_id == video_id)
    }

    pub fn run(&self, id: RunId) -> Option<&PipelineRun> {
        self.runs.iter().find(|r| r.id == id)
    }

    pub fn live_phase(&self, id: RunId) -> Option<LivePhase> {
        self.live.get(&id).map(|l| l.phase)
    }

    pub fn live_run_count(&self) -> usize {
        self.live.len()
    }

    pub fn live_run_of(&self, video_id: VideoId) -> Option<RunId> {
        self.live.iter().find(|(_, l)| l.video_id == video_id).map(|(id, _)| *id)
    }

    pub fn is_restoring_workspace(&self, footage_dir: &Path) -> bool {
        self.restoring_workspaces.contains_key(footage_dir)
    }

    pub fn is_restoring_video(&self, video_id: VideoId, cx: &App) -> bool {
        if self.restoring_workspaces.is_empty() {
            return false;
        }
        let video_dir = self.state.read(cx).video(video_id).and_then(|v| v.folder.as_ref());
        video_dir.is_some_and(|f| self.is_restoring_workspace(&f.join("footage")))
            || self.video_runs(video_id).any(|r| self.is_restoring_workspace(&r.footage_dir))
    }

    pub fn timeline(&self, id: RunId) -> &[TimelineEntry] {
        self.timelines.get(&id).map_or(&[], Vec::as_slice)
    }

    pub fn load_timeline(&mut self, id: RunId, cx: &mut Context<Self>) {
        if self.timelines.contains_key(&id) {
            return;
        }
        match self.state.read(cx).read_run_events(id) {
            Ok(events) => {
                self.timelines.insert(id, events.into_iter().map(TimelineEntry::from).collect());
                cx.notify();
            }
            Err(error) => self.report(error, cx),
        }
    }

    pub fn agent_time(&self, id: RunId, cx: &App) -> Duration {
        if let Some(timeline) = self.timelines.get(&id) {
            return agent_time(timeline, self.live.contains_key(&id).then(Utc::now));
        }
        if let Some(time) = self.agent_times.borrow().get(&id) {
            return *time;
        }
        let time = match self.state.read(cx).read_run_events(id) {
            Ok(events) => agent_time(&events.into_iter().map(TimelineEntry::from).collect::<Vec<_>>(), None),
            Err(_) => Duration::ZERO,
        };
        self.agent_times.borrow_mut().insert(id, time);
        time
    }

    pub fn rendered_cuts(&self, video_id: VideoId, cx: &App) -> Vec<PathBuf> {
        let mut cuts = Vec::new();
        for run in self.video_runs(video_id) {
            cuts.extend(run.output.clone());
            if let Some(timeline) = self.timelines.get(&run.id) {
                cuts.extend(kept_cuts_in(timeline));
                continue;
            }
            let mut logged = self.logged_cuts.borrow_mut();
            let kept = logged.entry(run.id).or_insert_with(|| match self.state.read(cx).read_run_events(run.id) {
                Ok(events) => {
                    let entries: Vec<TimelineEntry> = events.into_iter().map(TimelineEntry::from).collect();
                    kept_cuts_in(&entries).collect()
                }
                Err(_) => Vec::new(),
            });
            cuts.extend(kept.iter().cloned());
        }
        cuts.sort();
        cuts.dedup();
        cuts
    }

    pub fn reveal_run(&mut self, id: RunId, cx: &mut Context<Self>) {
        self.revealed = Some(id);
        cx.notify();
    }

    pub fn take_revealed(&mut self, video_id: VideoId) -> Option<RunId> {
        let id = self.revealed.filter(|id| self.run(*id).is_some_and(|r| r.video_id == video_id))?;
        self.revealed = None;
        Some(id)
    }

    pub(crate) fn footage_imports(&self) -> &Entity<FootageImports> {
        &self.footage_imports
    }

    pub(crate) fn draft(&self, video_id: VideoId) -> Option<&BriefDraft> {
        self.drafts.get(&video_id)
    }

    pub(crate) fn keep_draft(&mut self, video_id: VideoId, draft: BriefDraft, cx: &mut Context<Self>) {
        if self.drafts.get(&video_id) != Some(&draft) {
            self.drafts.insert(video_id, draft);
            self.save_drafts(cx);
        }
    }

    fn load_drafts(&mut self, cx: &mut Context<Self>) {
        if let Ok(Some(stored)) = self.state.read(cx).read_setting::<Vec<StoredDraft>>(DRAFTS_KEY) {
            let state = self.state.read(cx);
            self.drafts = stored.into_iter().filter(|s| state.video(s.video_id).is_some()).map(|s| (s.video_id, s.draft)).collect();
        }
    }

    fn save_drafts(&mut self, cx: &mut Context<Self>) {
        let settings = &self.state.read(cx).settings().pipeline;
        let mut stored: Vec<StoredDraft> = self
            .drafts
            .iter()
            .filter(|(_, d)| d.edited || d.preferences != settings.default_preferences || d.auto_approve != settings.auto_approve)
            .map(|(video_id, d)| StoredDraft { video_id: *video_id, draft: d.clone() })
            .collect();
        stored.sort_by_key(|s| s.video_id);
        self.state.update(cx, |s, cx| s.save_setting(DRAFTS_KEY, &stored, cx));
    }

    pub fn set_agent_env(&mut self, env: Vec<(String, String)>, cx: &mut Context<Self>) {
        self.agent_env = env;
        self.refresh_doctor(cx);
    }

    pub fn start_run(
        &mut self,
        video_id: VideoId,
        brief: String,
        auto_approve: bool,
        cx: &mut Context<Self>,
    ) -> Result<RunId, RunError> {
        if self.live_run_of(video_id).is_some() {
            return Err(RunError::AlreadyRunning);
        }
        if self.is_restoring_video(video_id, cx) {
            return Err(RunError::WorkspaceRecovering);
        }
        let folder = self.state.update(cx, |s, cx| s.ensure_video_folder(video_id, cx)).ok_or(RunError::NoMediaFolder)?;
        let footage_dir = folder.join("footage");
        if self.is_restoring_workspace(&footage_dir) {
            return Err(RunError::WorkspaceRecovering);
        }
        if !has_footage(&footage_dir) {
            return Err(RunError::NoFootage(footage_dir));
        }
        let now = Utc::now();
        let run = PipelineRun {
            id: RunId::new(),
            video_id,
            status: RunStatus::Queued,
            brief,
            footage_dir,
            session_id: None,
            agent_harness: self.state.read(cx).settings().pipeline.agent_harness,
            summary: None,
            output: None,
            error: None,
            cost_usd: None,
            created_at: now,
            updated_at: now,
        };
        if !self.state.update(cx, |s, cx| s.insert_run(run.clone(), cx)) {
            return Err(RunError::Store("database refused the run".to_owned()));
        }
        let id = run.id;
        self.runs.insert(0, run);
        self.timelines.insert(id, Vec::new());
        self.mark_editing(video_id, cx);
        let phase = if auto_approve { PhaseKind::Auto } else { PhaseKind::Plan };
        if let Err(error) = self.launch(id, PhaseStarted { phase, text: None, retry: false }, cx) {
            if self.run(id).is_some_and(|r| r.status == RunStatus::Queued) {
                self.settle_unfinished(id, Some(phase), Some(error.to_string()), cx);
            }
            return Err(error);
        }
        Ok(id)
    }

    pub fn approve(&mut self, id: RunId, notes: Option<String>, cx: &mut Context<Self>) -> Result<(), RunError> {
        let run = self.run(id).ok_or(RunError::RunNotFound)?;
        if run.status != RunStatus::AwaitingApproval {
            return Err(RunError::NotAvailable(run.status));
        }
        let notes = notes.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
        self.continue_run(id, PhaseStarted { phase: PhaseKind::Approve, text: notes, retry: false }, cx)
    }

    pub fn send_feedback(&mut self, id: RunId, message: String, cx: &mut Context<Self>) -> Result<(), RunError> {
        let run = self.run(id).ok_or(RunError::RunNotFound)?;
        if message.trim().is_empty() {
            return Err(RunError::EmptyFeedback);
        }
        let phase = match run.status {
            RunStatus::AwaitingApproval => PhaseKind::Revise,
            RunStatus::Succeeded => PhaseKind::Feedback,
            RunStatus::Failed | RunStatus::Cancelled => match self.last_started(id, cx).map(|s| s.phase) {
                Some(p) if !p.renders() => PhaseKind::Revise,
                _ => PhaseKind::Feedback,
            },
            status => return Err(RunError::NotAvailable(status)),
        };
        self.continue_run(id, PhaseStarted { phase, text: Some(message.trim().to_owned()), retry: false }, cx)
    }

    pub fn retry(&mut self, id: RunId, cx: &mut Context<Self>) -> Result<(), RunError> {
        let status = self.run(id).ok_or(RunError::RunNotFound)?.status;
        self.load_timeline(id, cx);
        if !matches!(status, RunStatus::Failed | RunStatus::Cancelled) && self.setback(id).is_none() {
            return Err(RunError::NotAvailable(status));
        }
        let (phase, text) = self.last_started(id, cx).map_or((PhaseKind::Plan, None), |s| (s.phase, s.text));
        self.continue_run(id, PhaseStarted { phase, text, retry: true }, cx)
    }

    fn last_started(&mut self, id: RunId, cx: &mut Context<Self>) -> Option<PhaseStarted> {
        self.load_timeline(id, cx);
        self.timeline(id).iter().rev().find_map(|e| match &e.event {
            LogEvent::Phase(s) => Some(s.clone()),
            _ => None,
        })
    }

    pub fn can_restore(&self, id: RunId) -> bool {
        let discarded = self.timeline(id).last().is_some_and(|e| {
            matches!(&e.event, LogEvent::Marker(RunMarker { kind: MarkerKind::Discarded, .. }))
        });
        discarded && self.run(id).is_some_and(|r| r.status == RunStatus::Cancelled && r.summary.is_some())
    }

    pub fn can_continue(&self, id: RunId) -> bool {
        let Some(run) = self.run(id) else { return false };
        if !matches!(run.status, RunStatus::Failed | RunStatus::Cancelled) || self.can_restore(id) {
            return false;
        }
        run.session_id.as_deref().is_some_and(|s| !s.trim().is_empty())
            || run.summary.is_some()
            || self.timeline(id).iter().any(|e| match &e.event {
                LogEvent::Agent(AgentEvent::Init { session_id, .. } | AgentEvent::Result { session_id, .. }) => {
                    !session_id.trim().is_empty()
                }
                LogEvent::Phase(s) => matches!(s.phase, PhaseKind::Approve | PhaseKind::Feedback),
                _ => false,
            })
    }

    pub fn setback(&self, id: RunId) -> Option<Setback<'_>> {
        let run = self.run(id)?;
        if !matches!(run.status, RunStatus::AwaitingApproval | RunStatus::Succeeded) {
            return None;
        }
        if let Some(error) = run.error.as_deref() {
            return Some(Setback::Failed(error));
        }
        let stopped = self
            .timeline(id)
            .iter()
            .rev()
            .take_while(|e| !matches!(e.event, LogEvent::Phase(_)))
            .any(|e| matches!(&e.event, LogEvent::Marker(RunMarker { kind: MarkerKind::Cancelled, .. })));
        stopped.then_some(Setback::Stopped)
    }

    pub fn restore(&mut self, id: RunId, cx: &mut Context<Self>) -> Result<(), RunError> {
        let status = self.run(id).ok_or(RunError::RunNotFound)?.status;
        self.load_timeline(id, cx);
        if !self.can_restore(id) {
            return Err(RunError::NotAvailable(status));
        }
        self.append_event(id, LogEvent::Marker(RunMarker::new(MarkerKind::Restored)), cx);
        self.update_run(id, cx, |r| r.status = RunStatus::AwaitingApproval);
        self.after_status_change(cx);
        Ok(())
    }

    pub fn cancel(&mut self, id: RunId, cx: &mut Context<Self>) {
        if let Some(live) = self.live.get_mut(&id) {
            live.cancel.store(true, Ordering::SeqCst);
            live.phase.cancelling = true;
            cx.notify();
        } else if self.run(id).is_some_and(|r| r.status == RunStatus::AwaitingApproval) {
            self.load_timeline(id, cx);
            self.append_event(id, LogEvent::Marker(RunMarker::new(MarkerKind::Discarded)), cx);
            self.update_run(id, cx, |r| {
                r.status = RunStatus::Cancelled;
                r.error = None;
            });
            self.after_status_change(cx);
        }
    }

    fn continue_run(&mut self, id: RunId, started: PhaseStarted, cx: &mut Context<Self>) -> Result<(), RunError> {
        let (video_id, footage_dir) = {
            let run = self.run(id).ok_or(RunError::RunNotFound)?;
            (run.video_id, run.footage_dir.clone())
        };
        if self.live_run_of(video_id).is_some() {
            return Err(RunError::AlreadyRunning);
        }
        if self.is_restoring_workspace(&footage_dir) {
            return Err(RunError::WorkspaceRecovering);
        }
        self.launch(id, started, cx)
    }

    fn launch(&mut self, id: RunId, started: PhaseStarted, cx: &mut Context<Self>) -> Result<(), RunError> {
        self.load_timeline(id, cx);
        let (phase, text) = (started.phase, started.text.clone());
        let run = self.run(id).ok_or(RunError::RunNotFound)?.clone();
        let mut settings = self.state.read(cx).settings().pipeline.clone();
        settings.agent_harness = run.agent_harness;
        let config = self.agent_config(&settings);
        let context = RunContext { footage_dir: run.footage_dir.clone(), tools: tool_server(), session_id: run.session_id.clone() };
        let fresh_session = run.session_id.as_deref().is_none_or(|s| s.trim().is_empty());
        let pipeline_phase = match phase {
            PhaseKind::Plan => Phase::Plan { brief: run.brief.clone() },
            PhaseKind::Auto => Phase::Auto { brief: run.brief.clone() },
            PhaseKind::Revise => Phase::Plan { brief: revision_brief(&run.brief, text.as_deref().unwrap_or_default()) },
            PhaseKind::Approve => Phase::Approve { notes: text.clone() },
            PhaseKind::Feedback => {
                let msg = text.clone().unwrap_or_default();
                if fresh_session && run.summary.is_none() && run.output.is_none() {
                    Phase::Auto { brief: continuation_brief(&run.brief, &msg) }
                } else if fresh_session {
                    Phase::Feedback { message: fresh_feedback_message(&run.brief, &msg) }
                } else {
                    Phase::Feedback { message: msg }
                }
            }
        };

        if phase.renders() {
            self.keep_shared_cut(run.video_id, &run.footage_dir, cx)?;
        }
        self.append_event(id, LogEvent::Phase(started), cx);
        let status = if phase.renders() { RunStatus::Rendering } else { RunStatus::Planning };
        self.update_run(id, cx, |r| {
            r.status = status;
            r.error = None;
        });

        let (events, mut receiver) = unbounded();
        let (stopped_tx, stopped) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let agent_cancel = cancel.clone();
        let renders = phase.renders();
        let spawned = std::thread::Builder::new().name(format!("ai-edit-{}", id.short())).spawn(move || {
            let shared_cut = context.footage_dir.join("edit").join("final.mp4");
            let before = file_stamp(&shared_cut);
            let result = run_phase(
                &config,
                &context,
                pipeline_phase,
                &mut |event| send(&events, AgentMessage::Event(event.clone())),
                &agent_cancel,
            );
            let rendered = match &result {
                Ok(outcome) => outcome.rendered,
                Err(PipelineError::AgentFailed { .. }) => {
                    file_stamp(&shared_cut).is_some_and(|after| Some(after) != before)
                }
                Err(_) => false,
            };
            let kept = (renders && rendered).then(|| keep_final_cut(&context.footage_dir).unwrap_or(shared_cut.clone()));
            if renders && kept.is_none() && shared_cut.is_file() {
                _ = set_aside_final_cut(&context.footage_dir);
            }
            send(&events, AgentMessage::Finished { result, kept });
            _ = stopped_tx.send(());
        });
        if let Err(error) = spawned {
            let error = RunError::Spawn(error.to_string());
            self.settle_unfinished(id, Some(phase), Some(error.to_string()), cx);
            return Err(error);
        }

        let live_phase = LivePhase { kind: phase, started_at: Utc::now(), cancelling: false };
        self.live.insert(id, LiveRun { video_id: run.video_id, phase: live_phase, cancel, stopped });
        cx.spawn(async move |this, cx| {
            while let Some(msg) = receiver.next().await {
                if this
                    .update(cx, |s, cx| match msg {
                        AgentMessage::Event(e) => s.on_agent_event(id, e, cx),
                        AgentMessage::Finished { result, kept } => s.on_phase_finished(id, result, kept, cx),
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        self.after_status_change(cx);
        Ok(())
    }

    fn on_agent_event(&mut self, id: RunId, event: AgentEvent, cx: &mut Context<Self>) {
        if self.run(id).is_none() {
            return;
        }
        match &event {
            AgentEvent::Init { session_id, .. } if !session_id.is_empty() => {
                let sid = session_id.clone();
                self.update_run(id, cx, |r| r.session_id = Some(sid));
            }
            AgentEvent::Result { cost_usd: Some(cost), .. } => {
                let cost = *cost;
                self.update_run(id, cx, |r| r.cost_usd = Some(r.cost_usd.unwrap_or(0.0) + cost));
            }
            _ => {}
        }
        self.append_event(id, LogEvent::Agent(event), cx);
        cx.notify();
    }

    fn on_phase_finished(
        &mut self,
        id: RunId,
        result: Result<PhaseOutcome, PipelineError>,
        kept: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let Some(live) = self.live.remove(&id) else { return };
        let phase = live.phase.kind;
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(PipelineError::Cancelled) => {
                self.append_event(id, LogEvent::Marker(RunMarker::new(MarkerKind::Cancelled)), cx);
                return self.settle_unfinished(id, Some(phase), None, cx);
            }
            Err(PipelineError::AgentFailed { message, stderr_tail, session_id, no_result }) => {
                if let Some(sid) = session_id {
                    self.update_run(id, cx, |r| r.session_id = Some(sid));
                }
                let mut msg = agent_error(&message);
                if no_result {
                    msg.push_str(" Check the agent command in Settings > AI editing.");
                }
                return match kept {
                    Some(cut) => {
                        let error = failure_text(&format!("{RENDERED_WITH_ERROR} {msg}"), &stderr_tail);
                        self.finish_render(id, cut, None, Some(error), cx)
                    }
                    None => self.settle_unfinished(id, Some(phase), Some(failure_text(&msg, &stderr_tail)), cx),
                };
            }
            Err(error) => {
                log_line!("rushes: AI edit phase failed: {error}");
                return self.settle_unfinished(id, Some(phase), Some(pipeline_problem(&error)), cx);
            }
        };

        let text = Some(outcome.summary_text.trim().to_owned()).filter(|t| !t.is_empty());
        if outcome.session_id.is_some() {
            self.update_run(id, cx, |r| r.session_id = outcome.session_id.clone());
        }
        let error = outcome.is_error.then(|| text.as_deref().map_or_else(|| "The agent reported an error.".to_owned(), agent_error));
        match (phase.renders(), kept) {
            (false, _) => match error {
                Some(e) => self.settle_unfinished(id, Some(phase), Some(e), cx),
                None => {
                    self.update_run(id, cx, |r| {
                        r.status = RunStatus::AwaitingApproval;
                        if text.is_some() {
                            r.summary = text;
                        }
                    });
                    self.after_status_change(cx);
                }
            },
            (true, Some(cut)) => match error {
                Some(e) => self.finish_render(id, cut, None, Some(format!("{RENDERED_WITH_ERROR} {e}")), cx),
                None => {
                    let dir = self.run(id).map(|r| r.footage_dir.clone()).unwrap_or_default();
                    let summary = text.map(|t| point_at_kept_cut(&t, &dir, &cut));
                    self.finish_render(id, cut, summary, None, cx)
                }
            },
            (true, None) => {
                let error = error.unwrap_or_else(|| "The agent finished without rendering edit/final.mp4.".to_owned());
                self.settle_unfinished(id, Some(phase), Some(error), cx)
            }
        }
    }

    fn finish_render(
        &mut self,
        id: RunId,
        cut: PathBuf,
        summary: Option<String>,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.live.remove(&id);
        self.append_event(id, LogEvent::Marker(RunMarker::cut_kept(cut.clone())), cx);
        self.update_run(id, cx, |r| {
            r.status = RunStatus::Succeeded;
            r.output = Some(cut.clone());
            r.summary = summary;
            r.error = error;
        });
        if let Some(video_id) = self.run(id).map(|r| r.video_id) {
            self.state.update(cx, |state, cx| {
                if let Some(mut video) = state.video(video_id).cloned()
                    && video.publish.file.is_none()
                {
                    video.publish.file = Some(cut);
                    state.update_video(video, cx);
                }
            });
        }
        self.after_status_change(cx);
    }

    fn settle_unfinished(&mut self, id: RunId, phase: Option<PhaseKind>, error: Option<String>, cx: &mut Context<Self>) {
        self.live.remove(&id);
        self.update_run(id, cx, |r| {
            r.status = unfinished_status(phase, r, error.is_some());
            r.error = error;
        });
        self.after_status_change(cx);
    }

    fn keep_shared_cut(&mut self, video_id: VideoId, footage_dir: &Path, cx: &mut Context<Self>) -> Result<(), RunError> {
        let Some(shared) = media::final_cut(footage_dir) else { return Ok(()) };
        let owner = self.video_runs(video_id).find(|r| r.output.as_ref() == Some(&shared)).map(|r| r.id);
        let uploads = self.state.read(cx).video(video_id).is_some_and(|v| v.publish.file.as_ref() == Some(&shared));
        if owner.is_none() && !uploads {
            set_aside_final_cut(footage_dir).map_err(|_| RunError::CutNotKept)?;
            return Ok(());
        }
        let kept = keep_final_cut(footage_dir).map_err(|_| RunError::CutNotKept)?;
        if let Some(owner) = owner {
            self.update_run(owner, cx, |r| r.output = Some(kept.clone()));
        }
        if uploads {
            self.state.update(cx, |s, cx| {
                if let Some(mut video) = s.video(video_id).cloned() {
                    video.publish.file = Some(kept);
                    s.update_video(video, cx);
                }
            });
        }
        Ok(())
    }

    fn after_status_change(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| s.reload(cx));
        cx.notify();
    }

    fn mark_editing(&mut self, video_id: VideoId, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            if let Some(mut video) = s.video(video_id).cloned()
                && video.status < VideoStatus::Editing
            {
                video.status = VideoStatus::Editing;
                s.update_video(video, cx);
            }
        });
    }

    fn update_run(&mut self, id: RunId, cx: &mut Context<Self>, change: impl FnOnce(&mut PipelineRun)) {
        let Some(run) = self.runs.iter_mut().find(|r| r.id == id) else { return };
        change(run);
        run.updated_at = Utc::now();
        let run = run.clone();
        self.state.update(cx, |s, cx| s.save_run(run, cx));
    }

    fn append_event(&mut self, id: RunId, event: LogEvent, cx: &mut Context<Self>) {
        if self.run(id).is_none() {
            return;
        }
        self.agent_times.borrow_mut().remove(&id);
        self.logged_cuts.borrow_mut().remove(&id);
        self.load_timeline(id, cx);
        let Some(timeline) = self.timelines.get_mut(&id) else { return };
        let stored = RunEvent {
            run_id: id,
            seq: timeline.last().map_or(1, |e| e.seq + 1),
            at: Utc::now(),
            payload: event.to_payload(),
        };
        timeline.push(TimelineEntry { seq: stored.seq, at: stored.at, event });
        self.state.update(cx, |s, cx| s.save_run_event(stored, cx));
    }

    fn reload_runs(&mut self, cx: &mut Context<Self>) {
        match self.state.read(cx).read_runs() {
            Ok(runs) => self.runs = runs,
            Err(error) => self.report(error, cx),
        }
    }

    fn recover_interrupted(&mut self, cx: &mut Context<Self>) -> Result<bool, StoreError> {
        if let Ok(Some(paths)) = self.state.read(cx).read_setting::<Vec<PathBuf>>(PENDING_ANTIGRAVITY_RESTORES_KEY) {
            self.pending_antigravity_restores.extend(paths);
        }
        let mut recovered = false;
        for mut run in self.state.read(cx).read_runs()? {
            if !run.status.is_active() {
                continue;
            }
            let events: Vec<TimelineEntry> =
                self.state.read(cx).read_run_events(run.id)?.into_iter().map(TimelineEntry::from).collect();
            let last_phase = events.iter().rev().find_map(|e| match &e.event {
                LogEvent::Phase(s) => Some(s.phase),
                _ => None,
            });
            if run.agent_harness == AgentHarness::Antigravity
                && self.pending_antigravity_restores.insert(run.footage_dir.clone())
            {
                self.save_pending_antigravity_restores(cx);
            }
            run.status = unfinished_status(last_phase, &run, true);
            run.error = Some(INTERRUPTED.to_owned());
            run.updated_at = Utc::now();
            let marker = RunEvent {
                run_id: run.id,
                seq: events.last().map_or(1, |e| e.seq + 1),
                at: Utc::now(),
                payload: LogEvent::Marker(RunMarker::new(MarkerKind::Interrupted)).to_payload(),
            };
            self.state.update(cx, |s, cx| {
                s.save_run(run, cx);
                s.save_run_event(marker, cx);
            });
            recovered = true;
        }
        let pending: Vec<PathBuf> = self.pending_antigravity_restores.iter().cloned().collect();
        for dir in pending {
            self.restore_antigravity_workspace(dir, cx);
        }
        Ok(recovered)
    }

    fn save_pending_antigravity_restores(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<&Path> = self.pending_antigravity_restores.iter().map(PathBuf::as_path).collect();
        self.state.update(cx, |s, cx| s.save_setting(PENDING_ANTIGRAVITY_RESTORES_KEY, &paths, cx));
    }

    fn restore_antigravity_workspace(&mut self, footage_dir: PathBuf, cx: &mut Context<Self>) {
        if self.restoring_workspaces.contains_key(&footage_dir) {
            return;
        }
        let (done_tx, done_rx) = oneshot::channel();
        let thread_dir = footage_dir.clone();
        if std::thread::Builder::new()
            .name("antigravity-restore".to_owned())
            .spawn(move || _ = done_tx.send(restore_leftover_antigravity_workspace(&thread_dir)))
            .is_err()
        {
            return;
        }
        let key = footage_dir.clone();
        let task = cx.spawn(async move |this, cx| {
            let cleared = done_rx.await.unwrap_or(false);
            _ = this.update(cx, |this, cx| {
                this.restoring_workspaces.remove(&key);
                if cleared && this.pending_antigravity_restores.remove(&key) {
                    this.save_pending_antigravity_restores(cx);
                }
                cx.notify();
            });
        });
        self.restoring_workspaces.insert(footage_dir, task);
    }

    fn forget_deleted_videos(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let drafts = self.drafts.len();
        self.drafts.retain(|id, _| state.video(*id).is_some());
        let deleted: Vec<RunId> = self.runs.iter().filter(|r| state.video(r.video_id).is_none()).map(|r| r.id).collect();
        if self.drafts.len() != drafts {
            self.save_drafts(cx);
        }
        if deleted.is_empty() {
            return;
        }
        for id in &deleted {
            if let Some(live) = self.live.get_mut(id) {
                live.cancel.store(true, Ordering::SeqCst);
                live.phase.cancelling = true;
            }
            self.timelines.remove(id);
        }
        self.runs.retain(|r| !deleted.contains(&r.id));
        cx.notify();
    }

    fn stop_all(&mut self) {
        for live in self.live.values() {
            live.cancel.store(true, Ordering::SeqCst);
        }
        let deadline = Instant::now() + KILL_GRACE + QUIT_MARGIN;
        for live in self.live.values() {
            _ = live.stopped.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
    }

    pub fn doctor(&self) -> Option<&Doctor> {
        self.doctor.as_ref()
    }

    pub fn is_checking(&self) -> bool {
        self.doctor_task.is_some()
    }

    fn catalog(&self, harness: AgentHarness, cx: &App) -> Option<&Result<Vec<(String, String)>, String>> {
        let p = &self.state.read(cx).settings().pipeline;
        let cmd = match harness {
            AgentHarness::Codex => &p.codex_command,
            AgentHarness::Antigravity => &p.antigravity_command,
            AgentHarness::Claude => return None,
        };
        self.catalogs.get(&harness).filter(|(listed_by, _)| listed_by == cmd).map(|(_, res)| res)
    }

    pub fn catalog_models(&self, harness: AgentHarness, cx: &App) -> Option<&[(String, String)]> {
        self.catalog(harness, cx).map(|r| r.as_ref().map_or(&[][..], Vec::as_slice))
    }

    pub fn catalog_error(&self, harness: AgentHarness, cx: &App) -> Option<&str> {
        self.catalog(harness, cx)?.as_ref().err().map(String::as_str)
    }

    pub fn refresh_doctor(&mut self, cx: &mut Context<Self>) {
        let settings = self.state.read(cx).settings().pipeline.clone();
        let config = self.agent_config(&settings);
        match settings.agent_harness {
            AgentHarness::Codex => self.refresh_catalog(AgentHarness::Codex, config.clone(), settings.codex_command.clone(), cx),
            AgentHarness::Antigravity => {
                self.refresh_catalog(AgentHarness::Antigravity, config.clone(), settings.antigravity_command.clone(), cx)
            }
            AgentHarness::Claude => {}
        }
        self.checked = Some(settings);
        self.doctor_task = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { doctor_rushes(&config) }).await;
            _ = this.update(cx, |this, cx| {
                this.doctor = Some(result);
                this.doctor_task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn refresh_catalog(&mut self, harness: AgentHarness, config: AgentConfig, command: String, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            let models = cx
                .background_spawn(async move {
                    match harness {
                        AgentHarness::Codex => codex_models(&config)
                            .map(|list| list.into_iter().map(|m| (m.slug, m.display_name)).collect()),
                        AgentHarness::Antigravity => antigravity_models(&config)
                            .map(|list| list.into_iter().map(|m| (m.slug, m.display_name)).collect()),
                        AgentHarness::Claude => Ok(Vec::new()),
                    }
                })
                .await;
            _ = this.update(cx, |this, cx| {
                if let Err(error) = &models {
                    log_line!("rushes: couldn't list {} models: {error}", harness.label());
                }
                this.catalogs.insert(harness, (command, models));
                this.catalog_tasks.remove(&harness);
                cx.notify();
            });
        });
        self.catalog_tasks.insert(harness, task);
    }

    fn on_settings_changed(&mut self, cx: &mut Context<Self>) {
        let s = &self.state.read(cx).settings().pipeline;
        let changed = self.checked.as_ref().is_none_or(|c| {
            c.agent_command != s.agent_command
                || c.codex_command != s.codex_command
                || c.antigravity_command != s.antigravity_command
                || c.agent_harness != s.agent_harness
        });
        if changed {
            self.refresh_doctor(cx);
        }
    }

    fn agent_config(&self, settings: &PipelineSettings) -> AgentConfig {
        let mut env = self.agent_env.clone();
        let has_key = env.iter().any(|(k, v)| k == ELEVENLABS_KEY && !v.trim().is_empty())
            || std::env::var(ELEVENLABS_KEY).is_ok_and(|v| !v.trim().is_empty());
        if !has_key
            && let Some(key) = read_elevenlabs_key(&data_dir())
        {
            env.push((ELEVENLABS_KEY.to_owned(), key));
        }
        agent_config(settings, env)
    }

    fn report(&self, error: impl fmt::Display, cx: &mut Context<Self>) {
        let msg = SharedString::from(error.to_string());
        self.state.update(cx, |_, cx| cx.emit(AppEvent::Error(msg)));
    }
}

pub(crate) fn agent_config(settings: &PipelineSettings, env: Vec<(String, String)>) -> AgentConfig {
    let (kind, command, default, model) = match settings.agent_harness {
        AgentHarness::Claude => (AgentKind::Claude, &settings.agent_command, DEFAULT_AGENT_COMMAND, &settings.model),
        AgentHarness::Codex => {
            (AgentKind::Codex, &settings.codex_command, DEFAULT_CODEX_COMMAND, &settings.codex_model)
        }
        AgentHarness::Antigravity => (
            AgentKind::Antigravity,
            &settings.antigravity_command,
            DEFAULT_ANTIGRAVITY_COMMAND,
            &settings.antigravity_model,
        ),
    };
    AgentConfig {
        kind,
        command: command_path(command, Path::new(default)),
        model: model.as_deref().map(str::trim).filter(|m| !m.is_empty()).map(str::to_owned),
        env,
    }
}

pub(crate) fn command_path(command: &str, default: &Path) -> PathBuf {
    match command.trim() {
        "" => default.to_owned(),
        path if path.starts_with('~') => expand_user_path(path).unwrap_or_else(|_| PathBuf::from(path)),
        cmd => PathBuf::from(cmd),
    }
}

fn send(events: &UnboundedSender<AgentMessage>, message: AgentMessage) {
    _ = events.unbounded_send(message);
}

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn kept_cuts_in(entries: &[TimelineEntry]) -> impl Iterator<Item = PathBuf> + '_ {
    entries.iter().filter_map(|e| match &e.event {
        LogEvent::Marker(RunMarker { kind: MarkerKind::CutKept, cut }) => cut.clone(),
        _ => None,
    })
}

fn unfinished_status(phase: Option<PhaseKind>, run: &PipelineRun, failed: bool) -> RunStatus {
    if run.output.is_some() {
        RunStatus::Succeeded
    } else if phase == Some(PhaseKind::Revise) && run.summary.is_some() {
        RunStatus::AwaitingApproval
    } else if failed {
        RunStatus::Failed
    } else {
        RunStatus::Cancelled
    }
}

fn point_at_kept_cut(summary: &str, footage_dir: &Path, kept: &Path) -> String {
    match kept.strip_prefix(footage_dir) {
        Ok(rel) if rel != Path::new("edit/final.mp4") => summary.replace("edit/final.mp4", &rel.to_string_lossy()),
        _ => summary.to_owned(),
    }
}

fn agent_error(text: &str) -> String {
    match text {
        "error_max_turns" => "It reached its turn limit.".to_owned(),
        "error_during_execution" => "It hit an error while it worked.".to_owned(),
        text => sentence(text),
    }
}

fn pipeline_problem(error: &PipelineError) -> String {
    match error {
        PipelineError::AgentNotFound(cmd) => {
            format!("Couldn’t find the agent command “{}”. Check Settings > AI editing.", cmd.display())
        }
        PipelineError::FootageNotFound(dir) => format!("The footage folder {} is missing.", dir.display()),
        PipelineError::Spawn { .. } => "Couldn’t start the agent. Check Settings > AI editing.".to_owned(),
        _ => "Something went wrong while the agent worked. Try again.".to_owned(),
    }
}

fn tool_server() -> ToolServer {
    let program = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rushes"));
    ToolServer { program, args: vec![super::EDIT_TOOLS_COMMAND.to_owned()] }
}

fn has_footage(dir: &Path) -> bool {
    media::list_footage(dir).is_ok_and(|files| files.iter().any(|f| matches!(f.kind, MediaKind::Video | MediaKind::Audio)))
}

fn revision_brief(brief: &str, feedback: &str) -> String {
    format!(
        "You were planning this edit in this session; any strategy is also in ./edit/project.md. \
         The creator asks for these changes:\n\n{}\n\nRevise the strategy accordingly. The original brief was:\n\n{}",
        feedback.trim(),
        brief.trim()
    )
}

fn continuation_brief(brief: &str, feedback: &str) -> String {
    let (feedback, brief) = (feedback.trim(), brief.trim());
    if brief.is_empty() {
        return feedback.to_owned();
    }
    if feedback.is_empty() {
        return brief.to_owned();
    }
    format!(
        "Continue this edit in a fresh session (earlier notes/transcripts are in ./edit/). \
         The creator asks for these changes:\n\n{feedback}\n\nThe original brief was:\n\n{brief}"
    )
}

fn fresh_feedback_message(brief: &str, feedback: &str) -> String {
    let (feedback, brief) = (feedback.trim(), brief.trim());
    if brief.is_empty() {
        return feedback.to_owned();
    }
    format!("{feedback}\n\nFor context (this is a fresh session), the original brief was:\n\n{brief}")
}

fn failure_text(message: &str, stderr_tail: &[String]) -> String {
    if stderr_tail.is_empty() {
        message.to_owned()
    } else {
        format!("{message}{STDERR_SEPARATOR}{}", stderr_tail.join("\n"))
    }
}

pub fn split_failure(error: &str) -> (&str, Option<&str>) {
    match error.split_once(STDERR_SEPARATOR) {
        Some((msg, tail)) => (msg, Some(tail)),
        None => (error, None),
    }
}
