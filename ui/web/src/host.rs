//! The browser parts of the host: the page location and the sign-in redirect.

use crate::LOGIN_PATH;
use futures::FutureExt as _;
use futures::future::LocalBoxFuture;
use perry_client_core::{ClientStore, ServerId};
use perry_ui::model::local_settings::LocalSettingsBackend;
use std::rc::Rc;

/// The key in `sessionStorage` for the time of the last redirect to the login.
const REDIRECT_KEY: &str = "perry.login-redirect-ms";
/// The app does not redirect twice inside this time. This stops a loop when the login does not
/// give a session (for example a cookie that the browser blocks).
const REDIRECT_GUARD_MS: f64 = 15_000.;

pub(crate) fn origin() -> Option<String> {
    web_sys::window()?.location().origin().ok()
}

/// `true` if the last redirect is older than the guard time. It records the time when it
/// returns `true`. Without `sessionStorage` it returns `true` once for each page load.
fn redirect_allowed(now: f64, last: Option<f64>) -> bool {
    last.is_none_or(|t| now - t >= REDIRECT_GUARD_MS || now < t)
}

/// Go to the login page. The server sends the user back to `/`.
pub(crate) fn go_to_login() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let storage = window.session_storage().ok().flatten();
    let now = js_sys_now();
    let last = storage
        .as_ref()
        .and_then(|s| s.get_item(REDIRECT_KEY).ok().flatten())
        .and_then(|v| v.parse::<f64>().ok());
    if !redirect_allowed(now, last) {
        tracing::warn!("the sign-in did not give a session; not redirecting again");
        return;
    }
    if let Some(storage) = storage {
        let _ = storage.set_item(REDIRECT_KEY, &now.to_string());
    }
    let _ = window.location().assign(LOGIN_PATH);
}

fn js_sys_now() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map(|p| p.time_origin() + p.now())
        .unwrap_or(0.)
}

pub struct WebHost;

impl perry_ui::Host for WebHost {
    fn sign_in(
        &self,
        _store: ClientStore,
        _server: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>> {
        // The user pressed "Sign in": go to the login at once. The page then unloads.
        if let Some(window) = web_sys::window() {
            let _ = window.location().assign(LOGIN_PATH);
        }
        futures::future::pending().boxed_local()
    }

    fn now_ms(&self) -> i64 {
        js_sys_now() as i64
    }

    fn utc_offset_minutes(&self, at_ms: f64) -> i32 {
        // `getTimezoneOffset` is UTC minus local time, so the sign is the other way.
        -(js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(at_ms)).get_timezone_offset() as i32)
    }

    fn open_url(&self, url: &str) {
        if let Some(window) = web_sys::window() {
            let _ = window.open_with_url_and_target(url, "_blank");
        }
    }

    fn single_server(&self) -> bool {
        true
    }

    fn local_settings(&self) -> Rc<dyn LocalSettingsBackend> {
        Rc::new(crate::settings::LocalStorageSettings)
    }
}
