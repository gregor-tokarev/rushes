//! Checks on a rendered file: frame count, loudness and long silences.

use std::fmt::Write as _;

use crate::error::{EditError, Result};
use crate::plan::clock;
use crate::render::{self, LOUDNESS_TARGET, MAX_TRUE_PEAK, Quality, last_record};
use crate::session::Session;
use crate::tool;

pub fn check(session: &mut Session, quality: Quality, segment_labels: &[(usize, String, bool)]) -> Result<String> {
    let record = last_record(session, quality)?
        .ok_or_else(|| EditError::invalid(format!("nothing rendered yet as {}", quality.file_name())))?;
    if !record.output.is_file() {
        return Err(EditError::invalid(format!("{} is missing; render again", record.output.display())));
    }
    let ffmpeg = tool::ffmpeg()?;
    let ffprobe = tool::ffprobe()?;
    let mut problems = Vec::new();
    let mut out = String::new();

    let probe = tool::run(
        &ffprobe,
        [
            "-v".as_ref(),
            "error".as_ref(),
            "-count_packets".as_ref(),
            "-show_entries".as_ref(),
            "stream=codec_type,nb_read_packets,duration".as_ref(),
            "-of".as_ref(),
            "json".as_ref(),
            record.output.as_os_str(),
        ],
    )?;
    let probe: serde_json::Value = serde_json::from_slice(&probe)?;
    let streams = probe["streams"].as_array().cloned().unwrap_or_default();
    let field = |kind: &str, key: &str| -> Option<f64> {
        streams.iter().find(|s| s["codec_type"] == kind).and_then(|s| s[key].as_str()).and_then(|v| v.parse().ok())
    };
    let frames = field("video", "nb_read_packets").unwrap_or(0.0) as u64;
    let frame = record.format.rate.den as f64 / record.format.rate.num as f64;
    let video_duration = frames as f64 * frame;
    let audio_duration = field("audio", "duration").unwrap_or(video_duration);
    let _ = writeln!(
        out,
        "{}: {} ({:.2} s), {} video frames (plan: {}), audio {:.3} s vs video {:.3} s.",
        record.output.display(),
        clock(record.duration),
        record.duration,
        frames,
        record.frames,
        audio_duration,
        video_duration
    );
    if frames != record.frames {
        problems.push(format!("the video has {frames} frames, the plan {}", record.frames));
    }

    if let Ok(loudness) = render::measure(&ffmpeg, &record.output, "") {
        let _ = writeln!(
            out,
            "Loudness: {:.1} LUFS integrated, true peak {:.1} dBTP (target {LOUDNESS_TARGET} LUFS, peak under -1).",
            loudness.integrated, loudness.true_peak
        );
        if (loudness.integrated - LOUDNESS_TARGET).abs() > 2.0 {
            problems.push(format!("loudness is {:.1} LUFS, not {LOUDNESS_TARGET}", loudness.integrated));
        }
        if loudness.true_peak > MAX_TRUE_PEAK + 0.05 {
            problems.push(format!("true peak {:.1} dBTP is over {MAX_TRUE_PEAK} and may clip", loudness.true_peak));
        }
    }

    let (_, stderr) = tool::run_with_stderr(
        &ffmpeg,
        [
            "-nostdin".as_ref(),
            "-v".as_ref(),
            "info".as_ref(),
            "-i".as_ref(),
            record.output.as_os_str(),
            "-map".as_ref(),
            "0:a:0".as_ref(),
            "-af".as_ref(),
            "silencedetect=noise=-45dB:d=1.2".as_ref(),
            "-f".as_ref(),
            "null".as_ref(),
            "-".as_ref(),
        ],
    )?;
    let mut silences = Vec::new();
    let mut open = None;
    for line in stderr.lines() {
        if let Some(rest) = line.split("silence_start: ").nth(1) {
            open = rest.split_whitespace().next().and_then(|v| v.parse::<f64>().ok());
        } else if let Some(rest) = line.split("silence_end: ").nth(1)
            && let (Some(start), Some(end)) =
                (open.take(), rest.split_whitespace().next().and_then(|v| v.parse::<f64>().ok()))
        {
            silences.push((start, end));
        }
    }
    if let Some(start) = open {
        silences.push((start, record.duration));
    }
    let segment_at =
        |time: f64| record.placed.iter().find(|p| time >= p.out_start && time < p.out_end()).map(|p| p.span.segment);
    let mut unexpected = Vec::new();
    for (start, end) in &silences {
        let segment = segment_at((start + end) / 2.0);
        let described = segment.and_then(|s| segment_labels.iter().find(|(index, _, _)| *index == s));
        match described {
            Some((_, _, true)) => {}
            Some((index, label, false)) => unexpected.push(format!(
                "{}-{} ({:.1} s) in S{} {label}",
                clock(*start),
                clock(*end),
                end - start,
                index + 1
            )),
            None => unexpected.push(format!("{}-{} ({:.1} s)", clock(*start), clock(*end), end - start)),
        }
    }
    let _ =
        writeln!(out, "Silences of 1.2 s or more: {} ({} inside speech segments).", silences.len(), unexpected.len());
    for line in unexpected.iter().take(15) {
        let _ = writeln!(out, "  - {line}");
    }

    if problems.is_empty() {
        out.push_str("No technical problems found.\n");
    } else {
        let _ = writeln!(out, "Problems:");
        for problem in problems {
            let _ = writeln!(out, "  - {problem}");
        }
    }
    Ok(out)
}
