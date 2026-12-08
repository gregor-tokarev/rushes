//! "New video" dialog: title, hook, format, status and publish date.

use chrono::NaiveDate;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::date_picker::{DatePicker, DatePickerEvent, DatePickerState};
use gpui_kit::component::form::{Field, Form};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Icon, Side, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
};
use rushes_core::input::normalize_title;
use rushes_core::{NewVideo, VideoFormat, VideoStatus};

use crate::database::Chip;
use crate::state::AppState;
use crate::ui::dialog::form_footer;

pub fn open_new_video_dialog(status: Option<VideoStatus>, window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) {
        return;
    }
    let form = cx.new(|cx| NewVideoForm::new(status.unwrap_or_default(), window, cx));
    let title = form.read(cx).title.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let form = form.clone();
        dialog
            .title("New video")
            .width(window.rem_size() * 36.)
            .child(form.clone())
            .footer(form_footer("new-video-cancel", "new-video-create", "Create"))
            .on_ok(move |_, window, cx| {
                form.update(cx, |form, cx| form.submit(window, cx));
                false
            })
    });
    title.update(cx, |input, cx| input.focus(window, cx));
}

struct NewVideoForm {
    title: Entity<InputState>,
    hook: Entity<InputState>,
    format: VideoFormat,
    status: VideoStatus,
    publish_date: Entity<DatePickerState>,
    publish_on: Option<NaiveDate>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl NewVideoForm {
    fn new(status: VideoStatus, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("Video title"));
        let hook = cx.new(|cx| InputState::new(window, cx).placeholder("One-line hook — why would someone click?"));
        let first_day = AppState::global(cx).read(cx).settings().week_start.weekday();
        let publish_date =
            cx.new(|cx| DatePickerState::new(window, cx).date_format("%b %-d, %Y").first_day_of_week(first_day));
        let subscriptions = vec![
            cx.subscribe(&publish_date, |this: &mut Self, _, event: &DatePickerEvent, cx| {
                let DatePickerEvent::Change(dt) = event;
                this.publish_on = dt.start().map(|d| d.date());
                cx.notify();
            }),
            cx.subscribe(&title, |this: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.error.take().is_some() {
                    cx.notify();
                }
            }),
        ];
        Self {
            title,
            hook,
            format: VideoFormat::LongForm,
            status,
            publish_date,
            publish_on: None,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = normalize_title(&self.title.read(cx).value()) else {
            self.error = Some("Give the video a title.".into());
            self.title.update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
            return;
        };
        window.close_dialog(cx);
        let new = NewVideo {
            title,
            format: self.format,
            hook: self.hook.read(cx).value().trim().to_string(),
            publish_date: self.publish_on,
        };
        let status = self.status;
        AppState::global(cx).update(cx, |state, cx| {
            let Some(id) = state.create_video(new, cx) else { return };
            if status != VideoStatus::default()
                && let Some(mut video) = state.video(id).cloned()
            {
                video.status = status;
                state.update_video(video, cx);
            }
            state.open_script(id, cx);
        });
    }

    fn render_format(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = VideoFormat::ALL.iter().position(|f| *f == self.format).unwrap_or(0);
        TabBar::new("new-video-format-tabs")
            .segmented()
            .small()
            .selected_index(selected)
            .children(VideoFormat::ALL.iter().map(|f| Tab::new().label(f.label())))
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                if let Some(&format) = VideoFormat::ALL.get(*ix) {
                    this.format = format;
                    cx.notify();
                }
            }))
    }

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let form = cx.weak_entity();
        let current = self.status;
        Button::new("new-video-status")
            .outline()
            .small()
            .accessibility_label(format!("Status: {}", current.label()))
            .child(Chip::new(current.label(), current.color()).dot(true))
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                VideoStatus::ALL.iter().fold(menu.check_side(Side::Right), |menu, &status| {
                    let form = form.clone();
                    menu.item(
                        PopupMenuItem::element(move |_, _| Chip::new(status.label(), status.color()).dot(true))
                            .checked(status == current)
                            .on_click(move |_, _, cx| {
                                _ = form.update(cx, |form, cx| {
                                    form.status = status;
                                    cx.notify();
                                });
                            }),
                    )
                })
            })
    }
}

impl Render for NewVideoForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().id("new-video-form").pt_2().gap_4().child(
            Form::new()
                .child(
                    Field::new()
                        .label("Title")
                        .required(true)
                        .child(Input::new(&self.title).id("new-video-title"))
                        .when_some(self.error.clone(), |field, error| {
                            field.description_fn(move |_, cx| {
                                h_flex()
                                    .id("new-video-error")
                                    .role(Role::Alert)
                                    .aria_label(error.clone())
                                    .gap_1p5()
                                    .text_sm()
                                    .text_color(cx.theme().danger)
                                    .child(Icon::new(IconName::CircleAlert).small())
                                    .child(error.clone())
                            })
                        }),
                )
                .child(Field::new().label("Hook").child(Input::new(&self.hook).id("new-video-hook")))
                .child(
                    Field::new().label_indent(false).child(
                        h_flex()
                            .w_full()
                            .gap_4()
                            .items_end()
                            .child(
                                v_flex()
                                    .gap_1()
                                    .child(div().text_sm().font_medium().child("Format"))
                                    .child(self.render_format(cx)),
                            )
                            .child(
                                v_flex()
                                    .gap_1()
                                    .child(div().text_sm().font_medium().child("Status"))
                                    .child(self.render_status(cx)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_1()
                                    .child(div().text_sm().font_medium().child("Publish date"))
                                    .child(
                                        DatePicker::new(&self.publish_date)
                                            .small()
                                            .cleanable(true)
                                            .placeholder("No date"),
                                    ),
                            ),
                    ),
                ),
        )
    }
}
