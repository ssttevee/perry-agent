//! Client core for Perry (design section 13.1).
//!
//! The crate gives a UI one model of many Perry servers. It does not depend on GPUI.
//!
//! - [`ClientStore`] is the entry point. It keeps the state, runs one connection actor for each
//!   server and offers the commands.
//! - [`Change`] values tell the UI what changed. The UI then reads the new state from the store.
//! - [`cache`] keeps servers, workspaces, projects, sessions and recent entries.
//! - [`session`] decodes pi events (with `pi-codes`) into a session view model.
//! - [`credentials`] keeps the bearer tokens. [`auth`] is the desktop sign-in helper.
//!
//! # Targets
//!
//! - Feature `native` (default): tokio, `tokio-tungstenite`, a SQLite cache, the OS keychain and
//!   the sign-in helper. Many servers.
//! - Without `native`, for `wasm32-unknown-unknown`: browser `fetch` (through `reqwest`) and the
//!   browser WebSocket. The web client keeps the server list and the tokens in `localStorage`
//!   ([`kv`]). A served web client uses the session cookie for its own server; all other
//!   servers use a bearer token ([`pkce`], [`mode`]).

#[cfg(all(feature = "native", target_arch = "wasm32"))]
compile_error!("Turn off the `native` feature for wasm32 builds.");

#[cfg(all(not(feature = "native"), not(target_arch = "wasm32")))]
compile_error!("Use the `native` feature, or build for wasm32-unknown-unknown.");

#[cfg(feature = "native")]
pub mod auth;
pub mod cache;
pub mod credentials;
pub mod error;
pub mod http;
pub mod ids;
pub mod kv;
mod linked;
mod links;
pub mod mailbox;
pub mod mode;
pub mod pi_parity;
mod pi_settings;
pub mod pkce;
pub mod session;
pub mod settings;
pub mod store;
pub mod terminal;

mod actor;
mod rt;
mod seq;
mod ws;

#[cfg(feature = "native")]
pub use cache::SqliteCache;
pub use cache::{Cache, CachedServer, MemoryCache, ServerConfig};
#[cfg(feature = "native")]
pub use credentials::KeyringCredentials;
pub use credentials::{CredentialStore, MemoryCredentials};
pub use error::{Error, Result};
pub use ids::{Scoped, ServerId, SessionKey, TerminalKey};
pub use kv::{KeyValue, KeyValueCredentials, MemoryKeyValue, PersistentCache};
pub use linked::LinkedGroup;
pub use links::PendingLink;
pub use mailbox::{MailboxGroup, MailboxState, mailbox_state};
pub use mode::{
    ClientMode, can_remove_server, detect_mode, probe_version, reconcile_own_server,
    same_server_url,
};
pub use session::{QueuedPrompts, SessionView};
pub use settings::{ConfigTarget, ConfigWrite, SyncState, Synced};
pub use store::{
    Backoff, Change, ClientStore, ConnectionStatus, MergedSession, Options, PanelTabsPut,
    ServerInfo, SessionFilter,
};
pub use terminal::TerminalEvent;
