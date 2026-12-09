//! Dialog asking the agent to write a video's YouTube details.

use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{WindowExt as _, v_flex};
use gpui_kit::{App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Window};
use rushes_core::VideoId;

use super::assistant::{DetailSources, PublishAssistant};
use super::ui::{FieldRow, help_text};
use crate::ui::dialog::form_footer;

pub(super) fn open_details_dialog(video_id: VideoId, sources: DetailSources, window: &mut Window, cx: &mut App) {
    let Some(assistant) = PublishAssistant::try_global(cx) else { return };
    let last = assistant.read(cx).last_instructions(video_id).to_owned();
    let form = cx.new(|cx| DetailsForm::new(sources, last, window, cx));
    let instructions = form.read(cx).instructions.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let (form, assistant) = (form.clone(), assistant.clone());
        dialog
            .title("Write title, description and tags")
            .width(window.rem_size() * 32.)
            .child(form.clone())
            .footer(form_footer("write-details-cancel", "write-details-commit", "Write"))
            .on_ok(move |_, window, cx| {
                let instructions = form.read(cx).instructions.read(cx).value().to_string();
                if let Err(error) = assistant.update(cx, |a, cx| a.write_details(video_id, instructions, cx)) {
                    window.push_notification(
                        Notification::error(error.to_string()).title("Couldn’t write the details"),
                        cx,
                    );
                }
                true
            })
    });
    instructions.update(cx, |input, cx| input.focus(window, cx));
}

struct DetailsForm {
    sources: DetailSources,
    instructions: Entity<TextareaState>,
}

impl DetailsForm {
    fn new(sources: DetailSources, last: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let instructions = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder("Mention the giveaway, keep the title short, write in Spanish…")
                .default_value(last)
        });
        Self { sources, instructions }
    }
}

impl Render for DetailsForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let desc = match (self.sources.script, self.sources.transcript) {
            (true, true) => "Writes from the script and footage transcript. Existing links and chapters stay. You can undo it.",
            (true, false) => "Writes from the script (no transcript yet). Existing links and chapters stay. You can undo it.",
            _ => "Writes from the footage transcript. Existing links and chapters stay. You can undo it.",
        };
        v_flex().gap_4().child(help_text(desc, cx).text_sm()).child(
            FieldRow::new("Instructions")
                .help("Optional. The agent follows them before its own rules.")
                .control(Textarea::new(&self.instructions).aria_label("Instructions")),
        )
    }
}
