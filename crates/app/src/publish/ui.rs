//! Presentation pieces shared by the publish views.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::link::Link;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, Size, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClipboardItem, Div, ElementId, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ObjectFit, ParentElement as _, RenderOnce, SharedString, Styled as _, StyledImage as _, Window, div, img, relative,
};
use rushes_core::{TagColor, UploadStatus};
use rushes_youtube::Account;

use super::service::{Connection, YoutubeService};
use crate::database::Chip;
use crate::database::colors::upload_status_color;
use crate::route::SettingsSection;
use crate::state::AppState;
use crate::ui::{Card, SectionHeader, file_name, group_thousands};

pub(super) fn section_heading(title: &'static str) -> SectionHeader {
    SectionHeader::new(title)
}

#[derive(IntoElement)]
pub(super) struct FieldRow {
    label: SharedString,
    counter: Option<(usize, usize)>,
    help: Option<SharedString>,
    control: Option<AnyElement>,
}

impl FieldRow {
    pub(super) fn new(label: impl Into<SharedString>) -> Self {
        Self { label: label.into(), counter: None, help: None, control: None }
    }

    pub(super) fn counter(mut self, used: usize, limit: usize) -> Self {
        self.counter = Some((used, limit));
        self
    }

    pub(super) fn help(mut self, help: impl Into<SharedString>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub(super) fn control(mut self, control: impl IntoElement) -> Self {
        self.control = Some(control.into_any_element());
        self
    }
}

impl RenderOnce for FieldRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .gap_1p5()
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(self.label))
                    .when_some(self.counter, |this, (used, limit)| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(if used > limit { theme.danger } else { theme.muted_foreground })
                                .child(format!(
                                    "{}/{}",
                                    group_thousands(&used.to_string()),
                                    group_thousands(&limit.to_string())
                                )),
                        )
                    }),
            )
            .children(self.control)
            .when_some(self.help, |this, help| this.child(help_text(help, cx)))
    }
}

pub(super) fn help_text(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_xs().line_height(relative(1.45)).text_color(cx.theme().muted_foreground).child(text.into())
}

pub(super) fn status_line(
    icon: IconName,
    color: Hsla,
    title: impl Into<SharedString>,
    detail: Option<SharedString>,
    cx: &App,
) -> Div {
    h_flex().gap_2().items_start().child(div().pt_0p5().child(Icon::new(icon).small().text_color(color))).child(
        v_flex()
            .min_w_0()
            .gap_0p5()
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title.into()))
            .when_some(detail, |this, detail| this.child(help_text(detail, cx))),
    )
}

pub(super) fn card(id: impl Into<ElementId>, title: &'static str) -> Card {
    Card::new().id(id).title(title)
}

pub(super) fn youtube_link(id: impl Into<ElementId>, url: String) -> AnyElement {
    div()
        .text_sm()
        .child(
            Link::new(id)
                .href(url)
                .child(h_flex().gap_1().child("Open on YouTube").child(Icon::new(IconName::ExternalLink).xsmall())),
        )
        .into_any_element()
}

pub(super) fn upload_chip(status: &UploadStatus, progress: Option<f32>, resumable: bool) -> Chip {
    let color = match status {
        UploadStatus::Failed { .. } if resumable => TagColor::Orange,
        status => upload_status_color(status),
    };
    Chip::new(upload_label(status, progress, resumable), color).dot(true)
}

pub(super) fn upload_label(status: &UploadStatus, progress: Option<f32>, resumable: bool) -> String {
    match (status, progress) {
        (UploadStatus::Failed { .. }, _) if resumable => "Stopped".to_owned(),
        (UploadStatus::Uploading { .. }, Some(fraction)) => format!("Uploading {}%", (fraction * 100.0).floor()),
        (UploadStatus::Uploading { sent, total }, None) if *total > 0 => {
            format!("Uploading {}%", sent.saturating_mul(100) / total)
        }
        (status, _) => status.label().to_owned(),
    }
}

pub(super) fn thumbnail_tile(id: impl Into<ElementId>, path: &Path, selected: bool, cx: &App) -> Button {
    let theme = cx.theme();
    let (radius, ring, check_fg, check_bg) = (theme.radius, theme.primary, theme.primary_foreground, theme.primary);
    Button::new(id)
        .outline()
        .selected(selected)
        .accessibility_label(format!("Use {}", file_name(path)))
        .w_full()
        .h_auto()
        .p_1()
        .when(selected, |this| this.border_color(ring))
        .child(
            div()
                .relative()
                .w_full()
                .aspect_ratio(16. / 9.)
                .overflow_hidden()
                .rounded(radius)
                .child(img(path.to_path_buf()).size_full().object_fit(ObjectFit::Cover))
                .when(selected, |this| {
                    this.child(
                        div()
                            .absolute()
                            .top_1()
                            .right_1()
                            .rounded_full()
                            .bg(check_bg)
                            .p_0p5()
                            .child(Icon::new(IconName::Check).xsmall().text_color(check_fg)),
                    )
                }),
        )
}

#[derive(IntoElement)]
pub(super) struct AccountSummary {
    account: Account,
    avatar: Option<PathBuf>,
    compact: bool,
    tag: Option<SharedString>,
}

impl AccountSummary {
    pub(super) fn new(account: Account, avatar: Option<PathBuf>) -> Self {
        Self { account, avatar, compact: false, tag: None }
    }

    pub(super) fn tag(mut self, tag: Option<impl Into<SharedString>>) -> Self {
        self.tag = tag.map(Into::into);
        self
    }

    pub(super) fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }
}

impl RenderOnce for AccountSummary {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let account = self.account;
        let title = display_name(&account);
        let mut details = Vec::new();
        if let Some(handle) = &account.channel_handle {
            details.push(handle.clone());
        }
        if let Some(subs) = account.subscriber_count {
            details.push(plural(subs, "subscriber"));
        }
        if let Some(videos) = account.video_count.filter(|_| !self.compact) {
            details.push(plural(videos, "video"));
        }
        if account.channel_id.is_none() {
            details.push("No YouTube channel yet".to_owned());
        }
        h_flex()
            .gap_3()
            .min_w_0()
            .child(avatar(&account, self.avatar).with_size(if self.compact {
                Size::Size(window.rem_size() * 2.5)
            } else {
                Size::Medium
            }))
            .child(
                v_flex()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_2()
                            .child(div().min_w_0().font_weight(FontWeight::MEDIUM).truncate().child(title))
                            .when_some(self.tag, |this, tag| {
                                this.child(Tag::secondary().small().flex_shrink_0().child(tag))
                            }),
                    )
                    .child(div().text_sm().text_color(cx.theme().muted_foreground).truncate().child(account.email))
                    .when(!details.is_empty(), |this| this.child(help_text(details.join(" · "), cx))),
            )
    }
}

pub(super) fn display_name(account: &Account) -> String {
    account.channel_title.clone().or_else(|| account.name.clone()).unwrap_or_else(|| account.email.clone())
}

pub(super) fn avatar(account: &Account, picture: Option<PathBuf>) -> Avatar {
    Avatar::new().name(display_name(account)).when_some(picture, |this, path| this.src(path))
}

fn plural(count: u64, noun: &str) -> String {
    let text = group_thousands(&count.to_string());
    if count == 1 { format!("{text} {noun}") } else { format!("{text} {noun}s") }
}

#[derive(IntoElement)]
pub(super) struct ConnectionPanel {
    id: ElementId,
    service: Entity<YoutubeService>,
    account: Option<SharedString>,
    manage: bool,
}

impl ConnectionPanel {
    pub(super) fn new(id: impl Into<ElementId>, service: Entity<YoutubeService>) -> Self {
        Self { id: id.into(), service, account: None, manage: false }
    }

    pub(super) fn account(mut self, key: Option<impl Into<SharedString>>) -> Self {
        self.account = key.map(Into::into);
        self
    }

    pub(super) fn manage(mut self, manage: bool) -> Self {
        self.manage = manage;
        self
    }
}

impl RenderOnce for ConnectionPanel {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let service = self.service.read(cx);
        let config_problem = service.config().err().cloned();
        let theme = cx.theme();
        let busy = service.is_signing_in();
        let connect = {
            let service = self.service.clone();
            Button::new("connect").label("Connect").small().disabled(busy).on_click(move |_, _, cx| {
                service.update(cx, |s, cx| s.connect(cx));
            })
        };
        let open_settings = Button::new("settings").label("Open settings").small().outline().on_click(|_, _, cx| {
            AppState::global(cx).update(cx, |s, cx| s.open_settings(SettingsSection::Youtube, cx));
        });

        let body = match service.connection_for(self.account.as_deref()) {
            Connection::Connected(account) => div().child(
                AccountSummary::new(
                    account.clone(),
                    service.find_account(account.key()).and_then(|a| a.avatar()).map(ToOwned::to_owned),
                )
                .compact(!self.manage),
            ),
            Connection::Connecting { authorize_url } => sign_in_progress(&self.service, authorize_url, cx),
            Connection::NeedsSignIn(account) => {
                let action = match (&config_problem, self.manage) {
                    (Some(_), true) => Some(reconnect_button(&self.service, &account).disabled(true)),
                    (Some(_), false) => None,
                    (None, _) => Some(reconnect_button(&self.service, &account).disabled(busy)),
                };
                v_flex().gap_3().child(needs_sign_in_line(&account, cx)).child(h_flex().map(|this| match action {
                    Some(button) => this.child(button),
                    None => this.child(open_settings),
                }))
            }
            Connection::Failed(message) => {
                let action = match (&config_problem, self.manage) {
                    (Some(_), true) => None,
                    (Some(_), false) => Some(open_settings),
                    (None, _) => Some(connect.label("Try again")),
                };
                v_flex()
                    .gap_3()
                    .child(status_line(IconName::CircleAlert, theme.danger, "Couldn’t connect", Some(message), cx))
                    .children(action.map(|b| h_flex().child(b)))
            }
            Connection::Disconnected => {
                let action = match (&config_problem, self.manage) {
                    (Some(_), true) => Some(connect.primary().disabled(true)),
                    (Some(_), false) => Some(open_settings),
                    (None, _) => Some(connect.primary()),
                };
                v_flex()
                    .gap_3()
                    .child(status_line(
                        IconName::CircleUser,
                        theme.muted_foreground,
                        "Not connected",
                        Some(config_problem.clone().unwrap_or_else(|| "Connect the channel you upload to.".into())),
                        cx,
                    ))
                    .children(action.map(|b| h_flex().child(b)))
            }
        };
        body.id(self.id)
    }
}

pub(super) fn needs_sign_in_line(account: &Account, cx: &App) -> Div {
    let who = match &account.channel_handle {
        Some(handle) => format!("{} ({handle})", display_name(account)),
        None => display_name(account),
    };
    status_line(
        IconName::TriangleAlert,
        cx.theme().warning,
        "Sign in again",
        Some(format!("Reconnect to keep uploading as {who}. Google ends sign-ins of apps in Testing after 7 days.").into()),
        cx,
    )
}

pub(super) fn reconnect_button(service: &Entity<YoutubeService>, account: &Account) -> Button {
    let service = service.clone();
    let key = account.key().to_owned();
    Button::new("reconnect")
        .label("Reconnect")
        .small()
        .primary()
        .on_click(move |_, _, cx| service.update(cx, |s, cx| s.reconnect(&key, cx)))
}

pub(super) fn sign_in_progress(service: &Entity<YoutubeService>, authorize_url: Option<SharedString>, cx: &App) -> Div {
    let theme = cx.theme();
    let cancel = {
        let service = service.clone();
        Button::new("cancel")
            .label("Cancel")
            .small()
            .outline()
            .on_click(move |_, _, cx| service.update(cx, |s, cx| s.cancel(cx)))
    };
    let (title, help) = match &authorize_url {
        None => ("Getting ready to sign in…", None),
        Some(_) => (
            "Finish signing in with your browser",
            Some("If no browser opened, copy the sign-in link and open it in a browser on this computer."),
        ),
    };
    v_flex()
        .gap_3()
        .child(
            h_flex()
                .gap_2()
                .items_start()
                .child(div().pt_0p5().child(Spinner::new().small().color(theme.muted_foreground)))
                .child(
                    v_flex()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                        .when_some(help, |this, help| this.child(help_text(help, cx))),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .when_some(authorize_url, |this, url| {
                    this.child(
                        Button::new("copy-link").label("Copy link").icon(IconName::Copy).small().outline().on_click(
                            move |_, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()));
                                window.push_notification(
                                    Notification::success("Open it in a browser on this computer to finish signing in.")
                                        .title("Sign-in link copied"),
                                    cx,
                                );
                            },
                        ),
                    )
                })
                .child(cancel),
        )
}

pub(super) fn confirm_disconnect(service: Entity<YoutubeService>, key: String, window: &mut Window, cx: &mut App) {
    let youtube = service.read(cx);
    let Some(account) = youtube.find_account(&key) else { return };
    let name = display_name(account.account());
    let uploading = youtube.jobs().iter().any(|j| youtube.is_active(j.id) && j.channel.as_deref() == Some(key.as_str()));
    let mut consequence = "Rushes forgets the sign-in and Google revokes it.".to_owned();
    if uploading {
        consequence.push_str(" Active uploads for this account will stop.");
    }
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (service, key) = (service.clone(), key.clone());
        dialog
            .title(format!("Disconnect “{name}”?"))
            .description(consequence.clone())
            .confirm()
            .ok_text("Disconnect")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                service.update(cx, |s, cx| s.disconnect(&key, cx));
                true
            })
    });
}
