//! perry-server library. See docs/design.md.
//!
//! Module owners (work items):
//! - `db`: storage (WI-009).
//! - `api`: REST API, client WebSocket hub, server state (WI-010).
//! - `auth`: OIDC, tokens, the auth middleware (WI-011).
//! - `docker`: workspace container lifecycle (WI-013).
//! - `scheduler`: the schedule loop and run launcher (WI-016).
//! - `config`, `identity`: shared seams. Change them only in small, additive steps.

pub mod api;
pub mod auth;
pub mod config;
pub mod db;
pub mod docker;
pub mod identity;
pub mod scheduler;
