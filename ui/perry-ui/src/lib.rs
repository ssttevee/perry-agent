//! Perry UI: views and widgets on GPUI. This crate has no native-only code, so the web build
//! (WI-017) can use it. The native entry point is the `perry-desktop` crate.

pub mod assets;
pub mod host;
pub mod model;
pub mod theme;
pub mod views;
pub mod widgets;

pub use host::Host;
