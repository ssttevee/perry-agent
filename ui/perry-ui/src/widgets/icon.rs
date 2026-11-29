//! Icons. `icon(name)` gives a Lucide icon from `assets/icons/` (see `crate::assets`). The icon
//! has the text color of its parent. Use `.size(px(..))` and `.text_color(..)` to change it.

use crate::assets::icon_path;
use gpui::{Styled, Svg, px, svg};

/// The default size of an icon in logical pixels.
pub const ICON_SIZE: f32 = 16.;

/// A 16 px icon with the current text color. `name` is a file name without `.svg`.
pub fn icon(name: &str) -> Svg {
    svg().path(icon_path(name)).size(px(ICON_SIZE)).flex_none()
}
