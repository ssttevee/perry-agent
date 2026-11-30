//! Perry's own widgets on top of GPUI.

pub mod button;
pub mod chevron;
pub mod context_menu;
pub mod icon;
pub mod input;
pub mod markdown;
pub mod popover;
pub mod schema_form;
pub mod text;
pub mod tooltip;

pub use button::{Kind, button};
pub use chevron::chevron;
pub use context_menu::{ContextMenu, MenuEntry, MenuItem};
pub use icon::icon;
pub use input::{Changed, Nav, NavKey, PastedFiles, PastedImages, Submitted, TextInput};
pub use text::{SelectableText, SelectionModel};
pub use tooltip::tip;
