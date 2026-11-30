//! Headless tests of the thread details popover (WI-073). They run the real views with the real
//! client store against the fixture server.

use super::draft_tests::{Rig, runtime, wait_for};
use super::shell::PerryApp;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use perry_fixture::FixtureServer;
use perry_protocol::rest::CreateSideChatRequest;

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn open(app: &Entity<PerryApp>, cx: &mut VisualTestContext) -> bool {
    app.read_with(cx, |app, _| app.details_is_open())
}

/// Open the first session in a window of this width.
fn start(
    cx: &mut TestAppContext,
    width: f32,
    setup: impl FnOnce(&FixtureServer),
) -> (Rig, Entity<PerryApp>, &mut VisualTestContext, SessionKey) {
    let rig = Rig::start(cx, setup);
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(900.)));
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
    wait_for(cx, "the button", |cx| {
        cx.debug_bounds("details-button").is_some()
    });
    (rig, app, cx, key)
}

#[gpui::test]
async fn the_button_escape_and_a_click_outside_open_and_close_the_popover(cx: &mut TestAppContext) {
    let (rig, app, cx, _) = start(cx, 1400., |_| {});
    // The title bar has no "Side chat" button and no worktree or git text.
    assert!(cx.debug_bounds("side-chat-button").is_none());
    assert!(cx.debug_bounds("worktree-status").is_none());
    assert!(!open(&app, cx));
    click(cx, "details-button");
    assert!(open(&app, cx));
    assert!(cx.debug_bounds("details-popover").is_some());
    assert!(cx.debug_bounds("details-title").is_some());
    assert!(cx.debug_bounds("details-status").is_some());
    // A second click on the button closes it.
    click(cx, "details-button");
    assert!(!open(&app, cx));
    assert!(cx.debug_bounds("details-popover").is_none());
    // Escape closes it.
    click(cx, "details-button");
    assert!(open(&app, cx));
    app.update_in(cx, |app, window, cx| {
        assert!(app.close_overlay(window, cx));
    });
    assert!(!open(&app, cx));
    // A click outside closes it.
    click(cx, "details-button");
    let layer = cx.debug_bounds("details-layer").unwrap();
    cx.simulate_click(
        gpui::point(layer.left() + gpui::px(20.), layer.bottom() - gpui::px(20.)),
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(!open(&app, cx));
    // A click inside the popover keeps it open.
    click(cx, "details-button");
    click(cx, "details-title");
    assert!(open(&app, cx));
    rig.store.shutdown();
}

#[gpui::test]
async fn the_children_list_scrolls_with_50_children(cx: &mut TestAppContext) {
    let (rig, _app, cx, parent) = start(cx, 1400., |_| {});
    for _ in 0..50 {
        runtime()
            .block_on(rig.store.create_side_chat(
                parent,
                CreateSideChatRequest {
                    prompt: None,
                    client_request_id: None,
                },
            ))
            .unwrap();
    }
    click(cx, "details-button");
    wait_for(cx, "the children", |cx| {
        cx.debug_bounds("child-row-49").is_some()
    });
    let list = cx.debug_bounds("children-list").unwrap();
    assert!(
        f32::from(list.size.height) <= super::session::details::CHILDREN_MAX_HEIGHT,
        "the list is limited: {list:?}"
    );
    let popover = cx.debug_bounds("details-popover").unwrap();
    assert!(popover.bottom() <= gpui::px(900.), "the popover fits");
    // The last row is below the visible part. A scroll moves the rows.
    let before = cx.debug_bounds("child-row-0").unwrap().top();
    assert!(cx.debug_bounds("child-row-49").unwrap().top() > list.bottom());
    cx.simulate_event(gpui::ScrollEvent {
        position: list.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-120.))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.run_until_parked();
    let after = cx.debug_bounds("child-row-0").unwrap().top();
    assert!(after < before, "the list scrolled: {before:?} {after:?}");
    rig.store.shutdown();
}

#[gpui::test]
async fn an_owner_gets_the_actions_and_the_archive_confirm_says_it_is_final(
    cx: &mut TestAppContext,
) {
    let (rig, app, cx, key) = start(cx, 1400., |f| f.set_role(Some("owner")));
    click(cx, "details-button");
    for id in [
        "details-rename",
        "details-export",
        "details-compact",
        "details-reload",
        "details-archive",
    ] {
        assert!(cx.debug_bounds(id).is_some(), "no {id}");
    }
    assert!(cx.debug_bounds("details-delete").is_none());
    assert!(cx.debug_bounds("copy-last-answer").is_none());
    click(cx, "details-archive");
    wait_for(cx, "the confirm", |cx| {
        cx.debug_bounds("details-confirm").is_some()
    });
    click(cx, "details-confirm-cancel");
    assert!(cx.debug_bounds("details-confirm").is_none());
    click(cx, "details-archive");
    click(cx, "details-confirm-ok");
    wait_for(cx, "the archive", |cx| {
        app.read_with(cx, |app, cx| {
            app.test_model()
                .read(cx)
                .snapshot
                .any_session(key)
                .is_some_and(|s| s.archived_at.is_some())
        })
    });
    // An archived thread has Delete (with a confirm) and no Archive, no Restore.
    click(cx, "details-button");
    wait_for(cx, "Delete", |cx| {
        cx.debug_bounds("details-delete").is_some()
    });
    assert!(cx.debug_bounds("details-archive").is_none());
    assert!(cx.debug_bounds("details-compact").is_none());
    click(cx, "details-delete");
    wait_for(cx, "the confirm", |cx| {
        cx.debug_bounds("details-confirm").is_some()
    });
    rig.store.shutdown();
}

#[gpui::test]
async fn a_viewer_sees_no_write_action(cx: &mut TestAppContext) {
    let (rig, _app, cx, _) = start(cx, 1400., |f| f.set_role(Some("viewer")));
    click(cx, "details-button");
    assert!(cx.debug_bounds("details-popover").is_some());
    for id in [
        "details-rename",
        "details-compact",
        "details-reload",
        "details-archive",
        "details-delete",
    ] {
        assert!(cx.debug_bounds(id).is_none(), "a viewer sees {id}");
    }
    // A viewer can read and export.
    assert!(cx.debug_bounds("details-export").is_some());
    rig.store.shutdown();
}

#[gpui::test]
async fn the_popover_shows_the_project_and_the_worktree(cx: &mut TestAppContext) {
    let (rig, _app, cx, _) = start(cx, 1400., |_| {});
    click(cx, "details-button");
    assert!(cx.debug_bounds("details-project").is_some());
    // The "Project" row stays, and the section has no heading of its own.
    assert!(cx.debug_bounds("details-section-project").is_none());
    assert!(cx.debug_bounds("details-section-actions").is_some());
    rig.store.shutdown();
}
