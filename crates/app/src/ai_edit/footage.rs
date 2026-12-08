//! The footage card of the AI edit panel: the raw takes in the video's footage folder.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, InteractiveElementExt as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, App, AppContext as _, ClickEvent, Context, Div, ElementId, Entity, EventEmitter, ExternalPaths,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, PathPromptOptions, Render, SharedString,
    Styled as _, Subscription, Task, Window, div,
};
use rushes_core::VideoId;
use rushes_core::media::{self, MediaFile, MediaKind};
use rushes_pipeline::{MediaInfo, probe_media};

use super::format_media_info;
use super::service::PipelineService;
use crate::state::AppState;
use crate::ui::{EmptyState, SectionHeader, file_name, format_bytes, format_duration};

const POLL_INTERVAL: Duration = Duration::from_secs(3);
const COPY_CHUNK: usize = 1 << 20;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

pub(crate) struct FootageChanged;

struct Take {
    file: MediaFile,
    info: Option<MediaInfo>,
    probed: bool,
}

#[derive(Clone)]
pub(crate) struct Import {
    total_files: usize,
    file_ix: usize,
    name: String,
    copied: u64,
    total_bytes: u64,
}

enum ImportMessage {
    File { ix: usize, name: String },
    Copied(u64),
    Done(Result<(), String>),
}

pub(crate) struct FootageImports {
    running: HashMap<VideoId, Import>,
    errors: HashMap<VideoId, SharedString>,
}

impl FootageImports {
    pub(crate) fn new() -> Self {
        Self { running: HashMap::new(), errors: HashMap::new() }
    }

    pub(crate) fn running(&self, video_id: VideoId) -> Option<&Import> {
        self.running.get(&video_id)
    }

    pub(crate) fn error(&self, video_id: VideoId) -> Option<&SharedString> {
        self.errors.get(&video_id)
    }

    pub(crate) fn dismiss_error(&mut self, video_id: VideoId, cx: &mut Context<Self>) {
        if self.errors.remove(&video_id).is_some() {
            cx.notify();
        }
    }

    pub(crate) fn start(&mut self, video_id: VideoId, media: Vec<PathBuf>, dir: PathBuf, cx: &mut Context<Self>) {
        if media.is_empty() || self.running.contains_key(&video_id) {
            return;
        }
        let total_bytes = media.iter().map(|p| fs::metadata(p).map_or(0, |m| m.len())).sum();
        self.running.insert(
            video_id,
            Import { total_files: media.len(), file_ix: 0, name: file_name(&media[0]), copied: 0, total_bytes },
        );
        self.errors.remove(&video_id);
        cx.notify();

        let (sender, mut receiver) = unbounded();
        let copy = cx.background_spawn(async move {
            let report = |msg| _ = sender.unbounded_send(msg);
            let result = media.iter().enumerate().try_for_each(|(ix, source)| {
                report(ImportMessage::File { ix, name: file_name(source) });
                let (mut pending, mut reported) = (0, Instant::now());
                let copied = copy_into(source, &dir, &mut |bytes| {
                    pending += bytes;
                    if reported.elapsed() >= PROGRESS_INTERVAL {
                        report(ImportMessage::Copied(std::mem::take(&mut pending)));
                        reported = Instant::now();
                    }
                });
                report(ImportMessage::Copied(pending));
                copied.map(drop).map_err(|error| {
                    log_line!("rushes: couldn't copy {} into {}: {error}", source.display(), dir.display());
                    format!("Couldn’t copy {}. Check disk space and file permissions.", file_name(source))
                })
            });
            report(ImportMessage::Done(result));
        });
        cx.spawn(async move |this, cx| {
            let _copy = copy;
            while let Some(msg) = receiver.next().await {
                if this
                    .update(cx, |this, cx| {
                        match msg {
                            ImportMessage::File { ix, name } => {
                                if let Some(import) = this.running.get_mut(&video_id) {
                                    import.file_ix = ix;
                                    import.name = name;
                                }
                            }
                            ImportMessage::Copied(bytes) => {
                                if let Some(import) = this.running.get_mut(&video_id) {
                                    import.copied += bytes;
                                }
                            }
                            ImportMessage::Done(result) => {
                                this.running.remove(&video_id);
                                if let Err(error) = result {
                                    this.errors.insert(video_id, error.into());
                                }
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
}

pub(crate) struct FootageCard {
    video_id: VideoId,
    state: Entity<AppState>,
    imports: Entity<FootageImports>,
    takes: Vec<Take>,
    loaded: bool,
    probes: HashMap<PathBuf, (Option<DateTime<Utc>>, Option<MediaInfo>)>,
    importing: bool,
    error: Option<SharedString>,
    list_error: Option<SharedString>,
    refreshing: bool,
    refresh_task: Option<Task<()>>,
    _poll: Task<()>,
    _subscription: Subscription,
}

impl EventEmitter<FootageChanged> for FootageCard {}

impl FootageCard {
    pub(crate) fn new(video_id: VideoId, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        let imports = PipelineService::global(cx).read(cx).footage_imports().clone();
        let subscription = cx.observe(&imports, |this: &mut Self, _, cx| this.follow_import(cx));
        let mut card = Self {
            video_id,
            state: AppState::global(cx),
            importing: imports.read(cx).running(video_id).is_some(),
            imports,
            takes: Vec::new(),
            loaded: false,
            probes: HashMap::new(),
            error: None,
            list_error: None,
            refreshing: false,
            refresh_task: None,
            _poll: poll,
            _subscription: subscription,
        };
        card.refresh(cx);
        card
    }

    fn follow_import(&mut self, cx: &mut Context<Self>) {
        let importing = self.imports.read(cx).running(self.video_id).is_some();
        if importing != self.importing {
            self.importing = importing;
            if !importing {
                self.refresh(cx);
            }
            cx.emit(FootageChanged);
        }
        cx.notify();
    }

    pub(crate) fn has_takes(&self) -> bool {
        self.takes.iter().any(|t| matches!(t.file.kind, MediaKind::Video | MediaKind::Audio))
    }

    pub(crate) fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub(crate) fn is_importing(&self) -> bool {
        self.importing
    }

    fn footage_dir(&self, cx: &App) -> Option<PathBuf> {
        self.state.read(cx).video(self.video_id).and_then(media::footage_dir)
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            return;
        }
        let Some(dir) = self.footage_dir(cx) else {
            self.set_files(Vec::new(), cx);
            return;
        };
        self.refreshing = true;
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            let listed = cx.background_spawn(async move { media::list_footage(&dir) }).await;
            let Ok(to_probe) = this.update(cx, |this, cx| match listed {
                Ok(files) => {
                    if this.list_error.take().is_some() {
                        cx.notify();
                    }
                    this.set_files(files, cx)
                }
                Err(error) => {
                    this.list_error = Some(error.to_string().into());
                    cx.notify();
                    Vec::new()
                }
            }) else {
                return;
            };
            for (path, modified) in to_probe {
                let probe_path = path.clone();
                let info = cx.background_spawn(async move { probe_media(&probe_path) }).await;
                if this.update(cx, |this, cx| this.set_probe(path, modified, info, cx)).is_err() {
                    return;
                }
            }
            _ = this.update(cx, |this, _| this.refreshing = false);
        }));
    }

    fn set_files(&mut self, files: Vec<MediaFile>, cx: &mut Context<Self>) -> Vec<(PathBuf, Option<DateTime<Utc>>)> {
        let changed = !self.loaded
            || files.len() != self.takes.len()
            || files.iter().zip(&self.takes).any(|(f, t)| *f != t.file);
        self.loaded = true;
        let mut to_probe = Vec::new();
        self.takes = files
            .into_iter()
            .map(|file| {
                let (info, probed) = match self.probes.get(&file.path) {
                    Some((modified, info)) if *modified == file.modified => (info.clone(), true),
                    _ if file.kind == MediaKind::Image => (None, true),
                    _ => {
                        to_probe.push((file.path.clone(), file.modified));
                        (None, false)
                    }
                };
                Take { file, info, probed }
            })
            .collect();
        if changed {
            cx.emit(FootageChanged);
            cx.notify();
        }
        to_probe
    }

    fn set_probe(&mut self, path: PathBuf, modified: Option<DateTime<Utc>>, info: Option<MediaInfo>, cx: &mut Context<Self>) {
        if let Some(take) = self.takes.iter_mut().find(|t| t.file.path == path && t.file.modified == modified) {
            take.info = info.clone();
            take.probed = true;
            cx.notify();
        }
        self.probes.insert(path, (modified, info));
    }

    fn add_footage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add footage".into()),
        });
        cx.spawn_in(window, async move |this, cx| match picked.await {
            Ok(Ok(Some(paths))) => {
                _ = this.update(cx, |this, cx| this.import(paths, cx));
            }
            Ok(Err(error)) => {
                log_line!("rushes: file chooser failed: {error}");
                _ = cx.update(|window, cx| {
                    window.push_notification(
                        Notification::error("Couldn’t open the file chooser. Drop footage files onto the list instead."),
                        cx,
                    );
                });
            }
            _ => {}
        })
        .detach();
    }

    pub(crate) fn import(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.importing {
            return;
        }
        let (media, skipped): (Vec<PathBuf>, Vec<PathBuf>) =
            paths.into_iter().partition(|p| MediaKind::from_path(p).is_some() && p.is_file());
        if media.is_empty() {
            self.error = Some("Only video, audio and image files can be added as footage.".into());
            cx.notify();
            return;
        }
        let Some(dir) = self
            .state
            .update(cx, |s, cx| s.ensure_video_folder(self.video_id, cx))
            .map(|f| f.join("footage"))
        else {
            self.error = Some("Couldn’t create the video’s media folder. Check Settings.".into());
            cx.notify();
            return;
        };
        self.error = (!skipped.is_empty()).then(|| {
            let names: Vec<String> = skipped.iter().map(|p| file_name(p)).collect();
            format!("Skipped {}: not a video, audio or image file.", names.join(", ")).into()
        });
        let video_id = self.video_id;
        self.imports.update(cx, |imports, cx| imports.start(video_id, media, dir, cx));
        cx.notify();
    }

    fn open_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(folder) = self.state.update(cx, |s, cx| s.ensure_video_folder(self.video_id, cx)) {
            cx.open_with_system(&folder.join("footage"));
        }
    }

    fn with_take(&mut self, path: &Path, act: fn(&Path, &mut App), cx: &mut Context<Self>) {
        let path = path.to_owned();
        cx.spawn(async move |this, cx| {
            let check = path.clone();
            let exists = cx.background_spawn(async move { check.is_file() }).await;
            _ = this.update(cx, |this, cx| {
                if exists {
                    act(&path, cx);
                } else {
                    this.takes.retain(|t| t.file.path != path);
                    this.error = Some(format!("Couldn’t find {}. It was moved or deleted.", file_name(&path)).into());
                    cx.emit(FootageChanged);
                    cx.notify();
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    fn render_header(&self, cx: &mut Context<Self>) -> SectionHeader {
        let durations: Vec<f64> = self.takes.iter().filter_map(|t| t.info.as_ref()).map(|i| i.duration_secs).collect();
        let summary = match self.takes.len() {
            0 => "The AI edit reads the raw takes in this folder and never changes them.".to_owned(),
            count => {
                let files = if count == 1 { "1 file".to_owned() } else { format!("{count} files") };
                if durations.is_empty() {
                    files
                } else {
                    format!("{files} · {} of footage", format_duration(durations.iter().sum()))
                }
            }
        };
        SectionHeader::new("Footage")
            .description(summary)
            .action(
                Button::new("footage-open-folder")
                    .ghost()
                    .small()
                    .icon(IconName::FolderOpen)
                    .label("Open folder")
                    .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx))),
            )
            .action(
                Button::new("footage-add")
                    .outline()
                    .small()
                    .icon(IconName::Plus)
                    .label("Add footage…")
                    .disabled(self.importing)
                    .on_click(cx.listener(|this, _, window, cx| this.add_footage(window, cx))),
            )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> Div {
        let card = cx.weak_entity();
        let theme = cx.theme();
        let hover = theme.list_hover;
        let count = self.takes.len();
        v_flex().children(self.takes.iter().enumerate().map(|(ix, take)| {
            let meta = match (&take.info, take.file.kind) {
                (Some(info), _) => format_media_info(info),
                (None, MediaKind::Image) => "Image".to_owned(),
                (None, _) if take.probed => "Unreadable".to_owned(),
                (None, _) => String::new(),
            };
            let path = take.file.path.clone();
            let command = |act: fn(&Path, &mut App)| {
                let (card, path) = (card.clone(), path.clone());
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    _ = card.update(cx, |card, cx| card.with_take(&path, act, cx));
                }
            };
            let open = command(|p, cx| cx.open_with_system(p));
            let menu_open = command(|p, cx| cx.open_with_system(p));
            let reveal = command(|p, cx| cx.reveal_path(p));
            let (open_icon, open_tooltip) = match take.file.kind {
                MediaKind::Video => (IconName::Play, "Open in your video player"),
                MediaKind::Audio => (IconName::Play, "Open in your audio player"),
                MediaKind::Image => (IconName::Eye, "Open in your image viewer"),
            };
            let take_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                menu.item(PopupMenuItem::new("Open").icon(open_icon).on_click(menu_open.clone()))
                    .item(PopupMenuItem::new("Show in folder").icon(IconName::FolderOpen).on_click(reveal.clone()))
            };
            let row_id = ElementId::Path(take.file.path.as_path().into());
            h_flex()
                .id(row_id.clone())
                .gap_3()
                .px_3()
                .py_1p5()
                .when(ix + 1 < count, |this| this.border_b_1().border_color(theme.border))
                .hover(move |this| this.bg(hover))
                .on_double_click(open.clone())
                .child(Icon::new(media_icon(take.file.kind)).small().text_color(theme.muted_foreground))
                .child(div().flex_1().min_w_0().truncate().text_sm().child(take.file.name.clone()))
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .when(!take.probed, |this| this.child(Spinner::new().xsmall().color(theme.muted_foreground)))
                        .child(meta),
                )
                .child(
                    div()
                        .w_20()
                        .flex_shrink_0()
                        .text_right()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(format_bytes(take.file.size)),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Button::new((row_id.clone(), "open"))
                                .ghost()
                                .small()
                                .icon(open_icon)
                                .label("Open")
                                .accessibility_label(format!("Open {}", take.file.name))
                                .tooltip(open_tooltip)
                                .on_click(move |event, window, cx| {
                                    if event.click_count() == 1 {
                                        open(event, window, cx);
                                    }
                                }),
                        )
                        .child(
                            Button::new((row_id, "actions"))
                                .ghost()
                                .small()
                                .icon(IconName::Ellipsis)
                                .accessibility_label(format!("Actions for {}", take.file.name))
                                .tooltip("Take actions")
                                .dropdown_menu_with_anchor(Anchor::TopRight, take_menu.clone()),
                        ),
                )
                .context_menu(take_menu)
        }))
    }

    fn render_import(&self, import: &Import, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let value =
            if import.total_bytes == 0 { 0.0 } else { import.copied as f32 / import.total_bytes as f32 * 100.0 };
        v_flex()
            .id("footage-import")
            .gap_2()
            .px_3()
            .py_2p5()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(Spinner::new().small())
                    .child(div().flex_1().min_w_0().truncate().child(format!("Copying {}", import.name)))
                    .child(div().text_color(theme.muted_foreground).child(format!(
                        "{} of {}",
                        import.file_ix + 1,
                        import.total_files
                    ))),
            )
            .child(Progress::new("footage-import-progress").small().value(value))
    }
}

impl Render for FootageCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.render_header(cx);
        let body = if self.takes.is_empty() && self.loaded {
            EmptyState::new(
                "footage-empty",
                IconName::Clapperboard,
                "No footage yet",
                "Drop your raw takes here, or add them from disk. The AI edit cuts them into one video.",
            )
            .into_any_element()
        } else {
            self.render_list(cx).into_any_element()
        };
        let import = self.imports.read(cx).running(self.video_id).cloned();
        let error = self.error.clone().or_else(|| self.imports.read(cx).error(self.video_id).cloned());
        let dismiss_error = error.is_some().then(|| {
            Button::new("footage-dismiss-error").ghost().xsmall().icon(IconName::X).tooltip("Dismiss").on_click(
                cx.listener(|this, _, _, cx| {
                    this.error = None;
                    let id = this.video_id;
                    this.imports.update(cx, |i, cx| i.dismiss_error(id, cx));
                    cx.notify();
                }),
            )
        });
        let theme = cx.theme();
        let (drop_border, drop_fill) = (theme.primary, theme.drop_target);
        v_flex()
            .gap_3()
            .child(header)
            .child(
                v_flex()
                    .id("footage-drop")
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .when(self.takes.is_empty(), |this| this.border_dashed())
                    .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(drop_border).bg(drop_fill))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.import(paths.paths().to_vec(), cx)))
                    .when_some(import.as_ref(), |this, imp| this.child(self.render_import(imp, cx)))
                    .child(body),
            )
            .children(self.list_error.clone().map(|e| div().text_sm().text_color(theme.danger).child(e)))
            .children(error.map(|e| {
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().text_sm().text_color(theme.danger).child(e))
                    .children(dismiss_error)
            }))
    }
}

fn media_icon(kind: MediaKind) -> IconName {
    match kind {
        MediaKind::Video => IconName::Film,
        MediaKind::Audio => IconName::AudioLines,
        MediaKind::Image => IconName::Image,
    }
}

fn copy_into(source: &Path, dir: &Path, progress: &mut dyn FnMut(u64)) -> io::Result<PathBuf> {
    if source.parent() == Some(dir) {
        return Ok(source.to_owned());
    }
    let partial = dir.join(format!(".{}.part", file_name(source)));
    let result = (|| {
        let mut input = File::open(source)?;
        let mut out = File::create(&partial)?;
        let mut buffer = vec![0; COPY_CHUNK];
        loop {
            let read = input.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            out.write_all(&buffer[..read])?;
            progress(read as u64);
        }
        out.sync_all()?;
        drop(out);
        let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let ext = source.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        for n in 1.. {
            let name = if n == 1 { format!("{stem}{ext}") } else { format!("{stem} ({n}){ext}") };
            let dest = dir.join(name);
            if !dest.exists() {
                fs::rename(&partial, &dest)?;
                return Ok(dest);
            }
        }
        unreachable!()
    })();
    if result.is_err() {
        _ = fs::remove_file(&partial);
    }
    result
}
