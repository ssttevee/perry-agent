//! Headless tests of the lazy history (WI-137). The real views and the real client store run
//! against the fixture server, which pages the entries of the long session.

use super::draft_tests::{Rig, wait_for};
use super::session::SessionPane;
use super::shell::PerryApp;
use gpui::{
    Entity, ScrollDelta, ScrollEvent, TestAppContext, TouchPhase, VisualTestContext, point, px,
};
use perry_client_core::SessionKey;

fn start(cx: &mut TestAppContext) -> (Rig, Entity<PerryApp>, SessionKey, &mut VisualTestContext) {
    // 800 entries (the long session) in pages of 100.
    let rig = Rig::start(cx, |f| f.set_entries_page_size(Some(100)));
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(px(1400.), px(900.)));
    wait_for(cx, "the sessions", |cx| {
        app.read_with(cx, |app, cx| {
            app.test_model()
                .read(cx)
                .snapshot
                .servers
                .iter()
                .any(|s| !s.sessions.is_empty())
        })
    });
    let key = app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        let server = &snap.servers[0];
        let session = server
            .sessions
            .iter()
            .find(|s| s.title.as_deref() == Some("Long session"))
            .expect("the long session");
        SessionKey::new(server.id, session.id)
    });
    app.update_in(cx, |app, window, cx| app.open_session(key, window, cx));
    wait_for(cx, "the rows", |cx| {
        pane(&app, cx).read_with(cx, |p, _| !p.transcript().rows.is_empty())
    });
    (rig, app, key, cx)
}

fn pane(app: &Entity<PerryApp>, cx: &mut VisualTestContext) -> Entity<SessionPane> {
    app.read_with(cx, |app, _| app.pane().cloned())
        .expect("the pane")
}

/// Scroll the list up with wheel steps until the top row is in view, and one more step. The
/// list gives the handler the rows in view before a step, so the step at the top is the one
/// that loads the older page. The rows that were not drawn yet have no height, so one step
/// does not reach the top.
fn scroll_to_top(app: &Entity<PerryApp>, cx: &mut VisualTestContext) {
    for _ in 0..60 {
        cx.simulate_event(ScrollEvent {
            position: point(px(700.), px(400.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(1_000_000.))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if pane(app, cx).read_with(cx, |p, _| p.test_scroll_top().item_ix) == 0 {
            break;
        }
    }
    cx.simulate_event(ScrollEvent {
        position: point(px(700.), px(400.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(1_000_000.))),
        modifiers: Default::default(),
        touch_phase: TouchPhase::Moved,
        source: Default::default(),
    });
}

fn messages(rig: &Rig, key: SessionKey) -> usize {
    rig.store.session_view(key).map_or(0, |v| v.messages.len())
}

#[gpui::test]
async fn the_session_opens_with_the_newest_page_and_older_pages_load_on_scroll(
    cx: &mut TestAppContext,
) {
    let (rig, app, key, cx) = start(cx);
    // Only the newest page is in the view, and the bar offers the older ones.
    wait_for(cx, "the page", |_| messages(&rig, key) == 100);
    assert_eq!(rig.fixture.entries_requests(), vec![None]);
    assert_eq!(
        pane(&app, cx).read_with(cx, |p, cx| p.test_older(cx)),
        (true, false, false)
    );
    assert!(cx.debug_bounds("older-bar").is_some());
    // The newest message is in view: the list follows the end, and it is not at the top.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let (following, top) = pane(&app, cx).read_with(cx, |p, _| {
        (p.test_following_tail(), p.test_scroll_top().item_ix)
    });
    assert!(following && top > 0, "following {following}, top {top}");
    let rows_before = pane(&app, cx).read_with(cx, |p, _| p.transcript().rows.len());

    // The user scrolls to the top: the next older page loads and goes before the rows.
    scroll_to_top(&app, cx);
    wait_for(cx, "the second page", |_| messages(&rig, key) == 200);
    // The pane builds the rows after the store notifies. Wait for them.
    wait_for(cx, "the new rows", |cx| {
        pane(&app, cx).read_with(cx, |p, _| p.transcript().rows.len() > rows_before)
    });
    let requests = rig.fixture.entries_requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].is_some(), "the second request has a cursor");
    let (rows_after, top) = pane(&app, cx).read_with(cx, |p, _| {
        (p.transcript().rows.len(), p.test_scroll_top().item_ix)
    });
    assert!(rows_after > rows_before);
    // The list keeps the position: the rows that the user read are now after the new rows.
    assert!(
        top + 1 >= rows_after - rows_before && top > 0,
        "top {top}, new rows {}",
        rows_after - rows_before
    );

    // The user goes on: all pages load, and the bar goes away.
    for _ in 0..8 {
        if messages(&rig, key) == 800 {
            break;
        }
        let have = messages(&rig, key);
        scroll_to_top(&app, cx);
        wait_for(cx, "the next page", |_| messages(&rig, key) > have);
    }
    assert_eq!(messages(&rig, key), 800);
    assert_eq!(rig.fixture.entries_requests().len(), 8);
    wait_for(cx, "no bar", |cx| cx.debug_bounds("older-bar").is_none());
    assert_eq!(
        pane(&app, cx).read_with(cx, |p, cx| p.test_older(cx)),
        (false, false, false)
    );
    // More scrolling asks for nothing.
    scroll_to_top(&app, cx);
    cx.run_until_parked();
    assert_eq!(rig.fixture.entries_requests().len(), 8);
    rig.store.shutdown();
}

#[gpui::test]
async fn a_click_on_the_bar_loads_an_older_page(cx: &mut TestAppContext) {
    let (rig, _app, key, cx) = start(cx);
    wait_for(cx, "the page", |_| messages(&rig, key) == 100);
    let bounds = cx.debug_bounds("older-bar").expect("the bar");
    cx.simulate_click(bounds.center(), Default::default());
    wait_for(cx, "the second page", |_| messages(&rig, key) == 200);
    rig.store.shutdown();
}
