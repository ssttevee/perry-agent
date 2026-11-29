//! Shared serde types for Perry.
//!
//! This crate has three groups of types. See `docs/design.md`, sections 5, 9 and 14.
//!
//! - [`rest`]: request and response bodies of the REST API.
//! - [`client_ws`]: messages on the client WebSocket (`GET /api/v1/ws`).
//! - [`runner`]: messages on the server to runner WebSocket.
//!
//! The crate does no I/O and has no async runtime. It compiles for `wasm32-unknown-unknown`.
//! Pi events and pi commands are raw [`serde_json::Value`]. This crate does not parse them.

pub mod client_ws;
pub mod extensions;
pub mod ids;
pub mod model;
pub mod parity;
pub mod patch;
pub mod rest;
pub mod runner;
pub mod terminal;

pub use extensions::*;
pub use ids::*;
pub use model::*;
pub use parity::*;

/// Version of the REST API and the client WebSocket protocol.
pub const PROTOCOL_VERSION: u32 = 3;

/// Version of the runner protocol (server to runner).
pub const RUNNER_PROTOCOL_VERSION: u32 = 3;

/// A UTC time in RFC 3339 text, for example `2026-11-28T10:00:00Z`.
pub type Timestamp = String;
