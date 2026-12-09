//! The Uploads page: every upload job, newest first.

use chrono::Local;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Rems,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
};
use rushes_core::{TagColor, UploadJob, UploadStatus};

use super::rules::AccountAccess;
use super::service::YoutubeService;
use super::ui::{upload_chip, upload_label, youtube_link};
use super::upload::{ProcessingOutcome, format_eta};
use crate::database::Chip;
use crate::route::{Route, VideoTab};
use crate::state::AppState;
use crate::ui::{
    CollectionTable, EmptyState, PageHeader, TableColumn, TableRowButton, display_title, file_name, format_bytes,
    format_when, page_frame, state_tooltip, video_icon,
};

const COLUMNS: [TableColumn; 5] = [
    TableColumn::fill("Video"),
    TableColumn::fixed("Status", Rems(10.5)),
    TableColumn::fixed("Started", Rems(9.)),
    TableColumn::fixed("Updated", Rems(9.)),
    TableColumn::fixed("", Rems(9.)).end(),
];

pub struct UploadsPage {
    state: Entity<AppState>,
    service: Entity<YoutubeService>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowAction {
    Cancel,
    Resume,
    Open,
}

impl UploadsPage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let service = YoutubeService::global(cx);
        let subscriptions =
            vec![cx.observe(&service, |_, _, cx| cx.notify()), cx.observe(&state, |_, _, cx| cx.notify())];
        Self { state, service, _subscriptions: subscriptions }
    }

    fn summary(&self, cx: &App) -> String {
        let service = self.service.read(cx);
        let jobs = service.jobs();
        let mut parts = vec![if jobs.len() == 1 { "1 upload".to_owned() } else { format!("{} uploads", jobs.len()) }];
        let active = service.active_upload_count();
        if active > 0 {
            parts.push(format!("{active} uploading"));
        }
        let resumable = jobs.iter().filter(|j| service.is_resumable(j)).count();
        if resumable > 0 {
            parts.push(format!("{resumable} can be resumed"));
        }
        parts.join(" · ")
    }

    fn row_action(&self, job: &UploadJob, cx: &App) -> Option<RowAction> {
        let service = self.service.read(cx);
        if service.is_active(job.id) {
            Some(RowAction::Cancel)
        } else if service.is_resumable(job) {
            Some(RowAction::Resume)
        } else if service.is_off_youtube(job, cx) {
            None
        } else {
            watch_url(job).map(|_| RowAction::Open)
        }
    }

    fn run(&mut self, action: RowAction, job: &UploadJob, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            RowAction::Cancel => self.service.update(cx, |s, cx| s.cancel_upload(job.id, cx)),
            RowAction::Resume => {
                if let Err(error) = self.service.update(cx, |s, cx| s.resume_upload(job.id, cx)) {
                    window.push_notification(Notification::error(error.to_string()).title("Couldn’t resume upload"), cx);
                }
            }
            RowAction::Open => {
                if let Some(url) = watch_url(job) {
                    cx.open_url(&url);
                }
            }
        }
    }

    fn render_row(&self, job: &UploadJob, cx: &mut Context<Self>) -> TableRowButton {
        let service = self.service.read(cx);
        let theme = cx.theme();
        let video = self.state.read(cx).video(job.video_id);
        let title = video.map_or("Deleted video", |v| display_title(v.upload_title())).to_owned();
        let icon = video.and_then(|v| v.icon.clone());
        let transfer = service.transfer(job.id);
        let progress = service.progress(job.id);
        let cancelling = service.is_cancelling(job.id);
        let off_youtube = service.is_off_youtube(job, cx);
        let detail: Option<SharedString> = match (&job.status, transfer) {
            _ if cancelling => Some("Stopping…".into()),
            _ if off_youtube => Some("YouTube no longer has this video.".into()),
            (_, Some(t)) if t.total() > 0 => {
                let mut parts = vec![format!("{} of {}", format_bytes(t.sent()), format_bytes(t.total()))];
                parts.extend(t.eta().map(format_eta));
                parts.extend(t.bytes_per_second().map(|bps| format!("{}/s", format_bytes(bps.round() as u64))));
                Some(parts.join(" · ").into())
            }
            (UploadStatus::Failed { error }, None) => Some(error.clone().into()),
            (UploadStatus::Processing { .. }, None) => Some("YouTube is processing the video.".into()),
            (UploadStatus::Done { .. }, None) => match service.processing(job.id) {
                Some(ProcessingOutcome::Ready) => Some("Processed and ready to watch.".into()),
                Some(ProcessingOutcome::StillProcessing) => Some("YouTube Studio shows when processing ends.".into()),
                _ => None,
            },
            _ => None,
        };
        let id = job.id.to_string();
        let channel = job.channel.clone().or_else(|| video.and_then(|v| service.channel_for(v)));
        let access = service.account_access_for(channel.as_deref());
        let action: Option<AnyElement> = match self.row_action(job, cx) {
            Some(RowAction::Open) => watch_url(job).map(|url| youtube_link(SharedString::from(format!("upload-{id}-open")), url)),
            Some(action) => {
                let job = job.clone();
                let (aid, label) = match action {
                    RowAction::Cancel => ("cancel", "Cancel"),
                    RowAction::Resume => ("resume", "Resume"),
                    RowAction::Open => ("open", "Open"),
                };
                let reason = match action {
                    RowAction::Resume if access != AccountAccess::Connected => Some("Connect YouTube to resume"),
                    _ => None,
                };
                let btn = Button::new(SharedString::from(format!("upload-{id}-{aid}")))
                    .label(label)
                    .small()
                    .outline()
                    .disabled(reason.is_some() || (action == RowAction::Cancel && cancelling))
                    .on_click(cx.listener(move |this, _, window, cx| this.run(action, &job, window, cx)));
                Some(state_tooltip(SharedString::from(format!("upload-{id}-{aid}-tip")), reason.map(Into::into), btn).into_any_element())
            }
            None => None,
        };
        let status_label = if off_youtube {
            "Not on YouTube".to_owned()
        } else {
            upload_label(&job.status, progress, service.is_resumable(job))
        };
        let [video_col, status_col, started_col, updated_col, actions_col] = COLUMNS;
        let video_id = job.video_id;
        let row = TableRowButton::new(SharedString::from(format!("upload-{id}")), format!("{title}, {status_label}"))
            .cell(
                video_col,
                h_flex().min_w_0().gap_1p5().items_start().child(video_icon(icon.as_deref())).child(
                    v_flex()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().font_weight(FontWeight::MEDIUM).truncate().child(title))
                        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(file_name(&job.file))),
                ),
            )
            .cell(
                status_col,
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .child(h_flex().child(if off_youtube {
                        Chip::new("Not on YouTube", TagColor::Gray).dot(true)
                    } else {
                        upload_chip(&job.status, progress, service.is_resumable(job))
                    }))
                    .when_some(progress, |this, p| {
                        this.child(Progress::new(SharedString::from(format!("upload-{id}-progress"))).value(p * 100.0).xsmall())
                    })
                    .when_some(detail, |this, detail| {
                        this.child(
                            div()
                                .id(SharedString::from(format!("upload-{id}-detail")))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .tooltip({
                                    let detail = detail.clone();
                                    move |window, cx| {
                                        let detail = detail.clone();
                                        Tooltip::element(move |_, _| div().max_w(Rems(24.)).child(detail.clone()))
                                            .build(window, cx)
                                    }
                                })
                                .child(detail),
                        )
                    }),
            )
            .cell(started_col, time_text(format_when(job.created_at, Local::now()), cx))
            .cell(updated_col, time_text(format_when(job.updated_at, Local::now()), cx))
            .action_cell(actions_col, h_flex().children(action));
        if video.is_none() {
            return row;
        }
        row.on_open(move |_, cx| AppState::global(cx).update(cx, |s, cx| s.open_video(video_id, VideoTab::Publish, cx)))
    }
}

impl Render for UploadsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let jobs: Vec<UploadJob> = self.service.read(cx).jobs().to_vec();
        let header = PageHeader::new("Uploads").subtitle(if jobs.is_empty() {
            "Videos you send to YouTube, newest first.".to_owned()
        } else {
            self.summary(cx)
        });
        let content = if jobs.is_empty() {
            let state = self.state.clone();
            EmptyState::new(
                "uploads-empty",
                IconName::CloudUpload,
                "No uploads yet",
                "Upload a video from its Publish tab. Its progress shows up here.",
            )
            .action(
                Button::new("uploads-go-to-videos")
                    .label("Go to videos")
                    .small()
                    .outline()
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.navigate(Route::default(), cx))),
            )
            .into_any_element()
        } else {
            let rows: Vec<TableRowButton> = jobs.iter().map(|j| self.render_row(j, cx)).collect();
            CollectionTable::new("uploads-table", &COLUMNS).rows(rows).into_any_element()
        };
        page_frame(header, content).id("uploads-page")
    }
}

fn time_text(text: String, cx: &App) -> Div {
    div().text_color(cx.theme().muted_foreground).truncate().child(text)
}

fn watch_url(job: &UploadJob) -> Option<String> {
    match &job.status {
        UploadStatus::Processing { video_id } | UploadStatus::Done { video_id } => {
            Some(rushes_youtube::watch_url(video_id))
        }
        _ => None,
    }
}
