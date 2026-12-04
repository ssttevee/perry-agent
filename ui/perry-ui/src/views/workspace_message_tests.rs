//! Headless tests of the row of a message from a linked workspace (WI-144). The fixture makes
//! the message when a prompt contains "workspace message". The sender is session "Write the
//! guide" unless a test sets other details.

use super::draft_tests::{Rig, wait_for};
use super::shell::PerryApp;
use crate::model::transcript::Row;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use serde_json::json;

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn key_by_title(app: &Entity<PerryApp>, cx: &mut VisualTestContext, title: &str) -> SessionKey {
    app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        let server = &snap.servers[0];
        let s = server
            .sessions
            .iter()
            .find(|s| s.title.as_deref() == Some(title))
            .unwrap_or_else(|| panic!("no session {title}"));
        SessionKey::new(server.id, s.id)
    })
}

/// Open "Fix the build", send the prompt and return the index of the workspace message row.
fn start(
    cx: &mut TestAppContext,
    setup: impl FnOnce(&perry_fixture::FixtureServer),
) -> (
    Rig,
    Entity<PerryApp>,
    &mut VisualTestContext,
    SessionKey,
    usize,
) {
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
                .any(|s| s.sessions.len() >= 3)
        })
    });
    let main = key_by_title(&app, cx, "Fix the build");
    app.update_in(cx, |app, window, cx| app.open_session(main, window, cx));
    wait_for(cx, "the pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    let pane = app.read_with(cx, |app, _| app.pane().cloned()).unwrap();
    pane.update_in(cx, |p, window, cx| {
        p.test_set_text("workspace message", window, cx);
        p.test_send(window, cx);
    });
    let row = |cx: &mut VisualTestContext| {
        pane.read_with(cx, |p, _| {
            p.transcript().rows.iter().position(|r| {
                matches!(r, Row::Custom { custom_type, .. } if custom_type == "perry-workspace-message")
            })
        })
    };
    wait_for(cx, "the message row", |cx| row(cx).is_some());
    let ix = row(cx).unwrap();
    (rig, app, cx, main, ix)
}

fn open_key(app: &Entity<PerryApp>, cx: &mut VisualTestContext) -> Option<SessionKey> {
    app.read_with(cx, |app, cx| app.pane().map(|p| p.read(cx).key()))
}

#[gpui::test]
async fn a_message_from_a_linked_workspace_has_a_header_that_opens_the_sender(
    cx: &mut TestAppContext,
) {
    let (rig, app, cx, main, ix) = start(cx, |f| {
        f.add_other_workspace(2, "Fabrum", Some("owner"));
    });
    let sender = key_by_title(&app, cx, "Write the guide");
    let header: &'static str = Box::leak(format!("workspace-message-header-{ix}").into_boxed_str());
    wait_for(cx, "the header", |cx| cx.debug_bounds(header).is_some());
    assert_eq!(open_key(&app, cx), Some(main));
    click(cx, header);
    wait_for(cx, "the sender session", |cx| {
        open_key(&app, cx) == Some(sender)
    });
    rig.store.shutdown();
}

#[gpui::test]
async fn a_sender_that_the_client_does_not_know_gives_a_header_that_does_not_open(
    cx: &mut TestAppContext,
) {
    let (rig, app, cx, main, ix) = start(cx, |f| {
        f.set_workspace_message_details(json!({
            "from_workspace_id": "0190b000-0000-7000-8000-000000000002",
            "from_workspace_name": "Fabrum",
            "from_session_id": "0190b000-0000-7000-8000-000000000999",
            "from_title": "Hidden session",
        }));
    });
    let header: &'static str = Box::leak(format!("workspace-message-header-{ix}").into_boxed_str());
    wait_for(cx, "the header", |cx| cx.debug_bounds(header).is_some());
    click(cx, header);
    // The header is plain text: the open session does not change.
    assert_eq!(open_key(&app, cx), Some(main));
    rig.store.shutdown();
}

#[gpui::test]
async fn details_that_do_not_match_give_the_normal_custom_look(cx: &mut TestAppContext) {
    let (rig, _app, cx, _main, ix) = start(cx, |f| {
        f.set_workspace_message_details(json!({"from_title": "No ids"}));
    });
    let row: &'static str = Box::leak(format!("custom-row-{ix}").into_boxed_str());
    wait_for(cx, "the row", |cx| cx.debug_bounds(row).is_some());
    let header: &'static str = Box::leak(format!("workspace-message-header-{ix}").into_boxed_str());
    assert!(cx.debug_bounds(header).is_none());
    rig.store.shutdown();
}
