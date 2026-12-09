//! Rendering a resolved cut: cached per-span H.264 video clips + sample-exact audio track.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{BufWriter, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::audio;
use crate::error::{EditError, Result};
use crate::plan::{Framing, Overlay, ResolvedCut, Span, clock};
use crate::project::Take;
use crate::rational::Rational;
use crate::session::Session;
use crate::subtitles::{self, Style};
use crate::tool;
use crate::transcribe::write_atomic;

pub const SAMPLE_RATE: u64 = 48_000;
const CROSSFADE_SECONDS: f64 = 0.010;
const FADE_SECONDS: f64 = 0.010;
const MAX_MATCH_DB: f64 = 20.0;
const MIN_MATCH_SPEECH: f64 = 2.0;
pub const LOUDNESS_TARGET: f64 = -14.0;
const LEVEL_BEFORE_COMPRESSION: f64 = -24.0;
const COMPRESSOR: &str = "acompressor=threshold=-28dB:ratio=4:attack=2:release=100:knee=8";
const SILENT_LUFS: f64 = -69.0;
pub const MAX_TRUE_PEAK: f64 = -1.0;
const LIMIT: f64 = 0.75;
const TONEMAP: &str = "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    Preview,
    Final,
}

impl Quality {
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Preview => "preview.mp4",
            Self::Final => "final.mp4",
        }
    }
}

pub const GRADES: [(&str, &str); 4] = [
    ("none", ""),
    ("subtle", "eq=contrast=1.03:saturation=0.98"),
    ("neutral_punch", "eq=contrast=1.06:brightness=0.0:saturation=1.0,curves=master='0/0 0.25/0.23 0.75/0.77 1/1'"),
    (
        "warm_cinematic",
        "eq=contrast=1.12:brightness=-0.02:saturation=0.88,colorbalance=rs=0.02:gs=0.0:bs=-0.03:rm=0.04:gm=0.0:bm=-0.02:rh=0.08:gh=0.02:bh=-0.05,curves=master='0/0 0.25/0.22 0.75/0.78 1/1'",
    ),
];

#[derive(Clone, Debug, PartialEq)]
pub struct RenderOptions {
    pub quality: Quality,
    pub burn_subtitles: bool,
    pub subtitle_style: Style,
    pub grade: String,
    pub normalize_loudness: bool,
    pub clean_voice: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    pub rate: Rational,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    pub span: Span,
    pub out_start: f64,
    pub frames: u64,
    pub samples: u64,
    pub fade_in: bool,
    pub fade_out: bool,
}

impl Placed {
    pub fn out_end(&self) -> f64 {
        self.out_start + self.samples as f64 / SAMPLE_RATE as f64
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Picture {
    pub take: String,
    pub start: f64,
    pub frames: u64,
    pub framing: Framing,
    pub out_start: f64,
    pub overlay: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Loudness {
    pub integrated: f64,
    pub true_peak: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RenderRecord {
    pub output: PathBuf,
    pub quality: Quality,
    pub format: Format,
    pub placed: Vec<Placed>,
    pub frames: u64,
    pub duration: f64,
    pub measured_before: Option<Loudness>,
    pub seconds_taken: f64,
    pub clips_encoded: usize,
    pub clips_reused: usize,
    pub subtitles: Option<PathBuf>,
    #[serde(default)]
    pub clips: Vec<String>,
    #[serde(default)]
    pub gains: BTreeMap<String, f64>,
}

impl RenderRecord {
    pub fn summary(&self) -> String {
        let mut out = format!(
            "Rendered {} ({}x{} at {} fps, {} frames, {}) in {:.0} s: {} clips encoded, {} reused.",
            self.output.display(),
            self.format.width,
            self.format.height,
            fps_label(self.format.rate),
            self.frames,
            clock(self.duration),
            self.seconds_taken,
            self.clips_encoded,
            self.clips_reused
        );
        if let Some(loudness) = &self.measured_before {
            out.push_str(&format!(
                " Sound ({:.1} LUFS, peak {:.1} dBTP) compressed, brought to {LOUDNESS_TARGET} LUFS and limited.",
                loudness.integrated, loudness.true_peak
            ));
        }
        if !self.gains.is_empty() {
            let gains: Vec<String> = self.gains.iter().map(|(take, gain)| format!("{take} {gain:+.1} dB")).collect();
            out.push_str(&format!(" Speech levels matched: {}.", gains.join(", ")));
        }
        if let Some(subtitles) = &self.subtitles {
            out.push_str(&format!(" Captions: {}.", subtitles.display()));
        }
        out
    }
}

pub fn fps_label(rate: Rational) -> String {
    let value = rate.as_f64();
    if rate.den == 1 { rate.num.to_string() } else { format!("{value:.3}") }
}

pub fn record_path(session: &Session, quality: Quality) -> Result<PathBuf> {
    session.project.edit_path(&format!(
        ".cache/render/last-{}.json",
        match quality {
            Quality::Preview => "preview",
            Quality::Final => "final",
        }
    ))
}

pub fn last_record(session: &Session, quality: Quality) -> Result<Option<RenderRecord>> {
    let path = record_path(session, quality)?;
    if !path.is_file() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&fs::read(path)?)?))
}

pub fn output_format(session: &Session, cut: &ResolvedCut, quality: Quality) -> Result<Format> {
    let mut shown: Vec<(&str, f64)> = Vec::new();
    for span in &cut.spans {
        let take = session.take(&span.take)?;
        if take.media.video.is_some() && !take.still() {
            match shown.iter_mut().find(|(id, _)| *id == span.take) {
                Some(entry) => entry.1 += span.duration(),
                None => shown.push((&span.take, span.duration())),
            }
        }
    }
    let main = shown.iter().fold(None, |best: Option<&(&str, f64)>, entry| match best {
        Some(best) if best.1 >= entry.1 => Some(best),
        _ => Some(entry),
    });
    let video = match main {
        Some((take, _)) => session.take(take)?.media.video.clone(),
        None => cut
            .spans
            .iter()
            .map(|span| &span.take)
            .chain(cut.overlays.iter().map(|overlay| &overlay.take))
            .find_map(|take| session.take(take).ok()?.media.video.clone())
            .map(|video| crate::probe::VideoInfo { rate: Rational::new(30, 1), r_rate: Rational::new(30, 1), ..video }),
    };
    let video = video.ok_or_else(|| EditError::invalid("none of the takes in the cut has a picture"))?;
    let rate = video.rate.standard();
    let (mut width, mut height) = (video.width, video.height);
    if let Some(aspect) = &cut.plan.aspect {
        let ratio = crate::plan::aspect_ratio(aspect)?;
        let long = width.max(height).min(1920) as f64;
        (width, height) = if ratio < 1.0 {
            ((long * ratio).round() as u32, long as u32)
        } else {
            (long as u32, (long / ratio).round() as u32)
        };
    }
    let max_height = match quality {
        Quality::Preview => 720,
        Quality::Final => 2160,
    };
    let short_side = width.min(height);
    if short_side > max_height {
        let scale = f64::from(max_height) / f64::from(short_side);
        width = even((f64::from(width) * scale).round() as u32);
        height = even((f64::from(height) * scale).round() as u32);
    }
    let rate = match quality {
        Quality::Preview if rate.as_f64() > 31.0 => Rational::new(rate.num, rate.den * 2).reduced(),
        _ => rate,
    };
    Ok(Format { width: even(width), height: even(height), rate })
}

fn even(value: u32) -> u32 {
    value.max(2) & !1
}

pub fn place(spans: &[Span], rate: Rational) -> Vec<Placed> {
    let frames_at = |seconds: f64| (seconds * rate.num as f64 / rate.den as f64).round() as u64;
    let samples_at = |frames: u64| {
        ((frames as u128 * SAMPLE_RATE as u128 * rate.den as u128 + rate.num as u128 / 2) / rate.num as u128) as u64
    };
    let mut placed = Vec::new();
    let (mut exact, mut frames_done) = (0.0, 0u64);
    for span in spans {
        exact += span.duration();
        let frames_end = frames_at(exact);
        let frames = frames_end.saturating_sub(frames_done);
        if frames == 0 {
            continue;
        }
        let samples = samples_at(frames_end) - samples_at(frames_done);
        placed.push(Placed {
            span: span.clone(),
            out_start: samples_at(frames_done) as f64 / SAMPLE_RATE as f64,
            frames,
            samples,
            fade_in: true,
            fade_out: true,
        });
        frames_done = frames_end;
    }
    for index in 1..placed.len() {
        let (previous, current) = (&placed[index - 1].span, &placed[index].span);
        if previous.take == current.take && (current.start - previous.end).abs() < 0.002 {
            placed[index - 1].fade_out = false;
            placed[index].fade_in = false;
        }
    }
    placed
}

pub fn pictures(placed: &[Placed], overlays: &[Overlay], rate: Rational) -> Vec<Picture> {
    let frame_time = |frame: u64| frame as f64 * rate.den as f64 / rate.num as f64;
    let frame_at = |seconds: f64| (seconds.max(0.0) * rate.num as f64 / rate.den as f64).round() as u64;
    let total: u64 = placed.iter().map(|p| p.frames).sum();
    let covers: Vec<(u64, u64, &Overlay)> = overlays
        .iter()
        .map(|overlay| (frame_at(overlay.out_start).min(total), frame_at(overlay.out_end).min(total), overlay))
        .filter(|(first, end, _)| end > first)
        .collect();
    let mut out: Vec<Picture> = Vec::new();
    let mut first = 0u64;
    for item in placed {
        let end = first + item.frames;
        let mut cursor = first;
        while cursor < end {
            let (stop, picture) = match covers.iter().find(|(from, to, _)| *from <= cursor && cursor < *to) {
                Some((from, to, overlay)) => {
                    let stop = (*to).min(end);
                    let picture = Picture {
                        take: overlay.take.clone(),
                        start: overlay.source_start + frame_time(cursor - from),
                        frames: stop - cursor,
                        framing: overlay.framing,
                        out_start: frame_time(cursor),
                        overlay: Some(overlay.index),
                    };
                    (stop, picture)
                }
                None => {
                    let next = covers.iter().map(|(from, _, _)| *from).filter(|from| *from > cursor).min();
                    let stop = next.unwrap_or(end).min(end);
                    let picture = Picture {
                        take: item.span.take.clone(),
                        start: item.span.start + frame_time(cursor - first),
                        frames: stop - cursor,
                        framing: item.span.framing,
                        out_start: frame_time(cursor),
                        overlay: None,
                    };
                    (stop, picture)
                }
            };
            match out.last_mut() {
                Some(last) if picture.overlay.is_some() && last.overlay == picture.overlay => {
                    last.frames += picture.frames;
                }
                _ => out.push(picture),
            }
            cursor = stop;
        }
        first = end;
    }
    out
}

struct Encoder {
    final_args: Vec<String>,
    preview_args: Vec<String>,
}

fn encoder(ffmpeg: &Path) -> &'static Encoder {
    static ENCODER: OnceLock<Encoder> = OnceLock::new();
    ENCODER.get_or_init(|| {
        let list = tool::run(ffmpeg, ["-hide_banner", "-encoders"])
            .map(|out| String::from_utf8_lossy(&out).into_owned())
            .unwrap_or_default();
        let strings = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect();
        if list.contains(" libx264 ") {
            Encoder {
                final_args: strings(&["-c:v", "libx264", "-preset", "veryfast", "-crf", "18", "-profile:v", "high"]),
                preview_args: strings(&["-c:v", "libx264", "-preset", "ultrafast", "-crf", "28"]),
            }
        } else if list.contains(" h264_videotoolbox ") {
            Encoder {
                final_args: strings(&["-c:v", "h264_videotoolbox", "-q:v", "65"]),
                preview_args: strings(&["-c:v", "h264_videotoolbox", "-q:v", "45"]),
            }
        } else {
            Encoder {
                final_args: strings(&["-c:v", "h264", "-b:v", "12M"]),
                preview_args: strings(&["-c:v", "h264", "-b:v", "3M"]),
            }
        }
    })
}

struct Job<'a> {
    picture: &'a Picture,
    take: Take,
    video_filter: String,
    clip: PathBuf,
    rate: Rational,
}

pub fn render(
    session: &mut Session,
    cut: &ResolvedCut,
    options: &RenderOptions,
    on_progress: &(dyn Fn(&str) + Sync),
) -> Result<RenderRecord> {
    let started = Instant::now();
    let ffmpeg = tool::ffmpeg()?;
    let format = output_format(session, cut, options.quality)?;
    let placed = place(&cut.spans, format.rate);
    if placed.is_empty() {
        return Err(EditError::invalid("the cut is empty"));
    }
    let grade = GRADES
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(options.grade.trim()))
        .map(|(_, filter)| *filter)
        .ok_or_else(|| {
            let names: Vec<&str> = GRADES.iter().map(|(n, _)| *n).collect();
            EditError::invalid(format!("unknown grade “{}”; use one of {}", options.grade, names.join(", ")))
        })?;
    let cache = session.project.edit_path(".cache/render/x")?.with_file_name("");
    let output = session.project.edit_path(options.quality.file_name())?;

    for take in placed.iter().map(|p| p.span.take.clone()).collect::<BTreeSet<_>>() {
        let _ = session.load_view(&take);
    }
    let words = subtitles::output_words(session, &placed);
    let cues = subtitles::cues(&words, options.subtitle_style);
    let srt_path = output.with_extension("srt");
    let subtitles = if cues.is_empty() {
        None
    } else {
        write_atomic(&srt_path, subtitles::srt(&cues).as_bytes())?;
        Some(srt_path)
    };
    let ass = if options.burn_subtitles && !cues.is_empty() {
        let text = subtitles::ass(&cues, options.subtitle_style, format.width, format.height);
        let name = format!("subs-{}.ass", short_hash(text.as_bytes()));
        write_atomic(&cache.join(&name), text.as_bytes())?;
        Some(name)
    } else {
        None
    };

    let encoder = encoder(&ffmpeg);
    let encoder_args = match options.quality {
        Quality::Preview => &encoder.preview_args,
        Quality::Final => &encoder.final_args,
    };
    let pictures = pictures(&placed, &cut.overlays, format.rate);
    let mut jobs = Vec::new();
    for picture in &pictures {
        let take = session.take(&picture.take)?.clone();
        let video_filter = video_filter(&take, &format, grade, ass.as_deref(), picture);
        let stamp = fs::metadata(&take.path)
            .and_then(|m| m.modified())
            .map(|t| t.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs())
            .unwrap_or(0);
        let key = short_hash(
            format!(
                "{}|{}|{:.6}|{}|{}|{}|{}",
                take.path.display(),
                stamp,
                picture.start,
                picture.frames,
                format.rate,
                video_filter,
                encoder_args.join(" ")
            )
            .as_bytes(),
        );
        jobs.push(Job { picture, take, video_filter, clip: cache.join(format!("{key}.mp4")), rate: format.rate });
    }

    let todo: Vec<&Job> = jobs.iter().filter(|job| !job.clip.is_file()).collect();
    let reused = jobs.len() - todo.len();
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).div_ceil(3).clamp(1, 6);
    let threads = (std::thread::available_parallelism().map_or(4, |n| n.get()) / workers).max(1);
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let error: Mutex<Option<EditError>> = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..workers.min(todo.len().max(1)) {
            scope.spawn(|| loop {
                if failed.load(Ordering::Relaxed) {
                    break;
                }
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(job) = todo.get(index) else { break };
                if let Err(err) = encode_clip(&ffmpeg, job, encoder_args, threads, &cache) {
                    failed.store(true, Ordering::Relaxed);
                    error.lock().unwrap().get_or_insert(err);
                    break;
                }
                let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
                if finished.is_multiple_of(10) || finished == todo.len() {
                    on_progress(&format!("encoded {finished} of {} clips", todo.len()));
                }
            });
        }
    });
    if let Some(error) = error.into_inner().unwrap() {
        return Err(error);
    }

    let list = cache.join(format!("concat-{}.txt", short_hash(output.as_os_str().as_encoded_bytes())));
    let mut text = String::from("ffconcat version 1.0\n");
    for job in &jobs {
        text.push_str(&format!("file '{}'\n", job.clip.file_name().expect("file name").to_string_lossy()));
    }
    fs::write(&list, text)?;
    on_progress("cutting the sound");
    let wav = cache.join(format!("audio-{}.wav", short_hash(output.as_os_str().as_encoded_bytes())));
    let gains = speech_gains(session, &placed)?;
    assemble_audio(session, &placed, &gains, &wav)?;

    let total_samples: u64 = placed.iter().map(|p| p.samples).sum();
    let voice_filter = if options.clean_voice {
        "pan=stereo|c0=0.5*c0+0.5*c1|c1=0.5*c0+0.5*c1,highpass=f=80,"
    } else {
        ""
    };
    let measured = if options.normalize_loudness {
        measure(&ffmpeg, &wav, voice_filter.trim_end_matches(',')).ok().filter(|l| l.integrated > SILENT_LUFS)
    } else {
        None
    };
    let limiter_rate = match options.quality {
        Quality::Preview => SAMPLE_RATE,
        Quality::Final => 4 * SAMPLE_RATE,
    };
    let end = format!("aresample={SAMPLE_RATE},apad,atrim=end_sample={total_samples}");
    let audio_filter = match &measured {
        Some(loudness) => {
            let compressed = format!(
                "{voice_filter}volume={:.2}dB,{COMPRESSOR}",
                (LEVEL_BEFORE_COMPRESSION - loudness.integrated).clamp(-40.0, 40.0)
            );
            let gain = LOUDNESS_TARGET - measure(&ffmpeg, &wav, &compressed)?.integrated;
            format!(
                "{compressed},volume={gain:.2}dB,aresample={limiter_rate},alimiter=limit={LIMIT:.4}:attack=5:release=50:level=false:latency=1,{end}"
            )
        }
        None => format!("{voice_filter}{end}"),
    };
    on_progress("joining clips");
    let tmp = output.with_extension("tmp.mp4");
    mux(&ffmpeg, &list, &wav, &audio_filter, &tmp)?;
    fs::rename(&tmp, &output)?;
    let _ = fs::remove_file(&wav);

    let frames = placed.iter().map(|p| p.frames).sum();
    let duration = placed.last().map_or(0.0, Placed::out_end);
    let record = RenderRecord {
        output: output.clone(),
        quality: options.quality,
        format,
        placed,
        frames,
        duration,
        measured_before: measured,
        seconds_taken: started.elapsed().as_secs_f64(),
        clips_encoded: todo.len(),
        clips_reused: reused,
        subtitles,
        clips: jobs
            .iter()
            .filter_map(|job| job.clip.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect(),
        gains,
    };
    write_atomic(&record_path(session, options.quality)?, &serde_json::to_vec_pretty(&record)?)?;
    prune_clips(session, &cache);
    Ok(record)
}

fn prune_clips(session: &Session, cache: &Path) {
    let mut keep = std::collections::HashSet::new();
    for quality in [Quality::Preview, Quality::Final] {
        if let Ok(Some(record)) = last_record(session, quality) {
            keep.extend(record.clips);
        }
    }
    let Ok(entries) = fs::read_dir(cache) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if (name.ends_with(".mp4") || name.ends_with(".pcm")) && !keep.contains(&name) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn video_filter(take: &Take, format: &Format, grade: &str, ass: Option<&str>, picture: &Picture) -> String {
    let mut parts = Vec::new();
    if take.media.video.as_ref().is_some_and(|v| v.hdr) {
        parts.push(TONEMAP.to_owned());
    }
    if take.still() {
        parts.push(format!("fps=fps={},setpts=PTS-STARTPTS", format.rate));
    } else {
        parts.push(format!(
            "fps=fps={}:start_time={:.6}:round=near,setpts=PTS-STARTPTS",
            format.rate,
            picture.start.clamp(0.0, 0.25)
        ));
    }
    let (w, h) = (format.width, format.height);
    let same_shape = take.media.video.as_ref().is_none_or(|v| {
        (f64::from(v.width) / f64::from(v.height) - f64::from(w) / f64::from(h)).abs() < 0.01
    });
    let framing = picture.framing;
    let zoom = framing.zoom.clamp(1.0, 3.0);
    parts.push(if same_shape && zoom == 1.0 {
        format!("scale={w}:{h}:force_original_aspect_ratio=decrease:flags=bicubic,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1")
    } else if framing.fill || same_shape {
        let (zw, zh) = (even((f64::from(w) * zoom).round() as u32), even((f64::from(h) * zoom).round() as u32));
        format!(
            "scale={zw}:{zh}:force_original_aspect_ratio=increase:flags=bicubic,crop={w}:{h}:(iw-{w})*{fx:.3}:(ih-{h})*{fy:.3},setsar=1",
            fx = framing.focus_x,
            fy = framing.focus_y
        )
    } else {
        let detail = if zoom > 1.0 {
            format!("crop=iw/{zoom:.4}:ih/{zoom:.4}:(iw-ow)*{:.3}:(ih-oh)*{:.3},", framing.focus_x, framing.focus_y)
        } else {
            String::new()
        };
        format!(
            "{detail}split[bg][fg];[bg]scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},boxblur=20:2,eq=brightness=-0.12[bg];\
             [fg]scale={w}:{h}:force_original_aspect_ratio=decrease:flags=bicubic[fg];[bg][fg]overlay=(W-w)/2:(H-h)/2,setsar=1"
        )
    });
    let shown = picture.frames as f64 / format.rate.as_f64();
    let overrun = if take.still() { 0.0 } else { (picture.start + shown - take.media.duration).max(0.0) };
    parts.push(format!("tpad=stop_mode=clone:stop_duration={}", (1.0 + overrun).ceil()));
    parts.push("format=yuv420p".to_owned());
    if !grade.is_empty() {
        parts.push(grade.to_owned());
    }
    if let Some(ass) = ass {
        parts.push(format!("setpts=PTS-STARTPTS+{:.6}/TB,subtitles=filename={ass},setpts=PTS-STARTPTS", picture.out_start));
    }
    parts.join(",")
}

fn encode_clip(ffmpeg: &Path, job: &Job, encoder_args: &[String], threads: usize, cache: &Path) -> Result<()> {
    let picture = job.picture;
    let clip_tmp = job.clip.with_extension("tmp.mp4");
    let mut args: Vec<String> = vec!["-nostdin".into(), "-y".into(), "-v".into(), "error".into()];
    if job.take.still() {
        args.extend(["-loop".into(), "1".into(), "-framerate".into(), job.rate.to_string()]);
    } else {
        args.extend(["-ss".into(), tool::secs(picture.start - picture.start.clamp(0.0, 0.25))]);
    }
    args.extend([
        "-i".into(),
        job.take.path.to_string_lossy().into_owned(),
        "-map".into(),
        "0:v:0".into(),
        "-vf".into(),
        job.video_filter.clone(),
        "-frames:v".into(),
        picture.frames.to_string(),
        "-an".into(),
    ]);
    args.extend(encoder_args.iter().cloned());
    args.extend(["-pix_fmt".into(), "yuv420p".into(), "-threads".into(), threads.to_string()]);
    args.push(clip_tmp.to_string_lossy().into_owned());
    tool::run_in(ffmpeg, &args, Some(cache))?;
    fs::rename(&clip_tmp, &job.clip)?;
    Ok(())
}

fn mux(ffmpeg: &Path, list: &Path, wav: &Path, audio_filter: &str, out: &Path) -> Result<()> {
    tool::run(
        ffmpeg,
        [
            "-nostdin".as_ref(),
            "-y".as_ref(),
            "-v".as_ref(),
            "error".as_ref(),
            "-f".as_ref(),
            "concat".as_ref(),
            "-safe".as_ref(),
            "0".as_ref(),
            "-i".as_ref(),
            list.as_os_str(),
            "-i".as_ref(),
            wav.as_os_str(),
            "-map".as_ref(),
            "0:v:0".as_ref(),
            "-map".as_ref(),
            "1:a:0".as_ref(),
            "-c:v".as_ref(),
            "copy".as_ref(),
            "-af".as_ref(),
            audio_filter.as_ref(),
            "-c:a".as_ref(),
            "aac".as_ref(),
            "-b:a".as_ref(),
            "192k".as_ref(),
            "-movflags".as_ref(),
            "+faststart".as_ref(),
            out.as_os_str(),
        ],
    )?;
    Ok(())
}

pub(crate) fn measure(ffmpeg: &Path, file: &Path, filter: &str) -> Result<Loudness> {
    let filter = if filter.is_empty() { "ebur128=peak=true".to_owned() } else { format!("{filter},ebur128=peak=true") };
    let (_, stderr) = tool::run_with_stderr(
        ffmpeg,
        [
            "-nostdin".as_ref(),
            "-v".as_ref(),
            "info".as_ref(),
            "-i".as_ref(),
            file.as_os_str(),
            "-map".as_ref(),
            "0:a:0".as_ref(),
            "-af".as_ref(),
            filter.as_ref(),
            "-f".as_ref(),
            "null".as_ref(),
            "-".as_ref(),
        ],
    )?;
    let summary = stderr.rsplit("Summary:").next().unwrap_or("");
    let value = |label: &str| {
        summary
            .lines()
            .find_map(|line| line.trim().strip_prefix(label))
            .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
            .ok_or_else(|| EditError::invalid("ebur128 printed no loudness"))
    };
    Ok(Loudness { integrated: value("I:")?, true_peak: value("Peak:")? })
}

fn speech_gains(session: &mut Session, placed: &[Placed]) -> Result<BTreeMap<String, f64>> {
    let takes: Vec<String> = placed
        .iter()
        .map(|p| p.span.take.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|take| session.view(take).is_some())
        .collect();
    for take in &takes {
        session.load_envelope(take)?;
    }
    let hop = audio::Envelope::hop_seconds();
    let mut levels: Vec<(String, f64, f64)> = Vec::new();
    for take in takes {
        let (view, envelope) = (session.view(&take).expect("loaded"), session.envelope(&take).expect("loaded"));
        let (mut power, mut windows) = (0.0, 0usize);
        for item in placed.iter().filter(|p| p.span.take == take) {
            for word in view.transcript.words.iter().filter(|w| !w.event && !w.is_filler()) {
                let (from, to) = (word.start.max(item.span.start), word.end.min(item.span.end));
                if to <= from {
                    continue;
                }
                let last = ((to / hop) as usize).min(envelope.db.len());
                for db in &envelope.db[((from / hop) as usize).min(last)..last] {
                    power += 10f64.powf(f64::from(*db) / 10.0);
                    windows += 1;
                }
            }
        }
        let seconds = windows as f64 * hop;
        if seconds >= MIN_MATCH_SPEECH && power > 0.0 {
            levels.push((take, seconds, 10.0 * (power / windows as f64).log10()));
        }
    }
    let Some((_, _, reference)) = levels.iter().max_by(|a, b| a.1.total_cmp(&b.1)).cloned() else {
        return Ok(BTreeMap::new());
    };
    Ok(levels
        .into_iter()
        .map(|(take, _, level)| (take, (reference - level).clamp(-MAX_MATCH_DB, MAX_MATCH_DB)))
        .filter(|(_, gain)| gain.abs() >= 1.0)
        .collect())
}

fn assemble_audio(session: &Session, placed: &[Placed], gains: &BTreeMap<String, f64>, wav: &Path) -> Result<()> {
    let total: u64 = placed.iter().map(|p| p.samples * 8).sum();
    let data_len =
        u32::try_from(total).map_err(|_| EditError::invalid("the cut is too long for one WAV file (over 3 hours)"))?;
    let mut out = BufWriter::new(fs::File::create(wav)?);
    out.write_all(b"RIFF")?;
    out.write_all(&(36 + data_len).to_le_bytes())?;
    out.write_all(b"WAVEfmt ")?;
    out.write_all(&16u32.to_le_bytes())?;
    out.write_all(&3u16.to_le_bytes())?;
    out.write_all(&2u16.to_le_bytes())?;
    out.write_all(&(SAMPLE_RATE as u32).to_le_bytes())?;
    out.write_all(&(SAMPLE_RATE as u32 * 8).to_le_bytes())?;
    out.write_all(&8u16.to_le_bytes())?;
    out.write_all(&32u16.to_le_bytes())?;
    out.write_all(b"data")?;
    out.write_all(&data_len.to_le_bytes())?;

    let mut files: HashMap<String, Option<fs::File>> = HashMap::new();
    let fade = (FADE_SECONDS * SAMPLE_RATE as f64) as usize;
    let half = (CROSSFADE_SECONDS / 2.0 * SAMPLE_RATE as f64) as usize;
    let overlaps: Vec<usize> = placed
        .windows(2)
        .map(|pair| {
            if pair[0].fade_out && pair[1].fade_in {
                half.min(pair[0].samples as usize / 4).min(pair[1].samples as usize / 4)
            } else {
                0
            }
        })
        .collect();
    let mut outgoing: Vec<f32> = Vec::new();
    for (index, item) in placed.iter().enumerate() {
        if !files.contains_key(&item.span.take) {
            let take = session.take(&item.span.take)?;
            let file = if take.media.audio.is_empty() {
                None
            } else {
                Some(fs::File::open(audio::render_audio(&session.project, take)?)?)
            };
            files.insert(item.span.take.clone(), file);
        }
        let before = if index > 0 { overlaps[index - 1] } else { 0 };
        let after = overlaps.get(index).copied().unwrap_or(0);
        let count = item.samples as usize;
        let frames = before + count + after;
        let mut samples = vec![0f32; frames * 2];
        if let Some(Some(file)) = files.get_mut(&item.span.take) {
            let first = (item.span.start * SAMPLE_RATE as f64).round() as i64 - before as i64;
            let skip = if first < 0 { (first.unsigned_abs() as usize).min(frames) } else { 0 };
            file.seek(SeekFrom::Start(first.max(0) as u64 * 4))?;
            let mut bytes = vec![0u8; (frames - skip) * 4];
            let mut filled = 0;
            while filled < bytes.len() {
                let n = file.read(&mut bytes[filled..])?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            let level = gains.get(&item.span.take).map_or(1.0, |db| 10f32.powf(*db as f32 / 20.0));
            for (frame, bytes) in samples[skip * 2..].as_chunks_mut::<2>().0.iter_mut().zip(bytes.as_chunks::<4>().0) {
                let ch = |at: usize| f32::from(i16::from_le_bytes([bytes[at], bytes[at + 1]])) / 32768.0;
                *frame = [ch(0) * level, ch(2) * level];
            }
        }
        if before > 0 {
            let n = before * 2;
            for frame in 0..n {
                let angle = (frame as f32 + 0.5) / n as f32 * std::f32::consts::FRAC_PI_2;
                for at in [frame * 2, frame * 2 + 1] {
                    samples[at] = outgoing[at] * angle.cos() + samples[at] * angle.sin();
                }
            }
        } else if item.fade_in {
            let ramp = fade.min(count / 4);
            for frame in 0..ramp {
                let gain = (frame as f32 + 0.5) / ramp as f32;
                samples[frame * 2] *= gain;
                samples[frame * 2 + 1] *= gain;
            }
        }
        if after == 0 && item.fade_out {
            let ramp = fade.min(count / 4);
            for frame in 0..ramp {
                let gain = (frame as f32 + 0.5) / ramp as f32;
                let at = (before + count - 1 - frame) * 2;
                samples[at] *= gain;
                samples[at + 1] *= gain;
            }
        }
        let keep = (before + count - after) * 2;
        for sample in &samples[..keep] {
            out.write_all(&sample.to_le_bytes())?;
        }
        outgoing = samples[keep..].to_vec();
    }
    out.flush()?;
    Ok(())
}

fn short_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().take(10).map(|b| format!("{b:02x}")).collect()
}
