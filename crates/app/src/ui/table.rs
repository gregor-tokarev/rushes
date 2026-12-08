//! Collection tables whose rows open something (Pipelines, Uploads).

use std::rc::Rc;

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{ActiveTheme as _, InteractiveElementExt as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Div, ElementId, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement as _, Rems, RenderOnce, Role, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div,
};

use super::{KeyboardFocus as _, PAGE_INSET};

const FILL_MIN_WIDTH: Rems = Rems(10.);

#[derive(Clone, Copy, Debug)]
pub struct TableColumn {
    label: &'static str,
    width: Option<Rems>,
    end: bool,
}

impl TableColumn {
    pub const fn fill(label: &'static str) -> Self {
        Self { label, width: None, end: false }
    }

    pub const fn fixed(label: &'static str, width: Rems) -> Self {
        Self { label, width: Some(width), end: false }
    }

    pub const fn end(mut self) -> Self {
        self.end = true;
        self
    }

    pub const fn optional(self) -> Self {
        self
    }

    fn needs(self) -> f32 {
        self.width.unwrap_or(FILL_MIN_WIDTH).0
    }

    fn cell(self, content: impl IntoElement) -> Div {
        let padding = Size::Medium.table_cell_padding().left;
        div()
            .flex()
            .items_center()
            .min_w_0()
            .px(padding)
            .map(|this| match self.width {
                Some(width) => this.w(width).flex_none(),
                None => this.flex_1().min_w(FILL_MIN_WIDTH),
            })
            .when(self.end, |this| this.justify_end())
            .child(content)
    }
}

#[derive(IntoElement)]
pub struct CollectionTable {
    id: ElementId,
    columns: &'static [TableColumn],
    rows: Vec<TableRowButton>,
}

impl CollectionTable {
    pub fn new(id: impl Into<ElementId>, columns: &'static [TableColumn]) -> Self {
        Self { id: id.into(), columns, rows: Vec::new() }
    }

    pub fn rows(mut self, rows: impl IntoIterator<Item = TableRowButton>) -> Self {
        self.rows.extend(rows);
        self
    }
}

#[derive(Clone, Default)]
struct TableScroll {
    rows: ScrollHandle,
    sideways: ScrollHandle,
}

impl RenderOnce for CollectionTable {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll = window.use_keyed_state(self.id.clone(), cx, |_, _| TableScroll::default()).read(cx).clone();
        let needs = Rems(self.columns.iter().map(|c| c.needs()).sum::<f32>() + PAGE_INSET.0 * 2.);
        let header_h = Size::Medium.table_row_height();
        let rows = div()
            .id((self.id.clone(), "rows"))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .lock_scroll_axis()
            .track_scroll(&scroll.rows)
            .child(v_flex().w_full().pb_8().children(self.rows));
        let header = h_flex()
            .id((self.id.clone(), "header"))
            .w_full()
            .flex_shrink_0()
            .h(header_h)
            .bg(cx.theme().tokens.table_head)
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .border_b_1()
            .border_color(cx.theme().table_row_border)
            .children(self.columns.iter().map(|c| c.cell(div().truncate().child(c.label))));
        let table = v_flex().flex_none().h_full().w(needs).min_w_full().px(PAGE_INSET).child(header).child(rows);
        let sideways = div()
            .id((self.id.clone(), "sideways"))
            .flex()
            .size_full()
            .overflow_x_scroll()
            .lock_scroll_axis()
            .track_scroll(&scroll.sideways)
            .child(table);

        div()
            .id(self.id.clone())
            .relative()
            .size_full()
            .child(sideways)
            .child(
                div().absolute().top(header_h).bottom_0().left_0().right_0().child(
                    Scrollbar::vertical(&scroll.rows).id((self.id.clone(), "rows-scrollbar")).viewport_from_layout(),
                ),
            )
            .child(div().absolute().inset_0().child(
                Scrollbar::horizontal(&scroll.sideways).id((self.id, "sideways-scrollbar")).viewport_from_layout(),
            ))
    }
}

type OpenCallback = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct TableRowButton {
    id: ElementId,
    label: SharedString,
    cells: Vec<(TableColumn, AnyElement)>,
    on_open: Option<OpenCallback>,
}

impl TableRowButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self { id: id.into(), label: label.into(), cells: Vec::new(), on_open: None }
    }

    pub fn cell(mut self, column: TableColumn, content: impl IntoElement) -> Self {
        self.cells.push((column, content.into_any_element()));
        self
    }

    pub fn action_cell(self, column: TableColumn, content: impl IntoElement) -> Self {
        let controls = div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(content);
        self.cell(column, controls)
    }

    pub fn on_open(mut self, open: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_open = Some(Rc::new(open));
        self
    }
}

impl RenderOnce for TableRowButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let (hover, border) = (theme.tokens.table_hover, theme.table_row_border);
        let row = h_flex()
            .id(self.id.clone())
            .w_full()
            .min_h(Size::Medium.table_row_height())
            .py_1p5()
            .text_sm()
            .border_b_1()
            .border_color(border)
            .children(self.cells.into_iter().map(|(c, content)| c.cell(content)));
        let Some(open) = self.on_open else { return row.aria_label(self.label) };
        let focus = window.use_keyed_state(self.id, cx, |_, cx| cx.focus_handle().tab_stop(true)).read(cx).clone();
        let (key_open, key_focus) = (open.clone(), focus.clone());
        row.role(Role::Button)
            .aria_label(self.label)
            .keyboard_focus(&focus, window, cx)
            .hover(move |this| this.bg(hover))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if key_focus.is_focused(window) && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    key_open(window, cx);
                }
            })
            .on_click(move |_, window, cx| open(window, cx))
    }
}
