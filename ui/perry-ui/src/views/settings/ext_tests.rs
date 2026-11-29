//! Headless tests of the Extensions page (WI-059). They use the fixture server, which lists
//! three extensions: one with a boolean flag and a string flag, one with a settings schema and
//! a bundled one.

use super::extensions::ExtensionsView;
use super::tests::{Env, draw, open, runtime, show, start, wait_for, ws_target};
use super::{Section, SettingsPane};
use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::{Value, json};

/// Open the Extensions page of the workspace and wait until it is ready.
fn page_of(
    env: &Env,
    cx: &mut VisualTestContext,
) -> (Entity<SettingsPane>, Entity<ExtensionsView>) {
    let pane = open(env, ws_target(env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, Section::Extensions, cx);
    let page = pane.read_with(cx, |p, _| p.test_ext()).expect("the page");
    wait_for(cx, "the page", |cx| {
        page.read_with(cx, |p, _| p.test_ready())
    });
    (pane, page)
}

fn file(env: &Env, scope: &str) -> Value {
    serde_json::from_str(&env.fixture.config_file(scope, "settings.json").unwrap()).unwrap()
}

fn save(page: &Entity<ExtensionsView>, cx: &mut VisualTestContext) {
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    wait_for(cx, "the save", |cx| {
        page.read_with(cx, |p, _| !p.test_busy())
    });
}

fn add(page: &Entity<ExtensionsView>, text: &str, cx: &mut VisualTestContext) {
    page.update_in(cx, |p, window, cx| {
        p.test_set_package_text(text, window, cx);
        p.test_add_package(window, cx);
    });
}

#[gpui::test]
async fn a_package_entry_is_added_and_saved_and_other_keys_stay(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file(
            "workspace",
            "settings.json",
            "{\"theme\": \"dark\", \"packages\": [\"/opt/ext/a\"]}",
        )
    });
    let (pane, page) = page_of(&env, cx);
    assert!(
        pane.read_with(cx, |p, cx| p.nav_groups(cx))[0]
            .items
            .contains(&Section::Extensions)
    );
    assert_eq!(
        page.read_with(cx, |p, _| p.test_packages()),
        [json!("/opt/ext/a")]
    );
    add(&page, "  npm:ok-new@1.0.0 ", cx);
    assert_eq!(page.read_with(cx, |p, _| p.test_packages()).len(), 2);
    draw(cx);
    // The pane guards the unsaved list.
    assert!(pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({"theme": "dark", "packages": ["/opt/ext/a", "npm:ok-new@1.0.0"]})
    );
    wait_for(cx, "clean", |cx| {
        page.read_with(cx, |p, _| p.test_ready()) && !pane.read_with(cx, |p, cx| p.has_unsaved(cx))
    });
    env.store.shutdown();
}

#[gpui::test]
async fn a_package_is_removed_and_a_bad_entry_gets_a_message(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file(
            "workspace",
            "settings.json",
            "{\"packages\": [\"/opt/ext/a\", {\"source\": \"npm:ok-b@1\", \"extensions\": [\"x\"]}]}",
        )
    });
    let (_pane, page) = page_of(&env, cx);
    add(&page, "/opt/ext/a", cx);
    assert!(
        page.read_with(cx, |p, _| p.test_package_error().map(str::to_owned))
            .unwrap()
            .contains("already")
    );
    add(&page, "   ", cx);
    assert!(page.read_with(cx, |p, _| p.test_package_error().is_some()));
    page.update(cx, |p, cx| p.test_remove_package(0, cx));
    save(&page, cx);
    // The object entry stays as it was.
    assert_eq!(
        file(&env, "workspace"),
        json!({"packages": [{"source": "npm:ok-b@1", "extensions": ["x"]}]})
    );
    // Removing the last entry removes the key.
    page.update(cx, |p, cx| p.test_remove_package(0, cx));
    save(&page, cx);
    assert_eq!(file(&env, "workspace"), json!({}));
    env.store.shutdown();
}

#[gpui::test]
async fn a_boolean_flag_and_a_settings_value_save_under_their_keys(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file(
            "workspace",
            "settings.json",
            "{\"mystery\": {\"x\": 1}, \"perryExtensionFlags\": {\"other-flag\": true}}",
        )
    });
    let (_pane, page) = page_of(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    let keys = form.read_with(cx, |f, cx| f.test_keys(cx));
    assert_eq!(
        keys,
        [
            "perryExtensionFlags.plan",
            "perryExtensionFlags.plan-label",
            "perryOptionsExample.greeting",
            "perryOptionsExample.repeat",
            "perryOptionsExample.shout"
        ]
    );
    form.update(cx, |f, cx| {
        f.test_set("perryExtensionFlags.plan", json!(true), cx)
    });
    form.update_in(cx, |f, window, cx| {
        f.test_type("perryExtensionFlags.plan-label", "Q4", window, cx);
        f.test_type("perryOptionsExample.repeat", "3", window, cx);
    });
    draw(cx);
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({
            "mystery": {"x": 1},
            "perryExtensionFlags": {"other-flag": true, "plan": true, "plan-label": "Q4"},
            "perryOptionsExample": {"repeat": 3}
        })
    );
    // A reset removes the flag again. The empty parent goes with its last key only.
    form.update_in(cx, |f, window, cx| {
        f.test_reset("perryExtensionFlags.plan", window, cx)
    });
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace")["perryExtensionFlags"],
        json!({"other-flag": true, "plan-label": "Q4"})
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_conflict_keeps_the_edits_and_a_reload_puts_them_on_the_new_file(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = page_of(&env, cx);
    add(&page, "npm:ok-mine@1", cx);
    env.fixture.change_config_file(
        "workspace",
        "settings.json",
        "{\"theme\": \"light\", \"packages\": [\"/opt/ext/theirs\"]}",
    );
    save(&page, cx);
    assert!(page.read_with(cx, |p, _| p.test_conflict()));
    assert_eq!(
        page.read_with(cx, |p, _| p.test_packages()),
        [json!("npm:ok-mine@1")]
    );
    page.update_in(cx, |p, window, cx| p.test_reload(window, cx));
    wait_for(cx, "the reload", |cx| {
        page.read_with(cx, |p, _| !p.test_conflict() && p.test_ready())
    });
    // The edit stays. A save now holds it on top of the new file.
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({"theme": "light", "packages": ["npm:ok-mine@1"]})
    );
    env.store.shutdown();
}

#[gpui::test]
async fn discard_drops_package_edits_and_flag_edits(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (pane, page) = page_of(&env, cx);
    add(&page, "npm:ok-x@1", cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update(cx, |f, cx| {
        f.test_set("perryExtensionFlags.plan", json!(true), cx)
    });
    assert!(pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    page.update_in(cx, |p, window, cx| p.test_discard(window, cx));
    assert!(!pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    assert!(page.read_with(cx, |p, _| p.test_packages()).is_empty());
    // Text in the add field that was not added counts as unsaved.
    page.update_in(cx, |p, window, cx| {
        p.test_set_package_text("npm:half", window, cx)
    });
    assert!(pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    env.store.shutdown();
}

#[gpui::test]
async fn an_old_runner_and_a_failed_discovery_keep_the_packages_list(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_extensions_unsupported(true));
    let (_pane, page) = page_of(&env, cx);
    assert!(page.read_with(cx, |p, _| p.test_unsupported()));
    add(&page, "npm:ok-late@1", cx);
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({"theme": "dark", "packages": ["npm:ok-late@1"]})
    );
    env.store.shutdown();

    let (env, cx) = start(rt, cx, |f| {
        f.set_extensions_failure(Some("did not end in 20 s"))
    });
    let (_pane, page) = page_of(&env, cx);
    assert_eq!(
        page.read_with(cx, |p, _| p.test_discovery_error())
            .as_deref(),
        Some("did not end in 20 s")
    );
    draw(cx);
    add(&page, "npm:ok-late@1", cx);
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({"theme": "dark", "packages": ["npm:ok-late@1"]})
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_viewer_sees_the_extensions_and_cannot_change_them(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_role(Some("viewer")));
    let (pane, page) = page_of(&env, cx);
    draw(cx);
    add(&page, "npm:ok-x@1", cx);
    assert!(page.read_with(cx, |p, _| p.test_packages()).is_empty());
    save(&page, cx);
    // The file is as the fixture made it.
    assert_eq!(file(&env, "workspace"), json!({"theme": "dark"}));
    assert!(!pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    env.store.shutdown();
}

#[gpui::test]
async fn an_admin_edits_the_instance_layer(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(true))
    });
    let groups = pane.read_with(cx, |p, cx| p.nav_groups(cx));
    assert!(groups[1].items.contains(&Section::GlobalExtensions));
    show(&pane, Section::GlobalExtensions, cx);
    let page = pane.read_with(cx, |p, _| p.test_global_ext()).unwrap();
    wait_for(cx, "the page", |cx| {
        page.read_with(cx, |p, _| p.test_ready())
    });
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update(cx, |f, cx| {
        f.test_set("perryExtensionFlags.plan", json!(true), cx)
    });
    add(&page, "git:github.com/acme/pi-plan@v1", cx);
    // The file does not exist yet: the save creates it.
    assert_eq!(env.fixture.config_file("global", "settings.json"), None);
    save(&page, cx);
    assert_eq!(
        file(&env, "global"),
        json!({"perryExtensionFlags": {"plan": true},
               "packages": ["git:github.com/acme/pi-plan@v1"]})
    );
    env.store.shutdown();
}

#[gpui::test]
async fn the_page_draws_at_a_phone_width(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file(
            "workspace",
            "settings.json",
            "{\"packages\": [\"/opt/ext/a\", \"npm:missing@1\"]}",
        )
    });
    cx.simulate_resize(gpui::size(gpui::px(390.), gpui::px(800.)));
    let (pane, _page) = page_of(&env, cx);
    draw(cx);
    assert!(pane.read_with(cx, |p, _| p.section()) == Section::Extensions);
    env.store.shutdown();
}

#[gpui::test]
async fn a_bad_settings_value_blocks_the_save(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = page_of(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update_in(cx, |f, window, cx| {
        f.test_type("perryOptionsExample.repeat", "many", window, cx)
    });
    add(&page, "npm:ok-x@1", cx);
    save(&page, cx);
    assert!(page.read_with(cx, |p, _| p.test_error().is_some()));
    assert_eq!(file(&env, "workspace"), json!({"theme": "dark"}));
    env.store.shutdown();
}
