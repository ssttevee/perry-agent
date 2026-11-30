//! Headless tests of the delegate row, the delegate tab and the delegate count. They run the real
//! views with the real client store against the fixture server. A prompt with the word
//! `delegate` makes the fixture call a fake `delegate` tool and run a child session.

use super::draft_tests::{Rig, runtime, wait_for};
use super::shell::PerryApp;
use crate::model::mailbox::{WorkspaceKey, build_mailbox};
use crate::model::panel::PanelTab;
use crate::model::transcript::{DelegateState, Row, ToolRow, WorkItem};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use perry_protocol::PromptBehavior;

const CALL: &str = "call-delegate-1";

/// The `delegate` tool row of the open pane, if the transcript has it.
fn delegate_row(app: &Entity<PerryApp>, cx: &mut VisualTestContext) -> Option<ToolRow> {
    let pane = app.read_with(cx, |app, _| app.pane().cloned())?;
    pane.read_with(cx, |p, _| {
        p.transcript()
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Work { items, .. } => Some(items),
                _ => None,
            })
            .flatten()
            .find_map(|i| match i {
                WorkItem::Tool(t) if t.name == "delegate" => Some(t.clone()),
                _ => None,
            })
    })
}

/// The ID of the work log row that holds the tool calls (a group while the turn runs, a fold
/// when it has ended).
fn work_id(app: &Entity<PerryApp>, cx: &mut VisualTestContext) -> Option<String> {
    let pane = app.read_with(cx, |app, _| app.pane().cloned())?;
    pane.read_with(cx, |p, _| {
        p.transcript().rows.iter().find_map(|r| match r {
            Row::Work { id, .. } => Some(id.clone()),
            _ => None,
        })
    })
}

/// The bounds of an element. The selector text lives to the end of the test run (a leak).
fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: String) {
    let bounds = bounds(cx, &selector).unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

/// Show the `delegate` row: open the work log if it is closed.
fn show_row(app: &Entity<PerryApp>, cx: &mut VisualTestContext) {
    wait_for(cx, "the work log", |cx| work_id(app, cx).is_some());
    if bounds(cx, &format!("delegate-row:{CALL}")).is_none() {
        let id = work_id(app, cx).unwrap();
        click(cx, format!("work:{id}"));
    }
    wait_for(cx, "the delegate row", |cx| {
        bounds(cx, &format!("delegate-row:{CALL}")).is_some()
    });
}

/// Start the fixture, open the first session in a wide window and send a prompt that makes a
/// delegate. It returns when the tool row knows the delegate session.
fn start(
    cx: &mut TestAppContext,
) -> (
    Rig,
    Entity<PerryApp>,
    &mut VisualTestContext,
    SessionKey,
    SessionKey,
) {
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
    let parent = app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        SessionKey::new(snap.servers[0].id, snap.servers[0].sessions[0].id)
    });
    app.update_in(cx, |app, window, cx| app.open_session(parent, window, cx));
    wait_for(cx, "the pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    runtime()
        .block_on(rig.store.send_prompt(
            parent,
            "please delegate this",
            PromptBehavior::Prompt,
            vec![],
        ))
        .unwrap();
    wait_for(cx, "the delegate link", |cx| {
        delegate_row(&app, cx)
            .and_then(|r| r.delegate)
            .is_some_and(|d| d.session_id.is_some())
    });
    let id = delegate_row(&app, cx)
        .and_then(|r| r.delegate)
        .and_then(|d| d.session_id)
        .unwrap();
    let child = SessionKey::new(parent.server, id.parse().unwrap());
    (rig, app, cx, parent, child)
}

#[gpui::test]
async fn the_delegate_row_opens_a_live_read_only_tab_and_the_main_view(cx: &mut TestAppContext) {
    let (rig, app, cx, parent, child) = start(cx);

    // The row shows the title and "Open". It follows the status of the tool events.
    show_row(&app, cx);
    let row = delegate_row(&app, cx).unwrap().delegate.unwrap();
    assert_eq!(row.title, "Fixture delegate");
    assert!(bounds(cx, &format!("delegate-open:{CALL}")).is_some());
    wait_for(cx, "the final status", |cx| {
        delegate_row(&app, cx)
            .and_then(|r| r.delegate)
            .map(|d| d.state)
            == Some(DelegateState::Done)
    });

    // "Open" opens the panel with the delegate tab. The work log folds when the turn ends, so
    // it can need a new click.
    show_row(&app, cx);
    assert!(!app.read_with(cx, |app, _| app.panel().is_open()));
    click(cx, format!("delegate-open:{CALL}"));
    wait_for(cx, "the delegate tab", |cx| {
        cx.debug_bounds("delegate-pane").is_some()
    });
    app.read_with(cx, |app, _| {
        assert!(app.panel().is_open());
        assert_eq!(
            app.panel().session(parent).unwrap().active,
            Some(PanelTab::Delegate(child))
        );
    });

    // The tab has the live transcript of the delegate, no prompt box and the bottom bar.
    assert!(cx.debug_bounds("delegate-bar").is_some());
    assert!(cx.debug_bounds("delegate-open-main").is_some());
    let pane = app
        .read_with(cx, |app, _| app.panel_ui.delegates.get(child).cloned())
        .expect("the delegate pane");
    wait_for(cx, "the transcript of the delegate", |cx| {
        pane.read_with(cx, |p, _| {
            p.transcript()
                .rows
                .iter()
                .any(|r| matches!(r, Row::Assistant { .. }))
        })
    });
    assert!(
        cx.debug_bounds("stop-button").is_none() && cx.debug_bounds("send-button").is_none(),
        "no prompt box in the delegate tab"
    );

    // "Open in main view" shows the delegate in the main view. The tab pane and the main pane
    // use the same session, and the tab keeps its updates.
    click(cx, "delegate-open-main".to_owned());
    wait_for(cx, "the main view", |cx| {
        app.read_with(cx, |app, cx| {
            app.pane().map(|p| p.read(cx).key()) == Some(child)
        })
    });
    // In the main view, a delegate has no Archive and no settle key, and it links to its parent.
    click(cx, "details-button".to_owned());
    wait_for(cx, "the delegate details", |cx| {
        cx.debug_bounds("details-parent").is_some()
    });
    super::details_tests::open_more(cx);
    let labels = super::details_tests::more_labels(&app, cx);
    assert!(!labels.iter().any(|l| l == "Archive"), "{labels:?}");
    app.update(cx, |app, cx| {
        app.close_context_menu(cx);
    });
    cx.dispatch_action(crate::views::SettleSession);
    wait_for(cx, "the settle key", |_| true);
    assert!(
        rig.store
            .marks_of(child)
            .is_none_or(|m| m.settled_rev.is_none())
    );
    super::details_tests::open_more(cx);
    super::details_tests::pick_more(&app, cx, "Go to parent");
    wait_for(cx, "the parent", |cx| {
        app.read_with(cx, |app, cx| {
            app.pane().map(|p| p.read(cx).key()) == Some(parent)
        })
    });
    wait_for(cx, "the parent menu", |cx| {
        cx.debug_bounds("more-button").is_some()
    });
    super::details_tests::open_more(cx);
    let labels = super::details_tests::more_labels(&app, cx);
    assert!(labels.iter().any(|l| l == "Archive"), "{labels:?}");
    assert!(!labels.iter().any(|l| l == "Go to parent"));
    rig.store.shutdown();
}

#[gpui::test]
async fn a_delegate_tab_gets_the_live_updates_of_the_delegate(cx: &mut TestAppContext) {
    let (rig, app, cx, parent, child) = start(cx);
    // Open the tab as soon as the delegate is known, before it may have ended.
    app.update_in(cx, |app, _, cx| {
        app.open_delegate_tab(child, cx);
    });
    wait_for(cx, "the delegate pane", |cx| {
        cx.debug_bounds("delegate-pane").is_some()
    });
    let pane = app
        .read_with(cx, |app, _| app.panel_ui.delegates.get(child).cloned())
        .unwrap();
    // The status in the bar and the rows follow the events until the delegate is idle.
    wait_for(cx, "the delegate answer", |cx| {
        let snap = app.read_with(cx, |app, cx| app.test_model().read(cx).snapshot.clone());
        let idle = snap
            .child(child)
            .is_some_and(|s| s.status == perry_protocol::SessionStatus::Idle);
        let answered = pane.read_with(cx, |p, _| {
            p.transcript()
                .rows
                .iter()
                .any(|r| matches!(r, Row::Assistant { .. }))
        });
        idle && answered
    });
    // Closing the tab drops the pane. The main view of the parent keeps working.
    let key = parent;
    app.update(cx, |app, cx| {
        app.close_tab_request(PanelTab::Delegate(child), cx);
    });
    app.read_with(cx, |app, _| {
        assert!(app.panel_ui.delegates.get(child).is_none());
        assert!(
            !app.panel()
                .session(key)
                .unwrap()
                .tabs
                .contains(&PanelTab::Delegate(child))
        );
    });
    rig.store.shutdown();
}

#[gpui::test]
async fn the_plus_menu_and_the_sidebar_know_the_delegates(cx: &mut TestAppContext) {
    let (rig, app, cx, parent, child) = start(cx);
    wait_for(cx, "the delegate in the snapshot", |cx| {
        app.read_with(cx, |app, cx| {
            let snap = &app.test_model().read(cx).snapshot;
            snap.delegates_of(parent)
                .iter()
                .map(|s| SessionKey::new(parent.server, s.id))
                .eq([child])
        })
    });
    // The "+" menu does not list the delegate (the details popover does). Open the tab.
    app.update(cx, |app, cx| app.set_panel_open(true, cx));
    wait_for(cx, "the panel", |cx| cx.debug_bounds("panel-add").is_some());
    click(cx, "panel-add".to_owned());
    wait_for(cx, "the menu", |cx| cx.debug_bounds("panel-menu").is_some());
    assert!(cx.debug_bounds("panel-menu-child-0").is_none());
    app.update(cx, |app, cx| {
        app.panel_open_tab_for_test(PanelTab::Delegate(child), cx)
    });
    wait_for(cx, "the delegate tab", |cx| {
        cx.debug_bounds("delegate-pane").is_some()
    });
    app.read_with(cx, |app, _| {
        assert_eq!(
            app.panel().session(parent).unwrap().active,
            Some(PanelTab::Delegate(child))
        );
    });

    // The sidebar counts the delegate on the card of the parent and has no row for it.
    let snap = app.read_with(cx, |app, cx| app.test_model().read(cx).snapshot.clone());
    let workspace = snap.session(parent).unwrap().workspace_id;
    let mailbox = build_mailbox(
        &snap,
        WorkspaceKey {
            server: parent.server,
            workspace,
        },
        &[],
        crate::host::system_now_ms() as i64,
    );
    let rows: Vec<_> = mailbox
        .active
        .iter()
        .chain(&mailbox.working)
        .chain(&mailbox.settled)
        .collect();
    assert!(rows.iter().all(|r| r.key != child));
    assert_eq!(rows.iter().find(|r| r.key == parent).unwrap().children, 1);
    rig.store.shutdown();
}
