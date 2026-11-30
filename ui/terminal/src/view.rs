//! The GPUI terminal view. It draws a [`TerminalModel`] and turns input into bytes.
//!
//! The view does not own a transport. It emits [`TerminalEvent`]: the host sends `Input` bytes
//! to the program, and tells the program about `Resize`. The host calls [`TerminalView::feed`]
//! with the output of the program.

use crate::boxdraw;
use crate::{
    input,
    keybar::{self, BarKey, KeyBar, Sticky},
    model::{CursorShape, Frame, KeyAction, MouseInput, Rgb, TerminalModel, UnderlineKind},
    palette::Palette,
    text_input::TextInput,
};
use gpui::{
    Action, App, Bounds, ClipboardItem, Context, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, Hsla,
    InteractiveElement, IntoElement, KeyBinding, KeyBindingContextPredicate, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement, Pixels, Point, Render,
    ScrollEvent, SharedString, Size, StrikethroughStyle, Style, Styled, TextAlign, TextRun,
    UTF16Selection, UnderlineStyle, Window, actions, div, fill, outline, point,
    prelude::FluentBuilder as _, px, relative, size,
};
use libghostty_vt::key::Mods;
use libghostty_vt::mouse::{Action as MAction, Button as MButton};
use std::{ops::Range, rc::Rc};

actions!(perry_terminal, [Copy, Paste]);

/// The key context of the view.
pub const KEY_CONTEXT: &str = "PerryTerminal";

/// Bind the copy and paste keys of the terminal. Call it once at start.
///
/// On macOS the keys are Cmd+C and Cmd+V. Elsewhere they are Ctrl+Shift+C and Ctrl+Shift+V, so
/// that Ctrl+C reaches the program. On the web the browser delivers paste as an event, so the
/// view has no key binding for it there.
pub fn bind_keys(cx: &mut App) {
    let context = Rc::new(KeyBindingContextPredicate::parse(KEY_CONTEXT).unwrap());
    let (copy, paste) = if is_mac() {
        ("cmd-c", "cmd-v")
    } else {
        ("ctrl-shift-c", "ctrl-shift-v")
    };
    let mut bindings: Vec<(&str, Box<dyn Action>)> = vec![(copy, Box::new(Copy))];
    if !cfg!(target_family = "wasm") {
        bindings.push((paste, Box::new(Paste)));
    }
    let bindings: Vec<KeyBinding> = bindings
        .into_iter()
        .filter_map(|(keys, action)| {
            KeyBinding::load(keys, action, Some(context.clone()), false, None, cx).ok()
        })
        .collect();
    cx.bind_keys(bindings);
}

/// True on macOS. A wasm build runs in a browser, so it asks the browser.
fn is_mac() -> bool {
    #[cfg(target_family = "wasm")]
    {
        web_sys::window()
            .and_then(|w| w.navigator().platform().ok())
            .is_some_and(|p| p.starts_with("Mac"))
    }
    #[cfg(not(target_family = "wasm"))]
    {
        cfg!(target_os = "macos")
    }
}

/// The default monospace font of Perry (bundled in `perry-ui`).
pub const DEFAULT_FONT: &str = "Lilex";

/// The bytes of the default font. Register it with `cx.text_system().add_fonts(...)`
/// when the app has not loaded it already.
pub const DEFAULT_FONT_BYTES: &[u8] =
    include_bytes!("../../perry-ui/assets/fonts/Lilex-Regular.ttf");

/// All four faces of the default font: regular, bold, italic and bold italic. Register them
/// with `cx.text_system().add_fonts(...)`, or the view shows bold and italic text in the
/// regular face.
pub const DEFAULT_FONT_FACES: [&[u8]; 4] = [
    DEFAULT_FONT_BYTES,
    include_bytes!("../../perry-ui/assets/fonts/Lilex-Bold.ttf"),
    include_bytes!("../../perry-ui/assets/fonts/Lilex-Italic.ttf"),
    include_bytes!("../../perry-ui/assets/fonts/Lilex-BoldItalic.ttf"),
];

/// An event of the view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalEvent {
    /// Bytes for the program: keys, pastes, and replies of the terminal.
    Input(Vec<u8>),
    /// The size in cells that fits the view changed. In the default mode the model has this
    /// size too: tell the program (`TIOCSWINSZ` or `terminal_resize`). With
    /// [`TerminalView::set_shared_size`] the model keeps the size of the program, and this is
    /// only the fit size of the view.
    Resize {
        /// The columns.
        cols: u16,
        /// The rows.
        rows: u16,
    },
    /// The program set a new title.
    Title(String),
}

/// The cell size and the bounds, as measured at the last paint.
#[derive(Clone, Copy)]
struct Metrics {
    cell: Size<Pixels>,
    bounds: Bounds<Pixels>,
}

/// A terminal view.
pub struct TerminalView {
    model: TerminalModel,
    focus_handle: FocusHandle,
    font_family: SharedString,
    font_size: Pixels,
    metrics: Option<Metrics>,
    selecting: bool,
    /// The buttons whose press went to the program. Their release goes there too, also when
    /// the program stops tracking in between.
    reported: Vec<MouseButton>,
    scroll_remainder: Pixels,
    title: String,
    /// The last size sent in a `Resize` event.
    last_size: (u16, u16),
    /// The model has the size of the program, not the size of the view (design-v6 section
    /// 12.2). The host sets it with `set_grid` and the replay. The view draws the grid at the
    /// top left and clips it.
    shared: bool,
    /// The size in cells that fits the view, as measured at the last paint.
    fit: Option<(u16, u16)>,
    /// The colors. The host changes them with `set_palette`.
    palette: Palette,
    /// The composition of an input method. Its text is shown at the cursor, not sent.
    text: TextInput,
    /// The sticky modifiers and the open row of the extra key bar (WI-069).
    bar: KeyBar,
    /// The host asks for the key bar when the view has the focus (a phone).
    bar_auto: bool,
    /// The user turned the key bar on (the toggle in the tab menu).
    bar_forced: bool,
    /// A soft keyboard covered the page at the last paint (WI-098).
    keyboard_open: bool,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl TerminalView {
    /// Make a view with a terminal of the given size in cells. The real size comes from the
    /// layout at the first paint.
    pub fn new(cols: u16, rows: u16, cx: &mut Context<Self>) -> crate::Result<Self> {
        let mut model = TerminalModel::new(cols, rows)?;
        let palette = Palette::default();
        model.set_palette(&palette)?;
        Ok(Self {
            model,
            focus_handle: cx.focus_handle(),
            font_family: DEFAULT_FONT.into(),
            font_size: px(FONT_SIZE),
            metrics: None,
            selecting: false,
            reported: Vec::new(),
            scroll_remainder: Pixels::ZERO,
            title: String::new(),
            last_size: (cols, rows),
            shared: false,
            fit: None,
            palette,
            text: TextInput::new(),
            bar: KeyBar::default(),
            bar_auto: false,
            bar_forced: false,
            keyboard_open: false,
        })
    }

    /// Set when the key bar shows. `auto` shows it while the view has the focus (the host
    /// sets it on a phone: touch or narrow width). `forced` shows it always (the toggle of
    /// the user, for a desktop).
    pub fn set_key_bar(&mut self, auto: bool, forced: bool, cx: &mut Context<Self>) {
        if (self.bar_auto, self.bar_forced) != (auto, forced) {
            self.bar_auto = auto;
            self.bar_forced = forced;
            cx.notify();
        }
    }

    /// Forget that a soft keyboard was open. The host calls it while the view is not on the
    /// screen: the view sees no paint then, and the state would be old at the next paint.
    pub fn forget_keyboard(&mut self) {
        self.keyboard_open = false;
    }

    /// The user set the key bar on or off.
    pub fn key_bar_forced(&self) -> bool {
        self.bar_forced
    }

    /// Does the key bar show now?
    pub fn key_bar_visible(&self, window: &Window, cx: &App) -> bool {
        self.bar_forced || (self.bar_auto && self.focus_handle.contains_focused(window, cx))
    }

    /// A tap on a key of the bar. It sends the bytes of the key. A modifier key only changes
    /// the sticky state.
    pub fn tap_bar_key(&mut self, key: BarKey, cx: &mut Context<Self>) {
        if let Some(m) = key.modifier() {
            self.bar.tap_modifier(m, keybar::now_ms());
        } else if key == BarKey::Fn {
            self.bar.toggle_fn();
        } else if let Some(input) = keybar::bar_key_input(key, self.bar.take()) {
            self.encode_and_send(&input, cx);
        }
        cx.notify();
    }

    fn encode_and_send(&mut self, input: &crate::model::KeyInput, cx: &mut Context<Self>) {
        match self.model.encode_key(input) {
            Ok(bytes) => self.send(bytes, cx),
            Err(e) => tracing::warn!("cannot encode the key: {e}"),
        }
    }

    /// Set the colors of the terminal. The view draws again at once. It does nothing when the
    /// palette does not change.
    pub fn set_palette(&mut self, palette: Palette, cx: &mut Context<Self>) {
        if self.palette == palette {
            return;
        }
        if let Err(e) = self.model.set_palette(&palette) {
            tracing::warn!("cannot set the terminal colors: {e}");
            return;
        }
        self.palette = palette;
        cx.notify();
    }

    /// The colors of the terminal.
    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    /// Set the font. The size in cells follows from the font and the view size.
    pub fn set_font(
        &mut self,
        family: impl Into<SharedString>,
        size: Pixels,
        cx: &mut Context<Self>,
    ) {
        self.font_family = family.into();
        self.font_size = size;
        cx.notify();
    }

    /// Let the host decide the size of the model (design-v6 section 12.2). The view then
    /// reports only its fit size in `Resize` events, and `fit_size` gives it. The model keeps
    /// the size that the host gave with `set_grid` or `replay_sized`. The default is off: the
    /// model has the size of the view.
    pub fn set_shared_size(&mut self, shared: bool) {
        self.shared = shared;
    }

    /// The size in cells that fits the view, as measured at the last paint. `None` before the
    /// first paint.
    pub fn fit_size(&self) -> Option<(u16, u16)> {
        self.fit
    }

    /// Set the size of the model (a resize of the PTY). The host calls it for a live resize.
    pub fn set_grid(&mut self, cols: u16, rows: u16, cx: &mut Context<Self>) {
        let (w, h) = self.cell_px();
        if let Err(e) = self.model.resize(cols, rows, w, h) {
            tracing::warn!("cannot resize the terminal: {e}");
            return;
        }
        cx.notify();
    }

    fn cell_px(&self) -> (u32, u32) {
        self.metrics
            .map(|m| {
                (
                    f32::from(m.cell.width) as u32,
                    f32::from(m.cell.height) as u32,
                )
            })
            .unwrap_or((8, 16))
    }

    /// The model, for reads (screen text, modes).
    pub fn model(&self) -> &TerminalModel {
        &self.model
    }

    /// The marked text of an input method composition. The view shows it at the cursor. It
    /// is not sent to the program before the commit.
    pub fn preedit(&self) -> Option<&str> {
        self.text.preedit()
    }

    /// Feed output bytes of the program.
    pub fn feed(&mut self, data: &[u8], cx: &mut Context<Self>) {
        self.model.feed(data);
        self.after_feed(cx);
    }

    /// Reset the terminal. Use it before the replay of a new subscription.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.model.reset();
        self.after_feed(cx);
    }

    /// Reset the terminal and feed a replay. The replies of the terminal to queries in the
    /// replay are dropped: the program got them when the bytes were new.
    pub fn replay(&mut self, data: &[u8], cx: &mut Context<Self>) {
        self.model.reset();
        self.model.feed(data);
        let _ = self.model.take_output();
        self.after_feed(cx);
    }

    /// Reset the terminal, set the start size, and feed a replay with its resizes. Each
    /// entry of `resizes` is an index in `data` and a size: the size applies before the byte at
    /// that index. The replies of the terminal are dropped, as in [`TerminalView::replay`].
    /// A client that does this shows the same screen as a client that watched from the start.
    pub fn replay_sized(
        &mut self,
        data: &[u8],
        start_size: Option<(u16, u16)>,
        resizes: &[(usize, u16, u16)],
        cx: &mut Context<Self>,
    ) {
        self.model.reset();
        let (w, h) = self.cell_px();
        if let Some((cols, rows)) = start_size
            && let Err(e) = self.model.resize(cols, rows, w, h)
        {
            tracing::warn!("cannot resize the terminal: {e}");
        }
        let mut at = 0;
        for &(index, cols, rows) in resizes {
            let index = index.clamp(at, data.len());
            self.model.feed(&data[at..index]);
            at = index;
            if let Err(e) = self.model.resize(cols, rows, w, h) {
                tracing::warn!("cannot resize the terminal: {e}");
            }
        }
        self.model.feed(&data[at..]);
        let _ = self.model.take_output();
        self.after_feed(cx);
    }

    fn after_feed(&mut self, cx: &mut Context<Self>) {
        let reply = self.model.take_output();
        if !reply.is_empty() {
            cx.emit(TerminalEvent::Input(reply));
        }
        let title = self.model.title();
        if title != self.title {
            self.title = title.clone();
            cx.emit(TerminalEvent::Title(title));
        }
        cx.notify();
    }

    /// The text of the selection.
    pub fn selection_text(&self) -> Option<String> {
        self.model.selection_text().ok().flatten()
    }

    fn send(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if bytes.is_empty() {
            return;
        }
        if self.model.scroll().offset + self.model.scroll().len < self.model.scroll().total {
            let _ = self.model.scroll_to_bottom();
            cx.notify();
        }
        cx.emit(TerminalEvent::Input(bytes));
    }

    fn set_cells(&mut self, cols: u16, rows: u16, cell: Size<Pixels>, cx: &mut Context<Self>) {
        let (w, h) = (f32::from(cell.width) as u32, f32::from(cell.height) as u32);
        if self.shared {
            // The model keeps the size of the program. Only the cell size in pixels changes.
            let (mc, mr) = self.model.size();
            if let Err(e) = self.model.resize(mc, mr, w, h) {
                tracing::warn!("cannot resize the terminal: {e}");
            }
            if self.fit != Some((cols, rows)) {
                self.fit = Some((cols, rows));
                cx.emit(TerminalEvent::Resize { cols, rows });
            }
            return;
        }
        if let Err(e) = self.model.resize(cols, rows, w, h) {
            tracing::warn!("cannot resize the terminal: {e}");
            return;
        }
        let size = self.model.size();
        self.fit = Some(size);
        if size != self.last_size {
            self.last_size = size;
            cx.emit(TerminalEvent::Resize {
                cols: size.0,
                rows: size.1,
            });
        }
    }

    fn cell_at(&self, position: Point<Pixels>) -> Option<(u16, u16)> {
        let m = self.metrics?;
        let rel = position - m.bounds.origin;
        let (cols, rows) = self.model.size();
        let col = (rel.x / m.cell.width)
            .floor()
            .clamp(0., f32::from(cols - 1)) as u16;
        let row = (rel.y / m.cell.height)
            .floor()
            .clamp(0., f32::from(rows - 1)) as u16;
        Some((col, row))
    }

    fn on_key_down(&mut self, event: &gpui::KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        // Shift + PageUp and PageDown scroll the scrollback.
        if ks.modifiers.shift
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
        {
            let page = self.model.size().1.saturating_sub(1).max(1) as isize;
            let delta = match ks.key.as_str() {
                "pageup" => Some(-page),
                "pagedown" => Some(page),
                _ => None,
            };
            if let Some(delta) = delta {
                let _ = self.model.scroll_by(delta);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        let action = if event.is_held {
            KeyAction::Repeat
        } else {
            KeyAction::Press
        };
        let Some(mut key_input) = input::key_input(ks, action) else {
            return;
        };
        if self.bar.any() {
            // A sticky modifier of the key bar applies to the next typed key.
            let sticky = self.bar.take();
            key_input.mods |= sticky;
            if sticky.contains(Mods::CTRL) {
                key_input.text = None;
            } else if sticky.contains(Mods::SHIFT)
                && let Some(t) = &key_input.text
            {
                key_input.text = Some(t.to_uppercase());
            }
            cx.notify();
        }
        self.encode_and_send(&key_input, cx);
        // Stop here: the text must not reach the input handler again.
        cx.stop_propagation();
    }

    fn on_key_up(&mut self, event: &gpui::KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(key_input) = input::key_input(&event.keystroke, KeyAction::Release)
            && let Ok(bytes) = self.model.encode_key(&key_input)
        {
            self.send(bytes, cx);
        }
    }

    /// The position in cells (with the fraction), clamped into the grid.
    fn cell_pos(&self, position: Point<Pixels>) -> Option<(f32, f32)> {
        let m = self.metrics?;
        let rel = position - m.bounds.origin;
        let (cols, rows) = self.model.size();
        let col = (rel.x / m.cell.width).clamp(0., f32::from(cols) - 0.01);
        let row = (rel.y / m.cell.height).clamp(0., f32::from(rows) - 0.01);
        Some((col, row))
    }

    /// Send a mouse event to the program. The model gives no bytes when the program does not
    /// track the mouse.
    fn report_mouse(
        &mut self,
        action: MAction,
        button: Option<MButton>,
        position: Point<Pixels>,
        modifiers: &gpui::Modifiers,
        any_button_pressed: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((col, row)) = self.cell_pos(position) else {
            return;
        };
        let input = MouseInput {
            action,
            button,
            mods: input::mods_from(modifiers),
            col,
            row,
            any_button_pressed,
        };
        match self.model.encode_mouse(&input) {
            Ok(bytes) => self.send(bytes, cx),
            Err(e) => tracing::warn!("cannot encode the mouse event: {e}"),
        }
    }

    /// Does the program get mouse events? Shift keeps the selection for the user, as in other
    /// terminals.
    fn reports_mouse(&self, modifiers: &gpui::Modifiers) -> bool {
        self.model.is_mouse_tracking() && !modifiers.shift
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        if self.reports_mouse(&event.modifiers) {
            if let Some(button) = mouse_button(event.button) {
                if !self.reported.contains(&event.button) {
                    self.reported.push(event.button);
                }
                self.report_mouse(
                    MAction::Press,
                    Some(button),
                    event.position,
                    &event.modifiers,
                    true,
                    cx,
                );
            }
            // A click that the program gets does not change the selection.
            self.selecting = false;
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        let Some((col, row)) = self.cell_at(event.position) else {
            return;
        };
        self.model.select_clear();
        if event.click_count >= 3 {
            self.model.select_row(row);
            self.selecting = false;
        } else {
            self.model.select_start(col, row);
            self.selecting = true;
        }
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        // A gesture belongs to the program or to the selection from its press to its
        // release. So a change of the shift key in the middle of a drag does not send motion
        // for a press that the program never got, and does not cut a reported drag.
        let reported_drag = !self.reported.is_empty();
        let free_motion = !self.selecting
            && event.pressed_button.is_none()
            && self.reports_mouse(&event.modifiers);
        if reported_drag || free_motion {
            if self.model.is_mouse_tracking() {
                let button = event.pressed_button.and_then(mouse_button);
                self.report_mouse(
                    MAction::Motion,
                    button,
                    event.position,
                    &event.modifiers,
                    event.pressed_button.is_some(),
                    cx,
                );
            }
            return;
        }
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        if let Some((col, row)) = self.cell_at(event.position) {
            self.model.select_update(col, row);
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.reported.iter().position(|b| *b == event.button) {
            self.reported.remove(i);
            if let Some(button) = mouse_button(event.button) {
                // The release goes to the program, also when it stopped tracking meanwhile
                // (the encoder then returns nothing).
                self.report_mouse(
                    MAction::Release,
                    Some(button),
                    event.position,
                    &event.modifiers,
                    !self.reported.is_empty(),
                    cx,
                );
            }
            return;
        }
        if event.button == MouseButton::Left {
            self.selecting = false;
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.metrics else {
            return;
        };
        let tracking = self.reports_mouse(&event.modifiers);
        let arrows = !tracking && self.model.alternate_scroll();
        // A program that tracks the mouse gets wheel events, a full-screen program that has
        // the alternate scroll mode gets arrow keys, and any other full-screen program gets
        // nothing (it has no scrollback).
        if self.model.is_alternate_screen() && !tracking && !arrows {
            return;
        }
        let dy = event.delta.pixel_delta(m.cell.height).y;
        self.scroll_remainder += dy;
        let rows = (self.scroll_remainder / m.cell.height).trunc();
        if rows == 0. {
            return;
        }
        self.scroll_remainder -= m.cell.height * rows;
        cx.stop_propagation();
        // A positive delta moves the content down: it shows older rows (wheel up).
        if tracking {
            let button = if rows > 0. {
                MButton::Four
            } else {
                MButton::Five
            };
            for _ in 0..(rows.abs() as usize).min(MAX_WHEEL_EVENTS) {
                self.report_mouse(
                    MAction::Press,
                    Some(button),
                    event.position,
                    &event.modifiers,
                    !self.reported.is_empty(),
                    cx,
                );
            }
        } else if arrows {
            let key = if rows > 0. {
                libghostty_vt::key::Key::ArrowUp
            } else {
                libghostty_vt::key::Key::ArrowDown
            };
            let input = crate::model::KeyInput {
                key,
                mods: libghostty_vt::key::Mods::empty(),
                action: KeyAction::Press,
                text: None,
                unshifted: None,
            };
            for _ in 0..(rows.abs() as usize).min(MAX_WHEEL_EVENTS) {
                match self.model.encode_key(&input) {
                    Ok(bytes) => self.send(bytes, cx),
                    Err(e) => tracing::warn!("cannot encode the key: {e}"),
                }
            }
        } else {
            let _ = self.model.scroll_by(-(rows as isize));
            cx.notify();
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selection_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(&text, cx);
        }
    }

    /// Send pasted text to the program (with bracketed paste when the program asked for it).
    pub fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        match self.model.encode_paste(text) {
            Ok(bytes) => self.send(bytes, cx),
            Err(e) => tracing::warn!("cannot encode the paste: {e}"),
        }
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for TerminalView {
    // The terminal has no text that an input method can read, except the marked text. The
    // web backend mirrors this text into a hidden element, so the answers must be stable.
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        *adjusted = Some(self.text.snap(range.clone()));
        Some(self.text.text_for_range(range))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.text.selection(),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.text.marked_range()
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        // The platform accepts the preedit as it is: the text is committed.
        if self.text.is_composing() {
            let bytes = self.text.unmark();
            self.send(bytes, cx);
            cx.notify();
        }
    }

    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.paste_text(&text, cx);
        }
    }

    // Text that did not come from the key encoder: the commit of an input method, a dead key
    // result, or text of a key that the encoder does not know. It goes to the program as
    // UTF-8, in the order of the other input. The range is ignored: the program has no text
    // that the view could replace.
    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_composing = self.text.is_composing();
        let bytes = self.text.commit(text);
        // A sticky modifier of the key bar applies to one typed character (a software
        // keyboard sends it as text). Other text goes as it is, and keeps the modifier.
        if self.bar.any() {
            // The modifier is for the next input. A character with a key uses it. Other text
            // (a composition, several characters) cannot use it, so it clears the modifier.
            let mods = self.bar.take();
            cx.notify();
            if !was_composing && let Some(input) = keybar::text_key_input(text, mods) {
                self.encode_and_send(&input, cx);
                return;
            }
        }
        self.send(bytes, cx);
        if was_composing {
            cx.notify();
        }
    }

    // The preedit of an input method. Show it. Do not send it.
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        new_selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.text.mark(range, text, new_selected);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let m = self.metrics?;
        // Put the input method window at the cursor.
        let frame_cursor = self.model.cursor_cell();
        let (col, row) = frame_cursor.unwrap_or((0, 0));
        Some(Bounds::new(
            m.bounds.origin
                + point(
                    m.cell.width * f32::from(col),
                    m.cell.height * f32::from(row),
                ),
            m.cell,
        ))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bar = self
            .key_bar_visible(window, cx)
            .then(|| self.render_bar(cx));
        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(TerminalElement { view: cx.entity() }),
            )
            .children(bar)
    }
}

impl TerminalView {
    /// The extra key bar (design-v5 section 2.1).
    fn render_bar(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let fg = hsla(self.palette.fg);
        let bg = hsla(self.palette.bg);
        let line = fg.opacity(0.25);
        let row = |keys: &[BarKey], this: &Self, cx: &mut Context<Self>| {
            let mut row = div().flex().flex_row().flex_wrap().gap_1().w_full();
            for key in keys {
                row = row.child(this.render_bar_key(*key, fg, bg, cx));
            }
            row
        };
        let mut bar = div()
            .id("terminal-key-bar")
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .w_full()
            .p_1()
            .border_t_1()
            .border_color(line)
            // A press on the bar must not reach the terminal: no focus change, no selection.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(row(&keybar::ROW_1, self, cx));
        if self.bar.fn_open() {
            bar = bar.child(row(&keybar::ROW_2, self, cx));
        }
        bar.into_any_element()
    }

    fn render_bar_key(
        &self,
        key: BarKey,
        fg: Hsla,
        bg: Hsla,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let sticky = key.modifier().map_or(Sticky::Off, |m| self.bar.sticky(m));
        let active = sticky != Sticky::Off || (key == BarKey::Fn && self.bar.fn_open());
        let label = key.label();
        let (text_color, fill_color) = if active {
            (bg, fg)
        } else {
            (fg, fg.opacity(0.12))
        };
        div()
            .id(SharedString::from(format!("bar-key-{label}")))
            .flex()
            .items_center()
            .justify_center()
            .min_w(px(36.))
            .h(px(34.))
            .px_2()
            .rounded(px(6.))
            .bg(fill_color)
            .text_color(text_color)
            .text_size(px(13.))
            // A locked modifier has an underline.
            .when(sticky == Sticky::Locked, |d| {
                d.border_b_2().border_color(bg)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    // Keep the focus (and so the software keyboard) in the terminal.
                    window.focus(&this.focus_handle, cx);
                    this.tap_bar_key(key, cx);
                    cx.stop_propagation();
                }),
            )
            .child(label)
            .into_any_element()
    }
}

/// The most wheel events (or arrow keys) that one scroll event sends.
const MAX_WHEEL_EVENTS: usize = 10;

/// The button of the mouse protocol for a GPUI button. The navigation buttons have none.
fn mouse_button(button: MouseButton) -> Option<MButton> {
    match button {
        MouseButton::Left => Some(MButton::Left),
        MouseButton::Right => Some(MButton::Right),
        MouseButton::Middle => Some(MButton::Middle),
        _ => None,
    }
}

fn hsla(c: Rgb) -> Hsla {
    gpui::rgb((u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b)).into()
}

/// Mix `a` toward `b` by `t` (0 is `a`).
fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Rgb {
        r: m(a.r, b.r),
        g: m(a.g, b.g),
        b: m(a.b, b.b),
    }
}

/// The size of one cell for a font: the advance of `m` and the line height. The view and a
/// host that must know the size of a terminal before the first paint use the same function,
/// so that both get the same columns.
pub fn cell_size(window: &Window, family: SharedString, font_size: Pixels) -> Size<Pixels> {
    let text_system = window.text_system();
    let font_id = text_system.resolve_font(&gpui::font(family));
    let cell_w = text_system
        .advance(font_id, font_size, 'm')
        .map(|s| s.width)
        .unwrap_or(font_size * 0.6);
    size(cell_w, (font_size * 1.3).ceil())
}

/// The columns and rows that fit in `area` for cells of size `cell`. Only whole cells count.
pub fn grid_for(area: Size<Pixels>, cell: Size<Pixels>) -> (u16, u16) {
    let cols = ((area.width / cell.width).floor() as i64).clamp(2, 500) as u16;
    let rows = ((area.height / cell.height).floor() as i64).clamp(1, 200) as u16;
    (cols, rows)
}

/// The font size of the terminal view in pixels.
pub const FONT_SIZE: f32 = 13.;

/// What the element paints.
struct Painted {
    cell: Size<Pixels>,
    line_height: Pixels,
    backgrounds: Vec<PaintQuad>,
    /// The lines at the edge of a grid that is smaller than the view.
    edges: Vec<PaintQuad>,
    selections: Vec<PaintQuad>,
    /// Box-drawing and block characters as rectangles that fill their cells.
    shapes: Vec<PaintQuad>,
    /// Diagonal box-drawing strokes: from, to, thickness, color.
    strokes: Vec<(Point<Pixels>, Point<Pixels>, f32, Hsla)>,
    texts: Vec<(Point<Pixels>, gpui::ShapedLine)>,
    /// The preedit of an input method: the background and the underlined text, on top.
    preedit: Option<(PaintQuad, Point<Pixels>, gpui::ShapedLine)>,
    cursor: Option<PaintQuad>,
    cursor_hollow: Option<PaintQuad>,
}

struct TerminalElement {
    view: Entity<TerminalView>,
}

impl TerminalElement {
    /// A soft keyboard that the user hides (the hide key, the back gesture) leaves the focus on
    /// the view, and the page gets no event for the focused view. The tap that should open the
    /// keyboard again then finds nothing to change. So when the visible part of the window grows
    /// back while the view has the focus, remove the focus. The next tap then focuses the view
    /// and the host opens the keyboard (WI-098).
    fn watch_keyboard(&self, focused: bool, window: &mut Window, cx: &mut App) {
        let open = keyboard_covers(window.visual_viewport_bounds().size, window.viewport_size());
        let hidden = self.view.update(cx, |view, _| {
            std::mem::replace(&mut view.keyboard_open, open) && !open
        });
        if hidden && focused {
            let handle = self.view.read(cx).focus_handle.clone();
            window.defer(cx, move |window, cx| {
                if handle.is_focused(window) {
                    window.blur(cx);
                }
            });
        }
    }
}

/// The smallest height that the visible part must lose to count as a soft keyboard, in pixels.
const KEYBOARD_MIN_HEIGHT: f32 = 100.;

/// Does a soft keyboard cover the page? The visible part of the window is `visible`. The whole
/// window is `window`. A host without a keyboard gives the same size for both. A keyboard only
/// takes height. A pinch zoom makes the visible part smaller in both directions, so a part with
/// less width than the window is not a keyboard.
fn keyboard_covers(visible: Size<Pixels>, window: Size<Pixels>) -> bool {
    visible.width + px(1.) >= window.width
        && visible.height + px(KEYBOARD_MIN_HEIGHT) <= window.height
}

impl gpui::Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Painted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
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
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let (family, font_size) = {
            let v = self.view.read(cx);
            (v.font_family.clone(), v.font_size)
        };
        let base = gpui::font(family.clone());
        let cell = cell_size(window, family, font_size);
        let line_height = cell.height;
        let (cols, rows) = grid_for(bounds.size, cell);
        let focused = self.view.read(cx).focus_handle.is_focused(window);
        self.watch_keyboard(focused, window, cx);
        let (frame, grid, shared) = self.view.update(cx, |view, cx| {
            view.set_cells(cols, rows, cell, cx);
            let frame = view.model.frame();
            let (mc, mr) = view.model.size();
            // The grid is at the top left of the view. When it is taller than the view, move
            // it up so that the row of the cursor stays visible.
            let grid_size = size(cell.width * f32::from(mc), cell.height * f32::from(mr));
            let mut grid = Bounds::new(bounds.origin, grid_size);
            if view.shared && grid_size.height > bounds.size.height {
                let cursor_row = frame
                    .as_ref()
                    .ok()
                    .and_then(|f| f.cursor.map(|c| c.row))
                    .unwrap_or(mr.saturating_sub(1));
                let need = cell.height * f32::from(cursor_row + 1) - bounds.size.height;
                let most = grid_size.height - bounds.size.height;
                let shift = need.max(Pixels::ZERO).min(most);
                grid.origin.y -= shift;
            }
            view.metrics = Some(Metrics { cell, bounds: grid });
            (frame, grid, view.shared)
        });
        let frame = match frame {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!("cannot read the terminal screen: {e}");
                return Painted::empty(cell, line_height);
            }
        };
        let theme_sel = self.view.read(cx).palette.selection;
        let preedit = self.view.read(cx).text.preedit().map(str::to_owned);
        build_painted(
            &frame,
            grid,
            shared.then_some(bounds),
            cell,
            line_height,
            font_size,
            &base,
            theme_sel,
            focused,
            preedit.as_deref(),
            window,
            cx,
        )
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        painted: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.view.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for q in painted.backgrounds.drain(..) {
                window.paint_quad(q);
            }
            for q in painted.edges.drain(..) {
                window.paint_quad(q);
            }
            for q in painted.selections.drain(..) {
                window.paint_quad(q);
            }
            for q in painted.shapes.drain(..) {
                window.paint_quad(q);
            }
            for (from, to, thickness, color) in painted.strokes.drain(..) {
                let mut path = gpui::PathBuilder::stroke(px(thickness));
                path.move_to(from);
                path.line_to(to);
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
            for (origin, line) in painted.texts.drain(..) {
                let _ = line.paint(
                    origin,
                    painted.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
            if let Some(q) = painted.cursor.take() {
                window.paint_quad(q);
            }
            if let Some(q) = painted.cursor_hollow.take() {
                window.paint_quad(q);
            }
            if let Some((quad, origin, line)) = painted.preedit.take() {
                window.paint_quad(quad);
                let _ = line.paint(
                    origin,
                    painted.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        });
        let _ = painted.cell;
    }
}

impl Painted {
    fn empty(cell: Size<Pixels>, line_height: Pixels) -> Self {
        Self {
            cell,
            line_height,
            backgrounds: Vec::new(),
            edges: Vec::new(),
            selections: Vec::new(),
            shapes: Vec::new(),
            strokes: Vec::new(),
            texts: Vec::new(),
            preedit: None,
            cursor: None,
            cursor_hollow: None,
        }
    }
}

/// Add the shapes of a box-drawing or block character at a cell. The edges of the cell are
/// rounded to whole pixels in a way that gives the same value for the right edge of a cell and
/// the left edge of the next cell. So the shapes of two cells touch.
#[allow(clippy::too_many_arguments)]
fn paint_box_char(
    out: &mut Painted,
    ch: char,
    color: Hsla,
    bounds: Bounds<Pixels>,
    cell: Size<Pixels>,
    font_size: Pixels,
    col: usize,
    row: usize,
) {
    let edge_x = |c: usize| (bounds.origin.x + cell.width * c as f32).round();
    let edge_y = |r: usize| (bounds.origin.y + cell.height * r as f32).round();
    let (left, right) = (edge_x(col), edge_x(col + 1));
    let (top, bottom) = (edge_y(row), edge_y(row + 1));
    let (w, h) = (f32::from(right - left), f32::from(bottom - top));
    let light = boxdraw::light_thickness(f32::from(font_size));
    let Some(pieces) = boxdraw::pieces(ch, w, h, light) else {
        return;
    };
    for piece in pieces {
        match piece {
            boxdraw::Piece::Rect {
                x0,
                y0,
                x1,
                y1,
                alpha,
            } => {
                let mut c = color;
                c.a *= alpha;
                out.shapes.push(fill(
                    Bounds::new(
                        point(left + px(x0), top + px(y0)),
                        size(px(x1 - x0), px(y1 - y0)),
                    ),
                    c,
                ));
            }
            boxdraw::Piece::Line {
                x0,
                y0,
                x1,
                y1,
                thickness,
            } => out.strokes.push((
                point(left + px(x0), top + px(y0)),
                point(left + px(x1), top + px(y1)),
                thickness,
                color,
            )),
        }
    }
}

/// Make the quads and the shaped text lines of a frame.
#[allow(clippy::too_many_arguments)]
fn build_painted(
    frame: &Frame,
    bounds: Bounds<Pixels>,
    view_bounds: Option<Bounds<Pixels>>,
    cell: Size<Pixels>,
    line_height: Pixels,
    font_size: Pixels,
    base: &gpui::Font,
    selection_color: Rgb,
    focused: bool,
    preedit: Option<&str>,
    window: &mut Window,
    cx: &mut App,
) -> Painted {
    let _ = cx;
    let mut out = Painted::empty(cell, line_height);
    let at = |col: usize, row: usize| {
        bounds.origin + point(cell.width * col as f32, cell.height * row as f32)
    };
    // The window background behind the grid.
    out.backgrounds.push(fill(bounds, hsla(frame.bg)));
    // A grid smaller than the view has a thin line at its right and bottom edge. The free
    // area stays empty.
    if let Some(view) = view_bounds {
        let line = hsla(mix(frame.bg, frame.fg, 0.3));
        let thin = px(1.);
        let right = bounds.origin.x + bounds.size.width;
        let bottom = bounds.origin.y + bounds.size.height;
        let top = bounds.origin.y.max(view.origin.y);
        let view_right = view.origin.x + view.size.width;
        let view_bottom = view.origin.y + view.size.height;
        if right < view_right {
            out.edges.push(fill(
                Bounds::new(
                    point(right, top),
                    size(thin, (bottom.min(view_bottom)) - top),
                ),
                line,
            ));
        }
        if bottom < view_bottom {
            out.edges.push(fill(
                Bounds::new(
                    point(bounds.origin.x, bottom),
                    size(right.min(view_right) - bounds.origin.x, thin),
                ),
                line,
            ));
        }
    }

    for row in 0..usize::from(frame.rows) {
        let cells = frame.row(row as u16);

        // Backgrounds and selection: merge neighbors with the same color.
        let mut col = 0;
        while col < cells.len() {
            if cells[col].has_bg {
                let color = cells[col].bg;
                let start = col;
                while col < cells.len() && cells[col].has_bg && cells[col].bg == color {
                    col += 1;
                }
                out.backgrounds.push(fill(
                    Bounds::new(
                        at(start, row),
                        size(cell.width * (col - start) as f32, cell.height),
                    ),
                    hsla(color),
                ));
            } else {
                col += 1;
            }
        }
        let mut col = 0;
        while col < cells.len() {
            if cells[col].selected {
                let start = col;
                while col < cells.len() && cells[col].selected {
                    col += 1;
                }
                let mut c = hsla(selection_color);
                c.a = 0.6;
                out.selections.push(fill(
                    Bounds::new(
                        at(start, row),
                        size(cell.width * (col - start) as f32, cell.height),
                    ),
                    c,
                ));
            } else {
                col += 1;
            }
        }

        // Text runs. A run holds narrow ASCII cells of one style. Any other glyph (a wide
        // character, an emoji, a character of a fallback font) gets its own cell-aligned run,
        // because the font cannot give it the exact width of the cells.
        let mut col = 0;
        while col < cells.len() {
            let c = &cells[col];
            if c.width == 0 || c.text.is_empty() {
                col += 1;
                continue;
            }
            // Box-drawing and block characters are drawn as shapes that fill the cell, so
            // that they join between rows and columns. The font cannot do this.
            let mut chars = c.text.chars();
            if let (Some(ch), None, 1) = (chars.next(), chars.next(), c.width)
                && boxdraw::is_box_char(ch)
            {
                let fg = if c.faint {
                    mix(c.fg, frame.bg, 0.5)
                } else {
                    c.fg
                };
                paint_box_char(&mut out, ch, hsla(fg), bounds, cell, font_size, col, row);
                col += 1;
                continue;
            }
            let simple = c.width == 1 && c.text.len() == 1;
            let start = col;
            let mut text = String::new();
            if simple {
                while col < cells.len()
                    && cells[col].width == 1
                    && cells[col].text.len() == 1
                    && cells[col].same_style(c)
                {
                    text.push_str(&cells[col].text);
                    col += 1;
                }
            } else {
                text.push_str(&c.text);
                col += usize::from(c.width.max(1));
            }
            let fg = if c.faint {
                mix(c.fg, frame.bg, 0.5)
            } else {
                c.fg
            };
            let mut font = base.clone();
            if c.bold {
                font = font.bold();
            }
            if c.italic {
                font = font.italic();
            }
            let color = hsla(fg);
            let run = TextRun {
                len: text.len(),
                font,
                color,
                background_color: None,
                underline: match c.underline {
                    UnderlineKind::None => None,
                    kind => Some(UnderlineStyle {
                        thickness: px(if kind == UnderlineKind::Double {
                            2.0
                        } else {
                            1.0
                        }),
                        color: Some(color),
                        wavy: kind == UnderlineKind::Curly,
                    }),
                },
                strikethrough: c.strikethrough.then_some(StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(color),
                }),
            };
            let shaped =
                window
                    .text_system()
                    .shape_line(SharedString::from(text), font_size, &[run], None);
            out.texts.push((at(start, row), shaped));
        }
    }

    if let Some(cur) = frame.cursor {
        let origin = at(usize::from(cur.col), usize::from(cur.row));
        let wide = frame
            .row(cur.row)
            .get(usize::from(cur.col))
            .is_some_and(|c| c.width == 2);
        let w = if wide { cell.width * 2. } else { cell.width };
        let color = hsla(frame.cursor_color);
        if focused {
            let mut c = color;
            c.a = 0.7;
            out.cursor = Some(match cur.shape {
                CursorShape::Bar => fill(Bounds::new(origin, size(px(2.), cell.height)), c),
                CursorShape::Underline => fill(
                    Bounds::new(
                        origin + point(Pixels::ZERO, cell.height - px(2.)),
                        size(w, px(2.)),
                    ),
                    c,
                ),
                CursorShape::Block | CursorShape::BlockHollow => {
                    fill(Bounds::new(origin, size(w, cell.height)), c)
                }
            });
        } else {
            out.cursor_hollow = Some(outline(
                Bounds::new(origin, size(w, cell.height)),
                color,
                gpui::BorderStyle::Solid,
            ));
        }
    }
    if let (Some(text), Some(cur)) = (preedit, frame.cursor) {
        let origin = at(usize::from(cur.col), usize::from(cur.row));
        let color = hsla(frame.fg);
        let run = TextRun {
            len: text.len(),
            font: base.clone(),
            color,
            background_color: None,
            underline: Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(color),
                wavy: false,
            }),
            strikethrough: None,
        };
        let shaped = window.text_system().shape_line(
            SharedString::from(text.to_owned()),
            font_size,
            &[run],
            None,
        );
        let wide = frame
            .row(cur.row)
            .get(usize::from(cur.col))
            .is_some_and(|c| c.width == 2);
        let min_width = if wide { cell.width * 2. } else { cell.width };
        let quad = fill(
            Bounds::new(origin, size(shaped.width.max(min_width), cell.height)),
            hsla(frame.bg),
        );
        out.preedit = Some((quad, origin, shaped));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_has_whole_cells_only() {
        let cell = size(px(7.8), px(17.));
        // 395 / 7.8 = 50.6 and 700 / 17 = 41.2.
        assert_eq!(grid_for(size(px(395.), px(700.)), cell), (50, 41));
        // An area of exactly 50 cells.
        assert_eq!(grid_for(size(px(390.), px(17. * 3.)), cell), (50, 3));
        // Just under 50 cells.
        assert_eq!(grid_for(size(px(389.9), px(34.)), cell), (49, 2));
    }

    #[test]
    fn the_grid_keeps_to_the_limits() {
        let cell = size(px(8.), px(16.));
        assert_eq!(grid_for(size(px(1.), px(1.)), cell), (2, 1));
        assert_eq!(grid_for(size(px(9000.), px(9000.)), cell), (500, 200));
    }

    #[test]
    fn a_keyboard_needs_a_large_loss_of_height() {
        let window = size(px(412.), px(844.));
        assert!(!keyboard_covers(window, window));
        assert!(!keyboard_covers(size(px(412.), px(800.)), window));
        assert!(keyboard_covers(size(px(412.), px(520.)), window));
    }

    #[test]
    fn a_zoom_is_not_a_keyboard() {
        let window = size(px(412.), px(844.));
        // A pinch zoom of 2x shows half the width and half the height.
        assert!(!keyboard_covers(size(px(206.), px(422.)), window));
    }
}
