//! Sidebar account widget: shows connected YouTube account or prompts to connect.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Window, div,
};

use super::service::{Connection, YoutubeService};
use super::ui::{avatar, display_name};
use crate::route::SettingsSection;
use crate::state::AppState;

pub struct AccountBadge {
    service: Entity<YoutubeService>,
    _subscription: Subscription,
}

impl AccountBadge {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let service = YoutubeService::global(cx);
        let subscription = cx.observe(&service, |_, _, cx| cx.notify());
        Self { service, _subscription: subscription }
    }

    fn lines(&self, cx: &Context<Self>) -> (String, Option<String>) {
        let service = self.service.read(cx);
        let accounts = service.accounts().len();
        let signed_out = service.accounts().iter().filter(|a| !a.is_connected()).count();
        match service.connection() {
            Connection::Connected(account) => {
                let uploading: Vec<_> = service.jobs().iter().filter_map(|j| service.transfer(j.id)).collect();
                let detail = match uploading.as_slice() {
                    [] if service.is_signing_in() => "Finish in your browser".to_owned(),
                    [] if signed_out == 1 => "1 account needs a new sign-in".to_owned(),
                    [] if signed_out > 1 => format!("{signed_out} accounts need a new sign-in"),
                    [] => {
                        let who = account.channel_handle.clone().unwrap_or_else(|| account.email.clone());
                        if accounts > 1 { format!("{who} · {accounts} accounts") } else { who }
                    }
                    [transfer] => format!("Uploading · {}%", (transfer.fraction() * 100.0).floor()),
                    several => format!("Uploading {} videos", several.len()),
                };
                (display_name(&account), Some(detail))
            }
            Connection::Connecting { .. } => {
                ("Connecting YouTube…".to_owned(), Some("Finish in your browser".to_owned()))
            }
            Connection::NeedsSignIn(account) => (display_name(&account), Some("Sign in again".to_owned())),
            Connection::Failed(_) => ("Connect YouTube".to_owned(), Some("Couldn’t connect".to_owned())),
            Connection::Disconnected => ("Connect YouTube".to_owned(), None),
        }
    }

    fn leading(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let service = self.service.read(cx);
        let theme = cx.theme();
        let slot = || div().size_8().flex_shrink_0().flex().items_center().justify_center();
        match service.connection() {
            Connection::Connected(account) | Connection::NeedsSignIn(account) => div()
                .relative()
                .flex_shrink_0()
                .child(
                    avatar(&account, service.avatar().map(ToOwned::to_owned))
                        .with_size(Size::Size(window.rem_size() * 2.)),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .right_0()
                        .size_2p5()
                        .rounded_full()
                        .border_2()
                        .border_color(theme.sidebar)
                        .bg(if service.accounts().iter().all(|a| a.is_connected()) { theme.success } else { theme.warning }),
                )
                .into_any_element(),
            Connection::Connecting { .. } => {
                slot().child(Spinner::new().small().color(theme.muted_foreground)).into_any_element()
            }
            Connection::Failed(_) => {
                slot().child(Icon::new(IconName::CircleAlert).text_color(theme.danger)).into_any_element()
            }
            Connection::Disconnected => {
                slot().child(Icon::new(IconName::CirclePlay).text_color(theme.muted_foreground)).into_any_element()
            }
        }
    }
}

impl Render for AccountBadge {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, detail) = self.lines(cx);
        let label: SharedString = match &detail {
            Some(detail) => format!("{title}, {detail}. Open YouTube settings").into(),
            None => format!("{title}. Open YouTube settings").into(),
        };
        let muted = cx.theme().muted_foreground;
        Button::new("account-badge")
            .ghost()
            .w_full()
            .h_auto()
            .px_2()
            .py_1p5()
            .accessibility_label(label)
            .child(
                h_flex().w_full().min_w_0().gap_2().child(self.leading(window, cx)).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(title))
                        .when_some(detail, |this, detail| {
                            this.child(div().text_xs().text_color(muted).truncate().child(detail))
                        }),
                ),
            )
            .on_click(|_, _, cx| {
                AppState::global(cx).update(cx, |state, cx| state.open_settings(SettingsSection::Youtube, cx));
            })
    }
}
