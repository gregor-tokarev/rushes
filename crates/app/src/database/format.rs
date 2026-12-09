//! Text presentation of cell values: script stats, runtimes, dates and numbers.

use chrono::{DateTime, Datelike as _, Local, NaiveDate, Utc};
use rushes_core::{UploadStatus, YoutubeState};

use crate::ui;

const LARGEST_GROUPED_NUMBER: f64 = 1e15;

pub const YOUTUBE_GONE_CHIP: &str = "Not on YouTube";
pub const YOUTUBE_GONE_DETAIL: &str = "YouTube no longer has this video. It may have been deleted in YouTube Studio.";

pub fn script_summary(words: usize, seconds: u32) -> Option<String> {
    (words > 0).then(|| {
        let unit = if words == 1 { "word" } else { "words" };
        format!("{} · {} {unit}", runtime(seconds), group_thousands(words as u64))
    })
}

pub fn runtime(seconds: u32) -> String {
    let (h, m, s) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

pub fn group_thousands(value: u64) -> String {
    ui::group_thousands(&value.to_string())
}

pub fn number(value: f64) -> String {
    if !value.is_finite() || value.abs() >= LARGEST_GROUPED_NUMBER {
        return value.to_string();
    }
    let rounded = (value * 100.0).round() / 100.0;
    let sign = if rounded < 0.0 { "-" } else { "" };
    let mag = rounded.abs();
    let whole = group_thousands(mag.trunc() as u64);
    let cents = (mag.fract() * 100.0).round() as u64;
    match cents {
        0 => format!("{sign}{whole}"),
        c if c % 10 == 0 => format!("{sign}{whole}.{}", c / 10),
        c => format!("{sign}{whole}.{c:02}"),
    }
}

pub fn not_a_number(text: &str, property: &str) -> String {
    format!("“{text}” isn’t a number, so {property} wasn’t changed.")
}

pub fn date(date: NaiveDate, today: NaiveDate) -> String {
    match (date - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        _ if date.year() == today.year() => date.format("%b %-d").to_string(),
        _ => date.format("%b %-d, %Y").to_string(),
    }
}

pub fn local_day(at: DateTime<Utc>) -> NaiveDate {
    at.with_timezone(&Local).date_naive()
}

pub fn is_scheduled(publish_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    publish_at.is_some_and(|at| at > now)
}

pub fn youtube(state: YoutubeState<'_>, scheduled: bool) -> String {
    match state {
        YoutubeState::Live(_) if scheduled => "Scheduled".into(),
        YoutubeState::Live(link) => link.privacy.label().into(),
        YoutubeState::Upload(status) => upload(status),
    }
}

pub fn upload(status: &UploadStatus) -> String {
    match status {
        UploadStatus::Uploading { sent, total } if *total > 0 => {
            format!("{} {}%", status.label(), sent.saturating_mul(100) / total)
        }
        status => status.label().to_string(),
    }
}
