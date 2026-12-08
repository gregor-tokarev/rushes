//! Tooltips that explain a passing state, such as why a control is disabled.

use gpui_kit::component::h_flex;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Div, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, Stateful,
    StatefulInteractiveElement as _,
};

pub fn state_tooltip(
    id: impl Into<ElementId>,
    reason: Option<SharedString>,
    control: impl IntoElement,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .child(control)
        .when_some(reason, |this, reason| this.tooltip(move |window, cx| Tooltip::new(reason.clone()).build(window, cx)))
}
