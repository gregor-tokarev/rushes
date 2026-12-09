//! Dialog footers and shared confirmations.

use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{Cancel, Confirm, DialogFooter};
use gpui_kit::{
    Action, AnyElement, App, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    SharedString, Styled as _, Window, div,
};
use rushes_core::VideoId;

use super::display_title;

pub fn form_footer(
    cancel_id: impl Into<ElementId>,
    commit_id: impl Into<ElementId>,
    commit: impl Into<SharedString>,
) -> DialogFooter {
    form_footer_with(cancel_id, Button::new(commit_id).primary().label(commit), None)
}

pub fn form_footer_with(cancel_id: impl Into<ElementId>, commit: Button, leading: Option<AnyElement>) -> DialogFooter {
    let footer = match leading {
        Some(leading) => DialogFooter::new().child(leading).child(div().flex_1()),
        None => DialogFooter::new(),
    };
    footer
        .child(FooterButton { anchor: "form-footer-cancel", button: Button::new(cancel_id).label("Cancel"), action: Rc::new(Cancel) })
        .child(FooterButton {
            anchor: "form-footer-commit",
            button: commit,
            action: Rc::new(Confirm { secondary: false }),
        })
}

#[derive(IntoElement)]
struct FooterButton {
    anchor: &'static str,
    button: Button,
    action: Rc<dyn Action>,
}

impl RenderOnce for FooterButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let anchor = window.use_keyed_state(self.anchor, cx, |_, cx| cx.focus_handle()).read(cx).clone();
        let action = self.action;
        self.button
            .child(div().absolute().size_0().track_focus(&anchor))
            .on_click(move |_, window, cx| {
                if anchor.contains(&anchor, window) {
                    anchor.dispatch_action(&*action, window, cx);
                } else {
                    window.dispatch_action(action.boxed_clone(), cx);
                }
            })
    }
}

pub fn confirm_delete_videos(
    videos: Vec<(VideoId, String)>,
    window: &mut Window,
    cx: &mut App,
    delete: impl Fn(Vec<VideoId>, &mut App) + 'static,
) {
    let ids: Vec<VideoId> = videos.iter().map(|(id, _)| *id).collect();
    let titles: Vec<&str> = videos.iter().map(|(_, title)| title.as_str()).collect();
    let notices: Vec<&str> =
        [crate::publish::delete_upload_notice(&ids, cx), crate::ai_edit::delete_run_notice(&ids, cx)]
            .into_iter()
            .flatten()
            .collect();
    let (title, consequence) = match titles.as_slice() {
        [name] => (
            format!("Delete “{}”?", display_title(name)),
            "Its script, notes and edit history are deleted. Files in its media folder stay on disk. This can’t be undone.",
        ),
        many => (
            format!("Delete {} videos?", many.len()),
            "Their scripts, notes and edit history are deleted. Files in their media folders stay on disk. This can’t be undone.",
        ),
    };
    let description: SharedString =
        if notices.is_empty() { consequence.into() } else { format!("{} {consequence}", notices.join(" ")).into() };
    let title: SharedString = title.into();
    let delete = Rc::new(delete);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (ids, delete) = (ids.clone(), delete.clone());
        alert
            .title(title.clone())
            .description(description.clone())
            .confirm()
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                delete(ids.clone(), cx);
                true
            })
    });
}
