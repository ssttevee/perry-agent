//! Perry's own widgets on top of GPUI.

pub mod button;
pub mod input;
pub mod text;

pub use button::{Kind, button};
pub use input::{Changed, Submitted, TextInput};
pub use text::{SelectableText, SelectionModel};
