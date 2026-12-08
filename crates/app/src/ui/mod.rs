//! Shared presentation primitives for Rushes.

mod choice_card;
pub mod contrast;
pub mod dialog;
mod empty_state;
mod focus;
mod page;
mod page_icon;
mod row_button;
mod section;
mod state_tooltip;
mod table;
mod time;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::setting::SettingGroup;
use gpui_kit::{App, Rems, Styled as _};

pub use choice_card::ChoiceCard;
pub use contrast::warning_text;
pub use empty_state::EmptyState;
pub use focus::KeyboardFocus;
pub use page::{PAGE_INSET, PageHeader, page_frame};
pub use page_icon::{Assets, PageIcon, video_icon};
pub use row_button::{RowButton, section_label};
pub use section::{Card, SectionHeader};
pub use state_tooltip::state_tooltip;
pub use table::{CollectionTable, TableColumn, TableRowButton};
pub use time::{display_title, file_name, format_bytes, format_duration, format_when, group_thousands, sentence};

pub const FIELD_MAX_WIDTH: Rems = Rems(40.);

pub fn setting_group() -> SettingGroup {
    SettingGroup::new().max_w(FIELD_MAX_WIDTH)
}

pub fn push_notification(cx: &mut App, notification: impl FnOnce(&App) -> Notification) {
    if let Some(window) = cx.active_window().or_else(|| cx.windows().into_iter().next()) {
        let notification = notification(cx);
        let _ = window.update(cx, |_, window, cx| window.push_notification(notification, cx));
    }
}
