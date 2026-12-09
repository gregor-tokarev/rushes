//! AI edit pipelines: headless coding agents editing footage with Rushes' built-in tools.

mod brief;
mod doctor;
mod footage;
mod panel;
mod pipelines_page;
mod run_view;
mod service;
mod settings;
mod timeline;

pub use doctor::DoctorChecklist;
pub use panel::AiEditPanel;
pub use pipelines_page::PipelinesPage;
pub use service::{INTERRUPTED, LivePhase, PipelineService, RENDERED_WITH_ERROR, RunError, Setback, split_failure};
pub(crate) use service::{agent_config, command_path};
pub use settings::AiSettings;

use std::time::Duration;

use gpui_kit::App;
use rushes_core::VideoId;
use rushes_pipeline::MediaInfo;

use crate::ui::format_duration;

/// CLI subcommand that serves Rushes' editing tools over MCP stdio.
pub const EDIT_TOOLS_COMMAND: &str = "edit-tools";

pub fn delete_run_notice(video_ids: &[VideoId], cx: &App) -> Option<&'static str> {
    let service = PipelineService::try_global(cx)?;
    let running = video_ids.iter().any(|id| service.read(cx).live_run_of(*id).is_some());
    running.then_some(if video_ids.len() == 1 {
        "Its AI edit is running right now: deleting it stops the agent mid-edit."
    } else {
        "Some of them have an AI edit running right now: deleting them stops those edits mid-way."
    })
}

pub(crate) fn format_elapsed(duration: Duration) -> String {
    let secs = duration.as_secs();
    match (secs / 3600, secs / 60 % 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s:02}s"),
        (h, m, _) => format!("{h}h {m:02}m"),
    }
}

pub(crate) fn format_cost(usd: f64) -> String {
    if usd > 0.0 && usd < 0.005 { "<$0.01".to_owned() } else { format!("${usd:.2}") }
}

pub(crate) fn format_media_info(info: &MediaInfo) -> String {
    let duration = format_duration(info.duration_secs);
    match (info.width, info.height) {
        (Some(w), Some(h)) if info.has_audio => format!("{duration} · {w}×{h}"),
        (Some(w), Some(h)) => format!("{duration} · {w}×{h} · no audio"),
        _ => format!("{duration} · audio"),
    }
}
