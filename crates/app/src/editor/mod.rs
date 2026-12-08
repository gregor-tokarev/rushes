//! Block-based rich document editor.

mod blocks;
mod document_editor;
mod inline;
mod markdown;
mod palette;
mod slash;

use gpui_kit::component::input::{Redo, Undo};
use gpui_kit::{App, Global, KeyBinding, actions};

pub use document_editor::{DocumentEditor, DocumentEditorEvent};

const CONTEXT: &str = "DocumentEditor";

actions!(
    document_editor,
    [
        /// Wrap or unwrap the selection in `**`.
        ToggleBold,
        /// Wrap or unwrap the selection in `*`.
        ToggleItalic,
        /// Wrap or unwrap the selection in `` ` ``.
        ToggleCode,
        /// Open the block menu of the focused block.
        OpenBlockMenu,
    ]
);

struct KeyBindingsInstalled;

impl Global for KeyBindingsInstalled {}

fn bind_keys(cx: &mut App) {
    if cx.has_global::<KeyBindingsInstalled>() {
        return;
    }
    cx.set_global(KeyBindingsInstalled);
    cx.bind_keys([
        KeyBinding::new("secondary-b", ToggleBold, Some(CONTEXT)),
        KeyBinding::new("secondary-i", ToggleItalic, Some(CONTEXT)),
        KeyBinding::new("secondary-e", ToggleCode, Some(CONTEXT)),
        KeyBinding::new("secondary-/", OpenBlockMenu, Some(CONTEXT)),
        KeyBinding::new("secondary-z", Undo, Some(CONTEXT)),
        KeyBinding::new("secondary-shift-z", Redo, Some(CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-y", Redo, Some(CONTEXT)),
    ]);
}
