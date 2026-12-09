//! [`PublishAssistant`]: AI details writer and multi-turn Codex thumbnail chat.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui_kit::{App, AppContext as _, Context, Entity, EventEmitter, Global, SharedString, Subscription};
use rushes_core::document::to_markdown;
use rushes_core::media::{self, MediaKind};
use rushes_core::{DocumentKind, Video, VideoFormat, VideoId};
use rushes_pipeline::{
    AgentConfig, AgentEvent, AgentKind, DEFAULT_CODEX_COMMAND, DetailsRequest, KILL_GRACE, PipelineError,
    ThumbnailOutcome, ThumbnailRequest, VideoDetails, WrittenDetails, generate_thumbnails, has_transcript,
    read_edit_notes, read_transcript, write_details,
};
use serde::{Deserialize, Serialize};

use super::chapters::{chapter_span, insert_chapters};
use super::rules::{DESCRIPTION_MAX_BYTES, fit_details};
use crate::ai_edit::{agent_config, command_path};
use crate::state::{AppEvent, AppState};
use crate::ui::sentence;

const QUIT_MARGIN: Duration = Duration::from_secs(1);
const CHATS_KEY: &str = "publish.thumbnail_chats";

#[derive(Clone, Debug, PartialEq)]
pub enum DetailsJob {
    Writing,
    Failed(SharedString),
    Written(VideoDetails),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ThumbnailJob {
    Working { activity: Option<SharedString> },
    Failed(SharedString),
    StoppedEarly(SharedString),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    Creator,
    Codex,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: u32,
    pub role: ChatRole,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ThumbnailChat {
    pub session_id: Option<String>,
    pub messages: Vec<ChatMessage>,
}

impl ThumbnailChat {
    fn push(&mut self, role: ChatRole, text: String, images: Vec<PathBuf>, problem: Option<String>) {
        let id = self.messages.last().map_or(1, |m| m.id + 1);
        self.messages.push(ChatMessage { id, role, text, images, problem });
    }

    fn last_drawn(&self) -> Vec<PathBuf> {
        self.messages
            .iter()
            .rev()
            .find(|m| m.role == ChatRole::Codex)
            .map(|m| m.images.clone())
            .unwrap_or_default()
    }

    pub fn unanswered(&self) -> bool {
        self.messages.last().is_some_and(|m| m.role == ChatRole::Creator)
    }
}

#[derive(Serialize, Deserialize)]
struct StoredChat {
    video_id: VideoId,
    #[serde(flatten)]
    chat: ThumbnailChat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DetailSources {
    pub script: bool,
    pub transcript: bool,
}

impl DetailSources {
    pub fn any(self) -> bool {
        self.script || self.transcript
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssistError {
    VideoNotFound,
    AlreadyRunning,
    NothingToWriteFrom,
    NoMediaFolder,
    Spawn(String),
}

impl std::fmt::Display for AssistError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::VideoNotFound => write!(f, "This video no longer exists."),
            Self::AlreadyRunning => write!(f, "This is running already. Wait for it to finish or cancel it."),
            Self::NothingToWriteFrom => write!(f, "Write the script first, or run an AI edit to transcribe the footage."),
            Self::NoMediaFolder => write!(f, "Couldn’t create the video’s media folder. Check Settings."),
            Self::Spawn(_) => write!(f, "Couldn’t start the agent. Try again."),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssistEvent {
    ThumbnailsDrawn(VideoId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Work {
    Details,
    Thumbnails,
}

struct Worker {
    cancel: Arc<AtomicBool>,
    stopped: mpsc::Receiver<()>,
}

enum Message<T> {
    Event(AgentEvent),
    Finished(Result<T, PipelineError>),
}

pub struct PublishAssistant {
    state: Entity<AppState>,
    details: HashMap<VideoId, DetailsJob>,
    thumbnails: HashMap<VideoId, ThumbnailJob>,
    workers: HashMap<(VideoId, Work), Worker>,
    instructions: HashMap<VideoId, String>,
    chats: HashMap<VideoId, ThumbnailChat>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AssistEvent> for PublishAssistant {}

struct GlobalPublishAssistant(Entity<PublishAssistant>);
impl Global for GlobalPublishAssistant {}

impl PublishAssistant {
    pub fn init(state: Entity<AppState>, cx: &mut App) -> Entity<Self> {
        let assistant = cx.new(|cx| {
            let subscriptions = vec![
                cx.subscribe(&state, |this: &mut Self, _, event: &AppEvent, cx| {
                    if *event == AppEvent::DataChanged {
                        this.forget_deleted_videos(cx);
                    }
                }),
                cx.on_app_quit(|this: &mut Self, _| {
                    this.stop_all();
                    async {}
                }),
            ];
            let mut assistant = Self {
                state,
                details: HashMap::new(),
                thumbnails: HashMap::new(),
                workers: HashMap::new(),
                instructions: HashMap::new(),
                chats: HashMap::new(),
                _subscriptions: subscriptions,
            };
            assistant.load_chats(cx);
            assistant
        });
        cx.set_global(GlobalPublishAssistant(assistant.clone()));
        assistant
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalPublishAssistant>().map(|g| g.0.clone())
    }

    fn is_cancelling(&self, video_id: VideoId, work: Work) -> bool {
        self.workers.get(&(video_id, work)).is_some_and(|w| w.cancel.load(Ordering::SeqCst))
    }

    fn cancel(&mut self, video_id: VideoId, work: Work, cx: &mut Context<Self>) {
        if let Some(worker) = self.workers.get(&(video_id, work)) {
            worker.cancel.store(true, Ordering::SeqCst);
            cx.notify();
        }
    }

    fn stop_all(&mut self) {
        for worker in self.workers.values() {
            worker.cancel.store(true, Ordering::SeqCst);
        }
        let deadline = Instant::now() + KILL_GRACE + QUIT_MARGIN;
        for worker in self.workers.values() {
            _ = worker.stopped.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
    }

    fn forget_deleted_videos(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let gone: Vec<VideoId> = self
            .details
            .keys()
            .chain(self.thumbnails.keys())
            .chain(self.chats.keys())
            .copied()
            .filter(|id| state.video(*id).is_none())
            .collect();
        let before = self.chats.len();
        for video_id in gone {
            for work in [Work::Details, Work::Thumbnails] {
                if let Some(w) = self.workers.remove(&(video_id, work)) {
                    w.cancel.store(true, Ordering::SeqCst);
                }
            }
            self.details.remove(&video_id);
            self.thumbnails.remove(&video_id);
            self.chats.remove(&video_id);
        }
        if self.chats.len() != before {
            self.save_chats(cx);
        }
    }

    fn spawn<T: Send + 'static>(
        &mut self,
        video_id: VideoId,
        work: Work,
        run: impl FnOnce(&mut dyn FnMut(&AgentEvent), &AtomicBool) -> Result<T, PipelineError> + Send + 'static,
        on_event: fn(&mut Self, VideoId, AgentEvent, &mut Context<Self>),
        on_finished: fn(&mut Self, VideoId, Result<T, PipelineError>, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Result<(), AssistError> {
        let (sender, mut receiver) = unbounded();
        let (stopped_tx, stopped) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = cancel.clone();
        let name = match work {
            Work::Details => "publish-details",
            Work::Thumbnails => "publish-thumbnails",
        };
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let result = run(&mut |event| send(&sender, Message::Event(event.clone())), &thread_cancel);
                send(&sender, Message::Finished(result));
                _ = stopped_tx.send(());
            })
            .map_err(|e| AssistError::Spawn(e.to_string()))?;
        self.workers.insert((video_id, work), Worker { cancel, stopped });
        cx.spawn(async move |this, cx| {
            while let Some(message) = receiver.next().await {
                let handled = this.update(cx, |this, cx| match message {
                    Message::Event(event) => on_event(this, video_id, event, cx),
                    Message::Finished(result) => {
                        this.workers.remove(&(video_id, work));
                        on_finished(this, video_id, result, cx);
                        cx.notify();
                    }
                });
                if handled.is_err() {
                    break;
                }
            }
        })
        .detach();
        Ok(())
    }

    pub fn details(&self, video_id: VideoId) -> Option<&DetailsJob> {
        self.details.get(&video_id)
    }

    pub fn is_cancelling_details(&self, video_id: VideoId) -> bool {
        self.is_cancelling(video_id, Work::Details)
    }

    pub fn last_instructions(&self, video_id: VideoId) -> &str {
        self.instructions.get(&video_id).map_or("", String::as_str)
    }

    pub fn write_details(&mut self, video_id: VideoId, instructions: String, cx: &mut Context<Self>) -> Result<(), AssistError> {
        if self.workers.contains_key(&(video_id, Work::Details)) {
            return Err(AssistError::AlreadyRunning);
        }
        let state = self.state.read(cx);
        let video = state.video(video_id).cloned().ok_or(AssistError::VideoNotFound)?;
        let script = script_markdown(state, video_id);
        let footage_dir = media::footage_dir(&video);
        if script.trim().is_empty() && !footage_dir.as_deref().is_some_and(has_transcript) {
            return Err(AssistError::NothingToWriteFrom);
        }
        let config = agent_config(&state.settings().pipeline, Vec::new());
        let publish = &video.publish;
        let request = DetailsRequest {
            video_title: video.title.clone(),
            short: video.format == VideoFormat::Short,
            script,
            transcript: None,
            edit_notes: None,
            current: VideoDetails {
                title: publish.title.clone(),
                description: publish.description.clone(),
                tags: publish.tags.clone(),
            },
            instructions: instructions.trim().to_owned(),
        };
        let cwd = video.folder.clone().filter(|f| f.is_dir()).unwrap_or_else(std::env::temp_dir);
        self.spawn(
            video_id,
            Work::Details,
            move |on_event, cancel| {
                let request = DetailsRequest {
                    transcript: footage_dir.as_deref().and_then(read_transcript),
                    edit_notes: footage_dir.as_deref().and_then(read_edit_notes),
                    ..request
                };
                write_details(&config, &cwd, &request, on_event, cancel)
            },
            |_, _, _, _| {},
            Self::on_details_written,
            cx,
        )?;
        self.instructions.insert(video_id, instructions);
        self.details.insert(video_id, DetailsJob::Writing);
        cx.notify();
        Ok(())
    }

    pub fn cancel_details(&mut self, video_id: VideoId, cx: &mut Context<Self>) {
        self.cancel(video_id, Work::Details, cx);
    }

    fn on_details_written(&mut self, video_id: VideoId, result: Result<WrittenDetails, PipelineError>, cx: &mut Context<Self>) {
        let written = match result {
            Ok(written) => written,
            Err(PipelineError::Cancelled) => {
                self.details.remove(&video_id);
                return;
            }
            Err(error) => {
                log_line!("rushes: writing details failed: {error}");
                let msg = problem_text(&error, "the agent", "Check the agent command in Settings > AI editing.");
                self.details.insert(video_id, DetailsJob::Failed(msg.into()));
                return;
            }
        };
        let Some(mut video) = self.state.read(cx).video(video_id).cloned() else {
            self.details.remove(&video_id);
            return;
        };
        let previous = VideoDetails {
            title: video.publish.title.clone(),
            description: video.publish.description.clone(),
            tags: video.publish.tags.clone(),
        };
        apply_details(&mut video, written.details);
        self.state.update(cx, |s, cx| s.update_video(video, cx));
        self.details.insert(video_id, DetailsJob::Written(previous));
    }

    pub fn undo_details(&mut self, video_id: VideoId, cx: &mut Context<Self>) {
        let Some(DetailsJob::Written(previous)) = self.details.remove(&video_id) else { return };
        if let Some(mut video) = self.state.read(cx).video(video_id).cloned() {
            video.publish.title = previous.title;
            video.publish.description = previous.description;
            video.publish.tags = previous.tags;
            self.state.update(cx, |s, cx| s.update_video(video, cx));
        }
        cx.notify();
    }

    pub fn dismiss_details(&mut self, video_id: VideoId, cx: &mut Context<Self>) {
        if matches!(self.details.get(&video_id), Some(DetailsJob::Failed(_) | DetailsJob::Written(_))) {
            self.details.remove(&video_id);
            cx.notify();
        }
    }

    pub fn thumbnails(&self, video_id: VideoId) -> Option<&ThumbnailJob> {
        self.thumbnails.get(&video_id)
    }

    pub fn is_cancelling_thumbnails(&self, video_id: VideoId) -> bool {
        self.is_cancelling(video_id, Work::Thumbnails)
    }

    pub fn thumbnail_chat(&self, video_id: VideoId) -> Option<&ThumbnailChat> {
        self.chats.get(&video_id)
    }

    pub fn send_thumbnail_message(
        &mut self,
        video_id: VideoId,
        message: String,
        use_frames: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), AssistError> {
        if self.workers.contains_key(&(video_id, Work::Thumbnails)) {
            return Err(AssistError::AlreadyRunning);
        }
        let message = message.trim().to_owned();
        if self.state.read(cx).video(video_id).is_none() {
            return Err(AssistError::VideoNotFound);
        }
        self.state.update(cx, |s, cx| s.ensure_video_folder(video_id, cx)).ok_or(AssistError::NoMediaFolder)?;
        let state = self.state.read(cx);
        let video = state.video(video_id).cloned().ok_or(AssistError::VideoNotFound)?;
        let dir = media::thumbnails_dir(&video).ok_or(AssistError::NoMediaFolder)?;
        let settings = &state.settings().pipeline;
        let config = AgentConfig {
            kind: AgentKind::Codex,
            command: command_path(&settings.codex_command, Path::new(DEFAULT_CODEX_COMMAND)),
            model: None,
            env: Vec::new(),
        };
        let chat = self.chats.get(&video_id).cloned().unwrap_or_default();
        let request = ThumbnailRequest {
            dir,
            session_id: chat.session_id.clone(),
            video_title: video.upload_title().trim().to_owned(),
            short: video.format == VideoFormat::Short,
            script: script_markdown(state, video_id),
            message: message.clone(),
            frames_from: None,
            last_drawn: chat.last_drawn(),
        };
        let frames = (use_frames && chat.session_id.is_none()).then(|| (video.publish.file.clone(), media::footage_dir(&video)));
        self.spawn(
            video_id,
            Work::Thumbnails,
            move |on_event, cancel| {
                let request = ThumbnailRequest {
                    frames_from: frames.and_then(|(file, footage)| frame_source(file, footage)),
                    ..request
                };
                generate_thumbnails(&config, &request, on_event, cancel)
            },
            Self::on_thumbnail_event,
            Self::on_thumbnail_reply,
            cx,
        )?;
        self.update_chat(video_id, cx, |chat| chat.push(ChatRole::Creator, message, Vec::new(), None));
        self.thumbnails.insert(video_id, ThumbnailJob::Working { activity: None });
        cx.notify();
        Ok(())
    }

    pub fn cancel_thumbnails(&mut self, video_id: VideoId, cx: &mut Context<Self>) {
        self.cancel(video_id, Work::Thumbnails, cx);
    }

    pub fn new_thumbnail_chat(&mut self, video_id: VideoId, cx: &mut Context<Self>) {
        if self.workers.contains_key(&(video_id, Work::Thumbnails)) {
            return;
        }
        self.thumbnails.remove(&video_id);
        if self.chats.remove(&video_id).is_some() {
            self.save_chats(cx);
        }
        cx.notify();
    }

    fn on_thumbnail_event(&mut self, video_id: VideoId, event: AgentEvent, cx: &mut Context<Self>) {
        match event {
            AgentEvent::Init { session_id, .. } if !session_id.is_empty() => {
                if self.chats.get(&video_id).is_some_and(|c| c.session_id.as_ref() != Some(&session_id)) {
                    self.update_chat(video_id, cx, |chat| chat.session_id = Some(session_id));
                }
            }
            AgentEvent::AssistantText { text } => {
                let Some(ThumbnailJob::Working { activity }) = self.thumbnails.get_mut(&video_id) else { return };
                let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
                *activity = (!line.is_empty()).then(|| SharedString::from(line.to_owned()));
                cx.notify();
            }
            _ => {}
        }
    }

    fn on_thumbnail_reply(&mut self, video_id: VideoId, result: Result<ThumbnailOutcome, PipelineError>, cx: &mut Context<Self>) {
        if self.state.read(cx).video(video_id).is_none() {
            return;
        }
        match result {
            Ok(outcome) => {
                let problem = outcome.problem.map(|p| sentence(&p));
                match &problem {
                    Some(p) => self.thumbnails.insert(video_id, ThumbnailJob::StoppedEarly(p.into())),
                    None => self.thumbnails.remove(&video_id),
                };
                self.update_chat(video_id, cx, |chat| {
                    if outcome.session_id.is_some() {
                        chat.session_id = outcome.session_id;
                    }
                    chat.push(ChatRole::Codex, outcome.reply.trim().to_owned(), outcome.made, problem);
                });
                cx.emit(AssistEvent::ThumbnailsDrawn(video_id));
            }
            Err(PipelineError::Cancelled) => {
                self.thumbnails.remove(&video_id);
            }
            Err(error) => {
                log_line!("rushes: thumbnail chat failed: {error}");
                let problem = problem_text(
                    &error,
                    "Codex",
                    "Install the Codex CLI and sign in, or set the Codex command in Settings > AI editing.",
                );
                self.update_chat(video_id, cx, |chat| {
                    if matches!(error, PipelineError::SessionNotFound(_)) {
                        chat.session_id = None;
                    }
                    chat.push(ChatRole::Codex, String::new(), Vec::new(), Some(problem.clone()));
                });
                self.thumbnails.insert(video_id, ThumbnailJob::Failed(problem.into()));
            }
        }
    }

    pub fn dismiss_thumbnails(&mut self, video_id: VideoId, cx: &mut Context<Self>) {
        if matches!(self.thumbnails.get(&video_id), Some(ThumbnailJob::Failed(_) | ThumbnailJob::StoppedEarly(_))) {
            self.thumbnails.remove(&video_id);
            cx.notify();
        }
    }

    fn update_chat(&mut self, video_id: VideoId, cx: &mut Context<Self>, change: impl FnOnce(&mut ThumbnailChat)) {
        change(self.chats.entry(video_id).or_default());
        self.save_chats(cx);
        cx.notify();
    }

    fn load_chats(&mut self, cx: &mut Context<Self>) {
        if let Ok(Some(stored)) = self.state.read(cx).read_setting::<Vec<StoredChat>>(CHATS_KEY) {
            let state = self.state.read(cx);
            self.chats = stored
                .into_iter()
                .filter(|s| state.video(s.video_id).is_some())
                .map(|s| (s.video_id, s.chat))
                .collect();
        }
    }

    fn save_chats(&mut self, cx: &mut Context<Self>) {
        let mut stored: Vec<StoredChat> = self
            .chats
            .iter()
            .filter(|(_, c)| !c.messages.is_empty() || c.session_id.is_some())
            .map(|(id, c)| StoredChat { video_id: *id, chat: c.clone() })
            .collect();
        stored.sort_by_key(|s| s.video_id);
        self.state.update(cx, |s, cx| s.save_setting(CHATS_KEY, &stored, cx));
    }
}

fn send<T>(sender: &UnboundedSender<Message<T>>, message: Message<T>) {
    _ = sender.unbounded_send(message);
}

fn script_markdown(state: &AppState, video_id: VideoId) -> String {
    state
        .documents(video_id)
        .iter()
        .find(|d| d.kind == DocumentKind::Script)
        .map(|s| to_markdown(&s.blocks))
        .unwrap_or_default()
}

fn frame_source(file: Option<PathBuf>, footage_dir: Option<PathBuf>) -> Option<PathBuf> {
    file.filter(|f| f.is_file()).or_else(|| {
        media::list_footage(&footage_dir?).ok()?.into_iter().find(|f| f.kind == MediaKind::Video).map(|f| f.path)
    })
}

fn apply_details(video: &mut Video, written: VideoDetails) {
    let publish = &mut video.publish;
    let chapters = chapter_span(&publish.description).map(|s| publish.description[s].to_owned());
    let room = chapters.as_ref().map_or(DESCRIPTION_MAX_BYTES, |l| DESCRIPTION_MAX_BYTES.saturating_sub(l.len() + 2));
    let mut details = fit_details(written, room);
    if let Some(list) = chapters
        && !details.description.contains(&list)
    {
        details.description = insert_chapters(&details.description, &list);
    }
    publish.title = details.title;
    publish.description = details.description;
    publish.tags = details.tags;
}

fn problem_text(error: &PipelineError, who: &str, fix: &str) -> String {
    match error {
        PipelineError::AgentNotFound(cmd) => format!("Couldn’t find {who} at “{}”. {fix}", cmd.display()),
        PipelineError::Spawn { .. } => format!("Couldn’t start {who}. {fix}"),
        PipelineError::SessionNotFound(_) => {
            "Codex no longer remembers this chat, so your next message starts a new one.".to_owned()
        }
        PipelineError::AgentFailed { message, stderr_tail, .. } => {
            let detail = stderr_tail.iter().rev().map(String::as_str).map(str::trim).find(|l| !l.is_empty());
            sentence(detail.unwrap_or(message))
        }
        other => sentence(&other.to_string()),
    }
}
