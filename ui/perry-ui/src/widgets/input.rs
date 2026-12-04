//! A text input for prompts, dialogs and forms. It follows the `input.rs` example in the Zed
//! repository. It has soft wrap, wheel and cursor scroll, selection, clipboard and IME hooks.
//! It has a multi-line mode (Shift+Enter adds a line) and a single-line mode.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    Action, App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding,
    KeyBindingContextPredicate, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Point, SharedString, Style, TextAlign, TextRun,
    UTF16Selection, UnderlineStyle, Window, WrappedLine, actions, div, fill, point, prelude::*, px,
    relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

actions!(
    perry_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        Newline,
        Submit,
        SubmitAlt,
        CaptureUp,
        CaptureDown,
        CaptureTab,
        CaptureEscape,
        CaptureEnter,
    ]
);

pub fn bind_keys(cx: &mut App) {
    // `load` resolves `secondary-` with the host OS: Cmd on macOS, Ctrl elsewhere.
    let context = Rc::new(KeyBindingContextPredicate::parse("PerryInput").unwrap());
    let bindings: Vec<(&str, Box<dyn Action>)> = vec![
        ("backspace", Box::new(Backspace)),
        ("delete", Box::new(Delete)),
        ("left", Box::new(Left)),
        ("right", Box::new(Right)),
        ("up", Box::new(Up)),
        ("down", Box::new(Down)),
        ("shift-left", Box::new(SelectLeft)),
        ("shift-right", Box::new(SelectRight)),
        ("secondary-a", Box::new(SelectAll)),
        ("secondary-c", Box::new(Copy)),
        ("secondary-x", Box::new(Cut)),
        ("home", Box::new(Home)),
        ("end", Box::new(End)),
        ("shift-enter", Box::new(Newline)),
        ("enter", Box::new(Submit)),
    ];
    let bindings: Vec<KeyBinding> = bindings
        .into_iter()
        .map(|(keys, action)| {
            KeyBinding::load(keys, action, Some(context.clone()), false, None, cx).unwrap()
        })
        .collect();
    cx.bind_keys(bindings);
    // Alt+Enter always gives a `Nav` event. The prompt box uses it to steer.
    let alt = KeyBinding::load(
        "alt-enter",
        Box::new(SubmitAlt),
        Some(context.clone()),
        false,
        None,
        cx,
    )
    .unwrap();
    // These keys work only while the owner asks for them (`set_capture`). They come after the
    // keys above, so they win for the same key.
    let capture = Rc::new(KeyBindingContextPredicate::parse("PerryCapture").unwrap());
    let capture_keys: Vec<(&str, Box<dyn Action>)> = vec![
        ("up", Box::new(CaptureUp)),
        ("down", Box::new(CaptureDown)),
        ("tab", Box::new(CaptureTab)),
        ("escape", Box::new(CaptureEscape)),
        ("enter", Box::new(CaptureEnter)),
    ];
    let mut more = vec![alt];
    more.extend(capture_keys.into_iter().map(|(keys, action)| {
        KeyBinding::load(keys, action, Some(capture.clone()), false, None, cx).unwrap()
    }));
    cx.bind_keys(more);
    // The browser delivers paste as a DOM event. GPUI calls `EntityInputHandler::paste`
    // for it. A key binding for paste would hide that event, because the web
    // clipboard cannot be read in a synchronous call.
    #[cfg(not(target_family = "wasm"))]
    cx.bind_keys([KeyBinding::load(
        "secondary-v",
        Box::new(Paste),
        Some(context),
        false,
        None,
        cx,
    )
    .unwrap()]);
}

/// The user pressed Enter. The input keeps its text. The owner calls [`TextInput::set_text`] when
/// it has used the text.
pub struct Submitted(pub String);

/// The text changed.
pub struct Changed;

/// The user pasted images (a clipboard item with image entries). The input does not keep them:
/// the owner decides. The text of the same item goes into the input.
pub struct PastedImages(pub Vec<std::sync::Arc<gpui::Image>>);

/// The user pasted or dropped files (a clipboard item with file paths). On the desktop these are
/// real paths. On the web they are file names, and the host has the bytes
/// (`Host::take_dropped_files`).
pub struct PastedFiles(pub Vec<std::path::PathBuf>);

/// A key that the owner of the input asked for with [`TextInput::set_capture`], or Alt+Enter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavKey {
    Up,
    Down,
    Tab,
    Escape,
    Enter,
    /// Alt+Enter. The input always sends it.
    AltEnter,
    /// Shift+Enter in a single-line input with `capture` set (the find bar steps back).
    ShiftEnter,
}

/// The user pressed a key of [`NavKey`]. The input did nothing with the key.
pub struct Nav(pub NavKey);

pub struct TextInput {
    pub(crate) focus_handle: FocusHandle,
    pub content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    layout: Option<Layout>,
    scroll_y: Pixels,
    is_selecting: bool,
    multiline: bool,
    /// Enter adds a line (a text editor). Without it, Enter sends `Submitted`.
    enter_newline: bool,
    rows: usize,
    /// Grow with the text up to this height. The `rows` give the least height.
    grow_max: Option<Pixels>,
    /// The text height of the last paint (used when `grow_max` is set).
    content_height: Pixels,
    /// No background and no border: a card around the input draws them.
    chromeless: bool,
    /// Draw `*` for each byte of the text (a line break stays a line break). Copy and cut do
    /// nothing.
    masked: bool,
    /// The owner wants Up, Down, Tab, Escape and Enter as `Nav` events (a menu is open).
    capture: bool,
    /// Show an "x" at the right when the field has text. A click clears the text.
    clearable: bool,
}

struct Layout {
    /// Each logical line: its byte start in the content and its shaped text.
    lines: Vec<(usize, WrappedLine)>,
    line_height: Pixels,
    bounds: Bounds<Pixels>,
    text: SharedString,
}

impl Layout {
    fn position_for_index(&self, index: usize) -> Point<Pixels> {
        let mut y = Pixels::ZERO;
        for (start, line) in &self.lines {
            let end = start + line.len();
            if index <= end {
                let p = line
                    .position_for_index(index - start, self.line_height)
                    .unwrap_or_default();
                return point(p.x, y + p.y);
            }
            y += line.size(self.line_height).height;
        }
        point(Pixels::ZERO, y)
    }

    fn index_for_position(&self, pos: Point<Pixels>) -> usize {
        let mut y = Pixels::ZERO;
        for (start, line) in &self.lines {
            let h = line.size(self.line_height).height;
            if pos.y < y + h {
                let local = point(pos.x, pos.y - y);
                let i = match line.closest_index_for_position(local, self.line_height) {
                    Ok(i) | Err(i) => i,
                };
                return start + i;
            }
            y += h;
        }
        self.text.len()
    }

    /// One rectangle for each visual row that the byte range touches.
    /// The rectangles are relative to the top-left of the text area (no scroll).
    fn row_rects(&self, range: Range<usize>) -> Vec<Bounds<Pixels>> {
        let a = self.position_for_index(range.start);
        let b = self.position_for_index(range.end);
        let rows = ((b.y - a.y) / self.line_height).round() as i32;
        let width = self.bounds.size.width;
        (0..=rows)
            .map(|r| {
                let y = a.y + self.line_height * r as f32;
                let x0 = if r == 0 { a.x } else { Pixels::ZERO };
                let x1 = if r == rows { b.x } else { width };
                Bounds::new(point(x0, y), size((x1 - x0).max(px(1.)), self.line_height))
            })
            .collect()
    }

    fn total_height(&self) -> Pixels {
        self.lines
            .iter()
            .map(|(_, l)| l.size(self.line_height).height)
            .fold(Pixels::ZERO, |a, b| a + b)
    }
}

impl EventEmitter<Submitted> for TextInput {}
impl EventEmitter<Changed> for TextInput {}
impl EventEmitter<PastedImages> for TextInput {}
impl EventEmitter<PastedFiles> for TextInput {}
impl EventEmitter<Nav> for TextInput {}

impl TextInput {
    /// A multi-line input with `rows` visible rows.
    pub fn multiline(placeholder: &str, rows: usize, cx: &mut Context<Self>) -> Self {
        Self::build(placeholder, true, rows.max(1), cx)
    }

    /// Let the input grow with its text up to `max` pixels (then it scrolls). With
    /// `chromeless`, the input has no border and no background.
    pub fn with_growth(mut self, max: f32, chromeless: bool) -> Self {
        self.grow_max = Some(px(max));
        self.chromeless = chromeless;
        self
    }

    /// A multi-line text editor. Enter adds a line. It never sends `Submitted`.
    pub fn editor(placeholder: &str, rows: usize, cx: &mut Context<Self>) -> Self {
        let mut input = Self::build(placeholder, true, rows.max(1), cx);
        input.enter_newline = true;
        input
    }

    /// A single-line input.
    pub fn single_line(placeholder: &str, cx: &mut Context<Self>) -> Self {
        Self::build(placeholder, false, 1, cx)
    }

    fn build(placeholder: &str, multiline: bool, rows: usize, cx: &mut Context<Self>) -> Self {
        Self {
            multiline,
            enter_newline: false,
            rows,
            // A tab stop, so Tab reaches the field in a dialog (the order is the order on screen).
            focus_handle: cx.focus_handle().tab_stop(true),
            content: "".into(),
            placeholder: placeholder.to_string().into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            layout: None,
            scroll_y: Pixels::ZERO,
            grow_max: None,
            content_height: Pixels::ZERO,
            chromeless: false,
            masked: false,
            capture: false,
            clearable: false,
            is_selecting: false,
        }
    }

    /// Show an "x" at the right when the field has text (a search field). A click on it clears
    /// the text and keeps the focus. Use it for single-line inputs.
    pub fn clearable(mut self) -> Self {
        self.clearable = true;
        self
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// Clear the text and keep the focus in the input.
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.content.is_empty() {
            return;
        }
        self.set_text("", window, cx);
        window.focus(&self.focus_handle, cx);
    }

    /// `true` if the "x" shows now.
    pub fn shows_clear(&self) -> bool {
        self.clearable && !self.content.is_empty()
    }

    /// While `capture` is set, the keys Up, Down, Tab, Escape and Enter give a [`Nav`] event and
    /// do nothing else. A menu above the input uses this.
    pub fn set_capture(&mut self, capture: bool, cx: &mut Context<Self>) {
        if self.capture != capture {
            self.capture = capture;
            cx.notify();
        }
    }

    /// Hide the text (a secret). The input draws one `*` for each byte, so the cursor and the
    /// selection keep their byte positions. This works for a multi-line input too. Copy and cut are off while the text is hidden.
    pub fn set_masked(&mut self, masked: bool, cx: &mut Context<Self>) {
        if self.masked != masked {
            self.masked = masked;
            cx.notify();
        }
    }

    pub fn is_masked(&self) -> bool {
        self.masked
    }

    /// `true` if the text of a layout is the text that the input holds now. A hidden input keeps
    /// the masked text in its layout (no copy of the secret), so it compares with that.
    fn layout_is_current(&self, layout_text: &str) -> bool {
        if self.masked && !self.content.is_empty() {
            layout_text == self.display_text()
        } else {
            layout_text == self.content.as_ref()
        }
    }

    /// The text as the input draws it.
    pub fn display_text(&self) -> String {
        if self.masked {
            // One `*` for each byte keeps the byte positions of the cursor and the selection.
            // A line break stays, so a pasted private key keeps its lines.
            self.content
                .bytes()
                .map(|b| if b == b'\n' { '\n' } else { '*' })
                .collect()
        } else {
            self.content.to_string()
        }
    }

    /// Drop the text at once, with no window (a secret that must not stay). The cursor goes to
    /// the start and the layout is dropped.
    pub fn wipe(&mut self, cx: &mut Context<Self>) {
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.layout = None;
        self.scroll_y = Pixels::ZERO;
        cx.emit(Changed);
        cx.notify();
    }

    /// Replace the text. The cursor goes to the end.
    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.content = text.to_owned().into();
        self.selected_range = text.len()..text.len();
        self.selection_reversed = false;
        self.marked_range = None;
        self.layout = None;
        self.scroll_y = Pixels::ZERO;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    fn on_scroll(
        &mut self,
        event: &gpui::ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let max = (layout.total_height() - layout.bounds.size.height).max(Pixels::ZERO);
        if max == Pixels::ZERO {
            return;
        }
        let delta = event.delta.pixel_delta(layout.line_height);
        self.scroll_y = (self.scroll_y - delta.y).clamp(Pixels::ZERO, max);
        window.refresh();
        cx.stop_propagation();
        cx.notify();
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }

    fn vertical(&mut self, dir: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let p = layout.position_for_index(self.cursor_offset());
        let target = point(p.x, p.y + layout.line_height * (dir + 0.5));
        let idx = layout.index_for_position(target);
        self.move_to(idx, window, cx);
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        // A single-line input has no line to move to. The parent can use the key.
        if !self.multiline {
            cx.propagate();
            return;
        }
        self.vertical(-1.0, window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        self.vertical(1.0, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let c = self.cursor_offset();
        let start = self.content[..c].rfind('\n').map_or(0, |i| i + 1);
        self.move_to(start, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let c = self.cursor_offset();
        let end = self.content[c..]
            .find('\n')
            .map_or(self.content.len(), |i| c + i);
        self.move_to(end, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                return;
            }
            self.select_to(prev, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                return;
            }
            self.select_to(next, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        } else if self.capture && self.marked_range.is_none() {
            cx.emit(Nav(NavKey::ShiftEnter));
        }
    }

    fn submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        // While an IME composition is active, Enter belongs to the IME.
        if self.marked_range.is_some() {
            return;
        }
        if self.enter_newline {
            self.replace_text_in_range(None, "\n", window, cx);
            return;
        }
        let text = self.content.to_string();
        if text.trim().is_empty() {
            return;
        }
        cx.emit(Submitted(text));
    }

    fn submit_alt(&mut self, _: &SubmitAlt, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_none() {
            cx.emit(Nav(NavKey::AltEnter));
        }
    }

    fn capture_up(&mut self, _: &CaptureUp, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Nav(NavKey::Up));
    }

    fn capture_down(&mut self, _: &CaptureDown, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Nav(NavKey::Down));
    }

    fn capture_tab(&mut self, _: &CaptureTab, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Nav(NavKey::Tab));
    }

    fn capture_escape(&mut self, _: &CaptureEscape, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Nav(NavKey::Escape));
    }

    fn capture_enter(&mut self, _: &CaptureEnter, _: &mut Window, cx: &mut Context<Self>) {
        // While an IME composition is active, Enter belongs to the IME.
        if self.marked_range.is_none() {
            cx.emit(Nav(NavKey::Enter));
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        window.request_virtual_keyboard();
        let idx = self.index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.select_to(idx, window, cx);
        } else {
            self.move_to(idx, window, cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _w: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            let idx = self.index_for_mouse_position(event.position);
            self.select_to(idx, window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard() {
            self.paste_item(item, window, cx);
        }
    }

    /// Paste a clipboard item: the text goes into the input and the images go to the owner.
    pub fn paste_item(
        &mut self,
        item: gpui::ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let images: Vec<_> = item
            .entries()
            .iter()
            .filter_map(|e| match e {
                gpui::ClipboardEntry::Image(image) => Some(std::sync::Arc::new(image.clone())),
                _ => None,
            })
            .collect();
        let paths: Vec<std::path::PathBuf> = item
            .entries()
            .iter()
            .filter_map(|e| match e {
                gpui::ClipboardEntry::ExternalPaths(p) => Some(p.paths().to_vec()),
                _ => None,
            })
            .flatten()
            .collect();
        // `ClipboardItem::text` falls back to the file paths when the item has no string. That
        // would type the names of dropped files into the field, so take only the string entries.
        let text: String = item
            .entries()
            .iter()
            .filter_map(|e| match e {
                gpui::ClipboardEntry::String(s) => Some(s.text().as_str()),
                _ => None,
            })
            .collect();
        if !text.is_empty() {
            self.replace_text_in_range(None, &text, window, cx);
        }
        if !images.is_empty() {
            cx.emit(PastedImages(images));
        }
        if !paths.is_empty() {
            cx.emit(PastedFiles(paths));
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    /// A single-line input turns line breaks into spaces.
    fn fit(&self, text: &str) -> String {
        if self.multiline {
            text.to_owned()
        } else {
            text.replace(['\r', '\n'], " ")
        }
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        let Some(layout) = self.layout.as_ref() else {
            return 0;
        };
        if self.content.is_empty() {
            return 0;
        }
        let local = point(
            position.x - layout.bounds.left(),
            position.y - layout.bounds.top() + self.scroll_y,
        );
        layout.index_for_position(local.max(&Point::default()))
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

impl EntityInputHandler for TextInput {
    fn paste(&mut self, item: gpui::ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        self.paste_item(item, window, cx);
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        if self.masked {
            // The platform text services (IME, accessibility) get the hidden text.
            return Some(self.display_text()[range].to_string());
        }
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let new_text = &self.fit(new_text);
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.marked_range =
            (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        if !self.layout_is_current(&layout.text) {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        // One rectangle: the first row of the range. Use `selection_bounds_for_range` for all rows.
        let origin = bounds.origin - point(Pixels::ZERO, self.scroll_y);
        let first = layout.row_rects(range).into_iter().next()?;
        Some(Bounds::new(origin + first.origin, first.size))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        let Some(layout) = self.layout.as_ref() else {
            return Vec::new();
        };
        if !self.layout_is_current(&layout.text) {
            return Vec::new();
        }
        let range = self.range_from_utf16(&range_utf16);
        let origin = bounds.origin - point(Pixels::ZERO, self.scroll_y);
        layout
            .row_rects(range)
            .into_iter()
            .map(|r| Bounds::new(origin + r.origin, r.size))
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        if !self.layout_is_current(&layout.text) {
            return None;
        }
        let local = layout.bounds.localize(&point)?;
        let idx = layout.index_for_position(point_add_y(local, self.scroll_y));
        Some(self.offset_to_utf16(idx))
    }
}

fn point_add_y(p: Point<Pixels>, y: Pixels) -> Point<Pixels> {
    point(p.x, p.y + y)
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Vec<(usize, WrappedLine)>,
    line_height: Pixels,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
    text: SharedString,
    scroll_y: Pixels,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let input_masked = input.masked;
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let style = window.text_style();
        let line_height = window.line_height();

        let theme = crate::theme::theme(cx).clone();
        let (display_text, text_color) = if content.is_empty() {
            (input.placeholder.clone(), {
                let mut c: gpui::Hsla = crate::theme::theme(cx).muted.into();
                c.a *= 0.8;
                c
            })
        } else {
            let shown: SharedString = if input.masked {
                input.display_text().into()
            } else {
                content.clone()
            };
            (shown, style.color)
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs: Vec<TextRun> = if let Some(m) = input.marked_range.as_ref() {
            vec![
                TextRun {
                    len: m.start,
                    ..run.clone()
                },
                TextRun {
                    len: m.end - m.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: display_text.len() - m.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect()
        } else {
            vec![run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let shaped = window
            .text_system()
            .shape_text(
                display_text.clone(),
                font_size,
                &runs,
                Some(bounds.size.width),
                None,
            )
            .unwrap_or_default();
        let mut lines = Vec::new();
        let mut start = 0;
        for l in shaped {
            let len = l.len();
            lines.push((start, l));
            start += len + 1; // one byte for the '\n'
        }
        let mut layout = Layout {
            lines,
            line_height,
            bounds,
            text: display_text,
        };

        // Keep the cursor line in view.
        let mut scroll_y = input.scroll_y;
        let cursor_pos = layout.position_for_index(cursor.min(layout.text.len()));
        if cursor_pos.y < scroll_y {
            scroll_y = cursor_pos.y;
        } else if cursor_pos.y + line_height > scroll_y + bounds.size.height {
            scroll_y = cursor_pos.y + line_height - bounds.size.height;
        }
        let max_scroll = (layout.total_height() - bounds.size.height).max(Pixels::ZERO);
        scroll_y = scroll_y.clamp(Pixels::ZERO, max_scroll);

        let origin = bounds.origin - point(Pixels::ZERO, scroll_y);
        let mut selections = Vec::new();
        let mut cursor_quad = None;
        if !content.is_empty() {
            if selected_range.is_empty() {
                cursor_quad = Some(fill(
                    Bounds::new(origin + cursor_pos, size(px(2.), line_height)),
                    theme.primary,
                ));
            } else {
                // One quad for each visual row that the selection touches.
                selections = layout
                    .row_rects(selected_range.clone())
                    .into_iter()
                    .map(|r| {
                        fill(
                            Bounds::new(
                                origin + r.origin,
                                size(r.size.width.max(px(2.)), r.size.height),
                            ),
                            theme.selection,
                        )
                    })
                    .collect();
            }
        } else {
            cursor_quad = Some(fill(
                Bounds::new(origin, size(px(2.), line_height)),
                theme.primary,
            ));
        }
        // A hidden input keeps no copy of its text in the frame state: it has the masked text.
        if !(input_masked && !content.is_empty()) {
            layout.text = content;
        }
        let lines = std::mem::take(&mut layout.lines);
        PrepaintState {
            lines,
            line_height,
            cursor: cursor_quad,
            selections,
            text: layout.text,
            scroll_y,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let scroll_y = prepaint.scroll_y;
        let line_height = prepaint.line_height;
        let lines = std::mem::take(&mut prepaint.lines);
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for s in prepaint.selections.drain(..) {
                window.paint_quad(s);
            }
            let mut y = bounds.origin.y - scroll_y;
            for (_, line) in &lines {
                let _ = line.paint(
                    point(bounds.origin.x, y),
                    line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                y += line.size(line_height).height;
            }
            if focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });

        let text = prepaint.text.clone();
        self.input.update(cx, |input, cx| {
            input.scroll_y = scroll_y;
            let layout = Layout {
                lines,
                line_height,
                bounds,
                text,
            };
            if input.grow_max.is_some() {
                let total = layout.total_height();
                if (total - input.content_height).abs() > px(0.5) {
                    input.content_height = total;
                    // The next frame uses the new height.
                    cx.notify();
                }
            }
            input.layout = Some(layout);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = crate::theme::theme(cx).clone();
        let show_clear = self.shows_clear();
        div()
            .relative()
            .key_context(if self.capture {
                "PerryInput PerryCapture"
            } else {
                "PerryInput"
            })
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::submit_alt))
            .on_action(cx.listener(Self::capture_up))
            .on_action(cx.listener(Self::capture_down))
            .on_action(cx.listener(Self::capture_tab))
            .on_action(cx.listener(Self::capture_escape))
            .on_action(cx.listener(Self::capture_enter))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll(cx.listener(Self::on_scroll))
            .h(match self.grow_max {
                Some(max) => (self.content_height + px(18.))
                    .max(px(20. * self.rows as f32 + 18.))
                    .min(max),
                None => px(20. * self.rows as f32 + 18.),
            })
            .w_full()
            .p(px(8.))
            .when(self.clearable, |d| d.pr(px(28.)))
            .when(!self.chromeless, |d| {
                d.bg(theme.bg)
                    .border_1()
                    .border_color(theme.border)
                    .rounded_md()
            })
            .line_height(px(20.))
            .text_size(px(14.))
            .child(TextElement { input: cx.entity() })
            .when(show_clear, |d| {
                d.child(
                    div()
                        .id("input-clear")
                        .debug_selector(|| "input-clear".to_owned())
                        .absolute()
                        .top_0()
                        .right_0()
                        .h_full()
                        .w(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(14.))
                        .text_color(theme.muted)
                        .cursor_pointer()
                        .hover(move |d| d.text_color(theme.text))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.clear(window, cx);
                                cx.stop_propagation();
                            }),
                        )
                        .child("×"),
                )
            })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Move the keyboard focus to an input.
pub fn focus_input(input: &Entity<TextInput>, window: &mut Window, cx: &mut App) {
    let handle = input.read(cx).focus_handle.clone();
    window.focus(&handle, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use gpui::{Modifiers, TestAppContext};

    struct Host {
        input: Entity<TextInput>,
        other: Entity<TextInput>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(self.input.clone())
                .child(self.other.clone())
        }
    }

    #[gpui::test]
    async fn the_clear_button_shows_with_text_clears_it_and_keeps_the_focus(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_global(Theme::light());
            bind_keys(cx);
        });
        let (host, cx) = cx.add_window_view(|_, cx| Host {
            input: cx.new(|cx| TextInput::single_line("Search", cx).clearable()),
            other: cx.new(|cx| TextInput::single_line("Plain", cx)),
        });
        let (input, other) = host.read_with(cx, |h, _| (h.input.clone(), h.other.clone()));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        // No text: no "x".
        assert!(cx.debug_bounds("input-clear").is_none());
        input.update_in(cx, |i, window, cx| i.set_text("abc", window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        // The focus is somewhere else. A click on "x" clears the text and moves the focus here.
        other.update_in(cx, |i, window, cx| {
            window.focus(&i.focus_handle, cx);
        });
        let at = cx.debug_bounds("input-clear").expect("the x").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(input.read_with(cx, |i, _| i.text().to_owned()), "");
        let handle = input.read_with(cx, |i, _| i.focus_handle.clone());
        cx.update(|window, _| assert!(handle.is_focused(window)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("input-clear").is_none());
        // A field that is not clearable never shows it.
        other.update_in(cx, |i, window, cx| i.set_text("x", window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("input-clear").is_none());
    }

    #[gpui::test]
    async fn a_masked_multiline_input_hides_the_text_and_keeps_the_lines(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Theme::light());
            bind_keys(cx);
        });
        let (host, cx) = cx.add_window_view(|_, cx| Host {
            input: cx.new(|cx| TextInput::multiline("Key", 4, cx)),
            other: cx.new(|cx| TextInput::single_line("Plain", cx)),
        });
        let input = host.read_with(cx, |h, _| h.input.clone());
        input.update_in(cx, |i, window, cx| {
            i.set_masked(true, cx);
            i.set_text("ab\ncé", window, cx);
        });
        input.update_in(cx, |i, window, cx| {
            // One `*` for each byte. The line break stays.
            assert_eq!(i.display_text(), "**\n***");
            let mut actual = None;
            let text = EntityInputHandler::text_for_range(i, 0..5, &mut actual, window, cx);
            assert_eq!(text.as_deref(), Some("**\n***"));
            assert!(!text.unwrap().contains(['a', 'b', 'c', 'é']));
            // The content itself is intact for the request.
            assert_eq!(i.text(), "ab\ncé");
        });
    }
}
