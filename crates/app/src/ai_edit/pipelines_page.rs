//! [`PipelinesPage`]: every AI edit across all videos.

use std::time::Duration;

use chrono::Local;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::{
    Context, ElementId, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Rems, Render,
    Styled as _, Subscription, Task, Window, div,
};
use rushes_core::{PipelineRun, RunStatus};

use super::service::PipelineService;
use super::{format_cost, format_elapsed};
use crate::database::Chip;
use crate::database::colors::run_status_color;
use crate::route::{Route, VideoTab};
use crate::state::AppState;
use crate::ui::{
    CollectionTable, EmptyState, PageHeader, TableColumn, TableRowButton, display_title, format_when, page_frame,
    video_icon,
};

pub struct PipelinesPage {
    service: Entity<PipelineService>,
    state: Entity<AppState>,
    ticker: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl PipelinesPage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let service = PipelineService::global(cx);
        let state = AppState::global(cx);
        let subscriptions =
            vec![cx.observe(&service, |this, _, cx| this.sync_ticker(cx)), cx.observe(&state, |_, _, cx| cx.notify())];
        let mut page = Self { service, state, ticker: None, _subscriptions: subscriptions };
        page.sync_ticker(cx);
        page
    }

    fn sync_ticker(&mut self, cx: &mut Context<Self>) {
        let live = self.service.read(cx).runs().iter().any(|r| self.service.read(cx).live_phase(r.id).is_some());
        if live && self.ticker.is_none() {
            self.ticker = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        } else if !live {
            self.ticker = None;
        }
        cx.notify();
    }

    fn open(&mut self, run: &PipelineRun, cx: &mut Context<Self>) {
        let (id, video_id) = (run.id, run.video_id);
        self.service.update(cx, |s, cx| s.reveal_run(id, cx));
        self.state.update(cx, |s, cx| s.open_video(video_id, VideoTab::Footage, cx));
    }

    fn render_row(&self, run: &PipelineRun, cx: &mut Context<Self>) -> TableRowButton {
        let state = self.state.read(cx);
        let video = state.video(run.video_id);
        let title = video.map_or("Deleted video", |v| display_title(&v.title)).to_owned();
        let icon = video.and_then(|v| v.icon.clone());
        let agent_time = self.service.read(cx).agent_time(run.id, cx);
        let muted = cx.theme().muted_foreground;
        let page = cx.weak_entity();
        let [video_col, status, started, time_col, cost] = COLUMNS;
        let opened = run.clone();

        TableRowButton::new(ElementId::Name(format!("pipeline-run-{}", run.id).into()), format!("{title}, {}", run.status.label()))
            .cell(
                video_col,
                h_flex()
                    .min_w_0()
                    .gap_1p5()
                    .child(video_icon(icon.as_deref()))
                    .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(title)),
            )
            .cell(status, Chip::new(run.status.label(), run_status_color(run.status)).dot(true))
            .cell(started, div().truncate().text_color(muted).child(format_when(run.created_at, Local::now())))
            .cell(
                time_col,
                div().text_color(muted).child(match agent_time {
                    _ if run.status == RunStatus::Queued => "—".to_owned(),
                    t if !t.is_zero() && t < Duration::from_secs(1) => "<1s".to_owned(),
                    t => format_elapsed(t),
                }),
            )
            .cell(cost, div().text_color(muted).child(run.cost_usd.map_or("—".to_owned(), format_cost)))
            .on_open(move |_, cx| {
                _ = page.update(cx, |p, cx| p.open(&opened, cx));
            })
    }

    fn render_empty(&self) -> EmptyState {
        let state = self.state.clone();
        EmptyState::new(
            "pipelines-empty",
            IconName::WandSparkles,
            "No AI edits yet",
            "Start one from a video’s Footage & AI edit tab, once its takes are in.",
        )
        .action(
            Button::new("pipelines-go-to-videos")
                .outline()
                .small()
                .label("Go to videos")
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.navigate(Route::default(), cx))),
        )
    }
}

const COLUMNS: [TableColumn; 5] = [
    TableColumn::fill("Video"),
    TableColumn::fixed("Status", Rems(9.)),
    TableColumn::fixed("Started", Rems(9.)),
    TableColumn::fixed("Agent time", Rems(6.)).end(),
    TableColumn::fixed("Cost", Rems(5.)).end(),
];

impl Render for PipelinesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let runs = self.service.read(cx).runs().to_vec();
        let working = runs.iter().filter(|r| r.status.is_active()).count();
        let waiting = runs.iter().filter(|r| r.status == RunStatus::AwaitingApproval).count();
        let mut summary = vec![if runs.len() == 1 { "1 edit".to_owned() } else { format!("{} edits", runs.len()) }];
        if working > 0 {
            summary.push(format!("{working} running"));
        }
        if waiting > 0 {
            summary.push(format!("{waiting} waiting for approval"));
        }
        let header = PageHeader::new("AI edits").subtitle(if runs.is_empty() {
            "AI edits across all your videos, newest first.".to_owned()
        } else {
            summary.join(" · ")
        });
        let content = if runs.is_empty() {
            self.render_empty().into_any_element()
        } else {
            let rows: Vec<TableRowButton> = runs.iter().map(|r| self.render_row(r, cx)).collect();
            CollectionTable::new("pipelines-table", &COLUMNS).rows(rows).into_any_element()
        };
        page_frame(header, content).id("pipelines-page")
    }
}
