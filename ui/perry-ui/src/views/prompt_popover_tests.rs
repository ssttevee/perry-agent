//! Headless tests of the prompt box popovers, the thread links and the viewer note (WI-075).

use super::draft_tests::{Rig, wait_for};
use super::session::SessionPane;
use super::shell::PerryApp;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use perry_protocol::SessionId;

pub(super) struct Setup {
    pub rig: Rig,
    pub app: Entity<PerryApp>,
    pub key: SessionKey,
}

pub(super) fn has(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
        .is_some()
}

pub(super) fn click(cx: &mut VisualTestContext, selector: &str) {
    let bounds = cx
        .debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

pub(super) fn start(
    cx: &mut TestAppContext,
    setup: impl FnOnce(&perry_fixture::FixtureServer),
) -> (Setup, &mut VisualTestContext) {
    let rig = Rig::start(cx, setup);
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
    wait_for(cx, "the sessions", |cx| {
        app.read_with(cx, |app, cx| {
            app.test_model()
                .read(cx)
                .snapshot
                .servers
                .iter()
                .any(|s| s.sessions.len() > 1)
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
    wait_for(cx, "the pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    (Setup { rig, app, key }, cx)
}

pub(super) fn pane(s: &Setup, cx: &mut VisualTestContext) -> Entity<SessionPane> {
    s.app
        .read_with(cx, |app, _| app.pane().cloned())
        .expect("the pane")
}

/// Another session of the same workspace.
fn other_session(s: &Setup, cx: &mut VisualTestContext) -> SessionId {
    s.app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        let me = snap.session(s.key).unwrap().workspace_id;
        snap.servers[0]
            .sessions
            .iter()
            .find(|x| x.id != s.key.id && x.workspace_id == me && x.archived_at.is_none())
            .expect("another session")
            .id
    })
}

fn transcript_height(cx: &mut VisualTestContext) -> gpui::Pixels {
    cx.debug_bounds("transcript-area")
        .expect("the transcript")
        .size
        .height
}

#[gpui::test]
async fn the_model_popover_floats_and_does_not_change_the_transcript(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |_| {});
    wait_for(cx, "the prompt box", |cx| has(cx, "model-picker"));
    let before = transcript_height(cx);
    click(cx, "model-picker");
    assert!(has(cx, "model-popover"));
    assert!(has(cx, "model-picker-panel"));
    assert_eq!(transcript_height(cx), before);
    // The popover is above the card: its bottom is over the top of the prompt box.
    let pop = cx.debug_bounds("model-popover").unwrap();
    let send = cx.debug_bounds("send").unwrap();
    assert!(pop.bottom() <= send.top());
    // The chip again, or a click outside, closes it.
    click(cx, "popover-backdrop");
    assert!(!has(cx, "model-popover"));
    assert_eq!(transcript_height(cx), before);
    s.rig.store.shutdown();
}

#[gpui::test]
async fn a_click_outside_escape_and_a_loss_of_focus_close_the_popovers(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |_| {});
    wait_for(cx, "the prompt box", |cx| has(cx, "model-picker"));
    // A click on the transcript.
    click(cx, "model-picker");
    assert!(has(cx, "model-popover"));
    let area = cx.debug_bounds("transcript-area").unwrap();
    cx.simulate_click(
        area.origin + gpui::point(gpui::px(20.), gpui::px(20.)),
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(!has(cx, "model-popover"));
    // Escape.
    click(cx, "link-thread");
    assert!(has(cx, "links-popover"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!has(cx, "links-popover"));
    // A move of the focus out of the popover. GPUI sends focus events only to an active window.
    cx.update(|window, _| window.activate_window());
    click(cx, "model-picker");
    assert!(has(cx, "model-popover"));
    let p = pane(&s, cx);
    let inside = p.update_in(cx, |p, window, cx| p.test_popover_focus(window, cx));
    assert!(inside, "the focus is in the popover");
    p.update_in(cx, |p, window, cx| p.test_focus_input(window, cx));
    // The loss of the focus shows in one frame, and the close in the next one.
    wait_for(cx, "the popover to close", |cx| !has(cx, "model-popover"));
    // A pick inside the popover does not close it by a loss of the focus.
    click(cx, "model-picker");
    wait_for(cx, "the model rows", |cx| has(cx, "model-row-deep/d1"));
    assert!(has(cx, "model-popover"));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn the_link_popover_adds_a_chip_that_the_x_removes(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |_| {});
    wait_for(cx, "the prompt box", |cx| has(cx, "link-thread"));
    let other = other_session(&s, cx);
    let before = transcript_height(cx);
    click(cx, "link-thread");
    assert!(has(cx, "links-popover"));
    assert_eq!(transcript_height(cx), before);
    let row = format!("thread-row-{other}");
    assert!(has(cx, &row), "the thread is in the list");
    // The session itself is not in the list.
    assert!(!has(cx, &format!("thread-row-{}", s.key.id)));
    click(cx, &row);
    assert!(!has(cx, "links-popover"));
    assert_eq!(s.rig.store.pending_links(s.key), vec![other]);
    let chip = format!("link-chip-{other}");
    assert!(has(cx, &chip));
    click(cx, &format!("link-remove-{other}"));
    assert!(s.rig.store.pending_links(s.key).is_empty());
    assert!(!has(cx, &chip));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn a_link_chip_goes_with_the_prompt(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |_| {});
    wait_for(cx, "the prompt box", |cx| has(cx, "link-thread"));
    let other = other_session(&s, cx);
    click(cx, "link-thread");
    click(cx, &format!("thread-row-{other}"));
    let p = pane(&s, cx);
    p.update_in(cx, |p, window, cx| {
        p.test_set_text("look at the other thread", window, cx);
        p.test_send(window, cx);
    });
    wait_for(cx, "the request", |_| {
        !s.rig.fixture.prompt_bodies().is_empty()
    });
    let body = s.rig.fixture.prompt_bodies().pop().unwrap();
    assert_eq!(body["links"][0], other.to_string());
    wait_for(cx, "the chip to go", |_| {
        s.rig.store.pending_links(s.key).is_empty()
    });
    s.rig.store.shutdown();
}

#[gpui::test]
async fn the_link_search_filters_and_the_keys_pick(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |_| {});
    wait_for(cx, "the prompt box", |cx| has(cx, "link-thread"));
    let other = other_session(&s, cx);
    click(cx, "link-thread");
    // No thread has this text.
    let picker = pane(&s, cx).read_with(cx, |p, cx| p.test_link_picker(cx));
    picker.update_in(cx, |p, window, cx| {
        p.test_set_filter("zzzz-no-match", window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(!has(cx, &format!("thread-row-{other}")));
    picker.update_in(cx, |p, window, cx| p.test_set_filter("", window, cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // Down selects the first row and Enter picks it.
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(s.rig.store.pending_links(s.key).len(), 1);
    assert!(!has(cx, "links-popover"));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn a_merge_back_link_shows_as_a_chip(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |_| {});
    let other = other_session(&s, cx);
    // The side chat "Merge back" adds the link to the store. The chip follows.
    s.rig.store.add_pending_link(s.key, other);
    wait_for(cx, "the chip", |cx| has(cx, &format!("link-chip-{other}")));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn a_viewer_sees_a_note_and_no_prompt_box(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |f| f.set_role(Some("viewer")));
    wait_for(cx, "the note", |cx| has(cx, "viewer-note"));
    assert!(!has(cx, "send"));
    assert!(!has(cx, "model-picker"));
    assert!(!has(cx, "link-thread"));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn an_editor_has_the_prompt_box(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |f| f.set_role(Some("editor")));
    wait_for(cx, "the prompt box", |cx| has(cx, "send"));
    assert!(!has(cx, "viewer-note"));
    s.rig.store.shutdown();
}
