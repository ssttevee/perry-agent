//! Headless tests of the Dotfiles pages (WI-167) against the fixture. All content is synthetic.

use super::dotfiles::{DotfilesView, UNSUPPORTED};
use super::tests::{Env, draw, open, runtime, show, start, wait_for, ws_target};
use super::{Section, SettingsPane};
use gpui::{Entity, TestAppContext, VisualTestContext};

fn page_of(
    env: &Env,
    section: Section,
    cx: &mut VisualTestContext,
) -> (Entity<SettingsPane>, Option<Entity<DotfilesView>>) {
    let pane = open(env, ws_target(env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, section, cx);
    let page = pane.read_with(cx, |p, _| p.test_dotfiles(section));
    (pane, page)
}

fn ws_page(env: &Env, cx: &mut VisualTestContext) -> (Entity<SettingsPane>, Entity<DotfilesView>) {
    let (pane, page) = page_of(env, Section::Dotfiles, cx);
    let page = page.expect("the page");
    ready(&page, cx);
    (pane, page)
}

fn ready(page: &Entity<DotfilesView>, cx: &mut VisualTestContext) {
    wait_for(cx, "the files", |cx| {
        page.read_with(cx, |p, _| p.test_loaded() || p.test_load_error().is_some())
    });
}

fn rows(page: &Entity<DotfilesView>, cx: &mut VisualTestContext) -> Vec<(String, String)> {
    page.read_with(cx, |p, _| p.test_rows())
}

fn idle(page: &Entity<DotfilesView>, cx: &mut VisualTestContext) {
    wait_for(cx, "the end of the request", |cx| {
        page.read_with(cx, |p, _| !p.test_busy())
    });
}

/// Wait until the list shows `path` with `source`.
fn wait_row(page: &Entity<DotfilesView>, path: &str, source: &str, cx: &mut VisualTestContext) {
    wait_for(cx, "the row", |cx| {
        rows(page, cx).iter().any(|(p, s)| p == path && s == source)
    });
}

fn seed(f: &perry_fixture::FixtureServer) {
    f.set_dotfile("global", ".gitconfig", Some("[user]\n\tname = Test\n"));
    f.set_dotfile("global", ".npmrc", Some("registry=test\n"));
    f.set_dotfile("workspace", ".zshrc", Some("alias t=test\n"));
}

#[gpui::test]
async fn the_workspace_page_shows_the_source_of_each_file(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        seed(f);
        f.set_dotfile("workspace", ".NPMRC", None);
        f.set_dotfile("workspace", ".gitconfig", Some("[core]\n"));
    });
    let (_pane, page) = ws_page(&env, cx);
    assert_eq!(
        rows(&page, cx),
        [
            (".NPMRC".to_owned(), "hidden in this workspace".to_owned()),
            (
                ".gitconfig".to_owned(),
                "workspace (replaces the instance file)".to_owned()
            ),
            (".zshrc".to_owned(), "workspace".to_owned()),
        ]
    );
    env.store.shutdown();
}

#[gpui::test]
async fn add_change_override_unset_and_delete(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, seed);
    let (_pane, page) = ws_page(&env, cx);
    assert!(rows(&page, cx).contains(&(".gitconfig".to_owned(), "instance".to_owned())));

    // Add a file, with a path that has folders.
    page.update_in(cx, |p, window, cx| {
        p.test_new_file(".config/tool/a.yml", window, cx);
        p.test_type("a: 1\n", window, cx);
        p.test_save(window, cx);
    });
    idle(&page, cx);
    wait_row(&page, ".config/tool/a.yml", "workspace", cx);
    assert_eq!(
        env.fixture
            .dotfile_content("workspace", ".config/tool/a.yml"),
        Some("a: 1\n".to_owned())
    );

    // Change it. The save sends the revision.
    page.update_in(cx, |p, window, cx| {
        p.test_select(".config/tool/a.yml", window, cx);
        p.test_type("a: 2\n", window, cx);
        p.test_save(window, cx);
    });
    idle(&page, cx);
    assert_eq!(
        env.fixture
            .dotfile_content("workspace", ".config/tool/a.yml"),
        Some("a: 2\n".to_owned())
    );

    // An empty text is a file.
    page.update_in(cx, |p, window, cx| {
        p.test_type("", window, cx);
        p.test_save(window, cx);
    });
    idle(&page, cx);
    assert_eq!(
        env.fixture
            .dotfile_content("workspace", ".config/tool/a.yml"),
        Some(String::new())
    );

    // Override an instance file: the editor starts with its content.
    page.update_in(cx, |p, window, cx| {
        p.test_select(".gitconfig", window, cx);
    });
    assert_eq!(
        page.read_with(cx, |p, cx| p.test_text(cx)),
        "[user]\n\tname = Test\n"
    );
    page.update_in(cx, |p, window, cx| {
        p.test_type("[user]\n\tname = Other\n", window, cx);
        p.test_save(window, cx);
    });
    idle(&page, cx);
    wait_row(
        &page,
        ".gitconfig",
        "workspace (replaces the instance file)",
        cx,
    );
    // The instance file stays as it was.
    assert_eq!(
        env.fixture.dotfile_content("global", ".gitconfig"),
        Some("[user]\n\tname = Test\n".to_owned())
    );

    // Unset an instance file.
    page.update_in(cx, |p, window, cx| {
        p.test_select(".npmrc", window, cx);
        p.test_unset(window, cx);
    });
    idle(&page, cx);
    wait_row(&page, ".npmrc", "hidden in this workspace", cx);

    // Delete the unset entry: the instance file comes back.
    page.update_in(cx, |p, window, cx| {
        p.test_select(".npmrc", window, cx);
        p.test_delete(window, cx);
    });
    idle(&page, cx);
    wait_row(&page, ".npmrc", "instance", cx);

    // Delete the override and the added file.
    for path in [".gitconfig", ".config/tool/a.yml"] {
        page.update_in(cx, |p, window, cx| {
            p.test_select(path, window, cx);
            p.test_delete(window, cx);
        });
        idle(&page, cx);
    }
    wait_row(&page, ".gitconfig", "instance", cx);
    assert!(!env.fixture.has_dotfile("workspace", ".config/tool/a.yml"));
    assert_eq!(
        env.fixture.dotfile_calls(),
        [
            "workspace put .config/tool/a.yml",
            "workspace put .config/tool/a.yml",
            "workspace put .config/tool/a.yml",
            "workspace put .gitconfig",
            "workspace unset .npmrc",
            "workspace delete .npmrc",
            "workspace delete .gitconfig",
            "workspace delete .config/tool/a.yml",
        ]
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_412_keeps_the_text_and_reload_takes_the_new_revision(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, seed);
    let (_pane, page) = ws_page(&env, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_select(".zshrc", window, cx);
        p.test_type("my edit\n", window, cx);
    });
    // Another user saves first.
    env.fixture
        .set_dotfile("workspace", ".zshrc", Some("their edit\n"));
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    idle(&page, cx);
    assert!(page.read_with(cx, |p, _| p.test_conflict()));
    assert_eq!(page.read_with(cx, |p, cx| p.test_text(cx)), "my edit\n");
    assert_eq!(
        env.fixture.dotfile_content("workspace", ".zshrc"),
        Some("their edit\n".to_owned())
    );

    // Reload: the text stays, the page warns, and the next save replaces the new version.
    page.update_in(cx, |p, window, cx| p.test_reload(window, cx));
    wait_for(cx, "the reload", |cx| {
        page.read_with(cx, |p, _| !p.test_conflict())
    });
    assert!(page.read_with(cx, |p, _| p.test_server_changed()));
    assert_eq!(page.read_with(cx, |p, cx| p.test_text(cx)), "my edit\n");
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    idle(&page, cx);
    assert!(page.read_with(cx, |p, _| p.test_error().is_none()));
    assert_eq!(
        env.fixture.dotfile_content("workspace", ".zshrc"),
        Some("my edit\n".to_owned())
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_file_that_someone_deleted_is_made_again_only_if_still_missing(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, seed);
    let (_pane, page) = ws_page(&env, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_select(".zshrc", window, cx);
        p.test_type("my edit\n", window, cx);
    });
    env.fixture.remove_dotfile("workspace", ".zshrc");
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    idle(&page, cx);
    assert!(page.read_with(cx, |p, _| p.test_conflict()));
    assert!(!env.fixture.has_dotfile("workspace", ".zshrc"));
    page.update_in(cx, |p, window, cx| p.test_reload(window, cx));
    wait_for(cx, "the reload", |cx| {
        page.read_with(cx, |p, _| !p.test_conflict())
    });
    assert_eq!(page.read_with(cx, |p, cx| p.test_text(cx)), "my edit\n");
    // Someone makes the file again before the save: the save must not replace it.
    env.fixture
        .set_dotfile("workspace", ".zshrc", Some("their new file\n"));
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    idle(&page, cx);
    assert!(page.read_with(cx, |p, _| p.test_conflict()));
    assert_eq!(
        env.fixture.dotfile_content("workspace", ".zshrc"),
        Some("their new file\n".to_owned())
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_new_file_whose_path_exists_now_becomes_that_file(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = ws_page(&env, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_new_file(".bashrc", window, cx);
        p.test_type("mine\n", window, cx);
    });
    // The case differs: it is the same path.
    env.fixture
        .set_dotfile("workspace", ".BASHRC", Some("theirs\n"));
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    idle(&page, cx);
    assert!(page.read_with(cx, |p, _| p.test_conflict()));
    page.update_in(cx, |p, window, cx| p.test_reload(window, cx));
    wait_for(cx, "the reload", |cx| {
        page.read_with(cx, |p, _| p.test_open_path().is_some())
    });
    assert_eq!(page.read_with(cx, |p, cx| p.test_text(cx)), "mine\n");
    assert!(page.read_with(cx, |p, _| p.test_server_changed()));
    env.store.shutdown();
}

#[gpui::test]
async fn unsaved_text_asks_before_a_switch(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, seed);
    let (_pane, page) = ws_page(&env, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_select(".zshrc", window, cx);
        p.test_type("changed\n", window, cx);
        p.test_select(".gitconfig", window, cx);
    });
    assert!(page.read_with(cx, |p, _| p.test_pending()));
    assert_eq!(
        page.read_with(cx, |p, _| p.test_open_path()),
        Some(".zshrc".to_owned())
    );
    page.update_in(cx, |p, window, cx| p.test_discard(window, cx));
    assert_eq!(
        page.read_with(cx, |p, _| p.test_open_path()),
        Some(".gitconfig".to_owned())
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_bad_path_or_content_sends_nothing(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = ws_page(&env, cx);
    for (path, text) in [
        ("../outside", ""),
        (".config/gh/hosts.yml", ""),
        ("a/./b", ""),
        (".ok", "a\u{0}b"),
    ] {
        page.update_in(cx, |p, window, cx| {
            p.test_new_file(path, window, cx);
            p.test_type(text, window, cx);
            p.test_save(window, cx);
        });
        assert!(
            page.read_with(cx, |p, _| p.test_error().is_some()),
            "{path}"
        );
    }
    assert!(env.fixture.dotfile_calls().is_empty());
    env.store.shutdown();
}

#[gpui::test]
async fn the_server_text_of_an_error_stays_with_the_editor(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.set_dotfile("workspace", ".config/tool", Some("a"));
    });
    let (_pane, page) = ws_page(&env, cx);
    // The path is a folder of another file: the server answers `path_conflict`.
    page.update_in(cx, |p, window, cx| {
        p.test_new_file(".config/tool/a.yml", window, cx);
        p.test_type("keep me", window, cx);
        p.test_save(window, cx);
    });
    idle(&page, cx);
    let error = page.read_with(cx, |p, _| p.test_error().map(str::to_owned));
    assert!(error.unwrap().contains("folder"));
    assert_eq!(page.read_with(cx, |p, cx| p.test_text(cx)), "keep me");
    env.store.shutdown();
}

#[gpui::test]
async fn a_pending_sync_still_saves(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_sync_pending(true));
    let (_pane, page) = ws_page(&env, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_new_file(".rc", window, cx);
        p.test_type("x", window, cx);
        p.test_save(window, cx);
    });
    idle(&page, cx);
    assert!(page.read_with(cx, |p, _| p.test_error().is_none()));
    assert_eq!(
        env.fixture.dotfile_content("workspace", ".rc"),
        Some("x".to_owned())
    );
    env.store.shutdown();
}

#[gpui::test]
async fn members_without_the_right_get_no_page_and_no_request(cx: &mut TestAppContext) {
    let rt = runtime();
    for role in ["editor", "viewer"] {
        let (env, cx) = start(rt, cx, |f| {
            seed(f);
            f.set_role(Some(role));
        });
        let pane = open(&env, ws_target(&env), cx);
        wait_for(cx, "me", |cx| {
            pane.read_with(cx, |p, _| p.test_admin().is_some())
        });
        let groups = pane.read_with(cx, |p, cx| p.nav_groups(cx));
        assert!(groups.iter().all(|g| !g.items.contains(&Section::Dotfiles)));
        show(&pane, Section::Dotfiles, cx);
        draw(cx);
        assert!(pane.read_with(cx, |p, _| p.test_dotfiles(Section::Dotfiles).is_none()));
        assert!(env.fixture.dotfile_reads().is_empty(), "{role}");
        env.store.shutdown();
    }
}

#[gpui::test]
async fn the_instance_page_is_for_admins(cx: &mut TestAppContext) {
    let rt = runtime();
    // An owner who is not an admin has no Instance page.
    let (env, cx) = start(rt, cx, seed);
    let (pane, page) = page_of(&env, Section::GlobalDotfiles, cx);
    assert!(page.is_none());
    let groups = pane.read_with(cx, |p, cx| p.nav_groups(cx));
    assert!(
        groups
            .iter()
            .all(|g| !g.items.contains(&Section::GlobalDotfiles))
    );
    assert!(env.fixture.dotfile_reads().is_empty());
    env.store.shutdown();

    // An admin lists, adds, changes and deletes instance files.
    let (env, cx) = start(rt, cx, |f| {
        seed(f);
        f.set_admin(true);
    });
    let (_pane, page) = page_of(&env, Section::GlobalDotfiles, cx);
    let page = page.expect("the page");
    ready(&page, cx);
    assert_eq!(
        rows(&page, cx),
        [
            (".gitconfig".to_owned(), "instance".to_owned()),
            (".npmrc".to_owned(), "instance".to_owned()),
        ]
    );
    page.update_in(cx, |p, window, cx| {
        p.test_select(".npmrc", window, cx);
        p.test_type("registry=other\n", window, cx);
        p.test_save(window, cx);
    });
    idle(&page, cx);
    assert_eq!(
        env.fixture.dotfile_content("global", ".npmrc"),
        Some("registry=other\n".to_owned())
    );
    page.update_in(cx, |p, window, cx| {
        p.test_new_file(".ssh/config", window, cx);
        p.test_type("Host *\n", window, cx);
        p.test_save(window, cx);
    });
    idle(&page, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_select(".gitconfig", window, cx);
        p.test_delete(window, cx);
    });
    idle(&page, cx);
    wait_for(cx, "the removal", |cx| {
        !rows(&page, cx).iter().any(|(p, _)| p == ".gitconfig")
    });
    assert_eq!(
        env.fixture.dotfile_calls(),
        [
            "global put .npmrc",
            "global put .ssh/config",
            "global delete .gitconfig"
        ]
    );
    env.store.shutdown();
}

#[gpui::test]
async fn an_older_server_gives_a_clear_text(cx: &mut TestAppContext) {
    let rt = runtime();
    for mode in [false, true] {
        let (env, cx) = start(rt, cx, |f| f.set_dotfiles_old(Some(mode)));
        let (_pane, page) = ws_page(&env, cx);
        assert_eq!(
            page.read_with(cx, |p, _| p.test_load_error().map(str::to_owned)),
            Some(UNSUPPORTED.to_owned())
        );
        // No file list, so no new file either.
        page.update_in(cx, |p, window, cx| {
            p.test_new_file(".rc", window, cx);
            p.test_save(window, cx);
        });
        assert!(env.fixture.dotfile_calls().is_empty());
        env.store.shutdown();
    }
}

#[gpui::test]
async fn a_delete_of_a_file_that_is_gone_shows_an_error_and_reloads(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, seed);
    let (_pane, page) = ws_page(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_select(".zshrc", window, cx));
    env.fixture.remove_dotfile("workspace", ".zshrc");
    page.update_in(cx, |p, window, cx| p.test_delete(window, cx));
    idle(&page, cx);
    assert!(page.read_with(cx, |p, _| p.test_error().is_some()));
    wait_for(cx, "the reload", |cx| {
        !rows(&page, cx).iter().any(|(p, _)| p == ".zshrc")
    });
    env.store.shutdown();
}
