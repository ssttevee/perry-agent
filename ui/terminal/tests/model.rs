//! Tests of the terminal model on the native target.

use perry_terminal::{
    CursorShape, Key, KeyAction, KeyInput, Mods, MouseAction, MouseButton, MouseInput, Rgb,
    TerminalModel, TrackingMode, UnderlineKind,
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

fn mouse_model() -> TerminalModel {
    let mut m = model(80, 24);
    // A cell of 10 x 20 pixels is needed to encode a position.
    m.resize(80, 24, 10, 20).unwrap();
    m
}

fn mouse(action: MouseAction, button: Option<MouseButton>, col: f32, row: f32) -> MouseInput {
    MouseInput {
        action,
        button,
        mods: Mods::empty(),
        col,
        row,
        any_button_pressed: button.is_some() && action != MouseAction::Release,
    }
}

#[test]
fn mouse_is_not_encoded_when_the_program_does_not_ask() {
    let mut m = mouse_model();
    assert_eq!(m.mouse_tracking_mode(), TrackingMode::None);
    let press = mouse(MouseAction::Press, Some(MouseButton::Left), 5.5, 3.5);
    assert!(m.encode_mouse(&press).unwrap().is_empty());
}

#[test]
fn mouse_press_and_release_in_sgr_format() {
    let mut m = mouse_model();
    m.feed(b"\x1b[?1000h\x1b[?1006h");
    assert_eq!(m.mouse_tracking_mode(), TrackingMode::Normal);
    // Cell column 5, row 3 (zero based) is 6;4 in the protocol.
    let press = mouse(MouseAction::Press, Some(MouseButton::Left), 5.5, 3.5);
    assert_eq!(m.encode_mouse(&press).unwrap(), b"\x1b[<0;6;4M");
    let release = mouse(MouseAction::Release, Some(MouseButton::Left), 5.5, 3.5);
    assert_eq!(m.encode_mouse(&release).unwrap(), b"\x1b[<0;6;4m");
    let right = mouse(MouseAction::Press, Some(MouseButton::Right), 0.1, 0.1);
    assert_eq!(m.encode_mouse(&right).unwrap(), b"\x1b[<2;1;1M");
    let middle = mouse(MouseAction::Press, Some(MouseButton::Middle), 79.9, 23.9);
    assert_eq!(m.encode_mouse(&middle).unwrap(), b"\x1b[<1;80;24M");
}

#[test]
fn mouse_modifiers_and_wheel() {
    let mut m = mouse_model();
    m.feed(b"\x1b[?1000h\x1b[?1006h");
    let mut ctrl = mouse(MouseAction::Press, Some(MouseButton::Left), 1.5, 1.5);
    ctrl.mods = Mods::CTRL;
    assert_eq!(m.encode_mouse(&ctrl).unwrap(), b"\x1b[<16;2;2M");
    let mut shift = ctrl;
    shift.mods = Mods::SHIFT;
    assert_eq!(m.encode_mouse(&shift).unwrap(), b"\x1b[<4;2;2M");
    // The wheel is button 4 (up) and 5 (down): 64 and 65 in the protocol.
    let up = mouse(MouseAction::Press, Some(MouseButton::Four), 2.5, 2.5);
    assert_eq!(m.encode_mouse(&up).unwrap(), b"\x1b[<64;3;3M");
    let down = mouse(MouseAction::Press, Some(MouseButton::Five), 2.5, 2.5);
    assert_eq!(m.encode_mouse(&down).unwrap(), b"\x1b[<65;3;3M");
}

#[test]
fn mouse_motion_follows_the_tracking_mode() {
    let mut m = mouse_model();
    // Normal mode (1000): no motion.
    m.feed(b"\x1b[?1000h\x1b[?1006h");
    let drag = mouse(MouseAction::Motion, Some(MouseButton::Left), 4.5, 4.5);
    assert!(m.encode_mouse(&drag).unwrap().is_empty());
    // Button mode (1002): motion with a button, once for each cell.
    m.feed(b"\x1b[?1000l\x1b[?1002h");
    assert_eq!(m.mouse_tracking_mode(), TrackingMode::Button);
    assert_eq!(m.encode_mouse(&drag).unwrap(), b"\x1b[<32;5;5M");
    assert!(
        m.encode_mouse(&drag).unwrap().is_empty(),
        "a motion in the same cell is dropped"
    );
    let next = mouse(MouseAction::Motion, Some(MouseButton::Left), 5.5, 4.5);
    assert_eq!(m.encode_mouse(&next).unwrap(), b"\x1b[<32;6;5M");
    let free = mouse(MouseAction::Motion, None, 6.5, 4.5);
    assert!(
        m.encode_mouse(&free).unwrap().is_empty(),
        "no motion without a button in mode 1002"
    );
    // Any mode (1003): motion without a button too.
    m.feed(b"\x1b[?1002l\x1b[?1003h");
    assert_eq!(m.mouse_tracking_mode(), TrackingMode::Any);
    assert_eq!(m.encode_mouse(&free).unwrap(), b"\x1b[<35;7;5M");
}

#[test]
fn mouse_default_format_and_clamping() {
    let mut m = mouse_model();
    // Without mode 1006 the X10 format is used: ESC [ M, then 32 + button, 33 + col, 33 + row.
    m.feed(b"\x1b[?1000h");
    let press = mouse(MouseAction::Press, Some(MouseButton::Left), 0.5, 0.5);
    assert_eq!(m.encode_mouse(&press).unwrap(), b"\x1b[M !!");
    // A position outside the grid is clamped to the last cell.
    m.feed(b"\x1b[?1006h");
    let out = mouse(MouseAction::Press, Some(MouseButton::Left), 200.0, -5.0);
    assert_eq!(m.encode_mouse(&out).unwrap(), b"\x1b[<0;80;1M");
    // An event is ignored when the cell size is not known.
    let mut fresh = model(80, 24);
    fresh.feed(b"\x1b[?1000h\x1b[?1006h");
    assert!(fresh.encode_mouse(&press).unwrap().is_empty());
}

#[test]
fn alternate_scroll_needs_the_alternate_screen_and_mode_1007() {
    let mut m = mouse_model();
    assert!(!m.alternate_scroll());
    m.feed(b"\x1b[?1049h");
    // Mode 1007 is on by default in Ghostty.
    assert!(m.alternate_scroll());
    m.feed(b"\x1b[?1007l");
    assert!(!m.alternate_scroll(), "mode 1007 is off");
    m.feed(b"\x1b[?1007h");
    assert!(m.alternate_scroll());
    // A program that tracks the mouse gets mouse events, not arrows.
    m.feed(b"\x1b[?1000h");
    assert!(!m.alternate_scroll());
}

#[test]
fn a_prompt_that_fills_the_width_wraps_once_for_the_typed_text() {
    // Bash writes the prompt, then a space and a carriage return, to force the wrap.
    let mut m = model(50, 6);
    let prompt = format!("{}  \r", "r".repeat(49));
    m.feed(prompt.as_bytes());
    m.feed(b"pwd");
    let f = m.frame().unwrap();
    println!(
        "{:?} {:?} {:?}",
        f.row_text(0),
        f.row_text(1),
        f.row_text(2)
    );
    assert_eq!(f.row_text(1), "pwd");
}
