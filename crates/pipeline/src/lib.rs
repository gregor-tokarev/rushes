//! AI video-editing pipelines for Rushes.

mod agent;
mod antigravity;
mod codex;
mod details;
mod doctor;
mod error;
mod event;
mod exec;
mod media;
mod pipeline;
mod thumbnails;

pub use agent::{AgentConfig, AgentKind, DEFAULT_COMMAND, KILL_GRACE};
pub use antigravity::{
    AntigravityModel, DEFAULT_ANTIGRAVITY_COMMAND, antigravity_models, restore_leftover_antigravity_workspace,
};
pub use codex::{CodexModel, codex_models};
pub use details::{
    DetailsRequest, VideoDetails, WrittenDetails, has_transcript, read_edit_notes, read_transcript, write_details,
};
pub use doctor::{Check, Doctor, doctor_rushes};
pub use error::PipelineError;
pub use event::{AgentEvent, RUSHES_TOOL_PREFIX};
pub use media::{FOOTAGE_EXTENSIONS, MediaInfo, probe_media};
pub use pipeline::{Phase, PhaseOutcome, RunContext, ToolServer, keep_final_cut, kept_cuts, run_phase, set_aside_final_cut};
pub use thumbnails::{
    DEFAULT_CODEX_COMMAND, DEFAULT_IDEAS, MAX_THUMBNAILS, THUMBNAIL_HEIGHT, THUMBNAIL_WIDTH, ThumbnailOutcome,
    ThumbnailRequest, generate_thumbnails, list_thumbnails,
};
