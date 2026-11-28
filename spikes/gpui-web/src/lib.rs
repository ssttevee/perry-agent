//! A GPUI spike for the Perry UI. The same views run on desktop and in the browser.

mod app;
mod data;
mod input;

use std::borrow::Cow;

use gpui::{App, AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};

pub const MESSAGE_COUNT: usize = 2_000;

fn load_fonts(cx: &App) -> bool {
    let fonts = [
        Cow::Borrowed(include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/Lilex-Regular.ttf").as_slice()),
    ];
    match cx.text_system().add_fonts(fonts.into()) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("failed to load fonts: {error:#}");
            false
        }
    }
}

/// Run the app. Desktop and web call this function.
pub fn run() {
    run_app(gpui_platform::application());
}

fn run_app(app: gpui::Application) {
    app.run(|cx: &mut App| {
        if !load_fonts(cx) {
            return;
        }
        input::bind_keys(cx);
        let bounds = Bounds::centered(None, size(px(1100.), px(760.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| app::PerryApp::new(window, cx)),
        )
        .unwrap();
        cx.activate(true);
    });
}

#[cfg(target_family = "wasm")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    gpui_platform::web_init();
    // Single-threaded: no nightly Rust and no cross-origin isolation are needed.
    // The Canvas fallback lets the browser draw CJK text that the bundled fonts lack.
    let platform = std::rc::Rc::new(gpui_web::WebPlatform::new_with_backend_and_font_fallback(
        false,
        gpui_web::WebBackendPreference::Auto,
        gpui_web::CanvasFontFallback::EmojiAndCjk,
    ));
    run_app(gpui::Application::with_platform(platform));
}
