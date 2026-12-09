//! Muted, Notion-like chip colors for [`TagColor`].

use gpui_kit::component::{ActiveTheme as _, ColorName};
use gpui_kit::{App, Hsla};
use rushes_core::{Privacy, RunStatus, TagColor, UploadStatus, VideoFormat, VideoStatus, YoutubeState};

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct TagColors {
    pub background: Hsla,
    pub foreground: Hsla,
    pub dot: Hsla,
    pub tint: Hsla,
}

pub fn tag_colors(color: TagColor, cx: &App) -> TagColors {
    let (name, saturation) = palette(color);
    let tone = |scale: usize, factor: f32| {
        let mut tone = name.scale(scale);
        tone.s *= saturation * factor;
        tone
    };
    let neutral = color == TagColor::Gray;
    if cx.theme().is_dark() {
        TagColors {
            background: tone(if neutral { 700 } else { 900 }, 0.6),
            foreground: tone(100, 0.8),
            dot: tone(400, 1.0),
            tint: tone(if neutral { 700 } else { 900 }, 0.5).opacity(0.18),
        }
    } else {
        TagColors {
            background: tone(if neutral { 200 } else { 100 }, 0.75),
            foreground: tone(900, 0.7),
            dot: tone(500, 1.0),
            tint: tone(if neutral { 200 } else { 100 }, 0.75).opacity(0.35),
        }
    }
}

fn palette(color: TagColor) -> (ColorName, f32) {
    match color {
        TagColor::Gray => (ColorName::Neutral, 1.0),
        TagColor::Brown => (ColorName::Orange, 0.4),
        TagColor::Orange => (ColorName::Orange, 1.0),
        TagColor::Yellow => (ColorName::Amber, 1.0),
        TagColor::Green => (ColorName::Green, 0.8),
        TagColor::Blue => (ColorName::Sky, 0.9),
        TagColor::Purple => (ColorName::Purple, 0.8),
        TagColor::Pink => (ColorName::Pink, 0.8),
        TagColor::Red => (ColorName::Red, 0.85),
    }
}

pub fn format_color(format: VideoFormat) -> TagColor {
    match format {
        VideoFormat::LongForm => TagColor::Gray,
        VideoFormat::Short => TagColor::Purple,
        VideoFormat::Livestream => TagColor::Red,
    }
}

pub fn run_status_color(status: RunStatus) -> TagColor {
    match status {
        RunStatus::Queued | RunStatus::Cancelled => TagColor::Gray,
        RunStatus::Planning | RunStatus::Rendering => TagColor::Blue,
        RunStatus::AwaitingApproval => TagColor::Orange,
        RunStatus::Succeeded => TagColor::Green,
        RunStatus::Failed => TagColor::Red,
    }
}

pub fn upload_status_color(status: &UploadStatus) -> TagColor {
    match status {
        UploadStatus::Pending | UploadStatus::Cancelled => TagColor::Gray,
        UploadStatus::Uploading { .. } | UploadStatus::Processing { .. } => TagColor::Blue,
        UploadStatus::Done { .. } => TagColor::Green,
        UploadStatus::Failed { .. } => TagColor::Red,
    }
}

pub fn youtube_color(state: YoutubeState<'_>, scheduled: bool) -> TagColor {
    match state {
        YoutubeState::Live(_) if scheduled => VideoStatus::Scheduled.color(),
        YoutubeState::Live(link) => match link.privacy {
            Privacy::Public => TagColor::Green,
            Privacy::Unlisted => TagColor::Blue,
            Privacy::Private => TagColor::Gray,
        },
        YoutubeState::Upload(status) => upload_status_color(status),
    }
}

pub fn free_tag_color(tag: &str) -> TagColor {
    let hash = tag
        .to_lowercase()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    TagColor::ALL[(hash % TagColor::ALL.len() as u64) as usize]
}
