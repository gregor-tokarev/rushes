//! YouTube thumbnails drawn by Codex (`codex exec`), in a multi-turn chat.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::agent::{AgentConfig, ProcessSpec, run_process};
use crate::error::PipelineError;
use crate::event::{AgentEvent, parse_codex_line};
use crate::exec::{find_executable, run_captured};
use crate::media::probe_media_with;

pub const DEFAULT_CODEX_COMMAND: &str = "codex";
pub const MAX_THUMBNAILS: usize = 4;
pub const DEFAULT_IDEAS: usize = 3;
pub const THUMBNAIL_WIDTH: u32 = 1280;
pub const THUMBNAIL_HEIGHT: u32 = 720;

const DRAFTS_DIR: &str = ".drafts";
const THUMBNAIL_PREFIX: &str = "thumbnail-";
const IMAGE_EXTENSIONS: [&str; 3] = ["jpg", "jpeg", "png"];
const LISTED_THUMBNAILS: usize = 12;
const SESSION_NOT_FOUND: &str = "no rollout found";
const REFERENCE_FRAMES: usize = 3;
const SCRIPT_MAX_CHARS: usize = 6_000;
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThumbnailRequest {
    pub dir: PathBuf,
    pub session_id: Option<String>,
    pub video_title: String,
    pub short: bool,
    pub script: String,
    pub message: String,
    pub frames_from: Option<PathBuf>,
    pub last_drawn: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThumbnailOutcome {
    pub made: Vec<PathBuf>,
    pub reply: String,
    pub problem: Option<String>,
    pub session_id: Option<String>,
}

pub fn generate_thumbnails(
    config: &AgentConfig,
    request: &ThumbnailRequest,
    on_event: &mut dyn FnMut(&AgentEvent),
    cancel: &AtomicBool,
) -> Result<ThumbnailOutcome, PipelineError> {
    let program = config.resolve_command().ok_or_else(|| PipelineError::AgentNotFound(config.command.clone()))?;
    let session_id = request.session_id.as_deref().map(str::trim).filter(|id| !id.is_empty());
    let drafts_dir = request.dir.join(DRAFTS_DIR);
    if drafts_dir.exists() {
        fs::remove_dir_all(&drafts_dir)?;
    }
    fs::create_dir_all(&drafts_dir)?;
    let dir = fs::canonicalize(&request.dir)?;
    let drafts_dir = dir.join(DRAFTS_DIR);
    let path_var = config.env_var("PATH");
    let ffmpeg = find_executable(Path::new("ffmpeg"), path_var.as_deref());
    let ffprobe = find_executable(Path::new("ffprobe"), path_var.as_deref());

    let frames = match (&request.frames_from, &ffmpeg, &ffprobe, session_id) {
        (Some(video), Some(ffmpeg), Some(ffprobe), None) => {
            reference_frames(ffmpeg, ffprobe, video, &drafts_dir, &config.env)
        }
        _ => Vec::new(),
    };
    let drafts: Vec<PathBuf> = (1..=MAX_THUMBNAILS).map(|n| drafts_dir.join(format!("draft-{n}.png"))).collect();
    let prompt = match session_id {
        None => thumbnail_prompt(request, &drafts, !frames.is_empty()),
        Some(_) => follow_up_prompt(request, &list_thumbnails(&dir), &drafts),
    };
    let mut parse = |line: Option<&str>| line.map(parse_codex_line).unwrap_or_default();
    let ran = run_process(
        ProcessSpec {
            program: &program,
            args: codex_args(config, &dir, &frames, session_id),
            cwd: &dir,
            env: &config.env,
            stdin: Some(prompt),
            parse: &mut parse,
        },
        on_event,
        cancel,
    );
    let made = match &ran {
        Ok(_) => drafts.iter().filter_map(|d| keep_draft(d, &dir, ffmpeg.as_deref(), &config.env)).collect(),
        Err(_) => Vec::new(),
    };
    _ = fs::remove_dir_all(&drafts_dir);
    let (status, run) = ran?;

    if let Some(session_id) = session_id
        && run.result.is_none()
        && run.stderr_tail.iter().any(|l| l.contains(SESSION_NOT_FOUND))
    {
        return Err(PipelineError::SessionNotFound(session_id.to_owned()));
    }
    let reply = run.last_text.clone().unwrap_or_default();
    let reported = match &run.result {
        Some(AgentEvent::Result { is_error: true, result_text, .. }) => Some(result_text.clone()),
        Some(_) if !status.success() => Some(format!("Codex stopped unexpectedly ({status})")),
        Some(_) => None,
        None => Some(format!("Codex stopped without finishing ({status})")),
    };
    let session_id = run.session_id.clone().or_else(|| session_id.map(str::to_owned));
    let failure = match &reported {
        Some(message) if made.is_empty() => Some(message.clone()),
        None if made.is_empty() && reply.trim().is_empty() => Some("Codex finished without answering".to_owned()),
        _ => None,
    };
    match failure {
        Some(message) => Err(PipelineError::AgentFailed {
            message,
            stderr_tail: run.stderr_tail,
            session_id,
            no_result: run.result.is_none(),
        }),
        None => Ok(ThumbnailOutcome { made, reply, problem: reported, session_id }),
    }
}

fn codex_args(config: &AgentConfig, cwd: &Path, images: &[PathBuf], resume: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "exec",
        "--json",
        "--skip-git-repo-check",
        "--sandbox=workspace-write",
        "--config=model_reasoning_effort=\"medium\"",
    ]
    .map(OsString::from)
    .to_vec();
    let mut cd = OsString::from("--cd=");
    cd.push(cwd);
    args.push(cd);
    if let Some(model) = &config.model {
        args.push(format!("--model={model}").into());
    }
    for image in images {
        let mut arg = OsString::from("--image=");
        arg.push(image);
        args.push(arg);
    }
    if let Some(session_id) = resume {
        args.extend(["resume", "--", session_id, "-"].map(OsString::from));
    }
    args
}

pub fn list_thumbnails(dir: &Path) -> Vec<PathBuf> {
    let mut numbered: Vec<(u32, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let path = e.ok()?.path();
            Some((thumbnail_number(&path)?, path))
        })
        .collect();
    numbered.sort_by(|a, b| b.cmp(a));
    numbered.into_iter().map(|(_, p)| p).collect()
}

fn thumbnail_number(path: &Path) -> Option<u32> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    IMAGE_EXTENSIONS.contains(&ext.as_str()).then_some(())?;
    path.file_stem()?.to_str()?.strip_prefix(THUMBNAIL_PREFIX)?.parse().ok()
}

fn keep_draft(draft: &Path, dir: &Path, ffmpeg: Option<&Path>, env: &[(String, String)]) -> Option<PathBuf> {
    if fs::metadata(draft).ok().is_none_or(|m| m.len() == 0) {
        return None;
    }
    let next = list_thumbnails(dir).first().and_then(|p| thumbnail_number(p)).unwrap_or(0) + 1;
    let target = dir.join(format!("{THUMBNAIL_PREFIX}{next}.jpg"));
    let scale = format!(
        "scale={THUMBNAIL_WIDTH}:{THUMBNAIL_HEIGHT}:force_original_aspect_ratio=increase,crop={THUMBNAIL_WIDTH}:{THUMBNAIL_HEIGHT}"
    );
    let converted = ffmpeg.is_some_and(|ffmpeg| {
        let args = [
            OsStr::new("-y"),
            OsStr::new("-loglevel"),
            OsStr::new("error"),
            OsStr::new("-i"),
            draft.as_os_str(),
            OsStr::new("-vf"),
            OsStr::new(&scale),
            OsStr::new("-frames:v"),
            OsStr::new("1"),
            OsStr::new("-q:v"),
            OsStr::new("3"),
            target.as_os_str(),
        ];
        run_captured(ffmpeg, args, env, FFMPEG_TIMEOUT).is_some() && target.is_file()
    });
    if converted {
        return Some(target);
    }
    _ = fs::remove_file(&target);
    let ext = draft.extension()?.to_str()?.to_ascii_lowercase();
    IMAGE_EXTENSIONS.contains(&ext.as_str()).then_some(())?;
    let target = target.with_extension(ext);
    fs::rename(draft, &target).ok().map(|_| target)
}

fn reference_frames(
    ffmpeg: &Path,
    ffprobe: &Path,
    video: &Path,
    dir: &Path,
    env: &[(String, String)],
) -> Vec<PathBuf> {
    let Some(duration) = probe_media_with(ffprobe, video).map(|m| m.duration_secs).filter(|s| *s > 0.0) else {
        return Vec::new();
    };
    (1..=REFERENCE_FRAMES)
        .filter_map(|n| {
            let at = format!("{:.2}", duration * n as f64 / (REFERENCE_FRAMES + 1) as f64);
            let frame = dir.join(format!("frame-{n}.jpg"));
            let args = [
                OsStr::new("-y"),
                OsStr::new("-loglevel"),
                OsStr::new("error"),
                OsStr::new("-ss"),
                OsStr::new(&at),
                OsStr::new("-i"),
                video.as_os_str(),
                OsStr::new("-frames:v"),
                OsStr::new("1"),
                OsStr::new("-vf"),
                OsStr::new("scale=1280:-2"),
                OsStr::new("-q:v"),
                OsStr::new("3"),
                frame.as_os_str(),
            ];
            run_captured(ffmpeg, args, env, FFMPEG_TIMEOUT).filter(|_| frame.is_file()).map(|_| frame)
        })
        .collect()
}

fn thumbnail_prompt(request: &ThumbnailRequest, drafts: &[PathBuf], frames: bool) -> String {
    let kind = if request.short { "a YouTube Short" } else { "a YouTube video" };
    let title = request.video_title.trim();
    let about = if title.is_empty() { String::new() } else { format!(" titled “{title}”") };
    let mut prompt = format!(
        "You draw thumbnails for {kind}{about} with your image generation tool, in a chat with its creator inside Rushes.\n\n\
         You run headless: make the most sensible choices yourself.\n\n\
         What makes a thumbnail work:\n\
         - Landscape 16:9, readable at phone size: one clear subject, strong contrast, saturated color.\n\
         - Text optional; if any, at most four bold words in the video's language.\n\
         - No YouTube logos, play buttons, borders, watermarks or made-up UI.\n\
         - When drawing several, make each a different idea.\n"
    );
    if frames {
        prompt.push_str("- Keep the people and setting from the attached video frames recognisable.\n");
    }
    let script = request.script.trim();
    if !script.is_empty() {
        let excerpt = match script.char_indices().nth(SCRIPT_MAX_CHARS) {
            Some((cut, _)) => format!("{}\n[…]", &script[..cut]),
            None => script.to_owned(),
        };
        prompt.push_str(&format!("\n<script>\n{excerpt}\n</script>\n"));
    }
    prompt.push('\n');
    push_message(&mut prompt, &request.message);
    push_drawing_rules(&mut prompt, drafts, true);
    prompt
}

fn follow_up_prompt(request: &ThumbnailRequest, thumbnails: &[PathBuf], drafts: &[PathBuf]) -> String {
    let mut prompt = String::new();
    push_message(&mut prompt, &request.message);
    let mut names: Vec<String> = thumbnails.iter().rev().map(|p| file_name(p)).collect();
    if !names.is_empty() {
        if names.len() > LISTED_THUMBNAILS {
            names = names.split_off(names.len() - LISTED_THUMBNAILS);
            names.insert(0, "…".to_owned());
        }
        prompt.push_str(&format!(
            "\nExisting thumbnails in your working folder: {}. To change one, draw a new version; never overwrite existing files.\n",
            names.join(", "),
        ));
    }
    let last: Vec<String> = request.last_drawn.iter().map(|p| file_name(p)).collect();
    if !last.is_empty() {
        prompt.push_str(&format!("Last turn saved as: {}.\n", last.join(", ")));
    }
    push_drawing_rules(&mut prompt, drafts, false);
    prompt
}

fn push_message(prompt: &mut String, message: &str) {
    match message.trim() {
        "" => prompt.push_str("The creator hasn’t said what they want: draw a few different ideas.\n"),
        message => prompt.push_str(&format!("The creator says:\n<message>\n{message}\n</message>\n")),
    }
}

fn push_drawing_rules(prompt: &mut String, drafts: &[PathBuf], first: bool) {
    let default = if first {
        format!("{DEFAULT_IDEAS} different ideas")
    } else {
        "one picture for each change they ask for".to_owned()
    };
    let paths: Vec<String> = drafts.iter().map(|p| format!("- {}", p.display())).collect();
    prompt.push_str(&format!(
        "\nDraw as many thumbnails as asked, at most {max}; otherwise draw {default}. If only asked a question, answer without drawing.\n\n\
         Save each image in order to:\n{paths}\n\
         Don’t resize or convert them, and don’t write anywhere else. End with a short message: one line per thumbnail or your answer.",
        max = drafts.len(),
        paths = paths.join("\n"),
    ));
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}
