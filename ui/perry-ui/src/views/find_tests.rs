//! Headless tests of the find bar and the rows of WI-076. They run the real views with the real
//! client store against the fixture server.

use super::draft_tests::{Rig, wait_for};
use super::session::SessionPane;
use super::shell::PerryApp;
use gpui::{Entity, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;

fn start(cx: &mut TestAppContext) -> (Rig, Entity<PerryApp>, &mut VisualTestContext) {
    let rig = Rig::start(cx, |_| {});
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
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
            .find(|s| s.title.as_deref() == Some("Fix the build"))
            .expect("the first session");
        SessionKey::new(server.id, session.id)
    });
    app.update_in(cx, |app, window, cx| app.open_session(key, window, cx));
    wait_for(cx, "the rows", |cx| {
        pane(&app, cx).read_with(cx, |p, _| p.transcript().rows.len() >= 2)
    });
    (rig, app, cx)
}

fn pane(app: &Entity<PerryApp>, cx: &mut VisualTestContext) -> Entity<SessionPane> {
    app.read_with(cx, |app, _| app.pane().cloned())
        .expect("the pane")
}

fn find_state(app: &Entity<PerryApp>, cx: &mut VisualTestContext) -> (bool, usize, Option<usize>) {
    pane(app, cx).read_with(cx, |p, _| p.test_find())
}

#[gpui::test]
async fn ctrl_f_opens_enter_moves_and_escape_closes(cx: &mut TestAppContext) {
    let (_rig, app, cx) = start(cx);
    // The focus is in the prompt box.
    pane(&app, cx).update_in(cx, |p, window, cx| p.test_focus_input(window, cx));
    assert!(!find_state(&app, cx).0);
    cx.simulate_keystrokes("secondary-f");
    assert!(find_state(&app, cx).0, "the bar opens");
    assert!(cx.debug_bounds("find-bar").is_some());
    // The query "l" is in "fails", "Please" and "look" (twice) at least.
    pane(&app, cx).update_in(cx, |p, window, cx| p.test_find_query("l", window, cx));
    cx.run_until_parked();
    let (_, count, current) = find_state(&app, cx);
    assert!(count >= 4, "{count}");
    assert_eq!(current, Some(0));
    cx.simulate_keystrokes("enter");
    assert_eq!(find_state(&app, cx).2, Some(1));
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(find_state(&app, cx).2, Some(0));
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(find_state(&app, cx).2, Some(count - 1), "it wraps");
    cx.simulate_keystrokes("escape");
    let (open, count, current) = find_state(&app, cx);
    assert!(!open);
    assert_eq!((count, current), (0, None));
    assert!(cx.debug_bounds("find-bar").is_none());
}

#[gpui::test]
async fn a_query_with_no_match_shows_zero_of_zero(cx: &mut TestAppContext) {
    let (_rig, app, cx) = start(cx);
    pane(&app, cx).update_in(cx, |p, window, cx| p.test_focus_input(window, cx));
    cx.simulate_keystrokes("secondary-f");
    pane(&app, cx).update_in(cx, |p, window, cx| p.test_find_query("zzzqqq", window, cx));
    cx.run_until_parked();
    let (open, count, current) = find_state(&app, cx);
    assert!(open);
    assert_eq!((count, current), (0, None));
}

#[gpui::test]
async fn the_gap_under_a_user_bubble_is_six_pixels(_cx: &mut TestAppContext) {
    assert_eq!(super::session::USER_ACTIONS_GAP, 6.);
}
