//! The terminal demo: `#terminal-demo` shows a recorded byte stream in `perry-terminal`.
//! `#terminal-demo-text` shows the text part only. `#terminal-demo-bench` feeds 1 MiB of output and reports the time.
//!
//! The demo needs no server and no shell. It checks that libghostty-vt links into the wasm file
//! and that the view draws in the browser. It sets two attributes on the `<html>` element so that
//! a browser driver can read the result without a screenshot:
//! `data-terminal-screen` (the text of the screen) and `data-terminal-bench` (JSON).

use gpui::{
    AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _, Window,
    WindowOptions, div, px, rgb, size,
};
use perry_terminal::{DEFAULT_FONT, DEFAULT_FONT_FACES, TerminalView};
use std::{borrow::Cow, rc::Rc, time::Duration};

/// The recorded stream: text with colors, wide characters, 60 rows of output and a vim session.
const CAPTURE: &[u8] = include_bytes!("../../terminal/demo/capture.bin");
const FONT_SIZE: f32 = 13.;
const COLS: usize = 80;
const ROWS: usize = 24;
/// The size of the bench output.
const BENCH_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// The whole capture (it ends in the `vim` screen).
    Capture,
    /// The text part of the capture only: colors, attributes, wide characters, scrollback.
    Text,
    Bench,
}

/// The demo that the page location asks for, if any.
pub(crate) fn requested() -> Option<Mode> {
    let hash = web_sys::window()?.location().hash().ok()?;
    match hash.as_str() {
        "#terminal-demo" => Some(Mode::Capture),
        "#terminal-demo-text" => Some(Mode::Text),
        "#terminal-demo-bench" => Some(Mode::Bench),
        _ => None,
    }
}

fn set_attr(name: &str, value: &str) {
    if let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    {
        let _ = el.set_attribute(name, value);
    }
}

fn now() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map(|p| p.now())
        .unwrap_or(0.)
}

/// The capture before the `vim` session.
fn text_part() -> &'static [u8] {
    const MARK: &[u8] = b"Starting vim";
    CAPTURE
        .windows(MARK.len())
        .position(|w| w == MARK)
        .map_or(CAPTURE, |i| &CAPTURE[..i])
}

/// Exactly `BENCH_BYTES` bytes of output: colored lines, and a last line `BENCH-END`.
fn bench_output() -> Vec<u8> {
    const TAIL: &[u8] = b"\x1b[0mBENCH-END\r\n";
    let mut out = Vec::with_capacity(BENCH_BYTES);
    let mut n: usize = 0;
    while out.len() + 128 < BENCH_BYTES - TAIL.len() {
        let line = format!(
            "\x1b[{};1m{n:06}\x1b[0m the quick brown fox \x1b[38;2;{};{};40mjumps over\x1b[0m the lazy dog \u{4e2d}\u{6587} 0123456789\r\n",
            31 + n % 7,
            (n * 7) % 256,
            (n * 13) % 256,
        );
        out.extend_from_slice(line.as_bytes());
        n += 1;
    }
    // Pad with spaces to the exact size, then end with the marker.
    while out.len() < BENCH_BYTES - TAIL.len() {
        out.push(b' ');
    }
    out.extend_from_slice(TAIL);
    debug_assert_eq!(out.len(), BENCH_BYTES);
    out
}

struct Demo {
    terminal: gpui::Entity<TerminalView>,
    box_width: gpui::Pixels,
    box_height: gpui::Pixels,
}

impl Render for Demo {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0x20242b))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                div()
                    .text_color(rgb(0xc8ccd4))
                    .text_size(px(12.))
                    .child("perry-terminal demo (libghostty-vt)"),
            )
            .child(
                div()
                    .w(self.box_width)
                    .h(self.box_height)
                    .child(self.terminal.clone()),
            )
    }
}

/// Run the demo on the web platform.
pub(crate) fn run(mode: Mode, platform: Rc<gpui_web::WebPlatform>) {
    gpui::Application::with_platform(platform).run(move |cx| {
        if let Err(e) = cx
            .text_system()
            .add_fonts(DEFAULT_FONT_FACES.iter().map(|b| Cow::Borrowed(*b)).collect())
        {
            tracing::error!("cannot load the font: {e}");
            return;
        }
        perry_terminal::bind_keys(cx);
        // The box has exactly the size of 80 x 24 cells, so the recording fits.
        let font = gpui::font(DEFAULT_FONT);
        let font_id = cx.text_system().resolve_font(&font);
        let cell_w = cx
            .text_system()
            .advance(font_id, px(FONT_SIZE), 'm')
            .map(|s| s.width)
            .unwrap_or(px(FONT_SIZE * 0.6));
        let cell_h = (px(FONT_SIZE) * 1.3).ceil();
        let (box_width, box_height) = (cell_w * COLS as f32, cell_h * ROWS as f32);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::centered(
                    None,
                    size(px(900.), px(600.)),
                    cx,
                ))),
                ..Default::default()
            },
            move |window, cx| {
                let terminal = cx.new(|cx| {
                    let mut t = TerminalView::new(COLS as u16, ROWS as u16, cx)
                        .expect("terminal");
                    t.set_font(DEFAULT_FONT, px(FONT_SIZE), cx);
                    // The key bar of a phone (WI-069): it shows while the view has the focus.
                    t.set_key_bar(true, false, cx);
                    t
                });
                window.focus(&gpui::Focusable::focus_handle(&terminal, cx), cx);
                cx.new(|_| Demo {
                    terminal,
                    box_width,
                    box_height,
                })
            },
        );
        let Ok(window) = opened else {
            tracing::error!("cannot open the demo window");
            return;
        };
        let Ok(demo) = window.entity(cx) else {
            return;
        };
        let terminal = demo.read(cx).terminal.clone();
        // Record the input bytes of the user in `data-terminal-input`. A browser check of the
        // text input path reads it (the demo has no program that echoes).
        let input = Rc::new(std::cell::RefCell::new(Vec::<u8>::new()));
        cx.subscribe(&terminal, move |_, event: &perry_terminal::TerminalEvent, _| {
            if let perry_terminal::TerminalEvent::Input(bytes) = event {
                let mut all = input.borrow_mut();
                all.extend_from_slice(bytes);
                set_attr("data-terminal-input", &String::from_utf8_lossy(&all));
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            // Wait for the first layout: it sets the size in cells.
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            match mode {
                Mode::Capture | Mode::Text => {
                    let data = if mode == Mode::Text { text_part() } else { CAPTURE };
                    terminal.update(cx, |v, cx| v.feed(data, cx));
                    let text = terminal.update(cx, |v, _| v.model().screen_text().unwrap_or_default());
                    set_attr("data-terminal-screen", &text);
                }
                Mode::Bench => {
                    let data = bench_output();
                    let start = now();
                    for chunk in data.chunks(16 * 1024) {
                        terminal.update(cx, |v, cx| v.feed(chunk, cx));
                    }
                    let ms = now() - start;
                    let text = terminal.update(cx, |v, _| v.model().screen_text().unwrap_or_default());
                    let ok = text.contains("BENCH-END");
                    let mib_s = (BENCH_BYTES as f64 / (1024. * 1024.)) / (ms / 1000.);
                    let json = format!(
                        "{{\"bytes\":{BENCH_BYTES},\"ms\":{ms:.1},\"mib_per_s\":{mib_s:.2},\"screen_ok\":{ok}}}"
                    );
                    tracing::info!("terminal bench: {json}");
                    set_attr("data-terminal-bench", &json);
                    set_attr("data-terminal-screen", &text);
                }
            }
        })
        .detach();
        cx.activate(true);
    });
}
