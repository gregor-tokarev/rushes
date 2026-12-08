//! Document logic: script statistics, outline, Markdown import/export and teleprompter text.

use crate::model::{Block, BlockId, BlockKind};

/// Speaking rate used for runtime estimates, in words per minute.
pub const DEFAULT_WPM: u32 = 150;

const TALKING_POINT_MARK: &str = "[Talking point]";

/// Words read aloud: spoken block kinds only, inline Markdown stripped.
pub fn spoken_word_count(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .filter(|block| block.kind.is_spoken())
        .map(|block| {
            strip_inline_markdown(&block.text)
                .split_whitespace()
                .filter(|word| word.chars().any(char::is_alphanumeric))
                .count()
        })
        .sum()
}

pub fn estimated_runtime_secs(blocks: &[Block], wpm: u32) -> u32 {
    runtime_secs_for_words(spoken_word_count(blocks), wpm)
}

pub fn runtime_secs_for_words(words: usize, wpm: u32) -> u32 {
    if wpm == 0 {
        return 0;
    }
    let secs = (words as u64 * 60 + u64::from(wpm) / 2) / u64::from(wpm);
    u32::try_from(secs).unwrap_or(u32::MAX)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineItem {
    pub block_id: BlockId,
    pub level: u8,
    pub text: String,
}

/// Non-empty headings in document order.
pub fn outline(blocks: &[Block]) -> Vec<OutlineItem> {
    blocks
        .iter()
        .filter_map(|block| {
            let level = match block.kind {
                BlockKind::Heading1 => 1,
                BlockKind::Heading2 => 2,
                BlockKind::Heading3 => 3,
                _ => return None,
            };
            let text = strip_inline_markdown(&block.text).trim().to_string();
            (!text.is_empty()).then_some(OutlineItem { block_id: block.id, level, text })
        })
        .collect()
}

/// Spoken blocks plus talking points marked `[Talking point]`, inline Markdown stripped.
pub fn teleprompter_text(blocks: &[Block]) -> String {
    blocks
        .iter()
        .filter(|block| block.kind.is_spoken() || block.kind == BlockKind::TalkingPoint)
        .filter_map(|block| {
            let text = strip_inline_markdown(&block.text).trim().to_string();
            match block.kind {
                _ if text.is_empty() => None,
                BlockKind::TalkingPoint => Some(format!("{TALKING_POINT_MARK} {text}")),
                _ => Some(text),
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

// ---------------------------------------------------------------------------
// Markdown export & import
// ---------------------------------------------------------------------------

pub fn to_markdown(blocks: &[Block]) -> String {
    let mut out = String::new();
    let mut numbering: Vec<u32> = Vec::new();
    let mut prev_list = false;

    for block in blocks {
        if block.kind == BlockKind::Paragraph && block.text.trim().is_empty() {
            continue;
        }
        let is_list = matches!(block.kind, BlockKind::Bulleted | BlockKind::Numbered | BlockKind::Todo);
        if !out.is_empty() {
            out.push_str(if is_list && prev_list { "\n" } else { "\n\n" });
        }
        prev_list = is_list;

        let number = if is_list {
            let level = usize::from(block.indent);
            numbering.resize(level + 1, 0);
            numbering[level] = if block.kind == BlockKind::Numbered { numbering[level] + 1 } else { 0 };
            numbering[level]
        } else {
            numbering.clear();
            0
        };
        write_block(&mut out, block, number);
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

fn write_block(out: &mut String, block: &Block, number: u32) {
    let pad = "  ".repeat(usize::from(block.indent));
    let text = block.text.as_str();
    match block.kind {
        BlockKind::Paragraph => out.push_str(text),
        BlockKind::Heading1 | BlockKind::Heading2 | BlockKind::Heading3 => {
            let hashes = match block.kind {
                BlockKind::Heading1 => "#",
                BlockKind::Heading2 => "##",
                _ => "###",
            };
            let line = text.split('\n').map(str::trim).collect::<Vec<_>>().join(" ");
            push_line(out, hashes, &line);
        }
        BlockKind::Bulleted => write_list_item(out, &format!("{pad}-"), text, &format!("{pad}  ")),
        BlockKind::Numbered => {
            let marker = format!("{pad}{number}.");
            write_list_item(out, &marker, text, &" ".repeat(marker.len() + 1));
        }
        BlockKind::Todo => {
            let marker = format!("{pad}- [{}]", if block.checked { 'x' } else { ' ' });
            write_list_item(out, &marker, text, &format!("{pad}  "));
        }
        BlockKind::Quote | BlockKind::Callout | BlockKind::TalkingPoint | BlockKind::BRoll | BlockKind::OnScreen => {
            let marker = match block.kind {
                BlockKind::Callout => "> [!note]",
                BlockKind::TalkingPoint => "> [!talkingpoint]",
                BlockKind::BRoll => "> [!broll]",
                BlockKind::OnScreen => "> [!onscreen]",
                _ => ">",
            };
            for (index, line) in text.split('\n').enumerate() {
                if index > 0 {
                    out.push('\n');
                }
                push_line(out, if index == 0 { marker } else { ">" }, line);
            }
        }
        BlockKind::Code => {
            out.push_str("```\n");
            if !text.is_empty() {
                out.push_str(text);
                out.push('\n');
            }
            out.push_str("```");
        }
        BlockKind::Divider => out.push_str("---"),
    }
}

fn write_list_item(out: &mut String, marker: &str, text: &str, continuation: &str) {
    let mut lines = text.split('\n');
    push_line(out, marker, lines.next().unwrap_or_default());
    for line in lines {
        out.push('\n');
        if !line.is_empty() {
            out.push_str(continuation);
            out.push_str(line);
        }
    }
}

fn push_line(out: &mut String, prefix: &str, text: &str) {
    out.push_str(prefix);
    if !text.is_empty() {
        if !prefix.is_empty() {
            out.push(' ');
        }
        out.push_str(text);
    }
}

/// Recognises `[!note]`, `[!talkingpoint]`, `[!broll]`, `[!onscreen]` callout prefixes.
pub fn quote_marker(text: &str) -> Option<(BlockKind, usize)> {
    let (name, _) = text.strip_prefix("[!")?.split_once(']')?;
    let kind = match name.to_ascii_lowercase().as_str() {
        "talkingpoint" | "talking-point" | "point" => BlockKind::TalkingPoint,
        "broll" | "b-roll" => BlockKind::BRoll,
        "onscreen" | "on-screen" => BlockKind::OnScreen,
        "note" | "tip" | "info" | "important" | "warning" | "caution" => BlockKind::Callout,
        _ => return None,
    };
    Some((kind, "[!".len() + name.len() + "]".len()))
}

enum BlockStart<'a> {
    Heading(BlockKind, &'a str),
    Divider,
    Fence(usize),
    ListItem { kind: BlockKind, checked: bool, text: &'a str },
    Quote(&'a str),
}

fn block_start(content: &str) -> Option<BlockStart<'_>> {
    let hashes = content.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &content[hashes..];
        if rest.is_empty() || rest.starts_with([' ', '\t']) {
            let kind = match hashes {
                1 => BlockKind::Heading1,
                2 => BlockKind::Heading2,
                _ => BlockKind::Heading3,
            };
            return Some(BlockStart::Heading(kind, rest.trim()));
        }
    }
    if let Some(m) = content.chars().next().filter(|c| matches!(c, '-' | '*' | '_'))
        && content.chars().all(|c| c == m || c == ' ' || c == '\t')
        && content.chars().filter(|&c| c == m).count() >= 3
    {
        return Some(BlockStart::Divider);
    }
    let ticks = content.bytes().take_while(|&b| b == b'`').count();
    if ticks >= 3 && !content[ticks..].contains('`') {
        return Some(BlockStart::Fence(ticks));
    }
    if let Some(rest) = content.strip_prefix('>') {
        return Some(BlockStart::Quote(rest.strip_prefix(' ').unwrap_or(rest)));
    }
    if let Some(rest) = content.strip_prefix(['-', '*', '+'])
        && (rest.is_empty() || rest.starts_with([' ', '\t']))
    {
        let text = rest.trim_start();
        if let Some(after) = text.strip_prefix("[ ]")
            && (after.is_empty() || after.starts_with([' ', '\t']))
        {
            return Some(BlockStart::ListItem { kind: BlockKind::Todo, checked: false, text: after.trim_start() });
        }
        if let Some(after) = text.strip_prefix("[x]").or_else(|| text.strip_prefix("[X]"))
            && (after.is_empty() || after.starts_with([' ', '\t']))
        {
            return Some(BlockStart::ListItem { kind: BlockKind::Todo, checked: true, text: after.trim_start() });
        }
        return Some(BlockStart::ListItem { kind: BlockKind::Bulleted, checked: false, text });
    }
    let digits = content.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&digits)
        && let Some(rest) = content[digits..].strip_prefix(['.', ')'])
        && (rest.is_empty() || rest.starts_with([' ', '\t']))
    {
        return Some(BlockStart::ListItem { kind: BlockKind::Numbered, checked: false, text: rest.trim_start() });
    }
    None
}

pub fn from_markdown(markdown: &str) -> Vec<Block> {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut blocks = Vec::new();
    let mut open: Option<Block> = None;
    let mut index = 0;

    while index < lines.len() {
        let line = lines[index];
        index += 1;
        let content = line.trim();
        if content.is_empty() {
            blocks.extend(open.take());
            continue;
        }
        if let Some(block) = open.as_mut().filter(|b| {
            matches!(
                b.kind,
                BlockKind::Quote | BlockKind::Callout | BlockKind::TalkingPoint | BlockKind::BRoll | BlockKind::OnScreen
            )
        }) && let Some(rest) = content.strip_prefix('>')
        {
            append_line(block, rest.strip_prefix(' ').unwrap_or(rest));
            continue;
        }
        let Some(start) = block_start(content) else {
            match open.as_mut() {
                Some(block) => append_line(block, content),
                None => open = Some(Block::paragraph(content)),
            }
            continue;
        };

        blocks.extend(open.take());
        match start {
            BlockStart::Heading(kind, text) => blocks.push(Block::new(kind, text)),
            BlockStart::Divider => blocks.push(Block::new(BlockKind::Divider, "")),
            BlockStart::Fence(ticks) => {
                let mut code = Vec::new();
                while index < lines.len() {
                    let l = lines[index];
                    index += 1;
                    let trimmed = l.trim();
                    if trimmed.len() >= ticks && trimmed.bytes().all(|b| b == b'`') {
                        break;
                    }
                    code.push(l);
                }
                blocks.push(Block::new(BlockKind::Code, code.join("\n")));
            }
            BlockStart::ListItem { kind, checked, text } => {
                let spaces = line.chars().take_while(|c| *c == ' ' || *c == '\t').map(|c| if c == '\t' { 2 } else { 1 }).sum::<usize>();
                let indent = u8::try_from(spaces / 2).unwrap_or(u8::MAX);
                open = Some(Block { checked, indent, ..Block::new(kind, text) });
            }
            BlockStart::Quote(rest) => {
                let (kind, text) = match quote_marker(rest) {
                    Some((kind, len)) => (kind, rest[len..].trim_start()),
                    None => (BlockKind::Quote, rest),
                };
                open = Some(Block::new(kind, text));
            }
        }
    }
    blocks.extend(open);
    blocks
}

fn append_line(block: &mut Block, line: &str) {
    if !block.text.is_empty() {
        block.text.push('\n');
    }
    block.text.push_str(line);
}

// ---------------------------------------------------------------------------
// Inline Markdown stripping
// ---------------------------------------------------------------------------

/// Strips inline Markdown (`**bold**`, `*italic*`, `` `code` ``, `[label](url)`, escapes).
pub fn strip_inline_markdown(text: &str) -> String {
    if !text.contains(['*', '_', '`', '[', '\\']) {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' if chars.get(i + 1).is_some_and(char::is_ascii_punctuation) => {
                out.push(chars[i + 1]);
                i += 2;
            }
            '`' => {
                let ticks = chars[i..].iter().take_while(|&&c| c == '`').count();
                if let Some(close) = find_exact_backticks(&chars, i + ticks, ticks) {
                    out.extend(&chars[i + ticks..close]);
                    i = close + ticks;
                } else {
                    out.extend(&chars[i..i + ticks]);
                    i += ticks;
                }
            }
            '[' => {
                if let Some(close_bracket) = chars[i + 1..].iter().position(|&c| c == ']').map(|p| i + 1 + p)
                    && chars.get(close_bracket + 1) == Some(&'(')
                    && let Some(close_paren) = chars[close_bracket + 2..].iter().position(|&c| c == ')').map(|p| close_bracket + 2 + p)
                {
                    let label: String = chars[i + 1..close_bracket].iter().collect();
                    out.push_str(&strip_inline_markdown(&label));
                    i = close_paren + 1;
                } else {
                    out.push('[');
                    i += 1;
                }
            }
            c @ ('*' | '_') => {
                let run = chars[i..].iter().take_while(|&&ch| ch == c).count();
                let prev_alnum = i > 0 && chars[i - 1].is_alphanumeric();
                let next_alnum = chars.get(i + run).is_some_and(|ch| ch.is_alphanumeric());
                if c == '_' && prev_alnum && next_alnum {
                    out.extend(&chars[i..i + run]);
                    i += run;
                } else if run <= 3 && chars.get(i + run).is_some_and(|ch| !ch.is_whitespace())
                    && let Some(close) = find_delim_close(&chars, i + run, c, run)
                {
                    let inner: String = chars[i + run..close].iter().collect();
                    out.push_str(&strip_inline_markdown(&inner));
                    i = close + run;
                } else {
                    out.extend(&chars[i..i + run]);
                    i += run;
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

fn find_exact_backticks(chars: &[char], mut i: usize, ticks: usize) -> Option<usize> {
    while i < chars.len() {
        if chars[i] == '`' {
            let run = chars[i..].iter().take_while(|&&c| c == '`').count();
            if run == ticks {
                return Some(i);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

fn find_delim_close(chars: &[char], mut i: usize, delim: char, run: usize) -> Option<usize> {
    while i + run <= chars.len() {
        if chars[i] == delim {
            let len = chars[i..].iter().take_while(|&&c| c == delim).count();
            let prev_ws = i == 0 || chars[i - 1].is_whitespace();
            if len >= run && !prev_ws {
                return Some(i);
            }
            i += len;
        } else {
            i += 1;
        }
    }
    None
}
