//! [`AiSettings`]: the AI editing section of the Settings page.

use std::path::Path;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::setting::{SettingField, SettingGroup, SettingItem};
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Axis, Context, Div, Entity, Focusable as _, IntoElement, ParentElement as _, Rems,
    SharedString, Styled as _, Subscription, Task, Window, div,
};
use rushes_core::input::{display_user_path, expand_user_path};
use rushes_core::settings::{
    AgentHarness, DEFAULT_AGENT_COMMAND, DEFAULT_ANTIGRAVITY_COMMAND, DEFAULT_CODEX_COMMAND, PipelineSettings,
    data_dir, read_elevenlabs_key, write_elevenlabs_key,
};

use super::brief::COLOR_GRADES;
use super::doctor::DoctorChecklist;
use super::service::PipelineService;
use crate::state::{AppEvent, AppState};
use crate::ui::{FIELD_MAX_WIDTH, setting_group};

const SAVE_DELAY: Duration = Duration::from_millis(600);
const TRAILING_FIELD_WIDTH: Rems = Rems(10.);
const CLAUDE_MODELS: [(&str, &str); 3] = [("opus", "Opus"), ("sonnet", "Sonnet"), ("haiku", "Haiku")];
const DEFAULT_MODEL_LABEL: &str = "Agent default";
const CUSTOM_MODEL_LABEL: &str = "Custom…";

#[derive(Clone, Debug, PartialEq, Eq)]
enum ModelChoice {
    Default,
    Named(SharedString),
    Custom,
}

pub struct AiSettings {
    state: Entity<AppState>,
    agent_command: Entity<InputState>,
    codex_command: Entity<InputState>,
    antigravity_command: Entity<InputState>,
    custom_model: Entity<InputState>,
    elevenlabs_key: Entity<InputState>,
    extra_instructions: Entity<TextareaState>,
    target_length: Entity<InputState>,
    agent_harness: AgentHarness,
    custom_model_picked: bool,
    doctor: Entity<DoctorChecklist>,
    save_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl AiSettings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let settings = state.read(cx).settings().pipeline.clone();
        let input = |value: String, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
        };
        let agent_command = input(display_command(&settings.agent_command), DEFAULT_AGENT_COMMAND, window, cx);
        let codex_command = input(display_command(&settings.codex_command), DEFAULT_CODEX_COMMAND, window, cx);
        let antigravity_command =
            input(display_command(&settings.antigravity_command), DEFAULT_ANTIGRAVITY_COMMAND, window, cx);
        let custom_model = input(selected_model(&settings).unwrap_or_default().to_owned(), "Model name", window, cx);
        let target_length = input(settings.default_preferences.target_length.clone(), "Natural length", window, cx);
        let elevenlabs_key = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Paste your key")
                .default_value(read_elevenlabs_key(&data_dir()).unwrap_or_default())
        });
        let extra_instructions = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("For example: keep my intro jingle, never cut mid-sentence.")
                .default_value(settings.extra_instructions.clone())
        });
        let doctor = cx.new(|cx| DoctorChecklist::new(window, cx));

        let mut subscriptions = vec![
            cx.subscribe_in(&state, window, |this, _, event: &AppEvent, window, cx| {
                if *event == AppEvent::SettingsChanged {
                    this.sync_from_settings(window, cx);
                }
            }),
            cx.observe(&PipelineService::global(cx), |_, _, cx| cx.notify()),
            cx.subscribe(&custom_model, |this, _, event: &InputEvent, _| {
                if matches!(event, InputEvent::Change) {
                    this.custom_model_picked = true;
                }
            }),
            cx.on_release(|this, cx| {
                if this.save_task.is_some() {
                    this.write_text(cx);
                }
            }),
        ];
        for field in [&agent_command, &codex_command, &antigravity_command, &custom_model, &target_length, &elevenlabs_key]
        {
            subscriptions.push(cx.subscribe(field, |this, _, event: &InputEvent, cx| this.on_text_event(event, cx)));
        }
        subscriptions
            .push(cx.subscribe(&extra_instructions, |this, _, event: &InputEvent, cx| this.on_text_event(event, cx)));

        Self {
            state,
            agent_command,
            codex_command,
            antigravity_command,
            custom_model,
            elevenlabs_key,
            extra_instructions,
            target_length,
            agent_harness: settings.agent_harness,
            custom_model_picked: false,
            doctor,
            save_task: None,
            _subscriptions: subscriptions,
        }
    }

    fn on_text_event(&mut self, event: &InputEvent, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => {
                self.save_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SAVE_DELAY).await;
                    _ = this.update(cx, |this, cx| this.save_text(cx));
                }));
            }
            InputEvent::Blur => self.save_text(cx),
            _ => {}
        }
    }

    fn save_text(&mut self, cx: &mut Context<Self>) {
        self.write_text(cx);
        cx.notify();
    }

    fn write_text(&mut self, cx: &mut App) {
        self.save_task = None;
        let agent_command = command_input(&self.agent_command.read(cx).value(), DEFAULT_AGENT_COMMAND);
        let codex_command = command_input(&self.codex_command.read(cx).value(), DEFAULT_CODEX_COMMAND);
        let antigravity_command =
            command_input(&self.antigravity_command.read(cx).value(), DEFAULT_ANTIGRAVITY_COMMAND);
        let extra_instructions = self.extra_instructions.read(cx).value().to_string();
        let target_length = self.target_length.read(cx).value().trim().to_string();
        let custom_model = (self.model_choice(cx) == ModelChoice::Custom).then(|| self.custom_model_value(cx));
        let key = self.elevenlabs_key.read(cx).value().trim().to_string();
        if read_elevenlabs_key(&data_dir()).unwrap_or_default() != key {
            match write_elevenlabs_key(&data_dir(), &key) {
                Ok(()) => PipelineService::global(cx).update(cx, |s, cx| s.refresh_doctor(cx)),
                Err(error) => {
                    let msg = SharedString::from(format!("Couldn’t save the ElevenLabs key: {error}"));
                    self.state.update(cx, |_, cx| cx.emit(AppEvent::Error(msg)));
                }
            }
        }
        self.state.update(cx, |state, cx| {
            state.update_settings(cx, |settings| {
                let p = &mut settings.pipeline;
                p.agent_command = agent_command;
                p.codex_command = codex_command;
                p.antigravity_command = antigravity_command;
                p.extra_instructions = extra_instructions;
                p.default_preferences.target_length = target_length;
                if let Some(model) = custom_model {
                    match self.agent_harness {
                        AgentHarness::Claude => p.model = model,
                        AgentHarness::Codex => p.codex_model = model,
                        AgentHarness::Antigravity => p.antigravity_model = model,
                    }
                }
            })
        });
    }

    fn custom_model_value(&self, cx: &App) -> Option<String> {
        Some(self.custom_model.read(cx).value().trim().to_string()).filter(|m| !m.is_empty())
    }

    fn named_models(&self, cx: &App) -> Option<Vec<(SharedString, SharedString)>> {
        match self.agent_harness {
            AgentHarness::Claude => Some(CLAUDE_MODELS.iter().map(|&(s, l)| (s.into(), l.into())).collect()),
            harness => PipelineService::global(cx).read(cx).catalog_models(harness, cx).map(|models| {
                models.iter().map(|(slug, name)| (slug.clone().into(), name.clone().into())).collect()
            }),
        }
    }

    fn model_choice(&self, cx: &App) -> ModelChoice {
        if self.custom_model_picked {
            return ModelChoice::Custom;
        }
        let settings = &self.state.read(cx).settings().pipeline;
        let Some(model) = selected_model(settings).map(str::trim).filter(|m| !m.is_empty()) else {
            return ModelChoice::Default;
        };
        match self.named_models(cx) {
            None => ModelChoice::Named(model.to_owned().into()),
            Some(named) if named.iter().any(|(slug, _)| slug == model) => ModelChoice::Named(model.to_owned().into()),
            Some(_) => ModelChoice::Custom,
        }
    }

    fn set_model(&mut self, choice: ModelChoice, window: &mut Window, cx: &mut Context<Self>) {
        let value = match &choice {
            ModelChoice::Default => None,
            ModelChoice::Named(slug) => Some(slug.to_string()),
            ModelChoice::Custom if self.model_choice(cx) == ModelChoice::Custom => self.custom_model_value(cx),
            ModelChoice::Custom => None,
        };
        self.custom_model_picked = choice == ModelChoice::Custom;
        let text = value.clone().unwrap_or_default();
        self.custom_model.update(cx, |i, cx| i.set_value(text, window, cx));
        if self.custom_model_picked {
            self.custom_model.update(cx, |i, cx| i.focus(window, cx));
        }
        let harness = self.agent_harness;
        self.state.update(cx, |s, cx| {
            s.update_settings(cx, |st| match harness {
                AgentHarness::Claude => st.pipeline.model = value,
                AgentHarness::Codex => st.pipeline.codex_model = value,
                AgentHarness::Antigravity => st.pipeline.antigravity_model = value,
            })
        });
        cx.notify();
    }

    fn sync_from_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pipeline = self.state.read(cx).settings().pipeline.clone();
        if self.agent_harness != pipeline.agent_harness {
            self.agent_harness = pipeline.agent_harness;
            self.custom_model_picked = false;
            let value = selected_model(&pipeline).unwrap_or_default().to_owned();
            self.custom_model.update(cx, |i, cx| i.set_value(value, window, cx));
        }
        for (input, value) in [
            (&self.agent_command, display_command(&pipeline.agent_command)),
            (&self.codex_command, display_command(&pipeline.codex_command)),
            (&self.antigravity_command, display_command(&pipeline.antigravity_command)),
            (&self.target_length, pipeline.default_preferences.target_length.clone()),
        ] {
            if !input.focus_handle(cx).is_focused(window) && input.read(cx).value().trim() != value.trim() {
                input.update(cx, |i, cx| i.set_value(value, window, cx));
            }
        }
        if !self.extra_instructions.focus_handle(cx).is_focused(window)
            && self.extra_instructions.read(cx).value() != pipeline.extra_instructions.as_str()
        {
            self.extra_instructions.update(cx, |i, cx| i.set_value(pipeline.extra_instructions, window, cx));
        }
        cx.notify();
    }

    fn render_model(&self, view: Entity<Self>, cx: &App) -> Div {
        let current = self.model_choice(cx);
        let custom = current == ModelChoice::Custom;
        let mut named = self.named_models(cx).unwrap_or_default();
        if let ModelChoice::Named(slug) = &current
            && !named.iter().any(|(n, _)| n == slug)
        {
            named.push((slug.clone(), slug.clone()));
        }
        let mut choices = vec![(ModelChoice::Default, SharedString::from(DEFAULT_MODEL_LABEL))];
        choices.extend(named.into_iter().map(|(slug, label)| (ModelChoice::Named(slug), label)));
        choices.push((ModelChoice::Custom, CUSTOM_MODEL_LABEL.into()));
        let label = choices
            .iter()
            .find(|(c, _)| *c == current)
            .map_or_else(|| SharedString::from(CUSTOM_MODEL_LABEL), |(_, l)| l.clone());
        let error = PipelineService::global(cx)
            .read(cx)
            .catalog_error(self.agent_harness, cx)
            .map(|err| {
                let reason = err.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("unknown error");
                format!("Couldn’t list {} models: {reason}", self.agent_harness.label())
            });
        let settings = view.downgrade();
        v_flex()
            .gap_2()
            .when(custom, |this| this.w(TRAILING_FIELD_WIDTH))
            .child(
                Button::new("ai-settings-model")
                    .outline()
                    .label(SharedString::from(label.trim_end_matches('…').to_owned()))
                    .dropdown_caret(true)
                    .dropdown_menu(move |mut menu, _, _| {
                        for (choice, label) in &choices {
                            let (settings, choice) = (settings.clone(), choice.clone());
                            menu = menu.item(PopupMenuItem::new(label.clone()).checked(choice == current).on_click(
                                move |_, window, cx| {
                                    let choice = choice.clone();
                                    _ = settings.update(cx, |this, cx| this.set_model(choice, window, cx));
                                },
                            ));
                        }
                        menu
                    }),
            )
            .when(custom, |this| this.child(Input::new(&self.custom_model).id("ai-settings-custom-model")))
            .when_some(error, |this, msg| {
                this.child(div().w(TRAILING_FIELD_WIDTH).text_sm().text_color(cx.theme().danger).child(msg))
            })
    }

    pub fn setting_groups(view: &Entity<Self>) -> Vec<SettingGroup> {
        let v = |view: &Entity<Self>| view.clone();
        let harness_options: Vec<(SharedString, SharedString)> =
            [AgentHarness::Codex, AgentHarness::Claude, AgentHarness::Antigravity]
                .into_iter()
                .map(|h| (harness_key(h), SharedString::from(h.label())))
                .collect();
        let grade_options: Vec<(SharedString, SharedString)> =
            COLOR_GRADES.into_iter().map(|(val, label)| (SharedString::from(val), SharedString::from(label))).collect();
        vec![
            setting_group().title("Agent").items(vec![
                SettingItem::new(
                    "Agent harness",
                    SettingField::dropdown(
                        harness_options,
                        |cx: &App| harness_key(AppState::global(cx).read(cx).settings().pipeline.agent_harness),
                        {
                            let view = v(view);
                            move |key: SharedString, cx: &mut App| {
                                let harness = match key.as_ref() {
                                    "claude" => AgentHarness::Claude,
                                    "antigravity" => AgentHarness::Antigravity,
                                    _ => AgentHarness::Codex,
                                };
                                view.update(cx, |this, cx| this.write_text(cx));
                                AppState::global(cx)
                                    .update(cx, |s, cx| s.update_settings(cx, |st| st.pipeline.agent_harness = harness));
                            }
                        },
                    ),
                )
                .description("Choose Codex, Claude Code or Antigravity CLI for new AI edits and YouTube details."),
                stacked_input("Claude Code command", "Path or command on PATH.", {
                    let view = v(view);
                    move |_, cx| Input::new(&view.read(cx).agent_command).id("ai-settings-agent-command")
                }),
                stacked_input("Codex command", "Also used to draw thumbnails, whichever harness you choose.", {
                    let view = v(view);
                    move |_, cx| Input::new(&view.read(cx).codex_command).id("ai-settings-codex-command")
                }),
                stacked_input("Antigravity CLI command", "Path or command on PATH (agy).", {
                    let view = v(view);
                    move |_, cx| Input::new(&view.read(cx).antigravity_command).id("ai-settings-antigravity-command")
                }),
                SettingItem::new(
                    "Model",
                    SettingField::render({
                        let view = v(view);
                        move |_, _, cx| view.read(cx).render_model(view.clone(), cx)
                    }),
                )
                .description("Agent default uses the selected harness’s model. Each harness keeps its own choice."),
                stacked_input(
                    "ElevenLabs API key",
                    "Transcribes footage locally. Kept in an owner-only file in your data folder.",
                    {
                        let view = v(view);
                        move |_, cx| Input::new(&view.read(cx).elevenlabs_key).mask_toggle().id("ai-settings-elevenlabs-key")
                    },
                ),
            ]),
            setting_group().title("Edits").items(vec![
                SettingItem::new(
                    "Standing instructions",
                    SettingField::render({
                        let view = v(view);
                        move |_, _, cx| div().w_full().max_w(FIELD_MAX_WIDTH).child(Textarea::new(&view.read(cx).extra_instructions))
                    }),
                )
                .layout(Axis::Vertical)
                .description("Added to every edit brief: house style, intro and outro rules, branding."),
                SettingItem::new(
                    "Skip strategy review",
                    SettingField::switch(
                        |cx: &App| AppState::global(cx).read(cx).settings().pipeline.auto_approve,
                        |on, cx: &mut App| {
                            AppState::global(cx).update(cx, |s, cx| s.update_settings(cx, |st| st.pipeline.auto_approve = on));
                        },
                    ),
                )
                .description("Plan and render in one pass without waiting for approval."),
            ]),
            setting_group().title("New edits").description("Where every new edit brief starts.").items(vec![
                SettingItem::new(
                    "Remove fillers",
                    SettingField::switch(
                        |cx: &App| AppState::global(cx).read(cx).settings().pipeline.default_preferences.remove_fillers,
                        |on, cx: &mut App| {
                            AppState::global(cx).update(cx, |s, cx| {
                                s.update_settings(cx, |st| st.pipeline.default_preferences.remove_fillers = on)
                            });
                        },
                    ),
                ),
                SettingItem::new(
                    "Burn subtitles",
                    SettingField::switch(
                        |cx: &App| AppState::global(cx).read(cx).settings().pipeline.default_preferences.subtitles,
                        |on, cx: &mut App| {
                            AppState::global(cx).update(cx, |s, cx| {
                                s.update_settings(cx, |st| st.pipeline.default_preferences.subtitles = on)
                            });
                        },
                    ),
                ),
                SettingItem::new(
                    "Colour grade",
                    SettingField::dropdown(
                        grade_options,
                        |cx: &App| {
                            AppState::global(cx)
                                .read(cx)
                                .settings()
                                .pipeline
                                .default_preferences
                                .color_grade
                                .clone()
                                .into()
                        },
                        |grade: SharedString, cx: &mut App| {
                            AppState::global(cx).update(cx, |s, cx| {
                                s.update_settings(cx, |st| st.pipeline.default_preferences.color_grade = grade.into())
                            });
                        },
                    ),
                ),
                SettingItem::new(
                    "Target length",
                    SettingField::render({
                        let view = v(view);
                        move |_, _, cx| {
                            div()
                                .w(TRAILING_FIELD_WIDTH)
                                .child(Input::new(&view.read(cx).target_length).id("ai-settings-target-length"))
                        }
                    }),
                )
                .description("For example 60 seconds; empty keeps the natural length."),
            ]),
            setting_group()
                .title("Requirements")
                .description("AI edits run locally with Rushes’ built-in editing tools.")
                .item(
                    SettingItem::render({
                        let view = v(view);
                        move |_, _, cx| view.read(cx).doctor.clone()
                    })
                    .keywords(["claude", "codex", "antigravity", "agy", "ffmpeg", "ffprobe", "elevenlabs", "re-check"]),
                ),
        ]
    }
}

fn stacked_input<E: IntoElement + 'static>(
    title: &'static str,
    description: &'static str,
    render: impl Fn(&mut Window, &App) -> E + 'static,
) -> SettingItem {
    SettingItem::new(
        title,
        SettingField::render(move |_, window, cx| {
            let elem = render(window, cx);
            div().w_full().max_w(FIELD_MAX_WIDTH).child(elem)
        }),
    )
    .layout(Axis::Vertical)
    .description(description)
}

fn harness_key(harness: AgentHarness) -> SharedString {
    match harness {
        AgentHarness::Codex => "codex".into(),
        AgentHarness::Claude => "claude".into(),
        AgentHarness::Antigravity => "antigravity".into(),
    }
}

fn selected_model(settings: &PipelineSettings) -> Option<&str> {
    match settings.agent_harness {
        AgentHarness::Claude => settings.model.as_deref(),
        AgentHarness::Codex => settings.codex_model.as_deref(),
        AgentHarness::Antigravity => settings.antigravity_model.as_deref(),
    }
}

fn command_input(text: &str, default: &str) -> String {
    let text = text.trim();
    match text {
        "" => default.to_owned(),
        path if path.starts_with('~') => {
            expand_user_path(path).map_or_else(|_| path.to_owned(), |p| p.display().to_string())
        }
        cmd => cmd.to_owned(),
    }
}

fn display_command(command: &str) -> String {
    let path = Path::new(command);
    if path.is_absolute() { display_user_path(path) } else { command.to_owned() }
}
