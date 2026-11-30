//! GPUI tests of the shared panel tabs (WI-097) with the fixture server.

use super::terminal::tests::{Env, keys, open_terminal, runtime, start, tabs, view, wait_for};
use crate::model::panel::PanelTab;
use gpui::TestAppContext;
use perry_protocol::PanelTab as Wire;

fn session(env: &Env) -> String {
    env.session.id.to_string()
}

fn file(path: &str) -> PanelTab {
    PanelTab::File(path.to_owned())
}

/// Load the list of the session, as the app does when it opens a session.
fn load(env: &Env, cx: &mut gpui::VisualTestContext) {
    env.app
        .update(cx, |app, cx| app.load_panel_tabs(env.session, cx));
    wait_for(cx, "the first list", |cx| {
        env.app
            .read_with(cx, |app, _| app.panel().is_synced(env.session))
    });
}

#[gpui::test]
async fn a_panel_tabs_event_changes_the_tabs(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    env.fixture
        .set_panel_tabs(&session(&env), vec![Wire::Files, Wire::File("a.rs".into())]);
    wait_for(cx, "the event", |cx| {
        tabs(&env, cx) == vec![PanelTab::Files, file("a.rs")]
    });
    // The user did not send anything.
    assert!(env.fixture.panel_tab_puts().is_empty());
    // The active tab is local: the first tab is active, and a change of the list keeps it.
    env.app.update(cx, |app, _| {
        app.panel_mut().activate(env.session, &file("a.rs"));
    });
    env.fixture.set_panel_tabs(
        &session(&env),
        vec![
            Wire::Files,
            Wire::File("a.rs".into()),
            Wire::File("b.rs".into()),
        ],
    );
    wait_for(cx, "the second event", |cx| tabs(&env, cx).len() == 3);
    let active = env.app.read_with(cx, |app, _| {
        app.panel().session(env.session).unwrap().active.clone()
    });
    assert_eq!(active, Some(file("a.rs")));
    // The server removes the active tab: the tab at its place is active.
    env.fixture
        .set_panel_tabs(&session(&env), vec![Wire::Files, Wire::File("b.rs".into())]);
    wait_for(cx, "the third event", |cx| tabs(&env, cx).len() == 2);
    let active = env.app.read_with(cx, |app, _| {
        app.panel().session(env.session).unwrap().active.clone()
    });
    assert_eq!(active, Some(file("b.rs")));
}

#[gpui::test]
async fn a_local_change_sends_one_write_with_the_known_revision(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    load(&env, cx);
    env.app.update(cx, |app, _| {
        app.panel_mut().open_tab(env.session, PanelTab::Files);
    });
    wait_for(cx, "the write", |_| env.fixture.panel_tab_puts().len() == 1);
    let puts = env.fixture.panel_tab_puts();
    assert_eq!(puts[0].0, session(&env));
    assert_eq!(
        (puts[0].1.rev, puts[0].1.tabs.clone()),
        (0, vec![Wire::Files])
    );
    assert_eq!(env.fixture.panel_tabs(&session(&env)).rev, 1);
    // A close is a second write with the new revision.
    env.app.update(cx, |app, _| {
        app.panel_mut().close_tab(env.session, &PanelTab::Files);
    });
    wait_for(cx, "the second write", |_| {
        env.fixture.panel_tab_puts().len() == 2
    });
    assert_eq!(env.fixture.panel_tab_puts()[1].1.rev, 1);
    assert!(env.fixture.panel_tabs(&session(&env)).tabs.is_empty());
}

#[gpui::test]
async fn a_conflict_plays_the_local_change_again_on_the_stored_list(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    load(&env, cx);
    // Another user changes the list. This client does not get the event.
    env.fixture
        .set_panel_tabs_quiet(&session(&env), vec![Wire::File("theirs.rs".into())]);
    env.app.update(cx, |app, _| {
        app.panel_mut().open_tab(env.session, file("mine.rs"));
    });
    wait_for(cx, "the second write", |_| {
        env.fixture.panel_tab_puts().len() == 1
    });
    let stored = env.fixture.panel_tabs(&session(&env));
    assert_eq!(stored.rev, 2);
    assert_eq!(
        stored.tabs,
        vec![Wire::File("theirs.rs".into()), Wire::File("mine.rs".into())]
    );
    // The write was made with the stored revision, after the conflict.
    assert_eq!(env.fixture.panel_tab_puts()[0].1.rev, 1);
    wait_for(cx, "the merged tabs", |cx| {
        tabs(&env, cx) == vec![file("theirs.rs"), file("mine.rs")]
    });
}

#[gpui::test]
async fn a_terminal_tab_is_shared_and_its_exit_removes_it_once(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    load(&env, cx);
    let key = open_terminal(&env, cx);
    let id = key.id.to_string();
    wait_for(cx, "the write", |_| env.fixture.panel_tab_puts().len() == 1);
    assert_eq!(
        env.fixture.panel_tab_puts()[0].1.tabs,
        vec![Wire::Terminal(key.id)]
    );
    // The shell exits. The server removes the tab and tells all clients.
    let v = view(&env, key, cx);
    v.update(cx, |v, cx| v.paste_text("exit\r", cx));
    wait_for(cx, "the tab close", |cx| tabs(&env, cx).is_empty());
    assert!(keys(&env, cx).is_empty());
    for _ in 0..10 {
        wait_for(cx, "a quiet moment", |_| true);
    }
    // One write added the tab, and one removal (by the server) took it away. This client's
    // own close of the tab did not make a second removal.
    assert_eq!(env.fixture.panel_tab_puts().len(), 1, "{id}");
    let stored = env.fixture.panel_tabs(&session(&env));
    assert_eq!((stored.rev, stored.tabs.len()), (2, 0));
}

#[gpui::test]
async fn a_terminal_tab_of_another_user_gets_a_view(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    load(&env, cx);
    // Another client makes a terminal and adds its tab to the shared list.
    let store = env.app.read_with(cx, |app, cx| app.store(cx));
    let terminal = runtime()
        .block_on(store.create_terminal(env.session, 80, 24))
        .unwrap();
    env.fixture
        .set_panel_tabs(&session(&env), vec![Wire::Terminal(terminal.id)]);
    wait_for(cx, "the view", |cx| keys(&env, cx).len() == 1);
    assert_eq!(
        tabs(&env, cx),
        vec![PanelTab::Terminal(terminal.id.to_string())]
    );
    // A terminal that is not open closes the tab for all users.
    let ghost: perry_protocol::TerminalId = "018f6b2e-7c41-7000-8000-0000000000aa".parse().unwrap();
    env.fixture.set_panel_tabs(
        &session(&env),
        vec![Wire::Terminal(terminal.id), Wire::Terminal(ghost)],
    );
    wait_for(cx, "the ghost goes", |_| {
        env.fixture.panel_tabs(&session(&env)).tabs == vec![Wire::Terminal(terminal.id)]
    });
}

#[gpui::test]
async fn the_tab_of_an_archived_side_chat_goes_for_all_users(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    load(&env, cx);
    // A side chat tab. This test uses the open session as the target, because the fixture
    // can archive it.
    env.app.update(cx, |app, _| {
        app.panel_mut().open_tab(env.session, PanelTab::Files);
        app.panel_mut()
            .open_tab(env.session, PanelTab::Chat(env.session));
    });
    wait_for(cx, "the write", |_| {
        env.fixture.panel_tabs(&session(&env)).tabs.len() == 2
    });
    let store = env.app.read_with(cx, |app, cx| app.store(cx));
    runtime()
        .block_on(store.archive_session(env.session, true))
        .unwrap();
    wait_for(cx, "the tab goes", |cx| {
        tabs(&env, cx) == vec![PanelTab::Files]
    });
    wait_for(cx, "the removal is shared", |_| {
        env.fixture.panel_tabs(&session(&env)).tabs == vec![Wire::Files]
    });
}
