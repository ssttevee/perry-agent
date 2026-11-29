//! The colors of a terminal: default text, background, cursor, selection and the 16 ANSI colors.
//!
//! The host builds a [`Palette`] from its theme (Perry: `perry_ui::theme::Theme::terminal_palette`)
//! and gives it to `TerminalView::set_palette`. [`Palette::light`] and [`Palette::dark`] are
//! the defaults for a host that has no theme. The 240 colors after the first 16 (the color cube
//! and the gray ramp) stay at the Ghostty defaults.

use crate::model::Rgb;

/// The colors of a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// The default text color.
    pub fg: Rgb,
    /// The default background color.
    pub bg: Rgb,
    /// The cursor color.
    pub cursor: Rgb,
    /// The selection color. The view draws it with some transparency.
    pub selection: Rgb,
    /// The 16 ANSI colors: 0 to 7 normal, 8 to 15 bright.
    pub ansi: [Rgb; 16],
}

const fn c(rgb: u32) -> Rgb {
    Rgb {
        r: (rgb >> 16) as u8,
        g: (rgb >> 8) as u8,
        b: rgb as u8,
    }
}

impl Palette {
    /// Dark text on a light background.
    pub const fn light() -> Self {
        Self {
            fg: c(0x18181b),
            bg: c(0xfcfcfc),
            cursor: c(0x18181b),
            selection: c(0x3b4fd9),
            ansi: [
                c(0x27272a),
                c(0xdc2626),
                c(0x15803d),
                c(0xb45309),
                c(0x2563eb),
                c(0x9333ea),
                c(0x0e7490),
                c(0xd4d4d8),
                c(0x71717a),
                c(0xef4444),
                c(0x16a34a),
                c(0xd97706),
                c(0x3b82f6),
                c(0xa855f7),
                c(0x0891b2),
                c(0xa1a1aa),
            ],
        }
    }

    /// Light text on a dark background.
    pub const fn dark() -> Self {
        Self {
            fg: c(0xfafafa),
            bg: c(0x000000),
            cursor: c(0xfafafa),
            selection: c(0x5468f0),
            ansi: [
                c(0x3f3f46),
                c(0xf87171),
                c(0x34d399),
                c(0xfbbf24),
                c(0x60a5fa),
                c(0xc084fc),
                c(0x22d3ee),
                c(0xd4d4d8),
                c(0x71717a),
                c(0xfca5a5),
                c(0x6ee7b7),
                c(0xfde68a),
                c(0x93c5fd),
                c(0xd8b4fe),
                c(0x67e8f9),
                c(0xfafafa),
            ],
        }
    }
}

impl Default for Palette {
    fn default() -> Self {
        Self::dark()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_follows_a_palette_change() {
        use crate::TerminalModel;
        let (light, dark) = (Palette::light(), Palette::dark());
        let mut m = TerminalModel::new(10, 2).unwrap();
        m.set_palette(&light).unwrap();
        // "A" in red (palette 1), "B" with the default colors.
        m.feed(b"\x1b[31mA\x1b[0mB");
        let f = m.frame().unwrap();
        assert_eq!(
            (f.bg, f.fg, f.cursor_color),
            (light.bg, light.fg, light.cursor)
        );
        assert_eq!(f.row(0)[0].fg, light.ansi[1]);
        assert_eq!(f.row(0)[1].fg, light.fg);
        // A theme change: the same cells now have the dark colors.
        m.set_palette(&dark).unwrap();
        let f = m.frame().unwrap();
        assert_eq!(
            (f.bg, f.fg, f.cursor_color),
            (dark.bg, dark.fg, dark.cursor)
        );
        assert_eq!(f.row(0)[0].fg, dark.ansi[1]);
        assert_eq!(f.row(0)[1].fg, dark.fg);
    }

    #[test]
    fn the_light_and_dark_palettes_differ_in_background_and_text() {
        let (l, d) = (Palette::light(), Palette::dark());
        assert_ne!(l.bg, d.bg);
        assert_ne!(l.fg, d.fg);
        // Dark text on light, light text on dark.
        let lum = |c: Rgb| u32::from(c.r) + u32::from(c.g) + u32::from(c.b);
        assert!(lum(l.bg) > lum(l.fg));
        assert!(lum(d.bg) < lum(d.fg));
    }
}
