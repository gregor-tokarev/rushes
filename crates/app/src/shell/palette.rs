//! Command palette: jump to a video, create one, go to a page, or run an action.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::{ActiveTheme as _, Icon, IndexPath, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, ParentElement as _, SharedString, Styled as _, WeakEntity, Window, div,
};
use rushes_core::{VideoId, ViewKind};

use super::Workspace;
use crate::route::{Route, SettingsSection};
use crate::state::AppState;
use crate::ui::{PageIcon, display_title};
use crate::wizard;

const MAX_VIDEOS: usize = 50;

#[derive(Clone, Debug, PartialEq)]
enum PaletteCommand {
    OpenVideo(VideoId),
    Navigate(Route),
    NewVideo,
    OpenSettings,
    ToggleTheme,
    ToggleSidebar,
}

enum EntryIcon {
    Icon(IconName),
    Page(Option<SharedString>),
}

struct Entry {
    label: SharedString,
    detail: Option<SharedString>,
    icon: EntryIcon,
    command: PaletteCommand,
}

struct Group {
    label: &'static str,
    entries: Vec<Entry>,
}

pub struct CommandPalette {
    command: Entity<CommandState>,
}

impl CommandPalette {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { command: cx.new(|cx| CommandState::new(window, cx)) }
    }

    pub fn open(&mut self, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        self.command.update(cx, |command, cx| command.set_query("", window, cx));
        let command = self.command.clone();
        let focus_on_mount = Rc::new(Cell::new(true));
        window.open_dialog(cx, move |dialog, window, _| {
            let command = command.clone();
            let workspace = workspace.clone();
            let focus_on_mount = focus_on_mount.clone();
            dialog.close_button(false).p_0().w(window.rem_size() * 36.).content(move |content, window, cx| {
                if focus_on_mount.replace(false) {
                    let command = command.clone();
                    window.defer(cx, move |window, cx| command.update(cx, |c, cx| c.focus(window, cx)));
                }
                let Some(ws) = workspace.upgrade() else { return content };
                let groups = build_groups(ws.read(cx).is_sidebar_collapsed(), cx.theme().is_dark(), cx);
                let commands: Vec<Vec<PaletteCommand>> =
                    groups.iter().map(|g| g.entries.iter().map(|e| e.command.clone()).collect()).collect();
                let confirm_ws = workspace.clone();
                let list = groups.into_iter().fold(
                    Command::new(&command)
                        .bordered(false)
                        .filterable(true)
                        .placeholder("Search videos and commands…")
                        .max_h(gpui_kit::rems(26.))
                        .empty(|_, _, cx| {
                            v_flex()
                                .w_full()
                                .items_center()
                                .gap_2()
                                .py_6()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(Icon::new(IconName::SearchX).size_6())
                                .child("No videos or commands match.")
                        })
                        .on_confirm(move |index: IndexPath, window, cx| {
                            let Some(cmd) = commands.get(index.section).and_then(|g| g.get(index.row)).cloned() else {
                                return;
                            };
                            window.close_dialog(cx);
                            run(cmd, &confirm_ws, window, cx);
                        }),
                    |list, group| list.group(command_group(group)),
                );
                content.child(list)
            })
        });
    }
}

fn build_groups(sidebar_collapsed: bool, dark: bool, cx: &App) -> Vec<Group> {
    let state = AppState::global(cx);
    let state = state.read(cx);

    let recent: Vec<VideoId> = state.recent_videos().iter().map(|v| v.id).collect();
    let mut rows: Vec<_> = state.rows().iter().map(|r| &r.video).collect();
    rows.sort_by_key(|v| (recent.iter().position(|id| *id == v.id).unwrap_or(usize::MAX), std::cmp::Reverse(v.updated_at)));
    rows.truncate(MAX_VIDEOS);
    let videos: Vec<Entry> = rows
        .into_iter()
        .map(|v| Entry {
            label: display_title(&v.title).to_owned().into(),
            detail: Some(v.status.label().into()),
            icon: EntryIcon::Page(v.icon.clone().map(Into::into)),
            command: PaletteCommand::OpenVideo(v.id),
        })
        .collect();

    let create = vec![Entry {
        label: "New video…".into(),
        detail: None,
        icon: EntryIcon::Icon(IconName::Plus),
        command: PaletteCommand::NewVideo,
    }];

    let mut views = state.views().to_vec();
    views.sort_by_key(|v| v.position);
    let mut go_to: Vec<Entry> = views
        .into_iter()
        .map(|view| Entry {
            label: view.name.into(),
            detail: Some("View".into()),
            icon: EntryIcon::Icon(match view.kind {
                ViewKind::Table => IconName::Sheet,
                ViewKind::Board => IconName::SquareKanban,
            }),
            command: PaletteCommand::Navigate(Route::Database { view: Some(view.id) }),
        })
        .collect();
    go_to.extend([
        Entry {
            label: "AI edits".into(),
            detail: None,
            icon: EntryIcon::Icon(IconName::WandSparkles),
            command: PaletteCommand::Navigate(Route::Pipelines),
        },
        Entry {
            label: "Uploads".into(),
            detail: None,
            icon: EntryIcon::Icon(IconName::CloudUpload),
            command: PaletteCommand::Navigate(Route::Uploads),
        },
        Entry {
            label: "Settings".into(),
            detail: None,
            icon: EntryIcon::Icon(IconName::Settings),
            command: PaletteCommand::OpenSettings,
        },
    ]);

    let actions = vec![
        Entry {
            label: if dark { "Use light theme" } else { "Use dark theme" }.into(),
            detail: None,
            icon: EntryIcon::Icon(if dark { IconName::Sun } else { IconName::Moon }),
            command: PaletteCommand::ToggleTheme,
        },
        Entry {
            label: if sidebar_collapsed { "Show sidebar" } else { "Hide sidebar" }.into(),
            detail: None,
            icon: EntryIcon::Icon(IconName::PanelLeft),
            command: PaletteCommand::ToggleSidebar,
        },
    ];

    let mut groups = Vec::new();
    if !videos.is_empty() {
        groups.push(Group { label: "Videos", entries: videos });
    }
    groups.push(Group { label: "Create", entries: create });
    groups.push(Group { label: "Go to", entries: go_to });
    groups.push(Group { label: "Actions", entries: actions });
    groups
}

fn command_group(group: Group) -> CommandGroup {
    CommandGroup::new().label(group.label).items(group.entries.into_iter().map(|entry| {
        let item = CommandItem::new().label(entry.label.clone());
        match entry.icon {
            EntryIcon::Icon(icon) => item.icon(icon),
            EntryIcon::Page(icon) => {
                let (label, detail) = (entry.label, entry.detail);
                item.child(move |_, cx| {
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(PageIcon::new(icon.as_deref()))
                        .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                        .children(detail.clone().map(|d| div().text_xs().text_color(cx.theme().muted_foreground).child(d)))
                })
            }
        }
    }))
}

fn run(command: PaletteCommand, workspace: &WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
    let Some(workspace) = workspace.upgrade() else { return };
    let state = workspace.read(cx).state().clone();
    match command {
        PaletteCommand::OpenVideo(id) => state.update(cx, |s, cx| s.open_script(id, cx)),
        PaletteCommand::Navigate(route) => state.update(cx, |s, cx| s.navigate(route, cx)),
        PaletteCommand::NewVideo => window.defer(cx, |w, cx| wizard::open_new_video_dialog(None, w, cx)),
        PaletteCommand::OpenSettings => state.update(cx, |s, cx| s.open_settings(SettingsSection::General, cx)),
        PaletteCommand::ToggleTheme => workspace.update(cx, |w, cx| w.toggle_theme(cx)),
        PaletteCommand::ToggleSidebar => workspace.update(cx, |w, cx| w.toggle_sidebar(cx)),
    }
}
