//! [`YoutubeService`]: YouTube accounts, OAuth sign-ins, credentials, sync and uploads.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, Utc};
use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, AppContext as _, Context, Entity, EventEmitter, Global, SharedString, Subscription};
use rushes_core::settings::{self, YoutubeSettings as CoreYoutubeSettings};
use rushes_core::{
    Privacy, PublishChannel, UploadId, UploadJob, UploadStatus, Video, VideoId, VideoStatus, YoutubeDetails,
    YoutubeLink,
};
use rushes_youtube::{
    Account, CredentialStore, Credentials, Details, DetailsChange, Error as YoutubeError, MANAGE_SCOPE, SavedLogin,
    VideoInfo, Visibility, YoutubeClient, YoutubeConfig, begin_authorization,
};

use super::rules::{self, AccountAccess};
use super::ui::display_name;
use super::upload::{ActiveUpload, ProcessingOutcome};
use crate::state::{AppEvent, AppState, Problem, Severity};
use crate::ui::{push_notification, sentence};

const ACCOUNTS_DIR: &str = "youtube-accounts";
const LEGACY_CREDENTIALS_FILE: &str = "credentials.json";
const AVATAR_DIR: &str = "avatars";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const CLIENT_ID_SUFFIX: &str = ".apps.googleusercontent.com";
const UPLOAD_SCOPE: &str = "https://www.googleapis.com/auth/youtube.upload";
const AVATAR_TIMEOUT: Duration = Duration::from_secs(15);
const REMOTE_REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const DEFAULT_ACCOUNT_KEY: &str = "youtube.default_account";

#[derive(Clone, Debug, PartialEq)]
pub enum Connection {
    Disconnected,
    Connecting { authorize_url: Option<SharedString> },
    Connected(Account),
    NeedsSignIn(Account),
    Failed(SharedString),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YoutubeEvent {
    ConnectionChanged,
    UploadsChanged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncState {
    Sending,
    Failed(String),
}

pub struct YoutubeAccount {
    account: Account,
    client: Option<Arc<YoutubeClient>>,
    store: CredentialStore,
    signed_in: Arc<AtomicBool>,
    avatar: Option<PathBuf>,
}

impl YoutubeAccount {
    pub fn account(&self) -> &Account {
        &self.account
    }

    pub fn key(&self) -> &str {
        self.account.key()
    }

    pub fn is_connected(&self) -> bool {
        self.client.is_some()
    }

    pub fn avatar(&self) -> Option<&Path> {
        self.avatar.as_deref()
    }

    pub fn name(&self) -> String {
        display_name(&self.account)
    }

    pub fn has_channel(&self) -> bool {
        self.account.channel_id.is_some()
    }

    pub fn publish_channel(&self) -> PublishChannel {
        PublishChannel { id: self.key().to_owned(), name: display_name(&self.account) }
    }
}

pub struct YoutubeService {
    pub(super) state: Entity<AppState>,
    data_dir: PathBuf,
    config: Result<YoutubeConfig, SharedString>,
    accounts: Vec<YoutubeAccount>,
    default_account: Option<String>,
    sign_in: Option<SignIn>,
    sign_in_attempt: u64,
    sign_in_problem: Option<SharedString>,
    pub(super) jobs: Vec<UploadJob>,
    pub(super) active: HashMap<UploadId, ActiveUpload>,
    pub(super) outcomes: HashMap<UploadId, ProcessingOutcome>,
    pub(super) sync: HashMap<String, SyncState>,
    legacy_baselines: HashMap<VideoId, Details>,
    sync_seq: u64,
    last_push_seq: HashMap<String, u64>,
    pub(super) remote: HashMap<String, VideoInfo>,
    gone: HashSet<String>,
    remote_requests: HashSet<String>,
    remote_asked: HashMap<String, Instant>,
    _subscription: Subscription,
}

struct GlobalYoutubeService(Entity<YoutubeService>);
impl Global for GlobalYoutubeService {}
impl EventEmitter<YoutubeEvent> for YoutubeService {}

struct SignIn {
    cancel: Arc<AtomicBool>,
    authorize_url: Option<SharedString>,
    reconnecting: Option<String>,
    for_video: Option<VideoId>,
}

enum SignInStep {
    Opened(String),
    Finished(Box<Result<SignedIn, SignInError>>),
}

enum SignInError {
    Cancelled,
    Denied(String),
    Failed(String),
}

struct SignedIn {
    client: Arc<YoutubeClient>,
    store: CredentialStore,
    signed_in: Arc<AtomicBool>,
    account: Account,
}

impl YoutubeService {
    pub fn init(state: Entity<AppState>, cx: &mut App) {
        let service = cx.new(|cx| Self::new(state, settings::data_dir(), cx));
        cx.set_global(GlobalYoutubeService(service));
    }

    pub fn global(cx: &App) -> Entity<YoutubeService> {
        cx.global::<GlobalYoutubeService>().0.clone()
    }

    pub fn try_global(cx: &App) -> Option<Entity<YoutubeService>> {
        cx.try_global::<GlobalYoutubeService>().map(|g| g.0.clone())
    }

    fn new(state: Entity<AppState>, data_dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let config = youtube_config(&state.read(cx).settings().youtube);
        let subscription = cx.subscribe(&state, |this, _, event: &AppEvent, cx| match event {
            AppEvent::SettingsChanged => this.on_settings_changed(cx),
            AppEvent::DataChanged => {
                this.forget_deleted_videos(cx);
                this.capture_legacy_baselines(cx);
            }
            _ => {}
        });
        let mut service = Self {
            state,
            data_dir,
            config,
            accounts: Vec::new(),
            default_account: None,
            sign_in: None,
            sign_in_attempt: 0,
            sign_in_problem: None,
            jobs: Vec::new(),
            active: HashMap::new(),
            outcomes: HashMap::new(),
            sync: HashMap::new(),
            legacy_baselines: HashMap::new(),
            sync_seq: 0,
            last_push_seq: HashMap::new(),
            remote: HashMap::new(),
            gone: HashSet::new(),
            remote_requests: HashSet::new(),
            remote_asked: HashMap::new(),
            _subscription: subscription,
        };
        let legacy = service.restore_logins(cx);
        service.recover_interrupted_uploads(cx);
        if let Some(key) = legacy {
            service.adopt_legacy_uploads(&key, cx);
        }
        service.seed_legacy_baselines(cx);
        service
    }

    pub fn accounts(&self) -> &[YoutubeAccount] {
        &self.accounts
    }

    pub fn find_account(&self, key: &str) -> Option<&YoutubeAccount> {
        self.accounts.iter().find(|a| a.key() == key)
    }

    fn find_account_mut(&mut self, key: &str) -> Option<&mut YoutubeAccount> {
        self.accounts.iter_mut().find(|a| a.key() == key)
    }

    pub fn default_account(&self) -> Option<&YoutubeAccount> {
        self.default_account.as_deref().and_then(|k| self.find_account(k))
    }

    fn account_or_default(&self, key: Option<&str>) -> Option<&YoutubeAccount> {
        match key {
            Some(key) => self.find_account(key),
            None => self.default_account(),
        }
    }

    pub fn channel_for(&self, video: &Video) -> Option<String> {
        video.publish.channel.as_ref().map(|c| c.id.clone()).or_else(|| self.default_account.clone())
    }

    pub fn connection(&self) -> Connection {
        self.connection_for(None)
    }

    pub fn connection_for(&self, key: Option<&str>) -> Connection {
        let connecting = |s: &SignIn| Connection::Connecting { authorize_url: s.authorize_url.clone() };
        match (self.account_or_default(key), &self.sign_in) {
            (Some(a), Some(s)) if s.reconnecting.as_deref() == Some(a.key()) => connecting(s),
            (Some(a), _) if a.is_connected() => Connection::Connected(a.account.clone()),
            (Some(a), _) => Connection::NeedsSignIn(a.account.clone()),
            (None, Some(s)) if s.reconnecting.is_none() => connecting(s),
            (None, _) => self.sign_in_problem.clone().map_or(Connection::Disconnected, Connection::Failed),
        }
    }

    pub fn account_access_for(&self, key: Option<&str>) -> AccountAccess {
        let signing_in = |r: Option<&str>| self.sign_in.as_ref().is_some_and(|s| s.reconnecting.as_deref() == r);
        match self.account_or_default(key) {
            Some(a) if a.is_connected() => AccountAccess::Connected,
            Some(a) if signing_in(Some(a.key())) => AccountAccess::SigningIn,
            Some(_) => AccountAccess::NeedsSignIn,
            None if signing_in(None) => AccountAccess::SigningIn,
            None if key.is_some() => AccountAccess::Gone,
            None => AccountAccess::NotConnected,
        }
    }

    pub fn is_signing_in(&self) -> bool {
        self.sign_in.is_some()
    }

    pub fn sign_in_url(&self) -> Option<&SharedString> {
        self.sign_in.as_ref().and_then(|s| s.authorize_url.as_ref())
    }

    pub fn reconnecting(&self) -> Option<&str> {
        self.sign_in.as_ref().and_then(|s| s.reconnecting.as_deref())
    }

    pub fn sign_in_problem(&self) -> Option<&SharedString> {
        self.sign_in_problem.as_ref()
    }

    pub fn config(&self) -> Result<&YoutubeConfig, &SharedString> {
        self.config.as_ref()
    }

    pub fn avatar(&self) -> Option<&Path> {
        self.default_account().and_then(YoutubeAccount::avatar)
    }

    pub(super) fn client_for(&self, key: &str) -> Option<Arc<YoutubeClient>> {
        self.find_account(key).and_then(|a| a.client.clone())
    }

    pub fn sync_state(&self, youtube_id: &str) -> Option<&SyncState> {
        self.sync.get(youtube_id)
    }

    pub fn push_to_youtube(&mut self, video_id: VideoId, cx: &mut Context<Self>) {
        if self.is_uploading_any(&[video_id]) {
            return;
        }
        let Some(video) = self.state.read(cx).video(video_id).cloned() else { return };
        let Some(link) = video.youtube.clone() else { return };
        if self.sync.get(&link.video_id) == Some(&SyncState::Sending) {
            return;
        }
        let client = match self.client_for(&link.channel_id) {
            Some(client) if !client.credentials().has_scope(MANAGE_SCOPE) => {
                self.sync.insert(
                    link.video_id,
                    SyncState::Failed(
                        "Reconnect the account and leave every permission box ticked to edit videos on YouTube."
                            .to_owned(),
                    ),
                );
                cx.notify();
                return;
            }
            Some(client) => client,
            None => {
                self.sync.insert(
                    link.video_id,
                    SyncState::Failed("Connect or reconnect the account this video belongs to, then try again.".to_owned()),
                );
                cx.notify();
                return;
            }
        };
        let youtube_id = link.video_id.clone();
        let channel_id = link.channel_id.clone();
        let details = rules::details(&video);
        let chosen = Visibility {
            privacy: rules::youtube_privacy(video.publish.privacy),
            publish_at: video.publish.publish_at,
        };
        let recorded = Visibility {
            privacy: rules::youtube_privacy(link.privacy),
            publish_at: link.publish_at,
        };
        let visibility_changed = !same_visibility(chosen, recorded);
        if visibility_changed && video.publish.publish_at.is_some_and(|at| at <= Utc::now()) {
            self.sync.insert(
                youtube_id,
                SyncState::Failed("Choose a future date and time to schedule, or turn off Schedule.".to_owned()),
            );
            cx.notify();
            return;
        }
        let thumbnail = video.publish.thumbnail.clone().filter(|p| link.thumbnail.as_ref() != Some(p));
        let baseline = link
            .details
            .as_ref()
            .map(from_core_details)
            .or_else(|| self.legacy_baselines.get(&video_id).cloned())
            .unwrap_or_else(|| details.clone());
        let mut change = diff_details(&baseline, &details);
        if link.details.is_none()
            && change.is_empty()
            && !visibility_changed
            && thumbnail.is_none()
            && let Some(info) = self.remote.get(&youtube_id)
        {
            change = diff_details(&remote_details(info), &details);
        }
        if change.is_empty() && !visibility_changed && thumbnail.is_none() {
            if self.sync.remove(&youtube_id).is_some() {
                cx.notify();
            }
            return;
        }
        self.bump_push_seq(&youtube_id);
        self.sync.insert(youtube_id.clone(), SyncState::Sending);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let yid = youtube_id.clone();
            let thumb = thumbnail.clone();
            let sent_change = change.clone();
            let result = cx
                .background_spawn(async move {
                    let mut saved = PushSaved::default();
                    if !change.is_empty() {
                        match client.set_details(&yid, &change) {
                            Ok(None) => return Ok(PushOutcome::Gone),
                            Ok(Some(updated)) => saved.details = Some(updated),
                            Err(error) => return Err((saved, error)),
                        }
                    }
                    if visibility_changed {
                        match client.set_visibility(&yid, chosen) {
                            Ok(None) => return Ok(PushOutcome::Gone),
                            Ok(Some(vis)) => saved.visibility = Some(vis),
                            Err(error) => return Err((saved, error)),
                        }
                    }
                    if let Some(path) = &thumb {
                        if let Err(error) = client.set_thumbnail(&yid, path) {
                            return Err((saved, error));
                        }
                        saved.thumbnail = true;
                    }
                    Ok(PushOutcome::Saved(saved))
                })
                .await;
            this.update(cx, |this, cx| {
                this.bump_push_seq(&youtube_id);
                match result {
                    Ok(PushOutcome::Gone) => {
                        this.sync.remove(&youtube_id);
                        this.on_video_gone(&youtube_id, &channel_id, cx);
                    }
                    Ok(PushOutcome::Saved(saved)) => {
                        this.sync.remove(&youtube_id);
                        this.apply_push_saved(video_id, &youtube_id, saved, &baseline, &sent_change, thumbnail, cx);
                        push_notification(cx, |_| Notification::success("Saved changes to YouTube."));
                    }
                    Err((saved, error)) => {
                        this.apply_push_saved(video_id, &youtube_id, saved, &baseline, &sent_change, thumbnail, cx);
                        if error.needs_sign_in() {
                            this.require_sign_in(&channel_id, cx);
                        }
                        this.sync.insert(youtube_id, SyncState::Failed(describe_error(&error)));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn bump_push_seq(&mut self, youtube_id: &str) {
        self.sync_seq += 1;
        self.last_push_seq.insert(youtube_id.to_owned(), self.sync_seq);
    }

    pub(super) fn current_sync_seq(&self) -> u64 {
        self.sync_seq
    }

    pub(super) fn pushed_since(&self, youtube_id: &str, started_at: u64) -> bool {
        self.sync.get(youtube_id) == Some(&SyncState::Sending)
            || self.last_push_seq.get(youtube_id).is_some_and(|&seq| seq > started_at)
    }

    fn seed_legacy_baselines(&mut self, cx: &App) {
        for row in self.state.read(cx).rows() {
            if row.video.youtube.as_ref().is_some_and(|l| l.details.is_none()) {
                self.legacy_baselines.insert(row.video.id, rules::details(&row.video));
            }
        }
    }

    fn capture_legacy_baselines(&mut self, cx: &mut Context<Self>) {
        let mut to_persist = Vec::new();
        let mut keep = HashSet::new();
        for row in self.state.read(cx).rows() {
            let v = &row.video;
            if v.youtube.as_ref().is_some_and(|l| l.details.is_none()) {
                keep.insert(v.id);
                let current = rules::details(v);
                match self.legacy_baselines.get(&v.id) {
                    Some(base) if !diff_details(base, &current).is_empty() => {
                        let mut updated = v.clone();
                        updated.youtube.as_mut().unwrap().details = Some(to_core_details(base));
                        to_persist.push(updated);
                    }
                    None => {
                        self.legacy_baselines.insert(v.id, current);
                    }
                    _ => {}
                }
            }
        }
        self.legacy_baselines.retain(|id, _| keep.contains(id));
        for video in to_persist {
            let id = video.id;
            if self.state.update(cx, |s, cx| s.update_video(video, cx)) {
                self.legacy_baselines.remove(&id);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_push_saved(
        &mut self,
        video_id: VideoId,
        youtube_id: &str,
        saved: PushSaved,
        baseline: &Details,
        sent_change: &DetailsChange,
        thumbnail: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if let Some(updated) = &saved.details
            && let Some(info) = self.remote.get_mut(youtube_id)
        {
            info.title = updated.title.clone();
            info.description = updated.description.clone();
            info.tags = updated.tags.clone();
            info.category_id = updated.category_id.clone();
        }
        if let Some(vis) = saved.visibility
            && let Some(info) = self.remote.get_mut(youtube_id)
        {
            info.privacy = vis.privacy;
            info.publish_at = vis.publish_at;
        }
        if saved.details.is_some() || saved.visibility.is_some() || saved.thumbnail {
            let saved_video = self.state.update(cx, |state, cx| {
                let Some(mut video) = state.video(video_id).cloned() else { return false };
                if video.youtube.as_ref().is_some_and(|l| l.video_id == youtube_id) {
                    if saved.details.is_some() {
                        let base = video.youtube.as_mut().unwrap().details.get_or_insert_with(|| to_core_details(baseline));
                        if let Some(title) = &sent_change.title {
                            base.title = title.clone();
                        }
                        if let Some(description) = &sent_change.description {
                            base.description = description.clone();
                        }
                        if let Some(tags) = &sent_change.tags {
                            base.tags = tags.clone();
                        }
                        if let Some(category_id) = &sent_change.category_id {
                            base.category_id = category_id.clone();
                        }
                    }
                    if let Some(vis) = saved.visibility {
                        record_visibility(&mut video, vis);
                    }
                    if saved.thumbnail
                        && let Some(path) = thumbnail
                        && let Some(link) = video.youtube.as_mut()
                    {
                        link.thumbnail = Some(path);
                    }
                    state.update_video(video, cx)
                } else {
                    false
                }
            });
            if saved.details.is_some() && saved_video {
                self.legacy_baselines.remove(&video_id);
            }
        }
    }

    pub fn connect(&mut self, cx: &mut Context<Self>) {
        self.begin_sign_in(None, None, cx);
    }

    pub fn connect_for(&mut self, video_id: VideoId, cx: &mut Context<Self>) {
        self.begin_sign_in(None, Some(video_id), cx);
    }

    pub fn reconnect(&mut self, key: &str, cx: &mut Context<Self>) {
        self.begin_sign_in(Some(key.to_owned()), None, cx);
    }

    fn begin_sign_in(&mut self, reconnecting: Option<String>, for_video: Option<VideoId>, cx: &mut Context<Self>) {
        if self.sign_in.is_some() {
            return;
        }
        let config = match &self.config {
            Ok(config) => config.clone(),
            Err(problem) => {
                self.sign_in_problem = Some(problem.clone());
                self.connection_changed(cx);
                return;
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.sign_in_attempt += 1;
        let attempt = self.sign_in_attempt;
        self.sign_in = Some(SignIn { cancel: cancel.clone(), authorize_url: None, reconnecting, for_video });
        self.sign_in_problem = None;
        self.connection_changed(cx);

        let store = CredentialStore::new(self.new_account_file(attempt));
        let signed_in = Arc::new(AtomicBool::new(false));
        let (sender, mut steps) = mpsc::unbounded();
        let spawned = thread::Builder::new()
            .name("youtube-sign-in".into())
            .spawn(move || sign_in_worker(config, store, signed_in, &cancel, &sender));
        if let Err(error) = spawned {
            log_line!("rushes: couldn't start the sign-in thread: {error}");
            self.sign_in = None;
            self.sign_in_problem = Some("Couldn’t start sign-in. Restart Rushes and try again.".into());
            self.connection_changed(cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            while let Some(step) = steps.next().await {
                if this.update(cx, |this, cx| this.on_sign_in_step(attempt, step, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn new_account_file(&self, attempt: u64) -> PathBuf {
        let millis = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
        self.data_dir.join(ACCOUNTS_DIR).join(format!("{millis}-{attempt}.json"))
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.cancel_sign_in() {
            self.connection_changed(cx);
        }
    }

    pub fn disconnect(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(ix) = self.accounts.iter().position(|a| a.key() == key) else { return };
        if self.reconnecting() == Some(key) {
            self.cancel_sign_in();
        }
        let account = self.accounts.remove(ix);
        for (id, upload) in &self.active {
            if self.job(*id).is_some_and(|j| j.channel.as_deref() == Some(key)) {
                upload.cancel();
            }
        }
        account.signed_in.store(false, Ordering::Relaxed);
        if let Err(error) = account.store.clear() {
            log_line!("rushes: couldn't remove saved YouTube sign-in: {error}");
        }
        if let Some(client) = account.client {
            cx.background_spawn(async move { client.revoke() }).detach();
        }
        if self.default_account.as_deref() == Some(key) {
            let next = self.accounts.first().map(|a| a.key().to_owned());
            self.save_default(next, cx);
        }
        self.connection_changed(cx);
    }

    pub fn set_default(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.find_account(key).is_some() && self.default_account.as_deref() != Some(key) {
            self.save_default(Some(key.to_owned()), cx);
            self.connection_changed(cx);
        }
    }

    fn save_default(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| s.save_setting(DEFAULT_ACCOUNT_KEY, &key, cx));
        self.default_account = key;
    }

    fn load_default(&mut self, cx: &mut Context<Self>) {
        let stored = self.state.read(cx).read_setting::<Option<String>>(DEFAULT_ACCOUNT_KEY).ok().flatten().flatten();
        match stored {
            Some(key) if self.find_account(&key).is_some() => self.default_account = Some(key),
            _ if self.accounts.is_empty() => self.default_account = None,
            _ => {
                let first = self.accounts.first().map(|a| a.key().to_owned());
                self.save_default(first, cx);
            }
        }
    }

    fn cancel_sign_in(&mut self) -> bool {
        let Some(sign_in) = self.sign_in.take() else { return false };
        sign_in.cancel.store(true, Ordering::Relaxed);
        true
    }

    fn connection_changed(&mut self, cx: &mut Context<Self>) {
        self.remote_asked.clear();
        cx.emit(YoutubeEvent::ConnectionChanged);
        cx.notify();
    }

    fn on_sign_in_step(&mut self, attempt: u64, step: SignInStep, cx: &mut Context<Self>) {
        if attempt != self.sign_in_attempt {
            return;
        }
        let Some(sign_in) = self.sign_in.as_mut() else { return };
        match step {
            SignInStep::Opened(url) => {
                cx.open_url(&url);
                sign_in.authorize_url = Some(url.into());
                self.connection_changed(cx);
            }
            SignInStep::Finished(result) => {
                let Some(SignIn { reconnecting, for_video, .. }) = self.sign_in.take() else { return };
                match *result {
                    Ok(signed_in) => {
                        let login = SavedLogin {
                            credentials: signed_in.client.credentials(),
                            account: Some(signed_in.account.clone()),
                        };
                        if let Err(error) = signed_in.store.save(&login) {
                            log_line!("rushes: couldn't save YouTube sign-in: {error}");
                            self.sign_in_problem = Some("Couldn’t save sign-in: data folder isn’t writable.".into());
                            self.connection_changed(cx);
                            return;
                        }
                        signed_in.signed_in.store(true, Ordering::Relaxed);
                        let key = signed_in.account.key().to_owned();
                        self.add_account(signed_in, reconnecting.as_deref(), cx);
                        if let Some(video_id) = for_video {
                            self.choose_channel(video_id, &key, cx);
                        }
                    }
                    Err(SignInError::Cancelled) => self.connection_changed(cx),
                    Err(SignInError::Denied(msg)) => {
                        if let Some(a) = reconnecting.as_deref().and_then(|k| self.find_account(k)) {
                            let notice = Problem::new(
                                "Sign-in cancelled",
                                format!("Reconnect to keep uploading as {}.", display_name(&a.account)),
                            )
                            .with_severity(Severity::Info);
                            report_problem(&self.state, notice, cx);
                        } else {
                            self.sign_in_problem = Some(msg.into());
                        }
                        self.connection_changed(cx);
                    }
                    Err(SignInError::Failed(msg)) => {
                        self.sign_in_problem = Some(msg.into());
                        self.connection_changed(cx);
                    }
                }
            }
        }
    }

    fn add_account(&mut self, signed_in: SignedIn, reconnecting: Option<&str>, cx: &mut Context<Self>) {
        let SignedIn { client, store, signed_in: flag, account } = signed_in;
        let key = account.key().to_owned();
        if let Some(ix) = self.accounts.iter().position(|k| k.key() == key) {
            let earlier = self.accounts.remove(ix);
            earlier.signed_in.store(false, Ordering::Relaxed);
            _ = earlier.store.clear();
        }
        if let Some(waiting) = reconnecting.filter(|w| *w != key).and_then(|k| self.find_account(k)) {
            let notice = Problem::new(
                format!("Signed in as {}", display_name(&account)),
                format!("{} still needs a new sign-in.", display_name(&waiting.account)),
            )
            .with_severity(Severity::Info);
            report_problem(&self.state, notice, cx);
        }
        self.accounts.push(YoutubeAccount { account, client: Some(client), store, signed_in: flag, avatar: None });
        self.accounts.sort_by_cached_key(|a| (display_name(&a.account).to_lowercase(), a.key().to_owned()));
        if self.default_account().is_none() {
            self.save_default(Some(key.clone()), cx);
        }
        self.connection_changed(cx);
        self.refresh_avatar(&key, cx);
    }

    pub(super) fn require_sign_in(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(account) = self.find_account_mut(key)
            && account.client.take().is_some()
        {
            self.connection_changed(cx);
        }
    }

    fn restore_logins(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let Ok(config) = self.config.clone() else { return None };
        let legacy = self.move_legacy_login();
        let dir = self.data_dir.join(ACCOUNTS_DIR);
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        files.sort();
        for file in files {
            let store = CredentialStore::new(file);
            if let Ok(Some(SavedLogin { credentials, account: Some(account) })) = store.load()
                && self.find_account(account.key()).is_none()
            {
                let signed_in = Arc::new(AtomicBool::new(true));
                let client = new_client(config.clone(), credentials, store.clone(), signed_in.clone());
                self.accounts.push(YoutubeAccount { account, client: Some(client), store, signed_in, avatar: None });
            }
        }
        self.accounts.sort_by_cached_key(|a| (display_name(&a.account).to_lowercase(), a.key().to_owned()));
        self.load_default(cx);
        let keys: Vec<String> = self.accounts.iter().map(|a| a.key().to_owned()).collect();
        for key in keys {
            self.refresh_avatar(&key, cx);
            self.refresh_account(&key, cx);
        }
        legacy
    }

    fn move_legacy_login(&self) -> Option<String> {
        let legacy = self.data_dir.join(LEGACY_CREDENTIALS_FILE);
        if !legacy.is_file() {
            return None;
        }
        let key = CredentialStore::new(&legacy).load().ok().flatten().and_then(|l| l.account).map(|a| a.key().to_owned());
        let target = self.new_account_file(0);
        let moved = target.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::rename(&legacy, &target));
        match moved {
            Ok(()) => key,
            Err(error) => {
                log_line!("rushes: couldn't move {} to {}: {error}", legacy.display(), target.display());
                None
            }
        }
    }

    fn adopt_legacy_uploads(&mut self, key: &str, cx: &mut Context<Self>) {
        let stopped: Vec<UploadId> =
            self.jobs.iter().filter(|j| j.channel.is_none() && self.is_resumable(j)).map(|j| j.id).collect();
        for id in stopped {
            self.update_job(id, cx, |j| j.channel = Some(key.to_owned()));
        }
    }

    fn on_settings_changed(&mut self, cx: &mut Context<Self>) {
        let config = youtube_config(&self.state.read(cx).settings().youtube);
        if config == self.config {
            return;
        }
        self.config = config;
        self.cancel_sign_in();
        self.sign_in_problem = None;
        let keys: Vec<String> = self.accounts.iter().map(|a| a.key().to_owned()).collect();
        for key in keys {
            self.disconnect(&key, cx);
        }
        self.connection_changed(cx);
    }

    pub(super) fn refresh_account(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(account) = self.find_account(key) else { return };
        let (Some(client), store, flag) = (account.client.clone(), account.store.clone(), account.signed_in.clone())
        else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let reader = client.clone();
            let account = cx.background_spawn(async move { read_account(&reader) }).await;
            this.update(cx, |this, cx| {
                let Some(known) = this
                    .accounts
                    .iter_mut()
                    .find(|k| k.client.as_ref().is_some_and(|c| Arc::ptr_eq(c, &client)))
                else {
                    return;
                };
                match account {
                    Ok(account) => {
                        if flag.load(Ordering::Relaxed) {
                            let login = SavedLogin { credentials: client.credentials(), account: Some(account.clone()) };
                            _ = store.save(&login);
                        }
                        if known.account != account {
                            let key = account.key().to_owned();
                            known.account = account;
                            this.connection_changed(cx);
                            this.refresh_avatar(&key, cx);
                        }
                    }
                    Err(error) if error.needs_sign_in() => {
                        known.client = None;
                        this.connection_changed(cx);
                    }
                    Err(_) => {}
                }
            })
            .ok();
        })
        .detach();
    }

    fn refresh_avatar(&mut self, key: &str, cx: &mut Context<Self>) {
        let avatars = self.data_dir.join(AVATAR_DIR);
        let Some(account) = self.find_account_mut(key) else { return };
        let Some(url) = account.account.channel_thumbnail.clone().or_else(|| account.account.picture.clone()) else {
            account.avatar = None;
            return;
        };
        let path = avatars.join(avatar_file_name(&url));
        let key = key.to_owned();
        cx.spawn(async move |this, cx| {
            let fetched = cx.background_spawn(async move { download_avatar(&url, &path).map(|()| path) }).await;
            if let Ok(path) = fetched {
                this.update(cx, |this, cx| {
                    if let Some(account) = this.find_account_mut(&key) {
                        account.avatar = Some(path);
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    pub(super) fn choose_channel(&mut self, video_id: VideoId, key: &str, cx: &mut Context<Self>) {
        let Some(channel) = self.find_account(key).map(YoutubeAccount::publish_channel) else { return };
        self.state.update(cx, |state, cx| {
            let Some(mut video) = state.video(video_id).cloned() else { return };
            if video.publish.channel.as_ref() != Some(&channel) {
                video.publish.channel = Some(channel);
                state.update_video(video, cx);
            }
        });
    }

    pub fn youtube_video(&self, youtube_id: &str) -> Option<&VideoInfo> {
        self.remote.get(youtube_id)
    }

    pub fn is_off_youtube(&self, job: &UploadJob, cx: &App) -> bool {
        let (UploadStatus::Processing { video_id: youtube_id } | UploadStatus::Done { video_id: youtube_id }) =
            &job.status
        else {
            return false;
        };
        self.gone.contains(youtube_id)
            || (self.latest_job(job.video_id).is_some_and(|l| l.id == job.id)
                && self.state.read(cx).video(job.video_id).is_some_and(|v| v.youtube.is_none()))
    }

    pub fn refresh_youtube_video(&mut self, link: &YoutubeLink, cx: &mut Context<Self>) {
        let Some(client) = self.client_for(&link.channel_id) else { return };
        let youtube_id = link.video_id.clone();
        if self.sync.get(&youtube_id) == Some(&SyncState::Sending) {
            return;
        }
        let now = cx.background_executor().now();
        let recent = self.remote_asked.get(&youtube_id).is_some_and(|a| now < *a + REMOTE_REFRESH_INTERVAL);
        if recent || !self.remote_requests.insert(youtube_id.clone()) {
            return;
        }
        self.remote_asked.insert(youtube_id.clone(), now);
        let started_at = self.sync_seq;
        let channel = link.channel_id.clone();
        cx.spawn(async move |this, cx| {
            let lookup = youtube_id.clone();
            let info = cx.background_spawn(async move { client.get_video(&lookup) }).await;
            this.update(cx, |this, cx| {
                this.remote_requests.remove(&youtube_id);
                if this.pushed_since(&youtube_id, started_at) {
                    return;
                }
                match info {
                    Ok(Some(info)) => {
                        let vis = Visibility { privacy: info.privacy, publish_at: info.publish_at };
                        this.remote.insert(info.id.clone(), info);
                        this.sync_remote_visibility(&youtube_id, &channel, vis, cx);
                        cx.notify();
                    }
                    Ok(None) => this.on_video_gone(&youtube_id, &channel, cx),
                    Err(_) => {}
                }
            })
            .ok();
        })
        .detach();
    }

    fn sync_remote_visibility(&mut self, youtube_id: &str, channel: &str, vis: Visibility, cx: &mut Context<Self>) {
        let linked: Vec<Video> = self
            .state
            .read(cx)
            .rows()
            .iter()
            .map(|r| &r.video)
            .filter(|v| v.youtube.as_ref().is_some_and(|l| l.video_id == youtube_id && l.channel_id == channel))
            .cloned()
            .collect();
        for mut video in linked {
            let before = video.clone();
            follow_remote_visibility(&mut video, vis);
            if video != before {
                self.state.update(cx, |state, cx| {
                    state.update_video(video, cx);
                });
            }
        }
    }

    pub(super) fn on_video_gone(&mut self, youtube_id: &str, channel: &str, cx: &mut Context<Self>) {
        let linked: Vec<Video> = self
            .state
            .read(cx)
            .rows()
            .iter()
            .map(|r| &r.video)
            .filter(|v| v.youtube.as_ref().is_some_and(|l| l.video_id == youtube_id && l.channel_id == channel))
            .cloned()
            .collect();
        if linked.is_empty() {
            return;
        }
        self.gone.insert(youtube_id.to_owned());
        self.remote.remove(youtube_id);
        self.state.update(cx, |state, cx| {
            for mut video in linked {
                video.youtube = None;
                state.update_video(video, cx);
            }
        });
        cx.emit(YoutubeEvent::UploadsChanged);
        cx.notify();
    }
}

fn sign_in_worker(
    config: YoutubeConfig,
    store: CredentialStore,
    signed_in: Arc<AtomicBool>,
    cancel: &AtomicBool,
    steps: &mpsc::UnboundedSender<SignInStep>,
) {
    let result = (|| {
        let pending = begin_authorization(&config).map_err(sign_in_err)?;
        let _ = steps.unbounded_send(SignInStep::Opened(pending.authorize_url().to_owned()));
        let credentials = pending.wait(SIGN_IN_TIMEOUT, cancel).map_err(sign_in_err)?;
        if !credentials.has_scope(UPLOAD_SCOPE) {
            return Err(SignInError::Failed("Please allow YouTube upload permission when signing in.".to_owned()));
        }
        let client = new_client(config, credentials, store.clone(), signed_in.clone());
        let account = read_account(&client).map_err(sign_in_err)?;
        Ok(SignedIn { client, store, signed_in, account })
    })();
    let _ = steps.unbounded_send(SignInStep::Finished(Box::new(result)));
}

fn sign_in_err(error: YoutubeError) -> SignInError {
    match error {
        YoutubeError::Cancelled { .. } => SignInError::Cancelled,
        YoutubeError::AccessDenied => SignInError::Denied("Sign-in cancelled in browser.".to_owned()),
        error if error.is_invalid_client() => SignInError::Failed(
            "Google doesn’t recognise this client ID and secret. Check them in Google Cloud › Clients.".to_owned(),
        ),
        error if error.is_network() => {
            SignInError::Failed("Can’t reach Google. Check your internet connection and try again.".to_owned())
        }
        YoutubeError::Timeout => SignInError::Failed("Sign-in timed out. Connect again to start over.".to_owned()),
        error => SignInError::Failed(describe_error(&error)),
    }
}

fn read_account(client: &YoutubeClient) -> Result<Account, YoutubeError> {
    let user = client.userinfo()?;
    let channel = match client.my_channel() {
        Ok(channel) => Some(channel),
        Err(YoutubeError::NoChannel) => None,
        Err(error) => return Err(error),
    };
    Ok(Account::new(&user, channel.as_ref()))
}

fn new_client(
    config: YoutubeConfig,
    credentials: Credentials,
    store: CredentialStore,
    signed_in: Arc<AtomicBool>,
) -> Arc<YoutubeClient> {
    Arc::new(YoutubeClient::new(config, credentials, move |creds| {
        if signed_in.load(Ordering::Relaxed) {
            _ = store.save_credentials(creds);
        }
    }))
}

fn youtube_config(settings: &CoreYoutubeSettings) -> Result<YoutubeConfig, SharedString> {
    let (client_id, client_secret) = (settings.client_id.trim(), settings.client_secret.trim());
    if client_id.is_empty() || client_secret.is_empty() {
        Err("Add the client ID and client secret of your Google OAuth client.".into())
    } else if !client_id.ends_with(CLIENT_ID_SUFFIX) || client_id.contains(char::is_whitespace) {
        Err(format!("This isn’t a Google OAuth client ID. Client IDs end with {CLIENT_ID_SUFFIX}.").into())
    } else {
        Ok(YoutubeConfig::google(client_id, Some(client_secret.to_owned())))
    }
}

fn avatar_file_name(url: &str) -> String {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn download_avatar(url: &str, path: &Path) -> io::Result<()> {
    if path.is_file() {
        return Ok(());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(AVATAR_TIMEOUT)).build().into();
    let bytes = agent.get(url).call().and_then(|mut r| r.body_mut().read_to_vec()).map_err(io::Error::other)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, bytes)
}

pub(super) fn describe_error(error: &YoutubeError) -> String {
    log_line!("rushes: youtube: {error}");
    let message = match error {
        e if e.is_network() => "Can’t reach YouTube. Check your internet connection and try again.",
        e if let Some(msg) = e.api_message() => msg,
        e if e.needs_sign_in() => "YouTube no longer accepts the sign-in. Reconnect the account, then try again.",
        YoutubeError::ThumbnailsNotAllowed => {
            "Custom thumbnails require a verified channel (youtube.com/verify)."
        }
        YoutubeError::Api { status: 400..=499, .. } => {
            "YouTube refused the request. Check the video’s details and file, then try again."
        }
        YoutubeError::Api { .. } => "YouTube couldn’t handle the request. Try again in a few minutes.",
        YoutubeError::SessionExpired => "YouTube can’t continue this upload. Upload the video again.",
        YoutubeError::Io { .. } => "Couldn’t read the file. Check that it still exists and is readable.",
        YoutubeError::Protocol(_) | YoutubeError::Json(_) => "YouTube returned an unexpected response. Try again.",
        YoutubeError::NoChannel => "This Google account has no YouTube channel yet. Create one on youtube.com.",
        YoutubeError::OAuth { .. } => "Google didn’t accept the sign-in. Connect again to retry.",
        YoutubeError::AccessDenied => "The sign-in was cancelled in the browser.",
        YoutubeError::Timeout => "The sign-in took too long. Connect again to start over.",
        YoutubeError::Cancelled { .. } => "The upload was cancelled.",
        YoutubeError::InvalidInput(text) => return sentence(text),
        other => return sentence(&other.to_string()),
    };
    message.to_owned()
}

pub(super) fn report_problem(state: &Entity<AppState>, problem: Problem, cx: &mut App) {
    state.update(cx, |state, cx| state.report_problem(problem, cx));
}

#[derive(Default)]
struct PushSaved {
    details: Option<Details>,
    visibility: Option<Visibility>,
    thumbnail: bool,
}

enum PushOutcome {
    Gone,
    Saved(PushSaved),
}

fn to_core_details(d: &Details) -> YoutubeDetails {
    YoutubeDetails {
        title: d.title.clone(),
        description: d.description.clone(),
        tags: d.tags.clone(),
        category_id: d.category_id.clone(),
    }
}

fn from_core_details(d: &YoutubeDetails) -> Details {
    Details {
        title: d.title.clone(),
        description: d.description.clone(),
        tags: d.tags.clone(),
        category_id: d.category_id.clone(),
    }
}

fn remote_details(info: &VideoInfo) -> Details {
    Details {
        title: info.title.clone(),
        description: info.description.clone(),
        tags: info.tags.clone(),
        category_id: info.category_id.clone(),
    }
}

fn diff_details(baseline: &Details, current: &Details) -> DetailsChange {
    let norm = |s: &str| s.replace("\r\n", "\n").trim_end().to_owned();
    DetailsChange {
        title: (baseline.title.trim() != current.title.trim()).then(|| current.title.clone()),
        description: (norm(&baseline.description) != norm(&current.description)).then(|| current.description.clone()),
        tags: (baseline.tags != current.tags).then(|| current.tags.clone()),
        category_id: (baseline.category_id != current.category_id).then(|| current.category_id.clone()),
    }
}

fn same_visibility(a: Visibility, b: Visibility) -> bool {
    a.privacy == b.privacy && a.publish_at.map(|at| at.timestamp()) == b.publish_at.map(|at| at.timestamp())
}

fn record_visibility(video: &mut Video, vis: Visibility) {
    let privacy = rules::core_privacy(vis.privacy);
    if let Some(link) = video.youtube.as_mut() {
        link.privacy = privacy;
        link.publish_at = vis.publish_at;
    }
    plan_status(video, privacy, vis.publish_at);
}

fn follow_remote_visibility(video: &mut Video, vis: Visibility) {
    let unchanged_locally = video.youtube.as_ref().is_some_and(|link| {
        same_visibility(
            Visibility { privacy: rules::youtube_privacy(video.publish.privacy), publish_at: video.publish.publish_at },
            Visibility { privacy: rules::youtube_privacy(link.privacy), publish_at: link.publish_at },
        )
    });
    if unchanged_locally {
        video.publish.privacy = rules::core_privacy(vis.privacy);
        video.publish.publish_at = vis.publish_at;
    }
    record_visibility(video, vis);
}

fn plan_status(video: &mut Video, privacy: Privacy, publish_at: Option<DateTime<Utc>>) {
    if let Some(at) = publish_at {
        video.status = VideoStatus::Scheduled;
        video.publish_date = Some(at.with_timezone(&Local).date_naive());
    } else if privacy != Privacy::Private {
        video.status = VideoStatus::Published;
    } else if video.status == VideoStatus::Scheduled {
        video.status = VideoStatus::Ready;
    }
}
