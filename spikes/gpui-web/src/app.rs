//! The views. All code here is shared by desktop and web.

use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FollowMode, IntoElement, ListAlignment,
    ListState, MouseButton, Render, SharedString, Subscription, Window, div, list, prelude::*, px,
    rgb,
};

use crate::MESSAGE_COUNT;
use crate::data::{self, Block, Message, Role};
use crate::input::{PromptInput, Submitted};

const UI_FONT: &str = "IBM Plex Sans";
const CODE_FONT: &str = "Lilex";

#[cfg(target_family = "wasm")]
fn now_ms() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map_or(0.0, |p| p.now())
}

#[cfg(not(target_family = "wasm"))]
fn now_ms() -> f64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
}

pub struct PerryApp {
    messages: Vec<Message>,
    list_state: ListState,
    sessions: Vec<SharedString>,
    selected: usize,
    input: Entity<PromptInput>,
    streaming: bool,
    tick: u64,
    renders: u64,
    last_render_ms: f64,
    _subscriptions: Vec<Subscription>,
}

impl PerryApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let messages = data::generate_messages(MESSAGE_COUNT);
        let list_state = ListState::new(messages.len(), ListAlignment::Top, px(600.));
        list_state.set_follow_mode(FollowMode::Tail);
        let input = cx.new(|cx| {
            PromptInput::new(
                "Message the agent. Enter sends. Shift+Enter adds a line.",
                cx,
            )
        });
        let subscription = cx.subscribe(&input, |this, _input, event: &Submitted, cx| {
            this.send(event.0.clone(), cx);
        });
        window.focus(&gpui::Focusable::focus_handle(input.read(cx), cx), cx);

        // The fake event stream: about 30 deltas each second.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                if this.update(cx, |this, cx| this.stream_tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            messages,
            list_state,
            sessions: data::session_titles(40),
            selected: 0,
            input,
            streaming: true,
            tick: 0,
            renders: 0,
            last_render_ms: 0.0,
            _subscriptions: vec![subscription],
        }
    }

    fn send(&mut self, text: String, cx: &mut Context<Self>) {
        let at = self.messages.len();
        self.messages.push(Message {
            role: Role::User,
            blocks: vec![Block::Text(text)],
        });
        self.messages.push(Message {
            role: Role::Assistant,
            blocks: vec![Block::Text(String::new())],
        });
        self.list_state.splice(at..at, 2);
        self.list_state.set_follow_mode(FollowMode::Tail);
        cx.notify();
    }

    fn stream_tick(&mut self, cx: &mut Context<Self>) {
        if !self.streaming {
            return;
        }
        let Some(last) = self.messages.last_mut() else {
            return;
        };
        let delta = data::stream_delta(self.tick);
        self.tick += 1;
        match last.blocks.last_mut() {
            Some(Block::Text(t)) => t.push_str(&delta),
            _ => last.blocks.push(Block::Text(delta)),
        }
        let ix = self.messages.len() - 1;
        self.list_state.splice(ix..ix + 1, 1);
        cx.notify();
    }

    fn render_message(&self, ix: usize) -> AnyElement {
        let Some(message) = self.messages.get(ix) else {
            return div().into_any_element();
        };
        let (label, bg) = match message.role {
            Role::User => ("You", rgb(0xeef1fb)),
            Role::Assistant => ("Agent", rgb(0xffffff)),
        };
        let blocks = message.blocks.iter().map(|b| match b {
            Block::Text(t) => div().child(t.clone()).into_any_element(),
            Block::Code(c) => div()
                .font_family(CODE_FONT)
                .text_size(px(12.))
                .p_2()
                .rounded_md()
                .bg(rgb(0x20222c))
                .text_color(rgb(0xe6e6ee))
                .child(c.clone())
                .into_any_element(),
        });
        div()
            .id(("message", ix))
            .w_full()
            .px_4()
            .py_2()
            .bg(bg)
            .border_b_1()
            .border_color(rgb(0xe4e4ec))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(0x6a6a80))
                    .child(format!("{label} #{ix}")),
            )
            .children(blocks)
            .into_any_element()
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.sessions.iter().enumerate().map(|(i, title)| {
            div()
                .id(("session", i))
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .when(i == self.selected, |d| d.bg(rgb(0xdfe3f5)))
                .hover(|d| d.bg(rgb(0xe9ebf5)))
                .child(title.clone())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = i;
                    cx.notify();
                }))
        });
        div()
            .w(px(240.))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(0xf3f4f9))
            .border_r_1()
            .border_color(rgb(0xd8d8e2))
            .child(
                div()
                    .px_3()
                    .py_2()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Perry spike"),
            )
            .child(
                div()
                    .id("sessions")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_2()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(items),
            )
    }
}

impl Render for PerryApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let start = now_ms();
        self.renders += 1;
        let this = cx.entity();
        let streaming = self.streaming;
        let hud = format!(
            "{} messages | deltas {} | renders {} | last render {:.1} ms",
            self.messages.len(),
            self.tick,
            self.renders,
            self.last_render_ms
        );
        let el = div()
            .size_full()
            .flex()
            .flex_row()
            .font_family(UI_FONT)
            .text_size(px(14.))
            .text_color(rgb(0x20202c))
            .bg(rgb(0xffffff))
            .child(self.sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .px_4()
                            .py_2()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .border_b_1()
                            .border_color(rgb(0xd8d8e2))
                            .child(div().text_size(px(12.)).child(hud))
                            .child(
                                div()
                                    .id("toggle-stream")
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(rgb(0xdfe3f5))
                                    .child(if streaming {
                                        "Stream: on"
                                    } else {
                                        "Stream: off"
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.streaming = !this.streaming;
                                            cx.notify();
                                        }),
                                    ),
                            ),
                    )
                    .child(
                        list(self.list_state.clone(), move |ix, _window, cx: &mut App| {
                            this.read(cx).render_message(ix)
                        })
                        .flex_1()
                        .w_full(),
                    )
                    .child(div().flex_none().p_3().child(self.input.clone())),
            );
        self.last_render_ms = now_ms() - start;
        el
    }
}
