//! The native parts of the host: the system browser and the sign-in flow.

use futures::FutureExt as _;
use futures::future::LocalBoxFuture;
use perry_client_core::auth::{BrowserOpener, SystemBrowser};
use perry_client_core::{ClientStore, ServerId};
use std::time::Duration;

/// How long the app waits for the user to finish the sign-in in the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

pub struct DesktopHost;

impl perry_ui::Host for DesktopHost {
    fn sign_in(
        &self,
        store: ClientStore,
        server: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>> {
        async move { store.sign_in(server, &SystemBrowser, SIGN_IN_TIMEOUT).await }.boxed_local()
    }

    fn open_url(&self, url: &str) {
        if let Err(e) = SystemBrowser.open(url) {
            tracing::warn!("cannot open the browser: {e}");
        }
    }
}
