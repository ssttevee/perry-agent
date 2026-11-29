//! Icons. `icon(name, color)` gives a Lucide icon from `assets/icons/` (see `crate::assets`).
//! GPUI draws an SVG only in the text color of the SVG element itself (it does not take the
//! color of the parent), so each icon must get its color here. Use `.size(px(..))` to change
//! the size.

use crate::assets::icon_path;
use gpui::{Hsla, Styled, Svg, px, svg};

/// The default size of an icon in logical pixels.
pub const ICON_SIZE: f32 = 16.;

/// A 16 px icon in `color`. `name` is a file name without `.svg`.
pub fn icon(name: &str, color: impl Into<Hsla>) -> Svg {
    svg()
        .path(icon_path(name))
        .size(px(ICON_SIZE))
        .flex_none()
        .text_color(color)
}
