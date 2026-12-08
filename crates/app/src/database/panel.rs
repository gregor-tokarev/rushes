//! [`DatabasePanel`]: the videos database with its views, toolbar and editors.

use std::rc::Rc;

use chrono::{NaiveDate, Utc};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::calendar::{CalendarEvent, CalendarState, Date};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::table::{DataTable, TableEvent, TableState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Global, InteractiveElement as _,
    IntoElement, KeyBinding, NoAction, ParentElement as _, Render, ScrollHandle, SharedString, Styled as _,
    Subscription, Window, actions, div,
};
use rushes_core::input::{normalize_title, parse_number};
use rushes_core::settings::WeekStart;
use rushes_core::{
    BuiltinField, Column, DatabaseView, FilterSpec, PropertyDef, PropertyId, PropertyKind, PropertyValue,
    SortDirection, SortSpec, Video, VideoId, VideoRow, VideoStatus, ViewId, ViewKind,
};

use super::format;
use super::property_editor::{PropertyEditor, PropertyEditorMode};
use super::query::{self, resolve_columns, view_rows, visible_columns};
use super::table::{CellEditors, EmptyReason, TableModel, VideoTable};
use crate::publish::{YoutubeAccount, YoutubeEvent, YoutubeService};
use crate::ui::PAGE_INSET;
use crate::ui::dialog::confirm_delete_videos;

actions!(video_database, [OpenSelected, RenameSelected, DeleteSelected, CancelEdit]);

const KEY_CONTEXT: &str = "VideoDatabase";
pub(crate) const BOARD_CARD_CONTEXT: &str = "BoardCard";
pub(crate) const CELL_EDITOR_CONTEXT: &str = "VideoDatabaseCellEditor";
pub(crate) const TEXT_ENTRY_CONTEXT: &str = "VideoDatabaseTextEntry";

#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum DatabaseEvent {
    OpenVideo(VideoId),
    OpenScript(VideoId),
    CreateVideo { status: Option<VideoStatus> },
    UpdateVideo(Video),
    DeleteVideos(Vec<VideoId>),
    DuplicateVideo(VideoId),
    CreateProperty(PropertyDef),
    UpdateProperty(PropertyDef),
    DeleteProperty(PropertyId),
    SaveView(DatabaseView),
    CreateView(DatabaseView),
    DeleteView(ViewId),
    ActiveViewChanged(ViewId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CellRef {
    pub video: VideoId,
    pub column: Column,
}

pub struct DatabasePanel {
    rows: Vec<VideoRow>,
    properties: Vec<PropertyDef>,
    views: Vec<DatabaseView>,
    active_view: Option<ViewId>,
    shown: Vec<usize>,
    selected: Option<VideoId>,
    editing: Option<CellRef>,
    date_target: Option<CellRef>,
    tags_target: Option<VideoId>,
    week_start: WeekStart,
    pub(super) menu_view: Option<ViewId>,
    pub(super) view_tabs_scroll: ScrollHandle,
    pub(super) table: Entity<TableState<VideoTable>>,
    pub(super) search: Entity<InputState>,
    pub(super) view_name: Entity<InputState>,
    pub(super) board_scroll: ScrollHandle,
    editors: CellEditors,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DatabaseEvent> for DatabasePanel {}

impl Focusable for DatabasePanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.table.focus_handle(cx)
    }
}

struct Keymap;
impl Global for Keymap {}

fn bind_keys(cx: &mut App) {
    if cx.has_global::<Keymap>() {
        return;
    }
    let table = Some("VideoDatabase > DataTable");
    let text_entry = Some(TEXT_ENTRY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("enter", OpenSelected, table),
        KeyBinding::new("enter", OpenSelected, Some("VideoDatabase > BoardCard")),
        KeyBinding::new("f2", RenameSelected, table),
        KeyBinding::new("backspace", DeleteSelected, table),
        KeyBinding::new("delete", DeleteSelected, table),
        KeyBinding::new("escape", CancelEdit, Some(CELL_EDITOR_CONTEXT)),
        KeyBinding::new("enter", NoAction, text_entry),
        KeyBinding::new("space", NoAction, text_entry),
    ]);
    cx.set_global(Keymap);
}

impl DatabasePanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        let editors = CellEditors {
            cell_input: cx.new(|cx| InputState::new(window, cx)),
            tag_input: cx.new(|cx| InputState::new(window, cx).placeholder("Add a tag…")),
            calendar: cx.new(|cx| CalendarState::new(window, cx)),
        };
        let table = {
            let delegate = VideoTable::new(cx.weak_entity(), editors.clone());
            cx.new(|cx| {
                TableState::new(delegate, window, cx)
                    .col_movable(false)
                    .col_selectable(false)
                    .sortable(false)
                    .loop_selection(false)
            })
        };
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let view_name = cx.new(|cx| InputState::new(window, cx));
        let mut subscriptions = vec![
            cx.subscribe_in(&table, window, Self::on_table_event),
            cx.subscribe_in(&search, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refresh(cx);
                }
            }),
            cx.subscribe_in(&editors.cell_input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit_editing(window, cx);
                }
            }),
            cx.subscribe_in(&editors.tag_input, window, Self::on_tag_input_event),
            cx.subscribe_in(&editors.calendar, window, |this, _, event: &CalendarEvent, window, cx| {
                if let CalendarEvent::Selected(Date::Single(Some(date))) = event
                    && let Some(cell) = this.date_target
                {
                    this.set_date(cell, Some(*date), window, cx);
                }
            }),
        ];
        if let Some(service) = YoutubeService::try_global(cx) {
            subscriptions.push(cx.subscribe(&service, |this, _, event: &YoutubeEvent, cx| {
                if *event == YoutubeEvent::ConnectionChanged {
                    this.table.update(cx, |_, cx| cx.notify());
                }
            }));
        }
        Self {
            rows: Vec::new(),
            properties: Vec::new(),
            views: Vec::new(),
            active_view: None,
            shown: Vec::new(),
            selected: None,
            editing: None,
            date_target: None,
            tags_target: None,
            week_start: WeekStart::default(),
            menu_view: None,
            view_tabs_scroll: ScrollHandle::new(),
            table,
            search,
            view_name,
            board_scroll: ScrollHandle::new(),
            editors,
            _subscriptions: subscriptions,
        }
    }

    pub fn set_data(
        &mut self,
        rows: Vec<VideoRow>,
        properties: Vec<PropertyDef>,
        mut views: Vec<DatabaseView>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        views.sort_by_key(|v| v.position);
        self.rows = rows;
        self.properties = properties;
        self.properties.sort_by_key(|p| p.position);
        self.views = views;
        if !self.active_view.is_some_and(|id| self.views.iter().any(|v| v.id == id)) {
            self.active_view = self.views.first().map(|v| v.id);
        }
        if self.editing.is_some_and(|c| !self.has_video(c.video)) {
            self.editing = None;
        }
        self.date_target = self.date_target.filter(|c| self.has_video(c.video));
        self.tags_target = self.tags_target.filter(|id| self.has_video(*id));
        self.refresh(cx);
    }

    pub fn set_week_start(&mut self, week_start: WeekStart, cx: &mut Context<Self>) {
        if self.week_start != week_start {
            self.week_start = week_start;
            self.refresh(cx);
        }
    }

    pub fn set_active_view(&mut self, view: ViewId, window: &mut Window, cx: &mut Context<Self>) {
        if self.views.iter().any(|k| k.id == view) && self.active_view != Some(view) {
            self.active_view = Some(view);
            if let Some(ix) = self.active_index() {
                self.view_tabs_scroll.scroll_to_item(ix);
            }
            self.save_editing(window, cx);
            self.refresh(cx);
        }
    }

    pub fn active_view(&self) -> Option<&DatabaseView> {
        let id = self.active_view?;
        self.views.iter().find(|v| v.id == id)
    }

    pub fn views(&self) -> &[DatabaseView] {
        &self.views
    }

    pub fn properties(&self) -> &[PropertyDef] {
        &self.properties
    }

    pub fn video(&self, id: VideoId) -> Option<&Video> {
        self.rows.iter().map(|r| &r.video).find(|v| v.id == id)
    }

    pub fn update_video(&mut self, id: VideoId, edit: impl FnOnce(&mut Video), cx: &mut Context<Self>) {
        let Some(row) = self.rows.iter_mut().find(|r| r.video.id == id) else { return };
        let before = row.video.clone();
        edit(&mut row.video);
        if row.video == before {
            return;
        }
        row.video.updated_at = Utc::now();
        let video = row.video.clone();
        self.refresh(cx);
        cx.emit(DatabaseEvent::UpdateVideo(video));
    }

    pub fn set_status(&mut self, id: VideoId, status: VideoStatus, cx: &mut Context<Self>) {
        self.update_video(id, |v| v.status = status, cx);
    }

    pub fn set_channel(&mut self, id: VideoId, key: &str, cx: &mut Context<Self>) {
        let Some(service) = YoutubeService::try_global(cx) else { return };
        let Some(channel) = service.read(cx).find_account(key).map(YoutubeAccount::publish_channel) else { return };
        self.update_video(id, |v| v.publish.channel = Some(channel), cx);
    }

    pub fn open_video(&mut self, id: VideoId, cx: &mut Context<Self>) {
        cx.emit(DatabaseEvent::OpenVideo(id));
    }

    pub fn open_script(&mut self, id: VideoId, cx: &mut Context<Self>) {
        cx.emit(DatabaseEvent::OpenScript(id));
    }

    pub fn create_video(&mut self, status: Option<VideoStatus>, cx: &mut Context<Self>) {
        cx.emit(DatabaseEvent::CreateVideo { status });
    }

    pub(crate) fn create_video_in_view(&mut self, cx: &mut Context<Self>) {
        let status = self
            .active_view()
            .and_then(|v| VideoStatus::ALL.into_iter().find(|s| v.filter.statuses.contains(s)));
        self.create_video(status, cx);
    }

    pub(crate) fn duplicate_video(&mut self, id: VideoId, cx: &mut Context<Self>) {
        cx.emit(DatabaseEvent::DuplicateVideo(id));
    }

    pub(crate) fn confirm_delete_videos(&mut self, ids: Vec<VideoId>, window: &mut Window, cx: &mut Context<Self>) {
        let videos = ids.iter().map(|id| (*id, self.video(*id).map(|v| v.title.clone()).unwrap_or_default())).collect();
        let panel = cx.weak_entity();
        confirm_delete_videos(videos, window, cx, move |ids, cx| {
            _ = panel.update(cx, |p, cx| p.delete_videos(ids, cx));
        });
    }

    fn delete_videos(&mut self, ids: Vec<VideoId>, cx: &mut Context<Self>) {
        self.rows.retain(|r| !ids.contains(&r.video.id));
        if self.selected.is_some_and(|id| ids.contains(&id)) {
            self.selected = None;
        }
        self.refresh(cx);
        cx.emit(DatabaseEvent::DeleteVideos(ids));
    }

    pub(crate) fn start_editing(&mut self, cell: CellRef, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some_and(|e| e != cell) {
            self.save_editing(window, cx);
        }
        let Some(text) = self.cell_text(cell) else { return };
        self.editing = Some(cell);
        self.editors.cell_input.update(cx, |i, cx| {
            i.set_value(text, window, cx);
            i.focus(window, cx);
        });
        self.sync_table(cx);
    }

    pub(crate) fn cancel_editing(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            self.sync_table(cx);
        }
    }

    fn commit_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            self.save_editing(window, cx);
            self.table.focus_handle(cx).focus(window, cx);
        }
    }

    pub fn save_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.take_edit(cx) {
            Some(Ok(edited)) => self.update_video(edited.id, |v| *v = edited, cx),
            Some(Err(msg)) => window.push_notification(Notification::error(msg), cx),
            None => {}
        }
    }

    pub fn take_edited_video(&mut self, cx: &mut Context<Self>) -> Option<Video> {
        let mut edited = self.take_edit(cx)?.ok()?;
        if self.video(edited.id) == Some(&edited) {
            return None;
        }
        edited.updated_at = Utc::now();
        Some(edited)
    }

    fn take_edit(&mut self, cx: &mut Context<Self>) -> Option<Result<Video, String>> {
        let cell = self.editing.take()?;
        let text = self.editors.cell_input.read(cx).value().to_string();
        self.sync_table(cx);
        let mut video = self.video(cell.video)?.clone();
        match cell.column {
            Column::Builtin(BuiltinField::Title) => video.title = normalize_title(&text)?,
            Column::Custom(property) => {
                let def = self.properties.iter().find(|d| d.id == property)?;
                let text = text.trim();
                let value = match def.kind {
                    _ if text.is_empty() => None,
                    PropertyKind::Number => match parse_number(text) {
                        Some(n) => Some(PropertyValue::Number(n)),
                        None => return Some(Err(format::not_a_number(text, &def.name))),
                    },
                    PropertyKind::Url => Some(PropertyValue::Url(text.to_string())),
                    _ => Some(PropertyValue::Text(text.to_string())),
                };
                match value {
                    Some(v) => video.properties.insert(property, v),
                    None => video.properties.remove(&property),
                };
            }
            Column::Builtin(_) => return None,
        }
        Some(Ok(video))
    }

    fn cell_text(&self, cell: CellRef) -> Option<String> {
        let video = self.video(cell.video)?;
        match cell.column {
            Column::Builtin(BuiltinField::Title) => Some(video.title.clone()),
            Column::Custom(property) => {
                let def = self.properties.iter().find(|d| d.id == property)?;
                match (&def.kind, video.properties.get(&property)) {
                    (PropertyKind::Text, Some(PropertyValue::Text(t)))
                    | (PropertyKind::Url, Some(PropertyValue::Url(t))) => Some(t.clone()),
                    (PropertyKind::Number, Some(PropertyValue::Number(n))) => Some(n.to_string()),
                    (PropertyKind::Text | PropertyKind::Url | PropertyKind::Number, _) => Some(String::new()),
                    _ => None,
                }
            }
            Column::Builtin(_) => None,
        }
    }

    pub(crate) fn set_property_value(
        &mut self,
        id: VideoId,
        property: PropertyId,
        value: Option<PropertyValue>,
        cx: &mut Context<Self>,
    ) {
        self.update_video(
            id,
            |v| match value {
                Some(val) => {
                    v.properties.insert(property, val);
                }
                None => {
                    v.properties.remove(&property);
                }
            },
            cx,
        );
    }

    pub(crate) fn toggle_multi_option(
        &mut self,
        id: VideoId,
        property: PropertyId,
        option: &str,
        cx: &mut Context<Self>,
    ) {
        self.update_video(
            id,
            |v| {
                let mut selected = match v.properties.remove(&property) {
                    Some(PropertyValue::MultiSelect(s)) => s,
                    _ => Vec::new(),
                };
                if let Some(ix) = selected.iter().position(|k| k == option) {
                    selected.remove(ix);
                } else {
                    selected.push(option.to_string());
                }
                if !selected.is_empty() {
                    v.properties.insert(property, PropertyValue::MultiSelect(selected));
                }
            },
            cx,
        );
    }

    pub(crate) fn set_date_target(&mut self, target: Option<CellRef>, window: &mut Window, cx: &mut Context<Self>) {
        if self.date_target == target {
            return;
        }
        self.date_target = target;
        if let Some(cell) = target {
            let current = self.cell_date(cell);
            self.editors.calendar.update(cx, |cal, cx| {
                if current.is_none() {
                    cal.apply_date(Date::Single(Some(format::local_day(Utc::now()))));
                }
                cal.set_date(Date::Single(current), window, cx)
            });
        }
        self.sync_table(cx);
    }

    pub(crate) fn set_date(&mut self, cell: CellRef, date: Option<NaiveDate>, _: &mut Window, cx: &mut Context<Self>) {
        self.date_target = None;
        match cell.column {
            Column::Builtin(BuiltinField::PublishDate) => self.update_video(cell.video, |v| v.publish_date = date, cx),
            Column::Custom(p) => self.set_property_value(cell.video, p, date.map(|d| PropertyValue::Date(Some(d))), cx),
            Column::Builtin(_) => {}
        }
        self.sync_table(cx);
    }

    fn cell_date(&self, cell: CellRef) -> Option<NaiveDate> {
        let video = self.video(cell.video)?;
        match cell.column {
            Column::Builtin(BuiltinField::PublishDate) => video.publish_date,
            Column::Custom(p) => match video.properties.get(&p) {
                Some(PropertyValue::Date(d)) => *d,
                _ => None,
            },
            Column::Builtin(_) => None,
        }
    }

    pub(crate) fn set_tags_target(&mut self, target: Option<VideoId>, window: &mut Window, cx: &mut Context<Self>) {
        if self.tags_target == target {
            return;
        }
        self.tags_target = target;
        self.editors.tag_input.update(cx, |i, cx| i.set_value("", window, cx));
        self.sync_table(cx);
    }

    pub(crate) fn add_tag(&mut self, id: VideoId, tag: &str, cx: &mut Context<Self>) {
        let tag = tag.trim();
        if tag.is_empty() {
            return;
        }
        self.update_video(
            id,
            |v| {
                if !v.tags.iter().any(|k| k.eq_ignore_ascii_case(tag)) {
                    v.tags.push(tag.to_string());
                }
            },
            cx,
        );
    }

    pub(crate) fn remove_tag(&mut self, id: VideoId, tag: &str, cx: &mut Context<Self>) {
        self.update_video(id, |v| v.tags.retain(|k| k != tag), cx);
    }

    fn on_tag_input_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => {
                let Some(id) = self.tags_target else { return };
                let tag = input.read(cx).value().to_string();
                input.update(cx, |i, cx| i.set_value("", window, cx));
                self.add_tag(id, &tag, cx);
            }
            InputEvent::Change => self.sync_table(cx),
            _ => {}
        }
    }

    pub(crate) fn sort_by(&mut self, column: Column, direction: SortDirection, cx: &mut Context<Self>) {
        self.update_view(|v| v.sorts = vec![SortSpec { column, direction }], cx);
    }

    pub(crate) fn set_column_visible(&mut self, column: Column, visible: bool, cx: &mut Context<Self>) {
        let props = self.properties.clone();
        self.update_view(
            |v| {
                let mut cols = resolve_columns(v, &props);
                if let Some(l) = cols.iter_mut().find(|l| l.column == column) {
                    l.visible = visible || column == Column::Builtin(BuiltinField::Title);
                }
                v.columns = cols;
            },
            cx,
        );
    }

    pub(crate) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.refresh(cx);
    }

    pub(crate) fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.update_view(
            |v| {
                v.filter.statuses.clear();
                v.filter.formats.clear();
                v.filter.search.clear();
            },
            cx,
        );
        self.refresh(cx);
    }

    pub(crate) fn update_view(&mut self, edit: impl FnOnce(&mut DatabaseView), cx: &mut Context<Self>) {
        let Some(view) = self.active_view.and_then(|id| self.views.iter_mut().find(|v| v.id == id)) else { return };
        let before = view.clone();
        edit(view);
        if *view == before {
            return;
        }
        let view = view.clone();
        self.refresh(cx);
        cx.emit(DatabaseEvent::SaveView(view));
    }

    pub(crate) fn select_view(&mut self, id: ViewId, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_view == Some(id) || !self.views.iter().any(|v| v.id == id) {
            return;
        }
        self.set_active_view(id, window, cx);
        cx.emit(DatabaseEvent::ActiveViewChanged(id));
    }

    pub(crate) fn create_view(&mut self, kind: ViewKind, window: &mut Window, cx: &mut Context<Self>) {
        let base = match kind {
            ViewKind::Table => "Table",
            ViewKind::Board => "Board",
        };
        let name = (1..)
            .map(|n| if n == 1 { base.to_string() } else { format!("{base} {n}") })
            .find(|n| !self.views.iter().any(|v| &v.name == n))
            .unwrap_or_else(|| base.to_string());
        let view = DatabaseView {
            id: ViewId::new(),
            name,
            kind,
            columns: self.active_view().map(|v| v.columns.clone()).unwrap_or_default(),
            sorts: Vec::new(),
            filter: FilterSpec { hide_archived: true, ..FilterSpec::default() },
            position: self.views.iter().map(|v| v.position + 1).max().unwrap_or(0),
        };
        let id = view.id;
        self.views.push(view.clone());
        cx.emit(DatabaseEvent::CreateView(view));
        self.select_view(id, window, cx);
    }

    pub(crate) fn rename_view(&mut self, id: ViewId, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        let Some(view) = self.views.iter_mut().find(|v| v.id == id) else { return };
        if name.is_empty() || view.name == name {
            return;
        }
        view.name = name.to_string();
        let view = view.clone();
        cx.notify();
        cx.emit(DatabaseEvent::SaveView(view));
    }

    pub(crate) fn delete_view(&mut self, id: ViewId, window: &mut Window, cx: &mut Context<Self>) {
        if self.views.len() <= 1 {
            return;
        }
        let Some(ix) = self.views.iter().position(|v| v.id == id) else { return };
        self.views.remove(ix);
        cx.emit(DatabaseEvent::DeleteView(id));
        if self.active_view == Some(id) {
            self.active_view = None;
            let next = self.views[ix.min(self.views.len() - 1)].id;
            self.select_view(next, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn open_property_editor(
        &mut self,
        property: Option<PropertyId>,
        mode: PropertyEditorMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = property.and_then(|id| self.properties.iter().find(|d| d.id == id).cloned());
        if property.is_some() && existing.is_none() {
            return;
        }
        let position = self.properties.iter().map(|d| d.position + 1).max().unwrap_or(0);
        let editor = cx.new(|cx| PropertyEditor::new(existing, mode, position, window, cx));
        let panel = cx.weak_entity();
        PropertyEditor::open(
            editor,
            move |def, cx| {
                _ = panel.update(cx, |p, cx| p.save_property(def, cx));
            },
            window,
            cx,
        );
    }

    pub(crate) fn save_property(&mut self, def: PropertyDef, cx: &mut Context<Self>) {
        match self.properties.iter_mut().find(|k| k.id == def.id) {
            Some(known) => {
                if *known == def {
                    return;
                }
                *known = def.clone();
                self.refresh(cx);
                cx.emit(DatabaseEvent::UpdateProperty(def));
            }
            None => {
                self.properties.push(def.clone());
                cx.emit(DatabaseEvent::CreateProperty(def.clone()));
                self.set_column_visible(Column::Custom(def.id), true, cx);
                self.refresh(cx);
                if let Some(view) = self.active_view() {
                    let cols = visible_columns(view, &self.properties);
                    if let Some(ix) = cols.iter().position(|l| l.column == Column::Custom(def.id)) {
                        self.table.update(cx, |t, cx| t.scroll_to_col(ix + 1, cx));
                    }
                }
            }
        }
    }

    pub(crate) fn confirm_delete_property(&mut self, id: PropertyId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(def) = self.properties.iter().find(|d| d.id == id) else { return };
        let title: SharedString = format!("Delete property “{}”?", def.name).into();
        let panel = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let panel = panel.clone();
            alert
                .title(title.clone())
                .description("Its values are removed from every video. This can’t be undone.")
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    _ = panel.update(cx, |p, cx| p.delete_property(id, cx));
                    true
                })
        });
    }

    fn delete_property(&mut self, id: PropertyId, cx: &mut Context<Self>) {
        self.properties.retain(|d| d.id != id);
        for row in &mut self.rows {
            row.video.properties.remove(&id);
        }
        self.refresh(cx);
        cx.emit(DatabaseEvent::DeleteProperty(id));
    }

    pub(crate) fn move_card(&mut self, id: VideoId, status: VideoStatus, before: Option<VideoId>, cx: &mut Context<Self>) {
        if before == Some(id) {
            return;
        }
        let manual = self.active_view().is_some_and(|v| v.sorts.is_empty());
        let lane: Vec<&Video> = self.shown.iter().map(|&ix| &self.rows[ix].video).filter(|v| v.status == status).collect();
        let others: Vec<&Video> = lane.iter().copied().filter(|v| v.id != id).collect();
        let slot = before.and_then(|b| others.iter().position(|v| v.id == b)).unwrap_or(others.len());
        let prev = slot.checked_sub(1).and_then(|ix| others.get(ix)).map(|v| v.position);
        let next = others.get(slot).map(|v| v.position);
        let unchanged = lane.iter().position(|v| v.id == id) == Some(slot);
        let position = (manual && !unchanged).then(|| query::position_between(prev, next));
        self.update_video(
            id,
            |v| {
                v.status = status;
                if let Some(pos) = position {
                    v.position = pos;
                }
            },
            cx,
        );
    }

    pub(super) fn active_index(&self) -> Option<usize> {
        let id = self.active_view?;
        self.views.iter().position(|v| v.id == id)
    }

    pub(super) fn shown_rows(&self) -> impl Iterator<Item = &VideoRow> {
        self.shown.iter().map(|&ix| &self.rows[ix])
    }

    pub(super) fn hidden_archived(&self, cx: &App) -> usize {
        self.shown_filter(cx).map_or(0, |f| query::hidden_archived(&self.rows, &f))
    }

    pub(crate) fn show_archived(&mut self, cx: &mut Context<Self>) {
        self.update_view(|v| v.filter.hide_archived = false, cx);
        self.refresh(cx);
    }

    fn shown_filter(&self, cx: &App) -> Option<FilterSpec> {
        let mut filter = self.active_view()?.filter.clone();
        let search = self.search.read(cx).value().to_string();
        if !search.trim().is_empty() {
            filter.search = search;
        }
        Some(filter)
    }

    pub(super) fn empty_reason(&self, cx: &App) -> EmptyReason {
        if self.rows.is_empty() {
            EmptyReason::NoVideos
        } else if !self.search.read(cx).value().trim().is_empty() {
            EmptyReason::Search
        } else if self.active_view().is_none_or(|v| query::active_filter_count(&v.filter) == 0)
            && self.hidden_archived(cx) > 0
        {
            EmptyReason::Archived
        } else {
            EmptyReason::Filter
        }
    }

    fn has_video(&self, id: VideoId) -> bool {
        self.rows.iter().any(|r| r.video.id == id)
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.shown = match (self.active_view(), self.shown_filter(cx)) {
            (Some(view), Some(filter)) => {
                let view = DatabaseView { filter, ..view.clone() };
                view_rows(&self.rows, &view, &self.properties)
            }
            _ => Vec::new(),
        };
        self.sync_table(cx);
        cx.notify();
    }

    fn sync_table(&mut self, cx: &mut Context<Self>) {
        let (columns, sorts) = match self.active_view() {
            Some(v) => (visible_columns(v, &self.properties), v.sorts.clone()),
            None => (Vec::new(), Vec::new()),
        };
        let mut known_tags: Vec<String> = Vec::new();
        for tag in self.rows.iter().flat_map(|r| &r.video.tags) {
            if !known_tags.iter().any(|k| k.eq_ignore_ascii_case(tag)) {
                known_tags.push(tag.clone());
            }
        }
        known_tags.sort_by_key(|t| t.to_lowercase());
        let model = TableModel {
            rows: self.shown_rows().cloned().collect(),
            columns,
            properties: Rc::from(self.properties.as_slice()),
            sorts,
            known_tags: known_tags.into(),
            editing: self.editing,
            date_target: self.date_target,
            tags_target: self.tags_target,
            empty: self.empty_reason(cx),
            now: Utc::now(),
            week_start: self.week_start,
        };
        let selected_ix = self.selected.and_then(|id| model.rows.iter().position(|r| r.video.id == id));
        self.table.update(cx, |table, cx| {
            table.delegate_mut().set_model(model);
            table.refresh(cx);
            match selected_ix {
                Some(ix) if table.selected_row() != Some(ix) => table.set_selected_row(ix, cx),
                Some(_) => {}
                None if table.selected_row().is_some() => table.clear_selection(cx),
                None => {}
            }
            cx.notify();
        });
    }

    fn on_table_event(
        &mut self,
        table: &Entity<TableState<VideoTable>>,
        event: &TableEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TableEvent::SelectRow(ix) => self.selected = self.shown.get(*ix).map(|&r| self.rows[r].video.id),
            TableEvent::ClearSelection => self.selected = None,
            TableEvent::ColumnWidthsChanged(widths) => {
                let delegate = table.read(cx).delegate();
                let widths: Vec<(Column, f32)> = widths
                    .iter()
                    .enumerate()
                    .filter_map(|(ix, w)| Some((delegate.column_at(ix)?, f32::from(*w).round())))
                    .collect();
                let props = self.properties.clone();
                self.update_view(
                    |v| {
                        let mut cols = resolve_columns(v, &props);
                        for (col, w) in widths {
                            if let Some(l) = cols.iter_mut().find(|l| l.column == col) {
                                l.width = w;
                            }
                        }
                        v.columns = cols;
                    },
                    cx,
                );
            }
            _ => {}
        }
    }

    fn row_keys_apply(&self, window: &Window, cx: &App) -> bool {
        self.table.focus_handle(cx).is_focused(window)
    }

    fn on_open_selected(&mut self, _: &OpenSelected, window: &mut Window, cx: &mut Context<Self>) {
        if !self.row_keys_apply(window, cx) {
            return cx.propagate();
        }
        if let Some(id) = self.selected {
            self.open_script(id, cx);
        }
    }

    fn on_rename_selected(&mut self, _: &RenameSelected, window: &mut Window, cx: &mut Context<Self>) {
        if !self.row_keys_apply(window, cx) {
            return cx.propagate();
        }
        if let Some(id) = self.selected {
            self.start_editing(CellRef { video: id, column: Column::Builtin(BuiltinField::Title) }, window, cx);
        }
    }

    fn on_delete_selected(&mut self, _: &DeleteSelected, window: &mut Window, cx: &mut Context<Self>) {
        if !self.row_keys_apply(window, cx) {
            return cx.propagate();
        }
        if let Some(id) = self.selected {
            self.confirm_delete_videos(vec![id], window, cx);
        }
    }

    fn on_cancel_edit(&mut self, _: &CancelEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_editing(window, cx);
        self.table.focus_handle(cx).focus(window, cx);
    }

    fn render_table(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let row_height = Size::Medium.table_row_height();
        let rows = self.shown.len();
        let mut count = if rows == 1 { "1 video".to_owned() } else { format!("{rows} videos") };
        match self.hidden_archived(cx) {
            0 => {}
            1 => count.push_str(" · 1 archived hidden"),
            h => count.push_str(&format!(" · {h} archived hidden")),
        }
        let panel = cx.weak_entity();
        v_flex()
            .flex_1()
            .min_h_0()
            .px(PAGE_INSET)
            .pb_2()
            .child(
                div()
                    .w_full()
                    .min_h_0()
                    .map(|this| if rows == 0 { this.flex_1() } else { this.h(row_height * (rows + 1) as f32) })
                    .child(div().size_full().text_sm().child(DataTable::new(&self.table).bordered(false))),
            )
            .when(rows > 0, |this| {
                this.child(
                    h_flex()
                        .w_full()
                        .flex_shrink_0()
                        .h(row_height)
                        .border_b_1()
                        .border_color(cx.theme().table_row_border)
                        .child(
                            Button::new("table-new-video")
                                .ghost()
                                .small()
                                .icon(IconName::Plus)
                                .label("New video…")
                                .text_color(cx.theme().muted_foreground)
                                .on_click(move |_, _, cx| {
                                    _ = panel.update(cx, |p, cx| p.create_video_in_view(cx));
                                }),
                        ),
                )
                .child(
                    div().flex_shrink_0().pt_2().px_2().text_xs().text_color(cx.theme().muted_foreground).child(count),
                )
            })
    }
}

impl Render for DatabasePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let kind = self.active_view().map(|v| v.kind).unwrap_or_default();
        v_flex()
            .id("video-database")
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(Self::on_open_selected))
            .on_action(cx.listener(Self::on_rename_selected))
            .on_action(cx.listener(Self::on_delete_selected))
            .on_action(cx.listener(Self::on_cancel_edit))
            .size_full()
            .min_h_0()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_toolbar(window, cx))
            .map(|this| match kind {
                ViewKind::Table => this.child(self.render_table(cx)),
                ViewKind::Board => this.child(self.render_board(window, cx)),
            })
    }
}
