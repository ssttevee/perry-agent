//! The browser parts of the host: the page location and the sign-in redirect.

use crate::LOGIN_PATH;
use futures::FutureExt as _;
use futures::channel::mpsc;
use futures::future::LocalBoxFuture;
use perry_client_core::{ClientStore, Error, ServerId};
use perry_ui::model::attachments::{MAX_FILE_BYTES, MAX_FILES, size_label};
use perry_ui::model::local_settings::LocalSettingsBackend;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::JsCast as _;
use wasm_bindgen::closure::Closure;

/// The key in `sessionStorage` for the time of the last redirect to the login.
const REDIRECT_KEY: &str = "perry.login-redirect-ms";
/// The app does not redirect twice inside this time. This stops a loop when the login does not
/// give a session (for example a cookie that the browser blocks).
const REDIRECT_GUARD_MS: f64 = 15_000.;

/// Why a server may not connect from a web page. The add-server dialog and the server list show
/// it (design-v7 section 7, "Mixed content").
const CONNECTION_HELP: &str = "A web page can connect only to a server with HTTPS. \
If the server uses a private CA, this device must trust that CA. \
The server must also list the address of this page in trusted_client_origins.";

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

/// The time now in milliseconds since the epoch.
pub(crate) fn now_ms() -> f64 {
    js_sys::Date::now()
}

fn js_sys_now() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map(|p| p.time_origin() + p.now())
        .unwrap_or(0.)
}

/// The browser history of the narrow layout (WI-085). Each level of the app has one entry that
/// holds its depth in the state. The URL does not change.
pub struct WebHost {
    /// The server that a Perry server serves this page for (served mode). It uses the cookie
    /// and cannot be removed.
    own: Option<ServerId>,
    /// The depth that the history is at, as the host knows it.
    depth: Rc<Cell<usize>>,
    /// The depth that a `history.go` call of the host will reach. Its `popstate` is not a user
    /// step.
    expected: Rc<Cell<Option<usize>>>,
    /// The depth that the app asked for while a `history.go` call was still running.
    queued: Rc<Cell<Option<usize>>>,
    /// The page load that made the entries. An entry of an earlier load has another value.
    run: f64,
    pops: Rc<RefCell<Option<mpsc::UnboundedReceiver<usize>>>>,
    _on_pop: Option<Closure<dyn FnMut(web_sys::PopStateEvent)>>,
    visibility: Rc<RefCell<Option<mpsc::UnboundedReceiver<bool>>>>,
    _on_visibility: Option<Closure<dyn FnMut(web_sys::Event)>>,
}

/// Is the page visible? Reads `document.hidden`, with no extra web-sys feature.
fn page_is_visible() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| js_sys::Reflect::get(&d, &"hidden".into()).ok())
        .and_then(|v| v.as_bool())
        .is_none_or(|hidden| !hidden)
}

/// The key of the depth in the state of a history entry.
const DEPTH_KEY: &str = "perryDepth";
/// The key of the page load in the state.
const RUN_KEY: &str = "perryRun";

/// Move the history to `target`: push entries up, or go back down.
fn move_history(
    history: &web_sys::History,
    depth: &Cell<usize>,
    expected: &Cell<Option<usize>>,
    run: f64,
    target: usize,
) {
    let now = depth.get();
    if target == now {
        return;
    }
    depth.set(target);
    if target > now {
        for level in now + 1..=target {
            let _ = history.push_state(&state_for(level, run), "");
        }
    } else {
        expected.set(Some(target));
        let _ = history.go_with_delta(target as i32 - now as i32);
    }
}

fn state_depth(state: &wasm_bindgen::JsValue) -> usize {
    js_sys::Reflect::get(state, &DEPTH_KEY.into())
        .ok()
        .and_then(|v| v.as_f64())
        .map_or(0, |v| v as usize)
}

fn state_run(state: &wasm_bindgen::JsValue) -> Option<f64> {
    js_sys::Reflect::get(state, &RUN_KEY.into())
        .ok()
        .and_then(|v| v.as_f64())
}

fn state_for(depth: usize, run: f64) -> wasm_bindgen::JsValue {
    let state = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&state, &RUN_KEY.into(), &run.into());
    let _ = js_sys::Reflect::set(&state, &DEPTH_KEY.into(), &(depth as f64).into());
    state.into()
}

impl WebHost {
    pub fn new(own: Option<ServerId>) -> Self {
        let depth = Rc::new(Cell::new(0));
        let expected = Rc::new(Cell::new(None));
        let queued = Rc::new(Cell::new(None));
        let run = js_sys_now();
        let (tx, rx) = mpsc::unbounded();
        let mut on_pop = None;
        if let Some(window) = web_sys::window()
            && let Ok(history) = window.history()
        {
            // A reload keeps the old entry. Make it the base of the stack.
            let _ = history.replace_state(&state_for(0, run), "");
            let (depth, expected, queued) = (depth.clone(), expected.clone(), queued.clone());
            let closure = Closure::<dyn FnMut(web_sys::PopStateEvent)>::new(
                move |e: web_sys::PopStateEvent| {
                    let state = e.state();
                    let mut at = state_depth(&state);
                    let history = web_sys::window().and_then(|w| w.history().ok());
                    if state_run(&state) != Some(run) {
                        // An entry from before a reload: make it the base of the stack.
                        at = 0;
                        if let Some(history) = &history {
                            let _ = history.replace_state(&state_for(0, run), "");
                        }
                    }
                    depth.set(at);
                    if expected.get() == Some(at) {
                        expected.set(None);
                        // The app asked for another depth while the history moved.
                        if let Some(target) = queued.take()
                            && let Some(history) = &history
                        {
                            move_history(history, &depth, &expected, run, target);
                        }
                    } else {
                        expected.set(None);
                        queued.set(None);
                        let _ = tx.unbounded_send(at);
                    }
                },
            );
            let _ = window
                .add_event_listener_with_callback("popstate", closure.as_ref().unchecked_ref());
            on_pop = Some(closure);
        }
        // The terminal counts for the shared size only while the page is visible.
        let (vtx, vrx) = mpsc::unbounded();
        let mut on_visibility = None;
        if let Some(document) = web_sys::window().and_then(|w| w.document()) {
            let closure = Closure::<dyn FnMut(web_sys::Event)>::new(move |_: web_sys::Event| {
                let _ = vtx.unbounded_send(page_is_visible());
            });
            let _ = document.add_event_listener_with_callback(
                "visibilitychange",
                closure.as_ref().unchecked_ref(),
            );
            on_visibility = Some(closure);
        }
        Self {
            own,
            depth,
            expected,
            queued,
            run,
            pops: Rc::new(RefCell::new(Some(rx))),
            _on_pop: on_pop,
            visibility: Rc::new(RefCell::new(Some(vrx))),
            _on_visibility: on_visibility,
        }
    }
}

impl perry_ui::Host for WebHost {
    fn set_nav_depth(&self, depth: usize) {
        if self.expected.get().is_some() {
            // A `history.go` call runs. Its `popstate` has not come yet.
            self.queued.set(Some(depth));
            return;
        }
        if let Some(history) = web_sys::window().and_then(|w| w.history().ok()) {
            move_history(&history, &self.depth, &self.expected, self.run, depth);
        }
    }

    fn nav_pops(&self) -> Option<mpsc::UnboundedReceiver<usize>> {
        self.pops.borrow_mut().take()
    }

    fn page_visible(&self) -> bool {
        page_is_visible()
    }

    fn visibility_changes(&self) -> Option<mpsc::UnboundedReceiver<bool>> {
        self.visibility.borrow_mut().take()
    }

    fn sign_in(
        &self,
        store: ClientStore,
        server: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>> {
        // The user pressed "Sign in": go to the login at once. The page then unloads.
        if self.own == Some(server) {
            if let Some(window) = web_sys::window() {
                let _ = window.location().assign(LOGIN_PATH);
            }
            return futures::future::pending().boxed_local();
        }
        let base_url = store
            .servers()
            .into_iter()
            .find(|s| s.config.id == server)
            .map(|s| s.config.base_url);
        let started = match base_url {
            Some(base_url) => crate::signin::start(&base_url, server, now_ms()),
            None => Err(Error::UnknownServer(server)),
        };
        match started {
            Ok(()) => futures::future::pending().boxed_local(),
            Err(e) => futures::future::ready(Err(e)).boxed_local(),
        }
    }

    fn now_ms(&self) -> i64 {
        js_sys_now() as i64
    }

    fn touch_device(&self) -> bool {
        use wasm_bindgen::JsCast as _;
        // `window.matchMedia("(pointer: coarse)").matches`, with no extra web-sys feature.
        let Some(window) = web_sys::window() else {
            return false;
        };
        let call = || -> Result<bool, wasm_bindgen::JsValue> {
            let f: js_sys::Function =
                js_sys::Reflect::get(&window, &"matchMedia".into())?.dyn_into()?;
            let list = f.call1(&window, &"(pointer: coarse)".into())?;
            Ok(js_sys::Reflect::get(&list, &"matches".into())?
                .as_bool()
                .unwrap_or(false))
        };
        call().unwrap_or(false)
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

    fn can_remove_server(&self, server: ServerId) -> bool {
        perry_client_core::can_remove_server(self.own, server)
    }

    fn connection_help(&self) -> Option<&'static str> {
        Some(CONNECTION_HELP)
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

    fn pick_files(
        &self,
    ) -> Option<LocalBoxFuture<'static, Result<Vec<perry_ui::host::PickedFile>, String>>> {
        use wasm_bindgen::JsCast as _;
        use wasm_bindgen::closure::Closure;
        let document = web_sys::window()?.document()?;
        let input = document
            .create_element("input")
            .ok()?
            .dyn_into::<web_sys::HtmlInputElement>()
            .ok()?;
        input.set_type("file");
        input.set_multiple(true);
        let (tx, rx) = futures::channel::oneshot::channel::<Vec<web_sys::File>>();
        let tx = Rc::new(std::cell::RefCell::new(Some(tx)));
        let finish = {
            let tx = tx.clone();
            let input = input.clone();
            move |chosen: bool| {
                let mut files = Vec::new();
                if let Some(list) = chosen.then(|| input.files()).flatten() {
                    files.extend((0..list.length()).filter_map(|i| list.get(i)));
                }
                if let Some(tx) = tx.borrow_mut().take() {
                    let _ = tx.send(files);
                }
            }
        };
        // The closures live until the future ends. The future runs after the event handler
        // has returned, so dropping them there is safe.
        let on_change = {
            let finish = finish.clone();
            Closure::<dyn FnMut()>::new(move || finish(true))
        };
        let on_cancel = Closure::<dyn FnMut()>::new(move || finish(false));
        let _ =
            input.add_event_listener_with_callback("change", on_change.as_ref().unchecked_ref());
        let _ =
            input.add_event_listener_with_callback("cancel", on_cancel.as_ref().unchecked_ref());
        // The click opens the chooser. It runs inside the click of the user.
        input.click();
        Some(
            async move {
                let _keep = (on_change, on_cancel, input);
                let files = rx
                    .await
                    .map_err(|_| "The file chooser closed.".to_owned())?;
                // Check the count and the sizes before reading any file into memory.
                if files.len() > MAX_FILES {
                    return Err(format!("A prompt can have {MAX_FILES} files at most."));
                }
                if let Some(big) = files.iter().find(|f| f.size() > MAX_FILE_BYTES as f64) {
                    return Err(format!(
                        "{} is {}. A file can have {} at most.",
                        big.name(),
                        size_label(big.size() as usize),
                        size_label(MAX_FILE_BYTES)
                    ));
                }
                let mut out = Vec::new();
                for file in files {
                    let buffer = wasm_bindgen_futures::JsFuture::from(file.array_buffer())
                        .await
                        .map_err(|e| format!("Cannot read {}: {e:?}", file.name()))?;
                    out.push((file.name(), js_sys::Uint8Array::new(&buffer).to_vec()));
                }
                Ok(out)
            }
            .boxed_local(),
        )
    }

    fn take_dropped_files(&self) -> Vec<(String, Result<Vec<u8>, String>)> {
        gpui_web::take_dropped_files()
    }

    fn local_settings(&self) -> Rc<dyn LocalSettingsBackend> {
        Rc::new(crate::settings::LocalStorageSettings)
    }
}
