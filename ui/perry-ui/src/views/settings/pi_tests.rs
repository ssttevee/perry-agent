//! Headless tests of the pi settings page (WI-058). They use the fixture server, which answers
//! the schema with a copy of the real pi 1.7.0 schema.

use super::pi_settings::PiSettingsView;
use super::tests::{Env, draw, open, runtime, show, start, wait_for, ws_target};
use super::{Section, SettingsPane, SettingsTarget};
use crate::model::schema_form::{Edit, Seg, Source};
use crate::widgets::schema_form::SchemaForm;
use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::{Value, json};

/// Open the pi settings page of the workspace and wait until the form is ready.
fn pi_page(
    env: &Env,
    cx: &mut VisualTestContext,
) -> (Entity<SettingsPane>, Entity<PiSettingsView>) {
    let pane = open(env, ws_target(env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, Section::PiSettings, cx);
    let page = pane.read_with(cx, |p, _| p.test_pi()).expect("the page");
    wait_for(cx, "the form", |cx| {
        page.read_with(cx, |p, _| p.test_ready())
    });
    (pane, page)
}

/// Type a key in the new key input of a map and press "+".
fn add_entry(form: &Entity<SchemaForm>, key: &str, name: &str, cx: &mut VisualTestContext) {
    form.update_in(cx, |f, window, cx| {
        f.test_type_new_key(key, &[], name, window, cx)
    });
    cx.run_until_parked();
    form.update_in(cx, |f, window, cx| f.test_add_entry(key, &[], window, cx));
    cx.run_until_parked();
}

/// Click the element with a debug selector.
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    draw(cx);
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    draw(cx);
}

fn file(env: &Env, scope: &str) -> Value {
    serde_json::from_str(&env.fixture.config_file(scope, "settings.json").unwrap()).unwrap()
}

fn save(page: &Entity<PiSettingsView>, cx: &mut VisualTestContext) {
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    wait_for(cx, "the save", |cx| {
        page.read_with(cx, |p, _| !p.test_busy())
    });
}

#[gpui::test]
async fn a_boolean_an_enum_and_a_number_save_and_unknown_keys_stay(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file(
            "workspace",
            "settings.json",
            "{\"theme\": \"dark\", \"mystery\": {\"x\": 1}}",
        )
    });
    let (pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update(cx, |f, cx| {
        f.test_set("compaction.enabled", json!(false), cx)
    });
    form.update(cx, |f, cx| f.test_set("transport", json!("sse"), cx));
    form.update_in(cx, |f, window, cx| {
        f.test_type("compaction.reserveTokens", "4096", window, cx)
    });
    draw(cx);
    assert!(form.read_with(cx, |f, _| f.is_dirty()));
    // The pane guards the unsaved edits.
    assert!(pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    save(&page, cx);

    let saved = file(&env, "workspace");
    assert_eq!(
        saved,
        json!({"theme": "dark", "mystery": {"x": 1}, "transport": "sse",
               "compaction": {"enabled": false, "reserveTokens": 4096}})
    );
    // The file has plain JSON with sorted keys and a final newline.
    let text = env
        .fixture
        .config_file("workspace", "settings.json")
        .unwrap();
    assert!(text.ends_with("}\n"));
    assert!(text.find("compaction").unwrap() < text.find("mystery").unwrap());
    assert!(text.find("mystery").unwrap() < text.find("theme").unwrap());
    assert!(text.find("theme").unwrap() < text.find("transport").unwrap());
    wait_for(cx, "clean", |cx| {
        form.read_with(cx, |f, _| !f.is_dirty()) && page.read_with(cx, |p, _| p.test_ready())
    });
    assert!(!pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    env.store.shutdown();
}

#[gpui::test]
async fn reset_removes_the_key_from_the_layer(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file(
            "workspace",
            "settings.json",
            "{\"transport\": \"sse\", \"theme\": \"dark\"}",
        )
    });
    let (_pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    assert_eq!(
        form.read_with(cx, |f, _| f.test_source("transport")),
        Source::Here
    );
    form.update_in(cx, |f, window, cx| f.test_reset("transport", window, cx));
    assert_eq!(
        form.read_with(cx, |f, _| f.test_source("transport")),
        Source::Default
    );
    // The default shows again.
    assert_eq!(
        form.read_with(cx, |f, _| f.test_effective("transport")),
        Some(json!("auto"))
    );
    save(&page, cx);
    assert_eq!(file(&env, "workspace"), json!({"theme": "dark"}));
    env.store.shutdown();
}

#[gpui::test]
async fn the_source_marker_names_the_layer_that_sets_the_value(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file("global", "settings.json", "{\"transport\": \"websocket\"}");
        f.change_config_file(
            "workspace",
            "settings.json",
            "{\"retry\": {\"enabled\": false}}",
        );
    });
    let (_pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    wait_for(cx, "the inherited value", |cx| {
        form.read_with(cx, |f, _| f.test_source("transport") == Source::Inherited)
    });
    assert_eq!(
        form.read_with(cx, |f, _| f.test_effective("transport")),
        Some(json!("websocket"))
    );
    assert_eq!(
        form.read_with(cx, |f, _| f.test_source("retry.enabled")),
        Source::Here
    );
    assert_eq!(
        form.read_with(cx, |f, _| f.test_source("retry.maxRetries")),
        Source::Default
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_conflict_keeps_the_edits_and_a_reload_puts_them_on_the_new_file(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update(cx, |f, cx| f.test_set("transport", json!("sse"), cx));
    // Another user changes the file.
    env.fixture.change_config_file(
        "workspace",
        "settings.json",
        "{\"theme\": \"light\", \"quietStartup\": true}",
    );
    save(&page, cx);
    assert!(page.read_with(cx, |p, _| p.test_conflict()));
    assert!(form.read_with(cx, |f, _| f.is_dirty()));
    assert_eq!(
        file(&env, "workspace"),
        json!({"theme": "light", "quietStartup": true})
    );
    page.update_in(cx, |p, window, cx| p.test_reload(window, cx));
    wait_for(cx, "the reload", |cx| {
        page.read_with(cx, |p, _| !p.test_conflict() && p.test_ready())
    });
    assert!(form.read_with(cx, |f, _| f.is_dirty()));
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({"theme": "light", "quietStartup": true, "transport": "sse"})
    );
    env.store.shutdown();
}

#[gpui::test]
async fn search_filters_the_rows_and_hidden_keys_do_not_show(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    let all = form.read_with(cx, |f, cx| f.test_keys(cx));
    assert!(all.len() > 30, "{} rows", all.len());
    // A hidden key has no row. The forced key shows.
    assert!(!all.contains(&"theme".to_owned()));
    assert!(!all.contains(&"terminal.showImages".to_owned()));
    assert!(all.contains(&"defaultModel".to_owned()));
    assert!(all.contains(&"defaultProjectTrust".to_owned()));
    // The forced key is read-only: an edit does nothing.
    form.update(cx, |f, cx| {
        f.test_set("defaultProjectTrust", json!("never"), cx)
    });
    assert!(!form.read_with(cx, |f, _| f.is_dirty()));

    form.update_in(cx, |f, window, cx| f.test_search("max retries", window, cx));
    draw(cx);
    let found = form.read_with(cx, |f, cx| f.test_keys(cx));
    assert!(found.contains(&"retry.maxRetries".to_owned()));
    assert!(found.len() < 5 && !found.contains(&"defaultModel".to_owned()));
    form.update_in(cx, |f, window, cx| f.test_search("", window, cx));
    draw(cx);
    assert_eq!(form.read_with(cx, |f, cx| f.test_keys(cx)), all);
    env.store.shutdown();
}

#[gpui::test]
async fn a_bad_number_shows_a_message_and_blocks_the_save(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update_in(cx, |f, window, cx| {
        f.test_type("compaction.reserveTokens", "-5", window, cx)
    });
    draw(cx);
    assert!(
        form.read_with(cx, |f, _| f
            .test_error("compaction.reserveTokens")
            .map(str::to_owned))
            .is_some_and(|e| e.contains("at least 0"))
    );
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    draw(cx);
    assert!(!page.read_with(cx, |p, _| p.test_busy()));
    assert!(page.read_with(cx, |p, _| p.test_error().is_some()));
    // A good value clears the message.
    form.update_in(cx, |f, window, cx| {
        f.test_type("compaction.reserveTokens", "10", window, cx)
    });
    assert!(form.read_with(cx, |f, _| {
        f.test_error("compaction.reserveTokens").is_none()
    }));
    // A JSON field checks its text too.
    form.update_in(cx, |f, window, cx| {
        f.test_toggle_json("packages", &[], window, cx);
        f.test_type("packages", "[1,", window, cx)
    });
    assert!(form.read_with(cx, |f, _| f.test_error("packages").is_some()));
    form.update_in(cx, |f, window, cx| {
        f.test_type("packages", "[\"npm:x\"]", window, cx)
    });
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({"theme": "dark", "compaction": {"reserveTokens": 10}, "packages": ["npm:x"]})
    );
    env.store.shutdown();
}

#[gpui::test]
async fn keys_that_the_schema_does_not_know_show_as_json_and_stay(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file(
            "workspace",
            "settings.json",
            "{\"zzUnknown\": {\"a\": [1, 2]}}",
        )
    });
    let (_pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    assert!(
        form.read_with(cx, |f, cx| f.test_keys(cx))
            .contains(&"zzUnknown".to_owned())
    );
    form.update(cx, |f, cx| f.test_set("transport", json!("sse"), cx));
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({"zzUnknown": {"a": [1, 2]}, "transport": "sse"})
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_list_has_one_input_for_each_item_and_a_plus_and_an_x(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update_in(cx, |f, window, cx| f.test_search("extensions", window, cx));
    draw(cx);
    // No item yet: only the "+" shows. A click on it adds an input.
    assert!(form.read_with(cx, |f, _| f.test_slot_keys("extensions").is_empty()));
    click(cx, "extensions:add");
    // The new input has the focus.
    let focused = |cx: &mut VisualTestContext| {
        form.update_in(cx, |f, window, cx| f.test_focused_slot(window, cx))
    };
    assert_eq!(focused(cx).as_deref(), Some("extensions#/0"));
    click(cx, "extensions:add");
    assert_eq!(focused(cx).as_deref(), Some("extensions#/1"));
    assert_eq!(
        form.read_with(cx, |f, _| f.test_slot_keys("extensions")),
        ["extensions#/0", "extensions#/1"]
    );
    form.update_in(cx, |f, window, cx| {
        f.test_type("extensions#/0", "./a.ts", window, cx);
        f.test_type("extensions#/1", "./b.ts", window, cx);
    });
    draw(cx);
    // Add a third item and remove the first one with its "x".
    click(cx, "extensions:add");
    form.update_in(cx, |f, window, cx| {
        f.test_type("extensions#/2", "./c.ts", window, cx)
    });
    draw(cx);
    click(cx, "extensions#/0:remove");
    assert_eq!(
        form.read_with(cx, |f, _| f.test_slot_keys("extensions")),
        ["extensions#/0", "extensions#/1"]
    );
    // The inputs show the items that are left.
    assert_eq!(
        form.read_with(cx, |f, cx| f.test_input_text("extensions#/0", cx)),
        "./b.ts"
    );
    assert_eq!(
        form.read_with(cx, |f, cx| f.test_input_text("extensions#/1", cx)),
        "./c.ts"
    );
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({"theme": "dark", "extensions": ["./b.ts", "./c.ts"]})
    );
    // The last items go: the list stays as an empty list in this layer.
    form.update_in(cx, |f, window, cx| {
        f.test_edit("extensions", &[Seg::Idx(0)], Edit::Remove, window, cx);
        f.test_edit("extensions", &[Seg::Idx(0)], Edit::Remove, window, cx);
    });
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({"theme": "dark", "extensions": []})
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_list_of_objects_adds_edits_and_moves_items(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update_in(cx, |f, window, cx| f.test_search("packages", window, cx));
    draw(cx);
    click(cx, "packages:add");
    form.update_in(cx, |f, window, cx| {
        f.test_type("packages#/0", "npm:a", window, cx)
    });
    // The second item is an object (the other choice of the type select).
    form.update_in(cx, |f, window, cx| {
        f.test_edit("packages", &[], Edit::Push(json!({})), window, cx)
    });
    form.update_in(cx, |f, window, cx| {
        f.test_type("packages#/1/source", "git:x", window, cx)
    });
    form.update_in(cx, |f, window, cx| {
        f.test_edit(
            "packages",
            &[Seg::Idx(1), Seg::key("extensions")],
            Edit::Push(json!("")),
            window,
            cx,
        )
    });
    form.update_in(cx, |f, window, cx| {
        f.test_type("packages#/1/extensions/0", "./e.ts", window, cx)
    });
    form.update_in(cx, |f, window, cx| {
        f.test_edit("packages", &[Seg::Idx(1)], Edit::Shift(-1), window, cx)
    });
    draw(cx);
    // The inputs follow the items: the object is the first item now.
    assert_eq!(
        form.read_with(cx, |f, cx| f.test_input_text("packages#/0/source", cx)),
        "git:x"
    );
    assert_eq!(
        form.read_with(cx, |f, cx| f.test_input_text("packages#/1", cx)),
        "npm:a"
    );
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({"theme": "dark",
               "packages": [{"source": "git:x", "extensions": ["./e.ts"]}, "npm:a"]})
    );
    // An empty text removes the key of an object.
    form.update_in(cx, |f, window, cx| {
        f.test_type("packages#/0/source", "", window, cx)
    });
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace")["packages"][0],
        json!({"extensions": ["./e.ts"]})
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_map_adds_entries_by_key_and_removes_them(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update_in(cx, |f, window, cx| {
        f.test_search("modelThinkingLevels", window, cx)
    });
    draw(cx);
    let key = "modelThinkingLevels";
    // An empty key is an error. A key adds an entry that has a select for the value.
    add_entry(&form, key, "", cx);
    assert!(form.read_with(cx, |f, _| f.test_add_error(key, &[]).is_some()));
    add_entry(&form, key, "prov-a", cx);
    add_entry(&form, key, "prov-b", cx);
    assert!(form.read_with(cx, |f, _| f.test_add_error(key, &[]).is_none()));
    // A key that exists is an error.
    add_entry(&form, key, "prov-a", cx);
    assert!(form.read_with(cx, |f, _| f.test_add_error(key, &[]).is_some()));
    draw(cx);
    // Choose a level for the first entry with the select, remove the second with its "x".
    click(cx, "modelThinkingLevels#/prov-a:choice4");
    click(cx, "modelThinkingLevels#/prov-b:remove");
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({"theme": "dark", "modelThinkingLevels": {"prov-a": "high"}})
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_union_has_a_type_select_and_then_the_input(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update_in(cx, |f, window, cx| {
        f.test_search("httpIdleTimeoutMs", window, cx)
    });
    draw(cx);
    // The type "Number" shows a number input.
    click(cx, "httpIdleTimeoutMs:type0");
    form.update_in(cx, |f, window, cx| {
        f.test_type("httpIdleTimeoutMs", "5000", window, cx)
    });
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace"),
        json!({"theme": "dark", "httpIdleTimeoutMs": 5000})
    );
    // The type "disabled" sets the constant and drops the input.
    draw(cx);
    click(cx, "httpIdleTimeoutMs:type1");
    assert!(form.read_with(cx, |f, _| f.test_slot_keys("httpIdleTimeoutMs").is_empty()));
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace")["httpIdleTimeoutMs"],
        json!("disabled")
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_value_can_switch_between_inputs_and_json(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file("workspace", "settings.json", "{\"packages\": [\"npm:a\"]}")
    });
    let (_pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    assert_eq!(
        form.read_with(cx, |f, _| f.test_slot_keys("packages")),
        ["packages#/0"]
    );
    form.update_in(cx, |f, window, cx| {
        f.test_toggle_json("packages", &[], window, cx)
    });
    assert_eq!(
        form.read_with(cx, |f, _| f.test_slot_keys("packages")),
        ["packages"]
    );
    form.update_in(cx, |f, window, cx| {
        f.test_type("packages", "[\"npm:a\", \"npm:b\"]", window, cx)
    });
    // JSON that is not valid keeps the text area open.
    form.update_in(cx, |f, window, cx| f.test_type("packages", "[", window, cx));
    cx.run_until_parked();
    form.update_in(cx, |f, window, cx| {
        f.test_toggle_json("packages", &[], window, cx)
    });
    assert_eq!(
        form.read_with(cx, |f, _| f.test_slot_keys("packages")),
        ["packages"]
    );
    form.update_in(cx, |f, window, cx| {
        f.test_type("packages", "[\"npm:a\", \"npm:b\"]", window, cx)
    });
    cx.run_until_parked();
    form.update_in(cx, |f, window, cx| {
        f.test_toggle_json("packages", &[], window, cx)
    });
    assert_eq!(
        form.read_with(cx, |f, _| f.test_slot_keys("packages")),
        ["packages#/0", "packages#/1"]
    );
    // A value of the wrong type shows as JSON, so the user can see it.
    form.update_in(cx, |f, window, cx| {
        f.test_set("packages", json!({"x": 1}), cx);
        f.test_toggle_json("packages", &[], window, cx);
        f.test_toggle_json("packages", &[], window, cx);
    });
    assert_eq!(
        form.read_with(cx, |f, _| f.test_slot_keys("packages")),
        ["packages"]
    );
    save(&page, cx);
    assert_eq!(file(&env, "workspace"), json!({"packages": {"x": 1}}));
    env.store.shutdown();
}

#[gpui::test]
async fn a_viewer_has_no_page_and_an_old_runner_gets_a_note(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_role(Some("viewer")));
    let pane = open(&env, ws_target(&env), cx);
    assert!(
        pane.read_with(cx, |p, cx| p.nav_groups(cx))
            .iter()
            .all(|g| !g.items.contains(&Section::PiSettings))
    );
    show(&pane, Section::PiSettings, cx);
    assert!(pane.read_with(cx, |p, _| p.test_pi()).is_none());
    env.store.shutdown();

    let (env, cx) = start(rt, cx, |f| f.set_pi_schema_unsupported(true));
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, Section::PiSettings, cx);
    let page = pane.read_with(cx, |p, _| p.test_pi()).unwrap();
    wait_for(cx, "the note", |cx| {
        page.read_with(cx, |p, _| p.test_unsupported())
    });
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
    assert!(groups[1].items.contains(&Section::GlobalPiSettings));
    show(&pane, Section::GlobalPiSettings, cx);
    let page = pane.read_with(cx, |p, _| p.test_global_pi()).unwrap();
    wait_for(cx, "the form", |cx| {
        page.read_with(cx, |p, _| p.test_ready())
    });
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update(cx, |f, cx| f.test_set("transport", json!("sse"), cx));
    // The file does not exist yet: the save creates it.
    assert_eq!(env.fixture.config_file("global", "settings.json"), None);
    save(&page, cx);
    assert_eq!(file(&env, "global"), json!({"transport": "sse"}));
    env.store.shutdown();
}

#[gpui::test]
async fn the_form_draws_at_a_phone_width(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    cx.simulate_resize(gpui::size(gpui::px(390.), gpui::px(800.)));
    let (pane, page) = pi_page(&env, cx);
    // In the narrow layout the page is the second page after the list.
    draw(cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    assert!(!form.read_with(cx, |f, cx| f.test_keys(cx)).is_empty());
    form.update_in(cx, |f, window, cx| f.test_search("proxy", window, cx));
    draw(cx);
    assert!(pane.read_with(cx, |p, _| p.section()) == Section::PiSettings);
    assert!(matches!(
        pane.read_with(cx, |p, _| p.target()),
        SettingsTarget::Workspace(..)
    ));
    env.store.shutdown();
}

#[gpui::test]
async fn a_saved_edit_does_not_come_back_over_a_later_change_of_another_user(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update(cx, |f, cx| f.test_set("transport", json!("sse"), cx));
    save(&page, cx);
    wait_for(cx, "clean", |cx| form.read_with(cx, |f, _| !f.is_dirty()));
    // Another user changes the same key. A reload shows it, and the form is not dirty.
    env.fixture.change_config_file(
        "workspace",
        "settings.json",
        "{\"transport\": \"websocket\"}",
    );
    page.update_in(cx, |p, window, cx| p.test_reload(window, cx));
    wait_for(cx, "the new value", |cx| {
        form.read_with(cx, |f, _| {
            f.test_effective("transport") == Some(json!("websocket"))
        })
    });
    assert!(!form.read_with(cx, |f, _| f.is_dirty()));
    env.store.shutdown();
}

#[gpui::test]
async fn text_that_is_not_valid_counts_as_unsaved_and_survives_a_reload(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (pane, page) = pi_page(&env, cx);
    let form = page.read_with(cx, |p, _| p.test_form());
    form.update_in(cx, |f, window, cx| {
        f.test_toggle_json("packages", &[], window, cx);
        f.test_type("packages", "[1,", window, cx)
    });
    assert!(form.read_with(cx, |f, _| f.is_dirty()));
    assert!(pane.read_with(cx, |p, cx| p.has_unsaved(cx)));
    page.update_in(cx, |p, window, cx| p.test_reload(window, cx));
    draw(cx);
    wait_for(cx, "the reload", |cx| {
        page.read_with(cx, |p, _| p.test_ready())
    });
    draw(cx);
    assert!(form.read_with(cx, |f, _| f.test_error("packages").is_some()));
    assert_eq!(
        form.read_with(cx, |f, cx| f.test_input_text("packages", cx)),
        "[1,"
    );
    env.store.shutdown();
}
