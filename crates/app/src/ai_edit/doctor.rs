//! [`DoctorChecklist`]: what an AI edit needs on this machine, and how to fix what is missing.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Div, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, Stateful, Styled as _, Subscription, Window, div,
};
use rushes_core::settings::AgentHarness;
use rushes_pipeline::{Check, Doctor};

use super::service::PipelineService;

pub struct DoctorChecklist {
    service: Entity<PipelineService>,
    compact: bool,
    _subscription: Subscription,
}

struct Requirement<'a> {
    key: &'static str,
    name: &'static str,
    check: &'a Check,
    fix: String,
}

impl DoctorChecklist {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let service = PipelineService::global(cx);
        let subscription = cx.observe(&service, |_, _, cx| cx.notify());
        Self { service, compact: false, _subscription: subscription }
    }

    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    fn render_header(&self, doctor: Option<&Doctor>, checking: bool, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let missing = doctor.map_or(0, |d| requirements(d, cx).iter().filter(|r| !r.check.ok).count());
        let (icon, title, subtitle): (Option<Icon>, SharedString, SharedString) = match doctor {
            None => (None, "Checking requirements…".into(), "This takes a few seconds.".into()),
            Some(_) if missing == 0 => (
                Some(Icon::new(IconName::CircleCheck).small().text_color(theme.success)),
                "Ready for AI edits".into(),
                "Everything AI edits need is installed.".into(),
            ),
            Some(_) => (
                Some(Icon::new(IconName::TriangleAlert).small().text_color(theme.warning)),
                if missing == 1 {
                    "1 requirement missing".into()
                } else {
                    format!("{missing} requirements missing").into()
                },
                "AI edits can start once these are fixed.".into(),
            ),
        };
        h_flex()
            .gap_3()
            .child(match icon {
                Some(icon) => icon.into_any_element(),
                None => Spinner::new().small().into_any_element(),
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                    .when(!self.compact, |this| {
                        this.child(div().text_xs().text_color(theme.muted_foreground).child(subtitle))
                    }),
            )
            .child(
                Button::new("doctor-recheck")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .label("Re-check")
                    .loading(checking)
                    .disabled(checking)
                    .on_click(cx.listener(|this, _, _, cx| this.service.update(cx, |s, cx| s.refresh_doctor(cx)))),
            )
    }

    fn render_row(&self, requirement: &Requirement, cx: &App) -> Stateful<Div> {
        let theme = cx.theme();
        let ok = requirement.check.ok;
        h_flex()
            .id(requirement.key)
            .items_start()
            .gap_3()
            .child(div().pt_0p5().child(
                Icon::new(if ok { IconName::CircleCheck } else { IconName::CircleX }).small().text_color(if ok {
                    theme.success
                } else {
                    theme.danger
                }),
            ))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(requirement.name))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(requirement.check.detail.clone()))
                    .when(!ok, |this| {
                        this.child(
                            div().pt_1().text_xs().child(
                                TextView::markdown(format!("doctor-fix-{}", requirement.key), requirement.fix.clone())
                                    .selectable(true),
                            ),
                        )
                    }),
            )
    }
}

impl Render for DoctorChecklist {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let service = self.service.read(cx);
        let doctor = service.doctor().cloned();
        let checking = service.is_checking();
        let header = self.render_header(doctor.as_ref(), checking, cx);
        let rows = doctor.as_ref().map(|d| requirements(d, cx)).unwrap_or_default();
        let shown: Vec<_> = rows.iter().filter(|r| !self.compact || !r.check.ok).collect();
        v_flex().w_full().gap_4().child(header).when(!shown.is_empty(), |this| {
            this.child(v_flex().gap_3().children(shown.iter().map(|r| self.render_row(r, cx))))
        })
    }
}

fn requirements<'a>(doctor: &'a Doctor, cx: &App) -> Vec<Requirement<'a>> {
    let harness = PipelineService::global(cx).read(cx).state().read(cx).settings().pipeline.agent_harness;
    let install_ffmpeg = if cfg!(target_os = "macos") {
        "Install ffmpeg with `brew install ffmpeg`"
    } else if cfg!(windows) {
        "Install ffmpeg with `winget install ffmpeg`"
    } else {
        "Install ffmpeg with your package manager, for example `sudo apt install ffmpeg`"
    };
    vec![
        Requirement {
            key: "agent",
            name: harness.label(),
            check: &doctor.agent,
            fix: match harness {
                AgentHarness::Codex => {
                    "Run `codex --version` in Terminal and sign in with `codex`, or set a custom path in Settings > AI editing."
                }
                AgentHarness::Claude => {
                    "Install with `npm install -g @anthropic-ai/claude-code` and run `claude` once to sign in, or set the command in Settings > AI editing."
                }
                AgentHarness::Antigravity => {
                    "Install Antigravity CLI (`agy`) from [antigravity.google](https://antigravity.google) and run `agy` once to sign in."
                }
            }
            .to_owned(),
        },
        Requirement {
            key: "ffmpeg",
            name: "ffmpeg",
            check: &doctor.ffmpeg,
            fix: format!("{install_ffmpeg}; AI edits cut and render with it."),
        },
        Requirement {
            key: "ffprobe",
            name: "ffprobe",
            check: &doctor.ffprobe,
            fix: format!("{install_ffmpeg}; ffprobe comes with it."),
        },
        Requirement {
            key: "elevenlabs",
            name: "ElevenLabs API key",
            check: &doctor.elevenlabs,
            fix: "Paste a key from [elevenlabs.io/app/settings/api-keys](https://elevenlabs.io/app/settings/api-keys) into Settings > AI editing."
                .to_owned(),
        },
    ]
}
