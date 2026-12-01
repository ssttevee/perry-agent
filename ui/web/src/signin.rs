//! The sign-in of the hosted client (design-v7 section 7): the start (a redirect to the server)
//! and the return (the page gets `?code=...&state=...`).

use crate::storage;
use perry_client_core::pkce::{self, Callback, PendingSignIn};
use perry_client_core::{ClientStore, Error, Result, ServerId};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::closure::Closure;

fn window() -> Result<web_sys::Window> {
    web_sys::window().ok_or_else(|| Error::SignIn("the page has no window".to_owned()))
}

/// Random bytes from the browser. There is no fallback: a weak verifier is not allowed.
fn random_bytes() -> Result<[u8; pkce::RANDOM_BYTES]> {
    let mut bytes = [0u8; pkce::RANDOM_BYTES];
    window()?
        .crypto()
        .map_err(|_| Error::SignIn("the browser has no random source".to_owned()))?
        .get_random_values_with_u8_array(&mut bytes)
        .map_err(|_| Error::SignIn("the browser has no random source".to_owned()))?;
    Ok(bytes)
}

/// The page that the server sends the user back to: this page, without query and hash. It
/// keeps the path prefix, so GitHub Pages works.
fn redirect_url(window: &web_sys::Window) -> Result<String> {
    let location = window.location();
    let (Ok(origin), Ok(path)) = (location.origin(), location.pathname()) else {
        return Err(Error::SignIn("cannot read the page address".to_owned()));
    };
    Ok(format!("{origin}{path}"))
}

/// Start the sign-in to a server on another origin: keep the PKCE values and go to the login of
/// the server. The page unloads, so this returns only on an error.
pub(crate) fn start(base_url: &str, server: ServerId, now_ms: f64) -> Result<()> {
    let window = window()?;
    let pending = PendingSignIn::new(server, &random_bytes()?, &random_bytes()?, now_ms);
    let url = pending.login_url(base_url, &redirect_url(&window)?)?;
    storage::save_pending(&pending)?;
    window
        .location()
        .assign(&url)
        .map_err(|_| Error::SignIn("cannot open the server login".to_owned()))
}

/// Remove the sign-in keys from the address of the page. Other query keys, the hash and the
/// history state stay.
fn clean_address(window: &web_sys::Window) {
    let location = window.location();
    let (Ok(path), Ok(search), Ok(hash), Ok(history)) = (
        location.pathname(),
        location.search(),
        location.hash(),
        window.history(),
    ) else {
        return;
    };
    let url = format!("{path}{}{hash}", pkce::strip_callback(&search));
    let state = history.state().unwrap_or(wasm_bindgen::JsValue::NULL);
    let _ = history.replace_state_with_url(&state, "", Some(&url));
}

/// Finish a sign-in when the page is the callback of one. Call it after the store exists.
/// An error shows in the page; nothing starts the sign-in again by itself.
pub(crate) fn finish_if_callback(store: &ClientStore, now_ms: f64) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Ok(search) = window.location().search() else {
        return;
    };
    let callback = pkce::parse_callback(&search);
    if callback == Callback::None {
        return;
    }
    // A callback without our sign-in is not ours (for example another site that links here).
    let Some(pending) = storage::take_pending() else {
        tracing::warn!("the page has a sign-in code, but no sign-in is pending");
        return;
    };
    clean_address(&window);
    let code = match pkce::accept_callback(&pending, &callback, now_ms) {
        Ok(code) => code,
        Err(e) => {
            show_error(&format!("{e}."));
            return;
        }
    };
    let store = store.clone();
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(e) = store
            .finish_hosted_sign_in(pending.server, &code, &pending.verifier)
            .await
        {
            // A network error here is often a CORS refusal: the browser hides the reason.
            let hint = if matches!(e, Error::Network(_)) {
                " The server must list this page in trusted_client_origins, and its CA must be trusted."
            } else {
                ""
            };
            show_error(&format!("Sign-in failed: {e}.{hint}"));
        }
    });
}

/// Show a message at the bottom of the page. A click hides it.
pub(crate) fn show_error(message: &str) {
    tracing::warn!("{message}");
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let (Ok(banner), Some(body)) = (document.create_element("div"), document.body()) else {
        return;
    };
    let _ = banner.set_attribute(
        "style",
        "position:fixed;left:12px;right:12px;bottom:12px;padding:12px 14px;border-radius:8px;\
         background:#7f1d1d;color:#fff;font:14px system-ui;z-index:10;white-space:pre-wrap",
    );
    banner.set_text_content(Some(message));
    let target = banner.clone();
    let on_click = Closure::<dyn FnMut()>::new(move || target.remove());
    let _ = banner.add_event_listener_with_callback("click", on_click.as_ref().unchecked_ref());
    on_click.forget();
    let _ = body.append_child(&banner);
}
