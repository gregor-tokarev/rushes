//! Notion-like videos database: table and board views.

mod board;
pub mod colors;
mod elements;
pub mod format;
mod panel;
mod property_editor;
pub mod query;
mod table;
mod toolbar;

pub use elements::Chip;
pub(crate) use elements::{NO_OPTIONS_ON_PAGE, kind_icon, multi_select_list, select_menu};
pub use panel::{DatabaseEvent, DatabasePanel};
pub(crate) use property_editor::{PropertyEditor, PropertyEditorMode};
