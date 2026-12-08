//! The dialog form that adds a property, renames one or edits its options.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Side, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Subscription, Window, div,
};
use rushes_core::{PropertyDef, PropertyId, PropertyKind, SelectOption, TagColor};

use super::colors::tag_colors;
use super::elements::{Chip, kind_icon};
use super::panel::TEXT_ENTRY_CONTEXT;
use crate::ui::dialog::form_footer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PropertyEditorMode {
    Create,
    Rename,
    Edit,
}

const KINDS: [fn() -> PropertyKind; 7] = [
    || PropertyKind::Text,
    || PropertyKind::Number,
    || PropertyKind::Select { options: Vec::new() },
    || PropertyKind::MultiSelect { options: Vec::new() },
    || PropertyKind::Date,
    || PropertyKind::Checkbox,
    || PropertyKind::Url,
];

struct OptionDraft {
    id: String,
    color: TagColor,
    name: Entity<InputState>,
}

pub(crate) struct PropertyEditor {
    mode: PropertyEditorMode,
    existing: Option<PropertyDef>,
    position: i32,
    name: Entity<InputState>,
    kind: PropertyKind,
    options: Vec<OptionDraft>,
    new_option: Entity<InputState>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl PropertyEditor {
    pub fn new(
        existing: Option<PropertyDef>,
        mode: PropertyEditorMode,
        position: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let current_name = existing.as_ref().map(|d| d.name.clone()).unwrap_or_default();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Property name").default_value(current_name));
        let new_option = cx.new(|cx| InputState::new(window, cx).placeholder("Add an option…"));
        let kind = existing.as_ref().map_or(PropertyKind::Text, |d| d.kind.clone());
        let options = kind
            .options()
            .iter()
            .map(|o| OptionDraft {
                id: o.id.clone(),
                color: o.color,
                name: cx.new(|cx| InputState::new(window, cx).default_value(o.name.clone())),
            })
            .collect();
        let subscriptions =
            vec![cx.subscribe_in(&new_option, window, |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let name = input.read(cx).value().trim().to_string();
                    if !name.is_empty() {
                        input.update(cx, |i, cx| i.set_value("", window, cx));
                        this.add_option(name, window, cx);
                    }
                }
            })];
        Self { mode, existing, position, name, kind, options, new_option, error: None, _subscriptions: subscriptions }
    }

    pub fn open(
        editor: Entity<Self>,
        save: impl Fn(PropertyDef, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) {
        let save = std::rc::Rc::new(save);
        let (title, commit) = match editor.read(cx).mode {
            PropertyEditorMode::Create => ("New property", "Create"),
            PropertyEditorMode::Rename => ("Rename property", "Rename"),
            PropertyEditorMode::Edit => ("Edit property", "Save"),
        };
        let name = editor.read(cx).name.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            let (editor, save) = (editor.clone(), save.clone());
            dialog
                .title(title)
                .width(window.rem_size() * 28.)
                .child(editor.clone())
                .footer(form_footer("property-cancel", "property-commit", commit))
                .on_ok(move |_, _, cx| match editor.read(cx).build(cx) {
                    Ok(def) => {
                        save(def, cx);
                        true
                    }
                    Err(error) => {
                        editor.update(cx, |e, cx| {
                            e.error = Some(error);
                            cx.notify();
                        });
                        false
                    }
                })
        });
        name.update(cx, |i, cx| i.focus(window, cx));
    }

    fn build(&self, cx: &App) -> Result<PropertyDef, SharedString> {
        let name = self.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            return Err("Give the property a name.".into());
        }
        let mut options: Vec<SelectOption> = self
            .options
            .iter()
            .filter_map(|d| {
                let n = d.name.read(cx).value().trim().to_string();
                (!n.is_empty()).then(|| SelectOption { id: d.id.clone(), name: n, color: d.color })
            })
            .collect();
        let pending = self.new_option.read(cx).value().trim().to_string();
        if !pending.is_empty() && !options.iter().any(|o| o.name.eq_ignore_ascii_case(&pending)) {
            options.push(SelectOption {
                id: PropertyId::new().to_string(),
                name: pending,
                color: option_color(self.options.len()),
            });
        }
        let kind = match &self.kind {
            PropertyKind::Select { .. } => PropertyKind::Select { options },
            PropertyKind::MultiSelect { .. } => PropertyKind::MultiSelect { options },
            k => k.clone(),
        };
        Ok(match &self.existing {
            Some(existing) => PropertyDef { name, kind, ..existing.clone() },
            None => PropertyDef { id: PropertyId::new(), name, kind, position: self.position },
        })
    }

    fn add_option(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.options.iter().any(|d| d.name.read(cx).value().trim().eq_ignore_ascii_case(&name)) {
            return;
        }
        self.options.push(OptionDraft {
            id: PropertyId::new().to_string(),
            color: option_color(self.options.len()),
            name: cx.new(|cx| InputState::new(window, cx).default_value(name)),
        });
        cx.notify();
    }

    fn render_kind_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = cx.weak_entity();
        let current = self.kind.label();
        Button::new("property-kind")
            .outline()
            .w_full()
            .accessibility_label(current)
            .child(h_flex().gap_2().child(Icon::new(kind_icon(&self.kind)).small()).child(current))
            .dropdown_caret(true)
            .disabled(self.existing.is_some())
            .dropdown_menu(move |menu, _, _| {
                KINDS.iter().fold(menu.scrollable(true).check_side(Side::Right), |menu, kind| {
                    let kind = kind();
                    let (editor, chosen) = (editor.clone(), kind.clone());
                    menu.item(
                        PopupMenuItem::new(kind.label()).icon(kind_icon(&kind)).checked(kind.label() == current).on_click(
                            move |_, _, cx| {
                                let kind = chosen.clone();
                                _ = editor.update(cx, |e, cx| {
                                    e.kind = kind;
                                    cx.notify();
                                });
                            },
                        ),
                    )
                })
            })
    }

    fn render_options(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = cx.weak_entity();
        v_flex()
            .gap_1p5()
            .child(field_label("Options", cx))
            .children(self.options.iter().map(|draft| {
                let dot = tag_colors(draft.color, cx).dot;
                let (id, current) = (draft.id.clone(), draft.color);
                let (color_editor, remove_editor, remove_id) = (editor.clone(), editor.clone(), id.clone());
                h_flex()
                    .gap_1()
                    .child(
                        Button::new(SharedString::from(format!("option-color-{id}")))
                            .ghost()
                            .small()
                            .tooltip("Colour")
                            .child(div().size_3().rounded_full().bg(dot))
                            .dropdown_menu(move |menu, _, _| {
                                TagColor::ALL.into_iter().fold(menu, |menu, color| {
                                    let (editor, id) = (color_editor.clone(), id.clone());
                                    menu.item(
                                        PopupMenuItem::element(move |_, _| Chip::new(color.label(), color))
                                            .checked(color == current)
                                            .on_click(move |_, _, cx| {
                                                _ = editor.update(cx, |e, cx| {
                                                    if let Some(d) = e.options.iter_mut().find(|d| d.id == id) {
                                                        d.color = color;
                                                        cx.notify();
                                                    }
                                                });
                                            }),
                                    )
                                })
                            }),
                    )
                    .child(div().flex_1().child(Input::new(&draft.name)))
                    .child(
                        Button::new(SharedString::from(format!("option-remove-{remove_id}")))
                            .ghost()
                            .small()
                            .icon(IconName::X)
                            .tooltip("Remove option")
                            .on_click(move |_, _, cx| {
                                _ = remove_editor.update(cx, |e, cx| {
                                    e.options.retain(|d| d.id != remove_id);
                                    cx.notify();
                                });
                            }),
                    )
            }))
            .child(
                div().key_context(TEXT_ENTRY_CONTEXT).child(
                    Input::new(&self.new_option)
                        .id("new-option")
                        .prefix(Icon::new(IconName::Plus).xsmall().text_color(cx.theme().muted_foreground)),
                ),
            )
    }
}

impl Render for PropertyEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_options = matches!(self.kind, PropertyKind::Select { .. } | PropertyKind::MultiSelect { .. });
        v_flex()
            .pt_2()
            .gap_4()
            .child(v_flex().gap_1p5().child(field_label("Name", cx)).child(Input::new(&self.name).id("property-name")))
            .when(self.mode != PropertyEditorMode::Rename, |this| {
                this.child(v_flex().gap_1p5().child(field_label("Type", cx)).child(self.render_kind_picker(cx)))
            })
            .when(has_options && self.mode != PropertyEditorMode::Rename, |this| this.child(self.render_options(cx)))
            .when_some(self.error.clone(), |this, e| this.child(div().text_sm().text_color(cx.theme().danger).child(e)))
    }
}

fn option_color(count: usize) -> TagColor {
    TagColor::ALL[1 + count % (TagColor::ALL.len() - 1)]
}

fn field_label(label: &'static str, cx: &App) -> Div {
    div().text_sm().font_weight(FontWeight::MEDIUM).text_color(cx.theme().foreground).child(label)
}
