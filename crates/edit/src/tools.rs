//! The editing tools exposed over MCP.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::check;
use crate::error::{EditError, Result};
use crate::import;
use crate::look;
use crate::plan::{self, CutPlan, ResolvedCut, clock};
use crate::project::Project;
use crate::render::{self, GRADES, Quality, RenderOptions};
use crate::session::Session;
use crate::subtitles::Style;
use crate::transcribe::{self, Options};
use crate::transcript::TakeView;

const PAGE: usize = 250;
const NOTE_PAUSE: f64 = 3.0;

pub enum Content {
    Text(String),
    Png(Vec<u8>),
}

pub struct ToolResult {
    pub content: Vec<Content>,
    pub is_error: bool,
}

impl ToolResult {
    fn text(text: impl Into<String>) -> Self {
        Self { content: vec![Content::Text(text.into())], is_error: false }
    }

    fn error(text: impl Into<String>) -> Self {
        Self { content: vec![Content::Text(text.into())], is_error: true }
    }

    pub fn to_json(&self) -> Value {
        let content: Vec<Value> = self
            .content
            .iter()
            .map(|item| match item {
                Content::Text(text) => json!({"type": "text", "text": text}),
                Content::Png(bytes) => json!({
                    "type": "image",
                    "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                    "mimeType": "image/png",
                }),
            })
            .collect();
        json!({"content": content, "isError": self.is_error})
    }
}

pub struct Tools {
    footage_dir: PathBuf,
    session: Option<Session>,
}

impl Tools {
    pub fn new(footage_dir: &Path) -> Self {
        Self { footage_dir: footage_dir.to_owned(), session: None }
    }

    fn session(&mut self) -> Result<&mut Session> {
        if self.session.is_none() {
            self.session = Some(Session::new(Project::open(&self.footage_dir)?));
        }
        Ok(self.session.as_mut().expect("opened"))
    }

    pub fn call(&mut self, name: &str, arguments: Value, progress: &(dyn Fn(&str) + Sync)) -> ToolResult {
        let result = match name {
            "inventory" => self.inventory(),
            "add_footage" => self.add_footage(arguments),
            "transcribe" => self.transcribe(arguments, progress),
            "read_transcript" => self.read_transcript(arguments),
            "phrase_words" => self.phrase_words(arguments),
            "silences" => self.silences(arguments),
            "look" => return self.look(arguments).unwrap_or_else(|e| ToolResult::error(e.to_string())),
            "plan_cut" => self.plan_cut(arguments),
            "render" => self.render(arguments, progress),
            "check" => self.check(arguments),
            _ => Err(EditError::invalid(format!("unknown tool {name}"))),
        };
        match result {
            Ok(text) => ToolResult::text(text),
            Err(error) => ToolResult::error(error.to_string()),
        }
    }

    fn inventory(&mut self) -> Result<String> {
        self.session = None;
        let session = self.session()?;
        let project = &session.project;
        let mut out = format!("Footage folder: {}\nTakes:\n", project.footage_dir.display());
        for take in &project.takes {
            let media = &take.media;
            if let Some(video) = media.video.as_ref().filter(|v| v.still) {
                let _ = writeln!(out, "- {}: {} (image, {}x{})", take.id, take.file, video.width, video.height);
                continue;
            }
            let mut facts = vec![clock(media.duration)];
            match &media.video {
                Some(video) => {
                    facts.push(format!("{}x{}", video.width, video.height));
                    facts.push(format!(
                        "{} fps{}",
                        render::fps_label(video.rate.standard()),
                        if video.variable_rate() { " (variable)" } else { "" }
                    ));
                    if video.hdr {
                        facts.push("HDR".into());
                    }
                }
                None => facts.push("audio only".into()),
            }
            match media.audio.len() {
                0 => facts.push("no audio".into()),
                1 => {}
                n => facts.push(format!("{n} audio tracks")),
            }
            let transcribed = if !take.has_sound() {
                "nothing to transcribe"
            } else if transcribe::cached(project, take)?.is_some() {
                "transcribed"
            } else {
                "not transcribed"
            };
            let _ = writeln!(out, "- {}: {} ({}) — {transcribed}", take.id, take.file, facts.join(", "));
        }
        let edit = project.edit_dir();
        let existing: Vec<&str> = ["project.md", "cut.json", "preview.mp4", "final.mp4"]
            .into_iter()
            .filter(|name| edit.join(name).is_file())
            .collect();
        if !existing.is_empty() {
            let _ = writeln!(out, "In edit/: {}", existing.join(", "));
        }
        Ok(out)
    }

    fn add_footage(&mut self, arguments: Value) -> Result<String> {
        #[derive(Deserialize)]
        struct Args {
            path: String,
            name: Option<String>,
        }
        let args: Args = parse_args(arguments)?;
        let footage_dir = std::path::absolute(&self.footage_dir)?;
        self.session = None;
        self.session()?;
        let path = Path::new(args.path.trim());
        let path = if path.is_absolute() { path.to_owned() } else { footage_dir.join(path) };
        let file = import::copy_in(&footage_dir, &path, args.name.as_deref())?;
        self.session = None;
        let session = self.session()?;
        let take = session.project.takes.iter().find(|t| t.file == file).ok_or_else(|| {
            EditError::invalid(format!("{file} is in the footage folder but could not be read as a take"))
        })?;
        Ok(format!(
            "Added take {}: {} ({}).\n",
            take.id,
            take.file,
            match &take.media.video {
                Some(v) if v.still => format!("image, {}x{}", v.width, v.height),
                Some(v) => format!("{}, {}x{}", clock(take.media.duration), v.width, v.height),
                None => format!("{}, audio only", clock(take.media.duration)),
            }
        ))
    }

    fn transcribe(&mut self, arguments: Value, progress: &(dyn Fn(&str) + Sync)) -> Result<String> {
        #[derive(Deserialize)]
        struct Args {
            language: Option<String>,
            speakers: Option<u32>,
            takes: Option<Vec<String>>,
        }
        let args: Args = parse_args(arguments)?;
        let session = self.session()?;
        if let Some(takes) = &args.takes {
            for take in takes {
                session.take(take)?;
            }
        }
        let options = Options { language: args.language, num_speakers: args.speakers };
        let report = transcribe::transcribe_all(&session.project, args.takes.as_deref(), &options, progress);
        session.reset_views();
        let mut out = String::new();
        let mut failed = 0;
        for (take, result) in report {
            match result {
                Ok(fresh) => {
                    let view = session.load_view(&take)?;
                    let words = view.transcript.speech().count();
                    let _ = writeln!(
                        out,
                        "{take}: {} ({words} words, {} phrases, language {})",
                        if fresh { "transcribed" } else { "already transcribed" },
                        view.phrases.len(),
                        view.transcript.language.as_deref().unwrap_or("unknown")
                    );
                }
                Err(error) => {
                    failed += 1;
                    let _ = writeln!(out, "{take}: failed: {error}");
                }
            }
        }
        for take in session.project.takes.iter().filter(|t| !t.has_sound()) {
            let what = if take.still() { "an image" } else { "no sound" };
            let _ = writeln!(out, "{}: {what}, nothing to transcribe", take.id);
        }
        if failed > 0 {
            return Err(EditError::Transcription(out));
        }
        Ok(out)
    }

    fn read_transcript(&mut self, arguments: Value) -> Result<String> {
        #[derive(Deserialize)]
        struct Args {
            take: Option<String>,
            from: Option<String>,
            count: Option<usize>,
        }
        let args: Args = parse_args(arguments)?;
        let session = self.session()?;
        let take = match (&args.take, &args.from) {
            (Some(take), _) => session.take(take)?.id.clone(),
            (None, Some(from)) => {
                from.chars().take_while(char::is_ascii_alphabetic).collect::<String>().to_ascii_uppercase()
            }
            (None, None) => first_with_sound(session)?,
        };
        let take = session.take(&take)?.clone();
        session.load_view(&take.id)?;
        if take.media.video.is_some() {
            session.load_activity(&take.id)?;
        }
        let view = session.view(&take.id).expect("loaded");
        let first = match &args.from {
            Some(from) => view.phrase_index(from)?,
            None => 0,
        };
        let count = args.count.unwrap_or(PAGE).clamp(1, 600);
        let last = (first + count).min(view.phrases.len());
        let mut out = String::new();
        if first == 0 {
            let words = view.transcript.speech().count();
            let fillers = view.transcript.words.iter().filter(|w| w.is_filler()).count();
            let _ = writeln!(
                out,
                "Take {} — {} ({}), {} words, {} fillers, {} phrases, language {}.",
                take.id,
                take.file,
                clock(take.media.duration),
                words,
                fillers,
                view.phrases.len(),
                view.transcript.language.as_deref().unwrap_or("unknown")
            );
            out.push_str("id  start-end (s)  +pause [sound tags] (picture)  words  {hints}\n");
        }
        for index in first..last {
            let note = pause_note(session, view, index);
            out.push_str(&view.line(index, note.as_deref()));
            out.push('\n');
        }
        if last < view.phrases.len() {
            let _ = writeln!(out, "… {} more phrases: read_transcript from={}", view.phrases.len() - last, view.phrases[last].id);
        }
        Ok(out)
    }

    fn phrase_words(&mut self, arguments: Value) -> Result<String> {
        #[derive(Deserialize)]
        struct Args {
            phrases: Vec<String>,
        }
        let args: Args = parse_args(arguments)?;
        let session = self.session()?;
        let mut out = String::new();
        for id in args.phrases.iter().take(20) {
            let take: String = id.chars().take_while(char::is_ascii_alphabetic).collect();
            let view = session.load_view(&take)?;
            let index = view.phrase_index(id)?;
            out.push_str(&view.word_lines(index));
        }
        Ok(out)
    }

    fn silences(&mut self, arguments: Value) -> Result<String> {
        #[derive(Deserialize)]
        struct Args {
            take: Option<String>,
            min_seconds: Option<f64>,
        }
        let args: Args = parse_args(arguments)?;
        let min = args.min_seconds.unwrap_or(NOTE_PAUSE).max(0.5);
        let session = self.session()?;
        let takes: Vec<String> = match &args.take {
            Some(take) => vec![session.take(take)?.id.clone()],
            None => session.project.takes.iter().filter(|t| t.has_sound()).map(|t| t.id.clone()).collect(),
        };
        let mut out = String::new();
        for take in takes {
            let duration = session.take(&take)?.media.duration;
            let has_video = session.take(&take)?.media.video.is_some();
            session.load_view(&take)?;
            if has_video {
                session.load_activity(&take)?;
            }
            let view = session.view(&take).expect("loaded");
            let mut gaps: Vec<(f64, f64, String, String)> = Vec::new();
            let mut previous_end = 0.0;
            let mut previous_id = "start".to_owned();
            for phrase in &view.phrases {
                gaps.push((previous_end, phrase.start, previous_id.clone(), phrase.id.clone()));
                previous_end = phrase.end;
                previous_id = phrase.id.clone();
            }
            gaps.push((previous_end, duration, previous_id, "end".to_owned()));
            let _ = writeln!(out, "Take {take}: pauses of {min:.1} s or more");
            let mut listed = 0;
            for (start, end, before, after) in gaps.into_iter().filter(|(s, e, _, _)| e - s >= min) {
                listed += 1;
                let picture = session
                    .activity(&take)
                    .map(|a| a.summary(start, end).label())
                    .unwrap_or_else(|| "no picture".into());
                let _ = writeln!(out, "- {start:.2}-{end:.2} ({:.1} s) after {before}, before {after}: {picture}", end - start);
            }
            if listed == 0 {
                out.push_str("- none\n");
            }
        }
        Ok(out)
    }

    fn look(&mut self, arguments: Value) -> Result<ToolResult> {
        #[derive(Deserialize)]
        struct Args {
            take: Option<String>,
            output: Option<String>,
            start: f64,
            end: f64,
            frames: Option<usize>,
        }
        let args: Args = parse_args(arguments)?;
        let session = self.session()?;
        let (file, has_audio, what) = match (&args.output, &args.take) {
            (Some(output), _) => {
                let quality = quality(output)?;
                let file = session.project.edit_dir().join(quality.file_name());
                if !file.is_file() {
                    return Err(EditError::invalid(format!("{} is not rendered yet", quality.file_name())));
                }
                (file, true, quality.file_name().to_owned())
            }
            (None, take) => {
                let take = match take {
                    Some(take) => session.take(take)?,
                    None => &session.project.takes[0],
                };
                if take.media.video.is_none() {
                    return Err(EditError::invalid(format!("take {} has no picture", take.id)));
                }
                if take.still() {
                    let png = look::image(&take.path)?;
                    let text = format!("take {} ({}), an image:", take.id, take.file);
                    return Ok(ToolResult { content: vec![Content::Text(text), Content::Png(png)], is_error: false });
                }
                (take.path.clone(), !take.media.audio.is_empty(), format!("take {}", take.id))
            }
        };
        let sheet = look::sheet(&file, args.start, args.end, args.frames.unwrap_or(8), has_audio)?;
        let times: Vec<String> = sheet.times.iter().map(|t| format!("{t:.2}")).collect();
        let text = format!("{what}, {:.2}-{:.2} s: frames at {}.", args.start, args.end, times.join(", "));
        Ok(ToolResult { content: vec![Content::Text(text), Content::Png(sheet.png)], is_error: false })
    }

    fn plan_cut(&mut self, arguments: Value) -> Result<String> {
        let plan: CutPlan =
            serde_json::from_value(arguments).map_err(|e| EditError::invalid(format!("plan: {e}")))?;
        let session = self.session()?;
        let cut = plan::resolve(session, &plan)?;
        let footage: f64 = session.project.takes.iter().map(|t| t.media.duration).sum();
        let receipt = cut.receipt(footage);
        transcribe::write_atomic(&session.project.edit_path("cut.json")?, &serde_json::to_vec_pretty(&cut)?)?;
        Ok(format!("{receipt}Saved to edit/cut.json. Next: render a preview and check it.\n"))
    }

    fn current_cut(&mut self) -> Result<ResolvedCut> {
        let session = self.session()?;
        let path = session.project.edit_dir().join("cut.json");
        if !path.is_file() {
            return Err(EditError::invalid("no cut planned yet: call plan_cut first"));
        }
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    }

    fn render(&mut self, arguments: Value, progress: &(dyn Fn(&str) + Sync)) -> Result<String> {
        #[derive(Deserialize)]
        struct Args {
            quality: String,
            #[serde(default)]
            burn_subtitles: bool,
            subtitle_style: Option<String>,
            grade: Option<String>,
            clean_voice: Option<bool>,
        }
        let args: Args = parse_args(arguments)?;
        let quality = quality(&args.quality)?;
        let style = match args.subtitle_style.as_deref().map(str::trim) {
            None | Some("") | Some("sentence") => Style::Sentence,
            Some("punchy") => Style::Punchy,
            Some(other) => return Err(EditError::invalid(format!("subtitle_style “{other}”: use sentence or punchy"))),
        };
        let cut = self.current_cut()?;
        let options = RenderOptions {
            quality,
            burn_subtitles: args.burn_subtitles,
            subtitle_style: style,
            grade: args.grade.unwrap_or_else(|| "none".into()),
            normalize_loudness: true,
            clean_voice: args.clean_voice.unwrap_or(true),
        };
        let session = self.session()?;
        let record = render::render(session, &cut, &options, progress)?;
        let report = check::check(session, quality, &labels(&cut))?;
        Ok(format!("{}\n\nChecks:\n{report}", record.summary()))
    }

    fn check(&mut self, arguments: Value) -> Result<String> {
        #[derive(Deserialize)]
        struct Args {
            output: Option<String>,
        }
        let args: Args = parse_args(arguments)?;
        let quality = quality(args.output.as_deref().unwrap_or("final"))?;
        let cut = self.current_cut()?;
        let session = self.session()?;
        check::check(session, quality, &labels(&cut))
    }
}

fn labels(cut: &ResolvedCut) -> Vec<(usize, String, bool)> {
    cut.segments
        .iter()
        .enumerate()
        .map(|(index, segment)| {
            let time = cut.plan.segments.get(index).is_some_and(|spec| spec.from.is_none());
            let label = segment.label.clone().map(|l| format!("“{l}”")).unwrap_or_else(|| segment.source.clone());
            (index, label, time)
        })
        .collect()
}

fn first_with_sound(session: &Session) -> Result<String> {
    session
        .project
        .takes
        .iter()
        .find(|t| t.has_sound())
        .map(|t| t.id.clone())
        .ok_or_else(|| EditError::invalid("no take has sound"))
}

fn pause_note(session: &Session, view: &TakeView, index: usize) -> Option<String> {
    let phrase = &view.phrases[index];
    if phrase.gap_before < NOTE_PAUSE {
        return None;
    }
    let activity = session.activity(&view.take)?;
    Some(activity.summary(phrase.start - phrase.gap_before, phrase.start).label())
}

fn quality(text: &str) -> Result<Quality> {
    match text.trim() {
        "preview" => Ok(Quality::Preview),
        "final" => Ok(Quality::Final),
        other => Err(EditError::invalid(format!("“{other}”: use preview or final"))),
    }
}

fn parse_args<T: for<'de> Deserialize<'de>>(arguments: Value) -> Result<T> {
    let arguments = if arguments.is_null() { json!({}) } else { arguments };
    serde_json::from_value(arguments).map_err(|e| EditError::invalid(format!("arguments: {e}")))
}

pub fn definitions() -> Value {
    let grades: Vec<&str> = GRADES.iter().map(|(name, _)| *name).collect();
    json!([
        {
            "name": "inventory",
            "description": "List the takes in the footage folder and what edit/ already holds. Call this first.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        },
        {
            "name": "add_footage",
            "description": "Copy a local video, audio file or image into the footage folder as a new take.",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string"},
                "name": {"type": "string"}
            }, "required": ["path"], "additionalProperties": false}
        },
        {
            "name": "transcribe",
            "description": "Transcribe takes with sound using ElevenLabs Scribe (cached per take).",
            "inputSchema": {"type": "object", "properties": {
                "takes": {"type": "array", "items": {"type": "string"}},
                "language": {"type": "string"},
                "speakers": {"type": "integer", "minimum": 1}
            }, "additionalProperties": false}
        },
        {
            "name": "read_transcript",
            "description": "Read a take as numbered phrases with timestamps, ~fillers~, {false start} and {said again} hints.",
            "inputSchema": {"type": "object", "properties": {
                "take": {"type": "string"},
                "from": {"type": "string"},
                "count": {"type": "integer", "minimum": 1, "maximum": 600}
            }, "additionalProperties": false}
        },
        {
            "name": "phrase_words",
            "description": "Word-level timestamps for up to 20 phrases, to choose starts_with / ends_with.",
            "inputSchema": {"type": "object", "properties": {
                "phrases": {"type": "array", "items": {"type": "string"}, "minItems": 1}
            }, "required": ["phrases"], "additionalProperties": false}
        },
        {
            "name": "silences",
            "description": "List pauses of at least min_seconds (default 3) with picture activity.",
            "inputSchema": {"type": "object", "properties": {
                "take": {"type": "string"},
                "min_seconds": {"type": "number", "minimum": 0.5}
            }, "additionalProperties": false}
        },
        {
            "name": "look",
            "description": "Contact sheet PNG (up to 16 frames + waveform) of a take or render, or an image take.",
            "inputSchema": {"type": "object", "properties": {
                "take": {"type": "string"},
                "output": {"type": "string", "enum": ["preview", "final"]},
                "start": {"type": "number", "minimum": 0},
                "end": {"type": "number", "minimum": 0},
                "frames": {"type": "integer", "minimum": 1, "maximum": 16}
            }, "required": ["start", "end"], "additionalProperties": false}
        },
        {
            "name": "plan_cut",
            "description": "Set the cut plan (speech segments by phrase ids, silent/image time segments, optional overlays) and return the timeline receipt.",
            "inputSchema": {"type": "object", "properties": {
                "segments": {"type": "array", "minItems": 1, "items": {"type": "object", "properties": {
                    "from": {"type": "string"},
                    "to": {"type": "string"},
                    "starts_with": {"type": "string"},
                    "ends_with": {"type": "string"},
                    "cut": {"type": "array", "items": {"type": "string"}},
                    "take": {"type": "string"},
                    "start": {"type": "number"},
                    "end": {"type": "number"},
                    "keep_pauses": {"type": "boolean"},
                    "framing": {"type": "string", "enum": ["fill", "fit"]},
                    "focus_x": {"type": "number", "minimum": 0, "maximum": 1},
                    "focus_y": {"type": "number", "minimum": 0, "maximum": 1},
                    "zoom": {"type": "number", "minimum": 1, "maximum": 3},
                    "punch_in": {"type": "boolean"},
                    "label": {"type": "string"}
                }, "additionalProperties": false}},
                "overlays": {"type": "array", "items": {"type": "object", "properties": {
                    "take": {"type": "string"},
                    "start": {"type": "number", "minimum": 0},
                    "from": {"type": "string"},
                    "to": {"type": "string"},
                    "starts_with": {"type": "string"},
                    "ends_with": {"type": "string"},
                    "framing": {"type": "string", "enum": ["fit", "fill"]},
                    "focus_x": {"type": "number", "minimum": 0, "maximum": 1},
                    "focus_y": {"type": "number", "minimum": 0, "maximum": 1},
                    "zoom": {"type": "number", "minimum": 1, "maximum": 3},
                    "label": {"type": "string"}
                }, "required": ["take", "from"], "additionalProperties": false}},
                "aspect": {"type": "string"},
                "punch_in": {"type": "boolean"},
                "remove_fillers": {"type": "boolean"},
                "max_pause": {"type": "number", "minimum": 0.05, "maximum": 10},
                "tight_pause": {"type": "number", "minimum": 0.05, "maximum": 5},
                "sentence_pause": {"type": "number", "minimum": 0.05, "maximum": 5},
                "target_min_seconds": {"type": "number", "minimum": 0},
                "target_max_seconds": {"type": "number", "minimum": 0}
            }, "required": ["segments"], "additionalProperties": false}
        },
        {
            "name": "render",
            "description": "Render edit/preview.mp4 or edit/final.mp4 (+ .srt) and run checks.",
            "inputSchema": {"type": "object", "properties": {
                "quality": {"type": "string", "enum": ["preview", "final"]},
                "burn_subtitles": {"type": "boolean"},
                "subtitle_style": {"type": "string", "enum": ["sentence", "punchy"]},
                "grade": {"type": "string", "enum": grades},
                "clean_voice": {"type": "boolean"}
            }, "required": ["quality"], "additionalProperties": false}
        },
        {
            "name": "check",
            "description": "Check frame count, loudness and long silences of a rendered file.",
            "inputSchema": {"type": "object", "properties": {
                "output": {"type": "string", "enum": ["preview", "final"]}
            }, "additionalProperties": false}
        }
    ])
}
