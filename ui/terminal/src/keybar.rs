//! The extra key bar of a terminal on a phone (design-v5 section 2.1, WI-069).
//!
//! This module has no GPUI. It has the keys of the bar, the sticky state of Ctrl, Alt and Shift,
//! and the conversion of a bar key into a [`KeyInput`]. The bytes come from the same encoder as
//! the keys of a keyboard (`TerminalModel::encode_key`), so the cursor key mode of the program
//! and the modifiers work.

use crate::model::{KeyAction, KeyInput};
use libghostty_vt::key::{Key, Mods};

/// Two taps on a modifier in this time (in milliseconds) lock it.
pub const DOUBLE_TAP_MS: u64 = 400;

/// A key of the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarKey {
    Esc,
    Tab,
    Ctrl,
    Alt,
    Shift,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// Open or close the second row.
    Fn,
    /// F1 to F12.
    F(u8),
    Insert,
    Delete,
    /// A symbol that is hard to type on a phone keyboard.
    Symbol(char),
}

/// The keys of the first row.
pub const ROW_1: [BarKey; 14] = [
    BarKey::Esc,
    BarKey::Tab,
    BarKey::Ctrl,
    BarKey::Alt,
    BarKey::Shift,
    BarKey::Up,
    BarKey::Down,
    BarKey::Left,
    BarKey::Right,
    BarKey::Home,
    BarKey::End,
    BarKey::PageUp,
    BarKey::PageDown,
    BarKey::Fn,
];

/// The keys of the second row (it opens from "Fn").
pub const ROW_2: [BarKey; 18] = [
    BarKey::F(1),
    BarKey::F(2),
    BarKey::F(3),
    BarKey::F(4),
    BarKey::F(5),
    BarKey::F(6),
    BarKey::F(7),
    BarKey::F(8),
    BarKey::F(9),
    BarKey::F(10),
    BarKey::F(11),
    BarKey::F(12),
    BarKey::Insert,
    BarKey::Delete,
    BarKey::Symbol('|'),
    BarKey::Symbol('~'),
    BarKey::Symbol('/'),
    BarKey::Symbol('-'),
];

impl BarKey {
    /// The text on the key.
    pub fn label(self) -> String {
        match self {
            BarKey::Esc => "Esc".into(),
            BarKey::Tab => "Tab".into(),
            BarKey::Ctrl => "Ctrl".into(),
            BarKey::Alt => "Alt".into(),
            BarKey::Shift => "Shift".into(),
            BarKey::Up => "↑".into(),
            BarKey::Down => "↓".into(),
            BarKey::Left => "←".into(),
            BarKey::Right => "→".into(),
            BarKey::Home => "Home".into(),
            BarKey::End => "End".into(),
            BarKey::PageUp => "PgUp".into(),
            BarKey::PageDown => "PgDn".into(),
            BarKey::Fn => "Fn".into(),
            BarKey::F(n) => format!("F{n}"),
            BarKey::Insert => "Ins".into(),
            BarKey::Delete => "Del".into(),
            BarKey::Symbol(c) => c.to_string(),
        }
    }

    /// The modifier of the key, if it is a modifier key.
    pub fn modifier(self) -> Option<Modifier> {
        match self {
            BarKey::Ctrl => Some(Modifier::Ctrl),
            BarKey::Alt => Some(Modifier::Alt),
            BarKey::Shift => Some(Modifier::Shift),
            _ => None,
        }
    }
}

/// A sticky modifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifier {
    Ctrl,
    Alt,
    Shift,
}

impl Modifier {
    fn mods(self) -> Mods {
        match self {
            Modifier::Ctrl => Mods::CTRL,
            Modifier::Alt => Mods::ALT,
            Modifier::Shift => Mods::SHIFT,
        }
    }

    fn index(self) -> usize {
        match self {
            Modifier::Ctrl => 0,
            Modifier::Alt => 1,
            Modifier::Shift => 2,
        }
    }
}

/// The state of one sticky modifier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sticky {
    #[default]
    Off,
    /// Set for the next key.
    Once,
    /// Set until the user taps it again.
    Locked,
}

/// The sticky modifiers and the open row of the bar.
#[derive(Clone, Debug, Default)]
pub struct KeyBar {
    state: [Sticky; 3],
    /// The time (ms) of the last tap that set a modifier for one key.
    armed_at: [u64; 3],
    fn_open: bool,
}

impl KeyBar {
    /// The state of a modifier.
    pub fn sticky(&self, m: Modifier) -> Sticky {
        self.state[m.index()]
    }

    /// Does the second row show?
    pub fn fn_open(&self) -> bool {
        self.fn_open
    }

    /// Open or close the second row.
    pub fn toggle_fn(&mut self) {
        self.fn_open = !self.fn_open;
    }

    /// A tap on a modifier key at `now` (ms). Off becomes once. A second tap within
    /// [`DOUBLE_TAP_MS`] locks it. A tap on a modifier that is set later, or on a locked one,
    /// clears it.
    pub fn tap_modifier(&mut self, m: Modifier, now: u64) {
        let i = m.index();
        self.state[i] = match self.state[i] {
            Sticky::Off => {
                self.armed_at[i] = now;
                Sticky::Once
            }
            Sticky::Once if now.saturating_sub(self.armed_at[i]) <= DOUBLE_TAP_MS => Sticky::Locked,
            Sticky::Once | Sticky::Locked => Sticky::Off,
        };
    }

    /// The modifiers that are set now. This does not change the state.
    pub fn mods(&self) -> Mods {
        let mut out = Mods::empty();
        for m in [Modifier::Ctrl, Modifier::Alt, Modifier::Shift] {
            if self.state[m.index()] != Sticky::Off {
                out |= m.mods();
            }
        }
        out
    }

    /// Is a modifier set?
    pub fn any(&self) -> bool {
        self.state.iter().any(|s| *s != Sticky::Off)
    }

    /// The modifiers for a key that is sent now. A modifier that was set for one key is
    /// cleared. A locked one stays.
    pub fn take(&mut self) -> Mods {
        let mods = self.mods();
        for s in &mut self.state {
            if *s == Sticky::Once {
                *s = Sticky::Off;
            }
        }
        mods
    }
}

/// The key input of a bar key (not a modifier key or "Fn") with the given modifiers.
pub fn bar_key_input(key: BarKey, mods: Mods) -> Option<KeyInput> {
    let plain = |key: Key| KeyInput {
        key,
        mods,
        action: KeyAction::Press,
        text: None,
        unshifted: None,
    };
    Some(match key {
        BarKey::Esc => plain(Key::Escape),
        BarKey::Tab => plain(Key::Tab),
        BarKey::Up => plain(Key::ArrowUp),
        BarKey::Down => plain(Key::ArrowDown),
        BarKey::Left => plain(Key::ArrowLeft),
        BarKey::Right => plain(Key::ArrowRight),
        BarKey::Home => plain(Key::Home),
        BarKey::End => plain(Key::End),
        BarKey::PageUp => plain(Key::PageUp),
        BarKey::PageDown => plain(Key::PageDown),
        BarKey::Insert => plain(Key::Insert),
        BarKey::Delete => plain(Key::Delete),
        BarKey::F(n) => plain(match n {
            1 => Key::F1,
            2 => Key::F2,
            3 => Key::F3,
            4 => Key::F4,
            5 => Key::F5,
            6 => Key::F6,
            7 => Key::F7,
            8 => Key::F8,
            9 => Key::F9,
            10 => Key::F10,
            11 => Key::F11,
            12 => Key::F12,
            _ => return None,
        }),
        BarKey::Symbol(c) => {
            // The key that makes the symbol, and whether it needs shift.
            let (key, shifted) = match c {
                '|' => (Key::Backslash, true),
                '~' => (Key::Backquote, true),
                '/' => (Key::Slash, false),
                '-' => (Key::Minus, false),
                _ => return None,
            };
            let mut mods = mods;
            // The text is the symbol itself. Shift made it, so the shift flag is only for the
            // key. A control key makes no text, as for a keyboard key.
            let text = if mods.contains(Mods::CTRL) {
                None
            } else {
                Some(c.to_string())
            };
            if shifted {
                mods |= Mods::SHIFT;
            } else {
                mods.remove(Mods::SHIFT);
            }
            KeyInput {
                key,
                mods,
                action: KeyAction::Press,
                text,
                unshifted: Some(match c {
                    '|' => '\\',
                    '~' => '`',
                    other => other,
                }),
            }
        }
        BarKey::Ctrl | BarKey::Alt | BarKey::Shift | BarKey::Fn => return None,
    })
}

/// The key input for text that a software keyboard commits while a modifier is set. It gives
/// `Some` only for one character that has a key. Other text is sent as it is.
pub fn text_key_input(text: &str, mods: Mods) -> Option<KeyInput> {
    let mut chars = text.chars();
    let (c, None) = (chars.next()?, chars.next()) else {
        return None;
    };
    let key = crate::input::key_from_name(&c.to_string())?;
    // A letter with shift set is a capital letter.
    let shown = if mods.contains(Mods::SHIFT) && c.is_ascii_alphabetic() {
        c.to_ascii_uppercase()
    } else {
        c
    };
    Some(KeyInput {
        key,
        mods,
        action: KeyAction::Press,
        text: (!mods.contains(Mods::CTRL)).then(|| shown.to_string()),
        unshifted: Some(c.to_ascii_lowercase()),
    })
}

/// The time now in milliseconds, for the double tap check. It only needs to grow.
pub fn now_ms() -> u64 {
    #[cfg(not(target_family = "wasm"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
    }
    #[cfg(target_family = "wasm")]
    {
        js_sys::Date::now() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TerminalModel;

    fn bytes(key: BarKey, mods: Mods, app_cursor: bool) -> Vec<u8> {
        let mut model = TerminalModel::new(80, 24).unwrap();
        if app_cursor {
            model.feed(b"\x1b[?1h");
        }
        model.encode_key(&bar_key_input(key, mods).unwrap()).unwrap()
    }

    #[test]
    fn plain_keys() {
        let n = Mods::empty();
        assert_eq!(bytes(BarKey::Esc, n, false), b"\x1b");
        assert_eq!(bytes(BarKey::Tab, n, false), b"\t");
        assert_eq!(bytes(BarKey::Tab, Mods::SHIFT, false), b"\x1b[Z");
        assert_eq!(bytes(BarKey::Home, n, false), b"\x1b[H");
        assert_eq!(bytes(BarKey::End, n, false), b"\x1b[F");
        assert_eq!(bytes(BarKey::PageUp, n, false), b"\x1b[5~");
        assert_eq!(bytes(BarKey::PageDown, n, false), b"\x1b[6~");
        assert_eq!(bytes(BarKey::Insert, n, false), b"\x1b[2~");
        assert_eq!(bytes(BarKey::Delete, n, false), b"\x1b[3~");
        assert_eq!(bytes(BarKey::F(1), n, false), b"\x1bOP");
        assert_eq!(bytes(BarKey::F(5), n, false), b"\x1b[15~");
        assert_eq!(bytes(BarKey::F(12), n, false), b"\x1b[24~");
    }

    #[test]
    fn arrows_follow_the_cursor_key_mode() {
        let n = Mods::empty();
        assert_eq!(bytes(BarKey::Up, n, false), b"\x1b[A");
        assert_eq!(bytes(BarKey::Left, n, false), b"\x1b[D");
        assert_eq!(bytes(BarKey::Up, n, true), b"\x1bOA");
        assert_eq!(bytes(BarKey::Right, n, true), b"\x1bOC");
        // A modifier gives the CSI form in both modes.
        assert_eq!(bytes(BarKey::Up, Mods::CTRL, false), b"\x1b[1;5A");
        assert_eq!(bytes(BarKey::Up, Mods::CTRL, true), b"\x1b[1;5A");
        assert_eq!(bytes(BarKey::Down, Mods::SHIFT, false), b"\x1b[1;2B");
        assert_eq!(bytes(BarKey::Left, Mods::ALT, false), b"\x1b[1;3D");
    }

    #[test]
    fn modified_function_keys() {
        assert_eq!(bytes(BarKey::F(5), Mods::CTRL, false), b"\x1b[15;5~");
        assert_eq!(bytes(BarKey::Delete, Mods::SHIFT, false), b"\x1b[3;2~");
        assert_eq!(bytes(BarKey::Home, Mods::ALT, false), b"\x1b[1;3H");
    }

    #[test]
    fn symbols() {
        let n = Mods::empty();
        assert_eq!(bytes(BarKey::Symbol('|'), n, false), b"|");
        assert_eq!(bytes(BarKey::Symbol('~'), n, false), b"~");
        assert_eq!(bytes(BarKey::Symbol('/'), n, false), b"/");
        assert_eq!(bytes(BarKey::Symbol('-'), n, false), b"-");
        // Alt sends ESC first.
        assert_eq!(bytes(BarKey::Symbol('/'), Mods::ALT, false), b"\x1b/");
        // Shift does not change a symbol that the bar sends as it is.
        assert_eq!(bytes(BarKey::Symbol('-'), Mods::SHIFT, false), b"-");
    }

    #[test]
    fn every_bar_key_has_input_except_modifiers_and_fn() {
        for key in ROW_1.iter().chain(ROW_2.iter()) {
            let has = bar_key_input(*key, Mods::empty()).is_some();
            let special = matches!(
                key,
                BarKey::Ctrl | BarKey::Alt | BarKey::Shift | BarKey::Fn
            );
            assert_eq!(has, !special, "{key:?}");
        }
    }

    #[test]
    fn typed_text_with_sticky_modifiers() {
        let mut model = TerminalModel::new(80, 24).unwrap();
        let mut enc = |t: &str, m: Mods| match text_key_input(t, m) {
            Some(i) => model.encode_key(&i).unwrap(),
            None => t.as_bytes().to_vec(),
        };
        assert_eq!(enc("c", Mods::CTRL), b"\x03");
        assert_eq!(enc("w", Mods::CTRL), b"\x17");
        assert_eq!(enc("b", Mods::ALT), b"\x1bb");
        assert_eq!(enc("a", Mods::SHIFT), b"A");
        // Text with more than one character, or no key, is sent as it is.
        assert_eq!(enc("日本", Mods::CTRL), "日本".as_bytes());
        assert_eq!(enc("é", Mods::CTRL), "é".as_bytes());
    }

    #[test]
    fn a_tap_sets_a_modifier_for_one_key() {
        let mut bar = KeyBar::default();
        bar.tap_modifier(Modifier::Ctrl, 1000);
        assert_eq!(bar.sticky(Modifier::Ctrl), Sticky::Once);
        assert!(bar.any());
        assert_eq!(bar.mods(), Mods::CTRL);
        assert_eq!(bar.take(), Mods::CTRL);
        assert_eq!(bar.sticky(Modifier::Ctrl), Sticky::Off);
        assert_eq!(bar.take(), Mods::empty());
    }

    #[test]
    fn a_double_tap_locks_and_a_tap_unlocks() {
        let mut bar = KeyBar::default();
        bar.tap_modifier(Modifier::Alt, 1000);
        bar.tap_modifier(Modifier::Alt, 1000 + DOUBLE_TAP_MS);
        assert_eq!(bar.sticky(Modifier::Alt), Sticky::Locked);
        assert_eq!(bar.take(), Mods::ALT);
        assert_eq!(bar.take(), Mods::ALT);
        bar.tap_modifier(Modifier::Alt, 9000);
        assert_eq!(bar.sticky(Modifier::Alt), Sticky::Off);
    }

    #[test]
    fn a_slow_second_tap_clears() {
        let mut bar = KeyBar::default();
        bar.tap_modifier(Modifier::Shift, 1000);
        bar.tap_modifier(Modifier::Shift, 1000 + DOUBLE_TAP_MS + 1);
        assert_eq!(bar.sticky(Modifier::Shift), Sticky::Off);
    }

    #[test]
    fn modifiers_combine_and_fn_keeps_them() {
        let mut bar = KeyBar::default();
        bar.tap_modifier(Modifier::Ctrl, 0);
        bar.tap_modifier(Modifier::Shift, 10);
        bar.toggle_fn();
        assert!(bar.fn_open());
        assert_eq!(bar.mods(), Mods::CTRL | Mods::SHIFT);
        bar.toggle_fn();
        assert!(!bar.fn_open());
        assert_eq!(bar.take(), Mods::CTRL | Mods::SHIFT);
    }
}
