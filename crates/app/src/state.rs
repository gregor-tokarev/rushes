//! Application state: the single owner of persisted data and navigation.

mod problem;

use gpui_kit::*;
use rushes_core::media;
use rushes_core::settings::AppSettings;
use rushes_core::store::blank_document;
use rushes_core::{
    DatabaseView, Document, DocumentKind, NewVideo, PipelineRun, PropertyDef, PropertyId, RunEvent, RunId, Store,
    StoreError, UploadJob, Video, VideoId, VideoRow, ViewId,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::route::{Route, SettingsSection, VideoTab};

pub(crate) use problem::folder_error_reason;
pub use problem::{Problem, Remedy, Severity};

const RECENT_LIMIT: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub enum AppEvent {
    DataChanged,
    RouteChanged,
    SettingsChanged,
    Error(SharedString),
    Problem(Problem),
}

pub struct AppState {
    store: Store,
    settings: AppSettings,
    rows: Vec<VideoRow>,
    properties: Vec<PropertyDef>,
    views: Vec<DatabaseView>,
    route: Route,
    back: Vec<Route>,
    forward: Vec<Route>,
    recent: Vec<VideoId>,
    script_focus: Option<VideoId>,
}

impl EventEmitter<AppEvent> for AppState {}

struct GlobalAppState(Entity<AppState>);

impl Global for GlobalAppState {}

impl AppState {
    pub fn new(store: Store) -> Result<Self, StoreError> {
        let settings = store.load_settings().unwrap_or_else(|error| {
            log_line!("rushes: settings couldn't be read, using defaults: {error}");
            AppSettings::default()
        });
        let route = if settings.onboarding_completed { Route::default() } else { Route::Onboarding };
        let mut state = Self {
            store,
            settings,
            rows: Vec::new(),
            properties: Vec::new(),
            views: Vec::new(),
            route,
            back: Vec::new(),
            forward: Vec::new(),
            recent: Vec::new(),
            script_focus: None,
        };
        state.load()?;
        Ok(state)
    }

    pub fn set_global(state: Entity<AppState>, cx: &mut App) {
        cx.set_global(GlobalAppState(state));
    }

    pub fn global(cx: &App) -> Entity<AppState> {
        cx.global::<GlobalAppState>().0.clone()
    }

    pub fn try_global(cx: &App) -> Option<Entity<AppState>> {
        cx.try_global::<GlobalAppState>().map(|g| g.0.clone())
    }

    fn load(&mut self) -> Result<(), StoreError> {
        self.rows = self.store.list_video_rows()?;
        self.properties = self.store.list_properties()?;
        self.views = self.store.list_views()?;
        let known: Vec<VideoId> = self.rows.iter().map(|r| r.video.id).collect();
        self.recent.retain(|id| known.contains(id));
        self.prune_history(&known);
        Ok(())
    }

    fn prune_history(&mut self, known: &[VideoId]) {
        let exists = |route: &Route| !matches!(route, Route::Video { id, .. } if !known.contains(id));
        let current = shown_route(&self.route, &self.views);
        for stack in [&mut self.back, &mut self.forward] {
            stack.retain(exists);
            stack.dedup_by(|a, b| shown_route(a, &self.views) == shown_route(b, &self.views));
            while stack.last().is_some_and(|last| shown_route(last, &self.views) == current) {
                stack.pop();
            }
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        match self.load() {
            Ok(()) => cx.emit(AppEvent::DataChanged),
            Err(error) => self.report_problem(Problem::store("Couldn’t load your videos", &error), cx),
        }
        cx.notify();
    }

    fn persist(
        &mut self,
        title: &str,
        reload: bool,
        cx: &mut Context<Self>,
        op: impl FnOnce(&mut Store) -> Result<(), StoreError>,
    ) -> bool {
        match op(&mut self.store) {
            Ok(()) => {
                if reload {
                    self.reload(cx);
                }
                true
            }
            Err(error) => {
                self.report_problem(Problem::store(title, &error), cx);
                false
            }
        }
    }

    pub fn report_error(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        cx.emit(AppEvent::Error(message.into()));
    }

    pub fn report_problem(&mut self, problem: Problem, cx: &mut Context<Self>) {
        cx.emit(AppEvent::Problem(problem));
    }

    // Settings

    pub fn settings(&self) -> &AppSettings {
        &self.settings
    }

    pub fn update_settings(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut AppSettings)) {
        let mut settings = self.settings.clone();
        f(&mut settings);
        if settings == self.settings {
            return;
        }
        if self.persist("Couldn’t save your settings", false, cx, |s| s.save_settings(&settings)) {
            self.settings = settings;
            cx.emit(AppEvent::SettingsChanged);
            cx.notify();
        }
    }

    // Videos

    pub fn rows(&self) -> &[VideoRow] {
        &self.rows
    }

    pub fn row(&self, id: VideoId) -> Option<&VideoRow> {
        self.rows.iter().find(|r| r.video.id == id)
    }

    pub fn video(&self, id: VideoId) -> Option<&Video> {
        self.row(id).map(|r| &r.video)
    }

    pub fn create_video(&mut self, new: NewVideo, cx: &mut Context<Self>) -> Option<VideoId> {
        let media_root = self.settings.resolved_media_root();
        let (mut video, _) = match self.store.create_video(new) {
            Ok(created) => created,
            Err(error) => {
                self.report_problem(Problem::store("Couldn’t create the video", &error), cx);
                return None;
            }
        };
        let id = video.id;
        match media::ensure_video_folder(&media_root, &mut video) {
            Ok(_) => {
                self.persist("Couldn’t save your changes", false, cx, |s| s.update_video(&mut video));
            }
            Err(error) => self.report_problem(Problem::media(&media_root, &error), cx),
        }
        self.reload(cx);
        Some(id)
    }

    pub fn update_video(&mut self, mut video: Video, cx: &mut Context<Self>) -> bool {
        self.persist("Couldn’t save your changes", true, cx, |s| s.update_video(&mut video))
    }

    pub fn delete_videos(&mut self, ids: &[VideoId], cx: &mut Context<Self>) {
        self.persist("Couldn’t delete the video", true, cx, |s| {
            for id in ids {
                s.delete_video(*id)?;
            }
            Ok(())
        });
        let known: Vec<VideoId> = self.rows.iter().map(|r| r.video.id).collect();
        self.prune_history(&known);
        if matches!(&self.route, Route::Video { id, .. } if ids.contains(id)) {
            self.route = self.back.pop().unwrap_or_default();
            self.prune_history(&known);
            self.on_route_changed(cx);
        }
    }

    pub fn duplicate_video(&mut self, id: VideoId, cx: &mut Context<Self>) -> Option<VideoId> {
        match self.store.duplicate_video(id) {
            Ok(copy) => {
                self.reload(cx);
                Some(copy.id)
            }
            Err(error) => {
                self.report_problem(Problem::store("Couldn’t duplicate the video", &error), cx);
                None
            }
        }
    }

    pub fn ensure_video_folder(&mut self, id: VideoId, cx: &mut Context<Self>) -> Option<std::path::PathBuf> {
        let mut video = self.video(id)?.clone();
        if let Some(folder) = video.folder.clone()
            && folder.is_dir()
        {
            return Some(folder);
        }
        let media_root = self.settings.resolved_media_root();
        match media::ensure_video_folder(&media_root, &mut video) {
            Ok(folder) => {
                self.update_video(video, cx);
                Some(folder)
            }
            Err(error) => {
                self.report_problem(Problem::media(&media_root, &error), cx);
                None
            }
        }
    }

    pub fn seed_sample_workspace(&mut self, cx: &mut Context<Self>) {
        self.persist("Couldn’t create sample videos", true, cx, |s| s.seed_sample_workspace().map(|_| ()));
    }

    // Properties and views

    pub fn properties(&self) -> &[PropertyDef] {
        &self.properties
    }

    pub fn insert_property(&mut self, property: PropertyDef, cx: &mut Context<Self>) {
        self.persist("Couldn’t add the property", true, cx, |s| s.insert_property(&property));
    }

    pub fn update_property(&mut self, property: PropertyDef, cx: &mut Context<Self>) {
        self.persist("Couldn’t save the property", true, cx, |s| s.update_property(&property));
    }

    pub fn delete_property(&mut self, id: PropertyId, cx: &mut Context<Self>) {
        self.persist("Couldn’t delete the property", true, cx, |s| s.delete_property(id));
    }

    pub fn views(&self) -> &[DatabaseView] {
        &self.views
    }

    pub fn save_view(&mut self, view: DatabaseView, cx: &mut Context<Self>) {
        self.persist("Couldn’t save the view", true, cx, |s| s.save_view(&view));
    }

    pub fn delete_view(&mut self, id: ViewId, cx: &mut Context<Self>) {
        self.persist("Couldn’t delete the view", true, cx, |s| s.delete_view(id));
        if matches!(self.route, Route::Database { view: Some(view) } if view == id) {
            self.route = Route::default();
            self.on_route_changed(cx);
        }
    }

    // Documents

    pub fn documents(&self, video_id: VideoId) -> Vec<Document> {
        self.store.list_documents(video_id).unwrap_or_default()
    }

    pub fn create_document(
        &mut self,
        video_id: VideoId,
        kind: DocumentKind,
        title: &str,
        cx: &mut Context<Self>,
    ) -> Option<Document> {
        let position = self.documents(video_id).iter().map(|d| d.position + 1).max().unwrap_or(0);
        let mut document = blank_document(video_id, kind, title, position);
        self.persist("Couldn’t create the document", true, cx, |s| s.save_document(&mut document)).then_some(document)
    }

    pub fn ensure_document(
        &mut self,
        video_id: VideoId,
        kind: DocumentKind,
        cx: &mut Context<Self>,
    ) -> Option<Document> {
        if let Some(doc) = self.documents(video_id).into_iter().filter(|d| d.kind == kind).min_by_key(|d| d.position) {
            return Some(doc);
        }
        let title = match kind {
            DocumentKind::Script => "Script",
            DocumentKind::Notes => "Notes",
            DocumentKind::Custom => "Untitled",
        };
        self.create_document(video_id, kind, title, cx)
    }

    pub fn save_document(&mut self, mut document: Document, cx: &mut Context<Self>) -> bool {
        let reload = document.kind == DocumentKind::Script;
        self.persist("Couldn’t save the document", reload, cx, |s| s.save_document(&mut document))
    }

    // Service records (runs, uploads, arbitrary settings)

    pub fn insert_run(&mut self, run: PipelineRun, cx: &mut Context<Self>) -> bool {
        self.persist("Couldn’t save the AI edit", false, cx, |s| s.insert_run(&run))
    }

    pub fn save_run(&mut self, run: PipelineRun, cx: &mut Context<Self>) {
        self.persist("Couldn’t save the AI edit", false, cx, |s| s.replace_run(&run));
    }

    pub fn save_run_event(&mut self, event: RunEvent, cx: &mut Context<Self>) {
        self.persist("Couldn’t save the edit log", false, cx, |s| s.insert_run_event(&event));
    }

    pub fn insert_upload(&mut self, job: UploadJob, cx: &mut Context<Self>) -> bool {
        self.persist("Couldn’t save the upload", false, cx, |s| s.insert_upload(&job))
    }

    pub fn save_upload(&mut self, job: UploadJob, cx: &mut Context<Self>) {
        self.persist("Couldn’t save the upload", false, cx, |s| s.replace_upload(&job));
    }

    pub fn save_setting(&mut self, key: &str, value: &impl Serialize, cx: &mut Context<Self>) -> bool {
        self.persist("Couldn’t save setting", false, cx, |s| s.set_setting(key, value))
    }

    pub fn read_runs(&self) -> Result<Vec<PipelineRun>, StoreError> {
        self.store.list_runs()
    }

    pub fn read_run_events(&self, run_id: RunId) -> Result<Vec<RunEvent>, StoreError> {
        self.store.list_run_events(run_id)
    }

    pub fn read_uploads(&self) -> Result<Vec<UploadJob>, StoreError> {
        self.store.list_uploads()
    }

    pub fn read_setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, StoreError> {
        self.store.get_setting(key)
    }

    // Navigation

    pub fn route(&self) -> &Route {
        &self.route
    }

    pub fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        if shown_route(&route, &self.views) == shown_route(&self.route, &self.views) {
            return;
        }
        let previous = std::mem::replace(&mut self.route, route);
        self.back.push(previous);
        self.forward.clear();
        self.on_route_changed(cx);
    }

    pub fn open_settings(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        let route = Route::Settings { section };
        if self.route == route {
            self.on_route_changed(cx);
        } else {
            self.navigate(route, cx);
        }
    }

    pub fn open_video(&mut self, id: VideoId, tab: VideoTab, cx: &mut Context<Self>) {
        self.navigate(Route::Video { id, tab }, cx);
    }

    pub fn open_script(&mut self, id: VideoId, cx: &mut Context<Self>) {
        self.script_focus = Some(id);
        let route = Route::Video { id, tab: VideoTab::Script };
        if self.route == route {
            self.on_route_changed(cx);
        } else {
            self.navigate(route, cx);
        }
    }

    pub fn take_script_focus(&mut self, id: VideoId) -> bool {
        let requested = self.script_focus == Some(id);
        if requested {
            self.script_focus = None;
        }
        requested
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(route) = self.back.pop() {
            let current = std::mem::replace(&mut self.route, route);
            self.forward.push(current);
            self.on_route_changed(cx);
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        if let Some(route) = self.forward.pop() {
            let current = std::mem::replace(&mut self.route, route);
            self.back.push(current);
            self.on_route_changed(cx);
        }
    }

    fn on_route_changed(&mut self, cx: &mut Context<Self>) {
        if let Route::Video { id, .. } = self.route {
            self.recent.retain(|r| *r != id);
            self.recent.insert(0, id);
            self.recent.truncate(RECENT_LIMIT);
        }
        cx.emit(AppEvent::RouteChanged);
        cx.notify();
    }

    pub fn recent_videos(&self) -> Vec<&Video> {
        self.recent.iter().filter_map(|id| self.video(*id)).collect()
    }

    pub fn complete_onboarding(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| s.onboarding_completed = true);
        self.back.clear();
        self.forward.clear();
        self.route = Route::default();
        self.on_route_changed(cx);
    }
}

fn shown_route(route: &Route, views: &[DatabaseView]) -> Route {
    match route {
        Route::Database { view } => {
            let view = view
                .filter(|id| views.iter().any(|v| v.id == *id))
                .or_else(|| views.iter().min_by_key(|v| v.position).map(|v| v.id));
            Route::Database { view }
        }
        route => route.clone(),
    }
}
