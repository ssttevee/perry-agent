//! Headless tests of the Environment pages (WI-150) against the fixture. The fixture has one
//! instance variable at the start: `XDG_CACHE_HOME=${PERRY_CACHE_DIR}/xdg`.

use super::env::{EnvView, Reload, UNSUPPORTED, env_error_text};
use super::tests::{Env, draw, open, runtime, show, start, wait_for, ws_target};
use super::{Section, SettingsPane};
use gpui::{Entity, TestAppContext, VisualTestContext};
use perry_client_core::Error;
use perry_protocol::env_settings::EnvSource;

const XDG: &str = "${PERRY_CACHE_DIR}/xdg";
const WS: &str = "0190b000-0000-7000-8000-000000000001";

fn ws_page(env: &Env, cx: &mut VisualTestContext) -> (Entity<SettingsPane>, Entity<EnvView>) {
    let pane = open(env, ws_target(env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, Section::Environment, cx);
    let page = pane.read_with(cx, |p, _| p.test_env()).expect("the page");
    (pane, page)
}

fn global_page(env: &Env, cx: &mut VisualTestContext) -> (Entity<SettingsPane>, Entity<EnvView>) {
    let pane = open(env, ws_target(env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, Section::GlobalEnvironment, cx);
    let page = pane
        .read_with(cx, |p, _| p.test_global_env())
        .expect("the page");
    (pane, page)
}

fn ready(page: &Entity<EnvView>, cx: &mut VisualTestContext) {
    wait_for(cx, "the variables", |cx| {
        page.read_with(cx, |p, _| p.test_ready() || p.test_load_error().is_some())
    });
}

fn rows(page: &Entity<EnvView>, cx: &mut VisualTestContext) -> Vec<(String, Option<String>, bool)> {
    page.read_with(cx, |p, cx| p.test_rows(cx))
}

fn dirty(page: &Entity<EnvView>, cx: &mut VisualTestContext) -> bool {
    page.read_with(cx, |p, cx| p.is_dirty(cx))
}

fn save(page: &Entity<EnvView>, puts: usize, env: &Env, cx: &mut VisualTestContext) {
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    wait_for(cx, "the save", |_| env.fixture.env_puts() >= puts);
    wait_for(cx, "the end of the save", |cx| {
        page.read_with(cx, |p, _| !p.test_busy())
    });
}

fn wait_error(page: &Entity<EnvView>, cx: &mut VisualTestContext) -> String {
    wait_for(cx, "an error", |cx| {
        page.read_with(cx, |p, _| p.test_error().is_some())
    });
    page.read_with(cx, |p, _| p.test_error().unwrap().to_owned())
}

#[gpui::test]
async fn the_workspace_page_shows_inherited_own_and_effective_variables(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.set_global_env(&[("XDG_CACHE_HOME", XDG), ("ROOT", "/ws/{WORKSPACE}")]);
        f.set_workspace_env(&[("EXTRA", Some("1"))]);
    });
    let (pane, page) = ws_page(&env, cx);
    ready(&page, cx);
    // `{WORKSPACE}` is replaced by the server. `${NAME}` stays.
    let root = format!("/ws/{WS}");
    page.read_with(cx, |p, _| {
        assert_eq!(
            p.test_inherited(),
            [
                ("XDG_CACHE_HOME".to_owned(), XDG.to_owned()),
                ("ROOT".to_owned(), root.clone())
            ]
        );
        let effective = p.test_effective();
        assert_eq!(effective.len(), 3);
        assert_eq!(
            effective[2],
            ("EXTRA".to_owned(), "1".to_owned(), EnvSource::Workspace)
        );
        assert_eq!(effective[0].2, EnvSource::Instance);
    });
    assert_eq!(
        rows(&page, cx),
        [("EXTRA".to_owned(), Some("1".to_owned()), false)]
    );
    assert!(!dirty(&page, cx));
    let groups = pane.read_with(cx, |p, cx| p.nav_groups(cx));
    assert!(groups[0].items.contains(&Section::Environment));
    // An owner who is not an admin has no Instance group: the workspace, the account, the app.
    assert_eq!(groups.len(), 3);
    draw(cx);
    assert_eq!(
        pane.read_with(cx, |p, cx| p.page_title(cx)),
        "T workspace · Environment"
    );
    env.store.shutdown();
}

#[gpui::test]
async fn override_and_unset_change_the_own_variables_and_the_effective_list(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.set_global_env(&[("A", "1"), ("B", "2"), ("C", "3")]);
    });
    let (pane, page) = ws_page(&env, cx);
    ready(&page, cx);
    page.update_in(cx, |p, window, cx| p.test_override("A", window, cx));
    page.update_in(cx, |p, window, cx| p.test_unset("B", window, cx));
    // The row of an override starts with the inherited value. A second press does nothing.
    page.update_in(cx, |p, window, cx| p.test_override("A", window, cx));
    page.update_in(cx, |p, window, cx| p.test_unset("A", window, cx));
    assert_eq!(
        rows(&page, cx),
        [
            ("A".to_owned(), Some("1".to_owned()), false),
            ("B".to_owned(), None, true)
        ]
    );
    assert!(dirty(&page, cx));
    assert!(pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    page.update_in(cx, |p, window, cx| p.test_edit(0, "A", "one", window, cx));
    save(&page, 1, &env, cx);
    assert_eq!(
        env.fixture.workspace_env(),
        [
            ("A".to_owned(), Some("one".to_owned()), false),
            ("B".to_owned(), None, true)
        ]
    );
    assert!(!dirty(&page, cx));
    assert!(!pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    let effective = page.read_with(cx, |p, _| p.test_effective());
    assert_eq!(
        effective,
        [
            ("C".to_owned(), "3".to_owned(), EnvSource::Instance),
            ("A".to_owned(), "one".to_owned(), EnvSource::Workspace)
        ]
    );
    // Remove both rows: the workspace inherits again.
    page.update_in(cx, |p, _, cx| p.test_remove(1, cx));
    page.update_in(cx, |p, _, cx| p.test_remove(0, cx));
    save(&page, 2, &env, cx);
    assert!(env.fixture.workspace_env().is_empty());
    assert_eq!(page.read_with(cx, |p, _| p.test_effective().len()), 3);
    env.store.shutdown();
}

#[gpui::test]
async fn a_new_own_variable_is_added_and_saved(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = ws_page(&env, cx);
    ready(&page, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_add("CARGO_HOME", "${PERRY_CACHE_DIR}/cargo", window, cx)
    });
    assert!(dirty(&page, cx));
    save(&page, 1, &env, cx);
    assert_eq!(
        env.fixture.workspace_env(),
        [(
            "CARGO_HOME".to_owned(),
            Some("${PERRY_CACHE_DIR}/cargo".to_owned()),
            false
        )]
    );
    assert!(page.read_with(cx, |p, _| {
        p.test_effective()
            .iter()
            .any(|(n, _, s)| n == "CARGO_HOME" && *s == EnvSource::Workspace)
    }));
    env.store.shutdown();
}

#[gpui::test]
async fn a_conflict_keeps_the_draft_and_the_user_chooses(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = ws_page(&env, cx);
    ready(&page, cx);
    let first = page.read_with(cx, |p, _| p.test_revision()).unwrap();
    page.update_in(cx, |p, window, cx| p.test_add("MINE", "1", window, cx));
    // Another user saves first.
    env.fixture.set_workspace_env(&[("THEIRS", Some("2"))]);
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    let text = wait_error(&page, cx);
    assert!(text.contains("Someone else changed"), "{text}");
    assert!(page.read_with(cx, |p, _| p.test_conflict()));
    assert_eq!(env.fixture.env_puts(), 0);
    assert_eq!(
        rows(&page, cx),
        [("MINE".to_owned(), Some("1".to_owned()), false)]
    );
    // Keep the edits: the page loads the new revision and the draft stays.
    page.update_in(cx, |p, window, cx| p.test_reload(Reload::Keep, window, cx));
    wait_for(cx, "the new revision", |cx| {
        page.read_with(cx, |p, _| p.test_revision() != Some(first))
    });
    assert!(!page.read_with(cx, |p, _| p.test_conflict()));
    // The edit of the other user stays. The edit of this user goes on top.
    let both = vec![
        ("THEIRS".to_owned(), Some("2".to_owned()), false),
        ("MINE".to_owned(), Some("1".to_owned()), false),
    ];
    assert_eq!(rows(&page, cx), both);
    assert!(dirty(&page, cx));
    save(&page, 1, &env, cx);
    assert_eq!(env.fixture.workspace_env(), both);
    // A second conflict, and now the user drops the edits.
    page.update_in(cx, |p, window, cx| p.test_add("LATER", "3", window, cx));
    env.fixture.set_workspace_env(&[("THEIRS", Some("2"))]);
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    wait_for(cx, "the conflict", |cx| {
        page.read_with(cx, |p, _| p.test_conflict())
    });
    page.update_in(cx, |p, window, cx| p.test_reload(Reload::Drop, window, cx));
    wait_for(cx, "the rows of the server", |cx| {
        rows(&page, cx) == [("THEIRS".to_owned(), Some("2".to_owned()), false)]
    });
    assert!(!dirty(&page, cx));
    env.store.shutdown();
}

#[gpui::test]
async fn the_server_errors_have_clear_texts(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = ws_page(&env, cx);
    ready(&page, cx);
    let cases = [
        ("1bad", "x", "must start with a letter"),
        ("PATH", "x", "reserved"),
        ("PERRY_X", "x", "reserved"),
    ];
    for (name, value, want) in cases {
        page.update_in(cx, |p, window, cx| p.test_add(name, value, window, cx));
        page.update_in(cx, |p, window, cx| p.test_save(window, cx));
        let text = wait_error(&page, cx);
        assert!(text.contains(want), "{name}: {text}");
        page.update_in(cx, |p, _, cx| p.test_remove(0, cx));
    }
    // A value of more than 4 KiB.
    page.update_in(cx, |p, window, cx| {
        p.test_add("BIG", &"x".repeat(4097), window, cx)
    });
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    assert!(wait_error(&page, cx).contains("4 KiB"));
    page.update_in(cx, |p, _, cx| p.test_remove(0, cx));
    // More than 200 variables.
    for i in 0..201 {
        page.update_in(cx, |p, window, cx| {
            p.test_add(&format!("V{i}"), "x", window, cx)
        });
    }
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    assert!(wait_error(&page, cx).contains("200"));
    assert_eq!(env.fixture.env_puts(), 0);
    assert!(env.fixture.workspace_env().is_empty());
    // The texts of the codes that the client maps.
    let api = |status, code: &str| Error::Api {
        status,
        code: code.to_owned(),
        message: "x".to_owned(),
    };
    assert!(env_error_text(&api(400, "invalid_name")).contains("letter"));
    assert!(env_error_text(&api(400, "too_many")).contains("200"));
    assert_eq!(env_error_text(&api(404, "not_found")), UNSUPPORTED);
    assert!(env_error_text(&api(403, "forbidden")).contains("owner"));
    env.store.shutdown();
}

#[gpui::test]
async fn the_page_checks_empty_and_double_names_before_it_asks_the_server(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = ws_page(&env, cx);
    ready(&page, cx);
    page.update_in(cx, |p, window, cx| p.test_add("", "x", window, cx));
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    assert!(page.read_with(cx, |p, _| p.test_error().unwrap().contains("Enter a name")));
    page.update_in(cx, |p, window, cx| p.test_edit(0, "A", "1", window, cx));
    page.update_in(cx, |p, window, cx| p.test_add("A", "2", window, cx));
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    assert!(page.read_with(cx, |p, _| p.test_error().unwrap().contains("two times")));
    assert_eq!(env.fixture.env_puts(), 0);
    env.store.shutdown();
}

#[gpui::test]
async fn a_viewer_reads_and_cannot_change(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.set_role(Some("viewer"));
        f.set_workspace_env(&[("EXTRA", Some("1"))]);
    });
    let (pane, page) = ws_page(&env, cx);
    ready(&page, cx);
    assert!(page.read_with(cx, |p, _| p.test_inherited().len() == 1));
    assert_eq!(rows(&page, cx).len(), 1);
    // The page has no edit rights: these calls do nothing.
    page.update_in(cx, |p, window, cx| p.test_add("NEW", "1", window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_override("XDG_CACHE_HOME", window, cx)
    });
    page.update_in(cx, |p, window, cx| {
        p.test_unset("XDG_CACHE_HOME", window, cx)
    });
    page.update_in(cx, |p, _, cx| p.test_remove(0, cx));
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    draw(cx);
    assert_eq!(rows(&page, cx).len(), 1);
    assert_eq!(env.fixture.env_puts(), 0);
    assert!(!dirty(&page, cx));
    assert!(!pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    env.store.shutdown();
}

#[gpui::test]
async fn an_editor_cannot_change_the_variables(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_role(Some("editor")));
    let (_pane, page) = ws_page(&env, cx);
    ready(&page, cx);
    page.update_in(cx, |p, window, cx| p.test_add("NEW", "1", window, cx));
    assert!(rows(&page, cx).is_empty());
    env.store.shutdown();
}

#[gpui::test]
async fn the_instance_page_is_for_admins_and_edits_the_instance_list(cx: &mut TestAppContext) {
    let rt = runtime();
    // An owner who is not an admin has no Instance page.
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    let groups = pane.read_with(cx, |p, cx| p.nav_groups(cx));
    assert!(
        groups
            .iter()
            .all(|g| !g.items.contains(&Section::GlobalEnvironment))
    );
    show(&pane, Section::GlobalEnvironment, cx);
    assert!(pane.read_with(cx, |p, _| p.test_global_env()).is_none());
    env.store.shutdown();
}

#[gpui::test]
async fn an_admin_adds_changes_and_deletes_instance_variables(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (pane, page) = global_page(&env, cx);
    ready(&page, cx);
    let groups = pane.read_with(cx, |p, cx| p.nav_groups(cx));
    assert!(groups[1].items.contains(&Section::GlobalEnvironment));
    assert_eq!(
        rows(&page, cx),
        [("XDG_CACHE_HOME".to_owned(), Some(XDG.to_owned()), false)]
    );
    draw(cx);
    assert_eq!(
        pane.read_with(cx, |p, cx| p.page_title(cx)),
        "Instance · Environment"
    );
    page.update_in(cx, |p, window, cx| {
        p.test_add("CACHE", "{WORKSPACE}/cache", window, cx)
    });
    page.update_in(cx, |p, window, cx| {
        p.test_edit(0, "XDG_CACHE_HOME", "/other", window, cx)
    });
    assert!(pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    save(&page, 1, &env, cx);
    assert_eq!(
        env.fixture.global_env(),
        [
            ("XDG_CACHE_HOME".to_owned(), "/other".to_owned()),
            ("CACHE".to_owned(), "{WORKSPACE}/cache".to_owned())
        ]
    );
    assert!(!pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    // Delete a row.
    page.update_in(cx, |p, _, cx| p.test_remove(0, cx));
    save(&page, 2, &env, cx);
    assert_eq!(
        env.fixture.global_env(),
        [("CACHE".to_owned(), "{WORKSPACE}/cache".to_owned())]
    );
    // Delete all rows.
    page.update_in(cx, |p, _, cx| p.test_remove(0, cx));
    save(&page, 3, &env, cx);
    assert!(env.fixture.global_env().is_empty());
    env.store.shutdown();
}

#[gpui::test]
async fn the_instance_page_reports_a_conflict_and_a_reserved_name(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let (_pane, page) = global_page(&env, cx);
    ready(&page, cx);
    page.update_in(cx, |p, window, cx| p.test_add("HOME", "/x", window, cx));
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    assert!(wait_error(&page, cx).contains("reserved"));
    page.update_in(cx, |p, window, cx| p.test_edit(1, "FINE", "x", window, cx));
    env.fixture.set_global_env(&[("OTHER", "1")]);
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    wait_for(cx, "the conflict", |cx| {
        page.read_with(cx, |p, _| p.test_conflict())
    });
    assert_eq!(env.fixture.env_puts(), 0);
    env.store.shutdown();
}

#[gpui::test]
async fn an_older_server_gives_a_clear_text(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.set_admin(true);
        f.set_env_supported(false);
    });
    let (_pane, page) = ws_page(&env, cx);
    ready(&page, cx);
    assert_eq!(
        page.read_with(cx, |p, _| p.test_load_error().map(str::to_owned)),
        Some(UNSUPPORTED.to_owned())
    );
    let (_pane, global) = global_page(&env, cx);
    ready(&global, cx);
    assert_eq!(
        global.read_with(cx, |p, _| p.test_load_error().map(str::to_owned)),
        Some(UNSUPPORTED.to_owned())
    );
    draw(cx);
    env.store.shutdown();
}

#[gpui::test]
async fn the_page_loads_again_when_it_opens_and_keeps_edits(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (pane, page) = ws_page(&env, cx);
    ready(&page, cx);
    env.fixture.set_global_env(&[("NEW_INSTANCE", "1")]);
    show(&pane, Section::WorkspaceGeneral, cx);
    show(&pane, Section::Environment, cx);
    wait_for(cx, "the new inherited list", |cx| {
        page.read_with(cx, |p, _| {
            p.test_inherited() == [("NEW_INSTANCE".to_owned(), "1".to_owned())]
        })
    });
    // A draft is not lost when the page opens again.
    page.update_in(cx, |p, window, cx| p.test_add("MINE", "1", window, cx));
    env.fixture.set_global_env(&[("OTHER", "1")]);
    show(&pane, Section::WorkspaceGeneral, cx);
    show(&pane, Section::Environment, cx);
    draw(cx);
    assert_eq!(
        rows(&page, cx),
        [("MINE".to_owned(), Some("1".to_owned()), false)]
    );
    assert_eq!(
        page.read_with(cx, |p, _| p.test_inherited()),
        [("NEW_INSTANCE".to_owned(), "1".to_owned())]
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_removed_row_is_removed_from_the_new_list_after_a_conflict(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.set_workspace_env(&[("A", Some("1")), ("B", Some("2"))])
    });
    let (_pane, page) = ws_page(&env, cx);
    ready(&page, cx);
    page.update_in(cx, |p, _, cx| p.test_remove(0, cx));
    env.fixture
        .set_workspace_env(&[("A", Some("1")), ("B", Some("2")), ("C", Some("3"))]);
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    wait_for(cx, "the conflict", |cx| {
        page.read_with(cx, |p, _| p.test_conflict())
    });
    page.update_in(cx, |p, window, cx| p.test_reload(Reload::Keep, window, cx));
    wait_for(cx, "the merge", |cx| {
        !page.read_with(cx, |p, _| p.test_conflict())
    });
    // "A" is removed. "B" and the new "C" stay.
    let names: Vec<String> = rows(&page, cx).into_iter().map(|r| r.0).collect();
    assert_eq!(names, ["B", "C"]);
    save(&page, 1, &env, cx);
    assert_eq!(env.fixture.workspace_env().len(), 2);
    env.store.shutdown();
}

#[gpui::test]
async fn a_refresh_does_not_drop_edits_and_a_lost_right_keeps_the_guard(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (pane, page) = ws_page(&env, cx);
    ready(&page, cx);
    page.update_in(cx, |p, window, cx| p.test_add("MINE", "1", window, cx));
    // A refresh that is on its way when the user has edits does not replace them.
    page.update_in(cx, |p, window, cx| {
        p.test_reload(Reload::Refresh, window, cx)
    });
    draw(cx);
    assert_eq!(rows(&page, cx).len(), 1);
    // The user loses the right while the edits are open: the guard stays.
    page.update(cx, |p, cx| p.set_can_write(false, cx));
    assert!(dirty(&page, cx));
    assert!(pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    env.store.shutdown();
}
