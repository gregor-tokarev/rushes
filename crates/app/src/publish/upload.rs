//! Resumable YouTube uploads and post-upload processing polling.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{Local, Utc};
use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::component::button::Button;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, AppContext as _, Context, SharedString};
use rushes_core::{
    FileStamp, Privacy, UploadId, UploadJob, UploadStatus, Video, VideoId, VideoStatus, YoutubeDetails, YoutubeLink,
};
use rushes_youtube::{
    Error as YoutubeError, ProcessingStatus, UploadProgress, UploadStatus as YoutubeUploadStatus, UploadedVideo,
    VideoInfo, VideoMetadata, YoutubeClient,
};

use super::rules::{self, AccountAccess, BlockingReason};
use super::service::{YoutubeEvent, YoutubeService, describe_error, report_problem};
use crate::state::Problem;
use crate::ui::push_notification;

pub const INTERRUPTED_RESUMABLE: &str = "Interrupted — you can resume";
pub const INTERRUPTED: &str = "Interrupted before the upload started";
pub const UPLOAD_FILE_LOCKED: &str = "The upload file can’t change while the video uploads. Cancel the upload first.";
pub const UPLOAD_ACCOUNT_LOCKED: &str = "The account can’t change while the video uploads. Cancel the upload first.";

const PROCESSING_POLL_INTERVAL: Duration = Duration::from_secs(5);
const PROCESSING_POLLS: usize = 24;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const PERSISTED_STEPS: f32 = 10.0;

#[derive(Clone, Debug)]
pub struct Transfer {
    sent: u64,
    total: u64,
    started: Instant,
}

impl Transfer {
    pub fn new(total: u64) -> Self {
        Self { sent: 0, total, started: Instant::now() }
    }

    pub fn sent(&self) -> u64 {
        self.sent
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn fraction(&self) -> f32 {
        if self.total == 0 { 0.0 } else { (self.sent as f64 / self.total as f64).clamp(0.0, 1.0) as f32 }
    }

    pub fn bytes_per_second(&self) -> Option<f64> {
        let elapsed = self.started.elapsed().as_secs_f64();
        (elapsed >= 0.5 && self.sent > 0).then(|| self.sent as f64 / elapsed)
    }

    pub fn eta(&self) -> Option<Duration> {
        let speed = self.bytes_per_second().filter(|s| *s > 0.0)?;
        Some(Duration::from_secs_f64(self.total.saturating_sub(self.sent) as f64 / speed))
    }
}

pub fn format_eta(eta: Duration) -> String {
    let secs = eta.as_secs();
    match secs {
        0..60 => format!("{} s left", secs.max(1)),
        60..3600 => format!("about {} min left", secs.div_ceil(60)),
        _ => format!("about {} h {} min left", secs / 3600, secs % 3600 / 60),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadError {
    Blocked(Vec<BlockingReason>),
    UnknownVideo,
    UnknownUpload,
    AlreadyUploading,
    NotResumable,
    FileChanged,
    Storage,
}

impl fmt::Display for UploadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Blocked(reasons) => {
                write!(f, "{}", reasons.iter().map(ToString::to_string).collect::<Vec<_>>().join(" "))
            }
            Self::UnknownVideo => write!(f, "This video no longer exists."),
            Self::UnknownUpload => write!(f, "This upload no longer exists."),
            Self::AlreadyUploading => write!(f, "This video is already uploading."),
            Self::NotResumable => write!(f, "This upload can’t be resumed. Upload the video again."),
            Self::FileChanged => write!(f, "The chosen file changed since this upload started. Start a new upload."),
            Self::Storage => write!(f, "Couldn’t save the upload."),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessingOutcome {
    Processing,
    Ready,
    StillProcessing,
}

pub(super) struct ActiveUpload {
    cancel: Arc<AtomicBool>,
    client: Arc<YoutubeClient>,
    transfer: Transfer,
    resumed: bool,
}

impl ActiveUpload {
    pub(super) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

enum Request {
    Upload(Box<VideoMetadata>),
    Resume(String),
}

enum UploadMessage {
    Started(String),
    Progress { sent: u64, total: u64 },
    Finished(Result<UploadedVideo, YoutubeError>),
}

impl YoutubeService {
    pub fn jobs(&self) -> &[UploadJob] {
        &self.jobs
    }

    pub fn job(&self, id: UploadId) -> Option<&UploadJob> {
        self.jobs.iter().find(|j| j.id == id)
    }

    pub fn latest_job(&self, video_id: VideoId) -> Option<&UploadJob> {
        self.jobs.iter().find(|j| j.video_id == video_id)
    }

    pub fn transfer(&self, id: UploadId) -> Option<&Transfer> {
        self.active.get(&id).map(|u| &u.transfer)
    }

    pub fn is_active(&self, id: UploadId) -> bool {
        self.active.contains_key(&id)
    }

    pub fn progress(&self, id: UploadId) -> Option<f32> {
        self.active.get(&id).map(|u| u.transfer.fraction())
    }

    pub fn is_cancelling(&self, id: UploadId) -> bool {
        self.active.get(&id).is_some_and(|u| u.cancel.load(Ordering::Relaxed))
    }

    pub fn active_upload_count(&self) -> usize {
        self.active.len()
    }

    pub fn processing(&self, id: UploadId) -> Option<ProcessingOutcome> {
        self.outcomes.get(&id).copied()
    }

    pub fn is_resumable(&self, job: &UploadJob) -> bool {
        job.session_url.is_some()
            && !self.is_active(job.id)
            && matches!(job.status, UploadStatus::Failed { .. } | UploadStatus::Cancelled)
    }

    pub fn blocking_reasons(&self, video_id: VideoId, cx: &App) -> Vec<BlockingReason> {
        let Some(video) = self.state.read(cx).video(video_id) else { return Vec::new() };
        let file_exists = video.publish.file.as_deref().is_some_and(Path::is_file);
        let access = self.account_access_for(video.publish.channel.as_ref().map(|c| c.id.as_str()));
        rules::blocking_reasons(video, access, file_exists, Utc::now())
    }

    fn account_blocker(&self, key: Option<&str>, video: &Video) -> BlockingReason {
        match self.account_access_for(key) {
            AccountAccess::NeedsSignIn => BlockingReason::NeedsSignIn,
            AccountAccess::SigningIn => BlockingReason::SigningIn,
            AccountAccess::Gone => BlockingReason::AccountGone(
                video.publish.channel.as_ref().map_or_else(|| "The chosen account".to_owned(), |c| c.name.clone()),
            ),
            _ => BlockingReason::NotConnected,
        }
    }

    pub fn start_upload(&mut self, video_id: VideoId, cx: &mut Context<Self>) -> Result<UploadId, UploadError> {
        let video = self.state.read(cx).video(video_id).cloned().ok_or(UploadError::UnknownVideo)?;
        if self.is_uploading_any(&[video_id]) {
            return Err(UploadError::AlreadyUploading);
        }
        let reasons = self.blocking_reasons(video_id, cx);
        if !reasons.is_empty() {
            return Err(UploadError::Blocked(reasons));
        }
        let channel = self.channel_for(&video);
        let client = channel.as_deref().and_then(|k| self.client_for(k));
        let (Some(channel), Some(client), Some(file)) = (channel, client, video.publish.file.clone()) else {
            let key = video.publish.channel.as_ref().map(|c| c.id.as_str());
            return Err(UploadError::Blocked(vec![self.account_blocker(key, &video)]));
        };
        let stamp = file_stamp(&file).ok_or(UploadError::Blocked(vec![BlockingReason::FileMissing]))?;
        let now = Utc::now();
        let job = UploadJob {
            id: UploadId::new(),
            video_id,
            file: file.clone(),
            file_stamp: Some(stamp),
            status: UploadStatus::Pending,
            session_url: None,
            channel: Some(channel.clone()),
            created_at: now,
            updated_at: now,
        };
        if !self.state.update(cx, |s, cx| s.insert_upload(job.clone(), cx)) {
            return Err(UploadError::Storage);
        }
        self.jobs.insert(0, job.clone());
        if video.publish.channel.is_none() {
            self.choose_channel(video_id, &channel, cx);
        }
        // Drop old resumable sessions for this video.
        let old: Vec<UploadId> = self
            .jobs
            .iter()
            .filter(|j| j.video_id == video_id && j.id != job.id && self.is_resumable(j))
            .map(|j| j.id)
            .collect();
        for id in old {
            self.update_job(id, cx, |j| j.session_url = None);
        }
        self.jobs_changed(cx);
        self.spawn_transfer(job.id, client, file, stamp.size, Request::Upload(Box::new(rules::metadata(&video))), cx);
        Ok(job.id)
    }

    pub fn resume_upload(&mut self, id: UploadId, cx: &mut Context<Self>) -> Result<(), UploadError> {
        let job = self.job(id).cloned().ok_or(UploadError::UnknownUpload)?;
        if self.is_uploading_any(&[job.video_id]) {
            return Err(UploadError::AlreadyUploading);
        }
        let Some(session_url) = job.session_url.clone().filter(|_| self.is_resumable(&job)) else {
            return Err(UploadError::NotResumable);
        };
        let video = self.state.read(cx).video(job.video_id).cloned().ok_or(UploadError::UnknownVideo)?;
        let channel = job.channel.clone().or_else(|| self.channel_for(&video));
        let Some((channel, client)) = channel.and_then(|k| Some((k.clone(), self.client_for(&k)?))) else {
            let key = job.channel.as_deref().or(video.publish.channel.as_ref().map(|c| c.id.as_str()));
            return Err(UploadError::Blocked(vec![self.account_blocker(key, &video)]));
        };
        if video.publish.file.as_ref() != Some(&job.file) {
            self.update_job(id, cx, |j| j.session_url = None);
            return Err(UploadError::FileChanged);
        }
        let stamp = file_stamp(&job.file).ok_or(UploadError::Blocked(vec![BlockingReason::FileMissing]))?;
        if job.file_stamp.is_some_and(|recorded| recorded != stamp) {
            self.update_job(id, cx, |j| j.session_url = None);
            return Err(UploadError::FileChanged);
        }
        if self.spawn_transfer(id, client, job.file, stamp.size, Request::Resume(session_url), cx) {
            self.update_job(id, cx, |j| {
                j.status = UploadStatus::Uploading { sent: 0, total: stamp.size };
                j.channel = Some(channel);
            });
        }
        Ok(())
    }

    pub fn cancel_upload(&mut self, id: UploadId, cx: &mut Context<Self>) {
        if let Some(upload) = self.active.get(&id) {
            upload.cancel();
            cx.notify();
        }
    }

    fn spawn_transfer(
        &mut self,
        id: UploadId,
        client: Arc<YoutubeClient>,
        file: PathBuf,
        total: u64,
        request: Request,
        cx: &mut Context<Self>,
    ) -> bool {
        let cancel = Arc::new(AtomicBool::new(false));
        let (sender, mut messages) = mpsc::unbounded();
        let resumed = matches!(request, Request::Resume(_));
        let (w_client, w_cancel) = (client.clone(), cancel.clone());
        if let Err(error) = thread::Builder::new()
            .name("youtube-upload".into())
            .spawn(move || transfer_file(&w_client, &file, &request, &w_cancel, &sender))
        {
            log_line!("rushes: couldn't start upload thread: {error}");
            self.update_job(id, cx, |j| j.status = UploadStatus::Failed { error: "Couldn’t start upload.".to_owned() });
            return false;
        }
        self.active.insert(id, ActiveUpload { cancel, client, transfer: Transfer::new(total), resumed });
        cx.spawn(async move |this, cx| {
            while let Some(msg) = messages.next().await {
                if this.update(cx, |this, cx| this.on_upload_message(id, msg, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.emit(YoutubeEvent::UploadsChanged);
        cx.notify();
        true
    }

    fn on_upload_message(&mut self, id: UploadId, message: UploadMessage, cx: &mut Context<Self>) {
        match message {
            UploadMessage::Started(session_url) => {
                let (sent, total) = self.transfer(id).map_or((0, 0), |t| (t.sent(), t.total()));
                self.update_job(id, cx, |j| {
                    j.session_url = Some(session_url);
                    j.status = UploadStatus::Uploading { sent, total };
                });
            }
            UploadMessage::Progress { sent, total } => {
                let Some(upload) = self.active.get_mut(&id) else { return };
                let before = (upload.transfer.fraction() * PERSISTED_STEPS).floor();
                upload.transfer.sent = sent;
                upload.transfer.total = total;
                if (upload.transfer.fraction() * PERSISTED_STEPS).floor() > before && sent < total {
                    self.update_job(id, cx, |j| j.status = UploadStatus::Uploading { sent, total });
                }
                cx.notify();
            }
            UploadMessage::Finished(result) => {
                let Some(upload) = self.active.remove(&id) else { return };
                if self.job(id).is_none() {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(video) => self.on_uploaded(id, video, upload.client, cx),
                    Err(YoutubeError::Cancelled { session_url }) => self.update_job(id, cx, |j| {
                        j.status = UploadStatus::Cancelled;
                        j.session_url = session_url.or(j.session_url.take());
                    }),
                    Err(error) => self.on_upload_failed(id, &error, upload.resumed, cx),
                }
            }
        }
    }

    pub(super) fn forget_deleted_videos(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let gone: Vec<UploadId> = self.jobs.iter().filter(|j| state.video(j.video_id).is_none()).map(|j| j.id).collect();
        if gone.is_empty() {
            return;
        }
        for id in &gone {
            if let Some(upload) = self.active.get(id) {
                upload.cancel();
            }
            self.outcomes.remove(id);
            if let Some(UploadStatus::Processing { video_id } | UploadStatus::Done { video_id }) =
                self.job(*id).map(|j| j.status.clone())
            {
                self.sync.remove(&video_id);
            }
        }
        self.jobs.retain(|j| !gone.contains(&j.id));
        cx.emit(YoutubeEvent::UploadsChanged);
        cx.notify();
    }

    pub fn is_uploading_any(&self, video_ids: &[VideoId]) -> bool {
        self.active.keys().any(|id| self.job(*id).is_some_and(|j| video_ids.contains(&j.video_id)))
    }

    fn on_upload_failed(&mut self, id: UploadId, error: &YoutubeError, resumed: bool, cx: &mut Context<Self>) {
        let session_gone = matches!(error, YoutubeError::SessionExpired | YoutubeError::Api { status: 400, .. });
        let message = describe_error(error);
        self.update_job(id, cx, |j| {
            j.status = UploadStatus::Failed { error: message.clone() };
            if session_gone {
                j.session_url = None;
            }
        });
        if error.needs_sign_in()
            && let Some(channel) = self.job(id).and_then(|j| j.channel.clone())
        {
            self.require_sign_in(&channel, cx);
        }
        let title = self.video_title(id, cx);
        let headline = if resumed { "Couldn’t resume" } else { "Couldn’t upload" };
        push_notification(cx, move |_| Notification::error(message).title(format!("{headline} “{title}”")));
    }

    fn on_uploaded(&mut self, id: UploadId, uploaded: UploadedVideo, client: Arc<YoutubeClient>, cx: &mut Context<Self>) {
        let youtube_id = uploaded.id.clone();
        self.update_job(id, cx, |j| j.status = UploadStatus::Processing { video_id: youtube_id.clone() });
        let Some(video_id) = self.job(id).map(|j| j.video_id) else { return };
        let thumbnail = self.state.update(cx, |state, cx| {
            let mut video = state.video(video_id)?.clone();
            let privacy = rules::core_privacy(uploaded.privacy);
            video.youtube = Some(YoutubeLink {
                video_id: uploaded.id.clone(),
                url: uploaded.url.clone(),
                channel_id: uploaded.channel_id.clone(),
                privacy,
                uploaded_at: Utc::now(),
                thumbnail: None,
                publish_at: uploaded.publish_at,
                details: Some(YoutubeDetails {
                    title: uploaded.title.clone(),
                    description: uploaded.description.clone(),
                    tags: uploaded.tags.clone(),
                    category_id: uploaded.category_id.clone(),
                }),
            });
            if let Some(publish_at) = uploaded.publish_at {
                video.status = VideoStatus::Scheduled;
                video.publish_date = Some(publish_at.with_timezone(&Local).date_naive());
            } else if privacy != Privacy::Private {
                video.status = VideoStatus::Published;
            }
            let thumbnail = video.publish.thumbnail.clone();
            state.update_video(video, cx);
            thumbnail
        });

        let title = self.video_title(id, cx);
        let url: SharedString = uploaded.url.clone().into();
        push_notification(cx, move |_| {
            Notification::success(format!("“{title}”"))
                .title("Uploaded to YouTube")
                .action(move |_, _, _| {
                    let url = url.clone();
                    Button::new("open-upload-on-youtube")
                        .label("Open on YouTube")
                        .on_click(move |_, _, cx| cx.open_url(&url))
                })
                .autohide(true)
        });

        if let Some(path) = thumbnail {
            let (c, yid, expected_id) = (client.clone(), youtube_id.clone(), youtube_id.clone());
            cx.spawn(async move |this, cx| {
                let p = path.clone();
                let res = cx.background_spawn(async move { c.set_thumbnail(&yid, &p) }).await;
                _ = this.update(cx, |this, cx| match res {
                    Ok(_) => this.state.update(cx, |state, cx| {
                        if let Some(mut video) = state.video(video_id).cloned()
                            && let Some(link) = video.youtube.as_mut()
                            && link.video_id == expected_id
                        {
                            link.thumbnail = Some(path);
                            state.update_video(video, cx);
                        }
                    }),
                    Err(error) => {
                        let msg = describe_error(&error);
                        push_notification(cx, move |_| {
                            Notification::warning(msg).title("Custom thumbnail wasn’t set")
                        });
                    }
                });
            })
            .detach();
        }
        self.follow_processing(id, client, youtube_id, cx);
    }

    fn follow_processing(&mut self, id: UploadId, client: Arc<YoutubeClient>, youtube_id: String, cx: &mut Context<Self>) {
        self.outcomes.insert(id, ProcessingOutcome::Processing);
        cx.spawn(async move |this, cx| {
            for _ in 0..PROCESSING_POLLS {
                cx.background_executor().timer(PROCESSING_POLL_INTERVAL).await;
                let Ok(started_at) = this.read_with(cx, |this, _| this.current_sync_seq()) else {
                    return;
                };
                let (client, lookup) = (client.clone(), youtube_id.clone());
                let Ok(Some(info)) = cx.background_spawn(async move { client.get_video(&lookup) }).await else {
                    continue;
                };
                let outcome = processed(&info);
                this.update(cx, |this, cx| {
                    if !this.pushed_since(&youtube_id, started_at) {
                        this.remote.insert(info.id.clone(), info);
                        cx.notify();
                    }
                })
                .ok();
                if let Some(outcome) = outcome {
                    this.update(cx, |this, cx| this.finish_processing(id, outcome, cx)).ok();
                    return;
                }
            }
            this.update(cx, |this, cx| this.finish_processing(id, Ok(ProcessingOutcome::StillProcessing), cx)).ok();
        })
        .detach();
    }

    fn finish_processing(&mut self, id: UploadId, outcome: Result<ProcessingOutcome, String>, cx: &mut Context<Self>) {
        match outcome {
            Ok(outcome) => {
                self.outcomes.insert(id, outcome);
                self.update_job(id, cx, |j| {
                    if let UploadStatus::Processing { video_id } = &j.status {
                        j.status = UploadStatus::Done { video_id: video_id.clone() };
                    }
                });
                if let Some(channel) = self.job(id).and_then(|j| j.channel.clone()) {
                    self.refresh_account(&channel, cx);
                }
            }
            Err(error) => {
                self.outcomes.remove(&id);
                self.update_job(id, cx, |j| j.status = UploadStatus::Failed { error });
            }
        }
    }

    pub(super) fn recover_interrupted_uploads(&mut self, cx: &mut Context<Self>) {
        let jobs = match self.state.read(cx).read_uploads() {
            Ok(jobs) => jobs,
            Err(error) => {
                return report_problem(&self.state, Problem::store("Couldn’t load the uploads", &error), cx);
            }
        };
        self.jobs = jobs;
        let mut changed = false;
        for job in &mut self.jobs {
            job.status = match &job.status {
                UploadStatus::Pending | UploadStatus::Uploading { .. } => UploadStatus::Failed {
                    error: if job.session_url.is_some() { INTERRUPTED_RESUMABLE } else { INTERRUPTED }.to_owned(),
                },
                UploadStatus::Processing { video_id } => UploadStatus::Done { video_id: video_id.clone() },
                _ => continue,
            };
            job.updated_at = Utc::now();
            let job = job.clone();
            self.state.update(cx, |s, cx| s.save_upload(job, cx));
            changed = true;
        }
        if changed {
            self.state.update(cx, |s, cx| s.reload(cx));
        }
    }

    pub(super) fn update_job(&mut self, id: UploadId, cx: &mut Context<Self>, change: impl FnOnce(&mut UploadJob)) {
        let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) else { return };
        change(job);
        job.updated_at = Utc::now();
        let job = job.clone();
        self.state.update(cx, |s, cx| s.save_upload(job, cx));
        self.jobs_changed(cx);
    }

    fn jobs_changed(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| s.reload(cx));
        cx.emit(YoutubeEvent::UploadsChanged);
        cx.notify();
    }

    fn video_title(&self, id: UploadId, cx: &App) -> String {
        let title = self.job(id).and_then(|j| self.state.read(cx).video(j.video_id)).map(|v| v.upload_title().trim());
        match title {
            Some(title) if !title.is_empty() => title.to_owned(),
            _ => "Untitled".to_owned(),
        }
    }
}

fn transfer_file(
    client: &YoutubeClient,
    file: &Path,
    request: &Request,
    cancel: &AtomicBool,
    sender: &mpsc::UnboundedSender<UploadMessage>,
) {
    let mut last_progress = Instant::now() - PROGRESS_INTERVAL;
    let mut on_progress = |event: UploadProgress| match event {
        UploadProgress::Started { session_url } => {
            let _ = sender.unbounded_send(UploadMessage::Started(session_url));
        }
        UploadProgress::Bytes { sent, total } => {
            let now = Instant::now();
            if sent == total || now.duration_since(last_progress) >= PROGRESS_INTERVAL {
                last_progress = now;
                let _ = sender.unbounded_send(UploadMessage::Progress { sent, total });
            }
        }
        UploadProgress::Retrying { .. } | UploadProgress::Finished => {}
    };
    let result = match request {
        Request::Upload(metadata) => client.upload_video(file, metadata, &mut on_progress, cancel),
        Request::Resume(session_url) => client.resume_upload(session_url, file, &mut on_progress, cancel),
    };
    let _ = sender.unbounded_send(UploadMessage::Finished(result));
}

fn processed(info: &VideoInfo) -> Option<Result<ProcessingOutcome, String>> {
    match info.upload_status {
        YoutubeUploadStatus::Rejected => {
            Some(Err("YouTube rejected the video. YouTube Studio shows why.".to_owned()))
        }
        YoutubeUploadStatus::Failed => Some(Err("YouTube couldn’t process the video.".to_owned())),
        YoutubeUploadStatus::Deleted => Some(Err("The video was deleted from YouTube.".to_owned())),
        YoutubeUploadStatus::Processed => Some(Ok(ProcessingOutcome::Ready)),
        _ => match info.processing_status {
            Some(ProcessingStatus::Succeeded) => Some(Ok(ProcessingOutcome::Ready)),
            Some(ProcessingStatus::Failed | ProcessingStatus::Terminated) => {
                Some(Err("YouTube couldn’t process the video.".to_owned()))
            }
            _ => None,
        },
    }
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    meta.is_file().then(|| FileStamp { size: meta.len(), modified: meta.modified().ok().map(Into::into) })
}
