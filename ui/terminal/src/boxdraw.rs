//! Geometry of the box-drawing (U+2500 to U+257F) and block (U+2580 to U+259F) characters.
//!
//! A font draws these glyphs inside its own line height, so they do not touch between rows
//! and may not touch between columns. The terminal view draws them as rectangles (and a few
//! lines) that fill the whole cell. This module has no GPUI code: it maps a character and a
//! cell size to [`Piece`]s in cell-local pixels. The view moves them to the cell and paints
//! them.
//!
//! Rules that make the pieces join:
//!
//! - The caller gives a cell size in whole pixels (`w` and `h`). The caller snaps the cell
//!   edges to whole pixels, so the right edge of one cell is the left edge of the next cell.
//! - A piece that reaches a cell edge ends exactly at `0` or at `w` (`h`). The rounding is
//!   never applied to these two values.
//! - A stroke has a whole-pixel thickness. Both of its edges are rounded together, so the
//!   thickness does not change from cell to cell.
//! - Two arms of a line that meet in the middle of a cell overlap by one pixel, so that no
//!   seam shows.
//! - Round corners (`U+256D` to `U+2570`) use the square corner of the light line. The
//!   dashed lines have gaps on purpose. The shades (`U+2591` to `U+2593`) fill the cell with
//!   an alpha value.

/// The style of one arm of a box-drawing character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arm {
    None,
    Light,
    Heavy,
    Double,
}

/// A part of a glyph, in cell-local pixels (the origin is the top left of the cell).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Piece {
    /// A filled rectangle. `alpha` is 1 except for the shades.
    Rect {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        alpha: f32,
    },
    /// A diagonal stroke of the given thickness (`U+2571` to `U+2573`).
    Line {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        thickness: f32,
    },
}

/// The thickness of a light line for a font size, in whole pixels.
pub fn light_thickness(font_size: f32) -> f32 {
    (font_size / 13.0).round().max(1.0)
}

/// True for the characters that [`pieces`] draws.
pub fn is_box_char(c: char) -> bool {
    ('\u{2500}'..='\u{259F}').contains(&c)
}

/// The arms (up, right, down, left) of the characters `U+2500` to `U+257F`. Each letter is
/// `.` (none), `l` (light), `h` (heavy) or `d` (double). The dashed lines (`U+2504` to
/// `U+250B` and `U+254C` to `U+254F`) are in [`dash`].
#[rustfmt::skip]
const ARMS: [&str; 128] = [
    // 2500
    ".l.l", ".h.h", "l.l.", "h.h.", "....", "....", "....", "....",
    "....", "....", "....", "....", ".ll.", ".hl.", ".lh.", ".hh.",
    // 2510
    "..ll", "..lh", "..hl", "..hh", "ll..", "lh..", "hl..", "hh..",
    "l..l", "l..h", "h..l", "h..h", "lll.", "lhl.", "hll.", "llh.",
    // 2520
    "hlh.", "hhl.", "lhh.", "hhh.", "l.ll", "l.lh", "h.ll", "l.hl",
    "h.hl", "h.lh", "l.hh", "h.hh", ".lll", ".llh", ".hll", ".hlh",
    // 2530
    ".lhl", ".lhh", ".hhl", ".hhh", "ll.l", "ll.h", "lh.l", "lh.h",
    "hl.l", "hl.h", "hh.l", "hh.h", "llll", "lllh", "lhll", "lhlh",
    // 2540
    "hlll", "llhl", "hlhl", "hllh", "hhll", "llhh", "lhhl", "hhlh",
    "lhhh", "hlhh", "hhhl", "hhhh", "....", "....", "....", "....",
    // 2550
    ".d.d", "d.d.", ".dl.", ".ld.", ".dd.", "..ld", "..dl", "..dd",
    "ld..", "dl..", "dd..", "l..d", "d..l", "d..d", "ldl.", "dld.",
    // 2560
    "ddd.", "l.ld", "d.dl", "d.dd", ".dld", ".ldl", ".ddd", "ld.d",
    "dl.l", "dd.d", "ldld", "dldl", "dddd", ".ll.", "..ll", "l..l",
    // 2570
    "ll..", "....", "....", "....", "...l", "l...", ".l..", "..l.",
    "...h", "h...", ".h..", "..h.", ".h.l", "l.h.", ".l.h", "h.l.",
];

fn arm(code: char) -> Arm {
    match code {
        'l' => Arm::Light,
        'h' => Arm::Heavy,
        'd' => Arm::Double,
        _ => Arm::None,
    }
}

/// The dashed lines: (vertical, number of dashes, heavy).
fn dash(offset: u32) -> Option<(bool, u32, bool)> {
    Some(match offset {
        0x04 => (false, 3, false),
        0x05 => (false, 3, true),
        0x06 => (true, 3, false),
        0x07 => (true, 3, true),
        0x08 => (false, 4, false),
        0x09 => (false, 4, true),
        0x0A => (true, 4, false),
        0x0B => (true, 4, true),
        0x4C => (false, 2, false),
        0x4D => (false, 2, true),
        0x4E => (true, 2, false),
        0x4F => (true, 2, true),
        _ => return None,
    })
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Piece {
    Piece::Rect {
        x0,
        y0,
        x1,
        y1,
        alpha: 1.0,
    }
}

/// The pieces of `c` in a cell of `w` x `h` pixels with a light line of `light` pixels. `None`
/// when the character is not a box-drawing or block character. `w`, `h` and `light` must be
/// whole numbers for the pieces to join.
pub fn pieces(c: char, w: f32, h: f32, light: f32) -> Option<Vec<Piece>> {
    if !is_box_char(c) {
        return None;
    }
    let offset = c as u32 - 0x2500;
    if offset < 0x80 {
        Some(lines(offset, w, h, light))
    } else {
        Some(blocks(offset - 0x80, w, h))
    }
}

/// An edge at `n` eighths of `size`. The ends are exact.
fn eighth(size: f32, n: u32) -> f32 {
    match n {
        0 => 0.0,
        8 => size,
        // Rounded to a whole pixel, so that the edge of a block is the edge of a pixel.
        _ => (size * n as f32 / 8.0).round(),
    }
}

/// `U+2580` to `U+259F` (`offset` is relative to `U+2580`).
fn blocks(offset: u32, w: f32, h: f32) -> Vec<Piece> {
    let full = |x0: f32, y0: f32, x1: f32, y1: f32| rect(x0, y0, x1, y1);
    // A quadrant: (left, top) as 0 or 1.
    let quad = |q: &[(u32, u32)]| -> Vec<Piece> {
        q.iter()
            .map(|&(cx, cy)| {
                full(
                    if cx == 0 { 0.0 } else { eighth(w, 4) },
                    if cy == 0 { 0.0 } else { eighth(h, 4) },
                    if cx == 0 { eighth(w, 4) } else { w },
                    if cy == 0 { eighth(h, 4) } else { h },
                )
            })
            .collect()
    };
    const UL: (u32, u32) = (0, 0);
    const UR: (u32, u32) = (1, 0);
    const LL: (u32, u32) = (0, 1);
    const LR: (u32, u32) = (1, 1);
    match offset {
        0x00 => vec![full(0.0, 0.0, w, eighth(h, 4))],
        // Lower one eighth to seven eighths.
        0x01..=0x07 => vec![full(0.0, eighth(h, 8 - offset), w, h)],
        0x08 => vec![full(0.0, 0.0, w, h)],
        // Left seven eighths to one eighth.
        0x09..=0x0F => vec![full(0.0, 0.0, eighth(w, 8 - (offset - 0x08)), h)],
        0x10 => vec![full(eighth(w, 4), 0.0, w, h)],
        0x11..=0x13 => vec![Piece::Rect {
            x0: 0.0,
            y0: 0.0,
            x1: w,
            y1: h,
            alpha: 0.25 * (offset - 0x10) as f32,
        }],
        0x14 => vec![full(0.0, 0.0, w, eighth(h, 1).max(1.0))],
        0x15 => vec![full(w - eighth(w, 1).max(1.0), 0.0, w, h)],
        0x16 => quad(&[LL]),
        0x17 => quad(&[LR]),
        0x18 => quad(&[UL]),
        0x19 => quad(&[UL, LL, LR]),
        0x1A => quad(&[UL, LR]),
        0x1B => quad(&[UL, UR, LL]),
        0x1C => quad(&[UL, UR, LR]),
        0x1D => quad(&[UR]),
        0x1E => quad(&[UR, LL]),
        0x1F => quad(&[UR, LL, LR]),
        _ => Vec::new(),
    }
}

/// Half of the thickness of an arm that crosses the middle of the cell.
fn half_width(style: Arm, light: f32, heavy: f32) -> f32 {
    match style {
        Arm::None => 0.0,
        Arm::Light => light / 2.0,
        Arm::Heavy => heavy / 2.0,
        Arm::Double => light * 1.5,
    }
}

/// `U+2500` to `U+257F` (`offset` is relative to `U+2500`).
fn lines(offset: u32, w: f32, h: f32, light: f32) -> Vec<Piece> {
    let heavy = light * 2.0;
    if let Some((vertical, count, is_heavy)) = dash(offset) {
        return dashes(vertical, count, is_heavy, w, h, light, heavy);
    }
    if (0x71..=0x73).contains(&offset) {
        return diagonals(offset, w, h, light);
    }
    let code = ARMS[offset as usize].as_bytes();
    // Up, right, down, left.
    let arms = [
        arm(code[0] as char),
        arm(code[1] as char),
        arm(code[2] as char),
        arm(code[3] as char),
    ];
    let (cx, cy) = (w / 2.0, h / 2.0);
    let mut out = Vec::new();
    // For each arm: the coordinate along the arm where it ends in the middle, for the strip
    // at the perpendicular offset `o`. The arms 0 (up) and 2 (down) run along y. The arms 1
    // (right) and 3 (left) run along x.
    for (index, &style) in arms.iter().enumerate() {
        if style == Arm::None {
            continue;
        }
        let vertical = index % 2 == 0;
        // The arm toward larger coordinates: down and right.
        let positive = index == 1 || index == 2;
        let opposite = arms[(index + 2) % 4];
        // The perpendicular arms: the one on the negative side (up or left) and the other.
        let (neg, pos) = if vertical {
            (arms[3], arms[1])
        } else {
            (arms[0], arms[2])
        };
        let (center, edge) = if vertical { (cy, h) } else { (cx, w) };
        let cross_center = if vertical { cx } else { cy };
        let strips: &[f32] = match style {
            Arm::Double => &[-light, light],
            _ => &[0.0],
        };
        let thickness = match style {
            Arm::Heavy => heavy,
            _ => light,
        };
        for &o in strips {
            // How far the arm reaches past the middle, against its own direction.
            let reach = if opposite != Arm::None {
                // The line goes on in the other half. Overlap by a pixel, but a double
                // strip stops at a double arm on its side (the open middle of a cross).
                let side = if o < 0.0 { neg } else { pos };
                if o != 0.0 && side == Arm::Double {
                    -light / 2.0
                } else {
                    1.0
                }
            } else if o != 0.0 && (if o < 0.0 { neg } else { pos }) == Arm::Double {
                // A corner with a double arm on this side: stop at its strip.
                -light / 2.0
            } else {
                // Fill the corner: reach the outer edge of the widest arm across.
                half_width(neg, light, heavy).max(half_width(pos, light, heavy))
            };
            let inner = if positive {
                center - reach
            } else {
                center + reach
            };
            let (a, b) = if positive {
                (inner, edge)
            } else {
                (0.0, inner)
            };
            let (a, b) = (snap_end(a, edge), snap_end(b, edge));
            let low = (cross_center + o - thickness / 2.0).round();
            let high = low + thickness;
            out.push(if vertical {
                rect(low, a, high, b)
            } else {
                rect(a, low, b, high)
            });
        }
    }
    merge(out)
}

/// Join rectangles of one line that touch or overlap (the two arms of a straight line). One
/// rectangle has no seam and costs one draw call.
fn merge(mut pieces: Vec<Piece>) -> Vec<Piece> {
    let mut i = 0;
    while i < pieces.len() {
        let mut merged = false;
        for j in (i + 1)..pieces.len() {
            if let (
                Piece::Rect {
                    x0: ax0,
                    y0: ay0,
                    x1: ax1,
                    y1: ay1,
                    alpha: 1.0,
                },
                Piece::Rect {
                    x0: bx0,
                    y0: by0,
                    x1: bx1,
                    y1: by1,
                    alpha: 1.0,
                },
            ) = (pieces[i], pieces[j])
            {
                let same_rows = ay0 == by0 && ay1 == by1 && ax0 <= bx1 && bx0 <= ax1;
                let same_columns = ax0 == bx0 && ax1 == bx1 && ay0 <= by1 && by0 <= ay1;
                if same_rows || same_columns {
                    pieces[i] = rect(ax0.min(bx0), ay0.min(by0), ax1.max(bx1), ay1.max(by1));
                    pieces.remove(j);
                    merged = true;
                    break;
                }
            }
        }
        if !merged {
            i += 1;
        }
    }
    pieces
}

/// Round a coordinate, but keep the ends of the cell exact.
fn snap_end(v: f32, edge: f32) -> f32 {
    if v <= 0.0 {
        0.0
    } else if v >= edge {
        edge
    } else {
        v.round()
    }
}

fn dashes(
    vertical: bool,
    count: u32,
    is_heavy: bool,
    w: f32,
    h: f32,
    light: f32,
    heavy: f32,
) -> Vec<Piece> {
    let thickness = if is_heavy { heavy } else { light };
    let (along, across) = if vertical { (h, w) } else { (w, h) };
    let low = (across / 2.0 - thickness / 2.0).round();
    let high = low + thickness;
    (0..count)
        .map(|i| {
            // Each period holds a dash in its middle and a gap at both ends.
            let period = along / count as f32;
            let start = (period * (i as f32 + 0.2)).round();
            let end = (period * (i as f32 + 0.8)).round().max(start + 1.0);
            if vertical {
                rect(low, start, high, end)
            } else {
                rect(start, low, end, high)
            }
        })
        .collect()
}

fn diagonals(offset: u32, w: f32, h: f32, light: f32) -> Vec<Piece> {
    // The strokes reach the corners of the cell, so that they join the next cell.
    let up_right_to_down_left = Piece::Line {
        x0: w,
        y0: 0.0,
        x1: 0.0,
        y1: h,
        thickness: light,
    };
    let up_left_to_down_right = Piece::Line {
        x0: 0.0,
        y0: 0.0,
        x1: w,
        y1: h,
        thickness: light,
    };
    match offset {
        0x71 => vec![up_right_to_down_left],
        0x72 => vec![up_left_to_down_right],
        _ => vec![up_right_to_down_left, up_left_to_down_right],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 8.0;
    const H: f32 = 17.0;
    const L: f32 = 1.0;

    fn rects(c: char) -> Vec<(f32, f32, f32, f32, f32)> {
        pieces(c, W, H, L)
            .unwrap()
            .into_iter()
            .map(|p| match p {
                Piece::Rect {
                    x0,
                    y0,
                    x1,
                    y1,
                    alpha,
                } => (x0, y0, x1, y1, alpha),
                Piece::Line { .. } => panic!("a line, not a rectangle: {c}"),
            })
            .collect()
    }

    /// Is the pixel column or row range `[a, b)` of the whole cell covered?
    fn covers_x(c: char, y: f32, x: f32) -> bool {
        rects(c)
            .iter()
            .any(|&(x0, y0, x1, y1, _)| x0 <= x && x < x1 && y0 <= y && y < y1)
    }

    #[test]
    fn every_character_of_both_blocks_has_pieces() {
        for code in 0x2500..=0x259F_u32 {
            let c = char::from_u32(code).unwrap();
            let p = pieces(c, W, H, L).unwrap_or_else(|| panic!("no pieces for U+{code:04X}"));
            assert!(!p.is_empty(), "U+{code:04X} has no piece");
        }
        assert!(pieces('a', W, H, L).is_none());
        assert!(pieces('\u{24FF}', W, H, L).is_none());
        assert!(pieces('\u{25A0}', W, H, L).is_none());
    }

    #[test]
    fn all_rectangles_are_inside_the_cell_and_not_empty() {
        for code in 0x2500..=0x259F_u32 {
            let c = char::from_u32(code).unwrap();
            for p in pieces(c, W, H, L).unwrap() {
                if let Piece::Rect { x0, y0, x1, y1, .. } = p {
                    assert!(
                        0.0 <= x0 && x0 < x1 && x1 <= W && 0.0 <= y0 && y0 < y1 && y1 <= H,
                        "U+{code:04X}: {x0} {y0} {x1} {y1}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_light_horizontal_line_fills_the_cell_width_and_joins_the_neighbors() {
        let r = rects('─');
        // One stroke from the left edge to the right edge, in the vertical middle.
        let spans: Vec<_> = r.iter().map(|r| (r.0, r.2)).collect();
        assert!(
            spans.contains(&(0.0, W)) || (covers_x('─', 8.0, 0.0) && covers_x('─', 8.0, W - 1.0))
        );
        for x in 0..W as u32 {
            assert!(covers_x('─', (H / 2.0).floor(), x as f32), "gap at x={x}");
        }
        // The rows of the stroke are the same in every cell, so the neighbors join.
        let rows: Vec<_> = r.iter().map(|r| (r.1, r.3)).collect();
        assert!(rows.iter().all(|&(a, b)| (b - a - L).abs() < f32::EPSILON));
    }

    #[test]
    fn a_vertical_line_reaches_the_top_and_the_bottom_of_the_cell() {
        for c in ['│', '┃', '║'] {
            for y in 0..H as u32 {
                assert!(
                    covers_x(c, y as f32, (W / 2.0).floor()) || c == '║',
                    "{c}: gap at y={y}"
                );
            }
        }
        // The double line has two strokes with a gap between them.
        let r = rects('║');
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].1, r[0].3), (0.0, H));
        assert_eq!((r[1].1, r[1].3), (0.0, H));
        assert!(r[0].2 < r[1].0, "a gap between the two strokes");
    }

    #[test]
    fn heavy_is_twice_the_light_thickness() {
        let light = rects('─')[0];
        let heavy = rects('━')[0];
        assert_eq!(light.3 - light.1, L);
        assert_eq!(heavy.3 - heavy.1, 2.0 * L);
        let double = rects('═');
        assert_eq!(double.len(), 2);
        assert_eq!(double[0].3 - double[0].1, L);
    }

    #[test]
    fn the_right_edge_of_a_cell_matches_the_left_edge_of_the_next() {
        // `┌` goes to the right edge and `┐` comes from the left edge, on the same rows.
        let right = rects('┌');
        let left = rects('┐');
        let h_right: Vec<_> = right
            .iter()
            .filter(|r| r.2 == W)
            .map(|r| (r.1, r.3))
            .collect();
        let h_left: Vec<_> = left
            .iter()
            .filter(|r| r.0 == 0.0)
            .map(|r| (r.1, r.3))
            .collect();
        assert_eq!(h_right.len(), 1);
        assert_eq!(h_right, h_left);
        // `┬` goes through: left and right arms on the same rows as `─`.
        let t = rects('┬');
        let rows: Vec<_> = t.iter().filter(|r| r.0 == 0.0 || r.2 == W).collect();
        assert!(
            rows.iter()
                .all(|r| (r.1, r.3) == (rects('─')[0].1, rects('─')[0].3))
        );
    }

    #[test]
    fn corners_join_their_two_arms() {
        // The vertical arm of `└` reaches the horizontal stroke, and the horizontal arm
        // reaches the vertical stroke. So the corner pixel is filled.
        let (cx, cy) = ((W / 2.0).floor(), (H / 2.0).floor());
        for c in ['└', '┘', '┌', '┐', '├', '┤', '┬', '┴', '┼'] {
            assert!(covers_x(c, cy, cx), "{c}: the middle pixel is empty");
        }
        // `┘` has an arm to the left and one to the top, and none to the right or bottom.
        assert!(covers_x('┘', cy, 0.0) && covers_x('┘', 0.0, cx));
        assert!(!covers_x('┘', cy, W - 1.0) && !covers_x('┘', H - 1.0, cx));
        // The half lines go from the middle to the edge.
        assert!(covers_x('╶', cy, W - 1.0) && !covers_x('╶', cy, 0.0));
        assert!(covers_x('╹', 0.0, cx) && !covers_x('╹', H - 1.0, cx));
    }

    #[test]
    fn a_double_cross_has_an_open_middle() {
        // `╬`: the four corners are filled and the middle between the strokes is empty.
        let (cx, cy) = ((W / 2.0).floor(), (H / 2.0).floor());
        assert!(!covers_x('╬', cy, cx), "the middle of ╬ is open");
        assert_eq!(rects('╬').len(), 8, "four arms with two strokes each");
        // `╔`: two strokes go right and two go down. They meet at two corners.
        assert_eq!(rects('╔').len(), 4);
        // The strokes of `═` and `╗` are on the same rows at the left edge.
        let a: Vec<_> = rects('═').iter().map(|r| (r.1, r.3)).collect();
        let b: Vec<_> = rects('╗')
            .iter()
            .filter(|r| r.0 == 0.0)
            .map(|r| (r.1, r.3))
            .collect();
        assert_eq!(b.len(), 2);
        assert!(b.iter().all(|row| a.contains(row)));
    }

    #[test]
    fn block_elements_cover_exact_fractions() {
        let top = rects('▀')[0];
        assert_eq!((top.0, top.1, top.2), (0.0, 0.0, W));
        assert_eq!(top.3, (H / 2.0).round());
        let lower = rects('▄')[0];
        assert_eq!((lower.0, lower.2, lower.3), (0.0, W, H));
        let full = rects('█')[0];
        assert_eq!((full.0, full.1, full.2, full.3), (0.0, 0.0, W, H));
        let left = rects('▌')[0];
        assert_eq!((left.0, left.1, left.2, left.3), (0.0, 0.0, 4.0, H));
        let right = rects('▐')[0];
        assert_eq!((right.0, right.1, right.2, right.3), (4.0, 0.0, W, H));
        // The eighths grow in steps from the bottom, and the last is the full cell.
        let mut last = 0.0_f32;
        for code in 0x2581..=0x2588_u32 {
            let r = rects(char::from_u32(code).unwrap())[0];
            assert_eq!((r.2, r.3), (W, H));
            assert!(r.1 <= H - last || last == 0.0);
            last = H - r.1;
        }
        assert_eq!(last, H);
        // The shades are the full cell with an alpha value.
        let alphas: Vec<f32> = ['░', '▒', '▓'].iter().map(|&c| rects(c)[0].4).collect();
        assert_eq!(alphas, vec![0.25, 0.5, 0.75]);
        assert_eq!(rects('▒')[0].2, W);
    }

    #[test]
    fn quadrants_tile_the_cell() {
        // Four single quadrants cover the cell exactly once.
        let mut area = 0.0;
        for c in ['▖', '▗', '▘', '▝'] {
            let r = rects(c);
            assert_eq!(r.len(), 1);
            area += (r[0].2 - r[0].0) * (r[0].3 - r[0].1);
        }
        assert_eq!(area, W * H);
        assert_eq!(rects('▙').len(), 3);
        assert_eq!(rects('▚').len(), 2);
        // The quadrants meet in the middle with no gap.
        let ul = rects('▘')[0];
        let lr = rects('▗')[0];
        assert_eq!((ul.2, ul.3), (lr.0, lr.1));
    }

    #[test]
    fn the_diagonals_reach_the_corners() {
        for (c, count) in [('╱', 1), ('╲', 1), ('╳', 2)] {
            let p = pieces(c, W, H, L).unwrap();
            assert_eq!(p.len(), count);
            for piece in p {
                let Piece::Line { x0, y0, x1, y1, .. } = piece else {
                    panic!("a rectangle")
                };
                assert!([0.0, W].contains(&x0) && [0.0, W].contains(&x1));
                assert!([0.0, H].contains(&y0) && [0.0, H].contains(&y1));
                assert!(x0 != x1 && y0 != y1);
            }
        }
    }

    #[test]
    fn dashes_have_the_right_count_and_stay_in_the_cell() {
        for (c, n) in [('┄', 3), ('┈', 4), ('╌', 2), ('┆', 3), ('┊', 4), ('╎', 2)] {
            let r: Vec<_> = pieces(c, 16.0, 34.0, L)
                .unwrap()
                .into_iter()
                .map(|p| match p {
                    Piece::Rect { x0, y0, x1, y1, .. } => (x0, y0, x1, y1, 1.0),
                    Piece::Line { .. } => panic!(),
                })
                .collect();
            assert_eq!(r.len(), n, "{c}");
            // The dashes are in order and do not touch.
            let vertical = "┆┊╎".contains(c);
            for pair in r.windows(2) {
                let (end, start) = if vertical {
                    (pair[0].3, pair[1].1)
                } else {
                    (pair[0].2, pair[1].0)
                };
                assert!(end < start, "{c}: dashes touch");
            }
        }
    }

    #[test]
    fn the_thickness_follows_the_font_size() {
        assert_eq!(light_thickness(13.0), 1.0);
        assert_eq!(light_thickness(10.0), 1.0);
        assert_eq!(light_thickness(26.0), 2.0);
        // A thicker line keeps its thickness in every piece of a cell.
        let r = pieces('─', 16.0, 34.0, 2.0).unwrap();
        let Piece::Rect { y0, y1, .. } = r[0] else {
            panic!()
        };
        assert_eq!(y1 - y0, 2.0);
    }

    #[test]
    fn works_for_odd_and_even_cell_sizes() {
        // No piece is empty or outside the cell, for many cell sizes and line thickness.
        for (w, h, l) in [
            (5.0, 9.0, 1.0),
            (6.0, 12.0, 1.0),
            (9.0, 19.0, 2.0),
            (13.0, 26.0, 2.0),
        ] {
            for code in 0x2500..=0x259F_u32 {
                let c = char::from_u32(code).unwrap();
                for p in pieces(c, w, h, l).unwrap() {
                    if let Piece::Rect { x0, y0, x1, y1, .. } = p {
                        assert!(
                            0.0 <= x0 && x0 < x1 && x1 <= w && 0.0 <= y0 && y0 < y1 && y1 <= h,
                            "U+{code:04X} in {w}x{h}: {x0} {y0} {x1} {y1}"
                        );
                    }
                }
            }
        }
    }
}
