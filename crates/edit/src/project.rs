//! The footage folder an edit works on: takes and `edit/` outputs.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{EditError, Result};
use crate::probe::{MediaInfo, probe, probe_image};

pub const FOOTAGE_EXTENSIONS: [&str; 23] = [
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "mts", "m2ts", "mxf", "mpg", "mpeg", "wmv", "3gp", "wav", "mp3", "m4a",
    "aac", "flac", "ogg", "opus", "aif", "aiff", "wma",
];
pub const IMAGE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "webp", "bmp"];
pub const EDIT_DIR: &str = "edit";
const TAKE_IDS: &str = "takes.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Footage,
    Image,
}

pub fn media_kind(name: &str) -> Option<MediaKind> {
    let ext = Path::new(name).extension().and_then(OsStr::to_str)?.to_ascii_lowercase();
    if FOOTAGE_EXTENSIONS.contains(&ext.as_str()) {
        Some(MediaKind::Footage)
    } else if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        Some(MediaKind::Image)
    } else {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Take {
    pub id: String,
    pub file: String,
    pub path: PathBuf,
    pub media: MediaInfo,
}

impl Take {
    pub fn stem(&self) -> &str {
        Path::new(&self.file).file_stem().and_then(OsStr::to_str).unwrap_or(&self.file)
    }

    pub fn still(&self) -> bool {
        self.media.video.as_ref().is_some_and(|video| video.still)
    }

    pub fn has_sound(&self) -> bool {
        !self.media.audio.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct Project {
    pub footage_dir: PathBuf,
    pub takes: Vec<Take>,
}

impl Project {
    pub fn open(footage_dir: &Path) -> Result<Self> {
        let footage_dir = std::path::absolute(footage_dir)?;
        let mut files = Vec::new();
        for entry in fs::read_dir(&footage_dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else { continue };
            if media_kind(&name).is_some()
                && !name.starts_with('.')
                && entry.path().metadata().is_ok_and(|meta| meta.is_file())
            {
                files.push(name);
            }
        }
        files.sort();
        if !files.iter().any(|file| media_kind(file) == Some(MediaKind::Footage)) {
            return Err(EditError::NoFootage(footage_dir));
        }
        let ids_path = footage_dir.join(EDIT_DIR).join(TAKE_IDS);
        let known: BTreeMap<String, String> =
            fs::read(&ids_path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        let ids = assign_ids(&known, &files);
        if ids != known {
            fs::create_dir_all(footage_dir.join(EDIT_DIR))?;
            crate::transcribe::write_atomic(&ids_path, &serde_json::to_vec_pretty(&ids)?)?;
        }
        let mut takes = ids
            .iter()
            .filter(|(_, file)| files.contains(file))
            .map(|(id, file)| {
                let path = footage_dir.join(file);
                let media = match media_kind(file) {
                    Some(MediaKind::Image) => probe_image(&path)?,
                    _ => probe(&path)?,
                };
                Ok(Take { id: id.clone(), media, path, file: file.clone() })
            })
            .collect::<Result<Vec<_>>>()?;
        takes.sort_by(|a, b| a.id.len().cmp(&b.id.len()).then(a.id.cmp(&b.id)));
        Ok(Self { footage_dir, takes })
    }

    pub fn edit_dir(&self) -> PathBuf {
        self.footage_dir.join(EDIT_DIR)
    }

    pub fn edit_path(&self, name: &str) -> Result<PathBuf> {
        let path = self.edit_dir().join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(path)
    }

    pub fn take(&self, id: &str) -> Result<&Take> {
        let id = id.trim();
        self.takes.iter().find(|take| take.id.eq_ignore_ascii_case(id) || take.file == id).ok_or_else(|| {
            let known: Vec<String> = self.takes.iter().map(|t| format!("{} ({})", t.id, t.file)).collect();
            EditError::invalid(format!("no take “{id}”; takes: {}", known.join(", ")))
        })
    }
}

fn assign_ids(known: &BTreeMap<String, String>, files: &[String]) -> BTreeMap<String, String> {
    let mut ids = known.clone();
    let named: HashSet<&String> = known.values().collect();
    let mut next = 0;
    for file in files.iter().filter(|file| !named.contains(file)) {
        while ids.contains_key(&take_id(next)) {
            next += 1;
        }
        ids.insert(take_id(next), file.clone());
    }
    ids
}

fn take_id(mut n: usize) -> String {
    let mut id = Vec::new();
    loop {
        id.push(b'A' + (n % 26) as u8);
        if n < 26 {
            break;
        }
        n = n / 26 - 1;
    }
    id.reverse();
    String::from_utf8(id).expect("ascii")
}
