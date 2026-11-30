//! The model picker (design-v3 section 3): a small panel with a filter field, the models
//! grouped by provider, and the thinking levels of the model in effect.
//!
//! The draft and the prompt box of a session both use it. The picker loads the list of the
//! workspace through the client store (one cached call for each workspace). It does not send
//! anything. It emits [`ModelPickerEvent::Changed`] after a click, and the owner reads
//! [`ModelPicker::choice`].

use crate::model::models::{self, Effective, Pick};
use crate::theme::theme;
use crate::views::session::chip;
use crate::widgets::TextInput;
use crate::widgets::input::{Changed, Nav, NavKey, focus_input};
use gpui::{
    Context, Entity, EventEmitter, IntoElement, Render, Subscription, Window, div, prelude::*, px,
};
use perry_client_core::{ClientStore, ServerId};
use perry_protocol::WorkspaceId;
use perry_protocol::rest::ModelsResponse;

/// The state of the list.
#[derive(Debug, Clone)]
enum Load {
    /// Not asked yet.
    Idle,
    Loading,
    Loaded(ModelsResponse),
    /// The text of the error.
    Failed(String),
}

/// What the picker tells its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelPickerEvent {
    /// The user picked a model or a thinking level. Read [`ModelPicker::choice`].
    Changed,
    /// The user pressed Escape in the filter field. The owner closes the panel.
    Closed,
}

impl EventEmitter<ModelPickerEvent> for ModelPicker {}

/// The choice of the user, for a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub provider: String,
    pub id: String,
    pub thinking: Option<String>,
}

pub struct ModelPicker {
    store: ClientStore,
    target: Option<(ServerId, WorkspaceId)>,
    load: Load,
    /// Grows at each load, so an old answer does not replace a new one.
    ticket: u64,
    /// The store generation of the list that the picker has.
    generation: u64,
    filter: Entity<TextInput>,
    pick: Option<Pick>,
    thinking: Option<String>,
    /// The model text of a live session. A draft has none.
    current: Option<String>,
    /// A live session cannot go back to "default" thinking: it has no such chip.
    allow_default_thinking: bool,
    _subscriptions: Vec<Subscription>,
}

impl ModelPicker {
    /// `allow_default_thinking`: show the chip "default" for the thinking level (the draft).
    pub fn new(
        store: ClientStore,
        target: Option<(ServerId, WorkspaceId)>,
        allow_default_thinking: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| TextInput::single_line("Filter models", cx).clearable());
        // The filter takes Escape as a key of its own, so that the owner can close the panel.
        filter.update(cx, |f, cx| f.set_capture(true, cx));
        let subs = vec![
            cx.subscribe(&filter, |_, _, _: &Changed, cx| cx.notify()),
            cx.subscribe(&filter, |_, _, event: &Nav, cx| {
                if event.0 == NavKey::Escape {
                    cx.emit(ModelPickerEvent::Closed);
                }
            }),
        ];
        let mut this = Self {
            store,
            target: None,
            load: Load::Idle,
            ticket: 0,
            generation: 0,
            filter,
            pick: None,
            thinking: None,
            current: None,
            allow_default_thinking,
            _subscriptions: subs,
        };
        this.set_target(target, cx);
        this
    }

    /// Use the model list of another workspace. A change drops the pick and the level.
    pub fn set_target(&mut self, target: Option<(ServerId, WorkspaceId)>, cx: &mut Context<Self>) {
        if self.target == target {
            return;
        }
        self.target = target;
        self.pick = None;
        self.thinking = None;
        self.ticket += 1;
        self.generation = self.store.models_generation();
        self.load = match target.and_then(|(s, w)| self.store.cached_models(s, w)) {
            Some(list) => Load::Loaded(list),
            None => Load::Idle,
        };
        cx.notify();
    }

    /// The model text of the live session. A text that is not the pick drops the pick.
    pub fn set_current(&mut self, current: Option<String>, cx: &mut Context<Self>) {
        if self.current == current {
            return;
        }
        let keeps = match (&self.pick, &current) {
            (Some(p), Some(c)) => *c == p.id || *c == p.text(),
            _ => false,
        };
        if !keeps {
            // The level belongs to the old model.
            self.pick = None;
            self.thinking = None;
        }
        self.current = current;
        cx.notify();
    }

    fn list(&self) -> Option<&ModelsResponse> {
        match &self.load {
            Load::Loaded(list) => Some(list),
            _ => None,
        }
    }

    fn effective(&self) -> Effective<'_> {
        match self.list() {
            Some(list) => models::effective(
                &list.items,
                list.default.as_ref(),
                self.pick.as_ref(),
                self.current.as_deref(),
            ),
            None => Effective::None,
        }
    }

    /// The label for a chip: the model and the thinking level.
    pub fn label(&self) -> String {
        models::chip_label(
            self.list().is_some(),
            self.effective(),
            self.pick.as_ref(),
            self.current.as_deref(),
            self.thinking.as_deref(),
        )
    }

    /// The model and the thinking level that the user chose, or `None` when the model in
    /// effect is not in the list (nothing can be sent for it).
    pub fn choice(&self) -> Option<Choice> {
        match self.effective() {
            Effective::Model(m) => Some(Choice {
                provider: m.provider.clone(),
                id: m.id.clone(),
                thinking: self.thinking.clone(),
            }),
            _ => None,
        }
    }

    /// The model of a draft request as `provider/id`. `None` means the default model.
    pub fn model_text(&self) -> Option<String> {
        self.pick.as_ref().map(Pick::text)
    }

    /// The thinking level that the user chose. `None` means the default level.
    pub fn thinking(&self) -> Option<&str> {
        self.thinking.as_deref()
    }

    /// Load the list when it is not loaded. Call it when the panel opens.
    pub fn ensure_loaded(&mut self, cx: &mut Context<Self>) {
        // A change of the config or of a key makes the list out of date.
        let stale = self.generation != self.store.models_generation();
        if matches!(self.load, Load::Idle) || (stale && !matches!(self.load, Load::Loading)) {
            self.reload(stale, cx);
        }
    }

    /// Focus the filter field.
    pub fn focus_filter(&self, window: &mut Window, cx: &mut gpui::App) {
        focus_input(&self.filter, window, cx);
    }

    fn reload(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some((server, workspace)) = self.target else {
            self.load = Load::Failed("There is no workspace for this choice.".to_owned());
            cx.notify();
            return;
        };
        self.ticket += 1;
        let ticket = self.ticket;
        let generation = self.store.models_generation();
        self.load = Load::Loading;
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let result = if force {
                store.refresh_models(server, workspace).await
            } else {
                store.workspace_models(server, workspace).await
            };
            let _ = this.update(cx, |this, cx| {
                if this.ticket != ticket {
                    return;
                }
                this.generation = generation;
                if generation != this.store.models_generation() {
                    // The config changed while the call ran. Ask again.
                    this.reload(true, cx);
                    return;
                }
                this.load = match result {
                    Ok(list) => Load::Loaded(list),
                    Err(e) => Load::Failed(format!("Cannot load the models: {e}")),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn pick_model(&mut self, provider: &str, id: &str, cx: &mut Context<Self>) {
        self.pick = Some(Pick {
            provider: provider.to_owned(),
            id: id.to_owned(),
        });
        let levels = models::levels(self.effective());
        self.thinking = models::keep_thinking(&levels, self.thinking.as_deref());
        cx.emit(ModelPickerEvent::Changed);
        cx.notify();
    }

    fn pick_thinking(&mut self, level: Option<&str>, cx: &mut Context<Self>) {
        // The level belongs to a model. Make the model in effect the pick, so a draft sends it.
        if self.pick.is_none()
            && let Effective::Model(m) = self.effective()
        {
            self.pick = Some(Pick {
                provider: m.provider.clone(),
                id: m.id.clone(),
            });
        }
        self.thinking = level.map(str::to_owned);
        cx.emit(ModelPickerEvent::Changed);
        cx.notify();
    }
}

impl Render for ModelPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        // The owner puts the picker in a popover (`widgets::popover`). The popover has the
        // frame and the background.
        let frame = div()
            .debug_selector(|| "model-picker-panel".to_owned())
            .w_full()
            .p_2()
            .flex()
            .flex_col()
            .gap_1();
        let muted = |text: String| div().text_size(px(11.)).text_color(t.muted).child(text);
        let mut body = div()
            .id("model-list")
            .max_h(px(240.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        let current = self.effective();
        let filter = self.filter.read(cx).text().to_owned();
        match &self.load {
            Load::Idle | Load::Loading => {
                body = body.child(muted("Loading models…".to_owned()));
            }
            Load::Failed(e) => {
                body = body
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.error)
                            .child(e.clone()),
                    )
                    .child(
                        div().flex().flex_row().child(
                            chip("models-retry", "Retry", true, cx)
                                .debug_selector(|| "models-retry".to_owned())
                                .on_click(cx.listener(|this, _, _, cx| this.reload(true, cx))),
                        ),
                    );
            }
            Load::Loaded(list) => {
                if list.items.is_empty() {
                    body = body.child(muted(
                        "pi has no models. Add a provider key or a model in the settings."
                            .to_owned(),
                    ));
                }
                let groups = models::grouped(&list.items, &filter);
                if groups.is_empty() && !list.items.is_empty() {
                    body = body.child(muted("No model matches the filter.".to_owned()));
                }
                let mut n = 0usize;
                for (provider, items) in groups {
                    body = body.child(muted(provider.to_owned()));
                    for m in items {
                        let on = matches!(current, Effective::Model(c)
                            if c.provider == m.provider && c.id == m.id)
                            && (self.pick.is_some() || self.current.is_some());
                        let (p, id) = (m.provider.clone(), m.id.clone());
                        body = body.child(
                            chip(("model-row", n), format!("{} · {}", m.name, m.id), on, cx)
                                .debug_selector({
                                    let name = format!("model-row-{}/{}", m.provider, m.id);
                                    move || name
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pick_model(&p, &id, cx);
                                })),
                        );
                        n += 1;
                    }
                }
            }
        }
        // The thinking levels of the model in effect.
        let levels = models::levels(current);
        let only_off = levels.len() == 1;
        let mut row = div().flex().flex_row().flex_wrap().gap_1();
        if self.allow_default_thinking && !only_off {
            row = row.child(
                chip("think-default", "default", self.thinking.is_none(), cx)
                    .debug_selector(|| "think-default".to_owned())
                    .on_click(cx.listener(|this, _, _, cx| this.pick_thinking(None, cx))),
            );
        }
        for (i, level) in levels.iter().enumerate() {
            let on = if only_off {
                true
            } else {
                self.thinking.as_deref() == Some(level.as_str())
            };
            let l = level.clone();
            let selector = format!("think-{level}");
            let c = chip(("think", i), level.clone(), on, cx).debug_selector(move || selector);
            row = row.child(if only_off || !matches!(current, Effective::Model(_)) {
                // Nothing to choose: "off" is the only level.
                c
            } else {
                c.on_click(cx.listener(move |this, _, _, cx| this.pick_thinking(Some(&l), cx)))
            });
        }
        frame
            .child(self.filter.clone())
            .child(body)
            .child(muted("Thinking level".to_owned()))
            .child(row)
    }
}

#[cfg(test)]
impl ModelPicker {
    pub(crate) fn test_set_filter(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |f, cx| f.set_text(text, window, cx));
    }

    pub(crate) fn test_failed(&self) -> bool {
        matches!(self.load, Load::Failed(_))
    }

    pub(crate) fn test_loaded(&self) -> bool {
        matches!(self.load, Load::Loaded(_))
    }
}
