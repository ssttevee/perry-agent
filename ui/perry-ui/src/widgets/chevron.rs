//! A small drawn triangle for expand and collapse marks.
//!
//! The bundled fonts have no `▸` or `▾` glyph, and the web build shows a missing-glyph box.
//! This widget draws the shape with GPUI paths, so desktop and web look the same.

use gpui::{PathBuilder, Styled, div};
use gpui::{Pixels, Rgba, canvas, point, prelude::*, px};

/// The side of the square box of the mark, in logical pixels.
pub const SIZE: f32 = 10.;

/// The three corners of the triangle, as fractions of the box (`x`, `y`).
///
/// A closed mark points right. An open mark points down.
pub fn corners(open: bool) -> [(f32, f32); 3] {
    if open {
        [(0.15, 0.3), (0.85, 0.3), (0.5, 0.75)]
    } else {
        [(0.3, 0.15), (0.3, 0.85), (0.75, 0.5)]
    }
}

/// Draw the mark. `open` gives a down arrow, else a right arrow.
pub fn chevron(open: bool, color: Rgba) -> impl IntoElement {
    div().size(px(SIZE)).flex_none().child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let at = |(x, y): (f32, f32)| -> gpui::Point<Pixels> {
                    point(
                        bounds.origin.x + bounds.size.width * x,
                        bounds.origin.y + bounds.size.height * y,
                    )
                };
                let c = corners(open);
                let mut path = PathBuilder::fill();
                path.move_to(at(c[0]));
                path.line_to(at(c[1]));
                path.line_to(at(c[2]));
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            },
        )
        .size_full(),
    )
}

#[cfg(test)]
mod tests {
    use super::corners;

    #[test]
    fn corners_stay_inside_the_box_and_differ_by_state() {
        for open in [false, true] {
            for (x, y) in corners(open) {
                assert!((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y));
            }
        }
        assert_ne!(corners(true), corners(false));
    }
}
