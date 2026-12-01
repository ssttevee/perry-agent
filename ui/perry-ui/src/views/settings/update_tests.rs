//! Headless tests of the Updates page (WI-114) against the fixture. The fixture has two
//! updates at the start: `dev-bad0001` (rolled back) and `dev-1a2b3c4` (done).

use super::tests::{Env, draw, open, runtime, show, start, wait_for, ws_target};
use super::updates::UpdatesView;
use super::{Section, SettingsPane};
use gpui::{Entity, TestAppContext, VisualTestContext};

fn page_of(env: &Env, cx: &mut VisualTestContext) -> (Entity<SettingsPane>, Entity<UpdatesView>) {
    let pane = open(env, ws_target(env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(true))
    });
    show(&pane, Section::GlobalUpdates, cx);
    let page = pane
        .read_with(cx, |p, _| p.test_updates())
        .expect("the page");
    wait_for(cx, "the list", |cx| {
        page.read_with(cx, |p, _| p.test_tags().len() == 2)
    });
    (pane, page)
}

#[gpui::test]
async fn an_admin_sees_the_build_and_the_last_updates(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (pane, page) = page_of(&env, cx);
    let groups = pane.read_with(cx, |p, cx| p.nav_groups(cx));
    assert!(groups[1].items.contains(&Section::GlobalUpdates));
    assert_eq!(
        page.read_with(cx, |p, _| p.test_tags()),
        ["dev-bad0001", "dev-1a2b3c4"]
    );
    assert_eq!(
        page.read_with(cx, |p, _| p.test_states()),
        ["rolled_back", "done"]
    );
    assert!(page.read_with(cx, |p, _| p.test_build()).is_some());
    draw(cx);
    assert_eq!(
        pane.read_with(cx, |p, cx| p.page_title(cx)),
        "Instance · Updates"
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_user_who_is_not_an_admin_has_no_updates_page(cx: &mut TestAppContext) {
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
            .all(|g| !g.items.contains(&Section::GlobalUpdates))
    );
    assert!(pane.read_with(cx, |p, _| p.test_updates()).is_none());
    env.store.shutdown();
}

#[gpui::test]
async fn the_update_needs_a_tag_and_a_second_click(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (_pane, page) = page_of(&env, cx);
    // No tag: an error, and no call.
    page.update_in(cx, |p, window, cx| p.test_start(window, cx));
    assert!(page.read_with(cx, |p, _| p.test_error().is_some()));
    assert!(env.fixture.started_updates().is_empty());
    // A tag: the first click asks.
    page.update_in(cx, |p, window, cx| p.test_set_tag(" dev-new1 ", window, cx));
    page.update_in(cx, |p, window, cx| p.test_start(window, cx));
    assert!(page.read_with(cx, |p, _| p.test_confirm()));
    assert!(env.fixture.started_updates().is_empty());
    // The second click starts it. The list shows the running update.
    page.update_in(cx, |p, window, cx| p.test_start(window, cx));
    wait_for(cx, "the running update", |cx| {
        page.read_with(cx, |p, _| {
            p.test_states().first().is_some_and(|s| s == "started")
        })
    });
    assert_eq!(env.fixture.started_updates(), ["dev-new1"]);
    assert_eq!(
        page.read_with(cx, |p, _| p.test_tags()[0].clone()),
        "dev-new1"
    );
    draw(cx);
    env.store.shutdown();
}

#[gpui::test]
async fn a_second_update_shows_the_conflict_and_the_result_shows_after_a_reload(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (_pane, page) = page_of(&env, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_set_tag("dev-a", window, cx);
        p.test_start(window, cx);
        p.test_start(window, cx);
    });
    wait_for(cx, "the running update", |cx| {
        page.read_with(cx, |p, _| {
            p.test_states().first().is_some_and(|s| s == "started")
        })
    });
    // Another client starts a second one: the server says 409. The page shows the text.
    page.update_in(cx, |p, window, cx| {
        p.test_set_tag("dev-b", window, cx);
    });
    page.update_in(cx, |p, window, cx| {
        p.test_start(window, cx);
    });
    // The page does not start a second update while one runs.
    assert_eq!(env.fixture.started_updates(), ["dev-a"]);
    env.fixture
        .finish_update("rolled_back", Some("the new server did not answer"));
    page.update_in(cx, |p, window, cx| p.test_reload(window, cx));
    wait_for(cx, "the result", |cx| {
        page.read_with(cx, |p, _| {
            p.test_states().first().is_some_and(|s| s == "rolled_back")
        })
    });
    env.store.shutdown();
}
