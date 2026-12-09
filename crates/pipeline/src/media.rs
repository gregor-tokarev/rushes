//! Footage probing via `rushes-edit`.

use std::path::Path;

pub use rushes_edit::FOOTAGE_EXTENSIONS;

#[derive(Clone, Debug, PartialEq)]
pub struct MediaInfo {
    pub duration_secs: f64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub has_audio: bool,
}

fn from_edit(info: rushes_edit::probe::MediaInfo) -> Option<MediaInfo> {
    let has_audio = !info.audio.is_empty();
    if info.video.is_none() && !has_audio {
        return None;
    }
    Some(MediaInfo {
        duration_secs: info.duration,
        width: info.video.as_ref().map(|v| v.width),
        height: info.video.as_ref().map(|v| v.height),
        has_audio,
    })
}

pub fn probe_media(path: &Path) -> Option<MediaInfo> {
    rushes_edit::probe::probe(path).ok().and_then(from_edit)
}

pub(crate) fn probe_media_with(ffprobe: &Path, path: &Path) -> Option<MediaInfo> {
    rushes_edit::probe::probe_with_ffprobe(ffprobe, path).ok().and_then(from_edit)
}
