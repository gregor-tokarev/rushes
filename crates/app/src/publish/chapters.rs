//! YouTube chapters estimated from the script: one per Heading 2.

use std::ops::Range;

use rushes_core::document::{runtime_secs_for_words, spoken_word_count, strip_inline_markdown};
use rushes_core::{Block, BlockKind};

pub const CHAPTERS_HEADING: &str = "Chapters:";
const MIN_CHAPTER_SECS: u32 = 10;
pub const MIN_CHAPTERS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chapter {
    pub start_secs: u32,
    pub title: String,
}

pub fn chapters(blocks: &[Block], wpm: u32) -> Vec<Chapter> {
    let mut out: Vec<Chapter> = Vec::new();
    let mut words = 0;
    for block in blocks {
        if block.kind == BlockKind::Heading2 {
            let title = strip_inline_markdown(&block.text).trim().to_owned();
            if title.is_empty() {
                continue;
            }
            let start_secs = runtime_secs_for_words(words, wpm);
            if out.is_empty() && start_secs > 0 {
                out.push(Chapter { start_secs: 0, title: "Intro".to_owned() });
            }
            match out.last_mut() {
                Some(last) if start_secs < last.start_secs + MIN_CHAPTER_SECS => last.title = title,
                _ => out.push(Chapter { start_secs, title }),
            }
        } else {
            words += spoken_word_count(std::slice::from_ref(block));
        }
    }
    out
}

pub fn chapters_text(chapters: &[Chapter]) -> String {
    let mut text = CHAPTERS_HEADING.to_owned();
    for chapter in chapters {
        text.push('\n');
        text.push_str(&timestamp(chapter.start_secs));
        text.push(' ');
        text.push_str(&chapter.title);
    }
    text
}

pub fn chapter_span(description: &str) -> Option<Range<usize>> {
    let start = description.find(CHAPTERS_HEADING)?;
    let end = description[start..].find("\n\n").map_or(description.len(), |offset| start + offset);
    Some(start..start + description[start..end].trim_end().len())
}

pub fn insert_chapters(description: &str, chapters: &str) -> String {
    if let Some(span) = chapter_span(description) {
        return format!("{}{chapters}{}", &description[..span.start], &description[span.end..]);
    }
    let body = description.trim_end();
    if body.is_empty() { chapters.to_owned() } else { format!("{body}\n\n{chapters}") }
}

pub fn timestamp(secs: u32) -> String {
    crate::ui::format_duration(f64::from(secs))
}
