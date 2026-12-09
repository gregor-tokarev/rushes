//! Errors as the creator reads them.

use std::io;
use std::path::Path;

use gpui_kit::SharedString;
use rushes_core::StoreError;
use rushes_core::input::display_user_path;
use rushes_core::media::MediaError;
use rusqlite::ErrorCode;

use crate::route::SettingsSection;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remedy {
    OpenSettings(SettingsSection),
}

impl Remedy {
    pub fn label(self) -> &'static str {
        match self {
            Remedy::OpenSettings(_) => "Open settings",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Severity {
    #[default]
    Error,
    Info,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    title: SharedString,
    message: SharedString,
    remedy: Option<Remedy>,
    severity: Severity,
}

impl Problem {
    pub fn new(title: impl Into<SharedString>, message: impl Into<SharedString>) -> Self {
        Self { title: title.into(), message: message.into(), remedy: None, severity: Severity::Error }
    }

    pub fn with_remedy(mut self, remedy: Remedy) -> Self {
        self.remedy = Some(remedy);
        self
    }

    pub fn with_severity(mut self, severity: Severity) -> Self {
        self.severity = severity;
        self
    }

    pub fn title(&self) -> &SharedString {
        &self.title
    }

    pub fn message(&self) -> &SharedString {
        &self.message
    }

    pub fn remedy(&self) -> Option<Remedy> {
        self.remedy
    }

    pub fn severity(&self) -> Severity {
        self.severity
    }

    pub fn store(title: &str, error: &StoreError) -> Self {
        log_line!("rushes: {title}: {error}");
        let data_folder = || Remedy::OpenSettings(SettingsSection::General);
        let (message, remedy) = match error {
            StoreError::Sqlite(e) => match e.sqlite_error_code() {
                Some(ErrorCode::DiskFull) => ("The disk is full. Free up some space, then try again.", None),
                Some(ErrorCode::ReadOnly | ErrorCode::PermissionDenied | ErrorCode::CannotOpen) => {
                    (DATA_FOLDER_UNWRITABLE, Some(data_folder()))
                }
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
                    ("The database is busy. Try again in a moment.", None)
                }
                Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => (
                    "The database file is damaged. Quit Rushes and restore rushes.db in the data folder from a backup.",
                    Some(data_folder()),
                ),
                _ => ("Try again. If it keeps happening, restart Rushes.", None),
            },
            StoreError::CreateDir { .. } | StoreError::CreateFile { .. } => {
                (DATA_FOLDER_UNWRITABLE, Some(data_folder()))
            }
            StoreError::UnsupportedSchema { .. } => {
                ("A newer version of Rushes changed the database. Update Rushes to keep using it.", None)
            }
            StoreError::NotFound { .. } => ("It was deleted in the meantime.", None),
        };
        let problem = Problem::new(title.to_string(), message);
        match remedy {
            Some(remedy) => problem.with_remedy(remedy),
            None => problem,
        }
    }

    pub fn media(root: &Path, error: &MediaError) -> Self {
        let (title, path, source) = match error {
            MediaError::CreateDir { path, source } => ("Couldn’t create the video’s folder", path, source),
            MediaError::ReadDir { path, source } => ("Couldn’t read the video’s folder", path, source),
        };
        log_line!("rushes: {title}: {error}");
        let shown = if path.starts_with(root) { root } else { path.as_path() };
        let message = format!("{} Choose another media folder in Settings.", folder_error_reason(shown, source));
        Problem::new(title, message).with_remedy(Remedy::OpenSettings(SettingsSection::General))
    }
}

const DATA_FOLDER_UNWRITABLE: &str =
    "Rushes can’t write to its data folder. Check that the folder is yours and not read-only.";

pub(crate) fn folder_error_reason(path: &Path, error: &io::Error) -> String {
    let path = display_user_path(path);
    match error.kind() {
        io::ErrorKind::PermissionDenied => format!("Rushes isn’t allowed to create folders in {path}."),
        io::ErrorKind::ReadOnlyFilesystem => format!("{path} is on a read-only drive."),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => format!("The drive with {path} is full."),
        io::ErrorKind::NotADirectory | io::ErrorKind::AlreadyExists => {
            format!("{path} or a folder in it is a file, not a folder.")
        }
        _ => format!("Rushes can’t create folders in {path}. Check that its drive is connected."),
    }
}
