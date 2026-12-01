//! Headless tests of the restart recovery in the UI (WI-112): the bar of a stopped turn, the
//! "Continue" button and the workspace setting. They run against the fixture server.

use super::draft_tests::{Rig, wait_for};
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use serde_json::json;

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn interruption(state: &str) -> serde_json::Value {
    json!({"at": "2026-01-01T00:00:00Z", "reason": "restart", "waiting_ui": false,
           "continue_state": state})
}

/// Open the first session and make it a turn that a restart stopped.
fn open_interrupted<'a>(
    rig: &Rig,
    cx: &'a mut TestAppContext,
    state: &str,
) -> (
    gpui::Entity<crate::views::shell::PerryApp>,
    SessionKey,
    &'a mut VisualTestContext,
) {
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
        SessionKey::new(snap.servers[0].id, snap.servers[0].sessions[0].id)
    });
    app.update_in(cx, |app, window, cx| app.open_session(key, window, cx));
    wait_for(cx, "the pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    rig.fixture
        .interrupt_session(&key.id.to_string(), interruption(state));
    wait_for(cx, "the stopped status", |cx| {
        cx.run_until_parked();
        cx.debug_bounds("interruption-bar").is_some()
    });
    (app, key, cx)
}

#[gpui::test]
async fn a_turn_that_waits_for_the_continue_has_no_button(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let (_app, _key, cx) = open_interrupted(&rig, cx, "pending");
    assert!(cx.debug_bounds("interruption-bar").is_some());
    assert!(cx.debug_bounds("continue-turn").is_none());
}

#[gpui::test]
async fn the_continue_button_continues_a_turn_that_the_server_did_not_continue(
    cx: &mut TestAppContext,
) {
    let rig = Rig::start(cx, |_| {});
    let (_app, key, cx) = open_interrupted(&rig, cx, "manual");
    assert!(cx.debug_bounds("continue-turn").is_some());
    click(cx, "continue-turn");
    wait_for(cx, "the continue call", |_| {
        rig.fixture.continued() == vec![key.id.to_string()]
    });
    // The session runs again, so the bar goes away.
    wait_for(cx, "the bar goes", |cx| {
        cx.run_until_parked();
        cx.debug_bounds("interruption-bar").is_none()
    });
}

#[test]
fn the_text_names_the_cause_and_the_state() {
    use super::session::interruption_text;
    use perry_protocol::{ContinueState, InterruptReason, SessionInterruption};
    let make = |reason, continue_state| SessionInterruption {
        at: "2026-01-01T00:00:00Z".into(),
        reason,
        waiting_ui: false,
        continue_state,
    };
    let (title, detail) = interruption_text(&make(InterruptReason::Restart, ContinueState::Manual));
    assert_eq!(title, "Stopped by a restart");
    assert!(detail.contains("did not continue"));
    let (title, _) = interruption_text(&make(InterruptReason::ProcessExit, ContinueState::Pending));
    assert!(title.contains("process exited"));
}
