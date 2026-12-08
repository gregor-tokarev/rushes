//! Readiness checks for everything a pipeline needs on this machine.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::agent::{AgentConfig, AgentKind};
use crate::exec::{find_executable, run_captured, run_captured_checked, run_captured_combined};

const VERSION_TIMEOUT: Duration = Duration::from_secs(15);
const ELEVENLABS_KEY: &str = "ELEVENLABS_API_KEY";
const CLAUDE_CODE: &str = "Claude Code";
const ANTIGRAVITY_CLI: &str = "Antigravity CLI";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub ok: bool,
    pub detail: String,
}

impl Check {
    fn pass(detail: impl Into<String>) -> Self {
        Self { ok: true, detail: detail.into() }
    }

    fn fail(detail: impl Into<String>) -> Self {
        Self { ok: false, detail: detail.into() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doctor {
    pub agent: Check,
    pub ffmpeg: Check,
    pub ffprobe: Check,
    pub elevenlabs: Check,
}

impl Doctor {
    pub fn ready(&self) -> bool {
        self.agent.ok && self.ffmpeg.ok && self.ffprobe.ok && self.elevenlabs.ok
    }
}

pub fn doctor_rushes(config: &AgentConfig) -> Doctor {
    let path_var = config.env_var("PATH");
    let find = |name: &str| find_executable(Path::new(name), path_var.as_deref());
    let key = config.env_var(ELEVENLABS_KEY).is_some_and(|k| !k.to_string_lossy().trim().is_empty());
    Doctor {
        agent: check_agent(config),
        ffmpeg: check_ffmpeg_tool(find("ffmpeg"), "ffmpeg"),
        ffprobe: check_ffmpeg_tool(find("ffprobe"), "ffprobe"),
        elevenlabs: if key { Check::pass("ElevenLabs API key is set") } else { Check::fail("no ElevenLabs API key") },
    }
}

fn check_agent(config: &AgentConfig) -> Check {
    let Some(program) = config.resolve_command() else {
        return Check::fail(format!("{} not found", config.command.display()));
    };
    let output = match run_captured_checked(&program, ["--version"], &config.env, VERSION_TIMEOUT) {
        Ok(output) => output,
        Err(reason) => return Check::fail(format!("{} does not run: --version failed ({reason})", program.display())),
    };
    let version = first_line(&output);
    let name = match config.kind {
        AgentKind::Claude => CLAUDE_CODE,
        AgentKind::Codex => "Codex",
        AgentKind::Antigravity => ANTIGRAVITY_CLI,
    };
    let matches = match config.kind {
        AgentKind::Claude => version.contains(CLAUDE_CODE),
        AgentKind::Codex => version.starts_with("codex-cli "),
        AgentKind::Antigravity => match check_antigravity_cli(&program, version, &config.env) {
            Ok(matched) => matched,
            Err(reason) => return Check::fail(format!("{} does not run: --help failed ({reason})", program.display())),
        },
    };
    if !matches {
        return Check::fail(format!("{} is not {name}: --version printed “{version}”", program.display()));
    }
    match version.split_whitespace().find(|w| w.starts_with(|c: char| c.is_ascii_digit())) {
        Some(number) => Check::pass(format!("{name} {number} · {}", program.display())),
        None => Check::pass(format!("{name} · {}", program.display())),
    }
}

fn check_antigravity_cli(program: &Path, version: &str, env: &[(String, String)]) -> Result<bool, String> {
    if version.contains(ANTIGRAVITY_CLI) || version.starts_with("agy ") {
        return Ok(true);
    }
    let mut help_env = vec![("NO_BROWSER".to_owned(), "1".to_owned())];
    help_env.extend(env.iter().cloned());
    let help = run_captured_combined(program, ["--help"], &help_env, VERSION_TIMEOUT)?;
    Ok(help.contains(ANTIGRAVITY_CLI)
        || help.contains("Usage of agy:")
        || (help.contains("--input-format") && help.contains("--conversation")))
}

fn check_ffmpeg_tool(program: Option<PathBuf>, name: &str) -> Check {
    let Some(program) = program else {
        return Check::fail(format!("{name} not found on PATH"));
    };
    match run_captured(&program, ["-version"], &[], VERSION_TIMEOUT) {
        Some(output) => {
            let version = first_line(&output)
                .split_whitespace()
                .skip_while(|w| *w != "version")
                .nth(1)
                .map(|v| v.split_once('-').map_or(v, |(r, _)| r));
            match version {
                Some(version) => Check::pass(format!("{name} {version} · {}", program.display())),
                None => Check::pass(program.display().to_string()),
            }
        }
        None => Check::fail(format!("{} does not run: -version failed", program.display())),
    }
}

fn first_line(text: &str) -> &str {
    text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default()
}
