//! What the views need from the platform. The desktop implements it with the system browser and
//! the sign-in helper of the client core.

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
}

#[derive(Clone)]
pub struct HostGlobal(pub Rc<dyn Host>);

impl Global for HostGlobal {}

pub fn host(cx: &App) -> Rc<dyn Host> {
    cx.global::<HostGlobal>().0.clone()
}
