//! The terminal model: libghostty-vt without a transport and without GPUI.
//!
//! The model owns the terminal, the render state and the key encoder. The handles are `!Send`,
//! so use the model on one thread (the UI thread). The caller feeds bytes with [`TerminalModel::feed`]
//! and reads the screen as a [`Frame`].

use crate::error::Result;
use libghostty_vt::{
    Terminal,
    fmt::{Format, Formatter},
    key,
    mode::Mode,
    mouse, paste,
    point::{Coordinate, Point},
    render::{CellIterator, RenderState, RowIterator},
    screen::CellWide,
    selection::Selection,
    style::Underline,
    terminal::{CursorStyle, ScrollViewport},
};
use std::{cell::RefCell, rc::Rc};

pub use libghostty_vt::color::Rgb;

/// Scrollback limit in rows.
const SCROLLBACK_LINES: usize = 10_000;

/// The kind of an underline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnderlineKind {
    /// No underline.
    None,
    /// One line.
    Single,
    /// Two lines.
    Double,
    /// A wavy line.
    Curly,
    /// A dotted line.
    Dotted,
    /// A dashed line.
    Dashed,
}

/// One cell of the visible grid, with all colors resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    /// The text of the cell. It is empty for an empty cell and for the tail of a wide character.
    pub text: String,
    /// The cell width: 1, or 2 for a wide character. The tail cell of a wide character has 0.
    pub width: u8,
    /// The foreground color. It is already swapped with the background for an inverse cell.
    pub fg: Rgb,
    /// The background color.
    pub bg: Rgb,
    /// True when `bg` is not the default background.
    pub has_bg: bool,
    /// Bold text.
    pub bold: bool,
    /// Italic text.
    pub italic: bool,
    /// Faint text. The view paints it with less contrast.
    pub faint: bool,
    /// The underline kind.
    pub underline: UnderlineKind,
    /// Strikethrough text.
    pub strikethrough: bool,
    /// The cell is part of the selection.
    pub selected: bool,
}

impl Cell {
    /// True when two cells draw with the same text style (so one text run can hold both).
    pub fn same_style(&self, other: &Self) -> bool {
        self.fg == other.fg
            && self.bold == other.bold
            && self.italic == other.italic
            && self.faint == other.faint
            && self.underline == other.underline
            && self.strikethrough == other.strikethrough
    }
}

/// The shape of the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    /// A vertical bar.
    Bar,
    /// A filled block.
    Block,
    /// An underline.
    Underline,
    /// An outline of a block.
    BlockHollow,
}

/// The cursor in the visible grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorInfo {
    /// The column.
    pub col: u16,
    /// The row.
    pub row: u16,
    /// The shape.
    pub shape: CursorShape,
    /// True when the cursor is on the tail of a wide character.
    pub at_wide_tail: bool,
}

/// The scroll position of the viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scroll {
    /// Total rows (scrollback and screen).
    pub total: u64,
    /// The first visible row.
    pub offset: u64,
    /// The number of visible rows.
    pub len: u64,
}

/// A snapshot of the visible screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The number of columns.
    pub cols: u16,
    /// The number of rows.
    pub rows: u16,
    /// The cells, row by row (`rows * cols`).
    pub cells: Vec<Cell>,
    /// The default foreground color.
    pub fg: Rgb,
    /// The default background color.
    pub bg: Rgb,
    /// The cursor color.
    pub cursor_color: Rgb,
    /// The cursor, when it is visible in the viewport.
    pub cursor: Option<CursorInfo>,
    /// The viewport position.
    pub scroll: Scroll,
}

impl Frame {
    /// The cells of one row.
    pub fn row(&self, row: u16) -> &[Cell] {
        let start = usize::from(row) * usize::from(self.cols);
        &self.cells[start..start + usize::from(self.cols)]
    }

    /// The text of one row, without trailing spaces.
    pub fn row_text(&self, row: u16) -> String {
        let mut s = String::new();
        for cell in self.row(row) {
            if cell.width == 0 {
                continue;
            }
            if cell.text.is_empty() {
                s.push(' ');
            } else {
                s.push_str(&cell.text);
            }
        }
        s.truncate(s.trim_end().len());
        s
    }
}

/// A key action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// The key goes down.
    Press,
    /// The key repeats.
    Repeat,
    /// The key goes up.
    Release,
}

/// A key event for [`TerminalModel::encode_key`].
#[derive(Clone, Debug)]
pub struct KeyInput {
    /// The physical or logical key.
    pub key: key::Key,
    /// The modifiers.
    pub mods: key::Mods,
    /// The action.
    pub action: KeyAction,
    /// The text that the key makes (with shift applied), if any.
    pub text: Option<String>,
    /// The codepoint of the key without shift, if any.
    pub unshifted: Option<char>,
}

/// A position in the scrollback: a column and a row of the whole screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScreenPos {
    col: u16,
    row: u32,
}

/// A mouse event for the program (see [`TerminalModel::encode_mouse`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MouseInput {
    pub action: mouse::Action,
    /// The button of a press or release, and of a motion with a button held. `None` for a
    /// motion without a button. The wheel is button `Four` (up) and `Five` (down) as presses.
    pub button: Option<mouse::Button>,
    pub mods: key::Mods,
    /// The position in cells, from the top left of the grid. `1.5` is the middle of the second
    /// cell. The model clamps it into the grid.
    pub col: f32,
    pub row: f32,
    /// A button is held down (also a button other than `button`).
    pub any_button_pressed: bool,
}

type OutputHandler = Box<dyn FnMut(&[u8])>;

/// A terminal without a transport.
pub struct TerminalModel {
    term: Terminal<'static, 'static>,
    render: RenderState<'static>,
    rows_iter: RowIterator<'static>,
    cells_iter: CellIterator<'static>,
    encoder: key::Encoder<'static>,
    mouse_encoder: mouse::Encoder<'static>,
    /// Bytes that the terminal wants to send to the program (`WRITE_PTY`).
    pending_output: Rc<RefCell<Vec<u8>>>,
    handler: Option<OutputHandler>,
    selection: Option<(ScreenPos, ScreenPos)>,
    cols: u16,
    rows: u16,
    cell_px: (u32, u32),
}

impl TerminalModel {
    /// Make a terminal. The size is in cells.
    pub fn new(cols: u16, rows: u16) -> Result<Self> {
        // The random source must exist before the first libghostty-vt call.
        crate::random::ensure()?;
        let cols = cols.max(1);
        let rows = rows.max(1);
        let mut term = Terminal::new(cols, rows)?;
        term.set_scrollback_max_lines(Some(SCROLLBACK_LINES))?;
        let pending_output = Rc::new(RefCell::new(Vec::new()));
        let sink = pending_output.clone();
        term.on_pty_write(move |_term, data| sink.borrow_mut().extend_from_slice(data))?;
        Ok(Self {
            term,
            render: RenderState::new()?,
            rows_iter: RowIterator::new()?,
            cells_iter: CellIterator::new()?,
            encoder: key::Encoder::new()?,
            mouse_encoder: mouse::Encoder::new()?,
            pending_output,
            handler: None,
            selection: None,
            cols,
            rows,
            cell_px: (0, 0),
        })
    }

    /// Set the default colors and the first 16 palette colors. A program can still change them
    /// with its own escape sequences. Cells that use a default or a palette color follow the
    /// change at the next [`TerminalModel::frame`].
    pub fn set_palette(&mut self, palette: &crate::Palette) -> Result<()> {
        let mut table = libghostty_vt::color::Palette::default();
        for (i, color) in palette.ansi.iter().enumerate() {
            table.set(libghostty_vt::color::PaletteIndex(i as u8), *color);
        }
        self.term
            .set_default_fg_color(Some(palette.fg))?
            .set_default_bg_color(Some(palette.bg))?
            .set_default_cursor_color(Some(palette.cursor))?
            .set_default_color_palette(Some(table))?;
        Ok(())
    }

    /// Set the function that gets the replies of the terminal (answers to device queries).
    /// The function runs after `feed` or `resize` returns, never inside the terminal. It must
    /// not call the model.
    pub fn set_output_handler(&mut self, handler: impl FnMut(&[u8]) + 'static) {
        self.handler = Some(Box::new(handler));
    }

    /// Take the replies that no handler has taken yet.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut *self.pending_output.borrow_mut())
    }

    fn flush_output(&mut self) {
        if self.handler.is_none() {
            return;
        }
        let data = self.take_output();
        if !data.is_empty()
            && let Some(handler) = self.handler.as_mut()
        {
            handler(&data);
        }
    }

    /// Feed output bytes of the program. This clears the selection.
    pub fn feed(&mut self, data: &[u8]) {
        self.select_clear();
        self.term.vt_write(data);
        self.flush_output();
    }

    /// Reset the terminal: the modes, the screen and the scrollback.
    pub fn reset(&mut self) {
        self.select_clear();
        self.term.reset();
        self.flush_output();
    }

    /// Change the size in cells. The cell size in pixels is for size reports and images.
    pub fn resize(&mut self, cols: u16, rows: u16, cell_w_px: u32, cell_h_px: u32) -> Result<()> {
        let cols = cols.max(1);
        let rows = rows.max(1);
        if cols == self.cols && rows == self.rows && (cell_w_px, cell_h_px) == self.cell_px {
            return Ok(());
        }
        self.select_clear();
        self.term.resize(cols, rows, cell_w_px, cell_h_px)?;
        self.cols = cols;
        self.rows = rows;
        self.cell_px = (cell_w_px, cell_h_px);
        self.flush_output();
        Ok(())
    }

    /// The size in pixels, from the cell size of the last `resize`.
    pub fn pixel_size(&self) -> (u32, u32) {
        (
            self.term.width_px().unwrap_or(0),
            self.term.height_px().unwrap_or(0),
        )
    }

    /// The size in cells.
    pub fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    /// Scroll the viewport by `delta` rows. A negative value scrolls up (into the scrollback).
    pub fn scroll_by(&mut self, delta: isize) -> Result<()> {
        if delta != 0 {
            self.term.scroll_viewport(ScrollViewport::Delta(delta))?;
        }
        Ok(())
    }

    /// Scroll to the live screen.
    pub fn scroll_to_bottom(&mut self) -> Result<()> {
        self.term.scroll_viewport(ScrollViewport::Bottom)?;
        Ok(())
    }

    /// Scroll to the top of the scrollback.
    pub fn scroll_to_top(&mut self) -> Result<()> {
        self.term.scroll_viewport(ScrollViewport::Top)?;
        Ok(())
    }

    /// The title that the program set (OSC 0 and 2).
    pub fn title(&self) -> String {
        self.term
            .title()
            .map(|t| String::from_utf8_lossy(t).into_owned())
            .unwrap_or_default()
    }

    /// True when the program asks for bracketed paste.
    pub fn bracketed_paste(&self) -> bool {
        self.term.mode(Mode::BRACKETED_PASTE).unwrap_or(false)
    }

    /// True when the terminal shows the alternate screen (a full-screen program).
    pub fn is_alternate_screen(&self) -> bool {
        matches!(
            self.term.active_screen(),
            Ok(libghostty_vt::screen::Screen::Alternate)
        )
    }

    /// True when the program tracks the mouse. The view then does not scroll the scrollback.
    pub fn is_mouse_tracking(&self) -> bool {
        self.term.is_mouse_tracking().unwrap_or(false)
    }

    /// The mouse tracking mode that the program asked for (`None` when it did not ask).
    pub fn mouse_tracking_mode(&self) -> mouse::TrackingMode {
        if !self.is_mouse_tracking() {
            return mouse::TrackingMode::None;
        }
        if self.term.mode(Mode::ANY_MOUSE).unwrap_or(false) {
            mouse::TrackingMode::Any
        } else if self.term.mode(Mode::BUTTON_MOUSE).unwrap_or(false) {
            mouse::TrackingMode::Button
        } else if self.term.mode(Mode::NORMAL_MOUSE).unwrap_or(false) {
            mouse::TrackingMode::Normal
        } else {
            mouse::TrackingMode::X10
        }
    }

    /// True when a wheel turn on the alternate screen should send arrow keys (the program
    /// does not track the mouse and has set the "alternate scroll" mode 1007).
    pub fn alternate_scroll(&self) -> bool {
        self.is_alternate_screen()
            && !self.is_mouse_tracking()
            && self.term.mode(Mode::ALT_SCROLL).unwrap_or(false)
    }

    /// Encode a mouse event to the bytes for the program. The result is empty when the
    /// program does not track the mouse, or when the encoder drops the event (for example a
    /// motion in the same cell, or a motion without a button in a mode that does not report
    /// it). The format (X10, UTF-8, SGR, URXVT, SGR pixels) follows the modes of the terminal.
    ///
    /// The size of a cell in pixels must be known (see [`TerminalModel::resize`]). Without it
    /// the result is empty.
    pub fn encode_mouse(&mut self, input: &MouseInput) -> Result<Vec<u8>> {
        let (cell_w, cell_h) = self.cell_px;
        if !self.is_mouse_tracking() || cell_w == 0 || cell_h == 0 {
            return Ok(Vec::new());
        }
        let (cols, rows) = (u32::from(self.cols), u32::from(self.rows));
        let (screen_w, screen_h) = (cols * cell_w, rows * cell_h);
        let x = (input.col * cell_w as f32).clamp(0.0, (screen_w - 1) as f32);
        let y = (input.row * cell_h as f32).clamp(0.0, (screen_h - 1) as f32);
        self.mouse_encoder.set_options_from_terminal(&self.term);
        self.mouse_encoder.set_size(mouse::EncoderSize {
            screen_width: screen_w,
            screen_height: screen_h,
            cell_width: cell_w,
            cell_height: cell_h,
            ..Default::default()
        })?;
        self.mouse_encoder
            .set_any_button_pressed(input.any_button_pressed)
            .set_track_last_cell(true);
        let mut event = mouse::Event::new()?;
        event
            .set_action(input.action)
            .set_button(input.button)
            .set_mods(input.mods)
            .set_position(mouse::Position { x, y });
        let mut out = Vec::new();
        self.mouse_encoder.encode_to_vec(&event, &mut out)?;
        Ok(out)
    }

    /// Encode a key event to the bytes for the program. The result depends on the modes
    /// of the terminal (cursor keys, Kitty keyboard protocol and more). It can be empty.
    pub fn encode_key(&mut self, input: &KeyInput) -> Result<Vec<u8>> {
        let mut event = key::Event::new()?;
        event
            .set_action(match input.action {
                KeyAction::Press => key::Action::Press,
                KeyAction::Repeat => key::Action::Repeat,
                KeyAction::Release => key::Action::Release,
            })
            .set_key(input.key)
            .set_mods(input.mods)
            .set_utf8(input.text.clone());
        if input.text.is_some() && input.mods.contains(key::Mods::SHIFT) {
            // The shift key made the text, so the encoder must not apply it again.
            event.set_consumed_mods(key::Mods::SHIFT);
        }
        if let Some(c) = input.unshifted {
            event.set_unshifted_codepoint(c);
        }
        self.encoder.set_options_from_terminal(&self.term);
        // Alt (Option on macOS) sends ESC first, as users of a shell expect.
        self.encoder
            .set_alt_esc_prefix(true)
            .set_macos_option_as_alt(key::OptionAsAlt::True);
        let mut out = Vec::new();
        self.encoder.encode_to_vec(&event, &mut out)?;
        Ok(out)
    }

    /// Encode pasted text. It uses bracketed paste when the program asked for it.
    pub fn encode_paste(&self, text: &str) -> Result<Vec<u8>> {
        let data = text.as_bytes().to_vec();
        let bracketed = self.bracketed_paste();
        let mut buf = vec![0u8; data.len() + 32];
        loop {
            match paste::encode(&mut data.clone(), bracketed, &mut buf) {
                Ok(n) => {
                    buf.truncate(n);
                    return Ok(buf);
                }
                Err(libghostty_vt::Error::OutOfSpace { required }) => buf.resize(required, 0),
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// The cursor cell in the viewport, if it is visible.
    pub fn cursor_cell(&self) -> Option<(u16, u16)> {
        let (x, y) = (self.term.cursor_x().ok()?, self.term.cursor_y().ok()?);
        Some((x, y))
    }

    /// The scroll position.
    pub fn scroll(&self) -> Scroll {
        self.term
            .scrollbar()
            .map(|s| Scroll {
                total: s.total,
                offset: s.offset,
                len: s.len,
            })
            .unwrap_or_default()
    }

    fn screen_pos(&self, col: u16, row: u16) -> ScreenPos {
        ScreenPos {
            col: col.min(self.cols - 1),
            row: (self.scroll().offset as u32).saturating_add(u32::from(row.min(self.rows - 1))),
        }
    }

    /// Start a selection at a cell of the viewport.
    pub fn select_start(&mut self, col: u16, row: u16) {
        let p = self.screen_pos(col, row);
        self.selection = Some((p, p));
        self.apply_selection();
    }

    /// Move the end of the selection to a cell of the viewport.
    pub fn select_update(&mut self, col: u16, row: u16) {
        let end = self.screen_pos(col, row);
        if let Some((start, _)) = self.selection {
            self.selection = Some((start, end));
            self.apply_selection();
        }
    }

    /// Select a whole row of the viewport.
    pub fn select_row(&mut self, row: u16) {
        let a = self.screen_pos(0, row);
        let b = self.screen_pos(self.cols - 1, row);
        self.selection = Some((a, b));
        self.apply_selection();
    }

    /// Clear the selection.
    pub fn select_clear(&mut self) {
        self.selection = None;
        self.apply_selection();
    }

    /// True when the selection has more than one cell or any cell.
    pub fn has_selection(&self) -> bool {
        self.selection.is_some_and(|(a, b)| a != b)
    }

    fn grid_ref(&self, p: ScreenPos) -> Option<libghostty_vt::grid_ref::GridRef<'_>> {
        self.term
            .grid_ref(Point::Screen(Coordinate { x: p.col, y: p.row }))
            .ok()
    }

    fn make_selection(&self) -> Option<Selection<'_>> {
        let (a, b) = self.selection?;
        Some(Selection::new(
            &self.term,
            self.grid_ref(a)?,
            self.grid_ref(b)?,
            false,
        ))
    }

    fn apply_selection(&self) {
        let sel = if self.has_selection() {
            self.make_selection()
        } else {
            None
        };
        if let Err(e) = self.term.set_selection(sel) {
            tracing::warn!("cannot set the selection: {e}");
        }
    }

    /// The text of the selection, or `None` when nothing is selected.
    pub fn selection_text(&self) -> Result<Option<String>> {
        if !self.has_selection() {
            return Ok(None);
        }
        let Some(sel) = self.make_selection() else {
            return Ok(None);
        };
        let mut formatter = Formatter::new(&self.term)?;
        formatter
            .set_format(Format::Plain)?
            .set_trim(true)?
            .set_selection(Some(sel))?;
        let bytes = formatter.format_alloc(None)?;
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// The text of the whole screen (the active area and the scrollback), without styles.
    pub fn screen_text(&self) -> Result<String> {
        let mut formatter = Formatter::new(&self.term)?;
        formatter.set_format(Format::Plain)?.set_trim(true)?;
        let bytes = formatter.format_alloc(None)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Read the visible screen into a [`Frame`].
    pub fn frame(&mut self) -> Result<Frame> {
        let snapshot = self.render.update(&self.term)?;
        let colors = snapshot.colors()?;
        let cols = snapshot.cols()?;
        let rows = snapshot.rows()?;
        let cursor = snapshot.cursor()?;
        let mut cells = Vec::with_capacity(usize::from(cols) * usize::from(rows));
        {
            let mut row_it = self.rows_iter.update(&snapshot)?;
            while let Some(row) = row_it.next() {
                let selection = row.selection()?;
                let mut cell_it = self.cells_iter.update(row)?;
                let mut x: u16 = 0;
                while let Some(cell) = cell_it.next() {
                    let raw = cell.raw_cell()?;
                    let wide = raw.wide()?;
                    let style = cell.style()?;
                    let graphemes = cell.graphemes()?;
                    let text: String = graphemes.into_iter().collect();
                    let mut fg = cell.fg_color()?.unwrap_or(colors.foreground);
                    let cell_bg = cell.bg_color()?;
                    let mut bg = cell_bg.unwrap_or(colors.background);
                    let mut has_bg = cell_bg.is_some();
                    if style.inverse {
                        std::mem::swap(&mut fg, &mut bg);
                        has_bg = true;
                    }
                    let (text, width) = match wide {
                        CellWide::Narrow => (text, 1),
                        CellWide::Wide => (text, 2),
                        CellWide::SpacerTail | CellWide::SpacerHead => (String::new(), 0),
                    };
                    let text = if style.invisible { String::new() } else { text };
                    let selected = selection.is_some_and(|s| x >= s.start_x && x <= s.end_x);
                    cells.push(Cell {
                        text,
                        width,
                        fg,
                        bg,
                        has_bg,
                        bold: style.bold,
                        italic: style.italic,
                        faint: style.faint,
                        underline: match style.underline {
                            Underline::None => UnderlineKind::None,
                            Underline::Single => UnderlineKind::Single,
                            Underline::Double => UnderlineKind::Double,
                            Underline::Curly => UnderlineKind::Curly,
                            Underline::Dotted => UnderlineKind::Dotted,
                            Underline::Dashed => UnderlineKind::Dashed,
                            _ => UnderlineKind::Single,
                        },
                        strikethrough: style.strikethrough,
                        selected,
                    });
                    x += 1;
                }
            }
        }
        snapshot.clean()?;
        let cursor_info = match (cursor.visible, cursor.viewport) {
            (true, Some(v)) => Some(CursorInfo {
                col: v.x,
                row: v.y,
                shape: match cursor.visual_style {
                    CursorStyle::Bar => CursorShape::Bar,
                    CursorStyle::Underline => CursorShape::Underline,
                    CursorStyle::BlockHollow => CursorShape::BlockHollow,
                    _ => CursorShape::Block,
                },
                at_wide_tail: v.at_wide_tail,
            }),
            _ => None,
        };
        Ok(Frame {
            cols,
            rows,
            cells,
            fg: colors.foreground,
            bg: colors.background,
            cursor_color: colors.cursor.unwrap_or(colors.foreground),
            cursor: cursor_info,
            scroll: self.scroll(),
        })
    }
}
