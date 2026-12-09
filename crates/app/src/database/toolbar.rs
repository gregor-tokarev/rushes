//! The toolbar above a view: view tabs, filter, sort, search, properties and New video.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Side, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, Context, Div, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, SharedString, Styled as _, WeakEntity, Window, div,
};
use rushes_core::{
    BuiltinField, Column, DatabaseView, FilterSpec, PropertyDef, SortDirection, SortSpec, VideoFormat, VideoStatus,
    ViewId, ViewKind,
};

use super::colors::format_color;
use super::elements::{Chip, column_icon, count_badge, view_icon};
use super::panel::DatabasePanel;
use super::property_editor::PropertyEditorMode;
use super::query::{active_filter_count, column_name, hide_archived_applies, resolve_columns};
use super::table::column_key;
use crate::ui::PAGE_INSET;
use crate::ui::dialog::form_footer;

impl DatabasePanel {
    pub(super) fn render_toolbar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.active_view().cloned();
        let panel = cx.weak_entity();
        let actions = h_flex()
            .id("database-actions")
            .ml_auto()
            .gap_2()
            .when_some(view, |this, view| {
                this.child(filter_popover(&view.filter, &panel, cx))
                    .child(sort_popover(&view, self.properties(), &panel, cx))
                    .when(view.kind == ViewKind::Table, |this| {
                        this.child(properties_popover(&view, self.properties(), &panel, cx))
                    })
            })
            .child(
                Input::new(&self.search)
                    .id("database-search")
                    .small()
                    .w_48()
                    .prefix(Icon::new(IconName::Search).xsmall().text_color(cx.theme().muted_foreground))
                    .cleanable(true),
            )
            .child(
                Button::new("new-video")
                    .small()
                    .icon(IconName::Plus)
                    .label("New video…")
                    .on_click(cx.listener(|this, _, _, cx| this.create_video_in_view(cx))),
            );
        h_flex()
            .w_full()
            .flex_shrink_0()
            .flex_wrap()
            .gap_2()
            .px(PAGE_INSET)
            .pb_2()
            .child(self.render_view_tabs(window, cx))
            .child(actions)
    }

    fn render_view_tabs(&self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let views: Vec<(ViewId, String, ViewKind)> =
            self.views().iter().map(|v| (v.id, v.name.clone(), v.kind)).collect();
        let view_ids: Vec<ViewId> = views.iter().map(|(id, ..)| *id).collect();
        let can_delete = views.len() > 1;
        let tabs = TabBar::new("database-views")
            .underline()
            .small()
            .track_scroll(&self.view_tabs_scroll)
            .when_some(self.active_index(), |this, ix| this.selected_index(ix))
            .children(views.into_iter().map(|(id, name, kind)| {
                Tab::new()
                    .prefix(Icon::new(view_icon(kind)).xsmall())
                    .label(name)
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, _| this.menu_view = Some(id)))
            }))
            .on_click(cx.listener(move |this, ix: &usize, window, cx| {
                if let Some(id) = view_ids.get(*ix) {
                    this.select_view(*id, window, cx);
                }
            }));

        let menu_panel = panel.clone();
        let active = self.active_view().map(|v| v.id);
        h_flex()
            .min_w_0()
            .gap_1()
            .child(
                div().id("database-view-tabs").min_w_0().child(tabs).context_menu(move |menu, _, cx| {
                    match menu_panel.upgrade().and_then(|p| p.read(cx).menu_view) {
                        Some(id) => view_menu(menu, id, can_delete, &menu_panel),
                        None => menu,
                    }
                }),
            )
            .when_some(active, |this, id| {
                let panel = panel.clone();
                this.child(
                    Button::new("view-options")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Ellipsis)
                        .tooltip("View options")
                        .dropdown_menu(move |menu, _, _| view_menu(menu, id, can_delete, &panel)),
                )
            })
            .child({
                let panel = panel.clone();
                Button::new("add-view").ghost().xsmall().icon(IconName::Plus).tooltip("Add view").dropdown_menu(
                    move |menu, _, _| {
                        let add = |kind: ViewKind| {
                            let panel = panel.clone();
                            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                                _ = panel.update(cx, |p, cx| p.create_view(kind, window, cx));
                            }
                        };
                        menu.label("Add a view")
                            .item(PopupMenuItem::new("Table").icon(view_icon(ViewKind::Table)).on_click(add(ViewKind::Table)))
                            .item(PopupMenuItem::new("Board").icon(view_icon(ViewKind::Board)).on_click(add(ViewKind::Board)))
                    },
                )
            })
    }

    pub(super) fn open_rename_view(&mut self, id: ViewId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.views().iter().find(|v| v.id == id).map(|v| v.name.clone()) else { return };
        let input = self.view_name.clone();
        input.update(cx, |i, cx| i.set_value(name, window, cx));
        let (panel, dialog_input) = (cx.weak_entity(), input.clone());
        window.open_dialog(cx, move |dialog, window, _| {
            let (panel, input) = (panel.clone(), dialog_input.clone());
            dialog
                .title("Rename view")
                .width(window.rem_size() * 24.)
                .child(Input::new(&input).id("view-name"))
                .footer(form_footer("cancel-rename-view", "save-view-name", "Rename"))
                .on_ok(move |_, _, cx| {
                    let name = input.read(cx).value().to_string();
                    _ = panel.update(cx, |p, cx| p.rename_view(id, &name, cx));
                    true
                })
        });
        input.update(cx, |i, cx| i.focus(window, cx));
    }

    pub(super) fn confirm_delete_view(&mut self, id: ViewId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.views().iter().find(|v| v.id == id).map(|v| v.name.clone()) else { return };
        let panel = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let panel = panel.clone();
            alert
                .title(SharedString::from(format!("Delete view “{name}”?")))
                .description("Videos are not affected.")
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    _ = panel.update(cx, |p, cx| p.delete_view(id, window, cx));
                    true
                })
        });
    }
}

fn view_menu(menu: PopupMenu, id: ViewId, can_delete: bool, panel: &WeakEntity<DatabasePanel>) -> PopupMenu {
    let (rename, delete) = (panel.clone(), panel.clone());
    menu.item(PopupMenuItem::new("Rename…").icon(IconName::Pencil).on_click(move |_, window, cx| {
        _ = rename.update(cx, |p, cx| p.open_rename_view(id, window, cx));
    }))
    .separator()
    .item(PopupMenuItem::new("Delete view…").icon(IconName::Trash).disabled(!can_delete).on_click(move |_, window, cx| {
        _ = delete.update(cx, |p, cx| p.confirm_delete_view(id, window, cx));
    }))
}

fn toolbar_button(id: &'static str, icon: IconName, label: &'static str) -> Button {
    Button::new(id).ghost().small().icon(icon).label(label)
}

fn section_label(label: &'static str, cx: &App) -> Div {
    div().text_xs().font_weight(FontWeight::MEDIUM).text_color(cx.theme().muted_foreground).child(label)
}

fn filter_popover(filter: &FilterSpec, panel: &WeakEntity<DatabasePanel>, cx: &App) -> AnyElement {
    let count = active_filter_count(filter);
    let trigger = toolbar_button("filter", IconName::ListFilter, "Filter")
        .when(count > 0, |this| this.child(count_badge(count, cx)));
    let (filter, panel) = (filter.clone(), panel.clone());
    Popover::new("filter-popover")
        .anchor(Anchor::TopRight)
        .trigger(trigger)
        .content(move |_, _, cx| {
            let edit = |change: fn(&mut FilterSpec, usize), ix: usize| {
                let panel = panel.clone();
                move |_: &bool, _: &mut Window, cx: &mut App| {
                    _ = panel.update(cx, |p, cx| p.update_view(|v| change(&mut v.filter, ix), cx));
                }
            };
            let applies = hide_archived_applies(&filter);
            let hide_panel = panel.clone();
            v_flex()
                .id("filter-content")
                .w_64()
                .gap_3()
                .child(v_flex().gap_1p5().child(section_label("Status", cx)).children(
                    VideoStatus::ALL.into_iter().enumerate().map(|(ix, status)| {
                        Checkbox::new(SharedString::from(format!("filter-status-{}", status.label())))
                            .accessibility_label(status.label())
                            .checked(filter.statuses.contains(&status))
                            .on_click(edit(toggle_status, ix))
                            .child(h_flex().child(Chip::new(status.label(), status.color()).dot(true)))
                    }),
                ))
                .child(v_flex().gap_1p5().child(section_label("Format", cx)).children(
                    VideoFormat::ALL.into_iter().enumerate().map(|(ix, format)| {
                        Checkbox::new(SharedString::from(format!("filter-format-{}", format.label())))
                            .accessibility_label(format.label())
                            .checked(filter.formats.contains(&format))
                            .on_click(edit(toggle_format, ix))
                            .child(h_flex().child(Chip::new(format.label(), format_color(format))))
                    }),
                ))
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            Switch::new("filter-hide-archived")
                                .label("Hide archived")
                                .checked(filter.hide_archived)
                                .disabled(!applies)
                                .on_click(move |hide: &bool, _, cx| {
                                    let hide = *hide;
                                    _ = hide_panel.update(cx, |p, cx| p.update_view(|v| v.filter.hide_archived = hide, cx));
                                }),
                        )
                        .when(!applies, |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Not applied while a status is checked."),
                            )
                        }),
                )
                .when(active_filter_count(&filter) > 0, |this| {
                    let panel = panel.clone();
                    this.child(h_flex().child(
                        Button::new("filter-clear").ghost().small().icon(IconName::X).label("Clear filters").on_click(
                            move |_, window, cx| {
                                _ = panel.update(cx, |p, cx| p.clear_filters(window, cx));
                            },
                        ),
                    ))
                })
        })
        .into_any_element()
}

fn toggle_status(filter: &mut FilterSpec, ix: usize) {
    toggle(&mut filter.statuses, VideoStatus::ALL[ix]);
    filter.statuses.sort();
}

fn toggle_format(filter: &mut FilterSpec, ix: usize) {
    toggle(&mut filter.formats, VideoFormat::ALL[ix]);
}

fn toggle<T: PartialEq>(values: &mut Vec<T>, value: T) {
    if let Some(ix) = values.iter().position(|k| *k == value) {
        values.remove(ix);
    } else {
        values.push(value);
    }
}

fn sort_popover(
    view: &DatabaseView,
    properties: &[PropertyDef],
    panel: &WeakEntity<DatabasePanel>,
    cx: &App,
) -> AnyElement {
    let sorts = view.sorts.clone();
    let columns: Vec<Column> = resolve_columns(view, properties).into_iter().map(|l| l.column).collect();
    let properties = properties.to_vec();
    let panel = panel.clone();
    let trigger = toolbar_button("sort", IconName::ArrowUpDown, "Sort")
        .when(!sorts.is_empty(), |this| this.child(count_badge(sorts.len(), cx)));
    Popover::new("sort-popover")
        .anchor(Anchor::TopRight)
        .trigger(trigger)
        .content(move |_, _, cx| {
            let unused: Vec<Column> =
                columns.iter().copied().filter(|c| !sorts.iter().any(|s| s.column == *c)).collect();
            let add_cols = unused.clone();
            let add_props = properties.clone();
            let add_panel = panel.clone();
            let clear_panel = panel.clone();
            v_flex()
                .id("sort-content")
                .w_80()
                .gap_2()
                .when(sorts.is_empty(), |this| {
                    this.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child("No sorts. Videos keep their manual order."),
                    )
                })
                .children(sorts.iter().enumerate().map(|(ix, sort)| {
                    let key = column_key(sort.column);
                    let label = column_name(sort.column, &properties).unwrap_or_default();
                    let (dir_panel, rm_panel) = (panel.clone(), panel.clone());
                    let (col_panel, col_list, col_props, cur) =
                        (panel.clone(), columns.clone(), properties.clone(), sort.column);
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new(SharedString::from(format!("sort-column-{key}")))
                                .outline()
                                .small()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .min_w_0()
                                        .child(Icon::new(column_icon(cur, &properties)).xsmall())
                                        .child(div().min_w_0().truncate().child(label)),
                                )
                                .dropdown_caret(true)
                                .dropdown_menu(move |menu, _, _| {
                                    col_list.iter().copied().fold(
                                        menu.scrollable(true).check_side(Side::Right),
                                        |menu, col| {
                                            let p = col_panel.clone();
                                            let name = column_name(col, &col_props).unwrap_or_default();
                                            menu.item(
                                                PopupMenuItem::new(name)
                                                    .icon(column_icon(col, &col_props))
                                                    .checked(col == cur)
                                                    .on_click(move |_, _, cx| {
                                                        _ = p.update(cx, |p, cx| {
                                                            p.update_view(|v| set_sort_column(&mut v.sorts, ix, col), cx)
                                                        });
                                                    }),
                                            )
                                        },
                                    )
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("sort-direction-{key}")))
                                .outline()
                                .small()
                                .w_32()
                                .icon(match sort.direction {
                                    SortDirection::Ascending => IconName::ArrowUp,
                                    SortDirection::Descending => IconName::ArrowDown,
                                })
                                .label(match sort.direction {
                                    SortDirection::Ascending => "Ascending",
                                    SortDirection::Descending => "Descending",
                                })
                                .on_click(move |_, _, cx| {
                                    _ = dir_panel.update(cx, |p, cx| {
                                        p.update_view(
                                            |v| {
                                                if let Some(s) = v.sorts.get_mut(ix) {
                                                    s.direction = match s.direction {
                                                        SortDirection::Ascending => SortDirection::Descending,
                                                        SortDirection::Descending => SortDirection::Ascending,
                                                    };
                                                }
                                            },
                                            cx,
                                        )
                                    });
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("sort-remove-{key}")))
                                .ghost()
                                .small()
                                .icon(IconName::X)
                                .tooltip("Remove sort")
                                .on_click(move |_, _, cx| {
                                    _ = rm_panel.update(cx, |p, cx| {
                                        p.update_view(
                                            |v| {
                                                if ix < v.sorts.len() {
                                                    v.sorts.remove(ix);
                                                }
                                            },
                                            cx,
                                        )
                                    });
                                }),
                        )
                }))
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new("sort-add")
                                .ghost()
                                .small()
                                .icon(IconName::Plus)
                                .label("Add sort")
                                .disabled(unused.is_empty())
                                .dropdown_menu(move |menu, _, _| {
                                    add_cols.iter().copied().fold(menu.scrollable(true), |menu, col| {
                                        let p = add_panel.clone();
                                        let name = column_name(col, &add_props).unwrap_or_default();
                                        menu.item(PopupMenuItem::new(name).icon(column_icon(col, &add_props)).on_click(
                                            move |_, _, cx| {
                                                _ = p.update(cx, |p, cx| {
                                                    p.update_view(
                                                        |v| {
                                                            if !v.sorts.iter().any(|s| s.column == col) {
                                                                v.sorts.push(SortSpec {
                                                                    column: col,
                                                                    direction: SortDirection::Ascending,
                                                                });
                                                            }
                                                        },
                                                        cx,
                                                    )
                                                });
                                            },
                                        ))
                                    })
                                }),
                        )
                        .when(!sorts.is_empty(), |this| {
                            this.child(Button::new("sort-clear").ghost().small().label("Clear sorts").on_click(
                                move |_, _, cx| {
                                    _ = clear_panel.update(cx, |p, cx| p.update_view(|v| v.sorts.clear(), cx));
                                },
                            ))
                        }),
                )
        })
        .into_any_element()
}

fn set_sort_column(sorts: &mut Vec<SortSpec>, ix: usize, column: Column) {
    if ix >= sorts.len() {
        return;
    }
    sorts[ix].column = column;
    let mut seen = Vec::new();
    sorts.retain(|s| {
        let first = !seen.contains(&s.column);
        seen.push(s.column);
        first
    });
}

fn properties_popover(
    view: &DatabaseView,
    properties: &[PropertyDef],
    panel: &WeakEntity<DatabasePanel>,
    _: &App,
) -> AnyElement {
    let columns = resolve_columns(view, properties);
    let properties = properties.to_vec();
    let panel = panel.clone();
    Popover::new("properties-popover")
        .anchor(Anchor::TopRight)
        .trigger(toolbar_button("properties", IconName::SlidersHorizontal, "Properties"))
        .content(move |_, _, cx| {
            let popover = cx.entity();
            v_flex()
                .id("properties-content")
                .w_64()
                .gap_1()
                .child(section_label("Shown in table", cx))
                .children(columns.iter().map(|layout| {
                    let column = layout.column;
                    let is_title = column == Column::Builtin(BuiltinField::Title);
                    let panel = panel.clone();
                    h_flex()
                        .gap_2()
                        .py_0p5()
                        .child(Icon::new(column_icon(column, &properties)).xsmall().text_color(cx.theme().muted_foreground))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .child(column_name(column, &properties).unwrap_or_default()),
                        )
                        .child(
                            Switch::new(SharedString::from(format!("show-{}", column_key(column))))
                                .small()
                                .checked(layout.visible)
                                .disabled(is_title)
                                .on_click(move |visible: &bool, _, cx| {
                                    let visible = *visible;
                                    _ = panel.update(cx, |p, cx| p.set_column_visible(column, visible, cx));
                                }),
                        )
                }))
                .child(h_flex().pt_1().child({
                    let (panel, popover) = (panel.clone(), popover.clone());
                    Button::new("new-property").ghost().small().icon(IconName::Plus).label("New property…").on_click(
                        move |_, window, cx| {
                            popover.update(cx, |p, cx| p.dismiss(window, cx));
                            _ = panel.update(cx, |p, cx| {
                                p.open_property_editor(None, PropertyEditorMode::Create, window, cx)
                            });
                        },
                    )
                }))
        })
        .into_any_element()
}
