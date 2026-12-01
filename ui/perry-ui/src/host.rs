//! What the views need from the platform. The desktop implements it with the system browser and
//! the sign-in helper of the client core.

use crate::model::local_settings::{LocalSettings, LocalSettingsBackend, MemorySettings};
use futures::future::LocalBoxFuture;
use gpui::{App, Global};
use perry_client_core::{ClientStore, ServerId};
use std::rc::Rc;

/// A file that the user chose: its name and its bytes.
pub type PickedFile = (String, Vec<u8>);

pub trait Host: 'static {
    /// Sign in to a server. The future ends when the token is stored, or when it fails.
    fn sign_in(
        &self,
        store: ClientStore,
        server: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>>;

    /// Open a URL in the browser of the user.
    fn open_url(&self, url: &str);

    /// Can the user remove this server? The web client that a server serves keeps that server.
    /// The default is `true`.
    fn can_remove_server(&self, server: ServerId) -> bool {
        let _ = server;
        true
    }

    /// Text that explains why a connection to a new server can fail on this host. The web
    /// client has one: a page can reach only HTTPS servers, the device must trust the CA, and
    /// the server must trust the origin of the page. With a text, the "Add a server" dialog
    /// checks the server before it adds it. The default is `None`.
    fn connection_help(&self) -> Option<&'static str> {
        None
    }

    /// `true` when the main pointer of the device is a finger (a phone or a tablet). The
    /// terminal shows its extra key bar on such a device (WI-069). The web host reads the
    /// `(pointer: coarse)` media query.
    fn touch_device(&self) -> bool {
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

    /// The offset of the local time zone from UTC in minutes (east is positive) at the time
    /// `at_ms` (milliseconds since the epoch). The transcript shows message times in local time.
    /// The offset depends on the time because of daylight saving. The default is UTC.
    fn utc_offset_minutes(&self, _at_ms: f64) -> i32 {
        0
    }

    /// Give a file to the user: a browser download (web) or a file in the Downloads folder
    /// (desktop). Returns a short text that tells the user where the file is. The default
    /// cannot save.
    fn save_file(
        &self,
        file_name: &str,
        mime_type: &str,
        bytes: Vec<u8>,
    ) -> Result<String, String> {
        let _ = (file_name, mime_type, bytes);
        Err("This app cannot save files.".to_owned())
    }

    /// Let the user choose files of any type for a prompt (WI-062, WI-075). The call must start
    /// the chooser at once, inside the click that asked for it (a browser needs this). The
    /// future gives the file names and bytes, or an empty list when the user cancels. `None`
    /// means that the host has no chooser: the view then uses the GPUI path prompt (desktop).
    fn pick_files(&self) -> Option<LocalBoxFuture<'static, Result<Vec<PickedFile>, String>>> {
        None
    }

    /// The files of the drops since the last call, with their bytes (the web, where a drop has
    /// no paths). A file that could not be read has an error text. The desktop has no queue: a
    /// drop there gives real paths.
    fn take_dropped_files(&self) -> Vec<(String, Result<Vec<u8>, String>)> {
        Vec::new()
    }

    /// Tell the host how many levels deep the narrow layout is: `0` is the thread list, `1` a
    /// thread, a draft or Settings, `2` the right panel or Settings opened from a thread. The
    /// web host keeps one browser history entry for each level (WI-085). The default does
    /// nothing: the desktop has no history, and its Back button is enough.
    fn set_nav_depth(&self, depth: usize) {
        let _ = depth;
    }

    /// The channel of the back steps of the host. Each value is the depth that the browser
    /// history went back to. The app asks once, when it starts. The default has no channel.
    fn nav_pops(&self) -> Option<futures::channel::mpsc::UnboundedReceiver<usize>> {
        None
    }

    /// Is the page visible? The terminal counts for the shared size only while it is
    /// (design-v6 section 12.2). The web host reads `document.hidden`. The desktop is always
    /// visible.
    fn page_visible(&self) -> bool {
        true
    }

    /// The channel of the visibility changes of the page: `true` when it becomes visible. The
    /// app asks once, when it starts. The default has no channel.
    fn visibility_changes(&self) -> Option<futures::channel::mpsc::UnboundedReceiver<bool>> {
        None
    }

    /// The storage for the local settings (see `model::local_settings`). The app asks once, in
    /// `views::install`. The desktop keeps them in the client cache and the web app in
    /// `localStorage`. The default keeps them in memory only.
    fn local_settings(&self) -> Rc<dyn LocalSettingsBackend> {
        Rc::new(MemorySettings::default())
    }
}

/// The wall clock of the system. A wasm build has no system clock, so it returns `0.0`.
pub fn system_now_ms() -> f64 {
    #[cfg(not(target_family = "wasm"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_millis() as f64)
    }
    #[cfg(target_family = "wasm")]
    {
        0.0
    }
}

/// Tell the host the depth of the narrow layout (see `Host::set_nav_depth`).
pub fn set_nav_depth(cx: &App, depth: usize) {
    if let Some(h) = cx.try_global::<HostGlobal>() {
        h.0.set_nav_depth(depth);
    }
}

/// Take the channel of the back steps of the host (see `Host::nav_pops`).
pub fn nav_pops(cx: &App) -> Option<futures::channel::mpsc::UnboundedReceiver<usize>> {
    cx.try_global::<HostGlobal>().and_then(|h| h.0.nav_pops())
}

/// Is the page visible (see `Host::page_visible`)?
pub fn page_visible(cx: &App) -> bool {
    cx.try_global::<HostGlobal>()
        .is_none_or(|h| h.0.page_visible())
}

/// Take the channel of the visibility changes of the host (see `Host::visibility_changes`).
pub fn visibility_changes(cx: &App) -> Option<futures::channel::mpsc::UnboundedReceiver<bool>> {
    cx.try_global::<HostGlobal>()
        .and_then(|h| h.0.visibility_changes())
}

/// Does the host run on a device with a touch screen as the main pointer?
pub fn touch_device(cx: &App) -> bool {
    cx.try_global::<HostGlobal>()
        .is_some_and(|h| h.0.touch_device())
}

/// The wall clock of the host, in milliseconds since the epoch.
pub fn now_ms(cx: &App) -> f64 {
    cx.try_global::<HostGlobal>()
        .map_or_else(system_now_ms, |h| h.0.now_ms() as f64)
}

/// The connection help of the host (see `Host::connection_help`). Without a host it is `None`.
pub fn connection_help(cx: &App) -> Option<&'static str> {
    cx.try_global::<HostGlobal>()
        .and_then(|h| h.0.connection_help())
}

/// Open a link with the host. Only web and mail links open (a link in a transcript is text
/// from the agent, so it must not start another program). Returns `true` if it opened.
pub fn open_url(cx: &App, url: &str) -> bool {
    let allowed = ["http://", "https://", "mailto:"].iter().any(|p| {
        url.as_bytes()
            .get(..p.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(p.as_bytes()))
    });
    if !allowed {
        return false;
    }
    match cx.try_global::<HostGlobal>() {
        Some(h) => {
            h.0.open_url(url);
            true
        }
        None => false,
    }
}

/// The offset of the local time zone from UTC in minutes (see `Host::utc_offset_minutes`).
pub fn utc_offset_minutes(cx: &App, at_ms: f64) -> i32 {
    cx.try_global::<HostGlobal>()
        .map_or(0, |h| h.0.utc_offset_minutes(at_ms))
}

/// A new UUID-shaped id for an idempotent call. It has the clock of the host, a counter and
/// random bytes from the standard hasher, so two drafts never get the same id.
pub fn new_request_id(cx: &App) -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let ms = now_ms(cx) as u64;
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(ms);
    h.write_u64(n);
    let r = h.finish();
    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(r);
    h2.write_u64(n);
    let r2 = h2.finish();
    // Version 7 layout: 48 bits of time, then random bits.
    format!(
        "{:08x}-{:04x}-7{:03x}-{:04x}-{:012x}",
        (ms >> 16) as u32,
        ms as u16,
        (r >> 52) as u16 & 0xfff,
        0x8000 | ((r2 >> 48) as u16 & 0x3fff),
        (r2 ^ n.rotate_left(40)) & 0xffff_ffff_ffff
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_link_with_a_non_ascii_target_does_not_panic(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            // Byte 7 of this text is inside a character.
            assert!(!open_url(cx, "abcdef\u{e9}"));
            assert!(!open_url(cx, "\u{e9}"));
            assert!(!open_url(cx, ""));
            // No host is set, so an allowed scheme does not open either, and does not panic.
            assert!(!open_url(cx, "https://a.test"));
        });
    }
}
