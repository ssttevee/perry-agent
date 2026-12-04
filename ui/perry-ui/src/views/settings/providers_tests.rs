//! Headless tests of the Model providers page (WI-139). They use the fixture server: it keeps
//! the config files and the secrets in memory, and it plays the runner of the model list.

use super::common::Flash;
use super::providers::ProvidersView;
use super::tests::{Env, draw, open, runtime, show, start, wait_for, ws_target};
use super::{Section, SettingsPane};
use crate::model::providers::KeyChoice;
use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::{Value, json};

const FILE: &str = r#"{
  "$schema": "https://pi.dev/schemas/models.schema.json",
  "x-note": "keep me",
  "providers": {
    "other": {
      "baseUrl": "https://other.example.org/v1",
      "api": "openai-completions",
      "apiKey": "$OTHER_KEY",
      "models": [ { "id": "o1", "cost": { "input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0 } } ]
    }
  }
}
"#;

fn page(env: &Env, cx: &mut VisualTestContext) -> (Entity<SettingsPane>, Entity<ProvidersView>) {
    let pane = open(env, ws_target(env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, Section::ModelProviders, cx);
    let page = pane
        .read_with(cx, |p, _| p.test_providers())
        .expect("the page");
    wait_for(cx, "the page", |cx| {
        page.read_with(cx, |p, _| p.test_ready() && !p.test_secrets().is_empty())
    });
    (pane, page)
}

fn file(env: &Env, scope: &str) -> Value {
    serde_json::from_str(&env.fixture.config_file(scope, "models.json").unwrap()).unwrap()
}

fn save(page: &Entity<ProvidersView>, cx: &mut VisualTestContext) {
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    wait_for(cx, "the save", |cx| {
        page.read_with(cx, |p, _| !p.test_busy())
    });
}

fn with_file(f: &perry_fixture::FixtureServer) {
    f.change_config_file("workspace", "models.json", FILE);
}

#[gpui::test]
async fn a_new_provider_is_written_and_the_key_goes_to_a_secret(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_file);
    let (_pane, page) = page(&env, cx);
    assert_eq!(page.read_with(cx, |p, _| p.test_ids()), ["other"]);

    page.update_in(cx, |p, window, cx| p.test_new(window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "llm",
            "http://llm.example.org/v1",
            "openai-completions",
            "sk-typed-key",
            &[("qwen", "Qwen", "32000", "")],
            window,
            cx,
        )
    });
    draw(cx);
    assert!(page.read_with(cx, |p, cx| p.is_dirty(cx)));
    save(&page, cx);
    assert_eq!(
        page.read_with(cx, |p, _| p.test_error().map(str::to_owned)),
        None
    );

    let saved = file(&env, "workspace");
    // The other provider and the unknown key stay. The key is not in the file.
    assert_eq!(saved["x-note"], "keep me");
    assert_eq!(saved["providers"]["other"]["apiKey"], "$OTHER_KEY");
    assert_eq!(
        saved["providers"]["llm"],
        json!({"baseUrl": "http://llm.example.org/v1", "api": "openai-completions",
               "models": [{"id": "qwen", "name": "Qwen", "contextWindow": 32000}]})
    );
    assert!(
        !env.fixture
            .config_file("workspace", "models.json")
            .unwrap()
            .contains("sk-typed")
    );
    // The key is the secret provider.llm. The input is empty after the save.
    assert!(env.fixture.secret_equals("provider.llm", "sk-typed-key"));
    wait_for(cx, "the editor to close", |cx| {
        page.read_with(cx, |p, _| !p.test_editing() && p.test_ids().len() == 2)
    });
    assert!(page.read_with(cx, |p, _| {
        p.test_secrets().contains(&"provider.llm".to_owned())
    }));
    env.store.shutdown();
}

#[gpui::test]
async fn an_edit_keeps_unknown_fields_and_other_providers(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file(
            "workspace",
            "models.json",
            r#"{"providers": {"llm": {"baseUrl": "http://llm.example.org/v1", "api": "openai-completions",
              "compat": {"supportsStore": false},
              "models": [{"id": "a", "cost": {"input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0}}]},
              "z": {"baseUrl": "http://z.example.org", "api": "anthropic-messages"}}}"#,
        )
    });
    let (_pane, page) = page(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_edit("llm", window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "llm",
            "http://llm.example.org/v2",
            "openai-responses",
            "",
            &[("a", "A model", "", "2048"), ("b", "", "", "")],
            window,
            cx,
        )
    });
    save(&page, cx);
    let saved = file(&env, "workspace");
    let llm = &saved["providers"]["llm"];
    assert_eq!(llm["baseUrl"], "http://llm.example.org/v2");
    assert_eq!(llm["api"], "openai-responses");
    assert_eq!(llm["compat"], json!({"supportsStore": false}));
    assert_eq!(llm["models"][0]["cost"]["input"], 1);
    assert_eq!(llm["models"][0]["maxTokens"], 2048);
    assert_eq!(llm["models"][1], json!({"id": "b"}));
    assert_eq!(saved["providers"]["z"]["api"], "anthropic-messages");
    // No key typed, so no secret is written.
    assert!(
        env.fixture
            .secret_names()
            .iter()
            .all(|n| n != "provider.llm")
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_bad_form_is_not_sent(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_file);
    let (_pane, page) = page(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_new(window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "Bad Id",
            "http://llm.example.org",
            "openai-completions",
            "",
            &[],
            window,
            cx,
        )
    });
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    assert!(page.read_with(cx, |p, _| p.test_error().unwrap().contains("provider id")));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "llm",
            "llm.example.org",
            "openai-completions",
            "",
            &[],
            window,
            cx,
        )
    });
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    assert!(page.read_with(cx, |p, _| p.test_error().unwrap().contains("http")));
    // The file did not change.
    assert_eq!(
        file(&env, "workspace")["providers"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_provider_is_removed_and_only_that_one(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        with_file(f);
        f.change_config_file(
            "workspace",
            "models.json",
            r#"{"x-note": "keep me", "providers": {"a": {"baseUrl": "http://a.example.org", "api": "openai-completions"},
              "b": {"baseUrl": "http://b.example.org", "api": "openai-completions"}}}"#,
        )
    });
    let (_pane, page) = page(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_remove("a", window, cx));
    wait_for(cx, "the removal", |cx| {
        page.read_with(cx, |p, _| !p.test_busy() && p.test_ids() == ["b"])
    });
    let saved = file(&env, "workspace");
    assert_eq!(saved["x-note"], "keep me");
    assert!(saved["providers"].get("a").is_none());
    assert!(saved["providers"].get("b").is_some());
    env.store.shutdown();
}

#[gpui::test]
async fn the_key_can_be_removed_and_the_page_shows_no_value(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file(
            "workspace",
            "models.json",
            r#"{"providers": {"openai": {"baseUrl": "http://a.example.org", "api": "openai-completions"}}}"#,
        )
    });
    // The fixture has the secret provider.openai.
    let (_pane, page) = page(&env, cx);
    assert_eq!(
        page.read_with(cx, |p, _| p.test_secrets()),
        ["provider.openai"]
    );
    page.update_in(cx, |p, window, cx| p.test_edit("openai", window, cx));
    draw(cx);
    page.update_in(cx, |p, window, cx| p.test_remove_key("openai", window, cx));
    wait_for(cx, "the secret to go", |cx| {
        page.read_with(cx, |p, _| !p.test_busy() && p.test_secrets().is_empty())
    });
    assert!(env.fixture.secret_names().is_empty());
    assert_eq!(page.read_with(cx, |p, cx| p.test_key_text(cx)), "");
    env.store.shutdown();
}

#[gpui::test]
async fn list_models_sends_no_key_unless_the_user_chooses_it(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_file);
    env.fixture.set_provider_models(&["m1", "m2", "m3"]);
    let (_pane, page) = page(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_new(window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "llm",
            "http://llm.example.org/v1",
            "openai-completions",
            "sk-typed-key",
            &[("m2", "Two", "", "")],
            window,
            cx,
        )
    });
    page.update_in(cx, |p, window, cx| p.test_list(window, cx));
    wait_for(cx, "the list", |cx| {
        page.read_with(cx, |p, _| p.test_listed().is_some())
    });
    assert_eq!(
        page.read_with(cx, |p, _| p.test_listed()).unwrap(),
        ["m1", "m2", "m3"]
    );
    // The key is typed but "Send the key" is off: no key goes out.
    assert_eq!(
        env.fixture.provider_model_calls(),
        [("http://llm.example.org/v1".to_owned(), None)]
    );

    page.update(cx, |p, _| p.test_set_send_key(true));
    page.update_in(cx, |p, window, cx| p.test_list(window, cx));
    wait_for(cx, "the second call", |cx| {
        env.fixture.provider_model_calls().len() == 2
            && page.read_with(cx, |p, _| p.test_listed().is_some())
    });
    assert_eq!(
        env.fixture.provider_model_calls()[1].1.as_deref(),
        Some("sk-typed-key")
    );

    // Pick two ids. The id that the form has stays once, and its name stays.
    page.update(cx, |p, _| {
        p.test_pick("m2");
        p.test_pick("m3");
    });
    page.update_in(cx, |p, window, cx| p.test_add_picked(window, cx));
    assert_eq!(
        page.read_with(cx, |p, cx| p.test_model_ids(cx)),
        ["m2", "m3"]
    );
    // The key text did not change.
    assert_eq!(
        page.read_with(cx, |p, cx| p.test_key_text(cx)),
        "sk-typed-key"
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_failed_list_shows_the_error_and_the_user_can_type_ids(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_file);
    let (_pane, page) = page(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_new(window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "llm",
            "http://llm.example.org/v1",
            "openai-completions",
            "",
            &[],
            window,
            cx,
        )
    });
    env.fixture
        .fail_next_provider_models("the endpoint answered with 401 Unauthorized");
    page.update_in(cx, |p, window, cx| p.test_list(window, cx));
    wait_for(cx, "the error", |cx| {
        page.read_with(cx, |p, _| p.test_list_error().is_some())
    });
    let error = page.read_with(cx, |p, _| p.test_list_error()).unwrap();
    assert!(
        error.contains("401") && error.contains("type the model ids"),
        "{error}"
    );
    // The user types the ids and saves.
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "llm",
            "http://llm.example.org/v1",
            "openai-completions",
            "",
            &[("typed-model", "", "", "")],
            window,
            cx,
        )
    });
    save(&page, cx);
    assert_eq!(
        file(&env, "workspace")["providers"]["llm"]["models"],
        json!([{"id": "typed-model"}])
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_bad_file_is_not_overwritten(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file("workspace", "models.json", "{ not json")
    });
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, Section::ModelProviders, cx);
    let page = pane.read_with(cx, |p, _| p.test_providers()).unwrap();
    wait_for(cx, "the note", |cx| {
        page.read_with(cx, |p, _| p.test_bad_file().is_some())
    });
    assert!(page.read_with(cx, |p, _| {
        p.test_bad_file().unwrap().contains("Config files")
    }));
    page.update_in(cx, |p, window, cx| p.test_new(window, cx));
    assert!(!page.read_with(cx, |p, _| p.test_editing()));
    assert_eq!(
        env.fixture.config_file("workspace", "models.json").unwrap(),
        "{ not json"
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_new_file_is_created_with_the_schema(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, Section::ModelProviders, cx);
    let page = pane.read_with(cx, |p, _| p.test_providers()).unwrap();
    wait_for(cx, "the page", |cx| {
        page.read_with(cx, |p, _| p.test_ready())
    });
    assert_eq!(env.fixture.config_file("workspace", "models.json"), None);
    page.update_in(cx, |p, window, cx| p.test_new(window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "llm",
            "http://192.0.2.10:8080/v1",
            "openai-completions",
            "",
            &[],
            window,
            cx,
        )
    });
    save(&page, cx);
    let saved = file(&env, "workspace");
    assert_eq!(
        saved["$schema"],
        "https://pi.dev/schemas/models.schema.json"
    );
    assert_eq!(
        saved["providers"]["llm"]["baseUrl"],
        "http://192.0.2.10:8080/v1"
    );
    env.store.shutdown();
}

#[gpui::test]
async fn an_editor_without_the_secret_right_has_no_key_field(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        with_file(f);
        f.set_role(Some("editor"))
    });
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, Section::ModelProviders, cx);
    let page = pane.read_with(cx, |p, _| p.test_providers()).unwrap();
    wait_for(cx, "the page", |cx| {
        page.read_with(cx, |p, _| p.test_ready() && p.test_ids() == ["other"])
    });
    // The secret list is not read for an editor.
    assert!(page.read_with(cx, |p, _| p.test_secrets().is_empty()));
    page.update_in(cx, |p, window, cx| p.test_new(window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "llm",
            "http://llm.example.org/v1",
            "openai-completions",
            "sk-x",
            &[],
            window,
            cx,
        )
    });
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    assert!(page.read_with(cx, |p, _| {
        p.test_error().unwrap().contains("cannot set secrets")
    }));
    assert!(
        env.fixture
            .secret_names()
            .iter()
            .all(|n| n != "provider.llm")
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_viewer_has_no_page(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_role(Some("viewer")));
    let pane = open(&env, ws_target(&env), cx);
    assert!(
        pane.read_with(cx, |p, cx| p.nav_groups(cx))
            .iter()
            .all(|g| !g.items.contains(&Section::ModelProviders))
    );
    show(&pane, Section::ModelProviders, cx);
    assert!(pane.read_with(cx, |p, _| p.test_providers()).is_none());
    env.store.shutdown();
}

#[gpui::test]
async fn an_admin_edits_the_instance_layer_and_its_key(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(true))
    });
    let groups = pane.read_with(cx, |p, cx| p.nav_groups(cx));
    assert!(groups[1].items.contains(&Section::GlobalModelProviders));
    show(&pane, Section::GlobalModelProviders, cx);
    let page = pane
        .read_with(cx, |p, _| p.test_global_providers())
        .unwrap();
    wait_for(cx, "the page", |cx| {
        page.read_with(cx, |p, _| p.test_ready())
    });
    page.update_in(cx, |p, window, cx| p.test_new(window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "llm",
            "http://llm.example.org/v1",
            "openai-completions",
            "sk-global",
            &[("m", "", "", "")],
            window,
            cx,
        )
    });
    save(&page, cx);
    assert_eq!(
        file(&env, "global")["providers"]["llm"]["models"],
        json!([{"id": "m"}])
    );
    assert!(
        env.fixture
            .global_secret_equals("provider.llm", "sk-global")
    );
    // The workspace layer has no file.
    assert_eq!(env.fixture.config_file("workspace", "models.json"), None);
    // The Instance page lists models through the runner of the first workspace.
    wait_for(cx, "the saved provider", |cx| {
        page.read_with(cx, |p, _| !p.test_editing() && p.test_ids() == ["llm"])
    });
    page.update_in(cx, |p, window, cx| p.test_edit("llm", window, cx));
    page.update_in(cx, |p, window, cx| p.test_list(window, cx));
    wait_for(cx, "the list", |cx| {
        page.read_with(cx, |p, _| p.test_listed().is_some())
    });
    env.store.shutdown();
}

#[gpui::test]
async fn a_form_from_an_older_file_cannot_be_saved(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_file);
    let (_pane, page) = page(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_edit("other", window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "other",
            "https://other.example.org/v9",
            "openai-completions",
            "",
            &[("o1", "", "", "")],
            window,
            cx,
        )
    });
    // Someone else changes the file. The user loads it again and the edits stay.
    let changed = FILE.replace(
        "https://other.example.org/v1",
        "https://elsewhere.example.org",
    );
    env.fixture
        .change_config_file("workspace", "models.json", &changed);
    page.update_in(cx, |p, window, cx| p.test_reload(window, cx));
    wait_for(cx, "the conflict", |cx| {
        page.read_with(cx, |p, _| p.test_conflict())
    });
    assert!(page.read_with(cx, |p, _| p.test_editing()));
    // A save does not overwrite the newer file.
    page.update_in(cx, |p, window, cx| p.test_save(window, cx));
    cx.run_until_parked();
    assert!(
        file(&env, "workspace")["providers"]["other"]["baseUrl"]
            .as_str()
            .unwrap()
            .contains("elsewhere")
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_list_answer_does_not_reach_another_form(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_file);
    let (_pane, page) = page(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_edit("other", window, cx));
    page.update_in(cx, |p, window, cx| p.test_list(window, cx));
    // The user opens a new form before the answer comes.
    page.update_in(cx, |p, window, cx| p.test_new(window, cx));
    wait_for(cx, "the call", |_| {
        env.fixture.provider_model_calls().len() == 1
    });
    draw(cx);
    assert_eq!(page.read_with(cx, |p, _| p.test_listed()), None);
    env.store.shutdown();
}

const KEYS: &str = r#"{"providers": {
  "nokey": {"baseUrl": "http://llm.example.org/v1", "api": "openai-completions",
            "models": [{"id": "m"}]},
  "mine": {"baseUrl": "http://mine.example.org/v1", "api": "openai-completions",
           "apiKey": "$MINE_KEY", "models": [{"id": "m"}]},
  "free": {"baseUrl": "http://free.example.org/v1", "api": "openai-completions",
           "apiKey": "none", "models": [{"id": "m"}]}
}}"#;

fn with_keys(f: &perry_fixture::FixtureServer) {
    f.change_config_file("workspace", "models.json", KEYS);
}

#[gpui::test]
async fn no_key_needed_writes_the_placeholder_and_no_secret(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_file);
    let (pane, page) = page(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_new(window, cx));
    // A new form needs a key, as before.
    assert_eq!(
        page.read_with(cx, |p, _| p.test_key_choice()),
        Some(KeyChoice::NeedsKey)
    );
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "llm",
            "http://llm.example.org/v1",
            "openai-completions",
            "sk-typed",
            &[("qwen", "", "", "")],
            window,
            cx,
        );
        // The typed key goes away when the user chooses "No key needed".
        p.test_set_key_choice(KeyChoice::NoKey, window, cx);
    });
    assert_eq!(page.read_with(cx, |p, cx| p.test_key_text(cx)), "");
    draw(cx);
    save(&page, cx);
    assert_eq!(
        page.read_with(cx, |p, _| p.test_error().map(str::to_owned)),
        None
    );

    let saved = file(&env, "workspace");
    assert_eq!(saved["providers"]["llm"]["apiKey"], "none");
    assert_eq!(saved["providers"]["other"]["apiKey"], "$OTHER_KEY");
    assert!(
        env.fixture
            .secret_names()
            .iter()
            .all(|n| n != "provider.llm")
    );
    // The message says when the change applies.
    match pane.read_with(cx, |p, _| p.test_flash()) {
        Some(Flash::Info(text)) => assert!(text.contains("/reload"), "{text}"),
        other => panic!("{other:?}"),
    }
    // The saved provider opens with the same choice.
    wait_for(cx, "the reload", |cx| {
        page.read_with(cx, |p, _| p.test_ids().contains(&"llm".to_owned()))
    });
    page.update_in(cx, |p, window, cx| p.test_edit("llm", window, cx));
    assert_eq!(
        page.read_with(cx, |p, _| p.test_key_choice()),
        Some(KeyChoice::NoKey)
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_provider_without_a_key_is_warned_and_one_click_fixes_it(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_keys);
    let (pane, page) = page(&env, cx);
    // Only the provider with no key at all has the warning. A hand-written key and the
    // placeholder have none.
    assert_eq!(page.read_with(cx, |p, _| p.test_warned()), ["nokey"]);
    page.update_in(cx, |p, window, cx| p.test_use_no_key("nokey", window, cx));
    wait_for(cx, "the fix", |cx| {
        page.read_with(cx, |p, _| !p.test_busy() && p.test_warned().is_empty())
    });
    let saved = file(&env, "workspace");
    assert_eq!(saved["providers"]["nokey"]["apiKey"], "none");
    assert_eq!(saved["providers"]["nokey"]["models"], json!([{"id": "m"}]));
    assert_eq!(saved["providers"]["mine"]["apiKey"], "$MINE_KEY");
    assert_eq!(saved["providers"]["free"]["apiKey"], "none");
    assert!(matches!(
        pane.read_with(cx, |p, _| p.test_flash()),
        Some(Flash::Info(text)) if text.contains("/reload")
    ));
    // The fix needs a closed form: with an open form it does nothing.
    page.update_in(cx, |p, window, cx| p.test_edit("mine", window, cx));
    let before = env.fixture.config_file("workspace", "models.json");
    page.update_in(cx, |p, window, cx| p.test_use_no_key("free", window, cx));
    assert!(!page.read_with(cx, |p, _| p.test_busy()));
    assert_eq!(env.fixture.config_file("workspace", "models.json"), before);
    assert!(page.read_with(cx, |p, _| p.test_editing()));
    page.update_in(cx, |p, window, cx| {
        p.dismiss(cx);
        let _ = window;
    });
    // A second click on a provider that has a key changes nothing.
    let before = env.fixture.config_file("workspace", "models.json");
    page.update_in(cx, |p, window, cx| p.test_use_no_key("mine", window, cx));
    assert!(!page.read_with(cx, |p, _| p.test_busy()));
    assert_eq!(env.fixture.config_file("workspace", "models.json"), before);
    env.store.shutdown();
}

#[gpui::test]
async fn a_hand_written_api_key_stays_for_both_choices(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_keys);
    let (_pane, page) = page(&env, cx);
    for choice in [KeyChoice::NoKey, KeyChoice::NeedsKey] {
        page.update_in(cx, |p, window, cx| p.test_edit("mine", window, cx));
        page.update_in(cx, |p, window, cx| {
            p.test_set_key_choice(choice, window, cx)
        });
        save(&page, cx);
        assert_eq!(
            file(&env, "workspace")["providers"]["mine"]["apiKey"],
            "$MINE_KEY",
            "{choice:?}"
        );
        wait_for(cx, "the page", |cx| {
            page.read_with(cx, |p, _| p.test_ready())
        });
    }
    env.store.shutdown();
}

#[gpui::test]
async fn needs_a_key_removes_only_the_placeholder(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_keys);
    let (_pane, page) = page(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_edit("free", window, cx));
    assert_eq!(
        page.read_with(cx, |p, _| p.test_key_choice()),
        Some(KeyChoice::NoKey)
    );
    page.update_in(cx, |p, window, cx| {
        p.test_set_key_choice(KeyChoice::NeedsKey, window, cx)
    });
    assert!(page.read_with(cx, |p, cx| p.is_dirty(cx)));
    save(&page, cx);
    let saved = file(&env, "workspace");
    assert!(saved["providers"]["free"].get("apiKey").is_none());
    assert_eq!(saved["providers"]["mine"]["apiKey"], "$MINE_KEY");
    // The provider has no key now, so the page warns again.
    wait_for(cx, "the warning", |cx| {
        page.read_with(cx, |p, _| p.test_warned().contains(&"free".to_owned()))
    });
    env.store.shutdown();
}

#[gpui::test]
async fn an_editor_without_the_secret_right_can_choose_no_key(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        with_keys(f);
        f.set_role(Some("editor"))
    });
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, Section::ModelProviders, cx);
    let page = pane.read_with(cx, |p, _| p.test_providers()).unwrap();
    wait_for(cx, "the page", |cx| {
        page.read_with(cx, |p, _| p.test_ready() && p.test_ids().len() == 3)
    });
    // The page does not know the secrets, so it makes no claim about a missing key.
    assert!(page.read_with(cx, |p, _| p.test_warned().is_empty()));
    page.update_in(cx, |p, window, cx| p.test_edit("nokey", window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_set_key_choice(KeyChoice::NoKey, window, cx)
    });
    save(&page, cx);
    assert_eq!(
        page.read_with(cx, |p, _| p.test_error().map(str::to_owned)),
        None
    );
    assert_eq!(
        file(&env, "workspace")["providers"]["nokey"]["apiKey"],
        "none"
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_workspace_page_lists_the_instance_providers(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        with_file(f);
        f.set_admin(true);
        f.change_config_file(
            "global",
            "models.json",
            r#"{"providers": {"inst": {"baseUrl": "http://llm.example.org/v1",
                "models": [{"id": "a"}]}, "other": {"baseUrl": "http://g.example.org"}}}"#,
        );
    });
    let (_pane, page) = page(&env, cx);
    wait_for(cx, "the Instance providers", |cx| {
        page.read_with(cx, |p, _| !p.test_inherited().is_empty())
    });
    assert_eq!(
        page.read_with(cx, |p, _| p.test_inherited()),
        ["inst", "other"]
    );
    // The own list has only the providers of the workspace file.
    assert_eq!(page.read_with(cx, |p, _| p.test_ids()), ["other"]);
    draw(cx);
    env.store.shutdown();
}

#[gpui::test]
async fn a_member_who_is_no_admin_sees_no_instance_providers(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        with_file(f);
        f.change_config_file(
            "global",
            "models.json",
            r#"{"providers": {"inst": {"baseUrl": "http://llm.example.org/v1"}}}"#,
        );
    });
    let (_pane, page) = page(&env, cx);
    assert!(page.read_with(cx, |p, _| p.test_inherited().is_empty()));
    assert_eq!(page.read_with(cx, |p, _| p.test_ids()), ["other"]);
    env.store.shutdown();
}

// ---- discovery (WI-141)

fn disc_file(env: &Env, scope: &str) -> Value {
    serde_json::from_str(
        &env.fixture
            .config_file(scope, "perry-providers.json")
            .unwrap(),
    )
    .unwrap()
}

#[gpui::test]
async fn a_new_provider_discovers_its_models_by_default(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_file);
    let (_pane, page) = page(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_new_discovery(window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "llm",
            "http://llm.example.org/v1",
            "openai-completions",
            "sk-typed-key",
            &[("qwen", "Qwen", "32000", "")],
            window,
            cx,
        );
        p.test_fill_discovery(["64000", "", "qwen*, llama*", ""], window, cx);
    });
    draw(cx);
    save(&page, cx);
    assert_eq!(
        page.read_with(cx, |p, _| p.test_error().map(str::to_owned)),
        None
    );
    // The discovery file has the provider. models.json did not change.
    let saved = disc_file(&env, "workspace");
    assert_eq!(
        saved["providers"]["llm"],
        json!({"baseUrl": "http://llm.example.org/v1", "api": "openai-completions",
               "defaults": {"contextWindow": 64000},
               "include": ["qwen*", "llama*"], "exclude": [],
               "overrides": {"qwen": {"name": "Qwen", "contextWindow": 32000}}})
    );
    assert_eq!(
        file(&env, "workspace")["providers"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    // The key goes to the secret, never into the file.
    assert!(env.fixture.secret_equals("provider.llm", "sk-typed-key"));
    assert!(
        !env.fixture
            .config_file("workspace", "perry-providers.json")
            .unwrap()
            .contains("sk-typed")
    );
    wait_for(cx, "the reload", |cx| {
        page.read_with(cx, |p, _| !p.test_editing() && p.test_disc_ids() == ["llm"])
    });
    // The provider opens as a discovery provider, with the same values.
    page.update_in(cx, |p, window, cx| p.test_edit("llm", window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill_discovery(["64000", "", "qwen*, llama*", ""], window, cx)
    });
    assert!(!page.read_with(cx, |p, cx| p.is_dirty(cx)));
    env.store.shutdown();
}

#[gpui::test]
async fn the_mode_of_a_new_provider_can_change_and_the_default_filter_is_set(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_file);
    let (_pane, page) = page(&env, cx);
    page.update_in(cx, |p, window, cx| p.test_new(window, cx));
    page.update_in(cx, |p, window, cx| p.test_set_mode(true, window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "llm",
            "http://llm.example.org/v1",
            "openai-completions",
            "",
            &[],
            window,
            cx,
        )
    });
    save(&page, cx);
    // The default exclude list is written. models.json has no new provider.
    let saved = disc_file(&env, "workspace");
    assert_eq!(
        saved["providers"]["llm"]["exclude"],
        json!([
            "*embed*",
            "*tts*",
            "*whisper*",
            "*dall-e*",
            "*moderation*",
            "*image*",
            "*realtime*",
            "*audio*",
            "*transcribe*"
        ])
    );
    assert_eq!(
        file(&env, "workspace")["providers"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    env.store.shutdown();
}

#[gpui::test]
async fn an_id_cannot_be_in_both_files(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, with_file);
    let (_pane, page) = page(&env, cx);
    // A discovery provider with the id of a hand-written provider.
    page.update_in(cx, |p, window, cx| p.test_new_discovery(window, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill(
            "other",
            "http://x.example.org/v1",
            "openai-completions",
            "",
            &[],
            window,
            cx,
        )
    });
    save(&page, cx);
    assert!(page.read_with(cx, |p, _| p.test_error().is_some()));
    assert!(
        env.fixture
            .config_file("workspace", "perry-providers.json")
            .is_none()
    );
    env.store.shutdown();
}

#[gpui::test]
async fn the_preview_applies_the_filters_and_a_provider_is_removed_from_its_file(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file("workspace", "models.json", FILE);
        f.change_config_file(
            "workspace",
            "perry-providers.json",
            r#"{"x-note": 1, "providers": {
                "disc": {"baseUrl": "http://llm.example.org/v1", "key": "none", "x-keep": true},
                "gone": {"baseUrl": "http://g.example.org/v1", "key": "none"}}}"#,
        );
    });
    env.fixture
        .set_provider_models(&["gpt-4o", "text-embedding-3", "llama"]);
    let (_pane, page) = page(&env, cx);
    assert_eq!(
        page.read_with(cx, |p, _| p.test_disc_ids()),
        ["disc", "gone"]
    );
    page.update_in(cx, |p, window, cx| p.test_edit("disc", window, cx));
    // The file has no exclude list: the default list applies.
    page.update_in(cx, |p, window, cx| p.test_list(window, cx));
    wait_for(cx, "the list", |cx| {
        page.read_with(cx, |p, _| p.test_listed().is_some())
    });
    assert_eq!(
        page.read_with(cx, |p, cx| p.test_preview(cx)),
        [
            ("gpt-4o".to_owned(), true),
            ("text-embedding-3".to_owned(), false),
            ("llama".to_owned(), true)
        ]
    );
    page.update_in(cx, |p, window, cx| {
        p.test_fill_discovery(["", "", "gpt*", ""], window, cx)
    });
    assert_eq!(
        page.read_with(cx, |p, cx| p.test_preview(cx))
            .iter()
            .filter(|(_, shown)| *shown)
            .count(),
        1
    );
    // Close the form and remove one provider: only the discovery file changes.
    page.update_in(cx, |p, window, cx| p.test_remove("gone", window, cx));
    wait_for(cx, "the removal", |cx| {
        page.read_with(cx, |p, _| p.test_disc_ids() == ["disc"])
    });
    let saved = disc_file(&env, "workspace");
    assert_eq!(saved["x-note"], 1);
    assert_eq!(saved["providers"]["disc"]["x-keep"], true);
    assert!(saved["providers"].get("gone").is_none());
    assert_eq!(page.read_with(cx, |p, _| p.test_ids()), ["other"]);
    env.store.shutdown();
}

#[gpui::test]
async fn a_bad_discovery_file_is_not_overwritten(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file("workspace", "perry-providers.json", "not json");
    });
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, Section::ModelProviders, cx);
    let page = pane
        .read_with(cx, |p, _| p.test_providers())
        .expect("the page");
    wait_for(cx, "the bad file", |cx| {
        page.read_with(cx, |p, _| p.test_bad_file().is_some())
    });
    assert!(
        page.read_with(cx, |p, _| p.test_bad_file().map(str::to_owned))
            .unwrap()
            .contains("perry-providers.json")
    );
    assert_eq!(
        env.fixture
            .config_file("workspace", "perry-providers.json")
            .as_deref(),
        Some("not json")
    );
    env.store.shutdown();
}

#[gpui::test]
async fn remove_changes_the_file_of_the_row_when_an_id_is_in_both_files(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.change_config_file("workspace", "models.json", FILE);
        f.change_config_file(
            "workspace",
            "perry-providers.json",
            r#"{"providers": {"other": {"baseUrl": "http://llm.example.org/v1"}}}"#,
        );
    });
    let (_pane, page) = page(&env, cx);
    // The id "other" is in both files (a hand edit). Remove the row of models.json.
    page.update_in(cx, |p, window, cx| {
        p.test_remove_from("other", false, window, cx)
    });
    wait_for(cx, "the removal", |cx| {
        page.read_with(cx, |p, _| p.test_ids().is_empty())
    });
    assert_eq!(page.read_with(cx, |p, _| p.test_disc_ids()), ["other"]);
    assert!(
        disc_file(&env, "workspace")["providers"]
            .get("other")
            .is_some()
    );
    env.store.shutdown();
}
