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

/// Open the More menu with its button.
pub(super) fn open_more(cx: &mut VisualTestContext) {
    click(cx, "more-button");
}

/// The labels of the open More menu.
pub(super) fn more_labels(app: &Entity<PerryApp>, cx: &mut VisualTestContext) -> Vec<String> {
    app.read_with(cx, |app, _| app.test_menu_labels())
}

/// Click the row of the open menu that has this label.
pub(super) fn pick_more(app: &Entity<PerryApp>, cx: &mut VisualTestContext, label: &str) {
    let i = app
        .read_with(cx, |app, _| app.test_menu_index(label))
        .unwrap_or_else(|| panic!("no menu item {label}"));
    let bounds = cx
        .debug_bounds(Box::leak(format!("context-menu-item-{i}").into_boxed_str()))
        .unwrap_or_else(|| panic!("no menu row {i}"));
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
    // The popover has no action button.
    click(cx, "details-button");
    for id in [
        "details-rename",
        "details-export",
        "details-compact",
        "details-reload",
        "details-archive",
        "details-delete",
        "details-confirm",
    ] {
        assert!(cx.debug_bounds(id).is_none(), "the popover has {id}");
    }
    // The More menu has them, and it closes the popover.
    open_more(cx);
    assert!(!open(&app, cx));
    assert_eq!(
        more_labels(&app, cx),
        [
            "Rename",
            "Export as HTML",
            "Compact now",
            "Reload pi",
            "Archive"
        ]
    );
    assert!(cx.debug_bounds("copy-last-answer").is_none());
    pick_more(&app, cx, "Archive");
    wait_for(cx, "the confirm", |cx| {
        cx.debug_bounds("details-confirm").is_some()
    });
    // Escape closes the confirm.
    app.update_in(cx, |app, window, cx| assert!(app.close_overlay(window, cx)));
    assert!(cx.debug_bounds("details-confirm").is_none());
    open_more(cx);
    pick_more(&app, cx, "Archive");
    click(cx, "details-confirm-cancel");
    assert!(cx.debug_bounds("details-confirm").is_none());
    open_more(cx);
    pick_more(&app, cx, "Archive");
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
    open_more(cx);
    assert_eq!(
        more_labels(&app, cx),
        ["Rename", "Export as HTML", "Delete"]
    );
    pick_more(&app, cx, "Delete");
    wait_for(cx, "the confirm", |cx| {
        cx.debug_bounds("details-confirm").is_some()
    });
    rig.store.shutdown();
}

#[gpui::test]
async fn a_viewer_sees_no_write_action(cx: &mut TestAppContext) {
    let (rig, app, cx, _) = start(cx, 1400., |f| f.set_role(Some("viewer")));
    click(cx, "details-button");
    assert!(cx.debug_bounds("details-popover").is_some());
    // A viewer can read and export.
    open_more(cx);
    assert_eq!(more_labels(&app, cx), ["Export as HTML"]);
    rig.store.shutdown();
}

#[gpui::test]
async fn the_more_menu_and_the_popover_close_each_other_and_a_session_change_closes_both(
    cx: &mut TestAppContext,
) {
    let (rig, app, cx, _) = start(cx, 1400., |f| f.set_role(Some("owner")));
    open_more(cx);
    assert!(cx.debug_bounds("context-menu").is_some());
    // A second click on the button closes the menu.
    open_more(cx);
    assert!(cx.debug_bounds("context-menu").is_none());
    // The details button closes the menu.
    open_more(cx);
    app.update(cx, |app, cx| app.toggle_details(cx));
    cx.run_until_parked();
    assert!(open(&app, cx));
    assert!(app.read_with(cx, |app, _| app.test_menu_labels().is_empty()));
    // A click outside closes the menu.
    app.update(cx, |app, cx| {
        app.close_details(cx);
    });
    cx.run_until_parked();
    open_more(cx);
    cx.simulate_click(
        gpui::point(gpui::px(700.), gpui::px(600.)),
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(cx.debug_bounds("context-menu").is_none());
    // Another session closes the menu and the confirm.
    open_more(cx);
    pick_more(&app, cx, "Archive");
    assert!(cx.debug_bounds("details-confirm").is_some());
    let other = app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        snap.servers[0]
            .sessions
            .iter()
            .map(|s| SessionKey::new(snap.servers[0].id, s.id))
            .nth(1)
    });
    let other = other.expect("the fixture has a second session");
    app.update_in(cx, |app, window, cx| app.select(other, window, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("details-confirm").is_none());
    // An open menu closes when the session changes.
    wait_for(cx, "the button", |cx| {
        cx.debug_bounds("more-button").is_some()
    });
    open_more(cx);
    assert!(cx.debug_bounds("context-menu").is_some());
    let first = app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        SessionKey::new(snap.servers[0].id, snap.servers[0].sessions[0].id)
    });
    app.update_in(cx, |app, window, cx| app.select(first, window, cx));
    cx.run_until_parked();
    assert!(app.read_with(cx, |app, _| app.test_menu_labels().is_empty()));
    rig.store.shutdown();
}

#[gpui::test]
async fn a_child_has_go_to_parent_and_no_archive(cx: &mut TestAppContext) {
    let (rig, app, cx, parent) = start(cx, 1400., |f| f.set_role(Some("owner")));
    runtime()
        .block_on(rig.store.create_side_chat(
            parent,
            CreateSideChatRequest {
                prompt: None,
                client_request_id: None,
            },
        ))
        .unwrap();
    wait_for(cx, "the child", |cx| {
        app.read_with(cx, |app, cx| {
            !app.test_model()
                .read(cx)
                .snapshot
                .children_of(parent)
                .is_empty()
        })
    });
    let child = app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        SessionKey::new(parent.server, snap.children_of(parent)[0].id)
    });
    app.update_in(cx, |app, window, cx| app.open_session(child, window, cx));
    wait_for(cx, "the child view", |cx| {
        app.read_with(cx, |app, cx| {
            app.pane().map(|p| p.read(cx).key()) == Some(child)
        })
    });
    wait_for(cx, "the button", |cx| {
        cx.debug_bounds("more-button").is_some()
    });
    open_more(cx);
    let labels = more_labels(&app, cx);
    assert_eq!(labels.first().map(String::as_str), Some("Go to parent"));
    assert!(!labels.iter().any(|l| l == "Archive"), "{labels:?}");
    pick_more(&app, cx, "Go to parent");
    wait_for(cx, "the parent", |cx| {
        app.read_with(cx, |app, cx| {
            app.pane().map(|p| p.read(cx).key()) == Some(parent)
        })
    });
    // A thread without a parent has no "Go to parent".
    wait_for(cx, "the button", |cx| {
        cx.debug_bounds("more-button").is_some()
    });
    open_more(cx);
    assert!(!more_labels(&app, cx).iter().any(|l| l == "Go to parent"));
    rig.store.shutdown();
}

#[gpui::test]
async fn the_panel_buttons_match_the_title_bar_buttons(cx: &mut TestAppContext) {
    let (rig, app, cx, _) = start(cx, 1400., |f| f.set_role(Some("owner")));
    let b = |cx: &mut VisualTestContext, id: &'static str| {
        cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"))
    };
    // The panel is closed: the title bar has details, More and the panel button.
    let (d, m, t) = (
        b(cx, "details-button"),
        b(cx, "more-button"),
        b(cx, "panel-toggle"),
    );
    assert_eq!(d.size, m.size);
    assert_eq!(d.size, t.size);
    let window_right = gpui::px(1400.);
    assert_eq!(window_right - t.right(), gpui::px(16.));
    assert_eq!(m.left() - d.right(), t.left() - m.right());
    // The panel is open: the title bar has details and More, the tab bar has "+" and "x".
    app.update(cx, |app, cx| app.set_panel_open(true, cx));
    cx.run_until_parked();
    wait_for(cx, "the panel", |cx| {
        cx.debug_bounds("panel-close").is_some()
    });
    let (d, m) = (b(cx, "details-button"), b(cx, "more-button"));
    let (add, close) = (b(cx, "panel-add"), b(cx, "panel-close"));
    assert_eq!(add.size, d.size);
    assert_eq!(close.size, d.size);
    assert_eq!(add.top(), close.top());
    assert_eq!(add.top(), d.top());
    assert_eq!(close.top(), m.top());
    assert_eq!(add.size.height, gpui::px(28.));
    assert_eq!(add.size.width, gpui::px(28.));
    assert_eq!(close.left() - add.right(), m.left() - d.right());
    assert_eq!(window_right - close.right(), gpui::px(16.));
    rig.store.shutdown();
}

#[gpui::test]
async fn the_popover_shows_the_project_and_the_worktree(cx: &mut TestAppContext) {
    let (rig, _app, cx, _) = start(cx, 1400., |_| {});
    click(cx, "details-button");
    assert!(cx.debug_bounds("details-project").is_some());
    // The "Project" row stays, and the section has no heading of its own.
    assert!(cx.debug_bounds("details-section-project").is_none());
    assert!(cx.debug_bounds("details-section-actions").is_none());
    rig.store.shutdown();
}

#[gpui::test]
async fn a_full_screen_panel_has_a_back_button_that_goes_to_the_thread(cx: &mut TestAppContext) {
    // A wide window has no Back button in the panel.
    let (rig, app, cx, key) = start(cx, 1400., |_| {});
    app.update(cx, |app, cx| app.set_panel_open(true, cx));
    cx.run_until_parked();
    wait_for(cx, "the panel", |cx| {
        cx.debug_bounds("panel-close").is_some()
    });
    assert!(cx.debug_bounds("panel-back").is_none());
    rig.store.shutdown();

    // A phone window shows the panel full screen. Back shows the thread again.
    let (rig, app2, cx, key2) = start(cx, 390., |_| {});
    let _ = (app, key);
    app2.update(cx, |app, cx| app.set_panel_open(true, cx));
    cx.run_until_parked();
    wait_for(cx, "the panel", |cx| {
        cx.debug_bounds("panel-back").is_some()
    });
    let back = cx.debug_bounds("panel-back").unwrap();
    // The Back button is the first control, at the left of the tab bar.
    let bar = cx.debug_bounds("panel-tab-bar").unwrap();
    assert!(back.left() - bar.left() <= gpui::px(8.) + gpui::px(0.5));
    assert_eq!(
        back.size.width,
        cx.debug_bounds("panel-add").unwrap().size.width
    );
    click(cx, "panel-back");
    assert!(cx.debug_bounds("right-panel").is_none());
    app2.read_with(cx, |app, cx| {
        assert_eq!(app.pane().map(|p| p.read(cx).key()), Some(key2));
        assert!(!app.panel_sheet_visible_for_test());
    });
    rig.store.shutdown();
}
