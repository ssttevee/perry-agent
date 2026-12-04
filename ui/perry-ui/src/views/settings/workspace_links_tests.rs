//! Headless tests of the Linked workspaces page (WI-144) against the fixture. The fixture
//! workspace is number 1. A test makes other workspaces with `add_other_workspace`.

use super::tests::{Env, draw, open, runtime, show, start, wait_for, ws_target};
use super::workspace_links::{LinkOp, UNSUPPORTED, WorkspaceLinksView, link_error_text};
use super::{Section, SettingsPane};
use gpui::{Entity, TestAppContext, VisualTestContext};
use perry_client_core::Error;
use perry_protocol::WorkspaceId;

fn ws(n: u64) -> WorkspaceId {
    format!("0190b000-0000-7000-8000-{n:012}").parse().unwrap()
}

/// Workspaces 2 (owner), 3 (owner) and 4 (viewer). Workspace 2 is linked.
fn seed(f: &perry_fixture::FixtureServer) {
    f.add_other_workspace(2, "Fabrum", Some("owner"));
    f.add_other_workspace(3, "Docs", Some("owner"));
    f.add_other_workspace(4, "Archive", Some("viewer"));
    f.add_link(2);
}

fn page_of(
    env: &Env,
    cx: &mut VisualTestContext,
) -> (Entity<SettingsPane>, Entity<WorkspaceLinksView>) {
    let pane = open(env, ws_target(env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, Section::LinkedWorkspaces, cx);
    let page = pane.read_with(cx, |p, _| p.test_links()).expect("the page");
    (pane, page)
}

fn wait_links(page: &Entity<WorkspaceLinksView>, names: &[&str], cx: &mut VisualTestContext) {
    let want: Vec<String> = names.iter().map(|s| (*s).to_owned()).collect();
    wait_for(cx, "the links", |cx| {
        page.read_with(cx, |p, _| p.test_links() == want)
    });
}

#[gpui::test]
async fn the_page_lists_links_and_the_workspaces_that_the_owner_can_link(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, seed);
    let (pane, page) = page_of(&env, cx);
    wait_links(&page, &["Fabrum"], cx);
    // A workspace where the user is a viewer, and a workspace that is linked, are not offered.
    wait_for(cx, "the workspaces", |cx| {
        page.read_with(cx, |p, _| p.test_candidates() == ["Docs"])
    });
    let groups = pane.read_with(cx, |p, cx| p.nav_groups(cx));
    assert!(groups[0].items.contains(&Section::LinkedWorkspaces));
    draw(cx);
    assert_eq!(
        pane.read_with(cx, |p, cx| p.page_title(cx)),
        "T workspace · Linked workspaces"
    );
    env.store.shutdown();
}

#[gpui::test]
async fn an_admin_can_link_every_workspace(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        seed(f);
        f.set_admin(true);
    });
    let (_pane, page) = page_of(&env, cx);
    wait_for(cx, "the admin list", |cx| {
        page.read_with(cx, |p, _| p.test_candidates() == ["Archive", "Docs"])
    });
    env.store.shutdown();
}

#[gpui::test]
async fn link_and_remove_call_the_server_and_the_list_follows(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, seed);
    let (_pane, page) = page_of(&env, cx);
    wait_links(&page, &["Fabrum"], cx);
    page.update_in(cx, |p, window, cx| p.test_link_workspace(ws(3), window, cx));
    wait_links(&page, &["Fabrum", "Docs"], cx);
    assert_eq!(env.fixture.linked_workspaces(), [2, 3]);
    assert!(page.read_with(cx, |p, _| p.test_candidates().is_empty()));
    // The first click on "Remove" asks. The second click removes.
    page.update_in(cx, |p, window, cx| p.test_click_remove(1, window, cx));
    assert!(page.read_with(cx, |p, _| p.test_confirming()));
    assert_eq!(env.fixture.linked_workspaces(), [2, 3]);
    page.update_in(cx, |p, window, cx| p.test_click_remove(1, window, cx));
    wait_links(&page, &["Fabrum"], cx);
    assert_eq!(env.fixture.linked_workspaces(), [2]);
    assert!(page.read_with(cx, |p, _| p.test_error().is_none()));
    env.store.shutdown();
}

#[gpui::test]
async fn the_list_follows_a_change_that_another_user_made(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, seed);
    let (_pane, page) = page_of(&env, cx);
    wait_links(&page, &["Fabrum"], cx);
    env.fixture.add_link(3);
    wait_links(&page, &["Fabrum", "Docs"], cx);
    env.fixture.clear_links();
    wait_links(&page, &[], cx);
    env.store.shutdown();
}

#[gpui::test]
async fn the_server_errors_have_clear_texts(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, seed);
    let (_pane, page) = page_of(&env, cx);
    wait_links(&page, &["Fabrum"], cx);
    let error = |cx: &mut VisualTestContext| {
        wait_for(cx, "an error", |cx| {
            page.read_with(cx, |p, _| p.test_error().is_some())
        });
        page.read_with(cx, |p, _| p.test_error().map(str::to_owned).unwrap())
    };
    // The same workspace: 400 `self_link`.
    page.update_in(cx, |p, window, cx| p.test_link_workspace(ws(1), window, cx));
    assert_eq!(error(cx), "A workspace cannot link to itself.");
    // A workspace that is linked already: 409 `already_linked`.
    page.update_in(cx, |p, window, cx| p.test_link_workspace(ws(2), window, cx));
    wait_for(cx, "the new error", |cx| {
        page.read_with(cx, |p, _| {
            p.test_error() == Some("These workspaces are linked already.")
        })
    });
    // A workspace where the user is not an owner: 403.
    page.update_in(cx, |p, window, cx| p.test_link_workspace(ws(4), window, cx));
    wait_for(cx, "the right error", |cx| {
        page.read_with(cx, |p, _| {
            p.test_error()
                .is_some_and(|e| e.starts_with("You cannot link these workspaces."))
        })
    });
    // A workspace that does not exist: 404.
    page.update_in(cx, |p, window, cx| p.test_link_workspace(ws(9), window, cx));
    wait_for(cx, "the 404 error", |cx| {
        page.read_with(cx, |p, _| {
            p.test_error()
                .is_some_and(|e| e.starts_with("The workspace was not found."))
        })
    });
    assert_eq!(env.fixture.linked_workspaces(), [2]);
    env.store.shutdown();
}

#[gpui::test]
async fn a_user_who_is_not_an_owner_can_read_but_not_change(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        // The user is a viewer in both workspaces.
        f.add_other_workspace(2, "Fabrum", Some("viewer"));
        f.add_other_workspace(3, "Docs", Some("owner"));
        f.add_link(2);
        f.set_role(Some("viewer"));
    });
    let (_pane, page) = page_of(&env, cx);
    wait_links(&page, &["Fabrum"], cx);
    page.update_in(cx, |p, window, cx| p.test_link_workspace(ws(3), window, cx));
    page.update_in(cx, |p, window, cx| p.test_click_remove(0, window, cx));
    page.update_in(cx, |p, window, cx| p.test_click_remove(0, window, cx));
    draw(cx);
    // No call went out.
    assert_eq!(env.fixture.linked_workspaces(), [2]);
    assert!(!page.read_with(cx, |p, _| p.test_confirming()));
    env.store.shutdown();
}

#[gpui::test]
async fn an_older_server_gives_a_clear_text(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        seed(f);
        f.set_links_supported(false);
    });
    let (_pane, page) = page_of(&env, cx);
    wait_for(cx, "the failure", |cx| {
        page.read_with(cx, |p, _| p.test_load_error().is_some())
    });
    assert_eq!(
        page.read_with(cx, |p, _| p.test_load_error().map(str::to_owned)),
        Some(UNSUPPORTED.to_owned())
    );
    assert!(page.read_with(cx, |p, _| p.test_links().is_empty()));
    draw(cx);
    env.store.shutdown();
}

fn api(status: u16, code: &str) -> Error {
    Error::Api {
        status,
        code: code.to_owned(),
        message: "server text".to_owned(),
    }
}

#[test]
fn the_error_texts_depend_on_the_call() {
    assert_eq!(
        link_error_text(LinkOp::List, &api(404, "not_found")),
        UNSUPPORTED
    );
    assert_eq!(
        link_error_text(LinkOp::Create, &api(400, "self_link")),
        "A workspace cannot link to itself."
    );
    assert_eq!(
        link_error_text(LinkOp::Create, &api(409, "already_linked")),
        "These workspaces are linked already."
    );
    assert!(link_error_text(LinkOp::Create, &api(403, "forbidden")).contains("owner of both"));
    assert!(link_error_text(LinkOp::Remove, &api(403, "forbidden")).contains("owner of one"));
    assert_eq!(
        link_error_text(LinkOp::Remove, &api(404, "not_found")),
        "The link is gone already."
    );
    // Other errors keep the common text.
    assert!(link_error_text(LinkOp::Remove, &api(500, "internal")).contains("500"));
}

#[gpui::test]
async fn an_owner_of_the_linked_workspace_can_remove_the_link(cx: &mut TestAppContext) {
    let rt = runtime();
    // The user is a viewer here, and an owner of workspace 2 (Fabrum).
    let (env, cx) = start(rt, cx, |f| {
        seed(f);
        f.set_role(Some("viewer"));
    });
    let (_pane, page) = page_of(&env, cx);
    wait_links(&page, &["Fabrum"], cx);
    page.update_in(cx, |p, window, cx| p.test_click_remove(0, window, cx));
    assert!(page.read_with(cx, |p, _| p.test_confirming()));
    page.update_in(cx, |p, window, cx| p.test_click_remove(0, window, cx));
    wait_links(&page, &[], cx);
    assert!(env.fixture.linked_workspaces().is_empty());
    env.store.shutdown();
}
