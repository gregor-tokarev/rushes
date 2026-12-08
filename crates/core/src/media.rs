//! Per-video media folders on disk (`<slug>-<short id>/footage/`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use thiserror::Error;

use crate::model::Video;

const FOOTAGE_DIR: &str = "footage";
const THUMBNAILS_DIR: &str = "thumbnails";
const EDIT_DIR: &str = "edit";
const MAX_SLUG_LEN: usize = 48;

const VIDEO_EXTENSIONS: &[&str] =
    &["mp4", "mov", "m4v", "mkv", "webm", "avi", "mts", "m2ts", "mxf", "mpg", "mpeg", "wmv", "3gp"];
const AUDIO_EXTENSIONS: &[&str] = &["wav", "mp3", "m4a", "aac", "flac", "ogg", "opus", "aif", "aiff", "wma"];
const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "heic", "heif", "tif", "tiff", "bmp"];

#[derive(Debug, Error)]
pub enum MediaError {
    #[error("could not create folder {path}: {source}")]
    CreateDir { path: PathBuf, source: io::Error },
    #[error("could not read folder {path}: {source}")]
    ReadDir { path: PathBuf, source: io::Error },
}

/// `<Videos>/Rushes`, falling back to `~/Videos/Rushes`, then to the data dir.
pub fn default_media_root() -> PathBuf {
    dirs::video_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Videos")))
        .map(|videos| videos.join("Rushes"))
        .unwrap_or_else(|| crate::settings::data_dir().join("media"))
}

/// Folder name for a video: ASCII slug of the title plus the short id.
pub fn video_folder_name(video: &Video) -> String {
    let mut slug = String::new();
    for ch in video.title.chars() {
        if ch.is_ascii_alphanumeric() {
            if slug.len() >= MAX_SLUG_LEN {
                break;
            }
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() { "video" } else { slug };
    format!("{slug}-{}", video.id.short())
}

/// Ensures the video has a media folder with a `footage/` subfolder.
pub fn ensure_video_folder(root: &Path, video: &mut Video) -> Result<PathBuf, MediaError> {
    let folder = video.folder.clone().unwrap_or_else(|| root.join(video_folder_name(video)));
    let footage = folder.join(FOOTAGE_DIR);
    fs::create_dir_all(&footage).map_err(|source| MediaError::CreateDir { path: footage, source })?;
    video.folder = Some(folder.clone());
    Ok(folder)
}

pub fn footage_dir(video: &Video) -> Option<PathBuf> {
    video.folder.as_ref().map(|folder| folder.join(FOOTAGE_DIR))
}

pub fn thumbnails_dir(video: &Video) -> Option<PathBuf> {
    video.folder.as_ref().map(|folder| folder.join(THUMBNAILS_DIR))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaKind {
    Video,
    Audio,
    Image,
}

impl MediaKind {
    pub fn from_path(path: &Path) -> Option<MediaKind> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        let ext = ext.as_str();
        if VIDEO_EXTENSIONS.contains(&ext) {
            Some(MediaKind::Video)
        } else if AUDIO_EXTENSIONS.contains(&ext) {
            Some(MediaKind::Audio)
        } else if IMAGE_EXTENSIONS.contains(&ext) {
            Some(MediaKind::Image)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaFile {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub modified: Option<DateTime<Utc>>,
    pub kind: MediaKind,
}

/// Media files directly inside `dir`, sorted by name.
pub fn list_footage(dir: &Path) -> Result<Vec<MediaFile>, MediaError> {
    let read_err = |source| MediaError::ReadDir { path: dir.to_path_buf(), source };
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(read_err(err)),
    };

    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(read_err)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Some(kind) = MediaKind::from_path(&path) else { continue };
        let Ok(metadata) = fs::metadata(&path) else { continue };
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata.modified().ok().map(DateTime::<Utc>::from);
        files.push(MediaFile { path, name, size: metadata.len(), modified, kind });
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(files)
}

/// `<footage>/edit/final.mp4` when it exists.
pub fn final_cut(footage_dir: &Path) -> Option<PathBuf> {
    let path = footage_dir.join(EDIT_DIR).join("final.mp4");
    path.is_file().then_some(path)
}
