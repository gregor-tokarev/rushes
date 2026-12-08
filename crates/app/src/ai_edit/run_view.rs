//! The selected run of the AI edit panel: stepper, strategy/output/failure card, and activity log.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::stepper::{Stepper, StepperItem};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, ElementId, Entity, FollowMode, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, ListAlignment, ListSizingBehavior, ListState, ParentElement as _, Render,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, list, px,
    rems,
};
use rushes_core::document::strip_inline_markdown;
use rushes_core::{PipelineRun, RunId, RunStatus, VideoId};
use rushes_pipeline::{MediaInfo, RUSHES_TOOL_PREFIX, probe_media};

use super::service::{INTERRUPTED, LivePhase, PipelineService, RENDERED_WITH_ERROR, Setback, split_failure};
use super::timeline::{LogEvent, MarkerKind, PhaseKind, TimelineItem, fold_timeline};
use super::{format_cost, format_elapsed, format_media_info};
use crate::publish::{UPLOAD_FILE_LOCKED, YoutubeService};
use crate::route::VideoTab;
use crate::state::AppState;
use crate::ui::{Card, file_name, format_bytes, state_tooltip};

const TIMELINE_HEIGHT: f32 = 28.;
const PREVIEW_CHARS: usize = 280;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FeedbackPurpose {
    Strategy,
    Iterate,
    Continue,
}

struct OutputFacts {
    path: PathBuf,
    size: Option<u64>,
    info: Option<MediaInfo>,
}

pub(crate) struct RunView {
    service: Entity<PipelineService>,
    state: Entity<AppState>,
    run_id: Option<RunId>,
    notes: Entity<TextareaState>,
    feedback: Entity<TextareaState>,
    feedback_open: Option<FeedbackPurpose>,
    expanded: HashSet<u32>,
    items: Vec<TimelineItem>,
    folded_len: usize,
    rows: ListState,
    output: Option<OutputFacts>,
    output_task: Option<Task<()>>,
    action_error: Option<SharedString>,
    ticker: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl RunView {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let service = PipelineService::global(cx);
        let mut subscriptions = vec![cx.observe(&service, |this, _, cx| this.sync(cx))];
        if let Some(youtube) = YoutubeService::try_global(cx) {
            subscriptions.push(cx.observe(&youtube, |_, _, cx| cx.notify()));
        }
        Self {
            notes: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(2, 8)
                    .placeholder("Optional, e.g. keep the pause before the punchline")
            }),
            feedback: cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 10)),
            service,
            state: AppState::global(cx),
            run_id: None,
            feedback_open: None,
            expanded: HashSet::new(),
            items: Vec::new(),
            folded_len: 0,
            rows: ListState::new(0, ListAlignment::Top, rems(TIMELINE_HEIGHT).to_pixels(window.rem_size())),
            output: None,
            output_task: None,
            action_error: None,
            ticker: None,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn run_id(&self) -> Option<RunId> {
        self.run_id
    }

    pub(crate) fn set_run(&mut self, run_id: Option<RunId>, window: &mut Window, cx: &mut Context<Self>) {
        if self.run_id == run_id {
            return;
        }
        self.run_id = run_id;
        self.feedback_open = None;
        self.expanded.clear();
        self.items.clear();
        self.folded_len = 0;
        self.output = None;
        self.output_task = None;
        self.action_error = None;
        self.notes.update(cx, |n, cx| n.set_value("", window, cx));
        self.rows.reset(0);
        self.rows.set_follow_mode(FollowMode::Normal);
        if let Some(id) = run_id {
            self.service.update(cx, |s, cx| s.load_timeline(id, cx));
        }
        if self.live(cx).is_some() {
            self.rows.set_follow_mode(FollowMode::Tail);
        }
        self.sync(cx);
    }

    fn run<'a>(&self, cx: &'a App) -> Option<&'a PipelineRun> {
        self.run_id.and_then(|id| self.service.read(cx).run(id))
    }

    fn live(&self, cx: &App) -> Option<LivePhase> {
        self.run_id.and_then(|id| self.service.read(cx).live_phase(id))
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.run_id else { return };
        let timeline_len = self.service.read(cx).timeline(id).len();
        let live = self.live(cx).is_some();
        if timeline_len != self.folded_len {
            let items = fold_timeline(self.service.read(cx).timeline(id));
            self.set_items(items);
            self.folded_len = timeline_len;
        }
        if live && self.ticker.is_none() {
            self.rows.set_follow_mode(FollowMode::Tail);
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
        let output = self.run(cx).and_then(|r| r.output.clone()).filter(|_| !live);
        let stale = match (&output, &self.output) {
            (Some(path), Some(facts)) => *path != facts.path,
            (Some(_), None) => self.output_task.is_none(),
            (None, _) => {
                self.output = None;
                false
            }
        };
        if let (Some(path), true) = (output, stale) {
            self.probe_output(path, cx);
        }
        cx.notify();
    }

    fn set_items(&mut self, items: Vec<TimelineItem>) {
        let (old, new) = (self.items.len(), items.len());
        let same = self.items.iter().zip(&items).take_while(|(a, b)| a == b).count();
        if new < old {
            self.rows.reset(new);
        } else {
            if same < old {
                self.rows.remeasure_items(same..old);
            }
            self.rows.splice(old..old, new - old);
        }
        self.items = items;
    }

    fn probe_output(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.output_task = Some(cx.spawn(async move |this, cx| {
            let probed = path.clone();
            let (size, info) = cx
                .background_spawn(async move { (std::fs::metadata(&probed).ok().map(|m| m.len()), probe_media(&probed)) })
                .await;
            _ = this.update(cx, |this, cx| {
                this.output = Some(OutputFacts { path, size, info });
                this.output_task = None;
                cx.notify();
            });
        }));
    }

    fn act(
        &mut self,
        cx: &mut Context<Self>,
        action: impl FnOnce(&mut PipelineService, RunId, &mut Context<PipelineService>) -> Result<(), super::RunError>,
    ) {
        let Some(id) = self.run_id else { return };
        let res = self.service.update(cx, |s, cx| action(s, id, cx));
        self.action_error = res.err().map(|e| e.to_string().into());
        cx.notify();
    }

    fn approve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let notes = self.notes.read(cx).value().to_string();
        self.act(cx, |s, id, cx| s.approve(id, Some(notes), cx));
        if self.action_error.is_none() {
            self.notes.update(cx, |n, cx| n.set_value("", window, cx));
        }
    }

    fn open_feedback(&mut self, purpose: FeedbackPurpose, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = match purpose {
            FeedbackPurpose::Strategy => "What should change in the strategy?",
            FeedbackPurpose::Iterate => "What should change? The agent edits and renders again.",
            FeedbackPurpose::Continue => "How should the agent continue?",
        };
        self.feedback.update(cx, |f, cx| {
            f.set_placeholder(placeholder, window, cx);
            f.focus(window, cx);
        });
        self.feedback_open = Some(purpose);
        cx.notify();
    }

    fn send_feedback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.feedback.read(cx).value().trim().to_string();
        if message.is_empty() {
            return;
        }
        self.act(cx, |s, id, cx| s.send_feedback(id, message, cx));
        if self.action_error.is_none() {
            self.feedback.update(cx, |f, cx| f.set_value("", window, cx));
            self.feedback_open = None;
        }
    }

    fn use_for_upload(&mut self, cx: &mut Context<Self>) {
        let Some((video_id, output)) = self.run(cx).and_then(|r| Some((r.video_id, r.output.clone()?))) else { return };
        if is_uploading(video_id, cx) {
            return;
        }
        self.state.update(cx, |state, cx| {
            if let Some(mut video) = state.video(video_id).cloned()
                && video.publish.file.as_ref() != Some(&output)
            {
                video.publish.file = Some(output);
                state.update_video(video, cx);
            }
            state.open_video(video_id, VideoTab::Publish, cx);
        });
    }

    fn toggle_row(&mut self, seq: u32, cx: &mut Context<Self>) {
        if !self.expanded.remove(&seq) {
            self.expanded.insert(seq);
        }
        self.rows.pause_following_tail();
        if let Some(ix) = self.items.iter().position(|i| i.seq() == seq) {
            self.rows.remeasure_items(ix..ix + 1);
        }
        cx.notify();
    }

    fn last_phase(&self, cx: &App) -> Option<PhaseKind> {
        self.live(cx).map(|l| l.kind).or_else(|| {
            self.service.read(cx).timeline(self.run_id?).iter().rev().find_map(|e| match &e.event {
                LogEvent::Phase(s) => Some(s.phase),
                _ => None,
            })
        })
    }

    fn render_stepper(&self, run: &PipelineRun, cx: &App) -> impl IntoElement {
        let rendering_step = self.last_phase(cx).is_some_and(PhaseKind::renders);
        let restorable = run.status == RunStatus::Cancelled && self.service.read(cx).can_restore(run.id);
        let step = match run.status {
            RunStatus::Queued | RunStatus::Planning => 0,
            RunStatus::AwaitingApproval => 1,
            RunStatus::Cancelled if restorable => 1,
            RunStatus::Rendering => 2,
            RunStatus::Succeeded => 4,
            RunStatus::Failed | RunStatus::Cancelled => if rendering_step { 2 } else { 0 },
        };
        let stopped = match run.status {
            RunStatus::Failed => Some((IconName::CircleX, "failed", cx.theme().danger)),
            RunStatus::Cancelled if !restorable => Some((IconName::CircleSlash, "stopped", cx.theme().muted_foreground)),
            _ => None,
        };
        let steps = [
            (IconName::Search, "Plan"),
            (IconName::FileText, "Review strategy"),
            (IconName::Film, "Render"),
            (IconName::CircleCheck, "Done"),
        ];
        Stepper::new("run-stepper").small().text_center(true).selected_index(step).items(
            steps.into_iter().enumerate().map(|(ix, (icon, label))| match stopped {
                Some((icon, state, color)) if ix == step => {
                    StepperItem::new().icon(Icon::new(icon)).child(div().text_color(color).child(format!("{label} {state}")))
                }
                _ => StepperItem::new().icon(icon).child(label),
            }),
        )
    }

    fn render_live(&self, live: LivePhase, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let label = match (live.cancelling, live.kind) {
            (true, _) => "Stopping the agent…",
            (false, PhaseKind::Plan) => "Planning the edit…",
            (false, PhaseKind::Revise) => "Revising the strategy…",
            (false, PhaseKind::Approve) => "Rendering the edit…",
            (false, PhaseKind::Feedback) => "Applying your feedback…",
            (false, PhaseKind::Auto) => "Planning and rendering…",
        };
        let elapsed = (Utc::now() - live.started_at).to_std().unwrap_or_default();
        h_flex()
            .gap_3()
            .px_4()
            .py_3()
            .rounded(theme.radius_lg)
            .bg(theme.muted)
            .child(Spinner::new().small())
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
            .child(div().flex_1().text_sm().text_color(theme.muted_foreground).child(format_elapsed(elapsed)))
            .child(
                Button::new("run-cancel")
                    .outline()
                    .small()
                    .icon(IconName::CircleStop)
                    .label("Cancel")
                    .disabled(live.cancelling)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(id) = this.run_id {
                            this.service.update(cx, |s, cx| s.cancel(id, cx));
                        }
                    })),
            )
    }

    fn render_strategy(&self, run: &PipelineRun, cx: &mut Context<Self>) -> Card {
        let strategy = run.summary.clone().unwrap_or_else(|| "The agent did not describe a strategy.".to_owned());
        let id = run.id;
        let feedback = self.render_feedback(FeedbackPurpose::Strategy, cx);
        let theme = cx.theme();
        Card::new()
            .gap_4()
            .icon(Icon::new(IconName::FileText).text_color(theme.muted_foreground))
            .title("Proposed strategy")
            .description("Approve it to render, or ask for changes.")
            .child(markdown(element_id("strategy", id), strategy).into_any_element())
            .child(
                v_flex()
                    .gap_1p5()
                    .child(div().text_xs().text_color(theme.muted_foreground).child("Notes for the render"))
                    .child(Textarea::new(&self.notes).small()),
            )
            .children(feedback)
            .when(self.feedback_open.is_none(), |this| {
                this.child(
                    h_flex()
                        .gap_2()
                        .child(Button::new("run-discard").ghost().small().label("Discard").on_click(cx.listener(
                            move |this, _, _, cx| this.service.update(cx, |s, cx| s.cancel(id, cx)),
                        )))
                        .child(div().flex_1())
                        .child(
                            Button::new("run-request-changes")
                                .outline()
                                .small()
                                .icon(IconName::MessageSquare)
                                .label("Request changes…")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_feedback(FeedbackPurpose::Strategy, window, cx)
                                })),
                        )
                        .child(
                            Button::new("run-approve")
                                .primary()
                                .small()
                                .icon(IconName::Play)
                                .label("Approve & render")
                                .on_click(cx.listener(|this, _, window, cx| this.approve(window, cx))),
                        ),
                )
            })
    }

    fn render_output(&self, run: &PipelineRun, cx: &mut Context<Self>) -> Card {
        let output = run.output.clone().unwrap_or_default();
        let is_upload_file =
            self.state.read(cx).video(run.video_id).is_some_and(|v| v.publish.file.as_ref() == Some(&output));
        let file_locked = !is_upload_file && is_uploading(run.video_id, cx);
        let facts = self.output.as_ref().filter(|f| f.path == output);
        let meta = match facts {
            None => "Reading the file…".to_owned(),
            Some(f) => {
                let mut parts = Vec::new();
                if let Some(info) = &f.info {
                    parts.push(format_media_info(info));
                }
                if let Some(size) = f.size {
                    parts.push(format_bytes(size));
                }
                if parts.is_empty() { "The file is missing or unreadable.".to_owned() } else { parts.join(" · ") }
            }
        };
        let feedback = self.render_feedback(FeedbackPurpose::Iterate, cx);
        let theme = cx.theme();
        Card::new()
            .gap_4()
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        div()
                            .size_10()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .child(Icon::new(IconName::Film).text_color(theme.muted_foreground)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(file_name(&output)))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(meta)),
                    )
                    .when(is_upload_file, |this| {
                        this.child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(IconName::Check).xsmall())
                                .child("Set as the upload file"),
                        )
                    }),
            )
            .when_some(run.summary.clone(), |this, s| this.child(markdown(element_id("summary", run.id), s).into_any_element()))
            .children(feedback)
            .when(self.feedback_open.is_none(), |this| {
                let (open, reveal) = (output.clone(), output.clone());
                this.child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new("run-open-video")
                                .outline()
                                .small()
                                .icon(IconName::Play)
                                .label("Open video")
                                .on_click(move |_, _, cx| cx.open_with_system(&open)),
                        )
                        .child(
                            Button::new("run-show-in-folder")
                                .ghost()
                                .small()
                                .icon(IconName::FolderOpen)
                                .label("Open folder")
                                .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new("run-iterate")
                                .outline()
                                .small()
                                .icon(IconName::MessageSquare)
                                .label("Iterate…")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_feedback(FeedbackPurpose::Iterate, window, cx)
                                })),
                        )
                        .child(state_tooltip(
                            "run-use-for-upload-reason",
                            file_locked.then_some(UPLOAD_FILE_LOCKED.into()),
                            Button::new("run-use-for-upload")
                                .primary()
                                .small()
                                .icon(IconName::Upload)
                                .label(if is_upload_file { "Go to Publish" } else { "Use for upload" })
                                .disabled(file_locked)
                                .on_click(cx.listener(|this, _, _, cx| this.use_for_upload(cx))),
                        )),
                )
            })
    }

    fn render_failure(&self, run: &PipelineRun, cx: &mut Context<Self>) -> Card {
        let cancelled = run.status == RunStatus::Cancelled;
        let restorable = cancelled && self.service.read(cx).can_restore(run.id);
        let error = run.error.clone().unwrap_or_default();
        let (message, stderr) = split_failure(&error);
        let message = if restorable { "Restore it to approve or change it, or plan again." } else { message }.to_owned();
        let stderr = stderr.map(str::to_owned);
        let resumable = self.service.read(cx).can_continue(run.id);
        let feedback = self.render_feedback(FeedbackPurpose::Continue, cx);
        let theme = cx.theme();
        let (icon, title, color) = if restorable {
            (IconName::FileText, "Strategy discarded", theme.muted_foreground)
        } else if cancelled {
            (IconName::CircleStop, "Edit cancelled", theme.muted_foreground)
        } else {
            (IconName::CircleX, "Edit failed", theme.danger)
        };
        Card::new()
            .gap_4()
            .when(!cancelled, |this| this.border_color(theme.danger.opacity(0.4)))
            .icon(Icon::new(icon).text_color(color))
            .title(title)
            .when(!message.is_empty(), |this| this.child(div().text_sm().child(message)))
            .when_some(stderr, |this, stderr| this.child(code_block(stderr, cx)))
            .children(feedback)
            .when(self.feedback_open.is_none(), |this| {
                this.child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .when(resumable, |this| {
                            this.child(
                                Button::new("run-continue")
                                    .outline()
                                    .small()
                                    .icon(IconName::MessageSquare)
                                    .label("Continue with feedback…")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_feedback(FeedbackPurpose::Continue, window, cx)
                                    })),
                            )
                        })
                        .child(
                            Button::new("run-retry")
                                .when(restorable, |b| b.outline())
                                .when(!restorable, |b| b.primary())
                                .small()
                                .icon(IconName::RotateCcw)
                                .label(if restorable { "Plan again" } else { "Retry" })
                                .on_click(cx.listener(|this, _, _, cx| this.act(cx, |s, id, cx| s.retry(id, cx)))),
                        )
                        .when(restorable, |this| {
                            this.child(
                                Button::new("run-restore")
                                    .primary()
                                    .small()
                                    .icon(IconName::Undo2)
                                    .label("Restore strategy")
                                    .on_click(cx.listener(|this, _, _, cx| this.act(cx, |s, id, cx| s.restore(id, cx)))),
                            )
                        }),
                )
            })
    }

    fn render_setback(&self, run: &PipelineRun, cx: &mut Context<Self>) -> Option<AnyElement> {
        let setback = self.service.read(cx).setback(run.id)?;
        let strategy = run.status == RunStatus::AwaitingApproval;
        let (failed, title, message, stderr) = match setback {
            Setback::Stopped => (false, if strategy { "You stopped the revision" } else { "You stopped your last change" }, "", None),
            Setback::Failed(error) => {
                let (msg, stderr) = split_failure(error);
                match msg.strip_prefix(RENDERED_WITH_ERROR) {
                    Some(detail) => (true, "The agent stopped with an error after rendering", detail.trim(), stderr),
                    None if msg == INTERRUPTED => (
                        true,
                        if strategy { "The revision was interrupted" } else { "Your last change was interrupted" },
                        "Rushes closed while the agent worked.",
                        stderr,
                    ),
                    None => (true, if strategy { "The revision failed" } else { "Your last change failed" }, msg, stderr),
                }
            }
        };
        let rendered = matches!(setback, Setback::Failed(e) if e.starts_with(RENDERED_WITH_ERROR));
        let follow_up = if strategy {
            "The strategy below is the one from before."
        } else if rendered {
            "Watch this cut before uploading."
        } else {
            "The cut below is the one from before."
        };
        let message = if message.is_empty() { follow_up.to_owned() } else { format!("{message} {follow_up}") };
        let stderr = stderr.map(|s| code_block(s.to_owned(), cx));
        let theme = cx.theme();
        let (icon, color) = if failed { (IconName::CircleX, theme.danger) } else { (IconName::CircleStop, theme.muted_foreground) };
        Some(
            h_flex()
                .items_start()
                .gap_3()
                .px_4()
                .py_3()
                .rounded(theme.radius_lg)
                .bg(theme.muted)
                .child(div().pt_0p5().child(Icon::new(icon).small().text_color(color)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                        .child(div().text_sm().text_color(theme.muted_foreground).child(message))
                        .children(stderr.map(|s| div().pt_1().child(s))),
                )
                .child(
                    Button::new("run-setback-retry")
                        .outline()
                        .small()
                        .icon(IconName::RotateCcw)
                        .label("Retry")
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |s, id, cx| s.retry(id, cx)))),
                )
                .into_any_element(),
        )
    }

    fn render_feedback(&self, purpose: FeedbackPurpose, cx: &mut Context<Self>) -> Option<Div> {
        if self.feedback_open != Some(purpose) {
            return None;
        }
        Some(
            v_flex().gap_2().child(Textarea::new(&self.feedback).small()).child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(Button::new("run-feedback-cancel").ghost().small().label("Cancel").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.feedback_open = None;
                            cx.notify();
                        },
                    )))
                    .child(
                        Button::new("run-send-feedback")
                            .primary()
                            .small()
                            .label("Send feedback")
                            .on_click(cx.listener(|this, _, window, cx| this.send_feedback(window, cx))),
                    ),
            ),
        )
    }

    fn render_timeline(&self, live: bool, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let count = self.items.len();
        let body = if self.items.is_empty() {
            div()
                .px_4()
                .py_5()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(if live { "Waiting for the agent…" } else { "No activity recorded." })
                .into_any_element()
        } else {
            let rows = list(
                self.rows.clone(),
                cx.processor(|this: &mut Self, ix: usize, _, cx| match (this.run_id, this.items.get(ix)) {
                    (Some(run_id), Some(item)) => this.render_item(run_id, item, cx),
                    _ => div().into_any_element(),
                }),
            )
            .with_sizing_behavior(ListSizingBehavior::Auto)
            .w_full()
            .h(rems(TIMELINE_HEIGHT))
            .py_2();
            div()
                .id("run-activity")
                .relative()
                .h(rems(TIMELINE_HEIGHT))
                .overflow_hidden()
                .child(rows)
                .child(Scrollbar::vertical(&self.rows))
                .into_any_element()
        };
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Activity"))
                    .when(count > 0, |this| {
                        this.child(div().text_sm().text_color(theme.muted_foreground).child(count.to_string()))
                    }),
            )
            .child(div().rounded(theme.radius_lg).border_1().border_color(theme.border).overflow_hidden().child(body))
    }

    fn render_item(&self, run_id: RunId, item: &TimelineItem, cx: &mut Context<Self>) -> AnyElement {
        let seq = item.seq();
        let expanded = self.expanded.contains(&seq);
        let theme = cx.theme();
        let (muted, danger, success, border, muted_bg, radius) =
            (theme.muted_foreground, theme.danger, theme.success, theme.border, theme.muted, theme.radius);
        let mono_font = theme.mono_font_family.clone();
        let row_id = element_id(&format!("timeline-{seq}"), run_id);
        match item {
            TimelineItem::Phase { phase, text, retry, .. } => {
                let label = match (retry, phase) {
                    (true, _) => "Retried",
                    (false, PhaseKind::Plan) => "Planning started",
                    (false, PhaseKind::Auto) => "Edit started, strategy pre-approved",
                    (false, PhaseKind::Revise) => "You asked for a revised strategy",
                    (false, PhaseKind::Approve) => "You approved the strategy",
                    (false, PhaseKind::Feedback) => "You asked for changes",
                };
                divider(row_id, label, border, muted).when_some(text.clone().filter(|_| !retry), |this, text| {
                    this.child(div().mx_8().px_3().py_2().rounded(radius).bg(muted_bg).text_sm().child(text))
                })
            }
            TimelineItem::Marker { kind, cut, .. } => {
                let label: SharedString = match kind {
                    MarkerKind::Cancelled => "Cancelled".into(),
                    MarkerKind::Interrupted => INTERRUPTED.into(),
                    MarkerKind::Discarded => "You discarded the strategy".into(),
                    MarkerKind::Restored => "You restored the strategy".into(),
                    MarkerKind::CutKept => match cut.as_deref().and_then(Path::file_name) {
                        Some(name) => format!("Cut kept as {}", name.to_string_lossy()).into(),
                        None => "Cut kept".into(),
                    },
                };
                divider(row_id, label, border, muted)
            }
            TimelineItem::Message { text, .. } => {
                let long = text.trim().chars().count() > PREVIEW_CHARS;
                let body = if long && !expanded {
                    let plain: String = strip_inline_markdown(text).chars().take(PREVIEW_CHARS * 2).collect();
                    div().line_clamp(3).text_ellipsis().child(plain).into_any_element()
                } else {
                    markdown(element_id(&format!("message-{seq}"), run_id), text.clone()).into_any_element()
                };
                let toggle = long.then(|| {
                    Button::new(element_id(&format!("message-toggle-{seq}"), run_id))
                        .ghost()
                        .xsmall()
                        .label(if expanded { "Show less" } else { "Show more" })
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_row(seq, cx)))
                });
                row(row_id, Icon::new(IconName::Sparkles).text_color(muted)).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(body)
                        .children(toggle.map(|t| h_flex().ml_neg_1().child(t))),
                )
            }
            TimelineItem::Thinking { text, .. } => {
                let content = v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().text_sm().text_color(muted).child("Thinking"))
                    .when(expanded, |this| this.child(div().text_sm().text_color(muted).child(text.clone())));
                expandable(row(row_id, Icon::new(IconName::Brain).text_color(muted)).child(content), seq, expanded, cx)
            }
            TimelineItem::Tool { name, summary, output, .. } => {
                let failed = output.as_ref().is_some_and(|o| o.is_error);
                let details = expanded.then(|| output.as_ref().map(|o| code_block(o.summary.clone(), cx))).flatten();
                let base = row(row_id, Icon::new(tool_icon(name)).text_color(if failed { danger } else { muted }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .text_sm()
                                    .child(div().flex_shrink_0().font_weight(FontWeight::MEDIUM).child(tool_label(name).to_owned()))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(muted)
                                            .when(name == "Bash", |this| this.font_family(mono_font.clone()).text_xs())
                                            .child(summary.clone()),
                                    )
                                    .when(failed, |this| {
                                        this.child(div().flex_shrink_0().text_xs().text_color(danger).child("failed"))
                                    }),
                            )
                            .children(details),
                    );
                if item.is_expandable() { expandable(base, seq, expanded, cx) } else { base.child(div().w_4().flex_shrink_0()) }
            }
            TimelineItem::Problem { title, detail, .. } => {
                row(row_id, Icon::new(IconName::ShieldAlert).text_color(danger)).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(danger).child(title.clone()))
                        .when(!detail.is_empty(), |this| this.child(div().text_sm().child(detail.clone()))),
                )
            }
            TimelineItem::Finished { cost_usd, duration_ms, .. } => {
                let mut facts = vec!["Agent finished".to_owned()];
                if let Some(ms) = duration_ms {
                    facts.push(format_elapsed(Duration::from_millis(*ms)));
                }
                if let Some(cost) = cost_usd {
                    facts.push(format_cost(*cost));
                }
                row(row_id, Icon::new(IconName::CircleCheck).text_color(success))
                    .child(div().text_sm().text_color(muted).child(facts.join(" · ")))
            }
            TimelineItem::Background { lines, .. } => {
                let label = if lines.len() == 1 {
                    "1 background event".to_owned()
                } else {
                    format!("{} background events", lines.len())
                };
                let details = expanded.then(|| code_block(lines.join("\n"), cx));
                let base = row(row_id, Icon::new(IconName::Layers).text_color(muted)).child(
                    v_flex().flex_1().min_w_0().gap_1().child(div().text_sm().text_color(muted).child(label)).children(details),
                );
                expandable(base, seq, expanded, cx)
            }
        }
        .into_any_element()
    }
}

impl Render for RunView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(run) = self.run(cx).cloned() else { return div() };
        let live = self.live(cx);
        let stepper = self.render_stepper(&run, cx).into_any_element();
        let state_card: Option<AnyElement> = match (live, run.status) {
            (Some(live), _) => Some(self.render_live(live, cx).into_any_element()),
            (None, RunStatus::AwaitingApproval) => Some(self.render_strategy(&run, cx).into_any_element()),
            (None, RunStatus::Succeeded) => Some(self.render_output(&run, cx).into_any_element()),
            (None, RunStatus::Failed | RunStatus::Cancelled) => Some(self.render_failure(&run, cx).into_any_element()),
            _ => None,
        };
        let setback = if live.is_none() { self.render_setback(&run, cx) } else { None };
        let timeline = self.render_timeline(live.is_some(), cx);
        let danger = cx.theme().danger;
        v_flex()
            .gap_4()
            .child(stepper)
            .children(setback)
            .children(state_card)
            .when_some(self.action_error.clone(), |this, e| this.child(div().text_sm().text_color(danger).child(e)))
            .child(timeline)
    }
}

fn tool_label(name: &str) -> &str {
    match name.strip_prefix(RUSHES_TOOL_PREFIX) {
        Some("inventory") => "Footage",
        Some("add_footage") => "Add footage",
        Some("transcribe") => "Transcribe",
        Some("read_transcript") => "Read transcript",
        Some("phrase_words") => "Read words",
        Some("silences") => "Find pauses",
        Some("look") => "Look",
        Some("plan_cut") => "Plan cut",
        Some("render") => "Render",
        Some("check") => "Check",
        _ => name,
    }
}

fn tool_icon(name: &str) -> IconName {
    match name.strip_prefix(RUSHES_TOOL_PREFIX) {
        Some("inventory") => IconName::ListVideo,
        Some("add_footage") => IconName::FilePlus,
        Some("transcribe") => IconName::Captions,
        Some("read_transcript" | "phrase_words") => IconName::FileText,
        Some("silences") => IconName::AudioLines,
        Some("look") => IconName::Eye,
        Some("plan_cut") => IconName::Scissors,
        Some("render") => IconName::Clapperboard,
        Some("check") => IconName::ShieldCheck,
        Some(_) => IconName::Wrench,
        None => match name {
            "Bash" | "Shell" | "run_command" => IconName::SquareTerminal,
            "Read" | "read_file" | "view_file" | "list_dir" => IconName::FileText,
            "Write" | "write_file" | "write_to_file" => IconName::FilePlus,
            "Edit" | "edit_file" | "replace_file_content" => IconName::FilePen,
            "Glob" | "Grep" | "find_by_name" | "grep_search" => IconName::Search,
            _ => IconName::Wrench,
        },
    }
}

fn divider(id: ElementId, label: impl Into<SharedString>, border: Hsla, muted: Hsla) -> Stateful<Div> {
    v_flex().id(id).w_full().gap_2().px_4().pt_3().pb_1().child(
        h_flex()
            .gap_3()
            .child(div().flex_1().h(px(1.)).bg(border))
            .child(div().text_xs().text_color(muted).child(label.into()))
            .child(div().flex_1().h(px(1.)).bg(border)),
    )
}

fn row(id: ElementId, icon: Icon) -> Stateful<Div> {
    h_flex().id(id).w_full().items_start().gap_3().px_4().py_1p5().child(div().w_4().flex_shrink_0().pt_0p5().child(icon.small()))
}

fn expandable(row: Stateful<Div>, seq: u32, expanded: bool, cx: &mut Context<RunView>) -> Stateful<Div> {
    let (hover, muted) = (cx.theme().muted.opacity(0.6), cx.theme().muted_foreground);
    row.hover(move |style| style.bg(hover))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle_row(seq, cx)))
        .child(div().w_4().flex_shrink_0().pt_0p5().child(
            Icon::new(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall().text_color(muted),
        ))
}

fn is_uploading(video_id: VideoId, cx: &App) -> bool {
    YoutubeService::try_global(cx).is_some_and(|y| y.read(cx).is_uploading_any(&[video_id]))
}

fn code_block(text: impl Into<SharedString>, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .px_3()
        .py_2()
        .rounded(theme.radius)
        .bg(theme.muted)
        .font_family(theme.mono_font_family.clone())
        .text_xs()
        .text_color(theme.foreground)
        .whitespace_normal()
        .child(text.into())
}

fn markdown(id: ElementId, text: impl Into<SharedString>) -> TextView {
    TextView::markdown(id, text).selectable(true)
}

fn element_id(part: &str, run: RunId) -> ElementId {
    ElementId::Name(format!("{part}-{run}").into())
}
