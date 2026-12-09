//! The edit brief: what the creator asks the agent to do with the footage.

use rushes_core::settings::EditPreferences;
use rushes_core::{Block, BlockKind, Video, VideoFormat};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct BriefDraft {
    pub brief: String,
    pub preferences: EditPreferences,
    pub auto_approve: bool,
    pub edited: bool,
    pub source: String,
}

pub const COLOR_GRADES: [(&str, &str); 4] =
    [("none", "None"), ("subtle", "Subtle"), ("neutral_punch", "Neutral punch"), ("warm_cinematic", "Warm cinematic")];

const SCRIPT_CHARS: usize = 10_000;

pub fn color_grade_label(grade: &str) -> &str {
    COLOR_GRADES.iter().find(|(value, _)| *value == grade).map_or(grade, |(_, label)| label)
}

pub fn default_brief(video: &Video, script: &[Block], extra_instructions: &str) -> String {
    let title = video.title.trim();
    let phrase = match video.format {
        VideoFormat::LongForm => "a long-form YouTube video",
        VideoFormat::Short => "a YouTube Short (vertical, under 60 seconds)",
        VideoFormat::Livestream => "a cut-down of a livestream recording",
    };
    let mut brief = if title.is_empty() {
        format!("Edit this footage into {phrase}.\n")
    } else {
        format!("Edit “{title}” into {phrase}.\n")
    };
    if !video.hook.trim().is_empty() {
        brief.push_str(&format!("Hook: {}\n", video.hook.trim()));
    }

    let blocks: Vec<&Block> = script.iter().filter(|b| b.kind.has_text() && !b.text.trim().is_empty()).collect();
    if !blocks.is_empty() {
        brief.push_str("\nScript (what the creator meant to say; use it to choose the best takes and their order):\n");
        let talking_points = blocks.iter().any(|b| b.kind == BlockKind::TalkingPoint);
        if talking_points {
            brief.push_str(
                "[Talking point: …] lines are ideas the creator said in their own words: pick the takes that make each point.\n",
            );
        }
        if blocks.iter().any(|b| !b.kind.is_spoken() && b.kind != BlockKind::TalkingPoint) {
            brief.push_str("Lines in square brackets are non-spoken headings, cues and notes (B-roll, on-screen text).\n");
        }
        brief.push('\n');
        let lines: Vec<String> = blocks
            .into_iter()
            .map(|b| {
                let text = b.text.trim();
                if b.kind.is_spoken() { text.to_owned() } else { format!("[{}: {text}]", b.kind.label()) }
            })
            .collect();
        brief.push_str(&cap(&lines.join("\n\n"), SCRIPT_CHARS));
        brief.push('\n');
    }

    let extra = extra_instructions.trim();
    if !extra.is_empty() {
        brief.push_str("\nHouse style:\n");
        brief.push_str(extra);
        brief.push('\n');
    }
    brief
}

pub fn full_brief(notes: &str, preferences: &EditPreferences) -> String {
    let target = preferences.target_length.trim();
    let grade = preferences.color_grade.trim();
    let length_line = if target.is_empty() {
        "- Keep the natural length; tighten the pacing only.".to_owned()
    } else {
        format!("- Target length: {target}.")
    };
    let fillers_line = if preferences.remove_fillers {
        "- Remove filler words (“um”, “uh”), false starts, retakes and dead air."
    } else {
        "- Keep filler words and natural pauses."
    };
    let subs_line = if preferences.subtitles { "- Burn subtitles into the render." } else { "- No subtitles." };
    let grade_line = match grade {
        "" | "none" => "- No colour grade: keep the original look.".to_owned(),
        g => format!("- Colour grade: {}.", color_grade_label(g).to_lowercase()),
    };
    let prefs = format!("Edit preferences:\n{length_line}\n{fillers_line}\n{subs_line}\n{grade_line}\n");
    let notes = notes.trim();
    if notes.is_empty() { prefs } else { format!("{notes}\n\n{prefs}") }
}

fn cap(text: &str, max: usize) -> String {
    let Some((cut, _)) = text.char_indices().nth(max) else {
        return text.to_owned();
    };
    let head = &text[..cut];
    let boundary =
        head.rfind("\n\n").filter(|&at| at > head.len() / 2).or_else(|| head.rfind(char::is_whitespace)).unwrap_or(cut);
    format!("{}\n\n[The script continues; the rest is omitted here.]", head[..boundary].trim_end())
}
