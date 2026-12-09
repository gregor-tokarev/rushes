//! Block-level Markdown shortcuts and multi-line paste.

use rushes_core::document::{from_markdown, quote_marker};
use rushes_core::{Block, BlockKind};

use super::blocks::MAX_INDENT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub kind: BlockKind,
    pub checked: bool,
    pub marker_len: usize,
}

pub fn detect_shortcut(text: &str, cursor: usize) -> Option<Shortcut> {
    let typed = text.get(..cursor)?;
    let shortcut = |kind, checked| Some(Shortcut { kind, checked, marker_len: cursor });
    match typed {
        "# " => shortcut(BlockKind::Heading1, false),
        "## " => shortcut(BlockKind::Heading2, false),
        "### " => shortcut(BlockKind::Heading3, false),
        "- " | "* " | "+ " => shortcut(BlockKind::Bulleted, false),
        "[] " | "[ ] " => shortcut(BlockKind::Todo, false),
        "[x] " | "[X] " => shortcut(BlockKind::Todo, true),
        "> " => shortcut(BlockKind::Quote, false),
        "!! " => shortcut(BlockKind::Callout, false),
        "```" => shortcut(BlockKind::Code, false),
        "---" if text == "---" => shortcut(BlockKind::Divider, false),
        _ if is_ordered_marker(typed) => shortcut(BlockKind::Numbered, false),
        _ => None,
    }
}

fn is_ordered_marker(typed: &str) -> bool {
    typed
        .strip_suffix(". ")
        .is_some_and(|digits| !digits.is_empty() && digits.len() <= 3 && digits.bytes().all(|b| b.is_ascii_digit()))
}

pub fn detect_quote_marker(text: &str, cursor: usize) -> Option<Shortcut> {
    let marker = text.get(..cursor)?.strip_suffix(' ')?;
    let (kind, len) = quote_marker(marker)?;
    (len == marker.len()).then_some(Shortcut { kind, checked: false, marker_len: cursor })
}

pub fn parse_pasted(text: &str) -> Vec<Block> {
    let mut blocks = from_markdown(text);
    for block in &mut blocks {
        block.indent = block.indent.min(MAX_INDENT);
    }
    blocks
}

pub fn is_list(kind: BlockKind) -> bool {
    matches!(kind, BlockKind::Bulleted | BlockKind::Numbered | BlockKind::Todo)
}
