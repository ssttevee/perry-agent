//! Headless test of the "Make first commit" repair in the draft session. It runs the real draft
//! pane with the real client store against the fixture server on 127.0.0.1.

use super::draft::{DraftEvent, DraftPane};
use super::draft_tests::{Rig, wait_for};
use gpui::TestAppContext;
use perry_protocol::SessionMode;
use std::sync::{Arc, Mutex};

#[gpui::test]
async fn a_project_without_a_commit_can_be_repaired_in_the_draft(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |f| f.set_project_unborn(1, true));
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let created = Arc::new(Mutex::new(0));
    let c = created.clone();
    cx.update(|_, cx| {
        cx.subscribe(&draft, move |_, event: &DraftEvent, _| {
            if matches!(event, DraftEvent::Created { .. }) {
                *c.lock().unwrap() += 1;
            }
        })
        .detach();
    });

    // The worktree session fails with the hint. The draft offers the repair and keeps the text.
    draft.update(cx, |d, cx| d.test_send("Fix it", cx));
    wait_for(cx, "the error", |cx| {
        draft.read_with(cx, |d, _| d.test_error().is_some())
    });
    draft.read_with(cx, |d, _| {
        let error = d.test_error().unwrap();
        assert!(error.contains("does not name a commit"), "{error}");
        assert!(error.contains("first commit"), "{error}");
        assert!(d.test_repair_offered());
    });
    assert_eq!(*created.lock().unwrap(), 0);

    // Another project has no offer.
    let other = rig.project(cx, 1);
    draft.update(cx, |d, cx| d.test_set_project(other, cx));
    assert!(!draft.read_with(cx, |d, _| d.test_repair_offered()));
    let first = rig.project(cx, 0);
    draft.update(cx, |d, cx| d.test_set_project(first, cx));
    draft.update(cx, |d, cx| d.test_send("Fix it", cx));
    wait_for(cx, "the second error", |cx| {
        draft.read_with(cx, |d, _| d.test_repair_offered() && !d.test_busy())
    });

    // A project change during a request is ignored. The offer stays with its project.
    draft.update(cx, |d, cx| {
        d.test_send("Fix it", cx);
        d.test_set_project(other, cx);
        assert_eq!(d.project(), Some(first));
    });
    wait_for(cx, "the third error", |cx| {
        draft.read_with(cx, |d, _| d.test_repair_offered() && !d.test_busy())
    });

    // A mode change clears the offer. The local mode needs no base.
    draft.update(cx, |d, cx| d.test_set_mode(SessionMode::Checkout, cx));
    assert!(!draft.read_with(cx, |d, _| d.test_repair_offered()));
    draft.update(cx, |d, cx| d.test_set_mode(SessionMode::Worktree, cx));
    draft.update(cx, |d, cx| d.test_send("Fix it", cx));
    wait_for(cx, "the fourth error", |cx| {
        draft.read_with(cx, |d, _| d.test_repair_offered() && !d.test_busy())
    });

    // The repair makes the commit. The user can send at once.
    draft.update(cx, |d, cx| d.test_make_first_commit(cx));
    wait_for(cx, "the repair", |cx| {
        draft.read_with(cx, |d, _| d.test_notice().is_some())
    });
    assert!(!rig.fixture.project_is_unborn(1));
    draft.read_with(cx, |d, _| {
        assert!(!d.test_repair_offered());
        assert!(d.test_error().is_none());
    });
    draft.update(cx, |d, cx| d.test_send("Fix it", cx));
    wait_for(cx, "the session", |_| *created.lock().unwrap() == 1);
    // All tries used the same request id.
    let ids: Vec<_> = rig
        .fixture
        .creates()
        .iter()
        .map(|c| c["client_request_id"].clone())
        .collect();
    assert!(ids.iter().all(|i| *i == ids[0] && i.is_string()), "{ids:?}");
    rig.store.shutdown();
    let _: Option<&DraftPane> = None;
}
