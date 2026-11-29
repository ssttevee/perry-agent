//! Perry's own widgets on top of GPUI.

pub mod button;
pub mod chevron;
pub mod icon;
pub mod input;
pub mod schema_form;
pub mod text;

pub use button::{Kind, button};
pub use chevron::chevron;
pub use icon::icon;
pub use input::{Changed, Submitted, TextInput};
pub use text::{SelectableText, SelectionModel};
