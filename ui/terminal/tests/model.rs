//! Tests of the terminal model on the native target.

use perry_terminal::{
    CursorShape, Key, KeyAction, KeyInput, Mods, Rgb, TerminalModel, UnderlineKind,
};
use std::{cell::RefCell, rc::Rc};

fn model(cols: u16, rows: u16) -> TerminalModel {
    TerminalModel::new(cols, rows).expect("terminal")
}

fn press(key: Key, mods: Mods, text: Option<&str>, unshifted: Option<char>) -> KeyInput {
    KeyInput {
        key,
        mods,
        action: KeyAction::Press,
        text: text.map(str::to_owned),
        unshifted,
    }
}

#[test]
fn feed_text_and_colors() {
    let mut m = model(20, 4);
    m.feed(b"plain \x1b[1;31mred\x1b[0m \x1b[4;38;2;1;2;3mrgb\x1b[0m\r\nline2");
    let f = m.frame().unwrap();
    assert_eq!(f.row_text(0), "plain red rgb");
    assert_eq!(f.row_text(1), "line2");
    let red = &f.row(0)[6];
    assert_eq!(red.text, "r");
    assert!(red.bold);
    assert_ne!(red.fg, f.fg);
    let rgb = &f.row(0)[10];
    assert_eq!(rgb.fg, Rgb { r: 1, g: 2, b: 3 });
    assert_eq!(rgb.underline, UnderlineKind::Single);
    assert!(!f.row(0)[0].bold);
    assert!(f.cursor.is_some());
    assert_eq!(f.cursor.unwrap().shape, CursorShape::Block);
}

#[test]
fn inverse_swaps_colors_and_sets_a_background() {
    let mut m = model(10, 2);
    m.feed(b"a\x1b[7mb\x1b[0m");
    let f = m.frame().unwrap();
    let (a, b) = (&f.row(0)[0], &f.row(0)[1]);
    assert!(!a.has_bg);
    assert!(b.has_bg);
    assert_eq!(b.bg, a.fg);
    assert_eq!(b.fg, a.bg);
}

#[test]
fn wide_characters_take_two_cells() {
    let mut m = model(10, 2);
    m.feed("a\u{4e2d}b".as_bytes());
    let f = m.frame().unwrap();
    let row = f.row(0);
    assert_eq!(
        (row[0].width, row[1].width, row[2].width, row[3].width),
        (1, 2, 0, 1)
    );
    assert_eq!(row[1].text, "\u{4e2d}");
    assert_eq!(f.row_text(0), "a\u{4e2d}b");
}

#[test]
fn resize_changes_the_grid() {
    let mut m = model(10, 3);
    m.feed(b"hello");
    m.resize(20, 5, 8, 16).unwrap();
    assert_eq!(m.size(), (20, 5));
    let f = m.frame().unwrap();
    assert_eq!((f.cols, f.rows), (20, 5));
    assert_eq!(f.cells.len(), 100);
    assert_eq!(f.row_text(0), "hello");
}

#[test]
fn reset_clears_the_screen() {
    let mut m = model(10, 3);
    m.feed(b"hello");
    m.reset();
    assert_eq!(m.frame().unwrap().row_text(0), "");
}

#[test]
fn replies_go_to_the_output_handler() {
    let mut m = model(10, 3);
    let out = Rc::new(RefCell::new(Vec::new()));
    let sink = out.clone();
    m.set_output_handler(move |d| sink.borrow_mut().extend_from_slice(d));
    // Device status report: the terminal answers with the cursor position.
    m.feed(b"ab\x1b[6n");
    assert_eq!(out.borrow().as_slice(), b"\x1b[1;3R");
}

#[test]
fn replies_can_be_taken_without_a_handler() {
    let mut m = model(10, 3);
    m.feed(b"\x1b[5n");
    assert_eq!(m.take_output(), b"\x1b[0n");
    assert!(m.take_output().is_empty());
}

#[test]
fn key_encoding_follows_the_modes() {
    let mut m = model(10, 3);
    let up = press(Key::ArrowUp, Mods::empty(), None, None);
    assert_eq!(m.encode_key(&up).unwrap(), b"\x1b[A");
    // Application cursor keys (DECCKM).
    m.feed(b"\x1b[?1h");
    assert_eq!(m.encode_key(&up).unwrap(), b"\x1bOA");
    assert_eq!(
        m.encode_key(&press(Key::Enter, Mods::empty(), None, None))
            .unwrap(),
        b"\r"
    );
    assert_eq!(
        m.encode_key(&press(Key::C, Mods::CTRL, None, Some('c')))
            .unwrap(),
        b"\x03"
    );
    assert_eq!(
        m.encode_key(&press(Key::A, Mods::empty(), Some("a"), Some('a')))
            .unwrap(),
        b"a"
    );
    assert_eq!(
        m.encode_key(&press(Key::A, Mods::SHIFT, Some("A"), Some('a')))
            .unwrap(),
        b"A"
    );
    assert_eq!(
        m.encode_key(&press(Key::A, Mods::ALT, Some("a"), Some('a')))
            .unwrap(),
        b"\x1ba"
    );
    assert_eq!(
        m.encode_key(&press(
            Key::Unidentified,
            Mods::empty(),
            Some("\u{e9}"),
            None
        ))
        .unwrap(),
        "\u{e9}".as_bytes()
    );
}

#[test]
fn paste_uses_bracketed_paste_when_the_mode_is_on() {
    let mut m = model(10, 3);
    assert_eq!(m.encode_paste("a\nb").unwrap(), b"a\rb");
    m.feed(b"\x1b[?2004h");
    assert!(m.bracketed_paste());
    assert_eq!(m.encode_paste("a\nb").unwrap(), b"\x1b[200~a\nb\x1b[201~");
}

#[test]
fn selection_gives_text() {
    let mut m = model(20, 4);
    m.feed(b"hello world\r\nsecond line");
    assert_eq!(m.selection_text().unwrap(), None);
    m.select_start(0, 0);
    m.select_update(4, 0);
    assert_eq!(m.selection_text().unwrap().as_deref(), Some("hello"));
    let f = m.frame().unwrap();
    assert!(f.row(0)[0].selected && f.row(0)[4].selected);
    assert!(!f.row(0)[5].selected);
    m.select_update(5, 1);
    assert_eq!(
        m.selection_text().unwrap().as_deref(),
        Some("hello world\nsecond")
    );
    m.select_row(1);
    assert_eq!(m.selection_text().unwrap().as_deref(), Some("second line"));
    m.select_clear();
    assert_eq!(m.selection_text().unwrap(), None);
}

#[test]
fn feed_clears_the_selection() {
    let mut m = model(20, 4);
    m.feed(b"hello");
    m.select_start(0, 0);
    m.select_update(3, 0);
    assert!(m.has_selection());
    m.feed(b"!");
    assert!(!m.has_selection());
}

#[test]
fn scrollback_scrolls_and_selects() {
    let mut m = model(10, 3);
    for i in 0..10 {
        m.feed(format!("row{i}\r\n").as_bytes());
    }
    let live = m.frame().unwrap();
    assert!(live.scroll.total > 3);
    assert_eq!(live.scroll.offset + live.scroll.len, live.scroll.total);
    m.scroll_by(-2).unwrap();
    let up = m.frame().unwrap();
    assert_eq!(up.scroll.offset + 2, live.scroll.offset);
    assert_ne!(up.row_text(0), live.row_text(0));
    // A selection in the scrolled viewport maps to screen rows.
    m.select_start(0, 0);
    m.select_update(3, 0);
    assert_eq!(m.selection_text().unwrap(), Some(up.row_text(0)));
    m.scroll_to_bottom().unwrap();
    assert_eq!(m.frame().unwrap().row_text(0), live.row_text(0));
    m.scroll_to_top().unwrap();
    assert_eq!(m.frame().unwrap().scroll.offset, 0);
}

#[test]
fn alternate_screen_and_title() {
    let mut m = model(10, 3);
    assert!(!m.is_alternate_screen());
    m.feed(b"\x1b[?1049h\x1b]2;vim\x07");
    assert!(m.is_alternate_screen());
    assert_eq!(m.title(), "vim");
    m.feed(b"\x1b[?1049l");
    assert!(!m.is_alternate_screen());
}

#[test]
fn keystroke_mapping() {
    let k = gpui::Keystroke::parse("ctrl-c").unwrap();
    let input = perry_terminal::key_input(&k, KeyAction::Press).unwrap();
    assert_eq!(input.key, Key::C);
    assert!(input.mods.contains(Mods::CTRL));
    assert!(input.text.is_none());
    let k = gpui::Keystroke::parse("f5").unwrap();
    assert_eq!(
        perry_terminal::key_input(&k, KeyAction::Press).unwrap().key,
        Key::F5
    );
    assert_eq!(perry_terminal::key_from_name("pageup"), Some(Key::PageUp));
    assert_eq!(perry_terminal::key_from_name("shift"), None);
}

#[test]
fn recorded_vim_session_shows_vim() {
    // The capture of the web demo: text with colors and 60 rows of output, then vim at 80x24.
    let capture = include_bytes!("../demo/capture.bin");
    let mut m = model(80, 24);
    m.feed(capture);
    assert!(m.is_alternate_screen(), "vim uses the alternate screen");
    let f = m.frame().unwrap();
    let screen: Vec<String> = (0..f.rows).map(|r| f.row_text(r)).collect();
    let all = screen.join("\n");
    assert!(
        all.contains("fn count_words"),
        "vim shows the source file:\n{all}"
    );
    assert!(
        all.contains("perry-terminal-demo.rs"),
        "vim shows the status line:\n{all}"
    );
    assert!(f.cursor.is_some());
}

#[test]
fn recorded_text_part_has_scrollback_and_wide_characters() {
    let capture = include_bytes!("../demo/capture.bin");
    let split = capture
        .windows(b"Starting vim".len())
        .position(|w| w == b"Starting vim")
        .unwrap();
    let mut m = model(80, 24);
    m.feed(&capture[..split]);
    let text = m.screen_text().unwrap();
    assert!(text.contains("Perry terminal demo"));
    assert!(text.contains("\u{4e2d}\u{6587}"));
    assert!(text.contains("scrollback line 01"));
    assert!(m.scroll().total > 24);
}

#[test]
fn feed_clears_the_selection_of_the_screen_too() {
    let mut m = model(20, 4);
    m.feed(b"hello");
    m.select_start(0, 0);
    m.select_update(3, 0);
    assert!(m.frame().unwrap().row(0)[0].selected);
    m.feed(b"!");
    assert!(m.frame().unwrap().cells.iter().all(|c| !c.selected));
}

#[test]
fn a_new_cell_size_reaches_the_terminal() {
    let mut m = model(10, 3);
    m.resize(10, 3, 8, 16).unwrap();
    assert_eq!(m.pixel_size(), (80, 48));
    m.resize(10, 3, 9, 18).unwrap();
    assert_eq!(m.pixel_size(), (90, 54));
}
