//! Which YouTube account a video uploads to, shared by table, properties and Publish tab.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, Div, ParentElement as _, Styled as _, div};
use rushes_core::Video;

use super::service::YoutubeService;

pub type ChooseChannel = Rc<dyn Fn(&str, &mut App)>;

pub struct ChannelChoices {
    current: Option<String>,
    shown: Option<Shown>,
    accounts: Vec<(String, String)>,
    locked: bool,
}

struct Shown {
    name: String,
    picture: Option<PathBuf>,
    muted: bool,
}

impl ChannelChoices {
    pub fn of(video: &Video, cx: &App) -> Self {
        let Some(service) = YoutubeService::try_global(cx) else {
            return Self { current: None, shown: None, accounts: Vec::new(), locked: false };
        };
        let youtube = service.read(cx);
        let chosen = video.publish.channel.as_ref();
        let current = youtube.channel_for(video);
        let account = current.as_deref().and_then(|key| youtube.find_account(key));
        let shown = match (chosen, account) {
            (_, Some(account)) => Some(Shown {
                name: account.name(),
                picture: account.avatar().map(ToOwned::to_owned),
                muted: chosen.is_none(),
            }),
            (Some(channel), None) => {
                Some(Shown { name: format!("{} (not connected)", channel.name), picture: None, muted: true })
            }
            (None, None) => None,
        };
        let default = youtube.default_account().map(|a| a.key().to_owned());
        let choosable: Vec<_> = youtube.accounts().iter().filter(|a| a.has_channel()).collect();
        let accounts = choosable
            .iter()
            .map(|account| {
                let name = account.name();
                let mut label = if choosable.iter().filter(|o| o.name() == name).count() > 1 {
                    let detail = account.account().channel_handle.as_deref().unwrap_or(&account.account().email);
                    format!("{name} ({detail})")
                } else {
                    name
                };
                if default.as_deref() == Some(account.key()) {
                    label.push_str(" · Default");
                }
                (account.key().to_owned(), label)
            })
            .collect();
        Self { current, shown, accounts, locked: youtube.is_uploading_any(&[video.id]) }
    }

    pub fn is_choosable(&self) -> bool {
        !self.locked && !self.accounts.is_empty()
    }

    pub fn label(&self, cx: &App) -> Option<Div> {
        let shown = self.shown.as_ref()?;
        Some(
            h_flex()
                .min_w_0()
                .gap_1p5()
                .child(
                    Avatar::new()
                        .name(shown.name.clone())
                        .xsmall()
                        .when_some(shown.picture.clone(), |this, path| this.src(path)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .when(shown.muted, |this| this.text_color(cx.theme().muted_foreground))
                        .child(shown.name.clone()),
                ),
        )
    }

    pub fn menu(&self, menu: PopupMenu, choose: ChooseChannel) -> PopupMenu {
        self.accounts.iter().fold(menu, |menu, (key, label)| {
            let (key, choose) = (key.clone(), choose.clone());
            menu.item(
                PopupMenuItem::new(label.clone())
                    .checked(self.current.as_deref() == Some(key.as_str()))
                    .on_click(move |_, _, cx| choose(&key, cx)),
            )
        })
    }
}
