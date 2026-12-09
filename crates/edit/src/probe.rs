//! What a source file holds, via ffprobe.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{EditError, Result};
use crate::rational::Rational;
use crate::tool;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaInfo {
    pub duration: f64,
    pub video: Option<VideoInfo>,
    pub audio: Vec<AudioTrack>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VideoInfo {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub rate: Rational,
    pub r_rate: Rational,
    pub rotation: i32,
    pub hdr: bool,
    #[serde(default)]
    pub still: bool,
}

impl VideoInfo {
    pub fn variable_rate(&self) -> bool {
        let (avg, nominal) = (self.rate.as_f64(), self.r_rate.as_f64());
        avg > 0.0 && nominal > 0.0 && (avg - nominal).abs() / nominal > 0.001
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioTrack {
    pub index: usize,
    pub codec: String,
    pub channels: u32,
    pub sample_rate: u32,
}

pub fn probe(path: &Path) -> Result<MediaInfo> {
    probe_with(&tool::ffprobe()?, path, false)
}

pub fn probe_with_ffprobe(ffprobe: &Path, path: &Path) -> Result<MediaInfo> {
    probe_with(ffprobe, path, false)
}

pub fn probe_image(path: &Path) -> Result<MediaInfo> {
    probe_with(&tool::ffprobe()?, path, true)
}

fn probe_with(ffprobe: &Path, path: &Path, still: bool) -> Result<MediaInfo> {
    let json = tool::run(
        ffprobe,
        [
            "-v".as_ref(),
            "error".as_ref(),
            "-print_format".as_ref(),
            "json".as_ref(),
            "-show_format".as_ref(),
            "-show_streams".as_ref(),
            path.as_os_str(),
        ],
    )?;
    parse(&json, still).ok_or_else(|| EditError::invalid(format!("ffprobe could not read {}", path.display())))
}

#[derive(Deserialize)]
struct Probe {
    #[serde(default)]
    streams: Vec<Stream>,
    format: Option<Format>,
}

#[derive(Deserialize)]
struct Format {
    duration: Option<String>,
}

#[derive(Deserialize)]
struct Stream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    color_transfer: Option<String>,
    channels: Option<u32>,
    sample_rate: Option<String>,
    duration: Option<String>,
    #[serde(default)]
    side_data_list: Vec<SideData>,
    #[serde(default)]
    disposition: Disposition,
}

#[derive(Deserialize, Default)]
struct Disposition {
    #[serde(default)]
    attached_pic: u8,
}

#[derive(Deserialize)]
struct SideData {
    rotation: Option<f64>,
}

fn parse(json: &[u8], still: bool) -> Option<MediaInfo> {
    let probe: Probe = serde_json::from_slice(json).ok()?;
    if still {
        let stream = probe.streams.into_iter().find(|s| s.codec_type.as_deref() == Some("video"))?;
        let video = VideoInfo {
            codec: stream.codec_name.unwrap_or_default(),
            width: stream.width?,
            height: stream.height?,
            rate: Rational::new(1, 1),
            r_rate: Rational::new(1, 1),
            rotation: 0,
            hdr: false,
            still: true,
        };
        return Some(MediaInfo { duration: 0.0, video: Some(video), audio: Vec::new() });
    }
    let mut duration = probe.format.and_then(|f| f.duration).and_then(|d| d.parse::<f64>().ok());
    let mut video = None;
    let mut audio = Vec::new();
    for stream in probe.streams {
        match stream.codec_type.as_deref() {
            Some("video") if video.is_none() && stream.disposition.attached_pic == 0 => {
                let (Some(width), Some(height)) = (stream.width, stream.height) else { continue };
                let rotation = stream.side_data_list.iter().find_map(|d| d.rotation).unwrap_or(0.0).round() as i32;
                let quarter = rotation.rem_euclid(180) == 90;
                let r_rate = stream.r_frame_rate.as_deref().and_then(Rational::parse).unwrap_or(Rational::new(30, 1));
                let rate = stream
                    .avg_frame_rate
                    .as_deref()
                    .and_then(Rational::parse)
                    .filter(|r| r.num > 0)
                    .unwrap_or(r_rate);
                duration = duration.or_else(|| stream.duration.as_deref().and_then(|d| d.parse().ok()));
                video = Some(VideoInfo {
                    codec: stream.codec_name.unwrap_or_default(),
                    width: if quarter { height } else { width },
                    height: if quarter { width } else { height },
                    rate,
                    r_rate,
                    rotation,
                    hdr: matches!(stream.color_transfer.as_deref(), Some("smpte2084" | "arib-std-b67")),
                    still: false,
                });
            }
            Some("audio") => {
                duration = duration.or_else(|| stream.duration.as_deref().and_then(|d| d.parse().ok()));
                audio.push(AudioTrack {
                    index: audio.len(),
                    codec: stream.codec_name.unwrap_or_default(),
                    channels: stream.channels.unwrap_or(2),
                    sample_rate: stream.sample_rate.and_then(|r| r.parse().ok()).unwrap_or(48_000),
                });
            }
            _ => {}
        }
    }
    Some(MediaInfo { duration: duration?, video, audio })
}
