//! Pipeline phases: what to ask the agent, and what came out of it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

use crate::agent::{AgentConfig, Invocation, run_agent};
use crate::error::PipelineError;
use crate::event::AgentEvent;

const EDIT_DIR: &str = "edit";
const FINAL_CUT: &str = "final.mp4";
const CUTS_DIR: &str = "cuts";
const LEFTOVERS_DIR: &str = "leftovers";
const TOOL_TIMEOUT_MS: &str = "3600000";
const RUSHES_BUILTIN_TOOLS: [&str; 9] =
    ["Bash", "Read", "Write", "Edit", "Glob", "Grep", "TodoWrite", "WebFetch", "WebSearch"];
const HEADLESS_NOTE: &str = "You are running headless inside the Rushes app: nobody can \
answer questions mid-run. Where something is ambiguous, make the most sensible choice and \
say which choice you made.\n\n";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Plan { brief: String },
    Approve { notes: Option<String> },
    Feedback { message: String },
    Auto { brief: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolServer {
    pub program: PathBuf,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunContext {
    pub footage_dir: PathBuf,
    pub tools: ToolServer,
    pub session_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PhaseOutcome {
    pub session_id: Option<String>,
    pub summary_text: String,
    pub cost_usd: Option<f64>,
    pub is_error: bool,
    pub final_cut: Option<PathBuf>,
    pub rendered: bool,
}

pub fn run_phase(
    config: &AgentConfig,
    ctx: &RunContext,
    phase: Phase,
    on_event: &mut dyn FnMut(&AgentEvent),
    cancel: &AtomicBool,
) -> Result<PhaseOutcome, PipelineError> {
    if !ctx.footage_dir.is_dir() {
        return Err(PipelineError::FootageNotFound(ctx.footage_dir.clone()));
    }
    let program = config.resolve_command().ok_or_else(|| PipelineError::AgentNotFound(config.command.clone()))?;
    let resume = ctx.session_id.clone().filter(|id| !id.trim().is_empty());

    let edit_dir = ctx.footage_dir.join(EDIT_DIR);
    let final_cut = edit_dir.join(FINAL_CUT);
    let before = file_stamp(&final_cut);

    let footage_dir = std::path::absolute(&ctx.footage_dir)?;
    let mut args = ctx.tools.args.clone();
    args.extend(["--footage".to_owned(), footage_dir.to_string_lossy().into_owned()]);
    let server = serde_json::json!({"type": "stdio", "command": ctx.tools.program, "args": args});
    let mcp_config = serde_json::json!({"mcpServers": {rushes_edit::SERVER_NAME: server}}).to_string();
    let builtin: Vec<String> = RUSHES_BUILTIN_TOOLS.map(str::to_owned).to_vec();
    let mut allowed = vec![format!("mcp__{}", rushes_edit::SERVER_NAME)];
    allowed.extend(builtin.iter().cloned());
    let invocation = Invocation {
        cwd: ctx.footage_dir.clone(),
        prompt: build_prompt(&phase),
        resume: resume.clone(),
        mcp_config: Some(mcp_config),
        tools: Some(builtin),
        allowed_tools: allowed,
        system_prompt: Some(rushes_edit::INSTRUCTIONS.to_owned()),
        env: vec![("MCP_TOOL_TIMEOUT".to_owned(), TOOL_TIMEOUT_MS.to_owned())],
        ..Invocation::default()
    };
    let (status, run) = run_agent(config, &program, &invocation, on_event, cancel)?;

    let session_id = run.session_id.or(resume);
    let failed = |message: String, no_result: bool| PipelineError::AgentFailed {
        message,
        stderr_tail: run.stderr_tail.clone(),
        session_id: session_id.clone(),
        no_result,
    };
    let Some(AgentEvent::Result { is_error, result_text, cost_usd, .. }) = run.result else {
        return Err(failed(format!("the agent stopped without reporting a result ({status})"), true));
    };
    if !status.success() {
        let message = if is_error && !result_text.is_empty() {
            result_text
        } else {
            format!("the agent stopped unexpectedly ({status})")
        };
        return Err(failed(message, false));
    }

    let summary_text = if result_text.trim().is_empty() { run.last_text.unwrap_or_default() } else { result_text };
    let after = file_stamp(&final_cut);
    Ok(PhaseOutcome {
        session_id,
        summary_text,
        cost_usd,
        is_error,
        rendered: after.is_some() && after != before,
        final_cut: final_cut.is_file().then_some(final_cut),
    })
}

pub fn keep_final_cut(footage_dir: &Path) -> io::Result<PathBuf> {
    move_final_cut(footage_dir, CUTS_DIR)
}

pub fn set_aside_final_cut(footage_dir: &Path) -> io::Result<PathBuf> {
    move_final_cut(footage_dir, LEFTOVERS_DIR)
}

fn move_final_cut(footage_dir: &Path, dir_name: &str) -> io::Result<PathBuf> {
    let edit_dir = footage_dir.join(EDIT_DIR);
    let dir = edit_dir.join(dir_name);
    fs::create_dir_all(&dir)?;
    let next = cut_numbers(&dir).max().unwrap_or(0) + 1;
    let dest = (next..).map(|n| dir.join(format!("final-{n}.mp4"))).find(|p| !p.exists()).unwrap_or_default();
    fs::rename(edit_dir.join(FINAL_CUT), &dest)?;
    Ok(dest)
}

pub fn kept_cuts(footage_dir: &Path) -> Vec<PathBuf> {
    let cuts_dir = footage_dir.join(EDIT_DIR).join(CUTS_DIR);
    let mut numbers: Vec<u32> = cut_numbers(&cuts_dir).collect();
    numbers.sort_unstable_by(|a, b| b.cmp(a));
    numbers.into_iter().map(|n| cuts_dir.join(format!("final-{n}.mp4"))).filter(|p| p.is_file()).collect()
}

fn cut_numbers(dir: &Path) -> impl Iterator<Item = u32> {
    fs::read_dir(dir).into_iter().flatten().filter_map(|entry| {
        let name = entry.ok()?.file_name().into_string().ok()?;
        name.strip_prefix("final-")?.strip_suffix(".mp4")?.parse().ok()
    })
}

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn build_prompt(phase: &Phase) -> String {
    let intro = "Edit the raw footage in the current directory with the rushes tools, as your \
         instructions describe. Call inventory first; if there is nothing to edit, say so and stop. \
         The tools write every output to ./edit/. Never modify the source files.\n\n";
    let brief_section = |brief: &str| match brief.trim() {
        "" => "The creator gave no brief: infer the kind of video from the footage.\n\n".to_owned(),
        brief => format!("The creator's brief:\n\n{brief}\n\n"),
    };
    match phase {
        Phase::Plan { brief } => format!(
            "Rushes edit request (planning phase).\n\n\
             {intro}{brief}\
             This phase is planning only:\n\
             1. inventory, transcribe and read every transcript; check silences and look at what matters.\n\
             2. Set the cut with plan_cut and fix warnings that matter. The plan is kept for the render phase.\n\
             3. Write the strategy in plain English, 4-8 sentences: structure, which takes, what is cut and why, \
             estimated length. Append it to ./edit/project.md as a new session.\n\
             4. Then STOP. Do not render anything. The creator reviews the strategy in Rushes.\n\n\
             {HEADLESS_NOTE}\
             End with the strategy only: your final message must be the strategy in Markdown, without preamble.",
            brief = brief_section(brief),
        ),
        Phase::Approve { notes } => format!(
            "Rushes edit: strategy approved (render phase).\n\n\
             The creator approved the edit strategy you proposed (in ./edit/project.md).{notes}\n\n\
             Continue with the rushes tools:\n\
             1. If the notes ask for changes, plan the cut again.\n\
             2. Render a preview, read its checks, look at joins that could go wrong, fix and render again where needed.\n\
             3. Render final (./edit/final.mp4) and append this session to ./edit/project.md.\n\n\
             {HEADLESS_NOTE}\
             Reply with a short summary of what was produced: final length, structure and notable decisions.",
            notes = match notes.as_deref().map(str::trim) {
                Some(notes) if !notes.is_empty() => format!(" Their notes, to take into account:\n\n{notes}"),
                _ => String::new(),
            },
        ),
        Phase::Feedback { message } => format!(
            "Rushes edit: feedback from the creator (revision phase).\n\n\
             The creator asks for these changes:\n\n\
             {message}\n\n\
             Continue with the rushes tools; previous decisions are in ./edit/project.md:\n\
             1. Apply the feedback: plan the cut again.\n\
             2. Render a preview, check it and fix, then render final (./edit/final.mp4).\n\
             3. Append the decisions to ./edit/project.md.\n\n\
             {HEADLESS_NOTE}\
             Reply with a short summary of what changed.",
            message = message.trim(),
        ),
        Phase::Auto { brief } => format!(
            "Rushes edit request (single pass, pre-approved).\n\n\
             {intro}{brief}\
             The creator pre-approved this edit, so do not stop to confirm the strategy:\n\
             1. inventory, transcribe and read every transcript; check silences and look at what matters.\n\
             2. Set the cut with plan_cut and fix warnings that matter.\n\
             3. Render a preview, read its checks, look at joins that could go wrong, fix.\n\
             4. Render final (./edit/final.mp4) and append the session to ./edit/project.md.\n\n\
             {HEADLESS_NOTE}\
             Reply with a short summary: the strategy you chose and what was produced.",
            brief = brief_section(brief),
        ),
    }
}
