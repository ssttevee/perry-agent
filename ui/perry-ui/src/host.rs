//! What the views need from the platform. The desktop implements it with the system browser and
//! the sign-in helper of the client core.

use crate::model::local_settings::{LocalSettings, LocalSettingsBackend, MemorySettings};
use futures::future::LocalBoxFuture;
use gpui::{App, Global};
use perry_client_core::{ClientStore, ServerId};
use std::rc::Rc;

pub trait Host: 'static {
    /// Sign in to a server. The future ends when the token is stored, or when it fails.
    fn sign_in(
        &self,
        store: ClientStore,
        server: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>>;

    /// Open a URL in the browser of the user.
    fn open_url(&self, url: &str);

    /// `true` when the app has exactly one server and the user cannot add or remove servers.
    /// The web app is like this: its one server is the origin of the page.
    fn single_server(&self) -> bool {
        false
    }

    /// The time now, in milliseconds since the Unix epoch. The sidebar uses it for the groups
    /// of the mailbox and for relative times. The default reads the system clock. The system
    /// clock is not available on wasm, so the web host must override this call. A test host
    /// overrides it to control the time.
    fn now_ms(&self) -> i64 {
        #[cfg(not(target_family = "wasm"))]
        {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64)
        }
        #[cfg(target_family = "wasm")]
        {
            0
        }
    }

    /// The storage for the local settings (see `model::local_settings`). The app asks once, in
    /// `views::install`. The desktop keeps them in the client cache and the web app in
    /// `localStorage`. The default keeps them in memory only.
    fn local_settings(&self) -> Rc<dyn LocalSettingsBackend> {
        Rc::new(MemorySettings::default())
    }
}

/// The local settings store of the app.
#[derive(Clone)]
pub struct LocalSettingsGlobal(pub LocalSettings);

impl Global for LocalSettingsGlobal {}

/// The local settings store. `views::install` makes it from the host. Without `install` (in a
/// test) the call makes a store from the host each time.
pub fn local_settings(cx: &App) -> LocalSettings {
    match cx.try_global::<LocalSettingsGlobal>() {
        Some(g) => g.0.clone(),
        None => LocalSettings::new(host(cx).local_settings()),
    }
}

#[derive(Clone)]
pub struct HostGlobal(pub Rc<dyn Host>);

impl Global for HostGlobal {}

pub fn host(cx: &App) -> Rc<dyn Host> {
    cx.global::<HostGlobal>().0.clone()
}
