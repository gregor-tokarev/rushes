//! A video's Script or Notes document in the block editor, plus the Script rail.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, v_flex};
use gpui_kit::{
    Anchor, App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Rems, Render, ScrollHandle, SharedString, Styled as _,
    Subscription, Task, Window, div, prelude::FluentBuilder as _,
};
use rushes_core::document::{
    DEFAULT_WPM, OutlineItem, estimated_runtime_secs, from_markdown, outline, spoken_word_count, teleprompter_text,
    to_markdown,
};
use rushes_core::input::display_user_path;
use rushes_core::{Block, BlockId, BlockKind, DocumentKind, VideoId};

use crate::database::format;
use crate::editor::{DocumentEditor, DocumentEditorEvent};
use crate::state::AppState;
use crate::ui::{EmptyState, RowButton, file_name, section_label};

const SAVE_DELAY: Duration = Duration::from_millis(600);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScriptStats {
    pub words: usize,
    pub seconds: u32,
    pub talking_points: usize,
    pub broll_cues: usize,
    pub onscreen_cues: usize,
    pub outline: Vec<OutlineItem>,
}

impl ScriptStats {
    pub fn of(blocks: &[Block]) -> Self {
        let cues = |kind| blocks.iter().filter(|b| b.kind == kind && !b.text.trim().is_empty()).count();
        Self {
            words: spoken_word_count(blocks),
            seconds: estimated_runtime_secs(blocks, DEFAULT_WPM),
            talking_points: cues(BlockKind::TalkingPoint),
            broll_cues: cues(BlockKind::BRoll),
            onscreen_cues: cues(BlockKind::OnScreen),
            outline: outline(blocks),
        }
    }

    pub fn words_label(&self) -> String {
        format::group_thousands(self.words as u64)
    }

    pub fn runtime_label(&self) -> String {
        match self.seconds {
            0 => format::runtime(0),
            secs => format!("~{}", format::runtime(secs)),
        }
    }

    pub fn summary(&self) -> String {
        match (self.words, self.talking_points) {
            (0, 0) => "No spoken words yet".to_string(),
            (0, 1) => "1 talking point".to_string(),
            (0, n) => format!("{n} talking points"),
            (1, _) => format!("1 word · {}", self.runtime_label()),
            _ => format!("{} words · {}", self.words_label(), self.runtime_label()),
        }
    }
}

type TabCommand = fn(&mut DocumentTab, &mut Window, &mut Context<DocumentTab>);

const SCRIPT_COMMANDS: [(&str, IconName, &str, TabCommand); 3] = [
    ("copy-teleprompter", IconName::Copy, "Copy teleprompter text", DocumentTab::copy_teleprompter_text),
    ("export-markdown", IconName::FileDown, "Export Markdown…", DocumentTab::export_markdown),
    ("import-markdown", IconName::FileUp, "Import Markdown…", DocumentTab::import_markdown),
];

pub struct DocumentTab {
    state: Entity<AppState>,
    video_id: VideoId,
    kind: DocumentKind,
    scroll: ScrollHandle,
    editor: Option<Entity<DocumentEditor>>,
    entry: FocusHandle,
    stats: ScriptStats,
    dirty: bool,
    save: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

pub struct StatsChanged;
impl EventEmitter<StatsChanged> for DocumentTab {}

impl DocumentTab {
    pub fn new(
        video_id: VideoId,
        kind: DocumentKind,
        scroll: ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut tab = Self {
            state: AppState::global(cx),
            video_id,
            kind,
            scroll,
            editor: None,
            entry: cx.focus_handle().tab_stop(true),
            stats: ScriptStats::default(),
            dirty: false,
            save: None,
            _subscriptions: Vec::new(),
        };
        tab.load(window, cx);
        tab
    }

    pub fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (video_id, kind) = (self.video_id, self.kind);
        let Some(mut document) = self.state.update(cx, |s, cx| s.ensure_document(video_id, kind, cx)) else {
            return;
        };
        if document.blocks.is_empty() {
            document.blocks.push(Block::paragraph(""));
        }
        self.stats = ScriptStats::of(&document.blocks);
        let scroll = self.scroll.clone();
        let editor = cx.new(|cx| {
            let mut editor = DocumentEditor::new(document, window, cx);
            editor.set_scroll_handle(scroll);
            editor
        });
        self._subscriptions = vec![
            cx.subscribe(&editor, |this, _, event: &DocumentEditorEvent, cx| {
                if *event == DocumentEditorEvent::Changed {
                    this.on_changed(cx);
                }
            }),
            cx.on_focus(&self.entry, window, |this, window, cx| this.focus_start(window, cx)),
        ];
        self.editor = Some(editor);
        cx.notify();
    }

    pub fn stats(&self) -> &ScriptStats {
        &self.stats
    }

    fn on_changed(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        self.save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            _ = this.update(cx, |this, cx| this.flush(cx));
        }));
        if let Some(editor) = &self.editor {
            let stats = ScriptStats::of(&editor.read(cx).document(cx).blocks);
            if stats != self.stats {
                self.stats = stats;
                cx.emit(StatsChanged);
            }
        }
        cx.notify();
    }

    pub fn flush(&mut self, cx: &mut Context<Self>) {
        self.save = None;
        if !self.dirty {
            return;
        }
        let Some(editor) = &self.editor else { return };
        if self.state.read(cx).video(self.video_id).is_none() {
            self.dirty = false;
            return;
        }
        let doc = editor.read(cx).document(cx);
        if self.state.update(cx, |s, cx| s.save_document(doc, cx)) {
            self.dirty = false;
        }
    }

    pub fn focus_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.editor {
            editor.update(cx, |e, cx| e.focus_first(window, cx));
        }
    }

    pub fn focus_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.editor {
            editor.update(cx, |e, cx| e.focus_end(window, cx));
        }
    }

    pub fn focus_block(&mut self, id: BlockId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.editor {
            editor.update(cx, |e, cx| e.focus_block_start(id, window, cx));
        }
    }

    fn blocks(&self, cx: &mut Context<Self>) -> Vec<Block> {
        self.editor.as_ref().map(|e| e.read(cx).document(cx).blocks).unwrap_or_default()
    }

    pub fn copy_teleprompter_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = teleprompter_text(&self.blocks(cx));
        if text.is_empty() {
            window.push_notification("The script has no spoken text yet.", cx);
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        window.push_notification("Teleprompter text copied.", cx);
    }

    pub fn export_markdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let markdown = to_markdown(&self.blocks(cx));
        let (directory, name) = self.export_location(cx);
        let path = cx.prompt_for_new_path(&directory, Some(&name));
        cx.spawn_in(window, async move |this, cx| match path.await {
            Ok(Ok(Some(path))) => {
                let target = path.clone();
                let res = cx.background_spawn(async move {
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&target, markdown)
                })
                .await;
                _ = this.update_in(cx, |this, window, cx| match res {
                    Ok(()) => window.push_notification(format!("Exported to {}.", display_user_path(&path)), cx),
                    Err(e) => this.state.update(cx, |s, cx| s.report_error(format!("Couldn’t write file: {e}"), cx)),
                });
            }
            Ok(Err(error)) => {
                log_line!("rushes: save dialog failed: {error}");
                _ = cx.update(|w, cx| w.push_notification(Notification::error("Couldn’t open the save dialog."), cx));
            }
            _ => {}
        })
        .detach();
    }

    pub fn import_markdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| match paths.await {
            Ok(Ok(Some(paths))) => {
                let Some(path) = paths.into_iter().next() else { return };
                let src = path.clone();
                let res = cx.background_spawn(async move { std::fs::read_to_string(&src) }).await;
                _ = this.update_in(cx, |this, window, cx| match res {
                    Ok(md) => this.confirm_import(&path, from_markdown(&md), window, cx),
                    Err(e) => this.state.update(cx, |s, cx| s.report_error(format!("Couldn’t read file: {e}"), cx)),
                });
            }
            Ok(Err(error)) => {
                log_line!("rushes: file dialog failed: {error}");
                _ = cx.update(|w, cx| w.push_notification(Notification::error("Couldn’t open the file dialog."), cx));
            }
            _ => {}
        })
        .detach();
    }

    fn confirm_import(&mut self, path: &Path, blocks: Vec<Block>, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = format!("Import “{}”?", file_name(path)).into();
        let tab = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let import = |replace: bool| {
                let (tab, blocks) = (tab.clone(), blocks.clone());
                move |window: &mut Window, cx: &mut App| {
                    _ = tab.update(cx, |t, cx| t.apply_import(blocks.clone(), replace, window, cx));
                }
            };
            let (append, append_ok, replace) = (import(false), import(false), import(true));
            alert
                .title(title.clone())
                .description("Append adds it after the last block. Replace removes the current text.")
                .footer(
                    DialogFooter::new()
                        .child(Button::new("import-replace").danger().label("Replace").on_click(move |_, w, cx| {
                            replace(w, cx);
                            w.close_dialog(cx);
                        }))
                        .child(div().flex_1())
                        .child(Button::new("import-cancel").label("Cancel").on_click(|_, w, cx| w.close_dialog(cx)))
                        .child(Button::new("import-append").primary().label("Append").on_click(move |_, w, cx| {
                            append(w, cx);
                            w.close_dialog(cx);
                        })),
                )
                .on_ok(move |_, w, cx| {
                    append_ok(w, cx);
                    true
                })
        });
    }

    fn apply_import(&mut self, blocks: Vec<Block>, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.clone() else { return };
        let mut document = editor.read(cx).document(cx);
        if replace {
            document.blocks = blocks;
        } else {
            if document.blocks.last().is_some_and(|b| b.kind == BlockKind::Paragraph && b.text.is_empty()) {
                document.blocks.pop();
            }
            document.blocks.extend(blocks);
        }
        if document.blocks.is_empty() {
            document.blocks.push(Block::paragraph(""));
        }
        self.stats = ScriptStats::of(&document.blocks);
        editor.update(cx, |e, cx| e.set_document(document, window, cx));
        self.dirty = true;
        self.flush(cx);
        cx.emit(StatsChanged);
        cx.notify();
    }

    fn export_location(&self, cx: &Context<Self>) -> (PathBuf, String) {
        let state = self.state.read(cx);
        let video = state.video(self.video_id);
        let dir = video
            .and_then(|v| v.folder.clone())
            .filter(|f| f.is_dir())
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        let title = video.map(|v| v.title.trim()).filter(|t| !t.is_empty()).unwrap_or("Untitled");
        let kind = match self.kind {
            DocumentKind::Script => "script",
            DocumentKind::Notes => "notes",
            DocumentKind::Custom => "document",
        };
        let safe: String = title
            .chars()
            .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '-' } else { c })
            .collect();
        (dir, format!("{safe} – {kind}.md"))
    }
}

impl Render for DocumentTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.editor {
            Some(editor) => div()
                .w_full()
                .child(div().id("document-entry").size_0().track_focus(&self.entry))
                .child(editor.clone())
                .into_any_element(),
            None => div()
                .w_full()
                .child(
                    EmptyState::new(
                        "document-unavailable",
                        IconName::FileExclamationPoint,
                        "This document couldn’t be opened",
                        "The database didn’t return it. Try again.",
                    )
                    .action(
                        Button::new("document-retry")
                            .outline()
                            .small()
                            .label("Try again")
                            .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                    ),
                )
                .into_any_element(),
        }
    }
}

pub fn script_menu(menu: PopupMenu, tab: &Entity<DocumentTab>, cx: &App) -> PopupMenu {
    let stats = tab.read(cx).stats().clone();
    let cues = format!(
        "{} talking points · {} B-roll · {} on-screen cues",
        stats.talking_points, stats.broll_cues, stats.onscreen_cues
    );
    let menu = SCRIPT_COMMANDS.iter().fold(menu.label(cues).separator(), |menu, (_, icon, label, run)| {
        let (tab, run) = (tab.clone(), *run);
        menu.item(
            PopupMenuItem::new(*label)
                .icon(Icon::new(*icon))
                .on_click(move |_, w, cx| tab.update(cx, |t, cx| run(t, w, cx))),
        )
    });
    if stats.outline.is_empty() {
        return menu;
    }
    let top_level = stats.outline.iter().map(|i| i.level).min().unwrap_or(1);
    stats.outline.into_iter().fold(menu.separator().label("Outline"), |menu, item| {
        let (tab, id) = (tab.clone(), item.block_id);
        let indent = "   ".repeat(usize::from(item.level - top_level));
        menu.item(
            PopupMenuItem::new(format!("{indent}{}", item.text))
                .on_click(move |_, w, cx| tab.update(cx, |t, cx| t.focus_block(id, w, cx))),
        )
    })
}

pub struct ScriptRail {
    tab: Entity<DocumentTab>,
    _subscription: Subscription,
}

impl ScriptRail {
    pub fn new(tab: Entity<DocumentTab>, cx: &mut Context<Self>) -> Self {
        Self { _subscription: cx.subscribe(&tab, |_, _, _: &StatsChanged, cx| cx.notify()), tab }
    }
}

impl Render for ScriptRail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stats = self.tab.read(cx).stats().clone();
        let stat = |value: String, label: &'static str, cx: &Context<Self>| {
            v_flex()
                .gap_0p5()
                .child(div().text_lg().font_semibold().child(value))
                .child(div().text_xs().text_color(cx.theme().muted_foreground).child(label))
        };
        let tab = self.tab.clone();
        let top_level = stats.outline.iter().map(|i| i.level).min().unwrap_or(1);
        let outline: Vec<RowButton> = stats
            .outline
            .iter()
            .map(|item| {
                let (tab, id) = (tab.clone(), item.block_id);
                RowButton::new(SharedString::from(format!("outline-{id}")), item.text.clone())
                    .indent(Rems(0.75 * f32::from(item.level - top_level)))
                    .muted(item.level > top_level)
                    .on_click(move |_, w, cx| tab.update(cx, |t, cx| t.focus_block(id, w, cx)))
            })
            .collect();
        let actions = SCRIPT_COMMANDS.iter().map(|(id, icon, label, run)| {
            let (tab, run) = (self.tab.clone(), *run);
            RowButton::new(*id, *label).icon(*icon).on_click(move |_, w, cx| tab.update(cx, |t, cx| run(t, w, cx)))
        });
        v_flex()
            .id("script-rail")
            .size_full()
            .pt_6()
            .gap_6()
            .child(
                v_flex()
                    .flex_none()
                    .px_4()
                    .gap_3()
                    .child(section_label("Script", cx))
                    .child(
                        div()
                            .grid()
                            .grid_cols(2)
                            .gap_4()
                            .child(stat(stats.words_label(), "spoken words", cx))
                            .child(stat(stats.runtime_label(), "runtime", cx))
                            .child(stat(stats.talking_points.to_string(), "talking points", cx))
                            .child(stat(stats.broll_cues.to_string(), "B-roll cues", cx))
                            .child(stat(stats.onscreen_cues.to_string(), "on-screen cues", cx)),
                    )
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child(match stats.talking_points {
                        0 => format!("Runtime at {DEFAULT_WPM} words per minute."),
                        _ => format!("Runtime at {DEFAULT_WPM} words per minute, without talking points."),
                    })),
            )
            .child(
                v_flex()
                    .flex_none()
                    .px_4()
                    .gap_2()
                    .child(section_label("Script text", cx))
                    .child(v_flex().mx_neg_2().gap_1().children(actions)),
            )
            .child(v_flex().flex_1().min_h_0().gap_2().child(div().px_4().child(section_label("Outline", cx))).map(|this| {
                if outline.is_empty() {
                    this.child(
                        div()
                            .px_4()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child("Headings in the script show up here."),
                    )
                } else {
                    this.child(
                        v_flex()
                            .id("script-outline")
                            .flex_1()
                            .min_h_0()
                            .px_2()
                            .pb_6()
                            .gap_1()
                            .children(outline)
                            .overflow_y_scrollbar(),
                    )
                }
            }))
    }
}

pub fn script_menu_button(id: SharedString, tab: &Entity<DocumentTab>, cx: &App) -> impl IntoElement {
    let summary = tab.read(cx).stats().summary();
    let tab = tab.clone();
    Button::new(id)
        .ghost()
        .small()
        .label(summary)
        .dropdown_caret(true)
        .tooltip("Script stats, Markdown and outline")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
            script_menu(menu.max_h(window.rem_size() * 28.).scrollable(true), &tab, cx)
        })
}
