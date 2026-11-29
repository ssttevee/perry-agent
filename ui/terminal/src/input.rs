//! Map GPUI key events to libghostty key events.

use crate::model::{KeyAction, KeyInput};
use libghostty_vt::key::{Key, Mods};

/// Map the key name of a GPUI keystroke (for example `"a"`, `"enter"`, `"f5"`) to a key.
pub fn key_from_name(name: &str) -> Option<Key> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.clone().next()) {
        return key_from_char(c);
    }
    Some(match name {
        "enter" => Key::Enter,
        "escape" => Key::Escape,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "space" => Key::Space,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "insert" => Key::Insert,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        _ => return None,
    })
}

fn key_from_char(c: char) -> Option<Key> {
    Some(match c.to_ascii_lowercase() {
        'a' => Key::A,
        'b' => Key::B,
        'c' => Key::C,
        'd' => Key::D,
        'e' => Key::E,
        'f' => Key::F,
        'g' => Key::G,
        'h' => Key::H,
        'i' => Key::I,
        'j' => Key::J,
        'k' => Key::K,
        'l' => Key::L,
        'm' => Key::M,
        'n' => Key::N,
        'o' => Key::O,
        'p' => Key::P,
        'q' => Key::Q,
        'r' => Key::R,
        's' => Key::S,
        't' => Key::T,
        'u' => Key::U,
        'v' => Key::V,
        'w' => Key::W,
        'x' => Key::X,
        'y' => Key::Y,
        'z' => Key::Z,
        '0' => Key::Digit0,
        '1' => Key::Digit1,
        '2' => Key::Digit2,
        '3' => Key::Digit3,
        '4' => Key::Digit4,
        '5' => Key::Digit5,
        '6' => Key::Digit6,
        '7' => Key::Digit7,
        '8' => Key::Digit8,
        '9' => Key::Digit9,
        '`' => Key::Backquote,
        '\\' => Key::Backslash,
        '[' => Key::BracketLeft,
        ']' => Key::BracketRight,
        ',' => Key::Comma,
        '=' => Key::Equal,
        '-' => Key::Minus,
        '.' => Key::Period,
        '\'' => Key::Quote,
        ';' => Key::Semicolon,
        '/' => Key::Slash,
        ' ' => Key::Space,
        _ => return None,
    })
}

/// Map GPUI modifiers to libghostty modifiers.
pub fn mods_from(m: &gpui::Modifiers) -> Mods {
    let mut mods = Mods::empty();
    mods.set(Mods::SHIFT, m.shift);
    mods.set(Mods::ALT, m.alt);
    mods.set(Mods::CTRL, m.control);
    mods.set(Mods::SUPER, m.platform);
    mods
}

/// Make a key input from a GPUI keystroke. It returns `None` for a key that the terminal
/// does not know (a lone modifier key, for example).
pub fn key_input(keystroke: &gpui::Keystroke, action: KeyAction) -> Option<KeyInput> {
    let key = key_from_name(&keystroke.key)?;
    let mods = mods_from(&keystroke.modifiers);
    // A control key or the platform key makes no text. The encoder builds the bytes from
    // the key and the modifiers.
    let text = keystroke
        .key_char
        .clone()
        .filter(|_| !mods.intersects(Mods::CTRL | Mods::SUPER))
        .filter(|t| t.chars().all(|c| !c.is_control()));
    let unshifted = {
        let mut chars = keystroke.key.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => Some(c.to_ascii_lowercase()),
            _ if keystroke.key == "space" => Some(' '),
            _ => None,
        }
    };
    Some(KeyInput {
        key,
        mods,
        action,
        text,
        unshifted,
    })
}
