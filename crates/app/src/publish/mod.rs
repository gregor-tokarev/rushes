//! YouTube: account connection, publish form, AI publish assistant, and uploads.

mod assist_dialogs;
mod assistant;
mod badge;
mod channel;
mod chapters;
mod panel;
mod rules;
mod service;
mod settings;
mod thumbnail_chat;
mod ui;
mod upload;
mod uploads_page;

pub use assistant::{AssistEvent, ChatMessage, ChatRole, DetailSources, DetailsJob, PublishAssistant, ThumbnailJob};
pub use badge::AccountBadge;
pub use channel::{ChannelChoices, ChooseChannel};
pub use panel::{PublishPanel, SaveToYoutube};
pub use service::{Connection, SyncState, YoutubeAccount, YoutubeEvent, YoutubeService};
pub use settings::YoutubeSettings;
pub use upload::UPLOAD_FILE_LOCKED;
pub use uploads_page::UploadsPage;

use gpui_kit::App;
use rushes_core::VideoId;

pub fn delete_upload_notice(video_ids: &[VideoId], cx: &App) -> Option<&'static str> {
    let uploading = YoutubeService::try_global(cx)?.read(cx).is_uploading_any(video_ids);
    uploading.then_some(if video_ids.len() == 1 {
        "It’s uploading to YouTube right now: deleting it cancels the upload."
    } else {
        "Some of them are uploading to YouTube right now: deleting them cancels those uploads."
    })
}
