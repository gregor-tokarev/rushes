//! Writing a video's YouTube details (title, description, tags) with the agent.

use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use serde::Deserialize;

use crate::agent::{AgentConfig, Invocation, run_agent};
use crate::error::PipelineError;
use crate::event::AgentEvent;

const EDIT_DIR: &str = "edit";
const TRANSCRIPTS_DIR: &str = "transcripts";
const PROJECT_NOTES: &str = "project.md";
const TRANSCRIPT_MAX_CHARS: usize = 150_000;
const SCRIPT_MAX_CHARS: usize = 60_000;
const NOTES_MAX_CHARS: usize = 12_000;

const DETAILS_SCHEMA: &str = r#"{"type":"object","properties":{"title":{"type":"string","maxLength":100},"description":{"type":"string"},"tags":{"type":"array","items":{"type":"string"}}},"required":["title","description","tags"],"additionalProperties":false}"#;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetailsRequest {
    pub video_title: String,
    pub short: bool,
    pub script: String,
    pub transcript: Option<String>,
    pub edit_notes: Option<String>,
    pub current: VideoDetails,
    pub instructions: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct VideoDetails {
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WrittenDetails {
    pub details: VideoDetails,
    pub cost_usd: Option<f64>,
}

pub fn write_details(
    config: &AgentConfig,
    cwd: &Path,
    request: &DetailsRequest,
    on_event: &mut dyn FnMut(&AgentEvent),
    cancel: &AtomicBool,
) -> Result<WrittenDetails, PipelineError> {
    let program = config.resolve_command().ok_or_else(|| PipelineError::AgentNotFound(config.command.clone()))?;
    let invocation = Invocation {
        cwd: cwd.to_owned(),
        prompt: details_prompt(request),
        prompt_on_stdin: true,
        tools: Some(Vec::new()),
        json_schema: Some(DETAILS_SCHEMA.to_owned()),
        one_off: true,
        ..Invocation::default()
    };
    let (status, run) = run_agent(config, &program, &invocation, on_event, cancel)?;
    let failed = |message: String, no_result: bool| PipelineError::AgentFailed {
        message,
        stderr_tail: run.stderr_tail.clone(),
        session_id: None,
        no_result,
    };
    let Some(AgentEvent::Result { is_error, result_text, cost_usd, .. }) = &run.result else {
        return Err(failed(format!("the agent stopped without reporting a result ({status})"), true));
    };
    if *is_error || !status.success() {
        let message = if *is_error && !result_text.trim().is_empty() {
            result_text.clone()
        } else {
            format!("the agent stopped unexpectedly ({status})")
        };
        return Err(failed(message, false));
    }
    let answer =
        if result_text.trim().is_empty() { run.last_text.clone().unwrap_or_default() } else { result_text.clone() };
    let details = parse_details(&answer)
        .ok_or_else(|| failed("the agent’s answer wasn’t a title, description and tags".to_owned(), false))?;
    Ok(WrittenDetails { details, cost_usd: *cost_usd })
}

fn parse_details(answer: &str) -> Option<VideoDetails> {
    let answer = answer.trim();
    if let Ok(details) = serde_json::from_str(answer) {
        return Some(details);
    }
    let start = answer.find('{')?;
    let end = answer.rfind('}')?;
    serde_json::from_str(answer.get(start..=end)?).ok()
}

pub fn read_transcript(footage_dir: &Path) -> Option<String> {
    let text = raw_transcripts(&footage_dir.join(EDIT_DIR).join(TRANSCRIPTS_DIR))?;
    Some(truncate_start(&text, TRANSCRIPT_MAX_CHARS))
}

pub fn has_transcript(footage_dir: &Path) -> bool {
    fs::read_dir(footage_dir.join(EDIT_DIR).join(TRANSCRIPTS_DIR)).is_ok_and(|mut entries| {
        entries.any(|e| {
            e.ok().is_some_and(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                name.ends_with(".json") && !name.ends_with(".rushes.json")
            })
        })
    })
}

fn raw_transcripts(dir: &Path) -> Option<String> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
            name.ends_with(".json") && !name.ends_with(".rushes.json")
        })
        .collect();
    files.sort();
    let sections: Vec<String> = files
        .iter()
        .filter_map(|path| {
            let json: serde_json::Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
            let text = json.get("text")?.as_str()?.trim();
            let take = path.file_stem()?.to_string_lossy();
            (!text.is_empty()).then(|| format!("## {take}\n{text}"))
        })
        .collect();
    (!sections.is_empty()).then(|| sections.join("\n\n"))
}

pub fn read_edit_notes(footage_dir: &Path) -> Option<String> {
    let notes = fs::read_to_string(footage_dir.join(EDIT_DIR).join(PROJECT_NOTES)).ok()?;
    let notes = notes.trim();
    (!notes.is_empty()).then(|| truncate_end(notes, NOTES_MAX_CHARS))
}

fn details_prompt(request: &DetailsRequest) -> String {
    let kind = if request.short { "a YouTube Short" } else { "a long-form YouTube video" };
    let title = request.video_title.trim();
    let about = if title.is_empty() { String::new() } else { format!(" titled “{title}” in the creator’s plan") };
    let mut prompt = format!(
        "Write the YouTube title, description and tags for {kind}{about}.\n\n\
         You run headless inside the Rushes app: answer only with the structured output.\n\n\
         Guidelines:\n\
         - Write in the language the script and transcript are in.\n\
         - Say only what the video says: the script and transcript below are the source.\n\
         - Title: at most 100 characters, best 40 to 70. Specific and worth clicking. No ALL CAPS words except acronyms, no hashtags.\n\
         - Description: start with one or two sentences telling viewers what they get, then a short overview. Plain text, no Markdown, at most 4,000 characters. No chapter timestamps: Rushes adds them.\n\
         - Keep existing chapter lists, links, sponsors and social handles from the current description word for word after your text.\n\
         - Tags: 5 to 15, most specific first, at most 400 characters together. Lowercase unless a name, no # signs.\n\
         - Never use < or >.\n\n"
    );
    let instructions = request.instructions.trim();
    if !instructions.is_empty() {
        prompt.push_str(&format!(
            "The creator’s instructions (take priority):\n<instructions>\n{instructions}\n</instructions>\n\n"
        ));
    }
    let current = &request.current;
    if !current.title.trim().is_empty() || !current.description.trim().is_empty() || !current.tags.is_empty() {
        prompt.push_str(&format!(
            "Current form values:\n<current_title>{}</current_title>\n<current_description>\n{}\n</current_description>\n<current_tags>{}</current_tags>\n\n",
            current.title.trim(),
            current.description.trim(),
            current.tags.join(", "),
        ));
    }
    let script = request.script.trim();
    if script.is_empty() {
        prompt.push_str("There is no script.\n\n");
    } else {
        prompt.push_str(&format!("<script>\n{}\n</script>\n\n", truncate_start(script, SCRIPT_MAX_CHARS)));
    }
    match &request.transcript {
        Some(transcript) => {
            prompt.push_str(&format!("Transcript (what was actually said wins over the script):\n<transcript>\n{}\n</transcript>\n\n", transcript.trim()));
        }
        None => prompt.push_str("The footage hasn’t been transcribed: write from the script.\n\n"),
    }
    if let Some(notes) = &request.edit_notes {
        prompt.push_str(&format!("<edit_notes>\n{}\n</edit_notes>\n", notes.trim()));
    }
    prompt
}

fn truncate_start(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}\n[… the rest is left out]", &text[..cut]),
        None => text.to_owned(),
    }
}

fn truncate_end(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let (cut, _) = text.char_indices().nth(count - max).unwrap_or((0, ' '));
    format!("[… earlier notes are left out]\n{}", &text[cut..])
}
