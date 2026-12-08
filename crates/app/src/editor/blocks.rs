//! Structural edits on a document's block list.

use std::ops::Range;

use rushes_core::{Block, BlockId, BlockKind};

use super::markdown::is_list;

pub const MAX_INDENT: u8 = 3;

pub fn position(blocks: &[Block], id: BlockId) -> Option<usize> {
    blocks.iter().position(|block| block.id == id)
}

pub fn exits_when_empty(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Bulleted
            | BlockKind::Numbered
            | BlockKind::Todo
            | BlockKind::Quote
            | BlockKind::Callout
            | BlockKind::TalkingPoint
            | BlockKind::BRoll
            | BlockKind::OnScreen
    )
}

pub fn continuation(block: &Block, text: impl Into<String>) -> Block {
    let mut next = Block::paragraph(text);
    if is_list(block.kind) {
        next.kind = block.kind;
        next.indent = block.indent;
    } else if block.kind == BlockKind::TalkingPoint {
        next.kind = block.kind;
    }
    next
}

pub fn split(blocks: &mut Vec<Block>, ix: usize, at: usize) -> usize {
    let tail = blocks[ix].text.split_off(at);
    let next = continuation(&blocks[ix], tail);
    blocks.insert(ix + 1, next);
    ix + 1
}

pub fn paste(blocks: &mut Vec<Block>, ix: usize, selection: Range<usize>, mut pasted: Vec<Block>) -> (usize, usize) {
    let target = blocks[ix].clone();
    let (before, after) = (&target.text[..selection.start], &target.text[selection.end..]);
    let mut kept = Vec::with_capacity(pasted.len() + 2);
    if before.is_empty() && (target.kind == BlockKind::Paragraph || after.is_empty()) {
        let first = pasted.remove(0);
        kept.push(Block { id: target.id, ..first });
    } else if pasted[0].kind == BlockKind::Paragraph {
        let first = pasted.remove(0);
        kept.push(Block { text: format!("{before}{}", first.text), ..target.clone() });
    } else if !before.is_empty() {
        kept.push(Block { text: before.to_owned(), ..target.clone() });
    }
    let dropped_target = kept.is_empty();
    kept.extend(pasted);

    let last = kept.last_mut().expect("at least one pasted block");
    let caret = if after.is_empty() {
        if !last.kind.has_text() {
            kept.push(Block::paragraph(""));
        }
        (kept.len() - 1, kept.last().map_or(0, |block| block.text.len()))
    } else if last.kind == target.kind {
        let offset = last.text.len();
        last.text.push_str(after);
        (kept.len() - 1, offset)
    } else {
        let id = if dropped_target { target.id } else { BlockId::new() };
        let checked = dropped_target && target.checked;
        kept.push(Block { id, text: after.to_owned(), checked, ..target });
        (kept.len() - 1, 0)
    };
    blocks.splice(ix..=ix, kept);
    (ix + caret.0, caret.1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Merge {
    Joined { into: usize, offset: usize },
    RemovedDivider,
}

pub fn merge_into_previous(blocks: &mut Vec<Block>, ix: usize) -> Option<Merge> {
    let previous = ix.checked_sub(1)?;
    if blocks[previous].kind == BlockKind::Divider {
        blocks.remove(previous);
        return Some(Merge::RemovedDivider);
    }
    let removed = blocks.remove(ix);
    let offset = blocks[previous].text.len();
    blocks[previous].text.push_str(&removed.text);
    Some(Merge::Joined { into: previous, offset })
}

pub fn merge_next_into(blocks: &mut Vec<Block>, ix: usize) -> Option<Merge> {
    let next = blocks.get(ix + 1)?;
    if next.kind == BlockKind::Divider {
        blocks.remove(ix + 1);
        return Some(Merge::RemovedDivider);
    }
    let removed = blocks.remove(ix + 1);
    let offset = blocks[ix].text.len();
    blocks[ix].text.push_str(&removed.text);
    Some(Merge::Joined { into: ix, offset })
}

pub fn move_block(blocks: &mut Vec<Block>, from: usize, before: usize) -> usize {
    let block = blocks.remove(from);
    let to = if before > from { before - 1 } else { before };
    blocks.insert(to, block);
    to
}

pub fn duplicate(blocks: &mut Vec<Block>, ix: usize) -> usize {
    let copy = Block { id: BlockId::new(), ..blocks[ix].clone() };
    blocks.insert(ix + 1, copy);
    ix + 1
}

pub fn indent(blocks: &mut [Block], ix: usize, delta: i8) -> bool {
    if !is_list(blocks[ix].kind) {
        return false;
    }
    let limit = match ix.checked_sub(1).map(|previous| &blocks[previous]) {
        Some(previous) if is_list(previous.kind) => previous.indent.saturating_add(1).min(MAX_INDENT),
        _ => 0,
    };
    let current = blocks[ix].indent;
    let target = if delta > 0 { current.saturating_add(1).min(limit).max(current) } else { current.saturating_sub(1) };
    if target == current {
        return false;
    }
    blocks[ix].indent = target;
    true
}

pub fn convert(block: &mut Block, kind: BlockKind) {
    block.kind = kind;
    if !is_list(kind) {
        block.indent = 0;
    }
    if kind != BlockKind::Todo {
        block.checked = false;
    }
    if !kind.has_text() {
        block.text.clear();
    }
}

pub fn numbering(blocks: &[Block]) -> Vec<usize> {
    let mut counters = [0usize; MAX_INDENT as usize + 1];
    blocks
        .iter()
        .map(|block| {
            let depth = if is_list(block.kind) { block.indent.min(MAX_INDENT) as usize } else { 0 };
            for counter in &mut counters[depth + 1..] {
                *counter = 0;
            }
            if block.kind == BlockKind::Numbered {
                counters[depth] += 1;
                counters[depth]
            } else {
                counters[depth] = 0;
                0
            }
        })
        .collect()
}

pub fn bullet(indent: u8) -> &'static str {
    ["•", "◦", "▪"][indent as usize % 3]
}
