//! The native parts of the host: the system browser and the sign-in flow.

use futures::FutureExt as _;
use futures::future::LocalBoxFuture;
use perry_client_core::auth::{BrowserOpener, SystemBrowser};
use perry_client_core::{ClientStore, ServerId, SqliteCache};
use perry_ui::model::local_settings::LocalSettingsBackend;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// How long the app waits for the user to finish the sign-in in the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

pub struct DesktopHost {
    /// The client cache. The local settings are a table in it.
    pub cache: Arc<SqliteCache>,
}

impl perry_ui::Host for DesktopHost {
    fn sign_in(
        &self,
        store: ClientStore,
        server: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>> {
        async move { store.sign_in(server, &SystemBrowser, SIGN_IN_TIMEOUT).await }.boxed_local()
    }

    fn local_settings(&self) -> Rc<dyn LocalSettingsBackend> {
        Rc::new(crate::settings::CacheSettings(self.cache.clone()))
    }

    fn utc_offset_minutes(&self, at_ms: f64) -> i32 {
        use chrono::TimeZone;
        chrono::Local
            .timestamp_millis_opt(at_ms as i64)
            .single()
            .map_or(0, |t| t.offset().local_minus_utc() / 60)
    }

    fn open_url(&self, url: &str) {
        if let Err(e) = SystemBrowser.open(url) {
            tracing::warn!("cannot open the browser: {e}");
        }
    }
}
