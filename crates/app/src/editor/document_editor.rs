//! The document editor entity: block state, keyboard behavior and commands.

mod history;
mod render;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::input::{
    Backspace, Delete, Enter, Escape, IndentInline, InputEvent, MoveDown, MoveLeft, MoveRight, MoveUp, OutdentInline,
    Paste, Redo, TextareaState, Undo,
};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{
    App, AppContext as _, Bounds, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Pixels, Point,
    ScrollHandle, SharedString, Subscription, Window, point,
};
use rushes_core::{Block, BlockId, BlockKind, Document};

use self::history::{DocumentHistory, Focus, Snapshot, Typing};
use super::blocks::{self, Merge};
use super::inline::{Marker, toggle_marker};
use super::markdown::{Shortcut, detect_quote_marker, detect_shortcut, is_list, parse_pasted};
use super::slash::{self, BlockType};
use super::{OpenBlockMenu, ToggleBold, ToggleCode, ToggleItalic};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentEditorEvent {
    Changed,
}

pub struct DocumentEditor {
    document: Document,
    inputs: HashMap<BlockId, BlockInput>,
    history: DocumentHistory,
    focused: Option<BlockId>,
    slash: Option<SlashMenu>,
    block_menu: Option<BlockMenu>,
    drop_target: Option<DropTarget>,
    hovered: Option<BlockId>,
    row_bounds: Rc<RefCell<HashMap<BlockId, Bounds<Pixels>>>>,
    pending_reveal: Rc<Cell<Option<(BlockId, bool)>>>,
    scroll_handle: Option<ScrollHandle>,
    focus_handle: FocusHandle,
    _focus_out: Subscription,
    _focus_root: Subscription,
}

struct BlockInput {
    state: Entity<TextareaState>,
    _subscriptions: [Subscription; 2],
}

struct SlashMenu {
    block: BlockId,
    start: usize,
    query: String,
    selected: usize,
    scroll: ScrollHandle,
}

impl SlashMenu {
    fn new(block: BlockId, start: usize) -> Self {
        Self { block, start, query: String::new(), selected: 0, scroll: ScrollHandle::new() }
    }

    fn items(&self) -> Vec<&'static BlockType> {
        slash::filter(&self.query)
    }

    fn select(&mut self, ix: usize) {
        self.selected = ix;
        self.scroll.scroll_to_item(if ix == 0 { 0 } else { ix + 1 });
    }
}

struct BlockMenu {
    block: BlockId,
    menu: Entity<PopupMenu>,
    position: Point<Pixels>,
    restore_focus: Option<FocusHandle>,
    _subscription: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DropTarget {
    block: BlockId,
    after: bool,
}

#[derive(Clone)]
struct DraggedBlock {
    id: BlockId,
    label: SharedString,
}

#[derive(Clone, Copy, Debug)]
enum Caret {
    Start,
    End,
    At(usize),
}

impl EventEmitter<DocumentEditorEvent> for DocumentEditor {}

impl Focusable for DocumentEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl DocumentEditor {
    pub fn new(document: Document, window: &mut Window, cx: &mut Context<Self>) -> Self {
        super::bind_keys(cx);
        let focus_handle = cx.focus_handle();
        let focus_out = cx.on_focus_out(&focus_handle, window, |this, _, _, cx| {
            this.slash = None;
            this.focused = None;
            cx.notify();
        });
        let focus_root = cx.on_focus(&focus_handle, window, |this, _, _| {
            this.focused = None;
        });
        Self {
            history: DocumentHistory::new(document.blocks.clone()),
            document,
            inputs: HashMap::new(),
            focused: None,
            slash: None,
            block_menu: None,
            drop_target: None,
            hovered: None,
            row_bounds: Rc::default(),
            pending_reveal: Rc::default(),
            scroll_handle: None,
            focus_handle,
            _focus_out: focus_out,
            _focus_root: focus_root,
        }
    }

    pub fn document(&self, cx: &App) -> Document {
        let mut document = self.document.clone();
        if let Some(id) = self.focused
            && let Some(input) = self.inputs.get(&id)
            && let Some(block) = document.blocks.iter_mut().find(|block| block.id == id)
        {
            block.text = input.state.read(cx).value().to_string();
        }
        document
    }

    pub fn set_document(&mut self, document: Document, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.focus_handle.contains_focused(window, cx);
        self.history = DocumentHistory::new(document.blocks.clone());
        self.document = document;
        self.inputs.clear();
        self.slash = None;
        self.block_menu = None;
        self.drop_target = None;
        self.focused = None;
        if had_focus {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
    }

    pub fn set_scroll_handle(&mut self, handle: ScrollHandle) {
        self.scroll_handle = Some(handle);
    }

    pub fn focus_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.document.blocks.iter().find(|b| b.kind.has_text()) {
            Some(block) => self.focus_block(block.id, Caret::Start, window, cx),
            None => self.focus_end(window, cx),
        }
    }

    pub fn focus_block_start(&mut self, id: BlockId, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_block(id, Caret::Start, window, cx);
        self.pending_reveal.set(Some((id, true)));
    }

    pub fn focus_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let trailing = self
            .document
            .blocks
            .last()
            .filter(|block| block.kind == BlockKind::Paragraph && block.text.is_empty())
            .map(|block| block.id);
        let id = match trailing {
            Some(id) => id,
            None => {
                let block = Block::paragraph("");
                let id = block.id;
                self.document.blocks.push(block);
                self.changed(cx);
                id
            }
        };
        self.focus_block(id, Caret::Start, window, cx);
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.history.record(&self.document.blocks, self.caret(cx));
        cx.emit(DocumentEditorEvent::Changed);
        cx.notify();
    }

    fn caret(&self, cx: &App) -> Focus {
        let id = self.focused?;
        Some((id, self.inputs.get(&id).map_or(0..0, |input| input.state.read(cx).selected_range())))
    }

    fn track_caret(&mut self, cx: &App) {
        let caret = self.caret(cx);
        if let Some((id, _)) = caret
            && let Some(input) = self.inputs.get(&id)
            && self.index(id).is_some_and(|ix| self.document.blocks[ix].text != input.state.read(cx).value().as_ref())
        {
            return;
        }
        self.history.set_focus(caret);
    }

    fn on_undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.record_pending_text(cx);
        if let Some(snapshot) = self.history.undo() {
            self.restore(snapshot, window, cx);
        }
    }

    fn on_redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.record_pending_text(cx);
        if let Some(snapshot) = self.history.redo() {
            self.restore(snapshot, window, cx);
        }
    }

    fn record_pending_text(&mut self, cx: &mut Context<Self>) {
        let blocks = self.document(cx).blocks;
        if blocks != self.document.blocks {
            self.document.blocks = blocks;
            self.history.record(&self.document.blocks, self.caret(cx));
        }
    }

    fn restore(&mut self, snapshot: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        let Snapshot { blocks, focus } = snapshot;
        self.document.blocks = Rc::unwrap_or_clone(blocks);
        let kept = &self.document.blocks;
        self.inputs.retain(|id, _| kept.iter().any(|block| block.id == *id && block.kind.has_text()));
        let inputs: Vec<BlockId> = self.inputs.keys().copied().collect();
        for id in inputs {
            self.sync_input(id, window, cx);
        }
        self.slash = None;
        self.block_menu = None;
        self.drop_target = None;
        let focus = focus
            .filter(|(id, _)| self.index(*id).is_some())
            .or_else(|| self.document.blocks.first().map(|block| (block.id, 0..0)));
        if let Some((id, range)) = &focus {
            self.focus_block(*id, Caret::At(range.end), window, cx);
            if !range.is_empty()
                && let Some(input) = self.inputs.get(id)
            {
                input.state.update(cx, |state, cx| {
                    let len = state.text().len();
                    state.set_selected_range(range.start.min(len)..range.end.min(len), cx);
                });
            }
        }
        self.history.set_focus(focus);
        cx.emit(DocumentEditorEvent::Changed);
        cx.notify();
    }

    fn index(&self, id: BlockId) -> Option<usize> {
        blocks::position(&self.document.blocks, id)
    }

    fn editing(&self, window: &Window, cx: &App) -> Option<(usize, Entity<TextareaState>)> {
        let id = self.focused?;
        let input = self.inputs.get(&id)?;
        if !input.state.focus_handle(cx).is_focused(window) {
            return None;
        }
        Some((self.index(id)?, input.state.clone()))
    }

    fn input(&mut self, id: BlockId, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<TextareaState>> {
        let block = &self.document.blocks[self.index(id)?];
        let placeholder: SharedString = render::placeholder_text(block, self.document.blocks.len() == 1).into();
        if let Some(input) = self.inputs.get(&id) {
            let text = block.text.clone();
            input.state.update(cx, |state, cx| {
                if state.value().as_ref() != text {
                    state.set_value(text, window, cx);
                }
                state.set_placeholder(placeholder.clone(), window, cx);
            });
            return Some(input.state.clone());
        }
        let text = block.text.clone();
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, usize::MAX)
                .soft_wrap(true)
                .placeholder(placeholder)
                .default_value(text)
        });
        let subscription = cx.subscribe_in(&state, window, move |this, state, event, window, cx| {
            this.on_input_event(id, state, event, window, cx)
        });
        let observer = cx.observe(&state, |this, _, cx| this.track_caret(cx));
        self.inputs.insert(id, BlockInput { state: state.clone(), _subscriptions: [subscription, observer] });
        Some(state)
    }

    fn focus_block(&mut self, id: BlockId, caret: Caret, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index(id) else { return };
        let block = &self.document.blocks[ix];
        if !block.kind.has_text() {
            self.slash = None;
            self.focus_handle.focus(window, cx);
            self.focused = Some(id);
            self.request_reveal(id);
            cx.notify();
            return;
        }
        let offset = match caret {
            Caret::Start => 0,
            Caret::End => block.text.len(),
            Caret::At(offset) => offset.min(block.text.len()),
        };
        let Some(input) = self.input(id, window, cx) else { return };
        input.update(cx, |state, cx| {
            state.set_selected_range(offset..offset, cx);
            state.focus(window, cx);
        });
        self.focused = Some(id);
        self.request_reveal(id);
        cx.notify();
    }

    fn request_reveal(&self, id: BlockId) {
        if !matches!(self.pending_reveal.get(), Some((cur, true)) if cur == id) {
            self.pending_reveal.set(Some((id, false)));
        }
    }

    fn on_input_event(
        &mut self,
        id: BlockId,
        state: &Entity<TextareaState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => self.on_text_changed(id, state, window, cx),
            InputEvent::Focus => {
                self.focused = Some(id);
                self.track_caret(cx);
                cx.notify();
            }
            InputEvent::Blur => {
                if self.slash.as_ref().is_some_and(|menu| menu.block == id) {
                    self.slash = None;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {}
        }
    }

    fn on_text_changed(
        &mut self,
        id: BlockId,
        state: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.index(id) else { return };
        let (text, cursor) = {
            let state = state.read(cx);
            (state.value().to_string(), state.cursor())
        };
        if self.document.blocks[ix].text == text {
            return;
        }
        let previous = std::mem::replace(&mut self.document.blocks[ix].text, text);
        self.record_typing(ix, &previous, cursor);
        self.request_reveal(id);
        self.update_slash(ix, &previous, cursor);
        let block = &self.document.blocks[ix];
        let shortcut = match block.kind {
            _ if self.slash.is_some() => None,
            BlockKind::Paragraph => detect_shortcut(&block.text, cursor),
            BlockKind::Quote => detect_quote_marker(&block.text, cursor),
            _ => None,
        };
        match shortcut {
            Some(shortcut) => {
                self.apply_shortcut(ix, shortcut, window, cx);
                self.changed(cx);
            }
            None => {
                cx.emit(DocumentEditorEvent::Changed);
                cx.notify();
            }
        }
    }

    fn record_typing(&mut self, ix: usize, previous: &str, cursor: usize) {
        let block = &self.document.blocks[ix];
        let id = block.id;
        let caret = match self.history.focus() {
            Some((focused, range)) if *focused == id && range.is_empty() => Some(range.start),
            _ => None,
        };
        let (chars, previous_chars) = (block.text.chars().count(), previous.chars().count());
        let kind = match caret {
            Some(at) if chars == previous_chars + 1 && cursor > at => Some(Typing::Insert),
            Some(_) if chars + 1 == previous_chars => Some(Typing::Delete),
            _ => None,
        };
        let word_start = kind == Some(Typing::Insert)
            && caret.is_some_and(|at| {
                block.text.get(..at).is_some_and(|before| before.ends_with(char::is_whitespace))
                    && block.text.get(at..cursor).is_some_and(|typed| typed.starts_with(|c: char| !c.is_whitespace()))
            });
        self.history.record_text(
            &self.document.blocks,
            Some((id, cursor..cursor)),
            kind.map(|kind| (id, kind)),
            word_start,
        );
    }

    fn update_slash(&mut self, ix: usize, previous: &str, cursor: usize) {
        let block = &self.document.blocks[ix];
        let text = block.text.as_str();
        if let Some(menu) = self.slash.as_mut().filter(|menu| menu.block == block.id) {
            let query = text
                .get(menu.start..cursor)
                .and_then(|typed| typed.strip_prefix('/'))
                .filter(|query| !query.starts_with(char::is_whitespace) && !query.contains('\n'));
            match query {
                Some(query) if !(query.ends_with(' ') && slash::filter(query).is_empty()) => {
                    if menu.query != query {
                        menu.query = query.to_owned();
                        menu.select(0);
                    }
                }
                _ => self.slash = None,
            }
            return;
        }
        if block.kind != BlockKind::Code
            && let Some(start) = slash::typed_slash(previous, text, cursor)
        {
            self.slash = Some(SlashMenu::new(block.id, start));
        }
    }

    fn apply_shortcut(&mut self, ix: usize, shortcut: Shortcut, window: &mut Window, cx: &mut Context<Self>) {
        let block = &mut self.document.blocks[ix];
        let id = block.id;
        block.text.replace_range(..shortcut.marker_len, "");
        blocks::convert(block, shortcut.kind);
        block.checked = shortcut.checked;
        if shortcut.kind == BlockKind::Divider {
            self.inputs.remove(&id);
            let next = Block::paragraph("");
            let next_id = next.id;
            self.document.blocks.insert(ix + 1, next);
            self.focus_block(next_id, Caret::Start, window, cx);
        } else {
            self.focus_block(id, Caret::Start, window, cx);
        }
    }

    fn turn_into(&mut self, id: BlockId, kind: BlockKind, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index(id) else { return };
        let caret = self.caret_offset(id, cx).unwrap_or(Caret::End);
        let block = &mut self.document.blocks[ix];
        if kind == BlockKind::Divider && block.kind != BlockKind::Divider {
            if block.text.is_empty() {
                blocks::convert(block, BlockKind::Divider);
                self.inputs.remove(&id);
                self.insert_after(ix, Block::paragraph(""), window, cx);
            } else {
                self.document.blocks.insert(ix + 1, Block::new(BlockKind::Divider, ""));
                self.focus_block(id, caret, window, cx);
                self.changed(cx);
            }
            return;
        }
        blocks::convert(block, kind);
        self.focus_block(id, caret, window, cx);
        self.changed(cx);
    }

    fn caret_offset(&self, id: BlockId, cx: &App) -> Option<Caret> {
        let input = self.inputs.get(&id)?;
        Some(Caret::At(input.state.read(cx).cursor()))
    }

    fn choose_slash_item(&mut self, kind: BlockKind, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.slash.take() else { return };
        let Some(ix) = self.index(menu.block) else { return };
        let block = &mut self.document.blocks[ix];
        let end = (menu.start + 1 + menu.query.len()).min(block.text.len());
        if block.text.get(menu.start..end).is_some_and(|typed| typed.starts_with('/')) {
            block.text.replace_range(menu.start..end, "");
        }
        self.focus_block(menu.block, Caret::At(menu.start), window, cx);
        self.turn_into(menu.block, kind, window, cx);
    }

    fn move_slash_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(menu) = self.slash.as_mut() {
            let count = menu.items().len();
            if count > 0 {
                menu.select((menu.selected as isize + delta).rem_euclid(count as isize) as usize);
            }
            cx.notify();
        }
    }

    fn slash_is_open(&self, ix: usize) -> bool {
        self.slash.as_ref().is_some_and(|menu| menu.block == self.document.blocks[ix].id)
    }

    fn on_enter(&mut self, action: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, input)) = self.editing(window, cx) else { return };
        if self.slash_is_open(ix) {
            let chosen = self.slash.as_ref().and_then(|menu| menu.items().get(menu.selected).map(|ty| ty.kind));
            if let Some(kind) = chosen {
                cx.stop_propagation();
                self.choose_slash_item(kind, window, cx);
                cx.notify();
                return;
            }
            self.slash = None;
            cx.notify();
        }
        let kind = self.document.blocks[ix].kind;
        if action.secondary {
            cx.stop_propagation();
            if kind == BlockKind::Todo {
                let id = self.document.blocks[ix].id;
                let checked = !self.document.blocks[ix].checked;
                self.set_checked(id, checked, cx);
            } else {
                self.insert_after(ix, Block::paragraph(""), window, cx);
            }
            return;
        }
        if action.shift || kind == BlockKind::Code {
            return;
        }
        cx.stop_propagation();

        let (text, selection) = {
            let state = input.read(cx);
            (state.value().to_string(), state.selected_range())
        };
        let block = &mut self.document.blocks[ix];
        block.text = [&text[..selection.start], &text[selection.end..]].concat();
        let at = selection.start;

        if block.text.is_empty() && blocks::exits_when_empty(kind) {
            if is_list(kind) && block.indent > 0 {
                block.indent -= 1;
            } else {
                blocks::convert(block, BlockKind::Paragraph);
            }
            let id = block.id;
            self.focus_block(id, Caret::Start, window, cx);
            self.changed(cx);
            return;
        }

        if at == 0 && !block.text.is_empty() {
            let above = blocks::continuation(block, "");
            let id = block.id;
            self.document.blocks.insert(ix, above);
            self.focus_block(id, Caret::Start, window, cx);
            self.changed(cx);
            return;
        }

        let id = block.id;
        let new_ix = blocks::split(&mut self.document.blocks, ix, at);
        let new_id = self.document.blocks[new_ix].id;
        self.sync_input(id, window, cx);
        self.focus_block(new_id, Caret::Start, window, cx);
        self.changed(cx);
    }

    fn on_backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, input)) = self.editing(window, cx) else { return };
        if !at_offset(&input, 0, cx) {
            return;
        }
        cx.stop_propagation();
        let block = &mut self.document.blocks[ix];
        let id = block.id;
        if block.kind != BlockKind::Paragraph {
            blocks::convert(block, BlockKind::Paragraph);
            self.focus_block(id, Caret::Start, window, cx);
            self.changed(cx);
            return;
        }
        match blocks::merge_into_previous(&mut self.document.blocks, ix) {
            Some(Merge::Joined { into, offset }) => {
                self.inputs.remove(&id);
                let target = self.document.blocks[into].id;
                self.focus_block(target, Caret::At(offset), window, cx);
            }
            Some(Merge::RemovedDivider) => {}
            None => return,
        }
        self.changed(cx);
    }

    fn on_delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, input)) = self.editing(window, cx) else { return };
        let end = input.read(cx).text().len();
        if !at_offset(&input, end, cx) {
            return;
        }
        let Some(next_id) = self.document.blocks.get(ix + 1).map(|block| block.id) else { return };
        cx.stop_propagation();
        if let Some(Merge::Joined { into, offset }) = blocks::merge_next_into(&mut self.document.blocks, ix) {
            self.inputs.remove(&next_id);
            let id = self.document.blocks[into].id;
            self.focus_block(id, Caret::At(offset), window, cx);
        }
        self.changed(cx);
    }

    fn prev_text_block(&self, ix: usize) -> Option<BlockId> {
        self.document.blocks[..ix].iter().rfind(|b| b.kind.has_text()).map(|b| b.id)
    }

    fn next_text_block(&self, ix: usize) -> Option<BlockId> {
        self.document.blocks[ix + 1..].iter().find(|b| b.kind.has_text()).map(|b| b.id)
    }

    fn on_move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, input)) = self.editing(window, cx) else { return };
        if self.slash_is_open(ix) {
            cx.stop_propagation();
            self.move_slash_selection(-1, cx);
            return;
        }
        if !on_edge_line(&input, Edge::First, cx) {
            return;
        }
        let Some(previous) = self.prev_text_block(ix) else { return };
        cx.stop_propagation();
        self.focus_block(previous, Caret::End, window, cx);
    }

    fn on_move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, input)) = self.editing(window, cx) else { return };
        if self.slash_is_open(ix) {
            cx.stop_propagation();
            self.move_slash_selection(1, cx);
            return;
        }
        if !on_edge_line(&input, Edge::Last, cx) {
            return;
        }
        let Some(next) = self.next_text_block(ix) else { return };
        cx.stop_propagation();
        self.focus_block(next, Caret::Start, window, cx);
    }

    fn on_move_left(&mut self, _: &MoveLeft, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, input)) = self.editing(window, cx) else { return };
        if !at_offset(&input, 0, cx) {
            return;
        }
        let Some(previous) = self.prev_text_block(ix) else { return };
        cx.stop_propagation();
        self.focus_block(previous, Caret::End, window, cx);
    }

    fn on_move_right(&mut self, _: &MoveRight, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, input)) = self.editing(window, cx) else { return };
        let end = input.read(cx).text().len();
        if !at_offset(&input, end, cx) {
            return;
        }
        let Some(next) = self.next_text_block(ix) else { return };
        cx.stop_propagation();
        self.focus_block(next, Caret::Start, window, cx);
    }

    fn on_indent(&mut self, _: &IndentInline, window: &mut Window, cx: &mut Context<Self>) {
        self.indent_focused(1, window, cx);
    }

    fn on_outdent(&mut self, _: &OutdentInline, window: &mut Window, cx: &mut Context<Self>) {
        self.indent_focused(-1, window, cx);
    }

    fn indent_focused(&mut self, delta: i8, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, _)) = self.editing(window, cx) else { return };
        if self.document.blocks[ix].kind == BlockKind::Code {
            return;
        }
        cx.stop_propagation();
        if blocks::indent(&mut self.document.blocks, ix, delta) {
            self.changed(cx);
        }
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, _)) = self.editing(window, cx) else { return };
        if self.slash_is_open(ix) {
            cx.stop_propagation();
            self.slash = None;
            cx.notify();
        }
    }

    fn on_paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, input)) = self.editing(window, cx) else { return };
        if self.document.blocks[ix].kind == BlockKind::Code {
            return;
        }
        let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        if !pasted.trim_end().contains('\n') {
            return;
        }
        let pasted = parse_pasted(&pasted);
        if pasted.is_empty() {
            return;
        }
        cx.stop_propagation();

        let (text, selection) = {
            let state = input.read(cx);
            (state.value().to_string(), state.selected_range())
        };
        let id = self.document.blocks[ix].id;
        self.document.blocks[ix].text = text;
        let (last, caret) = blocks::paste(&mut self.document.blocks, ix, selection, pasted);
        match self.index(id) {
            Some(at) if self.document.blocks[at].kind.has_text() => self.sync_input(id, window, cx),
            _ => {
                self.inputs.remove(&id);
            }
        }
        let last_id = self.document.blocks[last].id;
        self.focus_block(last_id, Caret::At(caret), window, cx);
        self.changed(cx);
    }

    fn toggle_bold(&mut self, _: &ToggleBold, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_marker(Marker::Bold, window, cx);
    }

    fn toggle_italic(&mut self, _: &ToggleItalic, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_marker(Marker::Italic, window, cx);
    }

    fn toggle_code(&mut self, _: &ToggleCode, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_marker(Marker::Code, window, cx);
    }

    fn toggle_marker(&mut self, marker: Marker, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, input)) = self.editing(window, cx) else { return };
        if self.document.blocks[ix].kind == BlockKind::Code {
            return;
        }
        input.update(cx, |state, cx| {
            let (text, selection) = toggle_marker(&state.value(), state.selected_range(), marker);
            state.replace_all(text, window, cx);
            state.set_selected_range(selection, cx);
        });
    }

    fn insert_after(&mut self, ix: usize, block: Block, window: &mut Window, cx: &mut Context<Self>) -> BlockId {
        let id = block.id;
        self.document.blocks.insert(ix + 1, block);
        self.focus_block(id, Caret::Start, window, cx);
        self.changed(cx);
        id
    }

    fn insert_with_menu(&mut self, after: BlockId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index(after) else { return };
        let id = self.insert_after(ix, Block::paragraph("/"), window, cx);
        self.focus_block(id, Caret::End, window, cx);
        self.slash = Some(SlashMenu::new(id, 0));
    }

    fn set_checked(&mut self, id: BlockId, checked: bool, cx: &mut Context<Self>) {
        if let Some(ix) = self.index(id) {
            self.document.blocks[ix].checked = checked;
            self.changed(cx);
        }
    }

    fn duplicate_block(&mut self, id: BlockId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index(id) else { return };
        let copy = blocks::duplicate(&mut self.document.blocks, ix);
        let copy_id = self.document.blocks[copy].id;
        self.focus_block(copy_id, Caret::End, window, cx);
        self.changed(cx);
    }

    fn move_block_by(&mut self, id: BlockId, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index(id) else { return };
        let Some(target) = ix.checked_add_signed(delta).filter(|target| *target < self.document.blocks.len()) else {
            return;
        };
        let before = if delta > 0 { target + 1 } else { target };
        blocks::move_block(&mut self.document.blocks, ix, before);
        self.focus_block(id, Caret::End, window, cx);
        self.changed(cx);
    }

    fn delete_block(&mut self, id: BlockId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index(id) else { return };
        self.document.blocks.remove(ix);
        self.inputs.remove(&id);
        if self.document.blocks.is_empty() {
            self.document.blocks.push(Block::paragraph(""));
        }
        let (neighbour, caret) = match ix.checked_sub(1) {
            Some(previous) => (self.document.blocks[previous].id, Caret::End),
            None => (self.document.blocks[0].id, Caret::Start),
        };
        self.focus_block(neighbour, caret, window, cx);
        self.changed(cx);
    }

    fn drop_block(&mut self, dragged: BlockId, onto: BlockId, window: &mut Window, cx: &mut Context<Self>) {
        let after = self.drop_target.take().is_some_and(|target| target.block == onto && target.after);
        let (Some(from), Some(to)) = (self.index(dragged), self.index(onto)) else { return };
        let before = if after { to + 1 } else { to };
        if before == from || before == from + 1 {
            cx.notify();
            return;
        }
        blocks::move_block(&mut self.document.blocks, from, before);
        self.focus_block(dragged, Caret::End, window, cx);
        self.changed(cx);
    }

    fn open_block_menu(&mut self, id: BlockId, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index(id) else { return };
        let editor = cx.entity().downgrade();
        let target = render::MenuTarget {
            id,
            kind: self.document.blocks[ix].kind,
            is_first: ix == 0,
            is_last: ix + 1 == self.document.blocks.len(),
        };
        let restore_focus = match self.block_menu.take() {
            Some(open) => open.restore_focus,
            None => window.focused(cx),
        };
        let menu = PopupMenu::build(window, cx, {
            let restore_focus = restore_focus.clone();
            move |menu, window, cx| {
                let menu = render::block_menu(menu, editor, &target, window, cx);
                match restore_focus {
                    Some(handle) => menu.action_context(handle),
                    None => menu,
                }
            }
        });
        menu.focus_handle(cx).focus(window, cx);
        let subscription = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, _, cx| {
            this.block_menu = None;
            cx.notify();
        });
        self.slash = None;
        self.block_menu = Some(BlockMenu { block: id, menu, position, restore_focus, _subscription: subscription });
        cx.notify();
    }

    fn open_focused_block_menu(&mut self, _: &OpenBlockMenu, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.focused else { return };
        let Some(bounds) = self.row_bounds.borrow().get(&id).copied() else { return };
        let position = point(bounds.left() + window.rem_size() * render::GUTTER.0, bounds.top());
        self.open_block_menu(id, position, window, cx);
    }

    fn set_hovered(&mut self, id: BlockId, hovered: bool, cx: &mut Context<Self>) {
        let next = if hovered { Some(id) } else { self.hovered.filter(|current| *current != id) };
        if self.hovered != next {
            self.hovered = next;
            cx.notify();
        }
    }

    fn sync_input(&mut self, id: BlockId, window: &mut Window, cx: &mut Context<Self>) {
        if self.inputs.contains_key(&id) {
            self.input(id, window, cx);
        }
    }

    fn click_text(&mut self, id: BlockId, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.block_menu = None;
        self.focus_block(id, Caret::At(offset), window, cx);
        self.pending_reveal.set(None);
    }
}

fn at_offset(input: &Entity<TextareaState>, offset: usize, cx: &App) -> bool {
    let state = input.read(cx);
    state.selected_range() == (offset..offset)
}

#[derive(Clone, Copy)]
enum Edge {
    First,
    Last,
}

fn on_edge_line(input: &Entity<TextareaState>, edge: Edge, cx: &App) -> bool {
    let state = input.read(cx);
    let cursor = state.cursor();
    let reference = match edge {
        Edge::First => 0,
        Edge::Last => state.text().len(),
    };
    let laid_out = (state.range_to_bounds(&(cursor..cursor)), state.range_to_bounds(&(reference..reference)));
    match (laid_out, state.line_height()) {
        ((Some(caret), Some(reference)), Some(line_height)) => (caret.top() - reference.top()).abs() < line_height / 2.,
        _ => {
            let text = state.value();
            match edge {
                Edge::First => !text[..cursor].contains('\n'),
                Edge::Last => !text[cursor..].contains('\n'),
            }
        }
    }
}
