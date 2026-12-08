//! A video's page: icon, title, hook, properties and Script / Notes / Footage / Publish tabs.

mod document;
mod emoji;
mod properties;

use chrono::Utc;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Enter, Input, InputEvent, InputState, MoveDown, Position, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, Size, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, Anchor, AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, Focusable as _, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Rems, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, actions, div, rems,
};
use rushes_core::input::normalize_title;
use rushes_core::{DocumentKind, Video, VideoId};

use crate::ai_edit::AiEditPanel;
use crate::publish::PublishPanel;
use crate::route::{Route, VideoTab};
use crate::state::{AppEvent, AppState};
use crate::ui::dialog::confirm_delete_videos;
use crate::ui::{EmptyState, PageIcon};

pub use document::{DocumentTab, ScriptRail};
pub use emoji::ICON_CHOICES;
pub use properties::PropertiesPanel;

const COLUMN_INSET: Rems = Rems(3.5);
const COLUMN_MAX_WIDTH: Rems = Rems(46. + 2. * COLUMN_INSET.0);
const RAIL_MIN_WINDOW_WIDTH: Rems = Rems(72.);
const RAIL_WIDTH: Rems = Rems(16.);
const LANE_MAX_WIDTH: Rems = Rems(COLUMN_MAX_WIDTH.0 + RAIL_WIDTH.0);
const PAGE_ICON_SIZE: Rems = Rems(3.5);

actions!(video_page, [ShowScript, ShowNotes, ShowFootage, ShowPublish]);

fn tab_action(tab: VideoTab) -> Box<dyn Action> {
    match tab {
        VideoTab::Script => Box::new(ShowScript),
        VideoTab::Notes => Box::new(ShowNotes),
        VideoTab::Footage => Box::new(ShowFootage),
        VideoTab::Publish => Box::new(ShowPublish),
    }
}

pub struct VideoPage {
    state: Entity<AppState>,
    video_id: VideoId,
    tab: VideoTab,
    title: Entity<TextareaState>,
    hook: Entity<InputState>,
    shown_title: String,
    shown_hook: String,
    properties: Entity<PropertiesPanel>,
    script: Option<Entity<DocumentTab>>,
    rail: Option<Entity<ScriptRail>>,
    notes: Option<Entity<DocumentTab>>,
    footage: Option<Entity<AiEditPanel>>,
    publish: Option<Entity<PublishPanel>>,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl VideoPage {
    pub fn new(video_id: VideoId, tab: VideoTab, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let video = state.read(cx).video(video_id).cloned();
        let shown_title = video.as_ref().map(|v| v.title.clone()).unwrap_or_default();
        let shown_hook = video.as_ref().map(|v| v.hook.clone()).unwrap_or_default();
        let title = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .soft_wrap(true)
                .placeholder("Untitled")
                .default_value(shown_title.clone())
        });
        let hook = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("One-line hook — why would someone click?")
                .default_value(shown_hook.clone())
        });
        let properties = cx.new(|cx| PropertiesPanel::new(video_id, window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&state, window, |this, _, event: &AppEvent, window, cx| {
                if *event == AppEvent::DataChanged {
                    this.sync_header(window, cx);
                }
            }),
            cx.subscribe_in(&title, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Blur) {
                    this.commit_title(cx);
                    this.sync_header(window, cx);
                }
            }),
            cx.subscribe_in(&hook, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Blur => {
                    this.commit_hook(cx);
                    this.sync_header(window, cx);
                }
                InputEvent::PressEnter { .. } => {
                    this.commit_hook(cx);
                    this.focus_document_start(window, cx);
                }
                _ => {}
            }),
            cx.observe(&state, |_, _, cx| cx.notify()),
            cx.on_app_quit(|this, cx| {
                this.flush(cx);
                async {}
            }),
        ];
        let mut page = Self {
            state,
            video_id,
            tab,
            title,
            hook,
            shown_title,
            shown_hook,
            properties,
            script: None,
            rail: None,
            notes: None,
            footage: None,
            publish: None,
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        if video.is_some() {
            page.ensure_tab(window, cx);
            page.take_script_focus(window, cx);
        }
        page
    }

    fn take_script_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.video_id;
        if self.state.update(cx, |s, _| s.take_script_focus(id))
            && let Some(script) = self.script.clone()
        {
            window.defer(cx, move |w, cx| script.update(cx, |s, cx| s.focus_start(w, cx)));
        }
    }

    pub fn video_id(&self) -> VideoId {
        self.video_id
    }

    pub fn publish(&self) -> Option<&Entity<PublishPanel>> {
        self.publish.as_ref()
    }

    pub fn set_tab(&mut self, tab: VideoTab, window: &mut Window, cx: &mut Context<Self>) {
        if tab != self.tab {
            self.flush(cx);
            self.properties.update(cx, |p, cx| p.show_refused(window, cx));
            self.tab = tab;
            self.ensure_tab(window, cx);
        }
        self.take_script_focus(window, cx);
        cx.notify();
    }

    pub fn flush(&mut self, cx: &mut Context<Self>) {
        self.commit_title(cx);
        self.commit_hook(cx);
        self.properties.update(cx, |p, cx| p.flush(cx));
        for doc in [&self.script, &self.notes].into_iter().flatten() {
            doc.update(cx, |d, cx| d.flush(cx));
        }
    }

    fn ensure_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.video(cx).is_none() {
            return;
        }
        let id = self.video_id;
        match self.tab {
            VideoTab::Script if self.script.is_none() => {
                let scroll = self.scroll.clone();
                let script = cx.new(|cx| DocumentTab::new(id, DocumentKind::Script, scroll, window, cx));
                self.rail = Some(cx.new(|cx| ScriptRail::new(script.clone(), cx)));
                self.script = Some(script);
            }
            VideoTab::Notes if self.notes.is_none() => {
                let scroll = self.scroll.clone();
                self.notes = Some(cx.new(|cx| DocumentTab::new(id, DocumentKind::Notes, scroll, window, cx)));
            }
            VideoTab::Footage if self.footage.is_none() => {
                self.footage = Some(cx.new(|cx| AiEditPanel::new(id, window, cx)));
            }
            VideoTab::Publish if self.publish.is_none() => {
                self.publish = Some(cx.new(|cx| PublishPanel::new(id, window, cx)));
            }
            _ => {}
        }
    }

    fn document(&self) -> Option<&Entity<DocumentTab>> {
        match self.tab {
            VideoTab::Script => self.script.as_ref(),
            VideoTab::Notes => self.notes.as_ref(),
            VideoTab::Footage | VideoTab::Publish => None,
        }
    }

    fn focus_document_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.document().cloned() {
            doc.update(cx, |d, cx| d.focus_start(window, cx));
        }
    }

    fn video<'a>(&self, cx: &'a App) -> Option<&'a Video> {
        self.state.read(cx).video(self.video_id)
    }

    fn edit(&self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Video)) {
        let Some(mut video) = self.video(cx).cloned() else { return };
        let before = video.clone();
        edit(&mut video);
        if video != before {
            video.updated_at = Utc::now();
            self.state.update(cx, |s, cx| s.update_video(video, cx));
        }
    }

    fn commit_title(&mut self, cx: &mut Context<Self>) {
        let typed = self.title.read(cx).value().to_string();
        if typed == self.shown_title {
            return;
        }
        self.shown_title = typed.clone();
        if let Some(title) = normalize_title(&typed) {
            self.edit(cx, |v| v.title = title);
        }
    }

    fn commit_hook(&mut self, cx: &mut Context<Self>) {
        let typed = self.hook.read(cx).value().to_string();
        if typed == self.shown_hook {
            return;
        }
        let hook = typed.trim().to_owned();
        self.shown_hook = typed;
        self.edit(cx, |v| v.hook = hook);
    }

    fn sync_header(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title_focused = self.title.read(cx).focus_handle(cx).is_focused(window);
        let hook_focused = self.hook.read(cx).focus_handle(cx).is_focused(window);
        if !title_focused {
            self.commit_title(cx);
        }
        if !hook_focused {
            self.commit_hook(cx);
        }
        let Some(video) = self.video(cx).cloned() else { return };
        if !title_focused {
            if self.title.read(cx).value() != video.title {
                self.title.update(cx, |i, cx| i.set_value(video.title.clone(), window, cx));
            }
            self.shown_title = video.title.clone();
        }
        if !hook_focused {
            if self.hook.read(cx).value() != video.hook {
                self.hook.update(cx, |i, cx| i.set_value(video.hook.clone(), window, cx));
            }
            self.shown_hook = video.hook;
        }
    }

    fn on_title_enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.commit_title(cx);
        self.hook.update(cx, |input, cx| {
            let end = input.value().chars().count() as u32;
            input.set_cursor_position(Position::new(0, end), window, cx);
        });
    }

    fn on_hook_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.document().is_none() {
            return;
        }
        cx.stop_propagation();
        self.commit_hook(cx);
        self.focus_document_start(window, cx);
    }

    fn on_page_end_click(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.document().cloned() else { return };
        cx.stop_propagation();
        window.prevent_default();
        doc.update(cx, |d, cx| d.focus_end(window, cx));
    }

    fn open_tab(&mut self, tab: VideoTab, cx: &mut Context<Self>) {
        let id = self.video_id;
        self.state.update(cx, |s, cx| s.open_video(id, tab, cx));
    }

    fn duplicate(&mut self, cx: &mut Context<Self>) {
        let id = self.video_id;
        self.flush(cx);
        self.state.update(cx, |s, cx| {
            if let Some(copy) = s.duplicate_video(id, cx) {
                s.open_video(copy, VideoTab::Script, cx);
            }
        });
    }

    fn open_media_folder(&mut self, cx: &mut Context<Self>) {
        let id = self.video_id;
        if let Some(folder) = self.state.update(cx, |s, cx| s.ensure_video_folder(id, cx)) {
            cx.open_with_system(&folder);
        }
    }

    fn copy_video_id(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.video_id.to_string()));
        window.push_notification("Video id copied.", cx);
    }

    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(video) = self.video(cx) else { return };
        let (state, id) = (self.state.clone(), self.video_id);
        confirm_delete_videos(vec![(id, video.title.clone())], window, cx, move |ids, cx| {
            state.update(cx, |s, cx| s.delete_videos(&ids, cx));
        });
    }

    fn render_icon(&self, video: &Video, cx: &mut Context<Self>) -> impl IntoElement {
        let page = cx.weak_entity();
        let current = video.icon.clone().filter(|i| !i.is_empty());
        let has_icon = current.is_some();
        let trigger = match current.clone() {
            Some(icon) => Button::new("page-icon")
                .ghost()
                .h(rems(4.5))
                .w(rems(4.5))
                .ml(rems(-0.5))
                .accessibility_label("Change icon")
                .child(PageIcon::new(Some(&icon)).size(PAGE_ICON_SIZE)),
            None => Button::new("page-icon")
                .ghost()
                .small()
                .icon(IconName::FaceSlightlySmilingPlus)
                .label("Add icon")
                .text_color(cx.theme().muted_foreground),
        };
        Popover::new("page-icon-picker").trigger(trigger).content(move |_, _, cx| {
            let popover = cx.entity().downgrade();
            let pick = |icon: Option<String>| {
                let (page, popover) = (page.clone(), popover.clone());
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    _ = page.update(cx, |p, cx| p.edit(cx, |v| v.icon = icon.clone()));
                    _ = popover.update(cx, |p, cx| p.dismiss(window, cx));
                }
            };
            v_flex()
                .gap_2()
                .child(div().text_xs().font_medium().text_color(cx.theme().muted_foreground).child("Page icon"))
                .child(div().grid().grid_cols(8).gap_0p5().children(ICON_CHOICES.iter().map(|emoji| {
                    Button::new(SharedString::from(format!("emoji-{emoji}")))
                        .ghost()
                        .size(rems(2.25))
                        .accessibility_label(*emoji)
                        .selected(current.as_deref() == Some(*emoji))
                        .child(PageIcon::new(Some(emoji)).size(rems(1.375)))
                        .on_click(pick(Some(emoji.to_string())))
                })))
                .when(has_icon, |this| {
                    this.child(
                        Button::new("remove-icon")
                            .ghost()
                            .small()
                            .icon(IconName::Trash)
                            .label("Remove icon")
                            .on_click(pick(None)),
                    )
                })
        })
    }

    fn render_page_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let page = cx.weak_entity();
        Button::new("page-menu")
            .ghost()
            .small()
            .icon(IconName::Ellipsis)
            .accessibility_label("Page actions")
            .tooltip("Page actions")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let item = |label: &'static str,
                            icon: IconName,
                            run: fn(&mut VideoPage, &mut Window, &mut Context<VideoPage>)| {
                    let page = page.clone();
                    PopupMenuItem::new(label).icon(Icon::new(icon)).on_click(move |_, window, cx| {
                        _ = page.update(cx, |p, cx| run(p, window, cx));
                    })
                };
                menu.item(item("Duplicate", IconName::Copy, |p, _, cx| p.duplicate(cx)))
                    .item(item("Open media folder", IconName::FolderOpen, |p, _, cx| p.open_media_folder(cx)))
                    .item(item("Copy video id", IconName::Hash, VideoPage::copy_video_id))
                    .separator()
                    .item(item("Delete…", IconName::Trash, VideoPage::confirm_delete))
            })
    }

    fn render_header(&self, video: &Video, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_1()
            .child(h_flex().child(self.render_icon(video, cx)))
            .child(
                div()
                    .id("page-title")
                    .key_context("VideoTitle")
                    .capture_action(cx.listener(Self::on_title_enter))
                    .child(
                        Textarea::new(&self.title)
                            .appearance(false)
                            .xsmall()
                            .ml(-Size::XSmall.input_px())
                            .text_size(rems(2.))
                            .line_height(rems(2.5))
                            .font_weight(FontWeight::BOLD),
                    ),
            )
            .child(div().capture_action(cx.listener(Self::on_hook_down)).child(
                Input::new(&self.hook).id("page-hook").appearance(false).px_0().text_color(cx.theme().muted_foreground),
            ))
    }

    fn render_tabs(&self, wide: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = VideoTab::ALL.iter().position(|t| *t == self.tab).unwrap_or(0);
        let script_menu = self.script.as_ref().filter(|_| !wide && self.tab == VideoTab::Script);
        let publish_save = self
            .publish
            .as_ref()
            .filter(|_| self.tab == VideoTab::Publish)
            .and_then(|panel| PublishPanel::save_button(panel, "publish-save".into(), cx));
        TabBar::new("video-tabs")
            .underline()
            .w_full()
            .selected_index(selected)
            .children(VideoTab::ALL.iter().map(|tab| {
                let (label, action) = (tab.label(), tab_action(*tab));
                Tab::new()
                    .label(label)
                    .tooltip(move |window, cx| Tooltip::new(label).action(action.as_ref(), None).build(window, cx))
            }))
            .suffix(
                h_flex()
                    .gap_1()
                    .when_some(script_menu, |this, script| {
                        this.child(document::script_menu_button("script-menu".into(), script, cx))
                    })
                    .children(publish_save)
                    .child(self.render_page_menu(cx)),
            )
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                if let Some(tab) = VideoTab::ALL.get(*ix) {
                    this.open_tab(*tab, cx);
                }
            }))
    }

    fn render_content(&self) -> AnyElement {
        let doc = || div().w_full().max_w(COLUMN_MAX_WIDTH);
        let col = || v_flex().w_full().max_w(COLUMN_MAX_WIDTH).px(COLUMN_INSET);
        match self.tab {
            VideoTab::Script => self.script.clone().map(|t| doc().child(t).into_any_element()),
            VideoTab::Notes => self.notes.clone().map(|t| doc().child(t).into_any_element()),
            VideoTab::Footage => self.footage.clone().map(|p| col().child(p).into_any_element()),
            VideoTab::Publish => self.publish.clone().map(|p| col().child(p).into_any_element()),
        }
        .unwrap_or_else(|| div().into_any_element())
    }

    fn render_missing(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        div()
            .size_full()
            .bg(cx.theme().background)
            .child(
                EmptyState::new(
                    "video-missing",
                    IconName::FileQuestionMark,
                    "This video isn’t here anymore",
                    "It may have been deleted. Your other videos are in the database.",
                )
                .action(
                    Button::new("back-to-videos")
                        .outline()
                        .small()
                        .label("Back to videos")
                        .on_click(move |_, _, cx| state.update(cx, |s, cx| s.navigate(Route::default(), cx))),
                ),
            )
            .into_any_element()
    }
}

impl Render for VideoPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(video) = self.video(cx).cloned() else { return self.render_missing(cx) };
        let wide = window.viewport_size().width >= RAIL_MIN_WINDOW_WIDTH.to_pixels(window.rem_size());
        let rail = self.rail.clone().filter(|_| wide && self.tab == VideoTab::Script);
        let has_document = self.document().is_some();
        let lane = || {
            v_flex()
                .flex_none()
                .w_full()
                .max_w(if wide { LANE_MAX_WIDTH } else { COLUMN_MAX_WIDTH })
                .when(rail.is_some(), |this| this.pr(RAIL_WIDTH))
        };
        let column = || v_flex().w_full().max_w(COLUMN_MAX_WIDTH).px(COLUMN_INSET);

        div()
            .relative()
            .size_full()
            .child(
                v_flex()
                    .id("video-page-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .items_center()
                    .pt_12()
                    .child(lane().child(column().child(self.render_header(&video, cx))))
                    .child(lane().pt_4().child(column().child(self.properties.clone())))
                    .child(lane().pt_6().child(column().child(self.render_tabs(wide, cx))))
                    .child(lane().pt_4().child(self.render_content()))
                    .child(div().id("page-end").w_full().flex_1().min_h_24().when(has_document, |this| {
                        this.cursor_text().on_mouse_down(MouseButton::Left, cx.listener(Self::on_page_end_click))
                    })),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .right(if rail.is_some() { RAIL_WIDTH } else { Rems(0.) })
                    .child(Scrollbar::vertical(&self.scroll).id("video-page-scrollbar").viewport_from_layout()),
            )
            .when_some(rail, |this, rail| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .w(RAIL_WIDTH)
                        .occlude()
                        .border_l_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().background)
                        .child(rail),
                )
            })
            .into_any_element()
    }
}
