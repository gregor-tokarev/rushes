//! Document-level undo history across blocks.

use std::ops::Range;
use std::rc::Rc;

use rushes_core::{Block, BlockId};

const MAX_STEPS: usize = 500;

pub(super) type Focus = Option<(BlockId, Range<usize>)>;

#[derive(Clone, Debug)]
pub(super) struct Snapshot {
    pub blocks: Rc<Vec<Block>>,
    pub focus: Focus,
}

#[derive(Clone, Debug)]
struct Step {
    before: Snapshot,
    after: Snapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Typing {
    Insert,
    Delete,
}

pub(super) struct DocumentHistory {
    undos: Vec<Step>,
    redos: Vec<Step>,
    base: Snapshot,
    typing: Option<(BlockId, Typing)>,
}

impl DocumentHistory {
    pub fn new(blocks: Vec<Block>) -> Self {
        Self {
            undos: Vec::new(),
            redos: Vec::new(),
            base: Snapshot { blocks: Rc::new(blocks), focus: None },
            typing: None,
        }
    }

    pub fn set_focus(&mut self, focus: Focus) {
        self.base.focus = focus;
    }

    pub fn focus(&self) -> &Focus {
        &self.base.focus
    }

    pub fn record(&mut self, blocks: &[Block], focus: Focus) {
        self.typing = None;
        if *self.base.blocks == blocks {
            self.base.focus = focus;
            return;
        }
        self.push(blocks, focus);
    }

    pub fn record_text(&mut self, blocks: &[Block], focus: Focus, typing: Option<(BlockId, Typing)>, word_start: bool) {
        let Some(typing) = typing else {
            self.record(blocks, focus);
            return;
        };
        let extends = self.typing == Some(typing)
            && !word_start
            && self.undos.last().is_some_and(|step| step.after.focus == self.base.focus);
        if extends && let Some(step) = self.undos.last_mut() {
            let after = Snapshot { blocks: Rc::new(blocks.to_vec()), focus };
            step.after = after.clone();
            self.base = after;
            self.redos.clear();
            return;
        }
        if *self.base.blocks == blocks {
            return;
        }
        self.push(blocks, focus);
        self.typing = Some(typing);
    }

    fn push(&mut self, blocks: &[Block], focus: Focus) {
        let after = Snapshot { blocks: Rc::new(blocks.to_vec()), focus };
        let before = std::mem::replace(&mut self.base, after.clone());
        self.undos.push(Step { before, after });
        let excess = self.undos.len().saturating_sub(MAX_STEPS);
        self.undos.drain(..excess);
        self.redos.clear();
    }

    pub fn undo(&mut self) -> Option<Snapshot> {
        let step = self.undos.pop()?;
        self.base = step.before.clone();
        self.redos.push(step);
        self.typing = None;
        Some(self.base.clone())
    }

    pub fn redo(&mut self) -> Option<Snapshot> {
        let step = self.redos.pop()?;
        self.base = step.after.clone();
        self.undos.push(step);
        self.typing = None;
        Some(self.base.clone())
    }
}
