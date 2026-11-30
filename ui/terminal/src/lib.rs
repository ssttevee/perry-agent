//! A terminal for Perry: a model over libghostty-vt and a GPUI view.
//!
//! - [`TerminalModel`] has no transport and no GPUI. It takes output bytes, encodes keys and
//!   pastes, scrolls, selects, and gives the visible screen as a [`Frame`].
//! - `TerminalView` (module `view`) draws a model in GPUI and handles input.
//!
//! libghostty-vt needs Zig 0.17 at build time (see `ui/README.md`).

pub mod boxdraw;
mod error;
mod input;
pub mod keybar;
mod model;
mod palette;
mod random;
mod text_input;
mod view;

pub use error::{Error, Result};
pub use input::{key_from_name, key_input, mods_from};
pub use libghostty_vt::key::{Key, Mods};
pub use libghostty_vt::mouse::{Action as MouseAction, Button as MouseButton, TrackingMode};
pub use model::*;
pub use palette::Palette;
pub use random::ensure as install_random_source;
pub use text_input::TextInput;
pub use view::{
    Copy, DEFAULT_FONT, DEFAULT_FONT_BYTES, DEFAULT_FONT_FACES, FONT_SIZE, KEY_CONTEXT, Paste,
    TerminalEvent, TerminalView, bind_keys, cell_size, grid_for,
};
