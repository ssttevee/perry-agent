//! The width of the sidebar. The user drags the right edge, as with the right panel
//! (`views/panel`). The width stays between the limits of `clamp_sidebar_width`, it is kept in
//! the local settings at the end of the drag, and a double click on the edge sets the default.

use crate::model::mailbox::{SIDEBAR_DEFAULT_WIDTH, SidebarWidthSetting, clamp_sidebar_width};
use crate::theme::theme;
use crate::views::local_settings;
use crate::views::shell::PerryApp;
use gpui::{
    AnyElement, Context, CursorStyle, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    div, prelude::*, px,
};

/// The width of the drag handle.
const HANDLE_WIDTH: f32 = 4.;

impl PerryApp {
    /// The width of the docked sidebar in a window of this width.
    pub fn sidebar_width(&self, window_width: f32) -> f32 {
        clamp_sidebar_width(self.sidebar.width, window_width)
    }

    pub fn is_resizing_sidebar(&self) -> bool {
        self.sidebar.resize_drag.is_some()
    }

    /// Start a drag of the right edge at this x position.
    pub fn begin_sidebar_resize(&mut self, x: f32, window_width: f32) {
        self.sidebar.resize_drag = Some((x, self.sidebar_width(window_width)));
    }

    /// Move the edge to this x position. The sidebar is on the left, so a move to the right
    /// makes it wider.
    pub fn resize_sidebar_to(&mut self, x: f32, window_width: f32, cx: &mut Context<Self>) {
        let Some((start_x, start_width)) = self.sidebar.resize_drag else {
            return;
        };
        self.sidebar.width = clamp_sidebar_width(start_width + (x - start_x), window_width);
        cx.notify();
    }

    /// End the drag and keep the width. It is safe to call it when no drag runs.
    pub fn end_sidebar_resize(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.resize_drag.take().is_some() {
            local_settings(cx).set::<SidebarWidthSetting>(&self.sidebar.width);
            cx.notify();
        }
    }

    /// A double click on the edge: go back to the default width.
    pub fn reset_sidebar_width(&mut self, cx: &mut Context<Self>) {
        self.sidebar.resize_drag = None;
        self.sidebar.width = SIDEBAR_DEFAULT_WIDTH;
        local_settings(cx).set::<SidebarWidthSetting>(&SIDEBAR_DEFAULT_WIDTH);
        cx.notify();
    }

    /// Handle a mouse move of the window for a running drag.
    pub(crate) fn on_sidebar_drag(
        &mut self,
        event: &MouseMoveEvent,
        window_width: f32,
        cx: &mut Context<Self>,
    ) {
        if !self.is_resizing_sidebar() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            // The release was lost, for example outside the window.
            self.end_sidebar_resize(cx);
        } else {
            self.resize_sidebar_to(f32::from(event.position.x), window_width, cx);
        }
    }

    /// The drag handle on the right edge of the sidebar.
    pub(super) fn render_resize_handle(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        div()
            .debug_selector(|| "sidebar-handle".to_owned())
            .id("sidebar-handle")
            .absolute()
            .top_0()
            .right_0()
            .w(px(HANDLE_WIDTH))
            .h_full()
            .cursor(CursorStyle::ResizeLeftRight)
            .hover(|d| d.bg(t.primary))
            .when(self.is_resizing_sidebar(), |d| d.bg(t.primary))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    if e.click_count >= 2 {
                        this.reset_sidebar_width(cx);
                    } else {
                        let width = f32::from(window.viewport_size().width);
                        this.begin_sidebar_resize(f32::from(e.position.x), width);
                        cx.notify();
                    }
                }),
            )
            .into_any_element()
    }
}
