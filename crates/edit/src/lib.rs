//! Rushes' built-in AI editing tools, served to the coding agent over MCP.

mod activity;
mod audio;
mod check;
mod error;
mod import;
mod look;
pub mod mcp;
mod plan;
pub mod probe;
mod project;
mod rational;
mod render;
mod session;
mod subtitles;
mod tool;
pub mod tools;
mod transcribe;
mod transcript;

pub use error::{EditError, Result};
pub use project::FOOTAGE_EXTENSIONS;
pub use tool::{find as find_tool, find_in as find_tool_in};

pub const INSTRUCTIONS: &str = include_str!("instructions.md");
pub const SERVER_NAME: &str = "rushes";
pub const TOOL_NAMES: [&str; 10] = [
    "inventory",
    "add_footage",
    "transcribe",
    "read_transcript",
    "phrase_words",
    "silences",
    "look",
    "plan_cut",
    "render",
    "check",
];
