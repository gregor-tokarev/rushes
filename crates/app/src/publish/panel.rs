//! The Publish tab: YouTube metadata on the left, account, file, thumbnail and upload on the right.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDateTime, NaiveTime, TimeDelta, TimeZone as _, Utc};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::calendar::Matcher;
use gpui_kit::component::date_picker::{DatePicker, DatePickerEvent, DatePickerState, DateTime as PickerDateTime};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::link::Link;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::time_field::TimePrecision;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IndexPath, Side, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, ExternalPaths, FontWeight, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, PathPromptOptions, Rems, Render, SharedString, Styled as _,
    StyledImage as _, Subscription, Task, Window, actions, div, img, rems,
};
use rushes_core::document::DEFAULT_WPM;
use rushes_core::media::{self, MediaKind};
use rushes_core::settings::WeekStart;
use rushes_core::{
    DocumentKind, Privacy, PublishSettings, UploadJob, UploadStatus, Video, VideoFormat, VideoId, VideoStatus,
};
use rushes_pipeline::{MediaInfo, has_transcript, kept_cuts, list_thumbnails};

use super::assist_dialogs::open_details_dialog;
use super::assistant::{AssistEvent, DetailSources, DetailsJob, PublishAssistant, ThumbnailJob};
use super::channel::{ChannelChoices, ChooseChannel};
use super::chapters::{MIN_CHAPTERS, chapters, chapters_text, insert_chapters, timestamp};
use super::rules::{
    self, AccountAccess, BlockingReason, CATEGORIES, Category, DESCRIPTION_MAX_BYTES, TAGS_MAX_CHARS,
    THUMBNAIL_MAX_BYTES, TITLE_MAX_CHARS, tags_length,
};
use super::service::{Connection, SyncState, YoutubeAccount, YoutubeEvent, YoutubeService};
use super::thumbnail_chat::open_thumbnail_chat;
use super::ui::{
    ConnectionPanel, FieldRow, card, help_text, section_heading, sign_in_progress, status_line, thumbnail_tile,
    youtube_link,
};
use super::upload::{ProcessingOutcome, UPLOAD_ACCOUNT_LOCKED, UPLOAD_FILE_LOCKED, UploadError, format_eta};
use crate::ai_edit::PipelineService;
use crate::route::{Route, VideoTab};
use crate::state::{AppEvent, AppState};
use crate::ui::{file_name, format_bytes, format_duration, state_tooltip, warning_text};

actions!(publish, [SaveToYoutube]);

const SAVE_DELAY: Duration = Duration::from_millis(500);
const PRIVACY_HELP: [&str; 3] =
    ["Only you can watch it.", "Anyone with the link can watch it.", "Everyone can find and watch it."];
const THUMBNAIL_EXTENSIONS: [&str; 3] = ["jpg", "jpeg", "png"];
const NOT_A_THUMBNAIL: &str = "Choose a JPG or PNG image.";
const SIDE_COLUMN_WIDTH: Rems = Rems(17.);
const FORM_MIN_WIDTH: Rems = Rems(20.);
const NO_SECTIONS: &str = "Add Heading 2 sections to the script to make chapters.";
const TOO_FEW_SECTIONS: &str =
    "YouTube shows chapters only for three or more sections of 10 seconds or longer. The script has fewer.";
const SHORTS_HAVE_NO_CHAPTERS: &str = "Shorts don’t have chapters on YouTube.";

#[derive(Clone)]
struct CategoryItem(Category);

impl SelectItem for CategoryItem {
    type Value = &'static str;

    fn title(&self) -> SharedString {
        self.0.label.into()
    }

    fn value(&self) -> &Self::Value {
        &self.0.id
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ChapterList {
    text: String,
    last_start: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileTarget {
    Video,
    Thumbnail,
}

#[derive(Clone, Debug, PartialEq)]
struct FileChoice {
    path: PathBuf,
    source: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
struct FileDetails {
    path: PathBuf,
    size: Option<u64>,
    media: Option<MediaInfo>,
}

pub struct PublishPanel {
    video_id: VideoId,
    state: Entity<AppState>,
    service: Entity<YoutubeService>,
    draft: PublishSettings,
    dirty: bool,
    visibility_dirty: bool,
    save_task: Option<Task<()>>,
    title: Entity<InputState>,
    title_placeholder: String,
    description: Entity<TextareaState>,
    tag_input: Entity<InputState>,
    category: Entity<SelectState<Vec<CategoryItem>>>,
    schedule: Entity<DatePickerState>,
    week_start: WeekStart,
    _schedule_sub: Subscription,
    choices: Vec<FileChoice>,
    file: Option<FileDetails>,
    thumbnail_size: Option<(PathBuf, Option<u64>)>,
    chapters: Result<ChapterList, &'static str>,
    unscheduled_privacy: Option<Privacy>,
    assistant: Option<Entity<PublishAssistant>>,
    sources: DetailSources,
    drawn: Vec<PathBuf>,
    _subscriptions: Vec<Subscription>,
}

impl PublishPanel {
    pub fn new(video_id: VideoId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let service = YoutubeService::global(cx);
        let video = state.read(cx).video(video_id).cloned().unwrap_or_else(|| Video::new(""));
        let draft = video.publish.clone();

        let title =
            cx.new(|cx| InputState::new(window, cx).placeholder(video.title.clone()).default_value(draft.title.clone()));
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 20)
                .placeholder("Tell viewers what the video is about")
                .default_value(draft.description.clone())
        });
        let tag_input = cx.new(|cx| InputState::new(window, cx).placeholder("Add a tag…"));
        let items: Vec<CategoryItem> = CATEGORIES.into_iter().map(CategoryItem).collect();
        let category =
            cx.new(|cx| SelectState::new(items, Some(IndexPath::new(category_index(&draft.category_id))), window, cx));
        let week_start = state.read(cx).settings().week_start;
        let schedule = schedule_picker(
            local_time(draft.publish_at.unwrap_or_else(|| default_schedule(&video))),
            week_start,
            window,
            cx,
        );
        let schedule_sub = cx.subscribe(&schedule, Self::on_schedule_change);

        let mut subscriptions = vec![
            cx.subscribe_in(&state, window, Self::on_app_event),
            cx.observe(&service, |_, _, cx| cx.notify()),
            cx.subscribe(&service, |this, _, event: &YoutubeEvent, cx| {
                if *event == YoutubeEvent::ConnectionChanged {
                    this.refresh_youtube_video(cx);
                }
            }),
            cx.subscribe(&title, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.draft.title = input.read(cx).value().to_string();
                    this.schedule_save(true, cx);
                }
            }),
            cx.subscribe(&description, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.draft.description = input.read(cx).value().to_string();
                    this.schedule_save(true, cx);
                }
            }),
            cx.subscribe_in(&tag_input, window, Self::on_tag_input),
            cx.subscribe(&category, |this, _, event: &SelectEvent<Vec<CategoryItem>>, cx| {
                let SelectEvent::Confirm(id) = event;
                this.draft.category_id = id.map(str::to_owned).unwrap_or_default();
                this.schedule_save(false, cx);
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.refresh_choices(cx);
                    this.refresh_file(cx);
                    this.refresh_drawn(cx);
                    if this.is_shown(cx) {
                        this.refresh_youtube_video(cx);
                    }
                }
            }),
            cx.on_release(|this, cx| this.save_pending(cx)),
            cx.on_app_quit(|this, cx| {
                this.save_pending(cx);
                async {}
            }),
        ];

        let assistant = PublishAssistant::try_global(cx);
        if let Some(assistant) = &assistant {
            subscriptions.push(cx.observe(assistant, |_, _, cx| cx.notify()));
            subscriptions.push(cx.subscribe(assistant, |this, _, event: &AssistEvent, cx| {
                let AssistEvent::ThumbnailsDrawn(video_id) = *event;
                if video_id == this.video_id {
                    this.refresh_drawn(cx);
                }
            }));
        }

        let mut panel = Self {
            video_id,
            state,
            service,
            draft,
            dirty: false,
            visibility_dirty: false,
            save_task: None,
            title,
            title_placeholder: video.title,
            description,
            tag_input,
            category,
            schedule,
            week_start,
            _schedule_sub: schedule_sub,
            choices: Vec::new(),
            file: None,
            thumbnail_size: None,
            chapters: Err(NO_SECTIONS),
            unscheduled_privacy: None,
            assistant,
            sources: DetailSources { script: false, transcript: false },
            drawn: Vec::new(),
            _subscriptions: subscriptions,
        };
        panel.refresh_chapters(cx);
        panel.refresh_choices(cx);
        panel.refresh_file(cx);
        panel.refresh_thumbnail(cx);
        panel.refresh_drawn(cx);
        panel.refresh_youtube_video(cx);
        panel
    }

    fn is_shown(&self, cx: &App) -> bool {
        *self.state.read(cx).route() == Route::Video { id: self.video_id, tab: VideoTab::Publish }
    }

    fn refresh_youtube_video(&mut self, cx: &mut Context<Self>) {
        if let Some(link) = self.state.read(cx).video(self.video_id).and_then(|v| v.youtube.clone()) {
            self.service.update(cx, |s, cx| s.refresh_youtube_video(&link, cx));
        }
    }

    pub fn blocking_reasons(&self, cx: &App) -> Vec<BlockingReason> {
        let Some(video) = self.draft_video(cx) else { return Vec::new() };
        let file_exists = match (&self.draft.file, &self.file) {
            (Some(path), Some(details)) if &details.path == path => details.size.is_some(),
            _ => true,
        };
        let access = self.service.read(cx).account_access_for(self.channel_key());
        rules::blocking_reasons(&video, access, file_exists, Utc::now())
    }

    fn channel_key(&self) -> Option<&str> {
        self.draft.channel.as_ref().map(|c| c.id.as_str())
    }

    fn set_channel(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(channel) = self.service.read(cx).find_account(key).map(YoutubeAccount::publish_channel) else {
            return;
        };
        if self.draft.channel.as_ref() != Some(&channel) {
            self.draft.channel = Some(channel);
            self.schedule_save(false, cx);
        }
    }

    fn upload_destination(&self, job: &UploadJob, cx: &App) -> Option<String> {
        let service = self.service.read(cx);
        let key = job.channel.as_deref()?;
        let current = self.draft_video(cx).and_then(|v| service.channel_for(&v));
        if service.accounts().len() < 2 && current.as_deref() == Some(key) {
            return None;
        }
        service
            .find_account(key)
            .map(YoutubeAccount::name)
            .or_else(|| self.draft.channel.as_ref().filter(|c| c.id == key).map(|c| c.name.clone()))
    }

    fn add_account(&mut self, cx: &mut Context<Self>) {
        self.save_pending(cx);
        let video_id = self.video_id;
        self.service.update(cx, |s, cx| s.connect_for(video_id, cx));
    }

    pub fn save_pending(&mut self, cx: &mut App) {
        if !self.dirty {
            return;
        }
        let Some(mut video) = self.state.read(cx).video(self.video_id).cloned() else {
            self.dirty = false;
            self.visibility_dirty = false;
            return;
        };
        if video.publish != self.draft {
            video.publish = self.draft.clone();
            if self.state.update(cx, |s, cx| s.update_video(video, cx)) {
                self.dirty = false;
                self.visibility_dirty = false;
            }
        } else {
            self.dirty = false;
            self.visibility_dirty = false;
        }
    }

    fn is_saving(&self, cx: &App) -> bool {
        let Some(link) = self.state.read(cx).video(self.video_id).and_then(|v| v.youtube.as_ref()) else {
            return false;
        };
        self.service.read(cx).sync_state(&link.video_id) == Some(&SyncState::Sending)
    }

    pub fn save_to_youtube(&mut self, cx: &mut Context<Self>) {
        if !self.uploaded_before(cx) || self.is_saving(cx) || self.is_uploading(cx) {
            return;
        }
        self.save_pending(cx);
        let video_id = self.video_id;
        self.service.update(cx, |s, cx| s.push_to_youtube(video_id, cx));
    }

    pub fn save_button(panel: &Entity<Self>, id: SharedString, cx: &App) -> Option<AnyElement> {
        let this = panel.read(cx);
        if !this.uploaded_before(cx) {
            return None;
        }
        let saving = this.is_saving(cx);
        let uploading = this.is_uploading(cx);
        let reason = uploading.then_some(SharedString::from("Save once the upload finishes."));
        let panel = panel.clone();
        let button = Button::new(id.clone())
            .label(if saving { "Saving…" } else { "Save to YouTube" })
            .primary()
            .small()
            .loading(saving)
            .disabled(saving || uploading)
            .when(!saving && !uploading, |this| {
                this.tooltip_with_action("Save the changes to YouTube", &SaveToYoutube, None)
            })
            .on_click(move |_, _, cx| panel.update(cx, |p, cx| p.save_to_youtube(cx)));
        Some(state_tooltip(SharedString::from(format!("{id}-reason")), reason, button).into_any_element())
    }

    fn schedule_save(&mut self, dismiss_ai_written: bool, cx: &mut Context<Self>) {
        if dismiss_ai_written
            && let Some(assistant) = &self.assistant
            && matches!(assistant.read(cx).details(self.video_id), Some(DetailsJob::Written(_)))
        {
            let id = self.video_id;
            assistant.update(cx, |a, cx| a.dismiss_details(id, cx));
        }
        self.dirty = true;
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            this.update(cx, |this, cx| this.save_pending(cx)).ok();
        }));
        cx.notify();
    }

    fn draft_video(&self, cx: &App) -> Option<Video> {
        let mut video = self.state.read(cx).video(self.video_id)?.clone();
        video.publish = self.draft.clone();
        Some(video)
    }

    fn on_app_event(&mut self, _: &Entity<AppState>, event: &AppEvent, window: &mut Window, cx: &mut Context<Self>) {
        if *event == AppEvent::RouteChanged && self.is_shown(cx) {
            self.refresh_youtube_video(cx);
        }
        if *event == AppEvent::SettingsChanged {
            let week_start = self.state.read(cx).settings().week_start;
            if week_start != self.week_start {
                self.week_start = week_start;
                let value = self
                    .schedule
                    .read(cx)
                    .date_time()
                    .start()
                    .unwrap_or_else(|| local_time(Utc::now() + TimeDelta::days(1)));
                self.schedule = schedule_picker(value, week_start, window, cx);
                self._schedule_sub = cx.subscribe(&self.schedule, Self::on_schedule_change);
                cx.notify();
            }
        }
        if *event != AppEvent::DataChanged {
            return;
        }
        let Some(video) = self.state.read(cx).video(self.video_id).cloned() else { return };
        if self.title_placeholder != video.title {
            self.title_placeholder = video.title.clone();
            self.title.update(cx, |input, cx| input.set_placeholder(video.title.clone(), window, cx));
        }
        if !self.dirty && video.publish != self.draft {
            self.adopt(video.publish, window, cx);
        } else if self.dirty
            && !self.visibility_dirty
            && (video.publish.privacy, video.publish.publish_at) != (self.draft.privacy, self.draft.publish_at)
        {
            self.draft.privacy = video.publish.privacy;
            self.draft.publish_at = video.publish.publish_at;
            self.unscheduled_privacy = None;
            if let Some(at) = video.publish.publish_at {
                self.schedule.update(cx, |p, cx| p.set_date_time(PickerDateTime::Single(Some(local_time(at))), window, cx));
            }
            cx.notify();
        }
        self.refresh_chapters(cx);
        self.refresh_choices(cx);
    }

    fn on_schedule_change(&mut self, _: Entity<DatePickerState>, event: &DatePickerEvent, cx: &mut Context<Self>) {
        let DatePickerEvent::Change(dt) = event;
        if let Some(current) = self.draft.publish_at
            && let Some(at) = dt.start().and_then(utc_time)
            && current.timestamp() != at.timestamp()
        {
            self.draft.publish_at = Some(at);
            self.visibility_dirty = true;
            self.schedule_save(false, cx);
        }
    }

    fn adopt(&mut self, publish: PublishSettings, window: &mut Window, cx: &mut Context<Self>) {
        let file_changed = publish.file != self.draft.file;
        let thumbnail_changed = publish.thumbnail != self.draft.thumbnail;
        self.title.update(cx, |input, cx| {
            if input.value().as_ref() != publish.title {
                input.set_value(publish.title.clone(), window, cx);
            }
        });
        self.description.update(cx, |input, cx| {
            if input.value().as_ref() != publish.description {
                input.set_value(publish.description.clone(), window, cx);
            }
        });
        if publish.category_id != self.draft.category_id {
            let ix = category_index(&publish.category_id);
            self.category.update(cx, |select, cx| select.set_selected_index(Some(IndexPath::new(ix)), window, cx));
        }
        if let Some(at) = publish.publish_at {
            self.schedule.update(cx, |p, cx| p.set_date_time(PickerDateTime::Single(Some(local_time(at))), window, cx));
        }
        if (publish.privacy, publish.publish_at) != (self.draft.privacy, self.draft.publish_at) {
            self.unscheduled_privacy = None;
        }
        self.draft = publish;
        if file_changed {
            self.refresh_file(cx);
        }
        if thumbnail_changed {
            self.refresh_thumbnail(cx);
        }
        cx.notify();
    }

    fn refresh_chapters(&mut self, cx: &mut Context<Self>) {
        let documents = self.state.read(cx).documents(self.video_id);
        let script = documents.iter().find(|d| d.kind == DocumentKind::Script);
        let found = script.map(|s| chapters(&s.blocks, DEFAULT_WPM)).unwrap_or_default();
        let has_script = script.is_some_and(|s| s.blocks.iter().any(|b| !b.text.trim().is_empty()));
        if has_script != self.sources.script {
            self.sources.script = has_script;
            cx.notify();
        }
        let short = self.state.read(cx).video(self.video_id).is_some_and(|v| v.format == VideoFormat::Short);
        let offer = match found.last() {
            _ if short => Err(SHORTS_HAVE_NO_CHAPTERS),
            None => Err(NO_SECTIONS),
            Some(_) if found.len() < MIN_CHAPTERS => Err(TOO_FEW_SECTIONS),
            Some(last) => Ok(ChapterList { text: chapters_text(&found), last_start: last.start_secs }),
        };
        if offer != self.chapters {
            self.chapters = offer;
            cx.notify();
        }
    }

    fn refresh_choices(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.state.read(cx).video(self.video_id).and_then(media::footage_dir) else { return };
        let mut cuts = PipelineService::try_global(cx)
            .map(|s| s.read(cx).rendered_cuts(self.video_id, cx))
            .unwrap_or_default();
        cuts.extend(self.draft.file.clone());
        cx.spawn(async move |this, cx| {
            let (choices, transcript) =
                cx.background_spawn(async move { (file_choices(&dir, &cuts), has_transcript(&dir)) }).await;
            this.update(cx, |this, cx| {
                if this.choices != choices || this.sources.transcript != transcript {
                    this.choices = choices;
                    this.sources.transcript = transcript;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn refresh_drawn(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.state.read(cx).video(self.video_id).and_then(media::thumbnails_dir) else { return };
        cx.spawn(async move |this, cx| {
            let drawn = cx.background_spawn(async move { list_thumbnails(&dir) }).await;
            this.update(cx, |this, cx| {
                if this.drawn != drawn {
                    this.drawn = drawn;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn details_job(&self, cx: &App) -> Option<DetailsJob> {
        self.assistant.as_ref()?.read(cx).details(self.video_id).cloned()
    }

    fn thumbnail_job(&self, cx: &App) -> Option<ThumbnailJob> {
        self.assistant.as_ref()?.read(cx).thumbnails(self.video_id).cloned()
    }

    fn open_write_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_pending(cx);
        open_details_dialog(self.video_id, self.sources, window, cx);
    }

    fn open_thumbnail_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_video = self.draft.file.is_some() || self.choices.iter().any(|c| c.source == "Footage");
        open_thumbnail_chat(cx.entity().downgrade(), self.video_id, has_video, window, cx);
    }

    pub(super) fn chosen_thumbnail(&self) -> Option<&Path> {
        self.draft.thumbnail.as_deref()
    }

    fn with_assistant(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut PublishAssistant, VideoId, &mut Context<PublishAssistant>),
    ) {
        if let Some(assistant) = &self.assistant {
            let id = self.video_id;
            assistant.update(cx, |a, cx| f(a, id, cx));
        }
    }

    fn refresh_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.draft.file.clone() else {
            self.file = None;
            return;
        };
        cx.spawn(async move |this, cx| {
            let details = cx
                .background_spawn(async move {
                    let size = std::fs::metadata(&path).ok().filter(|m| m.is_file()).map(|m| m.len());
                    let media = size.and_then(|_| rushes_pipeline::probe_media(&path));
                    FileDetails { path, size, media }
                })
                .await;
            this.update(cx, |this, cx| {
                if this.draft.file.as_ref() == Some(&details.path) {
                    this.file = Some(details);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn refresh_thumbnail(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.draft.thumbnail.clone() else {
            self.thumbnail_size = None;
            return;
        };
        cx.spawn(async move |this, cx| {
            let lookup = path.clone();
            let size = cx.background_spawn(async move { std::fs::metadata(&lookup).ok().map(|m| m.len()) }).await;
            this.update(cx, |this, cx| {
                if this.draft.thumbnail.as_ref() == Some(&path) {
                    this.thumbnail_size = Some((path, size));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_file(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.draft.file = path;
        self.file = None;
        self.refresh_file(cx);
        self.schedule_save(false, cx);
    }

    pub(super) fn set_thumbnail(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if path.as_deref().is_some_and(|p| !is_thumbnail_image(p)) {
            window.push_notification(Notification::warning(NOT_A_THUMBNAIL), cx);
            return;
        }
        self.draft.thumbnail = path;
        self.thumbnail_size = None;
        self.refresh_thumbnail(cx);
        self.schedule_save(false, cx);
    }

    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>, thumbnail: bool) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            match paths.await {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.update_in(cx, |this, window, cx| {
                            if thumbnail {
                                this.set_thumbnail(Some(path), window, cx);
                            } else {
                                this.set_file(Some(path), cx);
                            }
                        })
                        .ok();
                    }
                }
                Ok(Err(error)) => {
                    log_line!("rushes: file chooser failed: {error}");
                    _ = cx.update(|window, cx| {
                        window.push_notification(
                            Notification::error("Couldn’t open the file chooser. Drop the file on the card instead."),
                            cx,
                        );
                    });
                }
                _ => {}
            }
        })
        .detach();
    }

    fn is_uploading(&self, cx: &App) -> bool {
        self.service.read(cx).is_uploading_any(&[self.video_id])
    }

    fn on_drop(&mut self, target: FileTarget, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = paths.paths().iter().find(|p| p.is_file()).cloned() else { return };
        if target == FileTarget::Video && self.is_uploading(cx) {
            window.push_notification(Notification::warning(UPLOAD_FILE_LOCKED), cx);
            return;
        }
        match target {
            FileTarget::Video => self.set_file(Some(path), cx),
            FileTarget::Thumbnail => self.set_thumbnail(Some(path), window, cx),
        }
    }

    fn on_tag_input(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = input.read(cx).value().to_string();
        let (complete, rest) = match event {
            InputEvent::PressEnter { .. } => (value.as_str(), ""),
            InputEvent::Change if value.contains(',') => value.rsplit_once(',').unwrap_or_default(),
            _ => return,
        };
        let added = add_tags(&mut self.draft.tags, complete);
        let rest = rest.trim_start().to_owned();
        input.update(cx, |input, cx| input.set_value(rest, window, cx));
        if added {
            self.schedule_save(true, cx);
        }
    }

    fn remove_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        self.draft.tags.retain(|t| t != tag);
        self.schedule_save(true, cx);
    }

    fn set_privacy(&mut self, privacy: Privacy, cx: &mut Context<Self>) {
        self.draft.privacy = privacy;
        self.visibility_dirty = true;
        self.schedule_save(false, cx);
    }

    fn set_scheduled(&mut self, scheduled: bool, cx: &mut Context<Self>) {
        if scheduled {
            let picked = self.schedule.read(cx).date_time().start().and_then(utc_time);
            let video = self.state.read(cx).video(self.video_id).cloned().unwrap_or_else(|| Video::new(""));
            self.draft.publish_at =
                Some(picked.filter(|at| *at > Utc::now()).unwrap_or_else(|| default_schedule(&video)));
            self.unscheduled_privacy = Some(self.draft.privacy);
            self.draft.privacy = Privacy::Private;
        } else {
            self.draft.publish_at = None;
            if let Some(privacy) = self.unscheduled_privacy.take() {
                self.draft.privacy = privacy;
            }
        }
        self.visibility_dirty = true;
        self.schedule_save(false, cx);
    }

    fn insert_chapters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(chapters) = self.chapters.clone() else { return };
        let description = insert_chapters(&self.draft.description, &chapters.text);
        self.description.update(cx, |input, cx| input.replace_all(description, window, cx));
    }

    fn uploaded_before(&self, cx: &App) -> bool {
        self.state.read(cx).video(self.video_id).is_some_and(|v| v.youtube.is_some())
    }

    fn start_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_pending(cx);
        if !self.uploaded_before(cx) {
            self.upload_now(window, cx);
            return;
        }
        let title = self.draft_video(cx).map(|v| v.upload_title().to_owned()).unwrap_or_default();
        let panel = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let panel = panel.clone();
            dialog
                .title(format!("Upload “{title}” again?"))
                .description("YouTube gets a second copy of the video. The first upload stays on your channel.")
                .confirm()
                .ok_text("Upload again")
                .on_ok(move |_, window, cx| {
                    panel.update(cx, |p, cx| p.upload_now(window, cx)).ok();
                    true
                })
        });
    }

    fn upload_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.video_id;
        if let Err(error) = self.service.update(cx, |s, cx| s.start_upload(id, cx)) {
            self.on_upload_refused(&error, cx);
            window.push_notification(Notification::error(error.to_string()).title("Couldn’t start the upload"), cx);
        }
    }

    fn resume_upload(&mut self, job: &UploadJob, window: &mut Window, cx: &mut Context<Self>) {
        self.save_pending(cx);
        let id = job.id;
        if let Err(error) = self.service.update(cx, |s, cx| s.resume_upload(id, cx)) {
            self.on_upload_refused(&error, cx);
            window.push_notification(Notification::error(error.to_string()).title("Couldn’t resume the upload"), cx);
        }
    }

    fn on_upload_refused(&mut self, error: &UploadError, cx: &mut Context<Self>) {
        if matches!(error, UploadError::Blocked(reasons) if reasons.contains(&BlockingReason::FileMissing)) {
            self.refresh_file(cx);
        }
    }

    fn render_details(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title_len = self.draft_video(cx).map_or(0, |v| v.upload_title().chars().count());
        let job = self.details_job(cx);
        let writing = job == Some(DetailsJob::Writing);
        let mut heading = section_heading("Details");
        if let Some(button) = self.write_details_button(writing, cx) {
            heading = heading.action(button);
        }
        let chapters_button = Button::new("insert-chapters")
            .label("Insert chapters from script")
            .icon(IconName::ListOrdered)
            .small()
            .outline()
            .disabled(self.chapters.is_err() || writing)
            .on_click(cx.listener(|this, _, window, cx| this.insert_chapters(window, cx)));
        let file_secs = self
            .file
            .as_ref()
            .filter(|f| Some(&f.path) == self.draft.file.as_ref())
            .and_then(|f| f.media.as_ref())
            .map(|m| m.duration_secs);
        let past_the_end = match (&self.chapters, file_secs) {
            (Ok(list), Some(secs)) if f64::from(list.last_start) + 10.0 > secs => Some(format!(
                "The chosen file is {} long, but these chapters run to {}. YouTube ignores chapters past the end.",
                format_duration(secs),
                timestamp(list.last_start)
            )),
            _ => None,
        };
        let chapters_help = match (&self.chapters, past_the_end) {
            (Err(reason), _) => help_text(*reason, cx),
            (Ok(_), Some(warning)) => help_text(warning, cx).text_color(warning_text(cx)),
            (Ok(_), None) => {
                help_text(format!("Timestamps are estimated from the script at {DEFAULT_WPM} words per minute."), cx)
            }
        };
        v_flex()
            .gap_5()
            .child(heading)
            .children(job.map(|job| self.render_details_job(job, cx)))
            .child(
                FieldRow::new("Title")
                    .counter(title_len, TITLE_MAX_CHARS)
                    .help("Leave empty to use the video’s title.")
                    .control(Input::new(&self.title).id("publish-title").disabled(writing)),
            )
            .child(
                FieldRow::new("Description")
                    .counter(self.draft.description.len(), DESCRIPTION_MAX_BYTES)
                    .control(Textarea::new(&self.description).aria_label("Description").disabled(writing)),
            )
            .child(h_flex().gap_3().child(chapters_button).child(chapters_help.flex_1().min_w_0()))
            .child(
                FieldRow::new("Tags")
                    .counter(tags_length(&self.draft.tags), TAGS_MAX_CHARS)
                    .help("Press Enter or type a comma to add a tag.")
                    .control(self.render_tags(writing, cx)),
            )
            .child(
                FieldRow::new("Category").control(
                    div()
                        .max_w(rems(20.))
                        .child(Select::new(&self.category).id("publish-category").placeholder("Category")),
                ),
            )
    }

    fn write_details_button(&self, writing: bool, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.assistant.as_ref()?;
        let reason = (!self.sources.any())
            .then(|| SharedString::from("Write the script first, or run an AI edit to transcribe the footage."));
        let button = Button::new("write-details")
            .label("Write with AI…")
            .icon(IconName::Sparkles)
            .small()
            .outline()
            .disabled(writing || reason.is_some())
            .on_click(cx.listener(|this, _, window, cx| this.open_write_details(window, cx)));
        Some(state_tooltip("write-details-reason", reason, button))
    }

    fn render_details_job(&self, job: DetailsJob, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let cancelling = self.assistant.as_ref().is_some_and(|a| a.read(cx).is_cancelling_details(self.video_id));
        let (status, actions): (Div, Vec<Button>) = match job {
            DetailsJob::Writing => (
                h_flex().gap_2().child(Spinner::new().small().color(theme.muted_foreground)).child(
                    div().text_sm().child(if cancelling {
                        "Stopping…"
                    } else {
                        "Writing the title, description and tags…"
                    }),
                ),
                vec![
                    Button::new("cancel-write-details").label("Cancel").small().ghost().disabled(cancelling).on_click(
                        cx.listener(|this, _, _, cx| this.with_assistant(cx, |a, id, cx| a.cancel_details(id, cx))),
                    ),
                ],
            ),
            DetailsJob::Failed(error) => (
                status_line(IconName::CircleAlert, theme.danger, "Couldn’t write the details", Some(error), cx),
                vec![
                    Button::new("retry-write-details")
                        .label("Try again…")
                        .small()
                        .outline()
                        .on_click(cx.listener(|this, _, window, cx| this.open_write_details(window, cx))),
                    Button::new("dismiss-write-details")
                        .label("Dismiss")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.with_assistant(cx, |a, id, cx| a.dismiss_details(id, cx))
                        })),
                ],
            ),
            DetailsJob::Written(_) => (
                status_line(
                    IconName::Sparkles,
                    theme.muted_foreground,
                    "Written with AI",
                    Some(
                        if self.uploaded_before(cx) {
                            "Read them over before you save."
                        } else {
                            "Read them over before you upload."
                        }
                        .into(),
                    ),
                    cx,
                ),
                vec![
                    Button::new("undo-write-details").label("Undo").small().outline().on_click(cx.listener(
                        |this, _, _, cx| this.with_assistant(cx, |a, id, cx| a.undo_details(id, cx)),
                    )),
                    Button::new("dismiss-write-details")
                        .label("Dismiss")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.with_assistant(cx, |a, id, cx| a.dismiss_details(id, cx))
                        })),
                ],
            ),
        };
        h_flex()
            .id("details-job")
            .gap_3()
            .items_start()
            .justify_between()
            .child(status.flex_1().min_w_0())
            .child(h_flex().gap_1().flex_shrink_0().children(actions))
            .into_any_element()
    }

    fn render_tags(&self, writing: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .flex_wrap()
            .gap_1p5()
            .children(self.draft.tags.iter().map(|tag| {
                let remove = tag.clone();
                h_flex()
                    .gap_0p5()
                    .pl_2()
                    .pr_0p5()
                    .rounded(theme.radius)
                    .bg(theme.secondary)
                    .text_color(theme.secondary_foreground)
                    .text_sm()
                    .child(tag.clone())
                    .child(
                        Button::new(SharedString::from(format!("remove-tag-{tag}")))
                            .icon(IconName::Close)
                            .ghost()
                            .xsmall()
                            .accessibility_label(format!("Remove {tag}"))
                            .disabled(writing)
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_tag(&remove, cx))),
                    )
            }))
            .child(
                div()
                    .min_w(rems(12.))
                    .flex_1()
                    .child(Input::new(&self.tag_input).id("publish-tag-input").disabled(writing)),
            )
    }

    fn render_visibility(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let scheduled = self.draft.publish_at.is_some();
        let privacy_ix = Privacy::ALL.iter().position(|p| *p == self.draft.privacy).unwrap_or(0);
        v_flex()
            .gap_5()
            .child(section_heading("Visibility"))
            .child(
                FieldRow::new("Who can watch")
                    .help(if scheduled {
                        "Scheduled videos stay private until the publish time."
                    } else {
                        PRIVACY_HELP[privacy_ix]
                    })
                    .control(
                        RadioGroup::horizontal("publish-privacy")
                            .children(Privacy::ALL.map(Privacy::label))
                            .selected_index(Some(privacy_ix))
                            .disabled(scheduled)
                            .on_change(cx.listener(|this, ix: &usize, _, cx| {
                                if let Some(privacy) = Privacy::ALL.get(*ix) {
                                    this.set_privacy(*privacy, cx);
                                }
                            })),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        Switch::new("publish-schedule")
                            .label("Schedule")
                            .checked(scheduled)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| this.set_scheduled(*checked, cx))),
                    )
                    .when(scheduled, |this| {
                        this.child(
                            v_flex()
                                .gap_1p5()
                                .pl_10()
                                .child(
                                    div()
                                        .max_w(rems(20.))
                                        .child(DatePicker::new(&self.schedule).placeholder("Publish time")),
                                )
                                .child(help_text(
                                    format!(
                                        "YouTube makes the video public at this time ({}). Until then it stays private.",
                                        Local::now().format("UTC%:z")
                                    ),
                                    cx,
                                )),
                        )
                    }),
            )
            .child(help_text("Until Google audits your API project, YouTube locks uploads from it to private.", cx))
    }

    fn render_audience(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let uploaded = self.uploaded_before(cx);
        v_flex()
            .gap_5()
            .child(v_flex().gap_0p5().child(section_heading("Audience")).when(uploaded, |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("Changes here apply to the next upload; change the uploaded video in YouTube Studio."),
                )
            }))
            .child(
                FieldRow::new("Is this video made for kids?")
                    .help("YouTube requires an answer for every video. Videos made for kids have comments and personalized ads turned off.")
                    .control(
                        RadioGroup::vertical("publish-made-for-kids")
                            .children(["Yes, it’s made for kids", "No, it’s not made for kids"])
                            .selected_index(Some(if self.draft.made_for_kids { 0 } else { 1 }))
                            .on_change(cx.listener(|this, ix: &usize, _, cx| {
                                this.draft.made_for_kids = *ix == 0;
                                this.schedule_save(false, cx);
                            })),
                    ),
            )
    }

    fn render_upload(&self, cx: &mut Context<Self>) -> AnyElement {
        let reasons = self.blocking_reasons(cx);
        let service = self.service.read(cx);
        let job = service.latest_job(self.video_id).cloned();
        let destination = job.as_ref().and_then(|j| self.upload_destination(j, cx));
        let theme = cx.theme();
        let link = self.state.read(cx).video(self.video_id).and_then(|v| v.youtube.clone());
        let youtube_url = link.as_ref().map(|l| l.url.clone());
        let sync_error = link.as_ref().and_then(|l| match service.sync_state(&l.video_id) {
            Some(SyncState::Failed(msg)) => Some(msg.clone()),
            _ => None,
        });

        let body = match &job {
            Some(job) if service.is_active(job.id) => {
                let cancelling = service.is_cancelling(job.id);
                let transfer = service.transfer(job.id);
                let fraction = service.progress(job.id).unwrap_or(0.0);
                let (amount, eta) = match transfer.filter(|t| t.total() > 0) {
                    Some(t) => {
                        let mut amount = format!("{} of {}", format_bytes(t.sent()), format_bytes(t.total()));
                        if let Some(speed) = t.bytes_per_second() {
                            amount = format!("{amount} · {}/s", format_bytes(speed as u64));
                        }
                        (Some(amount), t.eta().map(format_eta))
                    }
                    None => (None, None),
                };
                let id = job.id;
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(if cancelling {
                                "Stopping…"
                            } else {
                                "Uploading…"
                            }))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{}%", (fraction * 100.0).floor())),
                            ),
                    )
                    .child(
                        Progress::new("upload-progress").value(fraction * 100.0).accessibility_label("Upload progress"),
                    )
                    .child(
                        v_flex()
                            .when_some(amount, |this, a| this.child(help_text(a, cx)))
                            .when_some(eta, |this, e| this.child(help_text(e, cx)))
                            .when_some(destination, |this, name| {
                                this.child(help_text(format!("Uploading to {name}."), cx))
                            }),
                    )
                    .child(h_flex().pt_1().child(
                        Button::new("cancel-upload").label("Cancel").small().outline().disabled(cancelling).on_click(
                            cx.listener(move |this, _, _, cx| this.service.update(cx, |s, cx| s.cancel_upload(id, cx))),
                        ),
                    ))
                    .into_any_element()
            }
            Some(job @ UploadJob { status: UploadStatus::Processing { .. } | UploadStatus::Done { .. }, .. })
                if !service.is_off_youtube(job, cx) =>
            {
                let processing = matches!(job.status, UploadStatus::Processing { .. });
                let (icon, headline, detail) = match (processing, service.processing(job.id)) {
                    (true, _) | (false, Some(ProcessingOutcome::Processing)) => {
                        (None, "Uploaded", Some("YouTube is processing the video."))
                    }
                    (false, Some(ProcessingOutcome::Ready)) => {
                        (Some(IconName::CircleCheck), "Uploaded to YouTube", Some("Processed and ready."))
                    }
                    (false, Some(ProcessingOutcome::StillProcessing)) => (
                        Some(IconName::CircleCheck),
                        "Uploaded to YouTube",
                        Some("YouTube is still processing it. YouTube Studio shows when it’s done."),
                    ),
                    (false, None) => (Some(IconName::CircleCheck), "Uploaded to YouTube", None),
                };
                let visibility = self.state.read(cx).video(self.video_id).and_then(|video| {
                    let link = video.youtube.as_ref()?;
                    Some(match service.youtube_video(&link.video_id) {
                        Some(info) => visibility_text(rules::core_privacy(info.privacy), info.publish_at),
                        None => visibility_text(
                            link.privacy,
                            video.publish.publish_at.filter(|_| video.status == VideoStatus::Scheduled),
                        ),
                    })
                });
                let studio_url =
                    link.as_ref().map(|l| format!("https://studio.youtube.com/video/{}/edit", l.video_id));
                v_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_start()
                            .child(div().pt_0p5().map(|this| match icon {
                                Some(icon) => this.child(Icon::new(icon).text_color(theme.success)),
                                None => this.child(Spinner::new().small().color(theme.muted_foreground)),
                            }))
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(headline))
                                    .when_some(visibility, |this, v| this.child(help_text(v, cx)))
                                    .when_some(detail, |this, d| this.child(help_text(d, cx))),
                            ),
                    )
                    .when_some(sync_error, |this, error| {
                        this.child(
                            v_flex()
                                .gap_2()
                                .child(status_line(
                                    IconName::TriangleAlert,
                                    theme.warning,
                                    "Couldn’t save changes",
                                    Some(error.into()),
                                    cx,
                                ))
                                .child(h_flex().child(
                                    Button::new("retry-sync")
                                        .label("Try again")
                                        .small()
                                        .outline()
                                        .on_click(cx.listener(|this, _, _, cx| this.save_to_youtube(cx))),
                                )),
                        )
                    })
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_x_4()
                            .gap_y_2()
                            .when_some(youtube_url, |this, url| this.child(youtube_link("open-on-youtube", url)))
                            .when_some(studio_url, |this, url| {
                                this.child(
                                    div().text_sm().child(
                                        Link::new("open-in-studio").href(url).child(
                                            h_flex()
                                                .gap_1()
                                                .child("YouTube Studio")
                                                .child(Icon::new(IconName::ExternalLink).xsmall()),
                                        ),
                                    ),
                                )
                            })
                            .child(
                                Button::new("upload-again")
                                    .label("Upload again…")
                                    .small()
                                    .outline()
                                    .disabled(!reasons.is_empty())
                                    .on_click(cx.listener(|this, _, window, cx| this.start_upload(window, cx))),
                            ),
                    )
                    .when(!reasons.is_empty(), |this| {
                        this.child(render_blockers(&reasons, &self.service, self.channel_key(), cx))
                    })
                    .into_any_element()
            }
            Some(job) if service.is_resumable(job) && self.draft.file.as_ref() == Some(&job.file) => {
                let status = match &job.status {
                    UploadStatus::Failed { error } => status_line(
                        IconName::TriangleAlert,
                        theme.warning,
                        "Upload stopped",
                        Some(error.clone().into()),
                        cx,
                    ),
                    _ => status_line(
                        IconName::CirclePause,
                        theme.muted_foreground,
                        "Upload cancelled",
                        Some("Resume continues where it stopped.".into()),
                        cx,
                    ),
                };
                let resume_job = job.clone();
                let resume_key = job.channel.clone().or_else(|| self.draft.channel.as_ref().map(|c| c.id.clone()));
                let resume_access = service.account_access_for(resume_key.as_deref());
                v_flex()
                    .gap_3()
                    .child(status)
                    .when_some(destination, |this, name| {
                        this.child(help_text(format!("Resume continues the upload to {name}."), cx))
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("resume-upload")
                                    .label("Resume")
                                    .icon(IconName::Upload)
                                    .small()
                                    .primary()
                                    .disabled(resume_access != AccountAccess::Connected)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.resume_upload(&resume_job, window, cx)
                                    })),
                            )
                            .child(
                                Button::new("upload-again")
                                    .label(if self.uploaded_before(cx) { "Start over…" } else { "Start over" })
                                    .small()
                                    .ghost()
                                    .disabled(!reasons.is_empty())
                                    .on_click(cx.listener(|this, _, window, cx| this.start_upload(window, cx))),
                            ),
                    )
                    .map(|this| match resume_access {
                        AccountAccess::NotConnected => this.child(help_text("Connect YouTube to resume.", cx)),
                        AccountAccess::Gone => {
                            this.child(help_text("Connect the account this upload went to again to resume.", cx))
                        }
                        AccountAccess::SigningIn => {
                            this.child(help_text("Finish signing in with your browser to resume.", cx))
                        }
                        AccountAccess::NeedsSignIn => this.child(
                            v_flex().gap_1p5().child(help_text("Sign in to YouTube again to resume.", cx)).children(
                                reconnect_button(&self.service, resume_key.as_deref(), cx)
                                    .map(|b| h_flex().child(b)),
                            ),
                        ),
                        AccountAccess::Connected if reasons.is_empty() => this,
                        AccountAccess::Connected => {
                            this.child(render_blockers(&reasons, &self.service, self.channel_key(), cx))
                        }
                    })
                    .into_any_element()
            }
            failed => {
                let last = failed.as_ref().and_then(|j| self.last_upload_note(j, cx));
                v_flex()
                    .gap_3()
                    .children(last)
                    .child(self.render_upload_button(reasons, cx))
                    .when_some(youtube_url, |this, url| this.child(youtube_link("open-on-youtube", url)))
                    .into_any_element()
            }
        };
        card("publish-upload", "Upload").child(body).into_any_element()
    }

    fn render_upload_button(&self, reasons: Vec<BlockingReason>, cx: &mut Context<Self>) -> impl IntoElement {
        let service = self.service.read(cx);
        let channel = (service.accounts().len() > 1)
            .then(|| self.draft_video(cx).and_then(|v| service.channel_for(&v)))
            .flatten()
            .and_then(|key| service.find_account(&key).map(YoutubeAccount::name));
        let summary = self.draft_video(cx).map(|v| upload_summary(&v, channel.as_deref()));
        v_flex()
            .gap_3()
            .child(
                h_flex().child(
                    Button::new("upload-to-youtube")
                        .label(if self.uploaded_before(cx) { "Upload again…" } else { "Upload to YouTube" })
                        .icon(IconName::Upload)
                        .primary()
                        .small()
                        .disabled(!reasons.is_empty())
                        .on_click(cx.listener(|this, _, window, cx| this.start_upload(window, cx))),
                ),
            )
            .map(|this| {
                if reasons.is_empty() {
                    this.when_some(summary, |this, s| this.child(help_text(s, cx)))
                } else {
                    this.child(render_blockers(&reasons, &self.service, self.channel_key(), cx))
                }
            })
    }

    fn last_upload_note(&self, job: &UploadJob, cx: &App) -> Option<Div> {
        let theme = cx.theme();
        match &job.status {
            UploadStatus::Failed { error } => Some(status_line(
                IconName::CircleAlert,
                theme.danger,
                "The last upload failed",
                Some(error.clone().into()),
                cx,
            )),
            UploadStatus::Cancelled if self.draft.file.as_ref() != Some(&job.file) => Some(status_line(
                IconName::CirclePause,
                theme.muted_foreground,
                "Upload cancelled",
                Some(format!("It was sending {}, not the file chosen now.", file_name(&job.file)).into()),
                cx,
            )),
            UploadStatus::Processing { .. } | UploadStatus::Done { .. } => Some(status_line(
                IconName::CircleAlert,
                theme.warning,
                "Not on YouTube anymore",
                Some("YouTube no longer has this video. It may have been deleted in YouTube Studio.".into()),
                cx,
            )),
            _ => None,
        }
    }

    fn render_account(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let service = self.service.read(cx);
        let theme = cx.theme();
        let chosen = self.draft.channel.clone();
        let key = chosen.as_ref().map(|c| c.id.clone());
        let gone = chosen.filter(|c| service.find_account(&c.id).is_none());
        let shown = gone.is_none().then(|| service.connection_for(key.as_deref()));
        let adding = service.is_signing_in() && !matches!(shown, Some(Connection::Connecting { .. }));
        let signing_in = service.is_signing_in();
        let problem =
            service.sign_in_problem().filter(|_| !signing_in && !matches!(shown, Some(Connection::Failed(_)))).cloned();
        let uploading = self.is_uploading(cx);
        let choices = self.draft_video(cx).map(|v| ChannelChoices::of(&v, cx));
        let panel = cx.weak_entity();
        let picker = choices.filter(|_| !service.accounts().is_empty()).map(|choices| {
            let button = Button::new("choose-account").label("Change").small().outline().dropdown_caret(true);
            let control = if uploading {
                button.disabled(true).into_any_element()
            } else {
                let choose: ChooseChannel = {
                    let panel = panel.clone();
                    Rc::new(move |key, cx| {
                        panel.update(cx, |p, cx| p.set_channel(key, cx)).ok();
                    })
                };
                button
                    .dropdown_menu(move |menu, _, _| {
                        let panel = panel.clone();
                        choices
                            .menu(menu.scrollable(true).check_side(Side::Right), choose.clone())
                            .separator()
                            .item(PopupMenuItem::new("Add account…").icon(IconName::Plus).disabled(signing_in).on_click(
                                move |_, _, cx| {
                                    panel.update(cx, |p, cx| p.add_account(cx)).ok();
                                },
                            ))
                    })
                    .into_any_element()
            };
            state_tooltip(
                "choose-account-reason",
                uploading.then_some(SharedString::from(UPLOAD_ACCOUNT_LOCKED)),
                control,
            )
        });
        let uses_default = key.is_none() && service.accounts().iter().filter(|a| a.has_channel()).count() > 1;
        v_flex()
            .gap_3()
            .map(|this| match &gone {
                Some(channel) => this.child(status_line(
                    IconName::CircleAlert,
                    theme.warning,
                    format!("“{}” isn’t connected", channel.name),
                    Some("Connect it again, or choose another account.".into()),
                    cx,
                )),
                None => this.child(ConnectionPanel::new("publish-connection", self.service.clone()).account(key)),
            })
            .when(adding, |this| {
                this.child(sign_in_progress(&self.service, service.sign_in_url().cloned(), cx))
            })
            .when_some(problem, |this, problem| {
                this.child(status_line(IconName::CircleAlert, theme.danger, "Couldn’t connect", Some(problem), cx))
            })
            .when(gone.is_some() && !signing_in, |this| {
                this.child(
                    h_flex().child(
                        Button::new("connect-account")
                            .label("Connect")
                            .small()
                            .disabled(service.config().is_err())
                            .on_click(cx.listener(|this, _, _, cx| this.add_account(cx))),
                    ),
                )
            })
            .when(uses_default, |this| this.child(help_text("Uploads to the default account.", cx)))
            .children(picker.map(|p| h_flex().child(p)))
    }

    fn render_file(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let panel = cx.weak_entity();
        let uploading = self.is_uploading(cx);
        let current = self.draft.file.clone();
        let choices = self.choices.clone();
        let chosen = current.clone();
        let label = if current.is_some() { "Change" } else { "Choose" };
        let picker = if uploading {
            Button::new("choose-video-file")
                .label(label)
                .small()
                .outline()
                .dropdown_caret(true)
                .disabled(true)
                .into_any_element()
        } else {
            Button::new("choose-video-file")
                .label(label)
                .small()
                .outline()
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu.scrollable(true).check_side(Side::Right);
                    for (ix, choice) in choices.iter().enumerate() {
                        if ix == 0 || choices[ix - 1].source != choice.source {
                            menu = menu.label(choice.source);
                        }
                        let (panel, path) = (panel.clone(), choice.path.clone());
                        menu = menu.item(
                            PopupMenuItem::new(file_name(&choice.path))
                                .icon(IconName::Film)
                                .checked(chosen.as_ref() == Some(&choice.path))
                                .on_click(move |_, _, cx| {
                                    panel.update(cx, |p, cx| p.set_file(Some(path.clone()), cx)).ok();
                                }),
                        );
                    }
                    if !choices.is_empty() {
                        menu = menu.separator();
                    }
                    let panel = panel.clone();
                    menu.item(PopupMenuItem::new("Choose file…").icon(IconName::FolderOpen).on_click(
                        move |_, window, cx| {
                            panel.update(cx, |p, cx| p.choose_file(window, cx, false)).ok();
                        },
                    ))
                })
                .into_any_element()
        };

        let body = match &current {
            Some(path) => {
                let details = self.file.as_ref().filter(|f| &f.path == path);
                let source = self.choices.iter().find(|c| &c.path == path).map(|c| c.source);
                let meta = match details {
                    None => "Reading file details…".to_owned(),
                    Some(FileDetails { size: None, .. }) => "The file is missing.".to_owned(),
                    Some(FileDetails { size: Some(size), media, .. }) => file_meta(*size, media.as_ref()),
                };
                let missing = details.is_some_and(|d| d.size.is_none());
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(
                        div()
                            .flex_shrink_0()
                            .size_9()
                            .rounded(theme.radius)
                            .bg(theme.secondary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(IconName::Film).text_color(theme.muted_foreground)),
                    )
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(file_name(path)))
                            .when_some(source, |this, s| {
                                this.child(div().text_xs().text_color(theme.muted_foreground).child(s))
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if missing { theme.danger } else { theme.muted_foreground })
                                    .child(meta),
                            ),
                    )
                    .into_any_element()
            }
            None => help_text(
                "Choose the AI edit’s final cut, a take from the footage, or any video file. You can also drop one here.",
                cx,
            )
            .into_any_element(),
        };
        let (drop_border, drop_fill) = (theme.primary, theme.drop_target);
        card("publish-file", "Video file").child(
            v_flex()
                .id("video-file-drop")
                .gap_3()
                .rounded(theme.radius)
                .drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style.border_1().border_color(drop_border).bg(drop_fill)
                })
                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    this.on_drop(FileTarget::Video, paths, window, cx)
                }))
                .child(body)
                .child(h_flex().child(state_tooltip(
                    "choose-video-file-reason",
                    uploading.then_some(UPLOAD_FILE_LOCKED.into()),
                    picker,
                ))),
        )
    }

    fn render_thumbnail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let job_line = self.thumbnail_job(cx).map(|j| self.render_thumbnail_job(j, cx));
        let drawn = self.render_drawn(cx);
        let generated = self.render_generated(job_line, drawn, cx);
        let theme = cx.theme();
        let current = self.draft.thumbnail.clone();
        let size = self.thumbnail_size.as_ref().filter(|(p, _)| Some(p) == current.as_ref()).map(|(_, s)| *s);
        let preview = match &current {
            Some(path) => img(path.clone())
                .w_full()
                .h_full()
                .rounded(theme.radius)
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_1()
                .text_color(theme.muted_foreground)
                .child(Icon::new(IconName::Image).large())
                .child(div().text_xs().child("Drop an image here"))
                .into_any_element(),
        };
        let mut notes = vec!["1280 × 720 JPG or PNG, up to 2 MB.".to_owned()];
        match size {
            Some(None) => notes.insert(0, "The image is missing.".to_owned()),
            Some(Some(bytes)) if bytes > THUMBNAIL_MAX_BYTES => {
                notes.insert(0, format!("This image is {}; YouTube takes up to 2 MB.", format_bytes(bytes)))
            }
            _ => {}
        }
        let (drop_border, drop_fill) = (theme.primary, theme.drop_target);
        card("publish-thumbnail", "Thumbnail").child(
            v_flex()
                .gap_3()
                .child(
                    div()
                        .id("thumbnail-drop")
                        .w_full()
                        .aspect_ratio(16. / 9.)
                        .rounded(theme.radius)
                        .overflow_hidden()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.muted)
                        .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(drop_border).bg(drop_fill))
                        .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                            this.on_drop(FileTarget::Thumbnail, paths, window, cx)
                        }))
                        .child(preview),
                )
                .when_some(current.as_ref(), |this, path| {
                    this.child(div().text_xs().text_color(theme.muted_foreground).truncate().child(file_name(path)))
                })
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("choose-thumbnail")
                                .label(if current.is_some() { "Change…" } else { "Choose image…" })
                                .small()
                                .outline()
                                .on_click(cx.listener(|this, _, window, cx| this.choose_file(window, cx, true))),
                        )
                        .when(current.is_some(), |this| {
                            this.child(
                                Button::new("remove-thumbnail")
                                    .label("Remove")
                                    .small()
                                    .ghost()
                                    .on_click(cx.listener(|this, _, window, cx| this.set_thumbnail(None, window, cx))),
                            )
                        }),
                )
                .child(help_text(notes.join(" "), cx))
                .children(generated),
        )
    }

    fn render_generated(
        &self,
        job_line: Option<AnyElement>,
        drawn: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.assistant.as_ref()?;
        let empty = job_line.is_none() && drawn.is_none();
        Some(
            v_flex()
                .gap_3()
                .pt_4()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Generated"))
                        .child(
                            Button::new("thumbnail-chat")
                                .label("Chat with Codex…")
                                .icon(IconName::Sparkles)
                                .small()
                                .outline()
                                .on_click(cx.listener(|this, _, window, cx| this.open_thumbnail_chat(window, cx))),
                        ),
                )
                .when(empty, |this| {
                    this.child(help_text(
                        "Codex draws them from the video’s title and script, and changes them as you ask.",
                        cx,
                    ))
                })
                .children(job_line)
                .children(drawn)
                .into_any_element(),
        )
    }

    fn render_thumbnail_job(&self, job: ThumbnailJob, cx: &mut Context<Self>) -> AnyElement {
        let cancelling = self.assistant.as_ref().is_some_and(|a| a.read(cx).is_cancelling_thumbnails(self.video_id));
        let theme = cx.theme();
        let (status, actions): (Div, Vec<Button>) = match job {
            ThumbnailJob::Working { activity } => (
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(div().pt_0p5().child(Spinner::new().small().color(theme.muted_foreground)))
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(if cancelling {
                                "Stopping…"
                            } else {
                                "Codex is working…"
                            }))
                            .child(help_text(activity.unwrap_or_else(|| "Drawing takes a few minutes.".into()), cx)),
                    ),
                vec![Button::new("cancel-thumbnails").label("Cancel").small().ghost().disabled(cancelling).on_click(
                    cx.listener(|this, _, _, cx| this.with_assistant(cx, |a, id, cx| a.cancel_thumbnails(id, cx))),
                )],
            ),
            ThumbnailJob::Failed(error) => (
                status_line(IconName::CircleAlert, theme.danger, "Codex couldn’t answer", Some(error), cx),
                vec![self.open_chat_button(cx), self.dismiss_thumbnails_button(cx)],
            ),
            ThumbnailJob::StoppedEarly(problem) => (
                status_line(IconName::TriangleAlert, theme.warning, "Codex stopped early", Some(problem), cx),
                vec![self.open_chat_button(cx), self.dismiss_thumbnails_button(cx)],
            ),
        };
        v_flex().id("thumbnail-job").gap_2().child(status).child(h_flex().gap_1().children(actions)).into_any_element()
    }

    fn open_chat_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("thumbnail-job-open-chat")
            .label("Open chat…")
            .small()
            .outline()
            .on_click(cx.listener(|this, _, window, cx| this.open_thumbnail_chat(window, cx)))
    }

    fn dismiss_thumbnails_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("dismiss-thumbnails").label("Dismiss").small().ghost().on_click(cx.listener(|this, _, _, cx| {
            this.with_assistant(cx, |a, id, cx| a.dismiss_thumbnails(id, cx))
        }))
    }

    fn render_drawn(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.drawn.is_empty() {
            return None;
        }
        let chosen = self.draft.thumbnail.as_ref();
        let tiles = self.drawn.iter().map(|path| {
            let target = path.clone();
            thumbnail_tile(SharedString::from(format!("drawn-{}", file_name(path))), path, chosen == Some(path), cx)
                .on_click(cx.listener(move |this, _, window, cx| this.set_thumbnail(Some(target.clone()), window, cx)))
                .into_any_element()
        });
        let none_chosen = !self.drawn.iter().any(|p| chosen == Some(p));
        Some(
            v_flex()
                .gap_2()
                .child(div().id("drawn-thumbnails").grid().grid_cols(2).gap_2().children(tiles))
                .when(none_chosen, |this| {
                    this.child(help_text("Choose one to use it. They’re in the video’s thumbnails folder.", cx))
                })
                .into_any_element(),
        )
    }
}

impl Render for PublishPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stacked = window.viewport_size().width < rems(56.).to_pixels(window.rem_size());
        let form = v_flex()
            .flex_1()
            .min_w(FORM_MIN_WIDTH)
            .gap_10()
            .child(self.render_details(cx))
            .child(self.render_visibility(cx))
            .child(self.render_audience(cx));
        let upload = self.render_upload(cx);
        let cards = [
            card("publish-account", "YouTube account").child(self.render_account(cx)).into_any_element(),
            self.render_file(cx).into_any_element(),
            self.render_thumbnail(cx).into_any_element(),
        ];
        div().id("publish-panel").w_full().map(|this| {
            if stacked {
                this.flex().flex_col().gap_10().child(upload).child(form).child(v_flex().w_full().gap_6().children(cards))
            } else {
                let side = v_flex().w(SIDE_COLUMN_WIDTH).flex_shrink_0().gap_6().child(upload).children(cards);
                this.flex().flex_row().items_start().gap_8().child(form).child(side)
            }
        })
    }
}

fn render_blockers(
    reasons: &[BlockingReason],
    service: &Entity<YoutubeService>,
    key: Option<&str>,
    cx: &App,
) -> impl IntoElement {
    let muted = cx.theme().muted_foreground;
    v_flex().id("upload-blockers").gap_1().children(reasons.iter().map(|reason| {
        let reconnect = (*reason == BlockingReason::NeedsSignIn).then(|| reconnect_button(service, key, cx)).flatten();
        h_flex()
            .gap_2()
            .items_start()
            .text_sm()
            .text_color(muted)
            .child(div().pt_0p5().child(Icon::new(IconName::Circle).xsmall()))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(reason.to_string())
                    .children(reconnect.map(|b| h_flex().child(b))),
            )
    }))
}

fn reconnect_button(service: &Entity<YoutubeService>, key: Option<&str>, cx: &App) -> Option<Button> {
    let Connection::NeedsSignIn(account) = service.read(cx).connection_for(key) else { return None };
    let busy = service.read(cx).is_signing_in();
    let service = service.clone();
    service.read(cx).config().is_ok().then(|| {
        Button::new("upload-reconnect")
            .label("Reconnect")
            .small()
            .outline()
            .disabled(busy)
            .on_click(move |_, _, cx| service.update(cx, |s, cx| s.reconnect(account.key(), cx)))
    })
}

fn visibility_text(privacy: Privacy, publish_at: Option<DateTime<Utc>>) -> String {
    match publish_at.filter(|at| privacy == Privacy::Private && *at > Utc::now()) {
        Some(at) => format!("Private · goes public {}", at.with_timezone(&Local).format("%a, %-d %b at %H:%M")),
        None => privacy.label().to_owned(),
    }
}

fn upload_summary(video: &Video, channel: Option<&str>) -> String {
    let uploads = match channel {
        Some(channel) => format!("Uploads to {channel} as"),
        None => "Uploads as".to_owned(),
    };
    match video.publish.publish_at {
        Some(at) => format!("{uploads} private and goes public {}.", at.with_timezone(&Local).format("on %a, %-d %b at %H:%M")),
        None => format!("{uploads} {}.", video.publish.privacy.label().to_lowercase()),
    }
}

fn file_meta(size: u64, media: Option<&MediaInfo>) -> String {
    let mut parts = vec![format_bytes(size)];
    if let Some(media) = media {
        parts.push(format_duration(media.duration_secs));
        if let (Some(w), Some(h)) = (media.width, media.height) {
            parts.push(format!("{w} × {h}"));
        }
    }
    parts.join(" · ")
}

fn file_choices(footage_dir: &Path, cuts: &[PathBuf]) -> Vec<FileChoice> {
    let mut choices: Vec<FileChoice> = kept_cuts(footage_dir)
        .into_iter()
        .filter(|p| cuts.contains(p))
        .map(|path| FileChoice { path, source: "AI edit" })
        .collect();
    let footage = media::list_footage(footage_dir).unwrap_or_default();
    choices.extend(
        footage
            .into_iter()
            .filter(|f| f.kind == MediaKind::Video)
            .map(|f| FileChoice { path: f.path, source: "Footage" }),
    );
    choices
}

fn is_thumbnail_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|e| THUMBNAIL_EXTENSIONS.contains(&e.as_str()))
}

fn add_tags(tags: &mut Vec<String>, text: &str) -> bool {
    let mut added = false;
    for tag in text.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if !tags.iter().any(|existing| existing.eq_ignore_ascii_case(tag)) {
            tags.push(tag.to_owned());
            added = true;
        }
    }
    added
}

fn category_index(id: &str) -> usize {
    let id = if id.is_empty() { rules::DEFAULT_CATEGORY } else { id };
    CATEGORIES.iter().position(|c| c.id == id).unwrap_or_default()
}

fn default_schedule(video: &Video) -> DateTime<Utc> {
    let tomorrow = Local::now().date_naive() + TimeDelta::days(1);
    let date = video.publish_date.filter(|d| *d >= tomorrow).unwrap_or(tomorrow);
    utc_time(date.and_time(NaiveTime::from_hms_opt(9, 0, 0).unwrap_or_default())).unwrap_or_else(Utc::now)
}

fn schedule_picker(
    value: NaiveDateTime,
    week_start: WeekStart,
    window: &mut Window,
    cx: &mut App,
) -> Entity<DatePickerState> {
    let today = Local::now().date_naive();
    cx.new(|cx| {
        let mut picker = DatePickerState::new(window, cx)
            .date_format("%a, %-d %b %Y, %H:%M")
            .time_precision(TimePrecision::Minute)
            .disabled_matcher(Matcher::interval(Some(today), None))
            .first_day_of_week(week_start.weekday());
        picker.set_date_time(PickerDateTime::Single(Some(value)), window, cx);
        picker
    })
}

fn local_time(at: DateTime<Utc>) -> NaiveDateTime {
    at.with_timezone(&Local).naive_local()
}

fn utc_time(local: NaiveDateTime) -> Option<DateTime<Utc>> {
    Local.from_local_datetime(&local).earliest().map(|at| at.with_timezone(&Utc))
}
