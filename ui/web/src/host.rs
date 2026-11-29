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

    fn save_file(
        &self,
        file_name: &str,
        mime_type: &str,
        bytes: Vec<u8>,
    ) -> Result<String, String> {
        use wasm_bindgen::JsCast as _;
        let js_error = |e: wasm_bindgen::JsValue| format!("{e:?}");
        let array = js_sys::Uint8Array::from(bytes.as_slice());
        let parts = js_sys::Array::of1(&array);
        let options = web_sys::BlobPropertyBag::new();
        options.set_type(mime_type);
        let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options)
            .map_err(js_error)?;
        let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js_error)?;
        let document = web_sys::window()
            .and_then(|w| w.document())
            .ok_or_else(|| "The page has no document.".to_owned())?;
        let link = document
            .create_element("a")
            .map_err(js_error)?
            .dyn_into::<web_sys::HtmlAnchorElement>()
            .map_err(|_| "Cannot make a download link.".to_owned())?;
        link.set_href(&url);
        link.set_download(file_name);
        link.click();
        let _ = web_sys::Url::revoke_object_url(&url);
        Ok(format!("The browser downloads {file_name}."))
    }

    fn local_settings(&self) -> Rc<dyn LocalSettingsBackend> {
        Rc::new(crate::settings::LocalStorageSettings)
    }
}
