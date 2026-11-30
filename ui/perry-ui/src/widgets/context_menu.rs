//! The context menu (design-v5 section 10). A right-click (desktop and web) or a long press
//! (touch, about 500 ms with no move; GPUI recognizes it) opens it at the pointer.
//!
//! How to use it:
//!
//! 1. Call [`open_on`] on the element. It gives the position of the click to a closure, and the
//!    closure sets the menu in the view state (`Option<ContextMenu>`).
//! 2. Draw [`render`] last in the window, so that it is above sheets and drawers.
//! 3. Close the menu on `Escape` (the view does this in `close_overlay`).
//!
//! The menu closes on a pick, on a click outside and on `Escape`. It never leaves the window:
//! [`place`] moves it back inside the bounds (a pure function with tests).

use crate::theme::Theme;
use crate::widgets::icon;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Bounds, Hsla, InteractiveElement as _, IntoElement, LongPressEvent,
    MouseButton, ParentElement as _, Pixels, Point, SharedString, StatefulInteractiveElement as _,
    Styled as _, TouchPhase, Window, canvas, div, point, px, size,
};
use std::rc::Rc;

/// The width of the menu.
pub const MENU_WIDTH: f32 = 220.;
/// The height of an item row.
pub const ITEM_HEIGHT: f32 = 30.;
/// The height of a separator row.
pub const SEPARATOR_HEIGHT: f32 = 9.;
/// The padding inside the menu frame.
pub const MENU_PADDING: f32 = 4.;
/// The gap between the menu and the window edge.
pub const EDGE_GAP: f32 = 4.;

/// What a pick does. It runs after the menu has closed.
pub type Pick = Rc<dyn Fn(&mut Window, &mut App)>;
/// What closes the menu (the view sets its state to `None`).
pub type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

/// One row of the menu.
#[derive(Clone)]
pub enum MenuEntry {
    Item(MenuItem),
    Separator,
}

/// A command of the menu.
#[derive(Clone)]
pub struct MenuItem {
    pub icon: Option<&'static str>,
    pub label: SharedString,
    /// A key hint at the right, for example "mod+w".
    pub hint: Option<SharedString>,
    /// An off item is dim and does nothing.
    pub enabled: bool,
    pub pick: Pick,
}

impl MenuItem {
    pub fn new(
        label: impl Into<SharedString>,
        pick: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            icon: None,
            label: label.into(),
            hint: None,
            enabled: true,
            pick: Rc::new(pick),
        }
    }

    pub fn icon(mut self, name: &'static str) -> Self {
        self.icon = Some(name);
        self
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// An open menu: where it opened and what it shows.
#[derive(Clone)]
pub struct ContextMenu {
    pub anchor: Point<Pixels>,
    pub entries: Vec<MenuEntry>,
}

impl ContextMenu {
    pub fn new(anchor: Point<Pixels>, entries: Vec<MenuEntry>) -> Self {
        Self { anchor, entries }
    }

    /// The size of the menu frame.
    pub fn menu_size(&self) -> gpui::Size<Pixels> {
        menu_size(
            self.entries
                .iter()
                .map(|e| matches!(e, MenuEntry::Separator)),
        )
    }
}

/// The size of a menu that has these rows (`true` is a separator).
pub fn menu_size(rows: impl IntoIterator<Item = bool>) -> gpui::Size<Pixels> {
    let height: f32 = rows
        .into_iter()
        .map(|sep| if sep { SEPARATOR_HEIGHT } else { ITEM_HEIGHT })
        .sum();
    size(px(MENU_WIDTH), px(height + 2. * MENU_PADDING + 2.))
}

/// The top left corner of a menu of `menu` size that opens at `anchor`. The menu opens to the
/// bottom right of the anchor. At an edge it flips to the other side of the anchor, and then it
/// is moved inside `bounds`. A menu that is larger than the bounds starts at the top left.
pub fn place(
    anchor: Point<Pixels>,
    menu: gpui::Size<Pixels>,
    bounds: Bounds<Pixels>,
) -> Point<Pixels> {
    fn axis(anchor: f32, len: f32, min: f32, max: f32) -> f32 {
        let (lo, hi) = (min + EDGE_GAP, max - EDGE_GAP);
        let mut start = anchor;
        if start + len > hi && anchor - len >= lo {
            start = anchor - len;
        }
        start.min(hi - len).max(lo)
    }
    let x = axis(
        f32::from(anchor.x),
        f32::from(menu.width),
        f32::from(bounds.left()),
        f32::from(bounds.right()),
    );
    let y = axis(
        f32::from(anchor.y),
        f32::from(menu.height),
        f32::from(bounds.top()),
        f32::from(bounds.bottom()),
    );
    point(px(x), px(y))
}

/// Make `element` open a menu. `open` gets the window position of a right-click, or of the
/// start of a long press. Use it as `open_on(div, |position, window, cx| ...)`.
pub fn open_on<E>(
    element: E,
    open: impl Fn(Point<Pixels>, &mut Window, &mut App) + 'static,
) -> impl gpui::IntoElement
where
    E: gpui::InteractiveElement + gpui::ParentElement + gpui::IntoElement,
{
    let open = Rc::new(open);
    let on_press = open.clone();
    element
        .on_mouse_down(MouseButton::Right, {
            let open = open.clone();
            move |event, window, cx| {
                cx.stop_propagation();
                open(event.position, window, cx);
            }
        })
        .child(long_press_layer(move |position, window, cx| {
            on_press(position, window, cx)
        }))
}

/// An invisible layer over its parent that reports a long press that starts inside it. The
/// parent must be positioned (`relative`, or `absolute`, or a flex item).
fn long_press_layer(
    on_press: impl Fn(Point<Pixels>, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_press = Rc::new(on_press);
    canvas(
        |bounds, _, _| bounds,
        move |bounds, _, window, _| {
            let on_press = on_press.clone();
            window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
                if !phase.bubble() || event.phase != TouchPhase::Started {
                    return;
                }
                if window.default_prevented() || !bounds.contains(&event.start_position) {
                    return;
                }
                // The menu claims the touch, so that it does not become a tap or a drag.
                window.prevent_default();
                cx.stop_propagation();
                on_press(event.start_position, window, cx);
            });
        },
    )
    .absolute()
    .size_full()
}

/// Draw the menu above everything. `dismiss` closes it (the view sets its state to `None`). A
/// pick calls `dismiss` first and then the item action. A click outside calls `dismiss`.
pub fn render(
    menu: &ContextMenu,
    window_bounds: Bounds<Pixels>,
    t: &Theme,
    dismiss: Dismiss,
) -> AnyElement {
    let frame = menu.menu_size();
    let origin = place(menu.anchor, frame, window_bounds);
    let mut list = div()
        .debug_selector(|| "context-menu".to_owned())
        .id("context-menu")
        .absolute()
        .left(origin.x)
        .top(origin.y)
        .w(frame.width)
        .max_h(window_bounds.size.height)
        .overflow_y_scroll()
        .p(px(MENU_PADDING))
        .flex()
        .flex_col()
        .rounded_lg()
        .border_1()
        .border_color(t.border)
        .bg(t.card)
        .shadow_lg()
        .occlude();
    for (i, entry) in menu.entries.iter().enumerate() {
        list = match entry {
            MenuEntry::Separator => list.child(
                div()
                    .h(px(SEPARATOR_HEIGHT))
                    .flex()
                    .items_center()
                    .child(div().h(px(1.)).w_full().bg(t.border)),
            ),
            MenuEntry::Item(item) => list.child(render_item(i, item, t, dismiss.clone())),
        };
    }
    let outside = dismiss;
    div()
        .absolute()
        .inset_0()
        .child(
            // A click or a right-click outside the menu closes it. The layer takes the event,
            // so that it does not reach the view below.
            div()
                .id("context-menu-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, {
                    let outside = outside.clone();
                    move |_, window, cx| outside(window, cx)
                })
                .on_mouse_down(MouseButton::Right, move |_, window, cx| outside(window, cx)),
        )
        .child(list)
        .into_any_element()
}

fn render_item(i: usize, item: &MenuItem, t: &Theme, dismiss: Dismiss) -> AnyElement {
    let color: Hsla = if item.enabled { t.text } else { t.muted }.into();
    let secondary: Hsla = if item.enabled { t.secondary } else { t.muted }.into();
    let pick = item.pick.clone();
    let enabled = item.enabled;
    let hover = t.hover;
    div()
        .debug_selector(move || format!("context-menu-item-{i}"))
        .id(("context-menu-item", i))
        .h(px(ITEM_HEIGHT))
        .px_2()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded_md()
        .text_size(px(13.))
        .text_color(color)
        .when(enabled, |d| d.cursor_pointer().hover(move |s| s.bg(hover)))
        .child(
            div()
                .size(px(16.))
                .flex_none()
                .children(item.icon.map(|n| icon(n, secondary))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(item.label.clone()),
        )
        .children(item.hint.clone().map(|h| {
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(secondary)
                .child(h)
        }))
        .on_click(move |_, window, cx| {
            if enabled {
                dismiss(window, cx);
                pick(window, cx);
            }
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds() -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(400.), px(800.)))
    }

    fn menu(h: f32) -> gpui::Size<Pixels> {
        size(px(220.), px(h))
    }

    fn at(p: Point<Pixels>) -> (f32, f32) {
        (f32::from(p.x), f32::from(p.y))
    }

    #[test]
    fn a_menu_opens_at_the_anchor_when_there_is_room() {
        let p = place(point(px(50.), px(60.)), menu(100.), bounds());
        assert_eq!(at(p), (50., 60.));
    }

    #[test]
    fn a_menu_flips_at_the_right_and_bottom_edge() {
        // 390 + 220 does not fit in 400. It opens to the left of the anchor.
        let p = place(point(px(390.), px(790.)), menu(100.), bounds());
        assert_eq!(at(p), (170., 690.));
    }

    #[test]
    fn a_menu_stays_inside_when_a_flip_does_not_fit() {
        // The anchor is near the left edge of a narrow window: no flip fits, so it is pushed.
        let narrow = Bounds::new(point(px(0.), px(0.)), size(px(240.), px(800.)));
        let p = place(point(px(100.), px(10.)), menu(100.), narrow);
        assert_eq!(at(p), (16., 10.));
    }

    #[test]
    fn a_menu_that_is_too_tall_starts_at_the_top() {
        let p = place(point(px(10.), px(300.)), menu(900.), bounds());
        assert_eq!(at(p), (10., 4.));
    }

    #[test]
    fn the_bounds_may_have_an_offset() {
        // A visible area that starts at y = 100 (a page scrolled by the keyboard).
        let b = Bounds::new(point(px(0.), px(100.)), size(px(400.), px(300.)));
        let p = place(point(px(5.), px(120.)), menu(100.), b);
        assert_eq!(at(p), (5., 120.));
        let p = place(point(px(5.), px(390.)), menu(100.), b);
        assert_eq!(at(p), (5., 290.));
    }

    #[test]
    fn the_size_follows_the_rows() {
        let s = menu_size([false, false, true, false]);
        assert_eq!(f32::from(s.width), MENU_WIDTH);
        assert_eq!(
            f32::from(s.height),
            3. * ITEM_HEIGHT + SEPARATOR_HEIGHT + 2. * MENU_PADDING + 2.
        );
    }
}
