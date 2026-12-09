//! Media folder field shared by Settings and onboarding.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div,
};
use rushes_core::input::{display_user_path, expand_user_path};
use rushes_core::media::default_media_root;

use crate::state::{AppEvent, AppState, folder_error_reason};

pub struct MediaFolderField {
    id: ElementId,
    state: Entity<AppState>,
    input: Entity<InputState>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl MediaFolderField {
    pub fn new(id: impl Into<ElementId>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let shown = display_user_path(&state.read(cx).settings().resolved_media_root());
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(display_user_path(&default_media_root())).default_value(shown)
        });
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Blur | InputEvent::PressEnter { .. } => {
                    this.commit(window, cx);
                }
                InputEvent::Change if this.error.take().is_some() => cx.notify(),
                _ => {}
            }),
            cx.subscribe_in(&state, window, |this, _, event: &AppEvent, window, cx| {
                let editing = this.input.read(cx).focus_handle(cx).is_focused(window) || this.error.is_some();
                if *event == AppEvent::SettingsChanged && !editing {
                    this.show_effective(window, cx);
                }
            }),
        ];
        Self { id: id.into(), state, input, error: None, _subscriptions: subscriptions }
    }

    fn typed_root(&self, cx: &App) -> Result<Option<PathBuf>, SharedString> {
        let text = self.input.read(cx).value();
        if text.trim().is_empty() {
            return Ok(None);
        }
        let root = expand_user_path(&text).map_err(|e| SharedString::from(e.to_string()))?;
        Ok((root != default_media_root()).then_some(root))
    }

    pub fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let root = match self.typed_root(cx) {
            Ok(root) => root,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return false;
            }
        };
        let folder = root.clone().unwrap_or_else(default_media_root);
        if let Err(error) = fs::create_dir_all(&folder) {
            self.error = Some(format!("{} Choose another folder.", folder_error_reason(&folder, &error)).into());
            cx.notify();
            return false;
        }
        self.error = None;
        self.state.update(cx, |state, cx| state.update_settings(cx, |s| s.media_root = root));
        self.show_effective(window, cx);
        true
    }

    pub fn commit_before_quit(&mut self, cx: &mut Context<Self>) {
        let Ok(root) = self.typed_root(cx) else { return };
        if root == self.state.read(cx).settings().media_root {
            return;
        }
        let folder = root.clone().unwrap_or_else(default_media_root);
        if fs::create_dir_all(&folder).is_ok() {
            self.state.update(cx, |state, cx| state.update_settings(cx, |s| s.media_root = root));
        }
    }

    fn show_effective(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = display_user_path(&self.state.read(cx).settings().resolved_media_root());
        if self.input.read(cx).value() != shown {
            self.input.update(cx, |input, cx| input.set_value(shown, window, cx));
        }
        cx.notify();
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            if let Some(path) = paths.into_iter().next() {
                _ = this.update_in(cx, |this, window, cx| {
                    this.input.update(cx, |input, cx| input.set_value(display_user_path(&path), window, cx));
                    this.commit(window, cx);
                });
            }
        })
        .detach();
    }
}

impl Render for MediaFolderField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let child_id = |name: &'static str| ElementId::NamedChild(Arc::new(self.id.clone()), name.into());
        v_flex()
            .w_full()
            .min_w_0()
            .gap_1p5()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(Input::new(&self.input).id(self.id.clone()).flex_1().min_w_0())
                    .child(
                        Button::new(child_id("choose"))
                            .outline()
                            .label("Choose…")
                            .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx))),
                    ),
            )
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id(child_id("error"))
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(error),
                )
            })
    }
}
