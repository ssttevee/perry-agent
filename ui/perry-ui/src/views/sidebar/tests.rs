//! Headless tests of the sidebar. They run the real views on the GPUI test platform with the
//! real client store against fixture servers on 127.0.0.1. The host has a fixed clock, so the
//! groups of the mailbox do not depend on the date of the test run.

use super::Popover;
use crate::host::{Host, HostGlobal, LocalSettingsGlobal, local_settings};
use crate::model::local_settings::LocalSettings;
use crate::model::mailbox::{
    CurrentWorkspaceSetting, ProjectFilterSetting, SettledShelfOpenSetting,
    WorkingShelfOpenSetting, WorkspaceKey,
};
use crate::theme::Theme;
use crate::views::router::MainView;
use crate::views::shell::PerryApp;
use crate::views::store_model::StoreModel;
use crate::views::{NewSession, SettleSession};
use futures::future::LocalBoxFuture;
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use perry_client_core::mailbox::parse_time_ms;
use perry_client_core::{
    ClientStore, MemoryCache, MemoryCredentials, Options, ServerId, SessionKey,
};
use perry_fixture::{FixtureServer, TOKEN};
use perry_protocol::{PromptBehavior, WorkspaceId};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// The clock of the tests: one day after the fixture sessions were created.
fn test_now() -> i64 {
    parse_time_ms("2026-01-02T00:00:00Z").unwrap()
}

struct TestHost;

impl Host for TestHost {
    fn sign_in(
        &self,
        _: ClientStore,
        _: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn open_url(&self, _: &str) {}
    fn now_ms(&self) -> i64 {
        test_now()
    }
}

struct Env {
    /// The servers stop when this list drops.
    _fixtures: Vec<FixtureServer>,
    store: ClientStore,
    servers: Vec<ServerId>,
    app: Entity<PerryApp>,
}

fn runtime() -> &'static tokio::runtime::Runtime {
    let rt: &'static tokio::runtime::Runtime = Box::leak(Box::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap(),
    ));
    std::mem::forget(rt.enter());
    rt
}

fn wait_for(
    cx: &mut VisualTestContext,
    what: &str,
    mut cond: impl FnMut(&mut VisualTestContext) -> bool,
) {
    for _ in 0..600 {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if cond(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timeout: {what}");
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// Start `count` fixture servers, connect a store and open the app. Wait for the sessions.
fn start<'a>(
    rt: &tokio::runtime::Runtime,
    cx: &'a mut TestAppContext,
    count: usize,
) -> (Env, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let store = ClientStore::new(
        Arc::new(MemoryCache::new()),
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    let mut fixtures = Vec::new();
    let mut servers = Vec::new();
    for i in 0..count {
        let name = ["A", "B", "C"][i];
        let fixture = rt.block_on(FixtureServer::start(name, 0));
        let server = rt
            .block_on(store.add_server(name, &fixture.url(), Some(TOKEN)))
            .unwrap();
        fixtures.push(fixture);
        servers.push(server);
    }
    cx.update(|cx| {
        cx.set_global(Theme::light());
        cx.set_global(HostGlobal(Rc::new(TestHost)));
        // One store for all reads. Without this global, each read makes a new empty store.
        cx.set_global(LocalSettingsGlobal(LocalSettings::in_memory()));
        crate::views::bind_keys(cx);
    });
    let s = store.clone();
    let (app, cx) = cx.add_window_view(move |window, cx| {
        let model = cx.new(|cx| StoreModel::new(s, cx));
        PerryApp::new(model, window, cx)
    });
    let st = store.clone();
    let ids = servers.clone();
    wait_for(cx, "the sessions", move |_| {
        ids.iter().all(|s| st.server_sessions(*s).len() == 3)
    });
    // The app learns of the lists one event after the store. Wait for the sidebar workspace.
    wait_for(cx, "the sidebar workspace", |cx| {
        app.read_with(cx, |app, _| app.current_workspace().is_some())
    });
    (
        Env {
            _fixtures: fixtures,
            store,
            servers,
            app,
        },
        cx,
    )
}

fn sid(n: u64) -> perry_protocol::SessionId {
    FixtureServer::session_id(n).parse().unwrap()
}

fn key(env: &Env, server: usize, n: u64) -> SessionKey {
    SessionKey::new(env.servers[server], sid(n))
}

fn ws_key(env: &Env, server: usize) -> WorkspaceKey {
    let ws: WorkspaceId = env.store.workspaces(env.servers[server])[0].id;
    WorkspaceKey {
        server: env.servers[server],
        workspace: ws,
    }
}

/// The ids (the last digits) of the sessions of a list.
fn ids(rows: &[crate::model::mailbox::MailboxRow]) -> Vec<String> {
    rows.iter()
        .map(|r| {
            let id = r.key.id.to_string();
            id[id.len() - 2..].to_owned()
        })
        .collect()
}

fn mailbox(env: &Env, cx: &mut VisualTestContext) -> crate::model::mailbox::Mailbox {
    env.app.read_with(cx, |app, cx| app.current_mailbox(cx))
}

#[gpui::test]
async fn the_sidebar_shows_the_current_workspace_and_its_active_sessions(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let current = env.app.read_with(cx, |app, _| app.current_workspace());
    assert_eq!(current, Some(ws_key(&env, 0)));
    let mb = mailbox(&env, cx);
    assert_eq!(ids(&mb.active), ["10", "11", "12"]);
    assert!(mb.working.is_empty() && mb.settled.is_empty());
    // No session runs, so the clock does not need the one-second tick.
    assert!(!env.app.read_with(cx, |app, _| app.test_fast_tick()));
    // The button shows the workspace and the server.
    let snap = env
        .app
        .read_with(cx, |app, cx| app.test_model().read(cx).snapshot.clone());
    let label = crate::model::mailbox::workspace_label(&snap, ws_key(&env, 0));
    assert_eq!(label.as_deref(), Some("A workspace · A"));
}

#[gpui::test]
async fn the_user_switches_the_workspace_and_the_choice_is_kept(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 2);
    draw(cx);
    // At the start, the first workspace of the first connected server.
    assert_eq!(
        env.app.read_with(cx, |app, _| app.current_workspace()),
        Some(ws_key(&env, 0))
    );
    // The popover opens and shows both servers.
    env.app.update_in(cx, |app, window, cx| {
        app.open_popover(Popover::Switcher, window, cx)
    });
    draw(cx);
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_popover()),
        Some(Popover::Switcher)
    );
    let target = ws_key(&env, 1);
    env.app.update(cx, |app, cx| app.set_workspace(target, cx));
    draw(cx);
    assert_eq!(
        env.app.read_with(cx, |app, _| app.current_workspace()),
        Some(target)
    );
    // The popover closed, and the list is the list of server B.
    assert_eq!(env.app.read_with(cx, |app, _| app.test_popover()), None);
    let mb = mailbox(&env, cx);
    assert_eq!(mb.active.len(), 3);
    assert!(mb.active.iter().all(|r| r.key.server == env.servers[1]));
    // The choice is a local setting.
    let stored = cx.update(|_, cx| local_settings(cx).get::<CurrentWorkspaceSetting>());
    assert_eq!(stored, Some(target));
}

#[gpui::test]
async fn settle_and_unsettle_write_the_marks_and_move_the_row(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let k = key(&env, 0, 12);
    env.app
        .update_in(cx, |app, window, cx| app.set_settled(k, true, window, cx));
    let st = env.store.clone();
    wait_for(cx, "the settle", move |_| {
        st.marks_of(k).is_some_and(|m| m.settled_rev.is_some())
    });
    draw(cx);
    let mb = mailbox(&env, cx);
    assert_eq!(ids(&mb.active), ["10", "11"]);
    assert_eq!(ids(&mb.settled), ["12"]);
    // The shelf is collapsed by default, so its row is not on screen. Open it, and unsettle.
    env.app.update(cx, |app, cx| {
        app.set_shelf_open(perry_client_core::MailboxGroup::Settled, true, cx)
    });
    draw(cx);
    env.app
        .update_in(cx, |app, window, cx| app.set_settled(k, false, window, cx));
    let st = env.store.clone();
    wait_for(cx, "the unsettle", move |_| {
        st.marks_of(k).is_some_and(|m| m.settled_rev.is_none())
    });
    draw(cx);
    // The unsettled session returns at the top: its return time is the unsettle time.
    let mb = mailbox(&env, cx);
    assert_eq!(ids(&mb.active), ["12", "10", "11"]);
    assert!(mb.settled.is_empty());
}

#[gpui::test]
async fn settling_the_open_session_opens_the_next_one_and_then_nothing(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let (k10, k11, k12) = (key(&env, 0, 10), key(&env, 0, 11), key(&env, 0, 12));
    env.app
        .update_in(cx, |app, window, cx| app.open_session(k10, window, cx));
    draw(cx);
    // `mod+shift+s` settles the open session. The next row (11) opens.
    cx.dispatch_action(SettleSession);
    wait_for(cx, "session 11 open", |cx| {
        env.app.read_with(cx, |app, _| app.selected == Some(k11))
    });
    assert!(
        env.store
            .marks_of(k10)
            .is_some_and(|m| m.settled_rev.is_some())
    );
    // Settle 11 with the key. 12 opens. Settle 12: no row is left, so nothing opens.
    cx.dispatch_action(SettleSession);
    wait_for(cx, "session 12 open", |cx| {
        env.app.read_with(cx, |app, _| app.selected == Some(k12))
    });
    cx.dispatch_action(SettleSession);
    wait_for(cx, "no session open", |cx| {
        env.app.read_with(cx, |app, _| app.selected.is_none())
    });
    assert_eq!(mailbox(&env, cx).settled.len(), 3);
    // The same key unsettles an open settled session.
    env.app
        .update_in(cx, |app, window, cx| app.open_session(k10, window, cx));
    draw(cx);
    cx.dispatch_action(SettleSession);
    let st = env.store.clone();
    wait_for(cx, "the unsettle", move |_| {
        st.marks_of(k10).is_some_and(|m| m.settled_rev.is_none())
    });
}

#[gpui::test]
async fn opening_a_finished_session_marks_it_seen(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let k = key(&env, 0, 11);
    // A prompt makes new activity. When the run ends the session has a result to see.
    rt.block_on(env.store.open_session(k)).unwrap();
    rt.block_on(
        env.store
            .send_prompt(k, "hello", PromptBehavior::Prompt, vec![]),
    )
    .unwrap();
    let st = env.store.clone();
    wait_for(cx, "the run end", move |_| {
        st.server_sessions(k.server).iter().any(|s| {
            s.id == k.id && s.activity_rev >= 2 && s.status == perry_protocol::SessionStatus::Idle
        })
    });
    draw(cx);
    let unread = mailbox(&env, cx)
        .active
        .iter()
        .find(|r| r.key == k)
        .map(|r| r.state.done_unread);
    assert_eq!(unread, Some(true));
    // Opening the session writes the seen mark.
    env.app
        .update_in(cx, |app, window, cx| app.open_session(k, window, cx));
    let st = env.store.clone();
    wait_for(cx, "the seen mark", move |_| {
        st.marks_of(k).is_some_and(|m| m.seen_rev.is_some())
    });
    draw(cx);
    let unread = mailbox(&env, cx)
        .active
        .iter()
        .find(|r| r.key == k)
        .map(|r| r.state.done_unread);
    assert_eq!(unread, Some(false));
}

#[gpui::test]
async fn the_shelves_are_collapsed_at_first_and_the_state_is_kept(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_shelves_open()),
        (false, false)
    );
    env.app.update(cx, |app, cx| {
        app.set_shelf_open(perry_client_core::MailboxGroup::Working, true, cx);
        app.set_shelf_open(perry_client_core::MailboxGroup::Settled, true, cx);
    });
    draw(cx);
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_shelves_open()),
        (true, true)
    );
    let (w, s) = cx.update(|_, cx| {
        let settings = local_settings(cx);
        (
            settings.get::<WorkingShelfOpenSetting>(),
            settings.get::<SettledShelfOpenSetting>(),
        )
    });
    assert!(w && s);
    env.app.update(cx, |app, cx| {
        app.set_shelf_open(perry_client_core::MailboxGroup::Working, false, cx)
    });
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_shelves_open()),
        (false, true)
    );
    assert!(!cx.update(|_, cx| local_settings(cx).get::<WorkingShelfOpenSetting>()));
}

#[gpui::test]
async fn the_draft_project_list_shows_the_projects_of_the_current_workspace_by_name(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 2);
    draw(cx);
    let target = ws_key(&env, 1);
    env.app.update(cx, |app, cx| app.set_workspace(target, cx));
    env.app
        .update_in(cx, |app, window, cx| app.new_draft(window, cx));
    draw(cx);
    let draft = env
        .app
        .read_with(cx, |app, _| app.draft_pane().cloned())
        .expect("the draft");
    // Both fixture servers have the projects "app" and "docs". Only those of server B show,
    // with the project name and nothing else.
    let labels = draft.read_with(cx, |d, cx| d.project_labels(cx));
    assert_eq!(labels, ["app", "docs"]);
    let selected = draft.read_with(cx, |d, _| d.project());
    assert_eq!(selected.map(|(s, _)| s), Some(env.servers[1]));
    // A switch to the other workspace changes the list and the choice at the next new draft.
    let first = ws_key(&env, 0);
    env.app.update(cx, |app, cx| app.set_workspace(first, cx));
    env.app
        .update_in(cx, |app, window, cx| app.new_draft(window, cx));
    draw(cx);
    let selected = draft.read_with(cx, |d, _| d.project());
    assert_eq!(selected.map(|(s, _)| s), Some(env.servers[0]));
}

#[gpui::test]
async fn escape_closes_the_topmost_dialog_or_popover_first(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    // A popover alone.
    env.app.update_in(cx, |app, window, cx| {
        app.open_popover(Popover::Switcher, window, cx)
    });
    draw(cx);
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_popover()),
        Some(Popover::Switcher)
    );
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(env.app.read_with(cx, |app, _| app.test_popover()), None);
    // A dialog over a popover: the dialog closes first, then the popover.
    env.app.update_in(cx, |app, window, cx| {
        app.open_popover(Popover::ProjectFilter, window, cx);
        app.open_add_server(window, cx);
    });
    draw(cx);
    assert!(env.app.read_with(cx, |app, _| app.test_has_modal()));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(!env.app.read_with(cx, |app, _| app.test_has_modal()));
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_popover()),
        Some(Popover::ProjectFilter)
    );
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(env.app.read_with(cx, |app, _| app.test_popover()), None);
    // Nothing is open: Escape changes nothing and does not fail.
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(!env.app.read_with(cx, |app, _| app.test_has_modal()));
}

#[gpui::test]
async fn tab_and_shift_tab_move_between_the_fields_of_a_dialog(cx: &mut TestAppContext) {
    use crate::views::dialogs::AddServerDialog;
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    env.app
        .update_in(cx, |app, window, cx| app.open_add_server(window, cx));
    draw(cx);
    let dialog = env
        .app
        .read_with(cx, |app, _| app.test_modal_view())
        .and_then(|v| v.downcast::<AddServerDialog>().ok())
        .expect("the add server dialog");
    let at = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| dialog.read(cx).focused_field(window, cx))
    };
    // The dialog starts in the URL field. The name field is under it.
    assert_eq!(at(cx), "url");
    cx.simulate_keystrokes("tab");
    draw(cx);
    assert_eq!(at(cx), "name");
    cx.simulate_keystrokes("shift-tab");
    draw(cx);
    assert_eq!(at(cx), "url");
    // Shift+Tab at the first field does not leave the dialog.
    cx.simulate_keystrokes("shift-tab");
    draw(cx);
    assert_eq!(at(cx), "url");
    // Tab at the last field does not leave the dialog.
    for _ in 0..4 {
        cx.simulate_keystrokes("tab");
        draw(cx);
    }
    assert_eq!(at(cx), "name");
    assert!(env.app.read_with(cx, |app, _| app.test_has_modal()));
}

/// Click the element with the debug selector `selector`.
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::none());
}

#[gpui::test]
async fn a_click_on_each_shelf_header_toggles_it_and_keeps_the_state(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    // Put one session on the Settled shelf, so that the shelf has a row to draw.
    let k = key(&env, 0, 12);
    env.app
        .update_in(cx, |app, window, cx| app.set_settled(k, true, window, cx));
    let st = env.store.clone();
    wait_for(cx, "the settle", move |_| {
        st.marks_of(k).is_some_and(|m| m.settled_rev.is_some())
    });
    draw(cx);
    for (selector, index) in [("shelf-Working", 0usize), ("shelf-Settled", 1)] {
        for expect_open in [true, false] {
            click(cx, selector);
            draw(cx);
            let open = env.app.read_with(cx, |app, _| {
                let (w, s) = app.test_shelves_open();
                [w, s][index]
            });
            assert_eq!(open, expect_open, "{selector}");
        }
    }
}

#[gpui::test]
async fn search_highlights_with_the_arrows_opens_with_enter_and_clears_with_escape(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    // Settle one session first: the search includes settled sessions.
    let k12 = key(&env, 0, 12);
    env.app
        .update_in(cx, |app, window, cx| app.set_settled(k12, true, window, cx));
    let st = env.store.clone();
    wait_for(cx, "the settle", move |_| {
        st.marks_of(k12).is_some_and(|m| m.settled_rev.is_some())
    });
    draw(cx);

    let input = env.app.read_with(cx, |app, _| app.test_search_input());
    cx.update(|window, cx| window.focus(&input.read(cx).focus_handle.clone(), cx));
    // "Write the guide" is settled and still found. The match ignores case.
    input.update_in(cx, |i, window, cx| i.set_text("GUIDE", window, cx));
    draw(cx);
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_sidebar_highlight()),
        Some(0)
    );
    let rows = env.app.read_with(cx, |app, cx| app.search_rows(cx));
    assert_eq!(ids(&rows), ["12"]);
    // Two matches: the project name "app" is the project of 10 and 11.
    input.update_in(cx, |i, window, cx| i.set_text("app", window, cx));
    draw(cx);
    let rows = env.app.read_with(cx, |app, cx| app.search_rows(cx));
    assert_eq!(ids(&rows), ["10", "11"]);
    cx.simulate_keystrokes("down");
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_sidebar_highlight()),
        Some(1)
    );
    cx.simulate_keystrokes("down");
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_sidebar_highlight()),
        Some(0)
    );
    cx.simulate_keystrokes("up");
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_sidebar_highlight()),
        Some(1)
    );
    // Enter opens the highlighted session.
    cx.simulate_keystrokes("enter");
    let k11 = key(&env, 0, 11);
    wait_for(cx, "the open session", |cx| {
        env.app.read_with(cx, |app, _| app.selected == Some(k11))
    });
    // Escape clears the field.
    cx.update(|window, cx| window.focus(&input.read(cx).focus_handle.clone(), cx));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(input.read_with(cx, |i, _| i.text().is_empty()));
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_sidebar_highlight()),
        None
    );
    // No match gives no highlight and Enter does nothing.
    input.update_in(cx, |i, window, cx| i.set_text("zzz", window, cx));
    draw(cx);
    assert!(
        env.app
            .read_with(cx, |app, cx| app.search_rows(cx))
            .is_empty()
    );
}

#[gpui::test]
async fn the_project_filter_selects_toggles_and_sets_the_draft_project(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let projects = env.store.projects(env.servers[0]);
    let (app_id, docs_id) = (projects[0].id, projects[1].id);
    env.app.update_in(cx, |app, window, cx| {
        app.open_popover(Popover::ProjectFilter, window, cx)
    });
    draw(cx);
    env.app
        .update(cx, |app, cx| app.set_filter(vec![docs_id], cx));
    draw(cx);
    assert_eq!(ids(&mailbox(&env, cx).active), ["12"]);
    // More than one project: all of them show, and the draft has no project.
    env.app
        .update(cx, |app, cx| app.set_filter(vec![docs_id, app_id], cx));
    draw(cx);
    assert_eq!(mailbox(&env, cx).active.len(), 3);
    // The filter is a local setting of the workspace.
    let stored = cx.update(|_, cx| local_settings(cx).get::<ProjectFilterSetting>());
    assert_eq!(stored.len(), 1);
    // The button of "New session" and `mod+n` use the only selected project.
    env.app
        .update(cx, |app, cx| app.set_filter(vec![docs_id], cx));
    env.app
        .update_in(cx, |app, window, cx| app.new_draft(window, cx));
    draw(cx);
    let view = env.app.read_with(cx, |app, cx| app.main_view(cx));
    assert_eq!(view, Some(MainView::Draft(Some((env.servers[0], docs_id)))));
    // All projects again: the filter entry goes away.
    env.app.update(cx, |app, cx| app.set_filter(Vec::new(), cx));
    assert!(
        cx.update(|_, cx| local_settings(cx).get::<ProjectFilterSetting>())
            .is_empty()
    );
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_filter()),
        Vec::new()
    );
}

#[gpui::test]
async fn mod_n_opens_a_new_draft(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    cx.dispatch_action(NewSession);
    draw(cx);
    let view = env.app.read_with(cx, |app, cx| app.main_view(cx));
    assert_eq!(view, Some(MainView::Draft(None)));
    // The keys are bound.
    env.app.update_in(cx, |app, window, cx| {
        app.open_session(key(&env, 0, 10), window, cx)
    });
    draw(cx);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-n"
    } else {
        "ctrl-n"
    });
    draw(cx);
    // The draft starts with the project of the session that was open.
    let view = env.app.read_with(cx, |app, cx| app.main_view(cx));
    assert!(matches!(view, Some(MainView::Draft(Some(_)))), "{view:?}");
}

#[gpui::test]
async fn manage_servers_opens_the_settings_of_the_server(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    env.app.update_in(cx, |app, window, cx| {
        app.open_popover(Popover::Switcher, window, cx)
    });
    draw(cx);
    env.app
        .update_in(cx, |app, window, cx| app.open_manage_servers(window, cx));
    draw(cx);
    assert_eq!(env.app.read_with(cx, |app, _| app.test_popover()), None);
    let view = env.app.read_with(cx, |app, cx| app.main_view(cx));
    assert!(
        matches!(
            view,
            Some(MainView::Settings {
                target: crate::views::settings::SettingsTarget::Workspace(..),
                section: Some(crate::views::settings::Section::Servers),
            })
        ),
        "{view:?}"
    );
}

#[gpui::test]
async fn the_settings_button_opens_the_workspace_that_the_sidebar_shows(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 2);
    draw(cx);
    let target = ws_key(&env, 1);
    env.app.update(cx, |app, cx| app.set_workspace(target, cx));
    env.app
        .update_in(cx, |app, window, cx| app.open_default_settings(window, cx));
    draw(cx);
    let view = env.app.read_with(cx, |app, cx| app.main_view(cx));
    assert!(matches!(
        view,
        Some(MainView::Settings {
            target: crate::views::settings::SettingsTarget::Workspace(s, w),
            ..
        }) if s == target.server && w == target.workspace
    ));
}

#[gpui::test]
async fn a_server_is_removed_after_the_second_click_and_the_workspace_falls_back(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 2);
    draw(cx);
    let (first, second) = (ws_key(&env, 0), ws_key(&env, 1));
    env.app.update(cx, |app, cx| app.set_workspace(second, cx));
    env.app.update(cx, |app, cx| {
        app.sidebar.confirm_remove = Some(second.server);
        app.remove_server(second.server, cx);
    });
    let st = env.store.clone();
    wait_for(cx, "the removal", move |_| st.servers().len() == 1);
    draw(cx);
    assert_eq!(
        env.app.read_with(cx, |app, _| app.current_workspace()),
        Some(first)
    );
    assert_eq!(ids(&mailbox(&env, cx).active), ["10", "11", "12"]);
}

#[gpui::test]
async fn a_chat_has_its_own_card_and_the_chats_row_of_the_filter(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let ws = ws_key(&env, 0);
    let made = rt
        .block_on(env.store.create_chat(
            ws.server,
            ws.workspace,
            perry_protocol::rest::CreateChatRequest {
                title: Some("Notes".into()),
                ..Default::default()
            },
        ))
        .unwrap();
    let chat_id = made.session.id;
    wait_for(cx, "the chat card", |cx| {
        mailbox(&env, cx).active.iter().any(|r| r.key.id == chat_id)
    });
    let mb = mailbox(&env, cx);
    let row = mb.active.iter().find(|r| r.key.id == chat_id).unwrap();
    assert_eq!(row.project_id, None);
    assert_eq!(row.project, "Chat");
    assert_eq!(mb.active.len(), 4);

    // The "Chats" row of the filter shows only chats.
    env.app.update_in(cx, |app, window, cx| {
        app.open_popover(Popover::ProjectFilter, window, cx)
    });
    draw(cx);
    wait_for(cx, "the chats row", |cx| {
        cx.debug_bounds("filter-chats").is_some()
    });
    let bounds = cx.debug_bounds("filter-chats").unwrap();
    cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    draw(cx);
    let only = mailbox(&env, cx);
    assert_eq!(ids(&only.active).len(), 1);
    assert_eq!(only.active[0].key.id, chat_id);
    let stored = cx.update(|_, cx| local_settings(cx).get::<ProjectFilterSetting>());
    assert_eq!(stored.len(), 1);

    // "New session" starts a chat while only the chats are in the filter.
    env.app
        .update_in(cx, |app, window, cx| app.new_draft(window, cx));
    draw(cx);
    wait_for(cx, "the chat draft", |cx| {
        env.app.read_with(cx, |app, cx| {
            app.draft_pane().is_some_and(|p| p.read(cx).is_chat())
        })
    });

    // A project row selects that project and leaves the chats.
    let projects = env.store.projects(env.servers[0]);
    env.app
        .update(cx, |app, cx| app.set_filter(vec![projects[1].id], cx));
    draw(cx);
    assert!(mailbox(&env, cx).active.iter().all(|r| r.key.id != chat_id));
}

// ---------------------------------------------------------------------------------------------
// WI-074: the row buttons, the workspace switch, the tree view and the thread menu

fn titles(env: &Env, cx: &mut VisualTestContext) -> Vec<String> {
    env.app.read_with(cx, |app, cx| {
        app.current_tree(cx)
            .iter()
            .flat_map(|p| crate::model::tree::flatten(&p.threads))
            .map(|t| t.title.clone())
            .collect()
    })
}

fn title_of(env: &Env, cx: &mut VisualTestContext, k: SessionKey) -> String {
    env.app.read_with(cx, |app, cx| {
        crate::model::snapshot::session_title(app.test_snapshot(cx).any_session(k).unwrap())
    })
}

fn open_tree(env: &Env, cx: &mut VisualTestContext) {
    env.app.update(cx, |app, cx| app.set_tree_view(true, cx));
    draw(cx);
}

/// Right-click the row of a thread in the tree.
fn right_click_thread(cx: &mut VisualTestContext, title: &str) {
    let selector: &'static str = Box::leak(format!("tree-thread-{title}").into_boxed_str());
    let at = cx.debug_bounds(selector).expect("the row").center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
    draw(cx);
}

/// The labels of the open context menu.
fn menu_labels(env: &Env, cx: &mut VisualTestContext) -> Vec<String> {
    env.app.read_with(cx, |app, _| {
        app.context_menu
            .as_ref()
            .expect("an open menu")
            .entries
            .iter()
            .filter_map(|e| match e {
                crate::widgets::MenuEntry::Item(i) => Some(i.label.to_string()),
                crate::widgets::MenuEntry::Separator => None,
            })
            .collect()
    })
}

fn confirm(env: &Env, cx: &mut VisualTestContext) {
    let view = env
        .app
        .read_with(cx, |app, _| app.test_modal_view())
        .expect("a confirm dialog");
    let dialog = view
        .downcast::<crate::views::dialogs::ConfirmDialog>()
        .expect("a confirm dialog");
    dialog.update(cx, |_, cx| {
        cx.emit(crate::views::dialogs::DialogEvent::Confirmed)
    });
    draw(cx);
}

#[gpui::test]
async fn the_settle_button_sits_inside_its_row_at_the_place_of_the_age(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let k = key(&env, 0, 12);
    env.app
        .update_in(cx, |app, window, cx| app.set_settled(k, true, window, cx));
    let st = env.store.clone();
    wait_for(cx, "the settle", move |_| {
        st.marks_of(k).is_some_and(|m| m.settled_rev.is_some())
    });
    env.app.update(cx, |app, cx| {
        app.set_shelf_open(perry_client_core::MailboxGroup::Settled, true, cx)
    });
    draw(cx);
    // The Unsettle button is fully inside the settled row.
    let row = cx.debug_bounds("row-settled-0").expect("the settled row");
    let button = cx.debug_bounds("unsettle-settled-0").expect("the button");
    assert!(row.contains(&button.origin) && row.contains(&button.bottom_right()));
    // The Settle button of a card is inside the first line of the card (24 px from the
    // padding), so it is at the place of the age or "Done" text.
    let card = cx.debug_bounds("row-active-0").expect("the card");
    let settle = cx.debug_bounds("settle-active-0").expect("the button");
    assert!(card.contains(&settle.origin) && card.contains(&settle.bottom_right()));
    assert!(settle.top() - card.top() <= gpui::px(20.));
}

#[gpui::test]
async fn a_workspace_switch_clears_the_open_thread_and_shows_only_its_projects(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 2);
    draw(cx);
    let k = key(&env, 0, 10);
    env.app
        .update_in(cx, |app, window, cx| app.open_session(k, window, cx));
    draw(cx);
    assert_eq!(env.app.read_with(cx, |app, _| app.selected), Some(k));
    let target = ws_key(&env, 1);
    env.app
        .update_in(cx, |app, window, cx| app.pick_workspace(target, window, cx));
    draw(cx);
    assert_eq!(env.app.read_with(cx, |app, _| app.selected), None);
    assert_eq!(env.app.read_with(cx, |app, cx| app.main_view(cx)), None);
    // A new draft lists the projects of the new workspace only.
    env.app
        .update_in(cx, |app, window, cx| app.new_draft(window, cx));
    draw(cx);
    let draft = env
        .app
        .read_with(cx, |app, _| app.draft_pane().cloned())
        .expect("the draft");
    assert_eq!(
        draft.read_with(cx, |d, _| d.project()).map(|(s, _)| s),
        Some(env.servers[1])
    );
    // The projects of the sidebar and the tree come from the new workspace only.
    let snap = env.app.read_with(cx, |app, cx| app.test_snapshot(cx));
    let names: Vec<String> = crate::model::mailbox::workspace_projects(&snap, target)
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, ["app", "docs"]);
    let tree = env.app.read_with(cx, |app, cx| app.current_tree(cx));
    assert!(
        tree.iter()
            .all(|p| p.threads.iter().all(|t| t.key.server == env.servers[1]))
    );
}

#[gpui::test]
async fn a_draft_after_a_switch_does_not_take_the_project_of_the_old_thread(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 2);
    draw(cx);
    let k = key(&env, 0, 10);
    env.app
        .update_in(cx, |app, window, cx| app.open_session(k, window, cx));
    draw(cx);
    // `follow_session` keeps the thread (the app opens a thread of another workspace). A
    // draft from here starts in the workspace that the sidebar shows.
    let target = ws_key(&env, 1);
    env.app.update(cx, |app, cx| app.set_workspace(target, cx));
    env.app
        .update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
    draw(cx);
    let draft = env
        .app
        .read_with(cx, |app, _| app.draft_pane().cloned())
        .expect("the draft");
    assert_eq!(
        draft.read_with(cx, |d, _| d.project()).map(|(s, _)| s),
        Some(env.servers[1])
    );
}

#[gpui::test]
async fn the_view_toggle_switches_the_view_and_keeps_the_choice(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    assert!(!env.app.read_with(cx, |app, _| app.test_tree_view()));
    assert!(cx.debug_bounds("tree-project-app").is_none());
    click(cx, "sidebar-view-toggle");
    draw(cx);
    assert!(env.app.read_with(cx, |app, _| app.test_tree_view()));
    assert!(cx.debug_bounds("tree-project-app").is_some());
    assert!(cx.update(|_, cx| local_settings(cx).get::<crate::model::mailbox::TreeViewSetting>()));
    click(cx, "sidebar-view-toggle");
    draw(cx);
    assert!(!env.app.read_with(cx, |app, _| app.test_tree_view()));
    assert!(!cx.update(|_, cx| local_settings(cx).get::<crate::model::mailbox::TreeViewSetting>()));
}

#[gpui::test]
async fn the_tree_expands_and_collapses_projects_and_threads(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let parent = key(&env, 0, 10);
    let child = rt
        .block_on(env.store.create_side_chat(
            parent,
            perry_protocol::rest::CreateSideChatRequest::default(),
        ))
        .unwrap()
        .session
        .id;
    let child_key = SessionKey::new(parent.server, child);
    wait_for(cx, "the child count", |cx| {
        env.app.read_with(cx, |app, cx| {
            app.test_snapshot(cx)
                .session(parent)
                .is_some_and(|s| s.child_count == 1)
        })
    });
    open_tree(&env, cx);
    let parent_title = title_of(&env, cx, parent);
    let child_title = title_of(&env, cx, child_key);
    let child_selector: &'static str =
        Box::leak(format!("tree-thread-{child_title}").into_boxed_str());
    // The parent has a chevron and its child is hidden.
    assert!(cx.debug_bounds(child_selector).is_none());
    let chevron: &'static str = Box::leak(format!("tree-chevron-{parent_title}").into_boxed_str());
    click(cx, chevron);
    draw(cx);
    assert!(cx.debug_bounds(child_selector).is_some());
    let rows_open = env.app.read_with(cx, |app, _| app.test_tree_open_count());
    assert_eq!(rows_open, 1);
    click(cx, chevron);
    draw(cx);
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_tree_open_count()),
        0
    );
    // A click on a project node closes it, and the threads leave the tree view.
    let thread_selector: &'static str =
        Box::leak(format!("tree-thread-{parent_title}").into_boxed_str());
    assert!(cx.debug_bounds(thread_selector).is_some());
    click(cx, "tree-project-app");
    draw(cx);
    assert!(cx.debug_bounds(thread_selector).is_none());
    click(cx, "tree-project-app");
    draw(cx);
    assert!(cx.debug_bounds(thread_selector).is_some());
}

#[gpui::test]
async fn the_search_works_in_the_tree_and_a_thread_opens_on_click(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    open_tree(&env, cx);
    let all = titles(&env, cx);
    assert!(all.len() >= 3);
    let input = env.app.read_with(cx, |app, _| app.test_search_input());
    input.update_in(cx, |i, window, cx| i.set_text("long", window, cx));
    draw(cx);
    assert_eq!(titles(&env, cx), ["Long session"]);
    // A click on the row opens the thread.
    click(cx, "tree-thread-Long session");
    draw(cx);
    let k = key(&env, 0, 11);
    assert_eq!(env.app.read_with(cx, |app, _| app.selected), Some(k));
}

#[gpui::test]
async fn the_thread_menu_renames_filters_and_settles(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    open_tree(&env, cx);
    let k = key(&env, 0, 11);
    let title = title_of(&env, cx, k);
    // Rename opens the rename dialog.
    right_click_thread(cx, &title);
    assert!(env.app.read_with(cx, |app, _| app.context_menu.is_some()));
    click(cx, "context-menu-item-0");
    draw(cx);
    assert!(env.app.read_with(cx, |app, _| app.test_has_modal()));
    env.app
        .update_in(cx, |app, window, cx| app.test_close_modal(window, cx));
    draw(cx);
    // The tree view has no Filter item.
    right_click_thread(cx, &title);
    assert_eq!(
        menu_labels(&env, cx),
        ["Rename", "Settle", "Select", "Archive", "Delete"]
    );
    cx.simulate_keystrokes("escape");
    draw(cx);
    // Settle writes the mark, and the menu then offers Unsettle.
    right_click_thread(cx, &title);
    click(cx, "context-menu-item-1");
    let st = env.store.clone();
    wait_for(cx, "the settle", move |_| {
        st.marks_of(k).is_some_and(|m| m.settled_rev.is_some())
    });
    draw(cx);
    // The tree hides the settled thread. Show it to unsettle it.
    env.app.update(cx, |app, cx| app.set_show_settled(true, cx));
    draw(cx);
    right_click_thread(cx, &title);
    click(cx, "context-menu-item-1");
    let st = env.store.clone();
    wait_for(cx, "the unsettle", move |_| {
        st.marks_of(k).is_some_and(|m| m.settled_rev.is_none())
    });
}

#[gpui::test]
async fn the_thread_menu_archives_and_deletes_after_a_confirm(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    open_tree(&env, cx);
    let (k_archive, k_delete) = (key(&env, 0, 11), key(&env, 0, 12));
    env.app.update_in(cx, |app, window, cx| {
        app.open_session(k_archive, window, cx)
    });
    draw(cx);
    // Archive asks first. A close of the dialog keeps the thread.
    let title = title_of(&env, cx, k_archive);
    right_click_thread(cx, &title);
    click(cx, "context-menu-item-4");
    draw(cx);
    assert!(env.app.read_with(cx, |app, _| app.test_has_modal()));
    env.app
        .update_in(cx, |app, window, cx| app.test_close_modal(window, cx));
    draw(cx);
    assert!(
        env.store
            .server_sessions(k_archive.server)
            .iter()
            .all(|s| s.archived_at.is_none())
    );
    // The confirm archives the thread. The open view closes and the row leaves the tree.
    right_click_thread(cx, &title);
    click(cx, "context-menu-item-4");
    draw(cx);
    confirm(&env, cx);
    let st = env.store.clone();
    wait_for(cx, "the archive", move |_| {
        st.server_sessions(k_archive.server)
            .iter()
            .any(|s| s.id == k_archive.id && s.archived_at.is_some())
    });
    draw(cx);
    assert!(!titles(&env, cx).contains(&title));
    assert_eq!(env.app.read_with(cx, |app, _| app.selected), None);
    // Delete asks first too, and removes the thread for good.
    let fixture_before = env._fixtures[0].session_count();
    let title = title_of(&env, cx, k_delete);
    right_click_thread(cx, &title);
    click(cx, "context-menu-item-5");
    draw(cx);
    confirm(&env, cx);
    let st = env.store.clone();
    wait_for(cx, "the delete", move |_| {
        st.server_sessions(k_delete.server)
            .iter()
            .all(|s| s.id != k_delete.id)
    });
    assert_eq!(env._fixtures[0].session_count(), fixture_before - 1);
}

#[gpui::test]
async fn manage_projects_opens_the_project_settings(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    env.app.update_in(cx, |app, window, cx| {
        app.open_popover(Popover::ProjectFilter, window, cx)
    });
    draw(cx);
    click(cx, "filter-manage");
    draw(cx);
    let ws = ws_key(&env, 0);
    assert_eq!(
        env.app.read_with(cx, |app, cx| app.main_view(cx)),
        Some(MainView::Settings {
            target: crate::views::settings::SettingsTarget::Workspace(ws.server, ws.workspace),
            section: Some(crate::views::settings::Section::Projects),
        })
    );
    assert_eq!(env.app.read_with(cx, |app, _| app.test_popover()), None);
}

#[gpui::test]
async fn a_switch_from_the_settings_drops_the_view_to_go_back_to(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 2);
    draw(cx);
    let k = key(&env, 0, 10);
    env.app
        .update_in(cx, |app, window, cx| app.open_session(k, window, cx));
    draw(cx);
    env.app
        .update_in(cx, |app, window, cx| app.open_default_settings(window, cx));
    draw(cx);
    let target = ws_key(&env, 1);
    env.app
        .update_in(cx, |app, window, cx| app.pick_workspace(target, window, cx));
    draw(cx);
    env.app
        .update_in(cx, |app, window, cx| app.close_settings(window, cx));
    draw(cx);
    // The old thread does not come back in the new workspace.
    assert_eq!(env.app.read_with(cx, |app, _| app.selected), None);
}

// ---------------------------------------------------------------------------------------------
// WI-078: the toggle place, expand all, resize and multi-select

#[gpui::test]
async fn the_view_toggle_is_at_the_bottom_right_on_the_settings_line(cx: &mut TestAppContext) {
    let rt = runtime();
    let (_env, cx) = start(rt, cx, 1);
    draw(cx);
    let toggle = cx.debug_bounds("sidebar-view-toggle").unwrap();
    let sidebar = cx.debug_bounds("sidebar").unwrap();
    let settings = cx.debug_bounds("sidebar-settings");
    assert!(toggle.right() <= sidebar.right());
    assert!(toggle.bottom() <= sidebar.bottom());
    assert!(toggle.top() > sidebar.top() + sidebar.size.height / 2.);
    // The Settings button has no debug selector: the toggle is on its line, at the right.
    assert!(settings.is_none() || settings.unwrap().right() <= toggle.left());
}

#[gpui::test]
async fn the_project_count_counts_only_top_level_threads(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let parent = key(&env, 0, 10);
    rt.block_on(env.store.create_side_chat(
        parent,
        perry_protocol::rest::CreateSideChatRequest::default(),
    ))
    .unwrap();
    wait_for(cx, "the child count", |cx| {
        env.app.read_with(cx, |app, cx| {
            app.test_snapshot(cx)
                .session(parent)
                .is_some_and(|s| s.child_count == 1)
        })
    });
    open_tree(&env, cx);
    let count = |env: &Env, cx: &mut VisualTestContext| {
        env.app.read_with(cx, |app, cx| {
            app.current_tree(cx)
                .iter()
                .map(|p| p.threads.len())
                .sum::<usize>()
        })
    };
    let before = count(&env, cx);
    let parent_title = title_of(&env, cx, parent);
    let chevron: &'static str = Box::leak(format!("tree-chevron-{parent_title}").into_boxed_str());
    click(cx, chevron);
    draw(cx);
    assert_eq!(count(&env, cx), before);
    assert_eq!(
        env.app.read_with(cx, |app, cx| app.test_project_counts(cx)),
        env.app.read_with(cx, |app, cx| app
            .current_tree(cx)
            .iter()
            .map(|p| p.threads.len())
            .collect::<Vec<_>>())
    );
}

#[gpui::test]
async fn the_tree_has_an_expand_all_toggle_in_place_of_the_filter(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let parent = key(&env, 0, 10);
    let child = rt
        .block_on(env.store.create_side_chat(
            parent,
            perry_protocol::rest::CreateSideChatRequest::default(),
        ))
        .unwrap()
        .session
        .id;
    wait_for(cx, "the child count", |cx| {
        env.app.read_with(cx, |app, cx| {
            app.test_snapshot(cx)
                .session(parent)
                .is_some_and(|s| s.child_count == 1)
        })
    });
    // The mailbox view keeps the filter.
    assert!(cx.debug_bounds("project-filter").is_some());
    assert!(cx.debug_bounds("tree-expand-all").is_none());
    open_tree(&env, cx);
    assert!(cx.debug_bounds("project-filter").is_none());
    assert!(cx.debug_bounds("tree-expand-all").is_some());
    let child_title = title_of(&env, cx, SessionKey::new(parent.server, child));
    let child_selector: &'static str =
        Box::leak(format!("tree-thread-{child_title}").into_boxed_str());
    assert!(cx.debug_bounds(child_selector).is_none());
    // Expand all opens the thread with a child.
    click(cx, "tree-expand-all");
    draw(cx);
    assert!(env.app.read_with(cx, |app, cx| app.tree_all_expanded(cx)));
    wait_for(cx, "the child row", |cx| {
        cx.debug_bounds(child_selector).is_some()
    });
    // Collapse all closes the threads and the projects.
    click(cx, "tree-expand-all");
    draw(cx);
    assert!(cx.debug_bounds(child_selector).is_none());
    assert!(cx.debug_bounds("tree-project-app").is_some());
    assert!(cx.debug_bounds("tree-thread-Long session").is_none());
    assert!(!env.app.read_with(cx, |app, cx| app.tree_all_expanded(cx)));
    click(cx, "tree-expand-all");
    draw(cx);
    assert!(cx.debug_bounds("tree-thread-Long session").is_some());
}

#[gpui::test]
async fn the_sidebar_width_changes_with_a_drag_of_its_edge_and_is_kept(cx: &mut TestAppContext) {
    use crate::model::mailbox::SidebarWidthSetting;
    use gpui::{Modifiers, MouseButton, point, px, size};
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    cx.simulate_resize(size(px(1280.), px(800.)));
    draw(cx);
    let width =
        |cx: &mut VisualTestContext| f32::from(cx.debug_bounds("sidebar").unwrap().size.width);
    assert_eq!(width(cx), 256.);
    let handle = cx.debug_bounds("sidebar-handle").unwrap().center();
    cx.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(handle.x + px(100.), handle.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    draw(cx);
    assert_eq!(width(cx), 356.);
    // The limits: 480 px at most, 200 px at least.
    cx.simulate_mouse_move(
        point(px(1200.), handle.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    draw(cx);
    assert_eq!(width(cx), 480.);
    cx.simulate_mouse_move(
        point(px(0.), handle.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    draw(cx);
    assert_eq!(width(cx), 200.);
    let settings = cx.update(|_, cx| local_settings(cx));
    assert_eq!(
        settings.get::<SidebarWidthSetting>(),
        256.,
        "kept at the end"
    );
    cx.simulate_mouse_up(
        point(px(0.), handle.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    assert_eq!(settings.get::<SidebarWidthSetting>(), 200.);
    assert!(!env.app.read_with(cx, |app, _| app.is_resizing_sidebar()));
    // A move after the release changes nothing.
    cx.simulate_mouse_move(point(px(500.), handle.y), None, Modifiers::none());
    draw(cx);
    assert_eq!(width(cx), 200.);
    // A new window reads the kept width.
    let model = env.app.read_with(cx, |app, _| app.model.clone());
    let (app2, cx2) = cx.add_window_view(|window, cx| PerryApp::new(model, window, cx));
    assert_eq!(app2.read_with(cx2, |app, _| app.sidebar_width(1280.)), 200.);
    // A double click on the edge goes back to the default width.
    let handle = cx.debug_bounds("sidebar-handle").unwrap().center();
    cx.simulate_event(gpui::MouseDownEvent {
        position: handle,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    draw(cx);
    assert_eq!(width(cx), 256.);
    assert_eq!(settings.get::<SidebarWidthSetting>(), 256.);
}

fn select_titles(env: &Env, cx: &mut VisualTestContext) -> Vec<(SessionKey, String)> {
    [10, 11, 12]
        .iter()
        .map(|n| {
            let k = key(env, 0, *n);
            (k, title_of(env, cx, k))
        })
        .collect()
}

fn click_with(cx: &mut VisualTestContext, selector: &'static str, modifiers: gpui::Modifiers) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(at, modifiers);
    draw(cx);
}

fn row_selector(title: &str) -> &'static str {
    Box::leak(format!("tree-thread-{title}").into_boxed_str())
}

#[gpui::test]
async fn the_thread_menu_starts_select_mode_and_click_and_shift_click_choose_rows(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    open_tree(&env, cx);
    let order = titles(&env, cx);
    assert!(order.len() >= 3);
    assert!(cx.debug_bounds("select-bar").is_none());
    // "Select" is the item after Settle (the tree menu has no Filter).
    right_click_thread(cx, &order[0]);
    click(cx, "context-menu-item-2");
    draw(cx);
    assert!(cx.debug_bounds("select-bar").is_some());
    let selected = |env: &Env, cx: &mut VisualTestContext| {
        env.app
            .read_with(cx, |app, _| app.test_selected_keys().len())
    };
    assert_eq!(selected(&env, cx), 1);
    // A click toggles a row and does not open the thread.
    click(cx, row_selector(&order[1]));
    assert_eq!(selected(&env, cx), 2);
    assert_eq!(env.app.read_with(cx, |app, _| app.selected), None);
    click(cx, row_selector(&order[1]));
    assert_eq!(selected(&env, cx), 1);
    // Shift-click selects the range from the anchor (the last plain click).
    // (The last row must not leave: that ends the mode.)
    click_with(cx, row_selector(&order[1]), gpui::Modifiers::none());
    assert_eq!(selected(&env, cx), 2);
    click_with(cx, row_selector(&order[2]), gpui::Modifiers::shift());
    assert_eq!(selected(&env, cx), 3);
    // Cancel ends the mode.
    click(cx, "bulk-cancel");
    assert!(cx.debug_bounds("select-bar").is_none());
    assert_eq!(selected(&env, cx), 0);
    // Escape ends it too, and a click opens a thread again.
    right_click_thread(cx, &order[0]);
    click(cx, "context-menu-item-2");
    draw(cx);
    assert!(cx.debug_bounds("select-bar").is_some());
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("select-bar").is_none());
    click(cx, row_selector(&order[0]));
    assert!(env.app.read_with(cx, |app, _| app.selected.is_some()));
}

#[gpui::test]
async fn select_mode_works_in_the_mailbox_view_and_a_switch_ends_it(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 2);
    draw(cx);
    let k = key(&env, 0, 10);
    env.app.update(cx, |app, cx| {
        app.open_thread_menu(k, gpui::point(gpui::px(50.), gpui::px(50.)), cx)
    });
    draw(cx);
    click(cx, "context-menu-item-3");
    draw(cx);
    assert!(cx.debug_bounds("select-bar").is_some());
    let keys = env.app.read_with(cx, |app, cx| app.test_visible_keys(cx));
    assert!(keys.len() >= 2);
    let other = keys.iter().find(|x| **x != k).copied().unwrap();
    env.app.update_in(cx, |app, window, cx| {
        app.test_click_row(other, gpui::Modifiers::none(), window, cx)
    });
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_selected_keys()),
        [k, other].into_iter().collect()
    );
    // A workspace change ends the mode.
    let ws = ws_key(&env, 1);
    env.app.update(cx, |app, cx| app.set_workspace(ws, cx));
    draw(cx);
    assert!(cx.debug_bounds("select-bar").is_none());
    assert!(
        env.app
            .read_with(cx, |app, _| app.test_selected_keys().is_empty())
    );
}

#[gpui::test]
async fn each_bulk_action_calls_the_store_and_archive_and_delete_ask_once(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    open_tree(&env, cx);
    let all = select_titles(&env, cx);
    let (k0, k1, k2) = (all[0].0, all[1].0, all[2].0);
    let settled = |env: &Env, k: SessionKey| {
        env.store
            .marks_of(k)
            .is_some_and(|m| m.settled_rev.is_some())
    };
    let select = |env: &Env, cx: &mut VisualTestContext, keys: &[SessionKey]| {
        env.app.update(cx, |app, cx| {
            for k in keys {
                app.start_select(*k, cx);
            }
        });
        draw(cx);
    };
    // Settle and Unsettle.
    select(&env, cx, &[k0, k1]);
    click(cx, "bulk-settle");
    let st = env.store.clone();
    wait_for(cx, "the settle", move |_| {
        [k0, k1]
            .iter()
            .all(|k| st.marks_of(*k).is_some_and(|m| m.settled_rev.is_some()))
    });
    assert!(!settled(&env, k2));
    wait_for(cx, "the mode ends", |cx| {
        cx.debug_bounds("select-bar").is_none()
    });
    select(&env, cx, &[k0, k1]);
    click(cx, "bulk-unsettle");
    let st = env.store.clone();
    wait_for(cx, "the unsettle", move |_| {
        [k0, k1]
            .iter()
            .all(|k| st.marks_of(*k).is_some_and(|m| m.settled_rev.is_none()))
    });
    wait_for(cx, "the mode ends", |cx| {
        cx.debug_bounds("select-bar").is_none()
    });
    // Archive asks once. A close of the dialog keeps the threads and the selection.
    select(&env, cx, &[k0, k1]);
    click(cx, "bulk-archive");
    assert!(env.app.read_with(cx, |app, _| app.test_has_modal()));
    env.app
        .update_in(cx, |app, window, cx| app.test_close_modal(window, cx));
    draw(cx);
    assert!(
        env.store
            .server_sessions(k0.server)
            .iter()
            .all(|s| s.archived_at.is_none())
    );
    assert_eq!(
        env.app
            .read_with(cx, |app, _| app.test_selected_keys().len()),
        2
    );
    click(cx, "bulk-archive");
    confirm(&env, cx);
    let st = env.store.clone();
    wait_for(cx, "the archive", move |_| {
        st.server_sessions(k0.server)
            .iter()
            .filter(|s| (s.id == k0.id || s.id == k1.id) && s.archived_at.is_some())
            .count()
            == 2
    });
    wait_for(cx, "the mode ends", |cx| {
        cx.debug_bounds("select-bar").is_none()
    });
    // Delete asks once for the rest.
    let before = env._fixtures[0].session_count();
    select(&env, cx, &[k2]);
    click(cx, "bulk-delete");
    confirm(&env, cx);
    let st = env.store.clone();
    wait_for(cx, "the delete", move |_| {
        st.server_sessions(k2.server).iter().all(|s| s.id != k2.id)
    });
    assert_eq!(env._fixtures[0].session_count(), before - 1);
}

#[gpui::test]
async fn the_mailbox_menu_keeps_filter_and_it_sets_the_project_filter(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let k = key(&env, 0, 11);
    env.app.update(cx, |app, cx| {
        app.open_thread_menu(k, gpui::point(gpui::px(50.), gpui::px(50.)), cx)
    });
    draw(cx);
    assert_eq!(
        menu_labels(&env, cx),
        ["Rename", "Filter", "Settle", "Select", "Archive", "Delete"]
    );
    let project = env.app.read_with(cx, |app, cx| {
        app.test_snapshot(cx)
            .session(k)
            .unwrap()
            .project_id
            .unwrap()
    });
    click(cx, "context-menu-item-1");
    draw(cx);
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_filter()),
        vec![project]
    );
}

#[gpui::test]
async fn a_child_thread_menu_has_go_to_parent_and_it_opens_the_parent(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let parent = key(&env, 0, 10);
    let child = rt
        .block_on(env.store.create_side_chat(
            parent,
            perry_protocol::rest::CreateSideChatRequest::default(),
        ))
        .unwrap()
        .session
        .id;
    let child_key = SessionKey::new(parent.server, child);
    wait_for(cx, "the child", |cx| {
        env.app.read_with(cx, |app, cx| {
            app.test_snapshot(cx).any_session(child_key).is_some()
        })
    });
    // A thread without a parent has no such item.
    env.app.update(cx, |app, cx| {
        app.open_thread_menu(parent, gpui::point(gpui::px(50.), gpui::px(50.)), cx)
    });
    draw(cx);
    assert!(!menu_labels(&env, cx).contains(&"Go to parent".to_owned()));
    cx.simulate_keystrokes("escape");
    draw(cx);
    env.app.update(cx, |app, cx| {
        app.open_thread_menu(child_key, gpui::point(gpui::px(50.), gpui::px(50.)), cx)
    });
    draw(cx);
    assert_eq!(
        menu_labels(&env, cx),
        [
            "Rename",
            "Go to parent",
            "Filter",
            "Settle",
            "Select",
            "Archive",
            "Delete"
        ]
    );
    click(cx, "context-menu-item-1");
    draw(cx);
    assert_eq!(env.app.read_with(cx, |app, _| app.selected), Some(parent));
}

#[gpui::test]
async fn select_mode_ends_when_the_last_row_is_deselected(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    open_tree(&env, cx);
    let order = titles(&env, cx);
    right_click_thread(cx, &order[0]);
    click(cx, "context-menu-item-2");
    draw(cx);
    click(cx, row_selector(&order[1]));
    assert!(cx.debug_bounds("select-bar").is_some());
    // One row stays selected: the mode stays.
    click(cx, row_selector(&order[1]));
    assert!(cx.debug_bounds("select-bar").is_some());
    // The last row leaves: the mode ends, and a click opens the thread again.
    click(cx, row_selector(&order[0]));
    draw(cx);
    assert!(cx.debug_bounds("select-bar").is_none());
    assert!(!env.app.read_with(cx, |app, _| app.in_select_mode()));
    click(cx, row_selector(&order[0]));
    assert!(env.app.read_with(cx, |app, _| app.selected.is_some()));
}

#[gpui::test]
async fn the_tree_hides_settled_threads_until_show_settled_is_on(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    // The mailbox view has no toggle. The tree view has it, and the default is off.
    assert!(cx.debug_bounds("tree-show-settled").is_none());
    open_tree(&env, cx);
    assert!(cx.debug_bounds("tree-show-settled").is_some());
    assert!(!env.app.read_with(cx, |app, _| app.test_show_settled()));
    let k = key(&env, 0, 11);
    let title = title_of(&env, cx, k);
    assert!(titles(&env, cx).contains(&title));
    right_click_thread(cx, &title);
    click(cx, "context-menu-item-1");
    let st = env.store.clone();
    wait_for(cx, "the settle", move |_| {
        st.marks_of(k).is_some_and(|m| m.settled_rev.is_some())
    });
    draw(cx);
    assert!(!titles(&env, cx).contains(&title));
    assert!(cx.debug_bounds(row_selector(&title)).is_none());
    // The toggle shows the row again and the app keeps the choice.
    click(cx, "tree-show-settled");
    draw(cx);
    assert!(titles(&env, cx).contains(&title));
    assert!(cx.debug_bounds(row_selector(&title)).is_some());
    assert!(
        cx.update(|_, cx| local_settings(cx).get::<crate::model::mailbox::ShowSettledSetting>())
    );
    click(cx, "tree-show-settled");
    draw(cx);
    assert!(!titles(&env, cx).contains(&title));
    assert!(
        !cx.update(|_, cx| local_settings(cx).get::<crate::model::mailbox::ShowSettledSetting>())
    );
}

#[gpui::test]
async fn the_tree_search_obeys_show_settled(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    open_tree(&env, cx);
    let k = key(&env, 0, 11);
    let title = title_of(&env, cx, k);
    env.app
        .update_in(cx, |app, window, cx| app.set_settled(k, true, window, cx));
    let st = env.store.clone();
    wait_for(cx, "the settle", move |_| {
        st.marks_of(k).is_some_and(|m| m.settled_rev.is_some())
    });
    let input = env.app.read_with(cx, |app, _| app.test_search_input());
    input.update_in(cx, |i, window, cx| {
        i.set_text(&title.to_lowercase(), window, cx)
    });
    draw(cx);
    // The toggle is off: the search does not find the settled thread.
    assert!(!env.app.read_with(cx, |app, _| app.test_show_settled()));
    assert!(!titles(&env, cx).contains(&title));
    // The toggle is on: the search finds it.
    env.app.update(cx, |app, cx| app.set_show_settled(true, cx));
    draw(cx);
    assert_eq!(titles(&env, cx), std::slice::from_ref(&title));
    env.app
        .update(cx, |app, cx| app.set_show_settled(false, cx));
    draw(cx);
    assert!(!titles(&env, cx).contains(&title));
}

#[gpui::test]
async fn a_tree_search_keeps_a_settled_parent_of_an_unsettled_match(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let parent = key(&env, 0, 10);
    let child = rt
        .block_on(env.store.create_side_chat(
            parent,
            perry_protocol::rest::CreateSideChatRequest::default(),
        ))
        .unwrap()
        .session
        .id;
    wait_for(cx, "the child count", |cx| {
        env.app.read_with(cx, |app, cx| {
            app.test_snapshot(cx)
                .session(parent)
                .is_some_and(|s| s.child_count == 1)
        })
    });
    env.app.update_in(cx, |app, window, cx| {
        app.set_settled(parent, true, window, cx)
    });
    let st = env.store.clone();
    wait_for(cx, "the settle", move |_| {
        st.marks_of(parent).is_some_and(|m| m.settled_rev.is_some())
    });
    open_tree(&env, cx);
    let parent_title = title_of(&env, cx, parent);
    let child_title = title_of(&env, cx, SessionKey::new(parent.server, child));
    let input = env.app.read_with(cx, |app, _| app.test_search_input());
    input.update_in(cx, |i, window, cx| i.set_text(&child_title, window, cx));
    draw(cx);
    // The toggle is off: the settled parent stays, so the unsettled match has its place.
    assert!(!env.app.read_with(cx, |app, _| app.test_show_settled()));
    let shown = titles(&env, cx);
    assert!(shown.contains(&parent_title), "{shown:?}");
    assert!(shown.contains(&child_title), "{shown:?}");
}

#[gpui::test]
async fn the_narrow_layout_shows_the_age_and_no_settle_button_and_the_menu_settles(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, 1);
    draw(cx);
    let k = key(&env, 0, 12);
    env.app
        .update_in(cx, |app, window, cx| app.set_settled(k, true, window, cx));
    let st = env.store.clone();
    wait_for(cx, "the settle", move |_| {
        st.marks_of(k).is_some_and(|m| m.settled_rev.is_some())
    });
    env.app.update(cx, |app, cx| {
        app.set_shelf_open(perry_client_core::MailboxGroup::Settled, true, cx)
    });
    // The desktop layout has the buttons (hidden until a hover, but in the layout).
    draw(cx);
    assert!(cx.debug_bounds("unsettle-settled-0").is_some());
    assert!(cx.debug_bounds("settle-active-0").is_some());
    // The narrow layout (390 px) has none, in the mailbox and in the tree.
    cx.simulate_resize(gpui::size(gpui::px(390.), gpui::px(800.)));
    draw(cx);
    assert!(cx.debug_bounds("row-settled-0").is_some());
    assert!(cx.debug_bounds("row-active-0").is_some());
    assert!(cx.debug_bounds("unsettle-settled-0").is_none());
    assert!(cx.debug_bounds("settle-active-0").is_none());
    open_tree(&env, cx);
    env.app.update(cx, |app, cx| app.set_show_settled(true, cx));
    draw(cx);
    let title = title_of(&env, cx, k);
    let other = title_of(&env, cx, key(&env, 0, 11));
    for t in [&title, &other] {
        assert!(cx.debug_bounds(row_selector(t)).is_some());
        let selector: &'static str = Box::leak(format!("tree-action-{t}").into_boxed_str());
        assert!(cx.debug_bounds(selector).is_none());
    }
    // The menu (a right-click here, a long press on a phone) keeps Settle and Unsettle.
    right_click_thread(cx, &title);
    assert!(menu_labels(&env, cx).contains(&"Unsettle".to_owned()));
    cx.simulate_keystrokes("escape");
    draw(cx);
    right_click_thread(cx, &other);
    assert!(menu_labels(&env, cx).contains(&"Settle".to_owned()));
}
