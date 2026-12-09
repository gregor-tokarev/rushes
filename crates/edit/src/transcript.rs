//! Word-level transcripts and the phrase view the agent reads.

use std::fmt::Write as _;
use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::error::{EditError, Result};

pub const PHRASE_GAP: f64 = 0.5;
const RETAKE_WINDOW: f64 = 120.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub text: String,
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub event: bool,
    #[serde(default)]
    pub speaker: Option<String>,
}

impl Word {
    pub fn is_filler(&self) -> bool {
        !self.event && is_filler(&self.text)
    }

    pub fn is_cut_off(&self) -> bool {
        let text = self.text.trim_end_matches(['.', ',', '!', '?', '…', ':', ';', '"', '»', ')']);
        text.ends_with("--") || (text.ends_with('-') && text.chars().rev().nth(1).is_some_and(char::is_alphanumeric))
    }

    pub fn ends_sentence(&self) -> bool {
        self.text.trim_end_matches(['"', '»', ')', '\'']).ends_with(['.', '?', '!', '…'])
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    pub language: Option<String>,
    pub words: Vec<Word>,
}

impl Transcript {
    pub fn from_scribe(json: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Scribe {
            language_code: Option<String>,
            #[serde(default)]
            words: Vec<ScribeWord>,
        }
        #[derive(Deserialize)]
        struct ScribeWord {
            text: Option<String>,
            start: Option<f64>,
            end: Option<f64>,
            #[serde(rename = "type")]
            kind: Option<String>,
            speaker_id: Option<String>,
        }
        let scribe: Scribe = serde_json::from_slice(json)?;
        let mut words: Vec<Word> = scribe
            .words
            .into_iter()
            .filter_map(|word| {
                let event = match word.kind.as_deref() {
                    Some("spacing") => return None,
                    Some("audio_event") => true,
                    _ => false,
                };
                let text = word.text?.trim().to_owned();
                let (start, end) = (word.start?, word.end?);
                (!text.is_empty()).then_some(Word { text, start, end: end.max(start), event, speaker: word.speaker_id })
            })
            .collect();
        words.sort_by(|a, b| a.start.total_cmp(&b.start));
        Ok(Self { language: scribe.language_code, words })
    }

    pub fn speech(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().filter(|(_, w)| !w.event).map(|(i, _)| i)
    }
}

pub fn is_filler(text: &str) -> bool {
    let word: String = text
        .chars()
        .filter(|c| c.is_alphabetic() || *c == '-')
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .trim_matches('-')
        .to_owned();
    if word.is_empty() {
        return false;
    }
    const EXACT: [&str; 14] = ["um", "umm", "uh", "uhm", "uhh", "erm", "er", "hmm", "hm", "mm", "mmm", "эм", "э", "хм"];
    if EXACT.contains(&word.as_str()) {
        return true;
    }
    let letters: Vec<char> = word.chars().filter(|c| *c != '-').collect();
    let all_same = letters.windows(2).all(|pair| pair[0] == pair[1]);
    let held = matches!(letters.first(), Some('э' | 'а' | 'м' | 'e' | 'a' | 'm' | 'u' | 'ы'));
    all_same && held && letters.len() >= 2
}

#[derive(Clone, Debug, PartialEq)]
pub struct Phrase {
    pub id: String,
    pub words: Range<usize>,
    pub start: f64,
    pub end: f64,
    pub gap_before: f64,
    pub events_before: Vec<usize>,
}

pub fn phrases(take: &str, transcript: &Transcript) -> Vec<Phrase> {
    let words = &transcript.words;
    let mut phrases: Vec<Phrase> = Vec::new();
    let mut current: Option<(usize, usize)> = None;
    let mut pending_events = Vec::new();
    let mut previous_end = 0.0;
    let push = |phrases: &mut Vec<Phrase>, (first, last): (usize, usize), events: Vec<usize>, previous_end: f64| {
        phrases.push(Phrase {
            id: format!("{take}{}", phrases.len() + 1),
            words: first..last + 1,
            start: words[first].start,
            end: words[last].end,
            gap_before: (words[first].start - previous_end).max(0.0),
            events_before: events,
        });
    };
    for (index, word) in words.iter().enumerate() {
        if word.event {
            if current.is_none() {
                pending_events.push(index);
            }
            continue;
        }
        match current {
            Some((first, last)) => {
                let gap = word.start - words[last].end;
                let new_speaker =
                    word.speaker.is_some() && words[last].speaker.is_some() && word.speaker != words[last].speaker;
                if gap >= PHRASE_GAP || new_speaker {
                    let events: Vec<usize> = (last + 1..index).filter(|i| words[*i].event).collect();
                    push(&mut phrases, (first, last), std::mem::take(&mut pending_events), previous_end);
                    previous_end = words[last].end;
                    pending_events = events;
                    current = Some((index, index));
                } else {
                    current = Some((first, index));
                }
            }
            None => current = Some((index, index)),
        }
    }
    if let Some(range) = current {
        push(&mut phrases, range, pending_events, previous_end);
    }
    phrases
}

pub fn retakes(transcript: &Transcript, phrases: &[Phrase]) -> Vec<(usize, usize)> {
    let mut tokens: Vec<(String, f64, usize)> = Vec::new();
    for (phrase_index, phrase) in phrases.iter().enumerate() {
        for word in &transcript.words[phrase.words.clone()] {
            if word.event || word.is_filler() {
                continue;
            }
            let token = normalise(&word.text);
            if !token.is_empty() {
                tokens.push((token, word.start, phrase_index));
            }
        }
    }
    let mut pairs = Vec::new();
    let mut p = 0;
    while p < tokens.len() {
        let mut best: Option<(usize, usize)> = None;
        let mut q = p + 1;
        while q < tokens.len() && tokens[q].1 - tokens[p].1 <= RETAKE_WINDOW {
            let mut length = 0;
            while q + length < tokens.len() && p + length < q && tokens[p + length].0 == tokens[q + length].0 {
                length += 1;
            }
            let chars: usize = tokens[p..p + length].iter().map(|t| t.0.chars().count()).sum();
            let counts = length >= 4 || (length >= 3 && chars >= 14) || (length >= 2 && chars >= 16);
            if counts && best.is_none_or(|(_, best_len)| length > best_len) {
                best = Some((q, length));
            }
            q += 1;
        }
        match best {
            Some((q, length)) => {
                let pair = (tokens[p].2, tokens[q].2);
                if pair.0 != pair.1 && !pairs.contains(&pair) {
                    pairs.push(pair);
                }
                p += length;
            }
            None => p += 1,
        }
    }
    pairs
}

pub(crate) fn normalise(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .map(|c| if c == 'ё' { 'е' } else { c })
        .collect()
}

pub struct TakeView {
    pub take: String,
    pub transcript: Transcript,
    pub phrases: Vec<Phrase>,
    pub said_again: Vec<Vec<usize>>,
}

impl TakeView {
    pub fn new(take: &str, transcript: Transcript) -> Self {
        let phrases = phrases(take, &transcript);
        let mut said_again = vec![Vec::new(); phrases.len()];
        for (earlier, later) in retakes(&transcript, &phrases) {
            said_again[earlier].push(later);
        }
        Self { take: take.to_owned(), transcript, phrases, said_again }
    }

    pub fn phrase_index(&self, id: &str) -> Result<usize> {
        let id = id.trim();
        self.phrases.iter().position(|p| p.id.eq_ignore_ascii_case(id)).ok_or_else(|| {
            EditError::invalid(format!(
                "no phrase “{id}” in take {}: its phrases are {}1 to {}",
                self.take,
                self.take,
                self.phrases.last().map_or("none", |p| p.id.as_str())
            ))
        })
    }

    pub fn line(&self, index: usize, pause_note: Option<&str>) -> String {
        let phrase = &self.phrases[index];
        let words = &self.transcript.words;
        let mut line = format!("{:<6} {:>7.2}-{:<7.2}", phrase.id, phrase.start, phrase.end);
        if phrase.gap_before >= 1.0 {
            let _ = write!(line, " +{:.1}s", phrase.gap_before);
        }
        for event in &phrase.events_before {
            let _ = write!(line, " {}", words[*event].text);
        }
        if let Some(note) = pause_note {
            let _ = write!(line, " ({note})");
        }
        line.push_str("  ");
        let mut cut_off = false;
        for idx in phrase.words.clone() {
            let word = &words[idx];
            if idx > phrase.words.start {
                line.push(' ');
            }
            if word.is_filler() {
                let _ = write!(line, "~{}~", word.text);
            } else {
                line.push_str(&word.text);
            }
            cut_off |= word.is_cut_off();
        }
        let mut hints = Vec::new();
        if cut_off {
            hints.push("false start".to_owned());
        }
        if !self.said_again[index].is_empty() {
            let later: Vec<&str> = self.said_again[index].iter().map(|i| self.phrases[*i].id.as_str()).collect();
            hints.push(format!("said again in {}", later.join(", ")));
        }
        if !hints.is_empty() {
            let _ = write!(line, "  {{{}}}", hints.join("; "));
        }
        line
    }

    pub fn word_lines(&self, index: usize) -> String {
        let phrase = &self.phrases[index];
        let mut out = format!("{} words:\n", phrase.id);
        for (n, word) in self.transcript.words[phrase.words.clone()].iter().enumerate() {
            let _ = writeln!(out, "  {n:>3} {:>7.2}-{:<7.2} {}", word.start, word.end, word.text);
        }
        out
    }

    pub fn text(&self, words: impl IntoIterator<Item = usize>) -> String {
        let mut text = String::new();
        for word in words.into_iter().map(|i| &self.transcript.words[i]) {
            if word.event || word.is_filler() {
                continue;
            }
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&word.text);
        }
        text
    }
}
