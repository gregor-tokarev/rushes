//! Small presentation elements and icon helpers shared by table, board and properties.

use gpui_kit::assets::IconName;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable, Side, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Div, ElementId, InteractiveElement, Interactivity, IntoElement, ParentElement, RenderOnce, Role,
    SharedString, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Window, div, rems,
};
use rushes_core::{BuiltinField, Column, PropertyDef, PropertyKind, SelectOption, TagColor, ViewKind};

use super::colors::tag_colors;
use super::format;

pub(crate) const NO_OPTIONS_IN_TABLE: &str = "No options yet. Add them with Edit options… in the column’s menu.";
pub(crate) const NO_OPTIONS_ON_PAGE: &str =
    "No options yet. Add them with Edit options… in the property’s column menu in the Videos table.";

pub(crate) fn view_icon(kind: ViewKind) -> IconName {
    match kind {
        ViewKind::Table => IconName::Sheet,
        ViewKind::Board => IconName::SquareKanban,
    }
}

pub(crate) fn kind_icon(kind: &PropertyKind) -> IconName {
    match kind {
        PropertyKind::Text => IconName::TextAlignStart,
        PropertyKind::Number => IconName::Hash,
        PropertyKind::Select { .. } => IconName::CircleChevronDown,
        PropertyKind::MultiSelect { .. } => IconName::List,
        PropertyKind::Date => IconName::Calendar,
        PropertyKind::Checkbox => IconName::SquareCheck,
        PropertyKind::Url => IconName::Link,
    }
}

pub(crate) fn column_icon(column: Column, properties: &[PropertyDef]) -> IconName {
    match column {
        Column::Builtin(field) => match field {
            BuiltinField::Title => IconName::ALargeSmall,
            BuiltinField::Status => IconName::CircleDot,
            BuiltinField::Format => IconName::CircleChevronDown,
            BuiltinField::PublishDate => IconName::Calendar,
            BuiltinField::Tags => IconName::Tags,
            BuiltinField::Script => IconName::FileText,
            BuiltinField::Edit => IconName::WandSparkles,
            BuiltinField::Youtube => IconName::CirclePlay,
            BuiltinField::Channel => IconName::CircleUser,
            BuiltinField::CreatedAt | BuiltinField::UpdatedAt => IconName::Clock,
        },
        Column::Custom(id) => properties
            .iter()
            .find(|p| p.id == id)
            .map_or(IconName::TextAlignStart, |p| kind_icon(&p.kind)),
    }
}

#[derive(IntoElement)]
pub struct Chip {
    label: SharedString,
    color: TagColor,
    dot: bool,
    suffix: Option<AnyElement>,
}

impl Chip {
    pub fn new(label: impl Into<SharedString>, color: TagColor) -> Self {
        Self { label: label.into(), color, dot: false, suffix: None }
    }

    pub fn dot(mut self, dot: bool) -> Self {
        self.dot = dot;
        self
    }

    pub fn suffix(mut self, suffix: impl IntoElement) -> Self {
        self.suffix = Some(suffix.into_any_element());
        self
    }
}

impl RenderOnce for Chip {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = tag_colors(self.color, cx);
        Tag::custom(colors.background, colors.foreground, colors.background)
            .rounded(cx.theme().radius_tokens().sm)
            .px_1p5()
            .py_0()
            .gap_1()
            .flex_shrink_0()
            .min_w_0()
            .when(self.dot, |this| this.child(div().size_1p5().rounded_full().bg(colors.dot)))
            .child(div().min_w_0().truncate().child(self.label))
            .when_some(self.suffix, |this, suffix| this.pr_0p5().child(div().flex_none().child(suffix)))
    }
}

#[derive(IntoElement)]
pub struct CellButton {
    base: Stateful<Div>,
    open: bool,
}

impl CellButton {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self { base: div().id(id), open: false }
    }
}

impl Styled for CellButton {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for CellButton {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for CellButton {}

impl ParentElement for CellButton {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.base.extend(elements);
    }
}

impl Selectable for CellButton {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl DropdownMenu for CellButton {}

impl RenderOnce for CellButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let hover = cx.theme().secondary_hover;
        self.base
            .role(Role::Button)
            .flex()
            .items_center()
            .gap_1()
            .w_full()
            .min_h_6()
            .min_w_0()
            .overflow_hidden()
            .px_2()
            .rounded(cx.theme().radius_tokens().sm)
            .hover(move |this| this.bg(hover))
            .when(self.open, |this| this.bg(cx.theme().secondary_active))
    }
}

pub fn cell_slot(content: impl IntoElement) -> Div {
    v_flex().size_full().min_w_0().justify_center().child(content)
}

pub fn static_cell(content: impl IntoElement) -> Div {
    h_flex().min_w_0().px_1().child(content)
}

pub fn chip_line(chips: impl IntoIterator<Item = AnyElement>) -> Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .h(rems(1.25))
        .flex_wrap()
        .gap_1()
        .overflow_hidden()
        .children(chips.into_iter().map(|c| div().min_w_0().child(c)))
}

pub fn attempt_hint(id: ElementId, icon: IconName, tooltip: SharedString, cx: &App) -> impl IntoElement {
    div()
        .id(id)
        .flex_shrink_0()
        .role(Role::Image)
        .aria_label(tooltip.clone())
        .child(muted_icon(icon, cx))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
}

pub fn youtube_gone(id: ElementId) -> impl IntoElement {
    h_flex()
        .id(id)
        .min_w_0()
        .aria_label(format::YOUTUBE_GONE_CHIP)
        .child(Chip::new(format::YOUTUBE_GONE_CHIP, TagColor::Gray).dot(true))
        .tooltip(|window, cx| Tooltip::new(format::YOUTUBE_GONE_DETAIL).build(window, cx))
}

pub fn count_badge(count: usize, cx: &App) -> Div {
    h_flex()
        .h_4()
        .min_w_4()
        .px_1()
        .justify_center()
        .rounded_full()
        .text_xs()
        .bg(cx.theme().primary)
        .text_color(cx.theme().primary_foreground)
        .child(count.to_string())
}

pub fn empty_value(cx: &App) -> Div {
    div().text_color(cx.theme().muted_foreground.opacity(0.6)).child("—")
}

pub fn muted_icon(icon: IconName, cx: &App) -> Icon {
    Icon::new(icon).xsmall().text_color(cx.theme().muted_foreground)
}

pub(crate) fn select_menu(
    menu: PopupMenu,
    options: &[SelectOption],
    current: Option<&str>,
    no_options: &'static str,
    set: impl Fn(Option<String>, &mut App) + Clone + 'static,
) -> PopupMenu {
    if options.is_empty() {
        return menu.label(no_options);
    }
    let menu = options.iter().fold(menu.scrollable(true).check_side(Side::Right), |menu, option| {
        let (name, color, id, set) = (option.name.clone(), option.color, option.id.clone(), set.clone());
        menu.item(
            PopupMenuItem::element(move |_, _| Chip::new(name.clone(), color))
                .checked(current == Some(option.id.as_str()))
                .on_click(move |_, _, cx| set(Some(id.clone()), cx)),
        )
    });
    match current {
        Some(_) => menu.separator().item(PopupMenuItem::new("Clear").icon(IconName::X).on_click(move |_, _, cx| set(None, cx))),
        None => menu,
    }
}

pub(crate) fn multi_select_list(
    options: &[SelectOption],
    selected: &[String],
    no_options: &'static str,
    toggle: impl Fn(&str, &mut App) + Clone + 'static,
    cx: &App,
) -> Div {
    v_flex()
        .gap_1()
        .min_w_48()
        .children(options.iter().map(|option| {
            let (toggle, id) = (toggle.clone(), option.id.clone());
            Checkbox::new(SharedString::from(format!("option-{}", option.id)))
                .accessibility_label(option.name.clone())
                .checked(selected.contains(&option.id))
                .on_click(move |_, _, cx| toggle(&id, cx))
                .child(h_flex().child(Chip::new(option.name.clone(), option.color)))
        }))
        .when(options.is_empty(), |this| {
            this.child(div().text_sm().text_color(cx.theme().muted_foreground).child(no_options))
        })
}
