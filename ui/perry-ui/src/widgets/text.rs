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
    /// The ranges of links and their targets. A click without a drag on a link opens it.
    links: Vec<(Range<usize>, String)>,
    /// What a click on a link does. Without it, the host opens the link.
    on_link: Option<LinkHandler>,
}

/// A click handler for the links of a text.
pub type LinkHandler = std::rc::Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// The link target at a byte index of the text, if the index is inside a link.
pub fn link_at(links: &[(Range<usize>, String)], index: usize) -> Option<&str> {
    links
        .iter()
        .find(|(r, _)| r.contains(&index))
        .map(|(_, url)| url.as_str())
}

impl SelectableText {
    /// Make the ranges of links clickable.
    pub fn with_links(mut self, links: Vec<(Range<usize>, String)>) -> Self {
        self.links = links;
        self
    }

    /// Call `handler` with the target of a clicked link, in place of the host open call.
    pub fn with_link_handler(mut self, handler: LinkHandler) -> Self {
        self.on_link = Some(handler);
        self
    }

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
            links: Vec::new(),
            on_link: None,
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
        let over_link = !self.links.is_empty()
            && hitbox.is_hovered(window)
            && link_at(
                &self.links,
                match layout.index_for_position(window.mouse_position()) {
                    Ok(i) => i,
                    Err(_) => usize::MAX,
                },
            )
            .is_some();
        window.set_cursor_style(
            if over_link {
                gpui::CursorStyle::PointingHand
            } else {
                gpui::CursorStyle::IBeam
            },
            hitbox,
        );

        let block = self.block;
        let model = self.model.clone();
        let hitbox = hitbox.clone();
        let down_hitbox = hitbox.clone();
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
                    || !down_hitbox.is_hovered(window)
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
        let links = self.links.clone();
        let on_link = self.on_link.clone();
        let text_len = self.text.len();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                // A click is a press and a release at the same place: the selection is still
                // a caret in this block. A drag that selected text does not open the link.
                let was_click = model.read(cx).selection.is_some_and(|s| {
                    s.anchor == s.head && s.head.block == block && s.head.offset <= text_len
                });
                model.update(cx, |m, _| m.dragging = false);
                if was_click
                    && hitbox.is_hovered(window)
                    && let Ok(i) = layout.index_for_position(event.position)
                    && let Some(url) = link_at(&links, i)
                {
                    match &on_link {
                        Some(handler) => handler(url, window, cx),
                        None => {
                            crate::host::open_url(cx, url);
                        }
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{Host, HostGlobal};
    use crate::theme::Theme;
    use futures::future::LocalBoxFuture;
    use gpui::{
        AppContext as _, Context, InteractiveElement, IntoElement, Modifiers, ParentElement,
        Render, Styled, TestAppContext, div, point,
    };
    use perry_client_core::{ClientStore, ServerId};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn a_link_is_found_by_the_index() {
        let links = vec![(4..9, "https://a.test".to_owned())];
        assert_eq!(link_at(&links, 4), Some("https://a.test"));
        assert_eq!(link_at(&links, 8), Some("https://a.test"));
        assert_eq!(link_at(&links, 9), None);
        assert_eq!(link_at(&links, 0), None);
    }

    #[derive(Default)]
    struct Opened(RefCell<Vec<String>>);

    struct RecordingHost(Rc<Opened>);

    impl Host for RecordingHost {
        fn sign_in(
            &self,
            _: ClientStore,
            _: ServerId,
        ) -> LocalBoxFuture<'static, perry_client_core::Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn open_url(&self, url: &str) {
            self.0.0.borrow_mut().push(url.to_owned());
        }
    }

    /// A view with one text: "docs and more". "docs" is a link.
    struct Probe {
        model: Entity<SelectionModel>,
        url: &'static str,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().p_4().child(
                div().debug_selector(|| "probe-text".to_owned()).child(
                    SelectableText::new(self.model.clone(), 0, "docs and more", vec![], vec![])
                        .with_links(vec![(0..4, self.url.to_owned())]),
                ),
            )
        }
    }

    fn click_at(
        url: &'static str,
        dx: f32,
        drag_to: Option<f32>,
        cx: &mut TestAppContext,
    ) -> Vec<String> {
        let opened = Rc::new(Opened::default());
        let host = Rc::clone(&opened);
        cx.update(|cx| {
            cx.set_global(Theme::light());
            cx.set_global(HostGlobal(Rc::new(RecordingHost(host))));
        });
        let (_, cx) = cx.add_window_view(|_, cx| Probe {
            model: cx.new(|_| SelectionModel::default()),
            url,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let b = cx.debug_bounds("probe-text").unwrap();
        let y = b.origin.y + b.size.height / 2.;
        let from = point(b.origin.x + px(dx), y);
        match drag_to {
            None => cx.simulate_click(from, Modifiers::none()),
            Some(to) => {
                cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
                cx.simulate_mouse_move(
                    point(b.origin.x + px(to), y),
                    MouseButton::Left,
                    Modifiers::none(),
                );
                cx.simulate_mouse_up(
                    point(b.origin.x + px(to), y),
                    MouseButton::Left,
                    Modifiers::none(),
                );
            }
        }
        opened.0.take()
    }

    #[gpui::test]
    fn a_click_on_a_link_opens_it_with_the_host(cx: &mut TestAppContext) {
        assert_eq!(
            click_at("https://a.test/x", 4., None, cx),
            ["https://a.test/x"]
        );
    }

    #[gpui::test]
    fn a_click_outside_the_link_and_a_drag_do_not_open_it(cx: &mut TestAppContext) {
        assert!(click_at("https://a.test/x", 60., None, cx).is_empty());
        assert!(click_at("https://a.test/x", 2., Some(40.), cx).is_empty());
    }

    #[gpui::test]
    fn only_web_and_mail_links_open(cx: &mut TestAppContext) {
        assert!(click_at("file:///etc/passwd", 4., None, cx).is_empty());
        assert!(click_at("javascript:alert(1)", 4., None, cx).is_empty());
        assert_eq!(
            click_at("mailto:a@b.test", 4., None, cx),
            ["mailto:a@b.test"]
        );
    }
}
