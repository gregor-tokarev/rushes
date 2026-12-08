//! Single-instance data-folder lock and startup error window.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, StyledExt as _, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Bounds, Context, FocusHandle, Focusable, Global, InteractiveElement as _, IntoElement,
    KeyBinding, ParentElement as _, Render, SharedString, Styled as _, TitlebarOptions, Window, WindowBounds,
    WindowOptions, actions, div, px, size,
};
use rushes_core::StoreError;
use rushes_core::input::display_user_path;
use rushes_core::settings::{DATABASE_FILE, LEGACY_DATABASE_FILE};
use rusqlite::ErrorCode;

actions!(startup_notice, [Dismiss]);

const KEY_CONTEXT: &str = "StartupNotice";
const LOCK_FILE: &str = "rushes.lock";
const LEGACY_LOCK_FILE: &str = "videocrm.lock";

/// Moves pre-rename VideoCRM data into `data_dir` once, renaming `videocrm.db`
/// and its WAL/SHM files together before moving the folder.
pub fn adopt_legacy_data(legacy: Option<&Path>, data_dir: &Path) -> Result<(), StartupProblem> {
    let Some(legacy) = legacy.filter(|legacy| legacy.is_dir() && !data_dir.exists()) else {
        return Ok(());
    };
    let lock =
        OpenOptions::new().read(true).write(true).create(true).truncate(false).open(legacy.join(LEGACY_LOCK_FILE));
    match lock.as_ref().map(File::try_lock) {
        Ok(Ok(())) => {}
        Ok(Err(TryLockError::WouldBlock)) => return Err(StartupProblem::LegacyRunning),
        Ok(Err(TryLockError::Error(error))) => log_line!("rushes: cannot lock {}: {error}", legacy.display()),
        Err(error) => log_line!("rushes: cannot lock {}: {error}", legacy.display()),
    }
    let moved = rename_legacy_database(legacy).and_then(|()| fs::rename(legacy, data_dir));
    drop(lock);
    if let Err(error) = moved {
        return Err(StartupProblem::LegacyData { from: legacy.to_path_buf(), error });
    }
    _ = fs::remove_file(data_dir.join(LEGACY_LOCK_FILE));
    Ok(())
}

fn rename_legacy_database(dir: &Path) -> io::Result<()> {
    if !dir.join(LEGACY_DATABASE_FILE).exists() || dir.join(DATABASE_FILE).exists() {
        return Ok(());
    }
    for suffix in ["-wal", "-shm", ""] {
        let from = dir.join(format!("{LEGACY_DATABASE_FILE}{suffix}"));
        match fs::rename(&from, dir.join(format!("{DATABASE_FILE}{suffix}"))) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }
    Ok(())
}

pub struct InstanceLock {
    _file: Option<File>,
}

impl Global for InstanceLock {}

impl InstanceLock {
    pub fn acquire(data_dir: &Path) -> Result<Self, StartupProblem> {
        let path = data_dir.join(LOCK_FILE);
        let file = fs::create_dir_all(data_dir)
            .and_then(|()| OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path));
        let Ok(file) = file else { return Ok(Self { _file: None }) };
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: Some(file) }),
            Err(TryLockError::WouldBlock) => Err(StartupProblem::AlreadyRunning),
            Err(TryLockError::Error(error)) => {
                log_line!("rushes: cannot lock {}: {error}", path.display());
                Ok(Self { _file: None })
            }
        }
    }
}

#[derive(Debug)]
pub enum StartupProblem {
    AlreadyRunning,
    LegacyRunning,
    LegacyData { from: PathBuf, error: io::Error },
    Database(StoreError),
}

impl StartupProblem {
    fn copy(&self, data_dir: &Path) -> (String, String) {
        let folder = display_user_path(data_dir);
        let file = display_user_path(&data_dir.join(DATABASE_FILE));
        let unwritable = || {
            (
                "Rushes can’t use its data folder".to_string(),
                format!("It needs write access to {folder}. Check permissions, then open Rushes again."),
            )
        };
        match self {
            StartupProblem::AlreadyRunning => (
                "Rushes is already open".to_string(),
                "Switch to its window to keep working. Only one copy of Rushes can use a data folder at a time."
                    .to_string(),
            ),
            StartupProblem::LegacyRunning => (
                "VideoCRM is still open".to_string(),
                "Quit VideoCRM so Rushes can move your workspace and open it here.".to_string(),
            ),
            StartupProblem::LegacyData { from, error } => (
                "Rushes can’t move your VideoCRM data".to_string(),
                format!("Couldn’t move {} to {folder}: {error}.", display_user_path(from)),
            ),
            StartupProblem::Database(StoreError::CreateDir { .. } | StoreError::CreateFile { .. }) => unwritable(),
            StartupProblem::Database(StoreError::UnsupportedSchema { .. }) => (
                "This database needs a newer version of Rushes".to_string(),
                format!("A newer version of Rushes changed {file}. Install that version to keep using your videos."),
            ),
            StartupProblem::Database(StoreError::Sqlite(e)) => match e.sqlite_error_code() {
                Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => (
                    "Rushes can’t read its database".to_string(),
                    format!("{file} is damaged or isn’t a Rushes database. Restore a backup or move it aside."),
                ),
                Some(ErrorCode::ReadOnly | ErrorCode::PermissionDenied | ErrorCode::CannotOpen) => unwritable(),
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => (
                    "Rushes can’t open its database".to_string(),
                    format!("Another program is using {file}. Close it, then open Rushes again."),
                ),
                _ => (
                    "Rushes can’t open its database".to_string(),
                    format!("Something went wrong reading {file}. Open Rushes again to retry."),
                ),
            },
            StartupProblem::Database(StoreError::NotFound { .. }) => (
                "Rushes can’t open its database".to_string(),
                format!("Something in {file} is missing. Open Rushes again to retry."),
            ),
        }
    }

    fn shows_data_folder(&self) -> bool {
        !matches!(
            self,
            StartupProblem::AlreadyRunning
                | StartupProblem::LegacyRunning
                | StartupProblem::Database(StoreError::UnsupportedSchema { .. })
        )
    }
}

pub fn open_startup_notice(problem: StartupProblem, data_dir: PathBuf, cx: &mut App) {
    if let StartupProblem::Database(error) = &problem {
        log_line!("rushes: cannot open the database in {}: {error}", data_dir.display());
    }
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", Dismiss, Some(KEY_CONTEXT)),
    ]);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(520.), px(240.)), cx))),
        is_resizable: false,
        titlebar: Some(TitlebarOptions { title: Some("Rushes".into()), ..TitleBar::title_bar_options() }),
        app_id: Some("rushes".into()),
        #[cfg(target_os = "linux")]
        window_decorations: Some(gpui_kit::WindowDecorations::Client),
        ..TitleBar::window_options()
    };
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title("Rushes");
        window.on_window_should_close(cx, |_, cx| {
            cx.quit();
            true
        });
        let notice = cx.new(|cx| StartupNotice::new(problem, data_dir, cx));
        let focus = notice.focus_handle(cx);
        window.defer(cx, move |window, cx| focus.focus(window, cx));
        notice
    });
    if let Err(error) = opened {
        log_line!("rushes: cannot open a window: {error}");
        cx.quit();
    }
}

struct StartupNotice {
    title: SharedString,
    message: SharedString,
    data_dir: Option<PathBuf>,
    focus_handle: FocusHandle,
}

impl StartupNotice {
    fn new(problem: StartupProblem, data_dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let (title, message) = problem.copy(&data_dir);
        Self {
            title: title.into(),
            message: message.into(),
            data_dir: (problem.shows_data_folder() && data_dir.is_dir()).then_some(data_dir),
            focus_handle: cx.focus_handle(),
        }
    }
}

impl Focusable for StartupNotice {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for StartupNotice {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .id("startup-notice")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(|_: &Dismiss, _, cx| cx.quit())
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .child(TitleBar::new().child(div().text_sm().font_medium().text_color(theme.muted_foreground).child("Rushes")))
            .child(
                h_flex()
                    .flex_1()
                    .items_start()
                    .gap_4()
                    .px_6()
                    .pt_5()
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .size_10()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(theme.warning.opacity(0.15))
                            .child(Icon::new(IconName::TriangleAlert).text_color(theme.warning)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1p5()
                            .child(div().text_lg().font_semibold().child(self.title.clone()))
                            .child(div().text_sm().text_color(theme.muted_foreground).child(self.message.clone())),
                    ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .px_6()
                    .pb_5()
                    .when_some(self.data_dir.clone(), |this, dir| {
                        this.child(
                            Button::new("startup-open-data-folder")
                                .outline()
                                .icon(IconName::FolderOpen)
                                .label("Open data folder")
                                .on_click(move |_, _, cx| cx.open_with_system(&dir)),
                        )
                    })
                    .child(
                        Button::new("startup-quit")
                            .primary()
                            .label(if self.data_dir.is_some() { "Quit" } else { "OK" })
                            .on_click(|_, _, cx| cx.quit()),
                    ),
            )
    }
}
