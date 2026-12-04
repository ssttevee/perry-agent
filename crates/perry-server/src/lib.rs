//! perry-server library. See docs/design.md.
//!
//! Module owners (work items):
//! - `db`: storage (WI-009).
//! - `api`: REST API, client WebSocket hub, server state (WI-010).
//! - `auth`: OIDC, tokens, the auth middleware (WI-011).
//! - `docker`: workspace container lifecycle (WI-013).
//! - `app`: the app builder, the real runner client and the workspace hooks (WI-021).
//! - `layers`: push of config layers and secrets to the runners (WI-018).
//! - `proxy`: workspace port proxy (WI-019).
//! - `scheduler`: the schedule loop and run launcher (WI-016).
//! - `update`: self-update with rollback (WI-114).
//! - `web`: static files of the web app (WI-017).
//! - `import`: validator of the session import bundle (WI-128).
//! - `config`, `identity`: shared seams. Change them only in small, additive steps.

pub mod api;
pub mod app;
pub mod auth;
pub mod config;
pub mod db;
pub mod docker;
pub mod identity;
pub mod import;
pub mod layers;
pub mod proxy;
pub mod scheduler;
pub mod secrets_key;
pub mod ssh_keys;
pub mod update;
pub mod web;

/// The build id of this server: `<version>+<git sha>[.dirty]`. See `build/build_id.rs`.
pub const BUILD_ID: &str = env!("PERRY_BUILD_ID");
