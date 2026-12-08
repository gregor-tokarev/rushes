use std::io;
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error("agent command `{}` not found", .0.display())]
    AgentNotFound(PathBuf),
    #[error("footage folder {} does not exist", .0.display())]
    FootageNotFound(PathBuf),
    #[error("failed to start `{}`: {source}", .command.display())]
    Spawn {
        command: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cancelled")]
    Cancelled,
    #[error("no session {0} to resume")]
    SessionNotFound(String),
    #[error("agent failed: {message}")]
    AgentFailed {
        message: String,
        stderr_tail: Vec<String>,
        session_id: Option<String>,
        no_result: bool,
    },
    #[error(transparent)]
    Io(#[from] io::Error),
}
