//! Selectable read-only text. GPUI static text cannot be selected, so this element wraps
//! `StyledText` and adds hit testing, selection drawing and drag selection. The selection is
//! kept in a [`SelectionModel`] outside the list rows, so scrolling does not clear it.

use crate::model::selection::{Pos, Selection};
use gpui::{
    App, Bounds, DispatchPhase, Element, ElementId, Entity, GlobalElementId, HighlightStyle,
    Hitbox, HitboxBehavior, InspectorElementId, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, SharedString, StyledText, Window, fill, point, px, size,
};
use std::ops::Range;

/// The selection of one transcript, and the drag state.
#[derive(Default)]
pub struct SelectionModel {
    pub selection: Option<Selection>,
    pub dragging: bool,
}

pub struct SelectableText {
    model: Entity<SelectionModel>,
    block: usize,
    text: SharedString,
    inner: StyledText,
}

impl SelectableText {
    /// `block` is the number of the text block in the transcript.
    pub fn new(
        model: Entity<SelectionModel>,
        block: usize,
        text: impl Into<SharedString>,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        font_overrides: Vec<(Range<usize>, SharedString)>,
    ) -> Self {
        let text: SharedString = text.into();
        let mut inner = StyledText::new(text.clone());
        if !highlights.is_empty() {
            inner = inner.with_highlights(highlights);
        }
        if !font_overrides.is_empty() {
            inner = inner.with_font_family_overrides(font_overrides);
        }
        Self {
            model,
            block,
            text,
            inner,
        }
    }
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.inner.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.inner
            .prepaint(id, inspector_id, bounds, state, window, cx);
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.inner.layout().clone();
        let line_height = layout.line_height();
        let selected = self
            .model
            .read(cx)
            .selection
            .and_then(|s| s.range_in_block(self.block, self.text.len()));
        if let Some(range) = selected
            && let (Some(a), Some(b)) = (
                layout.position_for_index(range.start),
                layout.position_for_index(range.end),
            )
        {
            let color = crate::theme::theme(cx).selection;
            let rows = ((b.y - a.y) / line_height).round() as i32;
            for r in 0..=rows {
                let y = a.y + line_height * r as f32;
                let x0 = if r == 0 { a.x } else { bounds.left() };
                let x1 = if r == rows { b.x } else { bounds.right() };
                window.paint_quad(fill(
                    Bounds::new(point(x0, y), size((x1 - x0).max(px(2.)), line_height)),
                    color,
                ));
            }
        }
        self.inner
            .paint(id, inspector_id, bounds, state, &mut (), window, cx);
        window.set_cursor_style(gpui::CursorStyle::IBeam, hitbox);

        let block = self.block;
        let model = self.model.clone();
        let hitbox = hitbox.clone();
        let index_at = {
            let layout = layout.clone();
            move |position| match layout.index_for_position(position) {
                Ok(i) | Err(i) => i,
            }
        };
        window.on_mouse_event({
            let model = model.clone();
            let index_at = index_at.clone();
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || event.button != MouseButton::Left
                    || !hitbox.is_hovered(window)
                {
                    return;
                }
                let at = Pos {
                    block,
                    offset: index_at(event.position),
                };
                model.update(cx, |m, _| {
                    m.selection = match (event.modifiers.shift, m.selection) {
                        (true, Some(s)) => Some(Selection { head: at, ..s }),
                        _ => Some(Selection::caret(at)),
                    };
                    m.dragging = true;
                });
                window.refresh();
            }
        });
        window.on_mouse_event({
            let model = model.clone();
            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || !model.read(cx).dragging {
                    return;
                }
                // The pointer can be anywhere in the row of this block. The x position only
                // picks the offset.
                if event.position.y < bounds.top() || event.position.y > bounds.bottom() {
                    return;
                }
                let at = Pos {
                    block,
                    offset: index_at(event.position),
                };
                model.update(cx, |m, _| {
                    if let Some(s) = &mut m.selection {
                        s.head = at;
                    }
                });
                window.refresh();
            }
        });
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                model.update(cx, |m, _| m.dragging = false);
            }
        });
    }
}
