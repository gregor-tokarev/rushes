//! First-run onboarding: pick a media folder and how to start.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::stepper::{Stepper, StepperItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Window, div, rems,
};

use crate::settings_page::MediaFolderField;
use crate::state::AppState;
use crate::ui::ChoiceCard;
use crate::wizard;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Welcome,
    GetStarted,
}

impl Step {
    const ALL: [Step; 2] = [Step::Welcome, Step::GetStarted];

    fn index(self) -> usize {
        match self {
            Step::Welcome => 0,
            Step::GetStarted => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartChoice {
    #[default]
    SampleVideos,
    FirstVideo,
    Empty,
}

pub struct Onboarding {
    state: Entity<AppState>,
    step: Step,
    media_folder: Entity<MediaFolderField>,
    choice: StartChoice,
}

impl Onboarding {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            state: AppState::global(cx),
            step: Step::Welcome,
            media_folder: cx.new(|cx| MediaFolderField::new("onboarding-media-root", window, cx)),
            choice: StartChoice::default(),
        }
    }

    fn next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.step {
            Step::Welcome => {
                if self.media_folder.update(cx, |field, cx| field.commit(window, cx)) {
                    self.step = Step::GetStarted;
                    cx.notify();
                }
            }
            Step::GetStarted => self.finish(window, cx),
        }
    }

    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choice = self.choice;
        self.state.update(cx, |state, cx| {
            if choice == StartChoice::SampleVideos {
                state.seed_sample_workspace(cx);
            }
            state.complete_onboarding(cx);
        });
        if choice == StartChoice::FirstVideo {
            window.defer(cx, |window, cx| wizard::open_new_video_dialog(None, window, cx));
        }
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.step {
            Step::Welcome => v_flex()
                .gap_5()
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().font_medium().child("Media folder"))
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child("Each video gets its own folder here for raw takes and AI edit outputs. You can change this later in Settings."),
                        )
                        .child(self.media_folder.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("YouTube publishing and AI editing can be configured anytime in Settings."),
                )
                .into_any_element(),
            Step::GetStarted => {
                let choice = |id: &'static str, value: StartChoice, icon: IconName, title: &'static str, desc: &'static str| {
                    ChoiceCard::new(id, Icon::new(icon).small(), title, desc)
                        .selected(self.choice == value)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.choice = value;
                            cx.notify();
                        }))
                };
                v_flex()
                    .gap_2()
                    .child(choice(
                        "start-samples",
                        StartChoice::SampleVideos,
                        IconName::Sparkles,
                        "Start with sample videos",
                        "A few example videos with scripts to see how planning, writing and publishing fit together.",
                    ))
                    .child(choice(
                        "start-first-video",
                        StartChoice::FirstVideo,
                        IconName::Plus,
                        "Create my first video",
                        "Open the New video dialog and start writing.",
                    ))
                    .child(choice(
                        "start-empty",
                        StartChoice::Empty,
                        IconName::Inbox,
                        "Start empty",
                        "An empty database, ready for your ideas.",
                    ))
                    .into_any_element()
            }
        }
    }
}

impl Render for Onboarding {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, description): (SharedString, SharedString) = match self.step {
            Step::Welcome => (
                "Welcome to Rushes".into(),
                "Your production home for YouTube videos — scripts, AI editing, and publishing in one place.".into(),
            ),
            Step::GetStarted => (
                "How do you want to start?".into(),
                "You can add, change or delete videos at any time.".into(),
            ),
        };
        let last = self.step == Step::GetStarted;

        let card = v_flex()
            .id("onboarding-card")
            .w_full()
            .max_w(rems(38.))
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .shadow_lg()
            .child(
                div().px_8().pt_6().pb_5().border_b_1().border_color(cx.theme().border).child(
                    Stepper::new("onboarding-steps")
                        .small()
                        .text_center(true)
                        .selected_index(self.step.index())
                        .items([
                            StepperItem::new().icon(Icon::new(IconName::FolderOpen)).child("Setup"),
                            StepperItem::new().icon(Icon::new(IconName::Rocket)).child("Get started"),
                        ])
                        .on_click(cx.listener(|this, ix: &usize, _, cx| {
                            if let Some(&step) = Step::ALL.get(*ix)
                                && *ix < this.step.index()
                            {
                                this.step = step;
                                cx.notify();
                            }
                        })),
                ),
            )
            .child(
                v_flex()
                    .px_8()
                    .py_6()
                    .gap_5()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_2xl().font_semibold().child(title))
                            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(description)),
                    )
                    .child(self.render_body(cx)),
            )
            .child(
                h_flex()
                    .px_8()
                    .py_4()
                    .gap_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .when(last, |this| {
                        this.child(
                            Button::new("onboarding-back")
                                .ghost()
                                .label("Back")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.step = Step::Welcome;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("onboarding-next")
                            .primary()
                            .label(if last { "Get started" } else { "Continue" })
                            .on_click(cx.listener(|this, _, window, cx| this.next(window, cx))),
                    ),
            );

        v_flex()
            .id("onboarding")
            .size_full()
            .items_center()
            .justify_center()
            .p_6()
            .bg(cx.theme().muted.opacity(0.4))
            .child(card)
    }
}
