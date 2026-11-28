//! The desktop entry point. The web entry point is `start` in `lib.rs`.

#![cfg_attr(target_family = "wasm", no_main)]

#[cfg(not(target_family = "wasm"))]
fn main() {
    perry_gpui_spike::run();
}
