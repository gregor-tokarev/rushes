//! The YouTube section of Settings: Google OAuth client and signed-in accounts.

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::collapsible::Collapsible;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::link::Link;
use gpui_kit::component::setting::{SettingField, SettingGroup, SettingItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Axis, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Styled as _, Subscription, Task, Window, div,
};
use rushes_core::settings::YoutubeSettings as CoreYoutubeSettings;

use super::service::{YoutubeAccount, YoutubeService};
use super::ui::{
    AccountSummary, ConnectionPanel, confirm_disconnect, help_text, needs_sign_in_line, reconnect_button,
    sign_in_progress, status_line,
};
use crate::state::{AppEvent, AppState};
use crate::ui::{FIELD_MAX_WIDTH, setting_group};

const SAVE_DELAY: Duration = Duration::from_millis(500);

const GOOGLE_STEPS: [(&str, Option<(&str, &str)>); 6] = [
    ("Create a project in Google Cloud (e.g. Rushes).", Some(("New project", "https://console.cloud.google.com/projectcreate"))),
    ("Enable the YouTube Data API v3.", Some(("YouTube Data API v3", "https://console.cloud.google.com/apis/library/youtube.googleapis.com"))),
    ("In Google Auth Platform, set app name Rushes and audience External.", Some(("Google Auth Platform", "https://console.cloud.google.com/auth/overview"))),
    ("Under Audience, keep Testing and add your channel's Google account as a test user.", Some(("Audience", "https://console.cloud.google.com/auth/audience"))),
    ("Under Clients, create a Desktop app client and copy its client ID and secret.", Some(("Clients", "https://console.cloud.google.com/auth/clients"))),
    ("Paste both here, then click Connect.", None),
];

pub struct YoutubeSettings {
    state: Entity<AppState>,
    service: Entity<YoutubeService>,
    client_id: Entity<InputState>,
    client_secret: Entity<InputState>,
    dirty: bool,
    save_task: Option<Task<()>>,
    steps_open: bool,
    _subscriptions: Vec<Subscription>,
}

impl YoutubeSettings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let service = YoutubeService::global(cx);
        let yt = state.read(cx).settings().youtube.clone();
        let client_id = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("1234567890-abc.apps.googleusercontent.com")
                .default_value(yt.client_id)
        });
        let client_secret = cx.new(|cx| {
            InputState::new(window, cx).placeholder("GOCSPX-…").masked(true).default_value(yt.client_secret)
        });

        let mut subscriptions = vec![
            cx.observe(&service, |_, _, cx| cx.notify()),
            cx.subscribe_in(&state, window, Self::on_app_event),
            cx.on_release(|this, cx| this.save_pending(cx)),
            cx.on_app_quit(|this, cx| {
                this.save_pending(cx);
                async {}
            }),
        ];
        for field in [&client_id, &client_secret] {
            subscriptions.push(cx.subscribe(field, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.schedule_save(cx);
                }
            }));
        }
        Self {
            state,
            service,
            client_id,
            client_secret,
            dirty: false,
            save_task: None,
            steps_open: false,
            _subscriptions: subscriptions,
        }
    }

    fn save_pending(&mut self, cx: &mut App) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let youtube = CoreYoutubeSettings {
            client_id: self.client_id.read(cx).value().trim().to_owned(),
            client_secret: self.client_secret.read(cx).value().trim().to_owned(),
        };
        self.state.update(cx, |s, cx| s.update_settings(cx, |st| st.youtube = youtube));
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            this.update(cx, |this, cx| this.save_pending(cx)).ok();
        }));
        cx.notify();
    }

    fn on_app_event(&mut self, state: &Entity<AppState>, event: &AppEvent, window: &mut Window, cx: &mut Context<Self>) {
        if *event != AppEvent::SettingsChanged || self.dirty {
            return;
        }
        let yt = state.read(cx).settings().youtube.clone();
        self.client_id.update(cx, |i, cx| {
            if i.value().as_ref() != yt.client_id {
                i.set_value(yt.client_id, window, cx);
            }
        });
        self.client_secret.update(cx, |i, cx| {
            if i.value().as_ref() != yt.client_secret {
                i.set_value(yt.client_secret, window, cx);
            }
        });
        cx.notify();
    }

    fn render_setup_steps(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let steps = GOOGLE_STEPS.iter().enumerate().map(|(ix, (text, link))| {
            h_flex()
                .gap_2()
                .items_start()
                .text_sm()
                .child(div().w_4().flex_shrink_0().text_color(muted).child(format!("{}.", ix + 1)))
                .child(v_flex().flex_1().min_w_0().gap_0p5().child(*text).when_some(*link, |this, (label, url)| {
                    this.child(
                        Link::new(SharedString::from(format!("google-step-{ix}"))).href(url).child(
                            h_flex().gap_1().child(label).child(Icon::new(IconName::ExternalLink).xsmall()),
                        ),
                    )
                }))
        });
        let open = self.steps_open;
        let toggle = Button::new("youtube-setup-steps")
            .label("How to create one")
            .icon(if open { IconName::ChevronDown } else { IconName::ChevronRight })
            .ghost()
            .small()
            .on_click(cx.listener(|this, _, _, cx| {
                this.steps_open = !this.steps_open;
                cx.notify();
            }));
        Collapsible::new()
            .open(open)
            .child(h_flex().child(toggle))
            .content(v_flex().max_w(FIELD_MAX_WIDTH).gap_2().pt_2().children(steps))
    }

    fn render_account(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let service = self.service.read(cx);
        if service.accounts().is_empty() {
            return v_flex()
                .w_full()
                .gap_3()
                .child(ConnectionPanel::new("youtube-connection", self.service.clone()).manage(true));
        }
        let theme = cx.theme();
        let default = service.default_account().map(|a| a.key().to_owned());
        let rows: Vec<AnyElement> = service
            .accounts()
            .iter()
            .enumerate()
            .map(|(ix, a)| account_row(&self.service, a, default.as_deref() == Some(a.key()), ix == 0, cx).into_any_element())
            .collect();
        let adding = service.is_signing_in() && service.reconnecting().is_none_or(|k| service.find_account(k).is_none());
        let problem = service.sign_in_problem().filter(|_| !service.is_signing_in()).cloned();
        let add = {
            let service = self.service.clone();
            Button::new("add-account")
                .label("Add account…")
                .icon(IconName::Plus)
                .small()
                .outline()
                .disabled(service.read(cx).is_signing_in() || service.read(cx).config().is_err())
                .on_click(move |_, _, cx| service.update(cx, |s, cx| s.connect(cx)))
        };
        v_flex()
            .w_full()
            .gap_4()
            .child(v_flex().rounded(theme.radius_lg).border_1().border_color(theme.border).children(rows))
            .when(adding, |this| this.child(sign_in_progress(&self.service, service.sign_in_url().cloned(), cx)))
            .when_some(problem, |this, p| {
                this.child(status_line(IconName::CircleAlert, theme.danger, "Couldn’t connect", Some(p), cx))
            })
            .child(h_flex().child(add))
            .child(help_text(
                "Videos upload to the default account unless their Publish tab chooses another. Disconnect all accounts to change the OAuth client.",
                cx,
            ))
    }

    pub fn setting_groups(&self, view: &Entity<Self>, cx: &App) -> Vec<SettingGroup> {
        let service = self.service.read(cx);
        let connected = !service.accounts().is_empty();
        let locked = connected || service.is_signing_in();
        let mut groups = Vec::new();
        if !connected {
            let (v1, v2, v3) = (view.clone(), view.clone(), view.clone());
            groups.push(
                setting_group()
                    .title("OAuth client")
                    .description("Rushes uploads through a Desktop OAuth client in your own Google Cloud project.")
                    .items(vec![
                        SettingItem::render(move |_, _, cx| v1.update(cx, |this, cx| this.render_setup_steps(cx)))
                            .keywords(["google", "cloud", "oauth", "credentials"]),
                        SettingItem::new(
                            "Client ID",
                            SettingField::render(move |_, _, cx| {
                                div().w_full().max_w(FIELD_MAX_WIDTH).child(
                                    Input::new(&v2.read(cx).client_id).id("youtube-client-id").disabled(locked),
                                )
                            }),
                        )
                        .layout(Axis::Vertical),
                        SettingItem::new(
                            "Client secret",
                            SettingField::render(move |_, _, cx| {
                                div().w_full().max_w(FIELD_MAX_WIDTH).child(
                                    Input::new(&v3.read(cx).client_secret)
                                        .id("youtube-client-secret")
                                        .mask_toggle()
                                        .disabled(locked),
                                )
                            }),
                        )
                        .layout(Axis::Vertical),
                    ]),
            );
        }
        let v = view.clone();
        groups.push(
            setting_group()
                .title("Accounts")
                .item(
                    SettingItem::render(move |_, _, cx| v.update(cx, |this, cx| this.render_account(cx)))
                        .keywords(["account", "connect", "sign in", "youtube", "channel"]),
                ),
        );
        groups
    }
}

fn account_row(
    service: &Entity<YoutubeService>,
    account: &YoutubeAccount,
    is_default: bool,
    first: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let youtube = service.read(cx);
    let key = account.key().to_owned();
    let reconnecting = youtube.reconnecting() == Some(key.as_str());
    let make_default = {
        let (service, key) = (service.clone(), key.clone());
        Button::new("make-default")
            .label("Make default")
            .small()
            .ghost()
            .on_click(move |_, _, cx| service.update(cx, |s, cx| s.set_default(&key, cx)))
    };
    let disconnect = {
        let (service, key) = (service.clone(), key.clone());
        Button::new("disconnect")
            .label("Disconnect…")
            .small()
            .outline()
            .on_click(move |_, window, cx| confirm_disconnect(service.clone(), key.clone(), window, cx))
    };
    v_flex()
        .id(ElementId::Name(format!("youtube-account-{key}").into()))
        .gap_3()
        .p_3()
        .when(!first, |r| r.border_t_1().border_color(cx.theme().border))
        .child(
            h_flex()
                .gap_3()
                .items_start()
                .child(
                    div().flex_1().min_w_0().child(
                        AccountSummary::new(account.account().clone(), account.avatar().map(ToOwned::to_owned))
                            .tag(is_default.then_some("Default")),
                    ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_2()
                        .when(!is_default && account.has_channel(), |this| this.child(make_default))
                        .child(disconnect),
                ),
        )
        .map(|this| {
            if reconnecting {
                this.child(sign_in_progress(service, youtube.sign_in_url().cloned(), cx))
            } else if !account.is_connected() {
                this.child(needs_sign_in_line(account.account(), cx))
                    .child(h_flex().child(reconnect_button(service, account.account()).disabled(youtube.is_signing_in())))
            } else {
                this
            }
        })
}
