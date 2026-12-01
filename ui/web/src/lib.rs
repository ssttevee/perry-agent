//! The Perry web app. It is the `perry-ui` views on the `gpui_web` platform (WebGPU).
//!
//! One bundle has two modes (design-v7 section 2). At start it asks its own origin for
//! `api/v1/version`:
//!
//! - *served*: a Perry server serves the page. That server is always in the list and cannot be
//!   removed. The browser sends the session cookie, so the server needs no token. The server
//!   redirects a browser without a session to the login before it serves these files.
//! - *hosted*: a static host serves the page (for example GitHub Pages). The list starts empty.
//!   The user adds servers by URL and signs in with the hosted flow (design-v7 section 7).
//!
//! In both modes the user can add more servers. A server on another origin uses a bearer token
//! that the client keeps in `localStorage`. The server list is kept there too.
//!
//! The crate has no code on native targets.

#![cfg(target_family = "wasm")]

mod host;
mod settings;
mod signin;
mod storage;
mod terminal_demo;

use perry_client_core::{
    Cache as _, ClientMode, ClientStore, ConnectionStatus, CredentialStore, KeyValue,
    KeyValueCredentials, Options, PersistentCache, ServerId,
};
use std::rc::Rc;
use std::sync::Arc;
use wasm_bindgen::prelude::*;

/// The path of the sign-in route of the own server. The server sends the user back to `/`
/// after the sign-in.
pub(crate) const LOGIN_PATH: &str = "/api/v1/auth/login?client=web&redirect=%2F";

/// Make the client store. In served mode the own server is in the list and uses the cookie.
fn make_store(
    kv: Arc<dyn KeyValue>,
    cache: Arc<PersistentCache>,
    origin: &str,
    mode: ClientMode,
) -> Result<(ClientStore, Option<ServerId>), perry_client_core::Error> {
    let own = perry_client_core::reconcile_own_server(cache.as_ref(), origin, mode)?;
    let credentials: Arc<dyn CredentialStore> = Arc::new(KeyValueCredentials::new(kv));
    let options = Options {
        cookie_origin: own.map(|_| origin.to_owned()),
        ..Options::default()
    };
    Ok((ClientStore::new(cache, credentials, options)?, own))
}

/// Go to the login when the session of the own server is not valid. The guard in
/// `host::go_to_login` stops a loop. Other servers show "Sign in" in the server list instead:
/// a redirect to them would take the user away from the page without a request.
fn watch_session(store: ClientStore, own: ServerId) {
    let mut changes = store.subscribe();
    wasm_bindgen_futures::spawn_local(async move {
        use futures::StreamExt as _;
        let needs_login = |store: &ClientStore| {
            store
                .servers()
                .iter()
                .any(|s| s.config.id == own && s.status == ConnectionStatus::AuthRequired)
        };
        if needs_login(&store) {
            host::go_to_login();
        }
        while let Some(change) = changes.next().await {
            if matches!(change, perry_client_core::Change::Connection(_)) && needs_login(&store) {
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

/// Write each panic to the browser console. Without this, a panic in a draw stops the page
/// and the console stays empty.
fn log_panics() {
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&format!("perry panic: {info}").into());
    }));
}

#[wasm_bindgen(start)]
pub fn start() {
    log_panics();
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
    // The mode check is a request, so the rest of the start waits for it.
    wasm_bindgen_futures::spawn_local(async move {
        let kv: Arc<dyn KeyValue> = Arc::new(storage::LocalStorage);
        let cache = Arc::new(PersistentCache::open(kv.clone()));
        let saved = cache.list_servers().unwrap_or_default();
        let mode = perry_client_core::detect_mode(&origin, &saved).await;
        tracing::info!("web client mode: {mode:?}");
        let (store, own) = match make_store(kv, cache, &origin, mode) {
            Ok(pair) => pair,
            Err(e) => {
                tracing::error!("cannot start the client store: {e}");
                signin::show_error(&format!("Perry cannot start: {e}"));
                return;
            }
        };
        if let Some(own) = own {
            watch_session(store.clone(), own);
        }
        signin::finish_if_callback(&store, host::now_ms());
        gpui::Application::with_platform(make_platform())
            .with_assets(perry_ui::assets::Assets)
            .run(move |cx| {
                if !perry_ui::views::install(Rc::new(host::WebHost::new(own)), cx) {
                    return;
                }
                if let Err(e) = perry_ui::views::open_main_window(store, cx) {
                    tracing::error!("cannot open the window: {e:#}");
                }
            });
    });
}
