//! Headless tests of the Runners page (WI-091) against the fixture, which has two runners:
//! `mac-mini` (macOS, online, label `team=ci`) and `linux-box` (Linux, offline).

use super::runners::RunnersView;
use super::tests::{Env, draw, open, runtime, show, start, wait_for, ws_target};
use super::{Section, SettingsPane};
use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;

fn page_of(env: &Env, cx: &mut VisualTestContext) -> (Entity<SettingsPane>, Entity<RunnersView>) {
    let pane = open(env, ws_target(env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(true))
    });
    show(&pane, Section::GlobalRunners, cx);
    let page = pane
        .read_with(cx, |p, _| p.test_runners())
        .expect("the page");
    wait_for(cx, "the list", |cx| {
        page.read_with(cx, |p, _| p.test_names().len() == 2)
    });
    (pane, page)
}

fn names(page: &Entity<RunnersView>, cx: &mut VisualTestContext) -> Vec<String> {
    page.read_with(cx, |p, _| p.test_names())
}

#[gpui::test]
async fn an_admin_sees_the_runners_in_the_instance_group(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (pane, page) = page_of(&env, cx);
    let groups = pane.read_with(cx, |p, cx| p.nav_groups(cx));
    assert!(groups[1].items.contains(&Section::GlobalRunners));
    assert_eq!(names(&page, cx), ["linux-box", "mac-mini"]);
    draw(cx);
    assert_eq!(
        pane.read_with(cx, |p, cx| p.page_title(cx)),
        "Instance · Executors"
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_user_who_is_not_an_admin_has_no_runners_page(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(false));
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(false))
    });
    let groups = pane.read_with(cx, |p, cx| p.nav_groups(cx));
    assert!(
        groups
            .iter()
            .all(|g| !g.items.contains(&Section::GlobalRunners))
    );
    assert!(pane.read_with(cx, |p, _| p.test_runners()).is_none());
    env.store.shutdown();
}

#[gpui::test]
async fn add_runner_shows_the_token_and_waits_until_the_runner_connects(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (_pane, page) = page_of(&env, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_open_add(window, cx);
        p.test_set_add_name("  ", window, cx);
        p.test_create(window, cx);
    });
    // An empty name does not call the server.
    assert!(page.read_with(cx, |p, _| p.test_error().is_some()));
    assert!(page.read_with(cx, |p, _| p.test_add_state()).is_none());
    page.update_in(cx, |p, window, cx| {
        p.test_set_add_name("build-box", window, cx);
        p.test_create(window, cx);
    });
    wait_for(cx, "the token", |cx| {
        page.read_with(cx, |p, _| p.test_add_state().is_some())
    });
    let (token, waiting) = page.read_with(cx, |p, _| p.test_add_state()).unwrap();
    assert!(token.starts_with("pe_fixture_"));
    assert!(waiting);
    draw(cx);
    // The runner connects: the event updates the page without a click.
    assert!(env.fixture.connect_enrolled("build-box"));
    wait_for(cx, "connected", |cx| {
        page.read_with(cx, |p, _| p.test_add_state().is_some_and(|(_, w)| !w))
    });
    assert!(names(&page, cx).contains(&"build-box".to_owned()));
    env.store.shutdown();
}

#[gpui::test]
async fn a_duplicate_name_shows_the_server_message(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (_pane, page) = page_of(&env, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_open_add(window, cx);
        p.test_set_add_name("mac-mini", window, cx);
        p.test_create(window, cx);
    });
    wait_for(cx, "the error", |cx| {
        page.read_with(cx, |p, _| p.test_error().is_some())
    });
    assert!(page.read_with(cx, |p, _| p.test_add_state()).is_none());
    env.store.shutdown();
}

#[gpui::test]
async fn an_edit_saves_the_name_the_labels_and_the_access(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (_pane, page) = page_of(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_open_edit("mac-mini", window, cx));
    // A reported key is refused before the call.
    page.update_in(cx, |p, window, cx| {
        p.test_edit("mac", &[("os", "x")], true, &[], window, cx);
        p.test_save(window, cx);
    });
    assert!(page.read_with(cx, |p, _| p.test_error().is_some()));
    assert!(page.read_with(cx, |p, _| p.test_editing()));
    let ws = env.store.workspaces(env.server)[0].id;
    page.update_in(cx, |p, window, cx| {
        p.test_edit(
            "mac",
            &[("team", "ci"), ("gpu", "")],
            false,
            &[ws],
            window,
            cx,
        );
        p.test_save(window, cx);
    });
    wait_for(cx, "the save", |cx| {
        page.read_with(cx, |p, _| !p.test_editing())
    });
    // The page loaded the list again: no event told it about the rename.
    assert_eq!(names(&page, cx), ["linux-box", "mac"]);
    let saved = env
        .fixture
        .executors()
        .into_iter()
        .find(|e| e["name"] == "mac")
        .unwrap();
    assert_eq!(saved["user_labels"], json!({"team": "ci", "gpu": ""}));
    assert_eq!(saved["workspaces"], json!([ws.to_string()]));
    draw(cx);
    env.store.shutdown();
}

#[gpui::test]
async fn revoke_needs_a_second_click(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (_pane, page) = page_of(&env, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_open_edit("linux-box", window, cx)
    });
    page.update_in(cx, |p, window, cx| p.test_revoke(window, cx));
    assert!(
        env.fixture
            .executors()
            .iter()
            .all(|e| e["revoked_at"].is_null())
    );
    page.update_in(cx, |p, window, cx| p.test_revoke(window, cx));
    wait_for(cx, "the revoke", |cx| {
        page.read_with(cx, |p, _| !p.test_editing())
    });
    let revoked: Vec<_> = env
        .fixture
        .executors()
        .into_iter()
        .filter(|e| !e["revoked_at"].is_null())
        .collect();
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0]["name"], "linux-box");
    draw(cx);
    env.store.shutdown();
}

#[gpui::test]
async fn a_status_event_changes_the_dot_without_a_reload(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (_pane, page) = page_of(&env, cx);
    env.fixture.set_executor_status("linux-box", true);
    let store = env.store.clone();
    let server = env.server;
    wait_for(cx, "the status", move |_| {
        store.executors(server).iter().any(|e| {
            e.name == "linux-box" && e.status == perry_protocol::executor::ExecutorStatus::Online
        })
    });
    draw(cx);
    let _ = page;
    env.store.shutdown();
}

#[gpui::test]
async fn the_page_draws_at_a_phone_width(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    cx.simulate_resize(gpui::size(gpui::px(390.), gpui::px(800.)));
    let (_pane, page) = page_of(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_open_edit("mac-mini", window, cx));
    draw(cx);
    page.update_in(cx, |p, window, cx| {
        p.test_open_add(window, cx);
    });
    draw(cx);
    env.store.shutdown();
}

#[gpui::test]
async fn an_enrollment_that_answers_after_cancel_does_not_come_back(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (_pane, page) = page_of(&env, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_open_add(window, cx);
        p.test_set_add_name("late-box", window, cx);
        p.test_create(window, cx);
        p.test_cancel_add(cx);
    });
    // The server makes the token. The page drops it.
    wait_for(cx, "the answer", |cx| {
        page.read_with(cx, |p, _| !p.test_busy())
    });
    draw(cx);
    assert!(page.read_with(cx, |p, _| p.test_add_state()).is_none());
    env.store.shutdown();
}

/// Press Escape in the shell. Returns `true` if the shell used the key.
fn escape(env: &Env, cx: &mut VisualTestContext) -> bool {
    let used = env
        .app
        .update_in(cx, |app, window, cx| app.close_overlay(window, cx));
    draw(cx);
    used
}

fn settings_open(env: &Env, cx: &mut VisualTestContext) -> bool {
    env.app.read_with(cx, |app, _| app.settings().is_some())
}

#[gpui::test]
async fn escape_closes_the_add_form_before_the_settings(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (_pane, page) = page_of(&env, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_open_add(window, cx);
        p.test_set_add_name("late-box", window, cx);
        p.test_create(window, cx);
    });
    draw(cx);
    // The first Escape closes the form. A late answer of the server does not open it again.
    assert!(escape(&env, cx));
    assert!(settings_open(&env, cx));
    wait_for(cx, "the answer", |cx| {
        page.read_with(cx, |p, _| !p.test_busy())
    });
    draw(cx);
    assert!(page.read_with(cx, |p, _| p.test_add_state()).is_none());
    // The next Escape closes the settings.
    assert!(escape(&env, cx));
    assert!(!settings_open(&env, cx));
    env.store.shutdown();
}

#[gpui::test]
async fn escape_closes_the_edit_form_and_its_confirm_one_step_at_a_time(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (_pane, page) = page_of(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_open_edit("mac-mini", window, cx));
    page.update_in(cx, |p, window, cx| p.test_revoke(window, cx));
    draw(cx);
    // The first Escape drops the revoke confirm. The form stays.
    assert!(escape(&env, cx));
    assert!(page.read_with(cx, |p, _| p.test_editing()));
    assert!(
        env.fixture
            .executors()
            .iter()
            .all(|e| e["revoked_at"].is_null())
    );
    // The second one closes the form, the third one closes the settings.
    assert!(escape(&env, cx));
    assert!(!page.read_with(cx, |p, _| p.test_editing()));
    assert!(settings_open(&env, cx));
    assert!(escape(&env, cx));
    assert!(!settings_open(&env, cx));
    env.store.shutdown();
}

#[gpui::test]
async fn a_revoked_runner_can_be_deleted_after_a_confirm(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (_pane, page) = page_of(&env, cx);
    // A runner that is not revoked has no delete: the call does nothing.
    page.update_in(cx, |p, window, cx| p.test_delete("linux-box", window, cx));
    assert!(!page.read_with(cx, |p, _| p.test_confirming_delete()));
    page.update_in(cx, |p, window, cx| {
        p.test_open_edit("linux-box", window, cx)
    });
    page.update_in(cx, |p, window, cx| p.test_revoke(window, cx));
    page.update_in(cx, |p, window, cx| p.test_revoke(window, cx));
    wait_for(cx, "the revoke", |cx| {
        page.read_with(cx, |p, _| !p.test_editing())
    });
    draw(cx);
    // The first click asks. Escape drops the question and keeps the runner.
    page.update_in(cx, |p, window, cx| p.test_delete("linux-box", window, cx));
    assert!(page.read_with(cx, |p, _| p.test_confirming_delete()));
    assert!(escape(&env, cx));
    assert!(!page.read_with(cx, |p, _| p.test_confirming_delete()));
    assert!(settings_open(&env, cx));
    assert_eq!(names(&page, cx), ["linux-box", "mac-mini"]);
    // Two clicks delete it, and the row goes away.
    page.update_in(cx, |p, window, cx| p.test_delete("linux-box", window, cx));
    page.update_in(cx, |p, window, cx| p.test_delete("linux-box", window, cx));
    wait_for(cx, "the delete", |cx| {
        page.read_with(cx, |p, _| p.test_names() == ["mac-mini"])
    });
    assert_eq!(env.fixture.executors().len(), 1);
    draw(cx);
    env.store.shutdown();
}

#[gpui::test]
async fn runners_draws_after_servers(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(true))
    });
    show(&pane, Section::Servers, cx);
    draw(cx);
    show(&pane, Section::GlobalRunners, cx);
    draw(cx);
    let page = pane
        .read_with(cx, |p, _| p.test_runners())
        .expect("the page");
    wait_for(cx, "the list", |cx| {
        page.read_with(cx, |p, _| p.test_names().len() == 2)
    });
    draw(cx);
    env.store.shutdown();
}
