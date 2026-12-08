//! The properties panel of a video page: built-in fields and custom properties.

use std::collections::HashMap;

use chrono::{NaiveDate, Utc};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::calendar::{Calendar, CalendarEvent, CalendarState, Date};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Backspace, Input, InputEvent, InputState};
use gpui_kit::component::link::Link;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Side, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    rems,
};
use rushes_core::input::{normalize_link, parse_number};
use rushes_core::{
    Column, PropertyDef, PropertyId, PropertyKind, PropertyValue, SelectOption, Video, VideoFormat, VideoId, VideoRow,
    VideoStatus, ViewKind,
};

use crate::database::Chip;
use crate::database::colors::{format_color, free_tag_color, tag_colors};
use crate::database::{
    NO_OPTIONS_ON_PAGE, PropertyEditor, PropertyEditorMode, format, kind_icon, multi_select_list, query, select_menu,
};
use crate::state::{AppEvent, AppState};

const BUILT_IN_ROWS: usize = 5;

pub struct PropertiesPanel {
    state: Entity<AppState>,
    video_id: VideoId,
    collapsed: bool,
    calendar: Entity<CalendarState>,
    date_open: Option<DateField>,
    tag_input: Entity<InputState>,
    inputs: HashMap<PropertyId, PropertyField>,
    refused: HashMap<PropertyId, String>,
    _subscriptions: Vec<Subscription>,
}

struct PropertyField {
    input: Entity<InputState>,
    shown: String,
    _subscription: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DateField {
    Publish,
    Custom(PropertyId),
}

impl PropertiesPanel {
    pub fn new(video_id: VideoId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let calendar = cx.new(|cx| CalendarState::new(window, cx));
        let tag_input = cx.new(|cx| InputState::new(window, cx).placeholder("Add a tag…"));
        let subscriptions = vec![
            cx.subscribe_in(&state, window, |this, _, event: &AppEvent, window, cx| {
                if *event == AppEvent::DataChanged {
                    this.sync(window, cx);
                }
            }),
            cx.subscribe(&calendar, |this, _, event: &CalendarEvent, cx| {
                if let CalendarEvent::Selected(Date::Single(Some(date))) = event
                    && let Some(field) = this.date_open.take()
                {
                    this.set_date(field, Some(*date), cx);
                    cx.notify();
                }
            }),
            cx.subscribe_in(&tag_input, window, |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let tag = input.read(cx).value().trim().to_string();
                    if !tag.is_empty() {
                        input.update(cx, |i, cx| i.set_value("", window, cx));
                        this.add_tag(tag, cx);
                    }
                }
            }),
        ];
        let collapsed = state.read(cx).settings().properties_collapsed;
        let mut panel = Self {
            state,
            video_id,
            collapsed,
            calendar,
            date_open: None,
            tag_input,
            inputs: HashMap::new(),
            refused: HashMap::new(),
            _subscriptions: subscriptions,
        };
        panel.sync(window, cx);
        panel
    }

    fn set_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.collapsed = collapsed;
        self.state.update(cx, |s, cx| s.update_settings(cx, |st| st.properties_collapsed = collapsed));
        cx.notify();
    }

    fn video<'a>(&self, cx: &'a App) -> Option<&'a Video> {
        self.state.read(cx).video(self.video_id)
    }

    fn edit(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Video)) {
        let Some(mut video) = self.video(cx).cloned() else { return };
        let before = video.clone();
        edit(&mut video);
        if video != before {
            video.updated_at = Utc::now();
            self.state.update(cx, |s, cx| s.update_video(video, cx));
        }
    }

    fn add_tag(&mut self, tag: String, cx: &mut Context<Self>) {
        if tag.is_empty() {
            return;
        }
        self.edit(cx, |v| {
            if !v.tags.iter().any(|k| k.eq_ignore_ascii_case(&tag)) {
                v.tags.push(tag);
            }
        });
    }

    fn remove_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        self.edit(cx, |v| v.tags.retain(|k| k != tag));
    }

    fn on_tag_backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        if !self.tag_input.read(cx).value().is_empty() {
            return;
        }
        if let Some(last) = self.video(cx).and_then(|v| v.tags.last().cloned()) {
            cx.stop_propagation();
            self.remove_tag(&last, cx);
        }
    }

    pub fn flush(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<PropertyId> = self.inputs.keys().copied().collect();
        for id in ids {
            self.commit_input(id, cx);
        }
        let tag = self.tag_input.read(cx).value().trim().to_string();
        self.add_tag(tag, cx);
    }

    fn commit_input(&mut self, id: PropertyId, cx: &mut Context<Self>) {
        let Some(field) = self.inputs.get_mut(&id) else { return };
        let typed = field.input.read(cx).value().to_string();
        if typed == field.shown {
            return;
        }
        let text = typed.trim().to_string();
        field.shown = typed;
        if self.refused.get(&id) == Some(&text) {
            return;
        }
        let stored = self.video(cx).and_then(|v| v.properties.get(&id)).cloned();
        let unchanged = match &stored {
            Some(val) => text == property_text(val) || text == display_text(val),
            None => text.is_empty(),
        };
        if !unchanged {
            self.commit_text(id, text, cx);
        }
    }

    pub fn show_refused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<PropertyId> = self.refused.keys().copied().collect();
        for id in ids {
            self.show_stored(id, window, cx);
        }
    }

    fn show_stored(&mut self, id: PropertyId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.inputs.get(&id) else { return };
        let input = field.input.clone();
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        if !focused {
            self.commit_input(id, cx);
        }
        let refused = self.refused.remove(&id).is_some();
        if focused && !refused {
            return;
        }
        let stored = self.video(cx).and_then(|v| v.properties.get(&id));
        let text = stored.map(if focused { property_text } else { display_text }).unwrap_or_default();
        if input.read(cx).value().as_ref() != text {
            input.update(cx, |i, cx| i.set_value(text.clone(), window, cx));
        }
        if let Some(f) = self.inputs.get_mut(&id) {
            f.shown = text;
        }
    }

    fn show_for_editing(&mut self, id: PropertyId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(value @ PropertyValue::Number(_)) = self.video(cx).and_then(|v| v.properties.get(&id)).cloned() else {
            return;
        };
        let Some(field) = self.inputs.get_mut(&id) else { return };
        let shown = field.input.read(cx).value().to_string();
        if shown == field.shown && shown == display_text(&value) {
            field.shown = property_text(&value);
            let text = field.shown.clone();
            field.input.update(cx, |i, cx| i.set_value(text, window, cx));
        }
    }

    fn set_date(&mut self, field: DateField, date: Option<NaiveDate>, cx: &mut Context<Self>) {
        match field {
            DateField::Publish => self.edit(cx, |v| v.publish_date = date),
            DateField::Custom(id) => self.set_value(id, date.map(|d| PropertyValue::Date(Some(d))), cx),
        }
    }

    fn set_date_open(&mut self, field: Option<DateField>, window: &mut Window, cx: &mut Context<Self>) {
        self.date_open = field;
        if let Some(field) = field {
            let date = self.date(field, cx);
            self.calendar.update(cx, |cal, cx| cal.set_date(Date::Single(date), window, cx));
        }
        cx.notify();
    }

    fn date(&self, field: DateField, cx: &App) -> Option<NaiveDate> {
        let video = self.video(cx)?;
        match field {
            DateField::Publish => video.publish_date,
            DateField::Custom(id) => match video.properties.get(&id) {
                Some(PropertyValue::Date(d)) => *d,
                _ => None,
            },
        }
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(video) = self.video(cx).cloned() else { return };
        let properties = self.state.read(cx).properties().to_vec();
        let typed = self.tag_input.read(cx).value().trim().to_string();
        if !typed.is_empty() && video.tags.iter().any(|t| t.eq_ignore_ascii_case(&typed)) {
            self.tag_input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.inputs.retain(|id, _| properties.iter().any(|p| p.id == *id && is_text_like(&p.kind)));
        self.refused.retain(|id, _| self.inputs.contains_key(id));
        if let Some(DateField::Custom(id)) = self.date_open
            && !properties.iter().any(|p| p.id == id && p.kind == PropertyKind::Date)
        {
            self.date_open = None;
        }
        for property in properties.iter().filter(|p| is_text_like(&p.kind)) {
            let id = property.id;
            if self.inputs.contains_key(&id) {
                self.show_stored(id, window, cx);
                continue;
            }
            let text = video.properties.get(&id).map(display_text).unwrap_or_default();
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Empty").default_value(text.clone()));
            let sub = cx.subscribe_in(&input, window, move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Focus => this.show_for_editing(id, window, cx),
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.commit_input(id, cx);
                    this.show_stored(id, window, cx);
                }
                InputEvent::Change => {}
            });
            self.inputs.insert(id, PropertyField { input, shown: text, _subscription: sub });
        }
        cx.notify();
    }

    fn set_value(&mut self, id: PropertyId, value: Option<PropertyValue>, cx: &mut Context<Self>) {
        self.edit(cx, |v| match value {
            Some(val) => {
                v.properties.insert(id, val);
            }
            None => {
                v.properties.remove(&id);
            }
        });
    }

    fn commit_text(&mut self, id: PropertyId, text: String, cx: &mut Context<Self>) {
        let Some(property) = self.state.read(cx).properties().iter().find(|p| p.id == id).cloned() else { return };
        let text = text.trim().to_string();
        let value = if text.is_empty() {
            None
        } else {
            match property.kind {
                PropertyKind::Number => match parse_number(&text) {
                    Some(n) => Some(PropertyValue::Number(n)),
                    None => {
                        let msg = format::not_a_number(&text, &property.name);
                        self.state.update(cx, |s, cx| s.report_error(msg, cx));
                        self.refused.insert(id, text);
                        cx.notify();
                        return;
                    }
                },
                PropertyKind::Url => Some(PropertyValue::Url(text)),
                _ => Some(PropertyValue::Text(text)),
            }
        };
        self.set_value(id, value, cx);
    }

    fn render_row(
        &self,
        id: impl Into<SharedString>,
        icon: IconName,
        label: impl Into<SharedString>,
        value: impl IntoElement,
        cx: &App,
    ) -> impl IntoElement {
        let id: SharedString = id.into();
        h_flex()
            .id(SharedString::from(format!("property-{id}")))
            .w_full()
            .min_h_8()
            .gap_1()
            .rounded(cx.theme().radius)
            .hover(|this| this.bg(cx.theme().muted.opacity(0.5)))
            .child(
                h_flex()
                    .flex_none()
                    .w_40()
                    .h_8()
                    .px_2()
                    .gap_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(Icon::new(icon).small())
                    .child(div().min_w_0().truncate().child(label.into())),
            )
            .child(h_flex().flex_1().min_w_0().min_h_8().child(value))
    }

    fn render_status(&self, video: &Video, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let panel = cx.weak_entity();
        let current = video.status;
        Button::new("property-status-value")
            .ghost()
            .small()
            .accessibility_label(format!("Status: {}", current.label()))
            .child(Chip::new(current.label(), current.color()).dot(true))
            .dropdown_menu(move |menu, _, _| {
                VideoStatus::ALL.iter().fold(menu.check_side(Side::Right), |menu, &status| {
                    let panel = panel.clone();
                    menu.item(
                        PopupMenuItem::element(move |_, _| Chip::new(status.label(), status.color()).dot(true))
                            .checked(status == current)
                            .on_click(move |_, _, cx| {
                                _ = panel.update(cx, |p, cx| p.edit(cx, |v| v.status = status));
                            }),
                    )
                })
            })
    }

    fn render_format(&self, video: &Video, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let panel = cx.weak_entity();
        let current = video.format;
        Button::new("property-format-value")
            .ghost()
            .small()
            .accessibility_label(format!("Format: {}", current.label()))
            .child(Chip::new(current.label(), format_color(current)))
            .dropdown_menu(move |menu, _, _| {
                VideoFormat::ALL.iter().fold(menu.check_side(Side::Right), |menu, &format| {
                    let panel = panel.clone();
                    menu.item(
                        PopupMenuItem::element(move |_, _| Chip::new(format.label(), format_color(format)))
                            .checked(format == current)
                            .on_click(move |_, _, cx| {
                                _ = panel.update(cx, |p, cx| p.edit(cx, |v| v.format = format));
                            }),
                    )
                })
            })
    }

    fn render_tags(&self, video: &Video, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        h_flex()
            .flex_wrap()
            .w_full()
            .gap_1()
            .px_2()
            .py_1()
            .children(video.tags.iter().map(|tag| {
                let name = tag.clone();
                let group = SharedString::from(format!("tag-chip-{tag}"));
                let colors = tag_colors(free_tag_color(tag), cx);
                let fill = ButtonCustomVariant::new(cx)
                    .foreground(colors.foreground)
                    .hover(colors.foreground.opacity(0.15))
                    .active(colors.foreground.opacity(0.25));
                let remove = Button::new(SharedString::from(format!("remove-tag-{tag}")))
                    .custom(fill)
                    .size(rems(0.875))
                    .rounded(cx.theme().radius_tokens().sm)
                    .icon(Icon::new(IconName::X).xsmall())
                    .tab_stop(false)
                    .accessibility_label(format!("Remove tag {tag}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.remove_tag(&name, cx)));
                h_flex().id(SharedString::from(format!("tag-{tag}"))).group(group.clone()).child(
                    Chip::new(tag.clone(), free_tag_color(tag))
                        .suffix(div().invisible().group_hover(group, |this| this.visible()).child(remove)),
                )
            }))
            .child(
                div().capture_action(cx.listener(Self::on_tag_backspace)).child(
                    Input::new(&self.tag_input).id("property-tags-input").appearance(false).xsmall().px_0().w_32(),
                ),
            )
    }

    fn render_date(&self, field: DateField, cx: &mut Context<Self>) -> AnyElement {
        let date = self.date(field, cx);
        let key = match field {
            DateField::Publish => "publish".to_string(),
            DateField::Custom(id) => id.to_string(),
        };
        let trigger = Button::new(SharedString::from(format!("property-date-{key}")))
            .ghost()
            .small()
            .selected(self.date_open == Some(field))
            .map(|this| match date {
                Some(d) => this.label(d.format("%b %-d, %Y").to_string()),
                None => this.child(empty_value(cx)),
            });
        let calendar = self.calendar.clone();
        let first_day = self.state.read(cx).settings().week_start.weekday();
        let panel = cx.weak_entity();
        Popover::new(SharedString::from(format!("property-date-popover-{key}")))
            .open(self.date_open == Some(field))
            .on_open_change(cx.listener(move |this, open: &bool, window, cx| {
                this.set_date_open(open.then_some(field), window, cx);
            }))
            .trigger(trigger)
            .content(move |_, _, _| {
                let panel = panel.clone();
                v_flex()
                    .gap_2()
                    .child(Calendar::new(&calendar).small().first_day_of_week(first_day))
                    .when(date.is_some(), |this| {
                        this.child(
                            Button::new("clear-date").ghost().small().icon(IconName::X).label("Clear date").on_click(
                                move |_, _, cx| {
                                    _ = panel.update(cx, |p, cx| {
                                        p.date_open = None;
                                        p.set_date(field, None, cx);
                                        cx.notify();
                                    });
                                },
                            ),
                        )
                    })
            })
            .into_any_element()
    }

    fn render_youtube(&self, video: &Video, cx: &App) -> AnyElement {
        if let Some(link) = &video.youtube {
            return h_flex()
                .gap_2()
                .px_2()
                .text_sm()
                .child(Link::new("youtube-link").href(link.url.clone()).child(link.url.clone()))
                .child(div().text_color(cx.theme().muted_foreground).child(link.privacy.label()))
                .into_any_element();
        }
        let left = self.state.read(cx).row(self.video_id).is_some_and(VideoRow::left_youtube);
        let label = if left { "Not on YouTube anymore" } else { "Not uploaded" };
        div()
            .id("property-youtube-value")
            .px_2()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .when(left, |this| this.tooltip(|w, cx| Tooltip::new(format::YOUTUBE_GONE_DETAIL).build(w, cx)))
            .child(label)
            .into_any_element()
    }

    fn render_custom(&self, property: &PropertyDef, video: &Video, cx: &mut Context<Self>) -> AnyElement {
        let value = video.properties.get(&property.id);
        let id = property.id;
        match &property.kind {
            PropertyKind::Text | PropertyKind::Number | PropertyKind::Url => {
                let Some(PropertyField { input, .. }) = self.inputs.get(&id) else { return div().into_any_element() };
                let url = match value {
                    Some(PropertyValue::Url(u)) if !u.trim().is_empty() => Some(u.clone()),
                    _ => None,
                };
                h_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        Input::new(input)
                            .id(SharedString::from(format!("property-input-{id}")))
                            .appearance(false)
                            .small()
                            .flex_1(),
                    )
                    .when_some(url, |this, url| {
                        this.child(
                            Button::new(SharedString::from(format!("open-url-{id}")))
                                .ghost()
                                .xsmall()
                                .icon(IconName::ExternalLink)
                                .accessibility_label("Open link")
                                .tooltip("Open link")
                                .on_click(move |_, w, cx| match normalize_link(&url) {
                                    Some(link) => cx.open_url(&link),
                                    None => w.push_notification(
                                        format!("“{}” isn’t a web or email link.", url.trim()),
                                        cx,
                                    ),
                                }),
                        )
                    })
                    .into_any_element()
            }
            PropertyKind::Checkbox => {
                let checked = matches!(value, Some(PropertyValue::Checkbox(true)));
                div()
                    .px_2()
                    .child(Checkbox::new(SharedString::from(format!("property-check-{id}"))).checked(checked).on_click(
                        cx.listener(move |this, checked: &bool, _, cx| {
                            this.set_value(id, Some(PropertyValue::Checkbox(*checked)), cx);
                        }),
                    ))
                    .into_any_element()
            }
            PropertyKind::Date => self.render_date(DateField::Custom(id), cx),
            PropertyKind::Select { options } => {
                let selected = match value {
                    Some(PropertyValue::Select(Some(o))) => options.iter().find(|k| k.id == *o),
                    _ => None,
                };
                let (panel, options, current) = (cx.weak_entity(), options.clone(), selected.map(|o| o.id.clone()));
                Button::new(SharedString::from(format!("property-select-{id}")))
                    .ghost()
                    .small()
                    .accessibility_label(property.name.clone())
                    .map(|this| match selected {
                        Some(o) => this.child(Chip::new(o.name.clone(), o.color)),
                        None => this.child(empty_value(cx)),
                    })
                    .dropdown_menu(move |menu, _, _| {
                        let panel = panel.clone();
                        select_menu(menu, &options, current.as_deref(), NO_OPTIONS_ON_PAGE, move |val, cx| {
                            _ = panel.update(cx, |p, cx| p.set_value(id, val.map(|o| PropertyValue::Select(Some(o))), cx));
                        })
                    })
                    .into_any_element()
            }
            PropertyKind::MultiSelect { options } => {
                let selected: Vec<String> = match value {
                    Some(PropertyValue::MultiSelect(ids)) => ids.clone(),
                    _ => Vec::new(),
                };
                let chips: Vec<&SelectOption> = options.iter().filter(|o| selected.contains(&o.id)).collect();
                let trigger = Button::new(SharedString::from(format!("property-multi-{id}")))
                    .ghost()
                    .small()
                    .accessibility_label(property.name.clone())
                    .map(|this| {
                        if chips.is_empty() {
                            this.child(empty_value(cx))
                        } else {
                            this.child(h_flex().gap_1().children(chips.iter().map(|o| Chip::new(o.name.clone(), o.color))))
                        }
                    });
                let (panel, options) = (cx.weak_entity(), options.clone());
                Popover::new(SharedString::from(format!("property-multi-popover-{id}")))
                    .trigger(trigger)
                    .content(move |_, _, cx| {
                        let (panel, selected) = (panel.clone(), selected.clone());
                        multi_select_list(
                            &options,
                            &selected,
                            NO_OPTIONS_ON_PAGE,
                            move |opt, cx| {
                                _ = panel.update(cx, |p, cx| p.toggle_option(id, opt, cx));
                            },
                            cx,
                        )
                    })
                    .into_any_element()
            }
        }
    }

    fn toggle_option(&mut self, id: PropertyId, option: &str, cx: &mut Context<Self>) {
        let Some(video) = self.video(cx) else { return };
        let mut ids = match video.properties.get(&id) {
            Some(PropertyValue::MultiSelect(ids)) => ids.clone(),
            _ => Vec::new(),
        };
        if let Some(ix) = ids.iter().position(|k| k == option) {
            ids.remove(ix);
        } else {
            ids.push(option.to_owned());
        }
        self.set_value(id, (!ids.is_empty()).then_some(PropertyValue::MultiSelect(ids)), cx);
    }

    fn open_add_property(&self, window: &mut Window, cx: &mut Context<Self>) {
        let position = self.state.read(cx).properties().iter().map(|p| p.position + 1).max().unwrap_or(0);
        let editor = cx.new(|cx| PropertyEditor::new(None, PropertyEditorMode::Create, position, window, cx));
        PropertyEditor::open(editor, add_property_to_tables, window, cx);
    }
}

fn add_property_to_tables(property: PropertyDef, cx: &mut App) {
    AppState::global(cx).update(cx, |state, cx| {
        state.insert_property(property.clone(), cx);
        let properties = state.properties().to_vec();
        let tables: Vec<_> = state.views().iter().filter(|v| v.kind == ViewKind::Table).cloned().collect();
        for mut view in tables {
            let mut columns = query::resolve_columns(&view, &properties);
            for l in &mut columns {
                if l.column == Column::Custom(property.id) {
                    l.visible = true;
                }
            }
            view.columns = columns;
            state.save_view(view, cx);
        }
    });
}

fn is_text_like(kind: &PropertyKind) -> bool {
    matches!(kind, PropertyKind::Text | PropertyKind::Number | PropertyKind::Url)
}

fn property_text(value: &PropertyValue) -> String {
    match value {
        PropertyValue::Text(t) | PropertyValue::Url(t) => t.clone(),
        PropertyValue::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn display_text(value: &PropertyValue) -> String {
    match value {
        PropertyValue::Number(n) => format::number(*n),
        v => property_text(v),
    }
}

fn empty_value(cx: &App) -> impl IntoElement {
    div().text_sm().text_color(cx.theme().muted_foreground).child("Empty")
}

impl Render for PropertiesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(video) = self.video(cx).cloned() else { return div().into_any_element() };
        let properties = self.state.read(cx).properties().to_vec();
        let count = BUILT_IN_ROWS + properties.len();
        if self.collapsed {
            return h_flex()
                .child(
                    Button::new("show-properties")
                        .ghost()
                        .small()
                        .icon(IconName::ChevronRight)
                        .label(format!("{count} properties"))
                        .on_click(cx.listener(|this, _, _, cx| this.set_collapsed(false, cx))),
                )
                .into_any_element();
        }
        let custom: Vec<AnyElement> = properties
            .iter()
            .map(|p| {
                let value = self.render_custom(p, &video, cx);
                self.render_row(p.id.to_string(), kind_icon(&p.kind), p.name.clone(), value, cx).into_any_element()
            })
            .collect();
        v_flex()
            .id("properties")
            .w_full()
            .gap_0p5()
            .child(self.render_row("status", IconName::CircleDot, "Status", self.render_status(&video, cx), cx))
            .child(self.render_row("format", IconName::CircleChevronDown, "Format", self.render_format(&video, cx), cx))
            .child(self.render_row("publish-date", IconName::Calendar, "Publish date", self.render_date(DateField::Publish, cx), cx))
            .child(self.render_row("tags", IconName::Tags, "Tags", self.render_tags(&video, cx), cx))
            .child(self.render_row("youtube", IconName::CirclePlay, "YouTube", self.render_youtube(&video, cx), cx))
            .children(custom)
            .child(
                h_flex()
                    .pt_1()
                    .gap_1()
                    .child(
                        Button::new("add-property")
                            .ghost()
                            .small()
                            .icon(IconName::Plus)
                            .label("Add a property")
                            .text_color(cx.theme().muted_foreground)
                            .on_click(cx.listener(|this, _, window, cx| this.open_add_property(window, cx))),
                    )
                    .child(
                        Button::new("hide-properties")
                            .ghost()
                            .small()
                            .icon(IconName::ChevronUp)
                            .label("Hide")
                            .text_color(cx.theme().muted_foreground)
                            .on_click(cx.listener(|this, _, _, cx| this.set_collapsed(true, cx))),
                    ),
            )
            .into_any_element()
    }
}
