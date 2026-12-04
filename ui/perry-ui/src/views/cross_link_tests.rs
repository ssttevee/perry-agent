//! Headless tests of thread links across workspaces (WI-148, design v9 section 10.4): the
//! groups of the link picker, the chips with the workspace name, the refresh on a link event,
//! an old server and the errors of the server. The fixture has the workspace "Fabrum" (number
//! 2) with the session "Button spec" (number 40). A link joins it to the fixture workspace.

use super::draft_tests::wait_for;
use super::prompt_popover_tests::{Setup, click, has, pane, start};
use crate::model::transcript::Row;
use gpui::{TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use perry_fixture::FixtureServer;
use perry_protocol::SessionId;

const TARGET: u64 = 40;

fn target() -> SessionId {
    FixtureServer::session_id(TARGET).parse().unwrap()
}

/// The workspace Fabrum with one session, and optionally a link to it.
fn fabrum(f: &FixtureServer, linked: bool) {
    f.add_session_in(TARGET, 2, "Button spec", "2026-03-01T00:00:00Z");
    f.add_other_workspace(2, "Fabrum", Some("owner"));
    if linked {
        f.add_link(2);
    }
}

fn own_session(s: &Setup, cx: &mut VisualTestContext) -> SessionId {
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

fn open_picker(cx: &mut VisualTestContext) {
    wait_for(cx, "the prompt box", |cx| has(cx, "link-thread"));
    click(cx, "link-thread");
    assert!(has(cx, "links-popover"));
}

fn filter(s: &Setup, text: &str, cx: &mut VisualTestContext) {
    let picker = pane(s, cx).read_with(cx, |p, cx| p.test_link_picker(cx));
    picker.update_in(cx, |p, window, cx| p.test_set_filter(text, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn open_key(s: &Setup, cx: &mut VisualTestContext) -> Option<SessionKey> {
    s.app
        .read_with(cx, |app, cx| app.pane().map(|p| p.read(cx).key()))
}

fn target_row() -> String {
    format!("thread-row-{}", target())
}

#[gpui::test]
async fn the_picker_lists_the_own_workspace_first_and_then_each_linked_workspace(
    cx: &mut TestAppContext,
) {
    let (s, cx) = start(cx, |f| fabrum(f, true));
    open_picker(cx);
    let own = format!("thread-row-{}", own_session(&s, cx));
    wait_for(cx, "the linked group", |cx| has(cx, &target_row()));
    assert!(has(cx, "thread-group-Fabrum"));
    assert!(has(cx, &own));
    let y = |cx: &mut VisualTestContext, sel: &str| {
        cx.debug_bounds(Box::leak(sel.to_owned().into_boxed_str()))
            .unwrap()
            .origin
            .y
    };
    assert!(y(cx, &own) < y(cx, "thread-group-Fabrum"));
    assert!(y(cx, "thread-group-Fabrum") < y(cx, &target_row()));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn the_search_and_the_keys_work_over_all_groups(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |f| fabrum(f, true));
    open_picker(cx);
    let own = format!("thread-row-{}", own_session(&s, cx));
    wait_for(cx, "the linked group", |cx| has(cx, &target_row()));
    // The search matches the linked thread only: the own rows and the own heading go.
    filter(&s, "button", cx);
    assert!(has(cx, &target_row()));
    assert!(!has(cx, &own));
    // Down selects the first row, which is the linked thread. Enter picks it.
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let entries = s.rig.store.pending_link_entries(s.key);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, target());
    assert_eq!(entries[0].workspace.as_ref().unwrap().name, "Fabrum");
    assert!(!has(cx, "links-popover"));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn a_chip_of_another_workspace_shows_the_workspace_and_a_click_opens_the_thread(
    cx: &mut TestAppContext,
) {
    let (s, cx) = start(cx, |f| fabrum(f, true));
    open_picker(cx);
    wait_for(cx, "the linked group", |cx| has(cx, &target_row()));
    click(cx, &target_row());
    let p = pane(&s, cx);
    assert_eq!(
        p.read_with(cx, |p, cx| p.test_link_chip_labels(cx)),
        vec!["Fabrum / Button spec".to_owned()]
    );
    // A click on the chip opens the thread, because the client knows it.
    let chip = format!("link-chip-open-{}", target());
    wait_for(cx, "the chip", |cx| has(cx, &chip));
    click(cx, &chip);
    let want = SessionKey::new(s.key.server, target());
    wait_for(cx, "the target", |cx| open_key(&s, cx) == Some(want));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn a_cross_workspace_link_goes_with_the_prompt_and_the_stored_chip_names_the_workspace(
    cx: &mut TestAppContext,
) {
    let (s, cx) = start(cx, |f| fabrum(f, true));
    open_picker(cx);
    wait_for(cx, "the linked group", |cx| has(cx, &target_row()));
    click(cx, &target_row());
    let p = pane(&s, cx);
    p.update_in(cx, |p, window, cx| {
        p.test_set_text("please look", window, cx);
        p.test_send(window, cx);
    });
    wait_for(cx, "the request", |_| {
        !s.rig.fixture.prompt_bodies().is_empty()
    });
    // The request has the id only.
    let body = s.rig.fixture.prompt_bodies().pop().unwrap();
    assert_eq!(body["links"], serde_json::json!([target().to_string()]));
    wait_for(cx, "the chip to go", |_| {
        s.rig.store.pending_link_entries(s.key).is_empty()
    });
    // The server tells the workspace in `Session.links` (design v9 section 10.2).
    wait_for(cx, "the stored link", |cx| {
        s.app.read_with(cx, |app, cx| {
            app.test_model()
                .read(cx)
                .snapshot
                .session(s.key)
                .is_some_and(|x| {
                    x.links
                        .iter()
                        .any(|l| l.id == target() && l.workspace_name.as_deref() == Some("Fabrum"))
                })
        })
    });
    // The transcript row of the links has a chip for the target. A click opens it.
    let row = |cx: &mut VisualTestContext| {
        p.read_with(cx, |p, _| {
            p.transcript().rows.iter().position(|r| {
                matches!(r, Row::Custom { custom_type, .. } if custom_type == "perry-thread-links")
            })
        })
    };
    wait_for(cx, "the links row", |cx| row(cx).is_some());
    let ix = row(cx).unwrap();
    let chip = format!("link-chip-{ix}-0");
    wait_for(cx, "the chip", |cx| has(cx, &chip));
    click(cx, &chip);
    let want = SessionKey::new(s.key.server, target());
    wait_for(cx, "the target", |cx| open_key(&s, cx) == Some(want));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn a_link_event_changes_the_open_picker(cx: &mut TestAppContext) {
    // The workspace exists but no link joins it yet.
    let (s, cx) = start(cx, |f| fabrum(f, false));
    open_picker(cx);
    let own = format!("thread-row-{}", own_session(&s, cx));
    wait_for(cx, "the own rows", |cx| has(cx, &own));
    assert!(!has(cx, &target_row()));
    // Another person links the workspaces. The picker shows the group without a new open.
    s.rig.fixture.add_link(2);
    wait_for(cx, "the linked group", |cx| has(cx, &target_row()));
    s.rig.fixture.clear_links();
    wait_for(cx, "no linked group", |cx| !has(cx, &target_row()));
    assert!(has(cx, &own));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn an_old_server_has_no_linked_groups(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |f| {
        fabrum(f, true);
        f.set_links_supported(false);
    });
    open_picker(cx);
    let own = format!("thread-row-{}", own_session(&s, cx));
    wait_for(cx, "the own rows", |cx| has(cx, &own));
    cx.run_until_parked();
    assert!(!has(cx, &target_row()));
    assert!(!has(cx, "thread-group-Fabrum"));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn a_workspace_that_the_user_cannot_view_has_no_group(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |f| {
        fabrum(f, true);
        f.set_workspace_forbidden(2, true);
    });
    open_picker(cx);
    let own = format!("thread-row-{}", own_session(&s, cx));
    wait_for(cx, "the own rows", |cx| has(cx, &own));
    cx.run_until_parked();
    assert!(!has(cx, &target_row()));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn the_error_text_of_the_server_shows_and_the_link_stays(cx: &mut TestAppContext) {
    // The workspace is not linked: the server answers 400 `not_linked`.
    let (s, cx) = start(cx, |f| fabrum(f, false));
    let fabrum_ws = perry_protocol::workspace_links::LinkedWorkspace {
        id: FixtureServer::workspace_id(2).parse().unwrap(),
        name: "Fabrum".to_owned(),
        slug: "fabrum".to_owned(),
    };
    s.rig
        .store
        .add_pending_link_in(s.key, target(), Some(fabrum_ws));
    let p = pane(&s, cx);
    p.update_in(cx, |p, window, cx| {
        p.test_set_text("please look", window, cx);
        p.test_send(window, cx);
    });
    wait_for(cx, "the error", |cx| {
        p.read_with(cx, |p, _| p.test_error().is_some())
    });
    let error = p.read_with(cx, |p, _| p.test_error().unwrap().to_owned());
    assert!(error.contains("not linked"), "{error}");
    assert_eq!(s.rig.store.pending_links(s.key), vec![target()]);
    s.rig.store.shutdown();
}

#[gpui::test]
async fn the_draft_keeps_the_workspace_of_a_link_when_the_first_prompt_fails(
    cx: &mut TestAppContext,
) {
    use perry_fixture::FailCreate;
    let (s, cx) = start(cx, |f| fabrum(f, true));
    s.app
        .update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
    wait_for(cx, "the draft", |cx| {
        s.app.read_with(cx, |app, _| app.draft_pane().is_some())
    });
    let draft = s
        .app
        .read_with(cx, |app, _| app.draft_pane().cloned().unwrap());
    wait_for(cx, "the prompt box", |cx| has(cx, "link-thread"));
    click(cx, "link-thread");
    wait_for(cx, "the linked group", |cx| has(cx, &target_row()));
    click(cx, &target_row());
    assert_eq!(
        draft.read_with(cx, |d, cx| d.test_link_chip_labels(cx)),
        vec!["Fabrum / Button spec".to_owned()]
    );
    draft.update_in(cx, |d, window, cx| d.test_set_text("go", window, cx));
    s.rig.fixture.fail_next_create(FailCreate::PromptError);
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the session pane", |cx| {
        s.app.read_with(cx, |app, _| app.pane().is_some())
    });
    let key = pane(&s, cx).read_with(cx, |p, _| p.test_key());
    let entries = s.rig.store.pending_link_entries(key);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].workspace.as_ref().unwrap().name, "Fabrum");
    s.rig.store.shutdown();
}
