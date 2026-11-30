//! The Perry web app. It is the `perry-ui` views on the `gpui_web` platform (WebGPU).
//!
//! The app has exactly one server: the origin of the page. The browser sends the session
//! cookie, so the app keeps no token. The server redirects a browser without a session to the
//! login before it serves these files.
//!
//! The crate has no code on native targets.

#![cfg(target_family = "wasm")]

mod host;
mod settings;
mod terminal_demo;

use perry_client_core::{
    Cache as _, Change, ClientStore, ConnectionStatus, CredentialStore, MemoryCache,
    MemoryCredentials, Options,
};
use std::rc::Rc;
use std::sync::Arc;
use wasm_bindgen::prelude::*;

/// The path of the sign-in route. The server sends the user back to `/` after the sign-in.
pub(crate) const LOGIN_PATH: &str = "/api/v1/auth/login?client=web&redirect=%2F";

/// Make the client store for the origin of the page.
fn make_store(origin: &str) -> Result<ClientStore, perry_client_core::Error> {
    let cache = Arc::new(MemoryCache::new());
    cache.add_server("Perry", origin)?;
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryCredentials::new());
    ClientStore::new(cache, credentials, Options::default())
}

/// Go to the login when the session is not valid. The guard in `host::go_to_login` stops a loop.
fn watch_session(store: ClientStore) {
    let mut changes = store.subscribe();
    wasm_bindgen_futures::spawn_local(async move {
        use futures::StreamExt as _;
        let needs_login = |store: &ClientStore| {
            store
                .servers()
                .iter()
                .any(|s| s.status == ConnectionStatus::AuthRequired)
        };
        if needs_login(&store) {
            host::go_to_login();
        }
        while let Some(change) = changes.next().await {
            if matches!(change, Change::Connection(_)) && needs_login(&store) {
                host::go_to_login();
            }
        }
    });
}

/// Single-threaded: no nightly Rust and no cross-origin isolation are needed.
/// The canvas fallback lets the browser draw the CJK text and emoji that the fonts lack.
fn make_platform() -> Rc<gpui_web::WebPlatform> {
    Rc::new(gpui_web::WebPlatform::new_with_backend_and_font_fallback(
        false,
        gpui_web::WebBackendPreference::Auto,
        gpui_web::CanvasFontFallback::EmojiAndCjk,
    ))
}

#[wasm_bindgen(start)]
pub fn start() {
    gpui_platform::web_init();
    // The terminal demo (WI-040) needs no server: the hash of the page selects it.
    if let Some(mode) = terminal_demo::requested() {
        terminal_demo::run(mode, make_platform());
        return;
    }
    let origin = match host::origin() {
        Some(origin) => origin,
        None => {
            tracing::error!("cannot read the origin of the page");
            return;
        }
    };
    let store = match make_store(&origin) {
        Ok(store) => store,
        Err(e) => {
            tracing::error!("cannot start the client store: {e}");
            return;
        }
    };
    watch_session(store.clone());
    gpui::Application::with_platform(make_platform())
        .with_assets(perry_ui::assets::Assets)
        .run(move |cx| {
            if !perry_ui::views::install(Rc::new(host::WebHost::new()), cx) {
                return;
            }
            if let Err(e) = perry_ui::views::open_main_window(store, cx) {
                tracing::error!("cannot open the window: {e:#}");
            }
        });
}
