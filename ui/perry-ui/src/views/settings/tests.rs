//! Headless tests of the settings screens. They run the real views on the GPUI test platform
//! with the real client store against the fixture server on 127.0.0.1.

use super::common::Flash;
use super::{Section, SettingsPane, SettingsTarget};
use crate::host::{Host, HostGlobal};
use crate::theme::Theme;
use crate::views::shell::PerryApp;
use crate::views::store_model::StoreModel;
use futures::future::LocalBoxFuture;
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use perry_client_core::{ClientStore, MemoryCache, MemoryCredentials, Options, ServerId};
use perry_fixture::{FixtureServer, TOKEN};
use perry_protocol::{Role, WorkspaceId};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

struct NoHost;

impl Host for NoHost {
    fn sign_in(
        &self,
        _: ClientStore,
        _: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn open_url(&self, _: &str) {}
}

const WS: &str = "0190b000-0000-7000-8000-000000000001";

fn ws_id() -> WorkspaceId {
    WS.parse().unwrap()
}

pub(super) struct Env {
    pub(super) fixture: FixtureServer,
    pub(super) store: ClientStore,
    pub(super) server: ServerId,
    pub(super) app: Entity<PerryApp>,
}

/// A tokio runtime that lives to the end of the process. The thread of the test keeps it entered,
/// because the harness still polls pending requests after the test body ends.
pub(super) fn runtime() -> &'static tokio::runtime::Runtime {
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

/// Draw, and give the real network a moment. The loop ends when `cond` is true.
pub(super) fn wait_for(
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

pub(super) fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// Start a fixture with a role, connect a store and open the app. Wait for the workspace.
pub(super) fn start<'a>(
    rt: &tokio::runtime::Runtime,
    cx: &'a mut TestAppContext,
    setup: impl FnOnce(&FixtureServer),
) -> (Env, &'a mut VisualTestContext) {
    // The store talks to the fixture on real sockets, so tasks wake up from other threads.
    cx.executor().allow_parking();
    let fixture = rt.block_on(FixtureServer::start("T", 0));
    setup(&fixture);
    let store = ClientStore::new(
        Arc::new(MemoryCache::new()),
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    let server = rt
        .block_on(store.add_server("T", &fixture.url(), Some(TOKEN)))
        .unwrap();
    cx.update(|cx| {
        cx.set_global(Theme::light());
        cx.set_global(HostGlobal(Rc::new(NoHost)));
        crate::widgets::input::bind_keys(cx);
    });
    let s = store.clone();
    let (app, cx) = cx.add_window_view(move |window, cx| {
        let model = cx.new(|cx| StoreModel::new(s, cx));
        PerryApp::new(model, window, cx)
    });
    let st = store.clone();
    wait_for(cx, "the workspace", move |_| {
        !st.workspaces(server).is_empty() && !st.projects(server).is_empty()
    });
    // The app learns of the lists one event after the store. Until then the sidebar shows no
    // workspace, and "Manage servers" would open the Instance group (a real, rare state).
    wait_for(cx, "the sidebar workspace", |cx| {
        app.read_with(cx, |app, _| app.current_workspace().is_some())
    });
    (
        Env {
            fixture,
            store,
            server,
            app,
        },
        cx,
    )
}

pub(super) fn open(
    env: &Env,
    target: SettingsTarget,
    cx: &mut VisualTestContext,
) -> Entity<SettingsPane> {
    env.app.update_in(cx, |app, window, cx| {
        app.open_settings(target, None, window, cx)
    });
    draw(cx);
    env.app
        .read_with(cx, |app, _| app.settings().cloned())
        .expect("a settings pane")
}

pub(super) fn ws_target(env: &Env) -> SettingsTarget {
    SettingsTarget::Workspace(env.server, ws_id())
}

pub(super) fn show(pane: &Entity<SettingsPane>, section: Section, cx: &mut VisualTestContext) {
    pane.update_in(cx, |p, window, cx| p.show_section(section, window, cx));
    draw(cx);
}

#[gpui::test]
async fn an_owner_sees_every_section_with_data(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);

    assert!(pane.read_with(cx, |p, cx| p.caps(cx)).manage_secrets);
    show(&pane, Section::Members, cx);
    let members = pane.read_with(cx, |p, _| p.test_members()).unwrap();
    wait_for(cx, "members", |cx| {
        members.read_with(cx, |m, _| m.test_members().len() == 3)
    });

    show(&pane, Section::Projects, cx);
    show(&pane, Section::Schedules, cx);
    let schedules = pane.read_with(cx, |p, _| p.test_schedules()).unwrap();
    wait_for(cx, "schedules", |cx| {
        schedules.read_with(cx, |s, _| s.test_names() == ["Nightly tests"])
    });
    schedules.update_in(cx, |s, window, cx| s.test_select_first(window, cx));
    // The history is newest first.
    wait_for(cx, "runs", |cx| {
        schedules.read_with(cx, |s, _| s.test_runs() == ["skipped", "failed", "success"])
    });

    show(&pane, Section::Config, cx);
    let config = pane.read_with(cx, |p, _| p.test_config()).unwrap();
    wait_for(cx, "files", |cx| {
        config.read_with(cx, |c, _| {
            c.test_files() == ["AGENTS.md", "settings.json", "skills/review/SKILL.md"]
        })
    });

    show(&pane, Section::Secrets, cx);
    let secrets = pane.read_with(cx, |p, _| p.test_secrets()).unwrap();
    // The reserved name is hidden.
    wait_for(cx, "secrets", |cx| {
        secrets.read_with(cx, |s, _| s.test_names() == ["provider.openai"])
    });
    env.store.shutdown();
}

#[gpui::test]
async fn an_editor_has_no_secrets_and_no_member_rights(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_role(Some("editor")));
    let pane = open(&env, ws_target(&env), cx);
    let caps = pane.read_with(cx, |p, cx| p.caps(cx));
    assert!(caps.manage_content && !caps.manage_members && !caps.manage_secrets);
    show(&pane, Section::Secrets, cx);
    // The tab is not offered, and the view is not built, so the server never sees the call.
    assert_eq!(
        pane.read_with(cx, |p, _| p.section()),
        Section::WorkspaceGeneral
    );
    assert!(pane.read_with(cx, |p, _| p.test_secrets()).is_none());
    // An editor writes config files.
    show(&pane, Section::Config, cx);
    let config = pane.read_with(cx, |p, _| p.test_config()).unwrap();
    wait_for(cx, "files", |cx| {
        config.read_with(cx, |c, _| !c.test_files().is_empty())
    });
    config.update_in(cx, |c, window, cx| c.test_select("AGENTS.md", window, cx));
    config.update_in(cx, |c, window, cx| c.test_type("editor text", window, cx));
    assert!(config.read_with(cx, |c, cx| c.is_dirty(cx)));
    // The text stays protected when the role loses the write right.
    config.update(cx, |c, cx| c.set_can_write(false, cx));
    assert!(config.read_with(cx, |c, cx| c.is_dirty(cx)));
    config.update(cx, |c, cx| c.set_can_write(true, cx));
    // An editor cannot add a member. The check is in the view, and the server also says no.
    let members = {
        show(&pane, Section::Members, cx);
        pane.read_with(cx, |p, _| p.test_members()).unwrap()
    };
    wait_for(cx, "members", |cx| {
        members.read_with(cx, |m, _| !m.test_members().is_empty())
    });
    members.update_in(cx, |m, window, cx| {
        m.test_add("0190b000-0000-7000-8000-000000000903", window, cx)
    });
    draw(cx);
    assert_eq!(members.read_with(cx, |m, _| m.test_members().len()), 3);
    env.store.shutdown();
}

#[gpui::test]
async fn a_viewer_reads_but_cannot_write(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_role(Some("viewer")));
    let pane = open(&env, ws_target(&env), cx);
    assert_eq!(
        pane.read_with(cx, |p, cx| p.caps(cx)),
        crate::model::settings::Caps::NONE
    );
    show(&pane, Section::Config, cx);
    let config = pane.read_with(cx, |p, _| p.test_config()).unwrap();
    wait_for(cx, "files", |cx| {
        config.read_with(cx, |c, _| !c.test_files().is_empty())
    });
    config.update_in(cx, |c, window, cx| c.test_select("AGENTS.md", window, cx));
    draw(cx);
    // The text is shown, and it is never dirty, because it cannot change.
    assert!(
        config
            .read_with(cx, |c, cx| c.test_text(cx))
            .contains("Workspace rules")
    );
    assert!(!config.read_with(cx, |c, cx| c.is_dirty(cx)));
    // A save does nothing for a viewer.
    config.update_in(cx, |c, window, cx| c.test_save(window, cx));
    draw(cx);
    assert!(!config.read_with(cx, |c, _| c.test_busy()));
    assert_eq!(
        env.fixture.config_file("workspace", "AGENTS.md").as_deref(),
        Some("# Workspace rules\n\nBe brief.\n")
    );
    show(&pane, Section::Schedules, cx);
    show(&pane, Section::Projects, cx);
    env.store.shutdown();
}

#[gpui::test]
async fn an_instance_admin_who_is_not_a_member_has_all_rights_and_the_global_layer(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.set_role(None);
        f.set_admin(true);
    });
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(true))
    });
    let caps = pane.read_with(cx, |p, cx| p.caps(cx));
    assert!(caps.manage_content && caps.manage_members && caps.manage_secrets);

    let global = open(&env, SettingsTarget::Global(env.server), cx);
    wait_for(cx, "global files", |cx| {
        global.read_with(cx, |p, _| {
            p.test_admin() == Some(true) && p.test_global().is_some()
        })
    });
    let config = global.read_with(cx, |p, _| p.test_global()).unwrap();
    wait_for(cx, "global list", |cx| {
        config.read_with(cx, |c, _| c.test_files() == ["AGENTS.md"])
    });
    env.store.shutdown();
}

#[gpui::test]
async fn the_pane_reads_the_build_id_of_the_server(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let pane = open(&env, SettingsTarget::Global(env.server), cx);
    wait_for(cx, "the build id", |cx| {
        pane.read_with(cx, |p, _| {
            p.test_server_build().as_deref() == Some("0.1.0+fixture")
        })
    });
    env.store.shutdown();
}

#[gpui::test]
async fn a_user_who_is_not_an_admin_does_not_load_the_global_layer(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, SettingsTarget::Global(env.server), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(false))
    });
    assert!(pane.read_with(cx, |p, _| p.test_global()).is_none());
    env.store.shutdown();
}

#[gpui::test]
async fn the_editor_keeps_text_on_a_switch_a_failed_save_and_a_reload(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Config, cx);
    let config = pane.read_with(cx, |p, _| p.test_config()).unwrap();
    wait_for(cx, "files", |cx| {
        config.read_with(cx, |c, _| !c.test_files().is_empty())
    });

    config.update_in(cx, |c, window, cx| c.test_select("AGENTS.md", window, cx));
    assert!(!config.read_with(cx, |c, cx| c.is_dirty(cx)));
    config.update_in(cx, |c, window, cx| c.test_type("my draft", window, cx));
    assert!(pane.read_with(cx, |p, cx| p.has_unsaved(cx)));

    // A switch asks first, and the text stays.
    config.update_in(cx, |c, window, cx| {
        c.test_select("settings.json", window, cx)
    });
    draw(cx);
    assert!(config.read_with(cx, |c, _| c.test_pending()));
    assert_eq!(config.read_with(cx, |c, cx| c.test_text(cx)), "my draft");
    // The app also asks before it leaves the settings.
    env.app.update_in(cx, |app, window, cx| {
        app.open_settings(SettingsTarget::Global(env.server), None, window, cx)
    });
    draw(cx);
    assert!(env.app.read_with(cx, |app, _| app.test_has_modal()));
    assert_eq!(
        env.app
            .read_with(cx, |app, cx| app.settings().unwrap().read(cx).target()),
        ws_target(&env)
    );

    // A discard opens the other file.
    config.update_in(cx, |c, window, cx| c.test_discard(window, cx));
    assert!(
        config
            .read_with(cx, |c, cx| c.test_text(cx))
            .contains("\"theme\"")
    );
    assert!(!config.read_with(cx, |c, cx| c.is_dirty(cx)));

    // A bad settings.json fails with the message of the server. The text stays.
    config.update_in(cx, |c, window, cx| c.test_type("{ not json", window, cx));
    config.update_in(cx, |c, window, cx| c.test_save(window, cx));
    wait_for(cx, "400", |cx| {
        config.read_with(cx, |c, _| c.test_error().is_some())
    });
    assert_eq!(
        config
            .read_with(cx, |c, _| c.test_error().map(str::to_owned))
            .as_deref(),
        Some("settings.json is not valid JSON")
    );
    assert_eq!(config.read_with(cx, |c, cx| c.test_text(cx)), "{ not json");
    assert!(config.read_with(cx, |c, cx| c.is_dirty(cx)));
    assert_eq!(
        env.fixture
            .config_file("workspace", "settings.json")
            .as_deref(),
        Some("{\n  \"theme\": \"dark\"\n}\n")
    );

    // Another user changes the file. A reload keeps the text and warns.
    rt.block_on(env.store.put_config_file(
        env.server,
        perry_client_core::ConfigTarget::Workspace(ws_id()),
        "settings.json",
        "{\"other\": 1}",
        perry_client_core::ConfigWrite::Any,
    ))
    .unwrap();
    config.update_in(cx, |c, window, cx| c.test_reload(window, cx));
    wait_for(cx, "warning", |cx| {
        config.read_with(cx, |c, _| c.test_server_changed())
    });
    assert_eq!(config.read_with(cx, |c, cx| c.test_text(cx)), "{ not json");

    // A good save writes the file, and the editor is clean.
    config.update_in(cx, |c, window, cx| {
        c.test_type("{\"fixed\": true}", window, cx)
    });
    config.update_in(cx, |c, window, cx| c.test_save(window, cx));
    wait_for(cx, "saved", |cx| {
        config.read_with(cx, |c, cx| !c.test_busy() && !c.is_dirty(cx))
    });
    assert_eq!(
        env.fixture
            .config_file("workspace", "settings.json")
            .as_deref(),
        Some("{\"fixed\": true}")
    );
    assert!(matches!(
        pane.read_with(cx, |p, _| p.test_flash()),
        Some(Flash::Info(_))
    ));
    env.store.shutdown();
}

#[gpui::test]
async fn a_new_file_and_a_pending_runner_sync(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_sync_pending(true));
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Config, cx);
    let config = pane.read_with(cx, |p, _| p.test_config()).unwrap();
    wait_for(cx, "files", |cx| {
        config.read_with(cx, |c, _| !c.test_files().is_empty())
    });
    config.update_in(cx, |c, window, cx| {
        c.test_new_file("prompts/fix.md", window, cx)
    });
    config.update_in(cx, |c, window, cx| c.test_type("Fix it.", window, cx));
    config.update_in(cx, |c, window, cx| c.test_save(window, cx));
    wait_for(cx, "saved", |cx| {
        config.read_with(cx, |c, _| {
            c.test_files().contains(&"prompts/fix.md".to_owned())
        })
    });
    assert_eq!(
        env.fixture
            .config_file("workspace", "prompts/fix.md")
            .as_deref(),
        Some("Fix it.")
    );
    // The runner sync is pending. The user sees it.
    match pane.read_with(cx, |p, _| p.test_flash()) {
        Some(Flash::Warn(text)) => assert!(text.contains("pending"), "{text}"),
        other => panic!("{other:?}"),
    }
    // A bad path fails in the view, with no request.
    config.update_in(cx, |c, window, cx| c.test_new_file("../x", window, cx));
    config.update_in(cx, |c, window, cx| c.test_type("x", window, cx));
    config.update_in(cx, |c, window, cx| c.test_save(window, cx));
    assert!(config.read_with(cx, |c, _| c.test_error().is_some() && !c.test_busy()));
    env.store.shutdown();
}

#[gpui::test]
async fn secrets_clear_the_value_and_show_names_only(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Secrets, cx);
    let secrets = pane.read_with(cx, |p, _| p.test_secrets()).unwrap();
    wait_for(cx, "secrets", |cx| {
        secrets.read_with(cx, |s, _| !s.test_names().is_empty())
    });

    secrets.update_in(cx, |s, window, cx| {
        s.test_fill("anthropic", "sk-ant-secret", window, cx)
    });
    secrets.update_in(cx, |s, window, cx| s.test_save(window, cx));
    // The input is empty at once, before the server answers.
    assert_eq!(secrets.read_with(cx, |s, cx| s.test_value_text(cx)), "");
    wait_for(cx, "saved", |cx| {
        secrets.read_with(cx, |s, _| {
            s.test_names().contains(&"provider.anthropic".to_owned())
        })
    });
    assert!(
        env.fixture
            .secret_equals("provider.anthropic", "sk-ant-secret")
    );
    assert_eq!(secrets.read_with(cx, |s, cx| s.test_value_text(cx)), "");

    // The value is stored as typed, with the spaces at both ends.
    secrets.update_in(cx, |s, window, cx| {
        s.test_fill("padded", "  v a l  ", window, cx)
    });
    secrets.update_in(cx, |s, window, cx| s.test_save(window, cx));
    wait_for(cx, "padded", |cx| {
        secrets.read_with(cx, |s, _| {
            s.test_names().contains(&"provider.padded".to_owned())
        })
    });
    assert!(env.fixture.secret_equals("provider.padded", "  v a l  "));

    // A reserved name fails in the view.
    secrets.update_in(cx, |s, window, cx| s.test_fill("perry.x", "v", window, cx));
    secrets.update_in(cx, |s, window, cx| s.test_save(window, cx));
    assert!(secrets.read_with(cx, |s, _| s.test_error().is_some()));
    assert!(
        !env.fixture
            .secret_names()
            .contains(&"provider.perry.x".to_owned())
    );

    // A delete removes the name.
    secrets.update_in(cx, |s, window, cx| {
        s.test_delete("provider.anthropic", window, cx)
    });
    wait_for(cx, "deleted", |cx| {
        secrets.read_with(cx, |s, _| {
            !s.test_names().contains(&"provider.anthropic".to_owned())
        })
    });
    assert!(
        !env.fixture
            .secret_names()
            .contains(&"provider.anthropic".to_owned())
    );
    env.store.shutdown();
}

#[gpui::test]
async fn schedules_run_now_a_conflict_and_a_form_error(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Schedules, cx);
    let schedules = pane.read_with(cx, |p, _| p.test_schedules()).unwrap();
    wait_for(cx, "schedules", |cx| {
        schedules.read_with(cx, |s, _| !s.test_names().is_empty())
    });
    schedules.update_in(cx, |s, window, cx| s.test_select_first(window, cx));
    wait_for(cx, "runs", |cx| {
        schedules.read_with(cx, |s, _| s.test_runs().len() == 3)
    });

    schedules.update_in(cx, |s, window, cx| s.test_run_now(window, cx));
    wait_for(cx, "the new run", |cx| {
        schedules.read_with(cx, |s, _| {
            s.test_runs().first().map(String::as_str) == Some("open")
        })
    });
    // The run event can come before the answer of the request. Wait for the answer.
    wait_for(cx, "the answer", |cx| {
        schedules.read_with(cx, |s, _| !s.test_busy())
    });
    // The first run is still open, so the second request gets 409.
    schedules.update_in(cx, |s, window, cx| s.test_run_now(window, cx));
    wait_for(cx, "409", |cx| {
        schedules.read_with(cx, |s, _| s.test_error().is_some())
    });
    let message = schedules.read_with(cx, |s, _| s.test_error().unwrap().to_owned());
    assert!(message.contains("still open"), "{message}");

    // A form without a project fails in the view. The form stays open.
    schedules.update_in(cx, |s, window, cx| s.test_create("Weekly", window, cx));
    draw(cx);
    assert!(schedules.read_with(cx, |s, _| s.test_form_open()));
    assert!(
        schedules
            .read_with(cx, |s, _| s.test_error().unwrap().to_owned())
            .contains("project")
    );
    env.store.shutdown();
}

#[gpui::test]
async fn projects_and_members_show_server_errors(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Members, cx);

    let members = pane.read_with(cx, |p, _| p.test_members()).unwrap();
    wait_for(cx, "members", |cx| {
        members.read_with(cx, |m, _| m.test_members().len() == 3)
    });
    members.update_in(cx, |m, window, cx| {
        m.test_add("0190b000-0000-7000-8000-000000000999", window, cx)
    });
    wait_for(cx, "404", |cx| {
        members.read_with(cx, |m, _| m.test_error().is_some())
    });
    assert_eq!(
        members.read_with(cx, |m, _| m.test_error().unwrap().to_owned()),
        "The server answered 404: user not found"
    );
    members.update_in(cx, |m, window, cx| {
        m.test_add("0190b000-0000-7000-8000-000000000903", window, cx)
    });
    wait_for(cx, "added", |cx| {
        members.read_with(cx, |m, _| m.test_members().len() == 4)
    });
    assert!(members.read_with(cx, |m, _| {
        m.test_members()
            .contains(&("Vera".to_owned(), Role::Editor))
    }));

    show(&pane, Section::Projects, cx);
    let projects = pane.read_with(cx, |p, _| p.test_projects()).unwrap();
    projects.update_in(cx, |p, window, cx| {
        p.test_add("https://h/o/unreachable.git", "", window, cx)
    });
    wait_for(cx, "clone error", |cx| {
        projects.read_with(cx, |p, _| p.test_error().is_some())
    });
    assert!(
        projects
            .read_with(cx, |p, _| p.test_error().unwrap().to_owned())
            .contains("git clone failed")
    );
    // A duplicate slug is a conflict.
    projects.update_in(cx, |p, window, cx| p.test_add("", "app", window, cx));
    wait_for(cx, "409", |cx| {
        projects.read_with(cx, |p, _| {
            p.test_error().is_some_and(|e| e.starts_with("Conflict"))
        })
    });
    // A new project shows in the project list of the store.
    projects.update_in(cx, |p, window, cx| p.test_add("", "tools", window, cx));
    let (store, server) = (env.store.clone(), env.server);
    wait_for(cx, "project", move |_| store.projects(server).len() == 3);
    env.store.shutdown();
}

#[gpui::test]
async fn the_router_moves_between_views_and_guards_unsaved_text(cx: &mut TestAppContext) {
    use crate::views::router::MainView;
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let main_view = |cx: &mut VisualTestContext| env.app.read_with(cx, |app, cx| app.main_view(cx));
    assert_eq!(main_view(cx), None);
    // The store has the workspace, but the model may not have read the snapshot yet. A section
    // of the workspace is only allowed after that.
    draw(cx);

    // Settings with a section.
    env.app.update_in(cx, |app, window, cx| {
        app.open_settings(ws_target(&env), Some(Section::Projects), window, cx)
    });
    draw(cx);
    assert_eq!(
        main_view(cx),
        Some(MainView::Settings {
            target: ws_target(&env),
            section: Some(Section::Projects)
        })
    );

    // The same target with another section only changes the page.
    env.app.update_in(cx, |app, window, cx| {
        app.open_settings(ws_target(&env), Some(Section::Members), window, cx)
    });
    draw(cx);
    assert_eq!(
        env.app
            .read_with(cx, |app, cx| app.settings().unwrap().read(cx).section()),
        Section::Members
    );

    // A draft replaces the settings.
    env.app
        .update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
    draw(cx);
    assert_eq!(main_view(cx), Some(MainView::Draft(None)));
    assert!(env.app.read_with(cx, |app, _| app.settings().is_none()));

    // Unsaved text in the config editor blocks a move to a draft until the user confirms.
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Config, cx);
    let config = pane.read_with(cx, |p, _| p.test_config()).unwrap();
    wait_for(cx, "files", |cx| {
        config.read_with(cx, |c, _| !c.test_files().is_empty())
    });
    config.update_in(cx, |c, window, cx| c.test_select("AGENTS.md", window, cx));
    config.update_in(cx, |c, window, cx| c.test_type("my draft", window, cx));
    env.app
        .update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
    draw(cx);
    assert!(env.app.read_with(cx, |app, _| app.test_has_modal()));
    assert!(matches!(main_view(cx), Some(MainView::Settings { .. })));

    // A session move is guarded too (the new-session dialog uses `open_session`).
    let other = perry_client_core::SessionKey::new(
        env.server,
        crate::model::testutil::id(77).parse().unwrap(),
    );
    env.app
        .update_in(cx, |app, window, cx| app.open_session(other, window, cx));
    draw(cx);
    assert_eq!(
        env.app.read_with(cx, |app, _| app.test_pending_nav()),
        Some(MainView::Session(other))
    );
    assert!(matches!(main_view(cx), Some(MainView::Settings { .. })));

    // The server goes away while the dialog is open: the waiting move is dropped.
    rt.block_on(env.store.remove_server(env.server)).unwrap();
    env.app
        .read_with(cx, |app, _| app.test_model())
        .update(cx, |m, cx| m.refresh(cx));
    draw(cx);
    assert_eq!(env.app.read_with(cx, |app, _| app.test_pending_nav()), None);
    env.store.shutdown();
}

fn titles(pane: &Entity<SettingsPane>, cx: &mut VisualTestContext) -> Vec<(String, Vec<Section>)> {
    pane.read_with(cx, |p, cx| p.nav_groups(cx))
        .into_iter()
        .map(|g| (g.title, g.items))
        .collect()
}

#[gpui::test]
async fn the_navigation_has_groups_and_the_instance_group_is_for_admins(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(false))
    });
    let groups = titles(&pane, cx);
    assert_eq!(
        groups.len(),
        3,
        "no instance group for a user who is not an admin"
    );
    // The order is: the workspace, the account, then the app.
    assert_eq!(
        groups[1],
        ("Account · T".into(), vec![Section::AccountSshKeys])
    );
    assert_eq!(
        groups[2],
        ("App".into(), vec![Section::AppGeneral, Section::Servers])
    );
    assert_eq!(groups[0].0, "T workspace");
    assert_eq!(
        groups[0].1,
        [
            Section::WorkspaceGeneral,
            Section::Members,
            Section::LinkedWorkspaces,
            Section::Projects,
            Section::Schedules,
            Section::PiSettings,
            Section::ModelProviders,
            Section::Extensions,
            Section::Config,
            Section::Environment,
            Section::Secrets,
            Section::SshKeys,
            Section::Dotfiles
        ]
    );
    // The default page of a workspace is its General page, and the global page is closed.
    assert_eq!(
        pane.read_with(cx, |p, _| p.section()),
        Section::WorkspaceGeneral
    );
    show(&pane, Section::GlobalConfig, cx);
    assert_eq!(
        pane.read_with(cx, |p, _| p.section()),
        Section::WorkspaceGeneral
    );
    assert!(pane.read_with(cx, |p, _| p.test_global()).is_none());
    // Navigation moves between the groups.
    show(&pane, Section::Servers, cx);
    assert_eq!(pane.read_with(cx, |p, _| p.section()), Section::Servers);
    assert!(pane.read_with(cx, |p, _| p.test_servers()).is_some());
    env.store.shutdown();
}

#[gpui::test]
async fn an_editor_has_no_secrets_page(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_role(Some("editor")));
    let pane = open(&env, ws_target(&env), cx);
    let groups = titles(&pane, cx);
    assert!(!groups[0].1.contains(&Section::Secrets));
    env.store.shutdown();
}

#[gpui::test]
async fn an_admin_has_the_instance_group(cx: &mut TestAppContext) {
    let rt = runtime();
    {
        let (env, cx) = start(rt, cx, |f| {
            f.set_role(None);
            f.set_admin(true);
        });
        let pane = open(&env, ws_target(&env), cx);
        wait_for(cx, "instance group", |cx| {
            titles(&pane, cx).iter().any(|(t, _)| t == "Instance · T")
        });
        // The order is: the workspace, the instance, the account, the app.
        let names: Vec<String> = titles(&pane, cx).into_iter().map(|g| g.0).collect();
        assert_eq!(names, ["T workspace", "Instance · T", "Account · T", "App"]);
        show(&pane, Section::GlobalConfig, cx);
        assert_eq!(
            pane.read_with(cx, |p, _| p.section()),
            Section::GlobalConfig
        );
        assert!(pane.read_with(cx, |p, _| p.test_global()).is_some());
        env.store.shutdown();
    }
}

#[gpui::test]
async fn a_user_who_is_not_an_admin_cannot_recreate_the_runner(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(false))
    });
    // There is no button, and a call does nothing.
    pane.update_in(cx, |p, window, cx| {
        p.test_recreate(window, cx);
        p.test_recreate(window, cx);
    });
    draw(cx);
    assert_eq!(env.fixture.recreate_count(), 0);
    env.store.shutdown();
}

#[gpui::test]
async fn an_admin_recreates_the_runner_after_a_confirm(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(true))
    });
    // The first press asks. The second one does it.
    pane.update_in(cx, |p, window, cx| p.test_recreate(window, cx));
    draw(cx);
    assert_eq!(env.fixture.recreate_count(), 0);
    pane.update_in(cx, |p, window, cx| p.test_recreate(window, cx));
    wait_for(cx, "recreate", |_| env.fixture.recreate_count() == 1);
    wait_for(cx, "flash", |cx| {
        pane.read_with(cx, |p, _| {
            p.test_flash() == Some(Flash::Info("The workspace container is recreated.".into()))
        })
    });
    env.store.shutdown();
}

#[gpui::test]
async fn an_admin_sets_and_clears_the_image_and_the_limits(cx: &mut TestAppContext) {
    use crate::model::settings::OverrideField;
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(true))
    });
    let ws = |env: &Env| env.store.workspaces(env.server)[0].clone();
    pane.update_in(cx, |p, window, cx| {
        p.test_set_override(OverrideField::Cpus, "3.5", window, cx)
    });
    wait_for(cx, "cpus", |_| {
        ws(&env).cpus_override.as_deref() == Some("3.5")
    });
    pane.update_in(cx, |p, window, cx| {
        p.test_set_override(OverrideField::Memory, "12g", window, cx)
    });
    wait_for(cx, "memory", |_| {
        ws(&env).memory_override.as_deref() == Some("12g")
    });
    pane.update_in(cx, |p, window, cx| {
        p.test_set_override(OverrideField::Image, "perry-workspace-dev:dev", window, cx)
    });
    wait_for(cx, "image", |_| {
        ws(&env).image_override.as_deref() == Some("perry-workspace-dev:dev")
    });
    // The note says when the change applies.
    wait_for(cx, "flash", |cx| {
        pane.read_with(
            cx,
            |p, _| matches!(p.test_flash(), Some(Flash::Info(t)) if t.contains("created again")),
        )
    });
    // An empty text clears one field and keeps the others.
    pane.update_in(cx, |p, window, cx| {
        p.test_set_override(OverrideField::Cpus, "", window, cx)
    });
    wait_for(cx, "cleared", |_| ws(&env).cpus_override.is_none());
    assert_eq!(ws(&env).memory_override.as_deref(), Some("12g"));
    // A bad value does not reach the server.
    pane.update_in(cx, |p, window, cx| {
        p.test_set_override(OverrideField::Memory, "lots", window, cx)
    });
    draw(cx);
    assert_eq!(ws(&env).memory_override.as_deref(), Some("12g"));
    assert!(pane.read_with(cx, |p, _| matches!(p.test_flash(), Some(Flash::Error(_)))));
    env.store.shutdown();
}

#[gpui::test]
async fn a_user_who_is_not_an_admin_cannot_change_the_limits(cx: &mut TestAppContext) {
    use crate::model::settings::OverrideField;
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(false))
    });
    pane.update_in(cx, |p, window, cx| {
        p.test_set_override(OverrideField::Cpus, "2", window, cx)
    });
    draw(cx);
    assert!(env.store.workspaces(env.server)[0].cpus_override.is_none());
    env.store.shutdown();
}

#[gpui::test]
async fn the_servers_page_adds_renames_signs_out_and_removes(cx: &mut TestAppContext) {
    use super::common::SectionEvent;
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Servers, cx);
    let servers = pane.read_with(cx, |p, _| p.test_servers()).unwrap();
    let name = |env: &Env| env.store.servers()[0].config.name.clone();

    // "Add server" asks the shell for the dialog.
    servers.update(cx, |_, cx| cx.emit(SectionEvent::AddServer));
    draw(cx);
    assert!(env.app.read_with(cx, |app, _| app.test_has_modal()));
    env.app
        .update_in(cx, |app, window, cx| app.test_close_modal(window, cx));
    draw(cx);

    // Rename.
    servers.update_in(cx, |s, window, cx| {
        s.test_rename(env.server, "Home", window, cx)
    });
    wait_for(cx, "rename", |_| name(&env) == "Home");

    // Sign out forgets the token. Sign in runs the host.
    servers.update(cx, |s, cx| s.test_sign_out(env.server, cx));
    wait_for(cx, "signed out", |_| {
        env.store.connection_status(env.server)
            == Some(perry_client_core::ConnectionStatus::AuthRequired)
    });
    servers.update(cx, |s, cx| s.test_sign_in(env.server, cx));
    wait_for(cx, "signed in", |cx| {
        pane.read_with(cx, |p, _| {
            p.test_flash() == Some(Flash::Info("Signed in.".into()))
        })
    });

    // "Global config" of the server of the pane keeps the workspace group.
    servers.update(cx, |_, cx| {
        cx.emit(SectionEvent::OpenSettings(
            SettingsTarget::Global(env.server),
            Some(Section::GlobalConfig),
        ))
    });
    draw(cx);
    assert_eq!(
        env.app
            .read_with(cx, |app, cx| app.settings().unwrap().read(cx).target()),
        ws_target(&env)
    );
    // Back to the servers page of the new pane.
    let pane = env
        .app
        .read_with(cx, |app, _| app.settings().cloned())
        .unwrap();
    show(&pane, Section::Servers, cx);
    let servers = pane.read_with(cx, |p, _| p.test_servers()).unwrap();

    // Remove asks first. The second press removes. The pane falls back to the app settings.
    servers.update(cx, |s, cx| s.test_remove(env.server, cx));
    assert_eq!(
        servers.read_with(cx, |s, _| s.test_confirming()),
        Some(env.server)
    );
    assert_eq!(env.store.servers().len(), 1);
    servers.update(cx, |s, cx| s.test_remove(env.server, cx));
    wait_for(cx, "removed", |_| env.store.servers().is_empty());
    wait_for(cx, "app target", |cx| {
        pane.read_with(cx, |p, _| p.target() == SettingsTarget::App)
    });
    assert_eq!(pane.read_with(cx, |p, _| p.section()), Section::Servers);
    env.store.shutdown();
}

#[gpui::test]
async fn the_settings_open_without_a_server_and_choose_the_theme(cx: &mut TestAppContext) {
    use crate::views::router::MainView;
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    rt.block_on(env.store.remove_server(env.server)).unwrap();
    env.app
        .read_with(cx, |app, _| app.test_model())
        .update(cx, |m, cx| m.refresh(cx));
    draw(cx);
    env.app
        .update_in(cx, |app, window, cx| app.open_default_settings(window, cx));
    draw(cx);
    assert_eq!(
        env.app.read_with(cx, |app, cx| app.main_view(cx)),
        Some(MainView::Settings {
            target: SettingsTarget::App,
            section: Some(Section::AppGeneral)
        })
    );
    let pane = env
        .app
        .read_with(cx, |app, _| app.settings().cloned())
        .unwrap();
    // The app group has no server, so there are no other groups and no request for `/me`.
    assert_eq!(titles(&pane, cx).len(), 1);
    assert_eq!(pane.read_with(cx, |p, _| p.test_admin()), None);
    // The theme choice is in App > General.
    cx.update(|window, cx| {
        crate::views::set_theme_choice(crate::theme::ThemeChoice::Dark, window, cx)
    });
    assert_eq!(
        cx.update(|_, cx| crate::theme::choice(cx)),
        crate::theme::ThemeChoice::Dark
    );
    show(&pane, Section::Servers, cx);
    assert!(pane.read_with(cx, |p, _| p.test_servers()).is_some());
    env.store.shutdown();
}

#[gpui::test]
async fn escape_goes_back_and_keeps_unsaved_text(cx: &mut TestAppContext) {
    use crate::views::router::MainView;
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    cx.update(|_, cx| crate::views::bind_keys(cx));
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(800.)));
    let main_view = |cx: &mut VisualTestContext| env.app.read_with(cx, |app, cx| app.main_view(cx));
    let session = perry_client_core::SessionKey::new(
        env.server,
        FixtureServer::session_id(10).parse().unwrap(),
    );
    env.app
        .update_in(cx, |app, window, cx| app.open_session(session, window, cx));
    draw(cx);
    let pane = open(&env, ws_target(&env), cx);
    // Escape with clean text goes back to the session.
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(main_view(cx), Some(MainView::Session(session)));

    // Escape with unsaved text asks first and keeps the settings open.
    let pane2 = open(&env, ws_target(&env), cx);
    let _ = pane;
    show(&pane2, Section::Config, cx);
    let config = pane2.read_with(cx, |p, _| p.test_config()).unwrap();
    wait_for(cx, "files", |cx| {
        config.read_with(cx, |c, _| !c.test_files().is_empty())
    });
    config.update_in(cx, |c, window, cx| c.test_select("AGENTS.md", window, cx));
    config.update_in(cx, |c, window, cx| c.test_type("keep me", window, cx));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(env.app.read_with(cx, |app, _| app.test_has_modal()));
    assert!(matches!(main_view(cx), Some(MainView::Settings { .. })));
    assert_eq!(config.read_with(cx, |c, cx| c.test_text(cx)), "keep me");
    env.store.shutdown();
}

#[gpui::test]
async fn a_narrow_window_shows_the_list_and_then_one_page(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    cx.simulate_resize(gpui::size(gpui::px(600.), gpui::px(800.)));
    let pane = open(&env, ws_target(&env), cx);
    // The navigation is the first page.
    assert!(pane.read_with(cx, |p, _| p.test_show_list()));
    // A section is the second page. "Back" returns to the list.
    show(&pane, Section::Members, cx);
    assert!(!pane.read_with(cx, |p, _| p.test_show_list()));
    pane.update_in(cx, |p, window, cx| p.back_to_list(window, cx));
    draw(cx);
    assert!(pane.read_with(cx, |p, _| p.test_show_list()));
    // An open call with a section starts on that page.
    env.app.update_in(cx, |app, window, cx| {
        app.open_settings(ws_target(&env), Some(Section::Projects), window, cx)
    });
    draw(cx);
    assert!(!pane.read_with(cx, |p, _| p.test_show_list()));
    env.store.shutdown();
}

#[gpui::test]
async fn rows_have_one_column_below_512_px(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let stack = |cx: &mut VisualTestContext, width: f32| {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.)));
        cx.update(|window, _| super::common::rows_stack(window))
    };
    // The navigation takes 240 px and the column has 16 px of padding on each side.
    assert!(!stack(cx, 1280.));
    assert!(!stack(cx, 800.));
    assert!(stack(cx, 760.));
    // The narrow layout has no navigation next to the page.
    assert!(!stack(cx, 650.));
    assert!(stack(cx, 500.));
    env.store.shutdown();
}

#[gpui::test]
async fn the_admin_state_is_asked_again_after_a_reconnect(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(false))
    });
    // The user signs in again as an admin: the pane learns it at the next connection.
    env.fixture.set_admin(true);
    env.store.reconnect(env.server);
    wait_for(cx, "admin", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(true))
    });
    env.store.shutdown();
}

#[test]
fn the_runner_row_says_when_the_image_is_out_of_date() {
    let mut ws = crate::model::testutil::workspace(1, "w");
    assert_eq!(super::image_outdated_text(&ws), None);
    ws.runner_image_outdated = Some(false);
    assert_eq!(super::image_outdated_text(&ws), None);
    ws.runner_image_outdated = Some(true);
    assert_eq!(
        super::image_outdated_text(&ws),
        Some("Container image is out of date")
    );
}

// ---- WI-049: lookup, mask, conflicts and live runs ----

#[gpui::test]
async fn add_member_through_the_lookup(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Members, cx);
    let members = pane.read_with(cx, |p, _| p.test_members()).unwrap();
    wait_for(cx, "members", |cx| {
        members.read_with(cx, |m, _| m.test_members().len() == 3)
    });

    // One letter is too short for a lookup. A name finds users that are not members.
    members.update_in(cx, |m, window, cx| m.test_type("v", window, cx));
    draw(cx);
    assert!(members.read_with(cx, |m, _| m.test_results().is_empty()));
    members.update_in(cx, |m, window, cx| m.test_type("vera", window, cx));
    wait_for(cx, "the lookup", |cx| {
        members.read_with(cx, |m, _| m.test_results().len() == 2)
    });
    // A member is not an answer (Olive is a member).
    members.update_in(cx, |m, window, cx| m.test_type("olive", window, cx));
    wait_for(cx, "an empty answer", |cx| {
        members.read_with(cx, |m, _| m.test_results().is_empty())
    });
    // Choose the second user and add it.
    members.update_in(cx, |m, window, cx| m.test_type("vera", window, cx));
    wait_for(cx, "the lookup", |cx| {
        members.read_with(cx, |m, _| m.test_results() == ["Vera", "Vera Stone"])
    });
    members.update_in(cx, |m, window, cx| m.test_choose(1, window, cx));
    draw(cx);
    // The choice keeps the results: the text change of the choice is not a new lookup.
    assert_eq!(
        members.read_with(cx, |m, _| m.test_results().len()),
        2,
        "a choice does not start a new lookup"
    );
    members.update_in(cx, |m, window, cx| m.test_add_selected(window, cx));
    wait_for(cx, "four members", |cx| {
        members.read_with(cx, |m, _| m.test_members().len() == 4)
    });
    assert!(
        members
            .read_with(cx, |m, _| m.test_members())
            .iter()
            .any(|(name, role)| name == "Vera Stone" && *role == Role::Editor)
    );
    // A text that is no user ID and no choice gives a hint and no request.
    members.update_in(cx, |m, window, cx| m.test_type("nobody", window, cx));
    members.update_in(cx, |m, window, cx| m.test_add_selected(window, cx));
    draw(cx);
    assert!(
        members
            .read_with(cx, |m, _| m.test_error().map(str::to_owned))
            .unwrap()
            .contains("Choose a user")
    );
    env.store.shutdown();
}

#[gpui::test]
async fn the_secret_value_is_masked_and_cleared_when_the_user_leaves(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Secrets, cx);
    let secrets = pane.read_with(cx, |p, _| p.test_secrets()).unwrap();
    wait_for(cx, "secrets", |cx| {
        secrets.read_with(cx, |s, _| !s.test_names().is_empty())
    });
    // Masked by default. The eye button shows the text and hides it again.
    assert!(secrets.read_with(cx, |s, cx| s.test_masked(cx)));
    secrets.update_in(cx, |s, window, cx| {
        s.test_fill("openai", "sk-secret", window, cx)
    });
    assert_eq!(
        secrets.read_with(cx, |s, cx| s.test_value_text(cx)),
        "sk-secret"
    );
    secrets.update(cx, |s, cx| s.test_toggle(cx));
    assert!(!secrets.read_with(cx, |s, cx| s.test_masked(cx)));
    secrets.update(cx, |s, cx| s.test_toggle(cx));
    assert!(secrets.read_with(cx, |s, cx| s.test_masked(cx)));
    draw(cx);

    // The value is gone after the user goes to another section, and the input is masked.
    secrets.update(cx, |s, cx| s.test_toggle(cx));
    show(&pane, Section::Members, cx);
    draw(cx);
    assert_eq!(secrets.read_with(cx, |s, cx| s.test_value_text(cx)), "");
    assert!(secrets.read_with(cx, |s, cx| s.test_masked(cx)));
    env.store.shutdown();
}

#[gpui::test]
async fn a_config_save_after_a_change_by_someone_else_shows_the_conflict(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Config, cx);
    let config = pane.read_with(cx, |p, _| p.test_config()).unwrap();
    wait_for(cx, "files", |cx| {
        config.read_with(cx, |c, _| !c.test_files().is_empty())
    });
    config.update_in(cx, |c, window, cx| c.test_select("AGENTS.md", window, cx));
    config.update_in(cx, |c, window, cx| c.test_type("my text", window, cx));

    // Someone else saves the file first. The save of this user gets a 412, and the text stays.
    env.fixture
        .change_config_file("workspace", "AGENTS.md", "their text");
    config.update_in(cx, |c, window, cx| c.test_save(window, cx));
    wait_for(cx, "the conflict", |cx| {
        config.read_with(cx, |c, _| c.test_conflict())
    });
    assert_eq!(config.read_with(cx, |c, cx| c.test_text(cx)), "my text");
    assert_eq!(
        env.fixture.config_file("workspace", "AGENTS.md").as_deref(),
        Some("their text")
    );
    assert!(config.read_with(cx, |c, _| c.test_error().is_none()));
    draw(cx);

    // Reload keeps the text, shows the new version, and the next save replaces it.
    config.update_in(cx, |c, window, cx| c.test_reload(window, cx));
    wait_for(cx, "the reload", |cx| {
        config.read_with(cx, |c, _| !c.test_conflict() && c.test_server_changed())
    });
    assert_eq!(config.read_with(cx, |c, cx| c.test_text(cx)), "my text");
    config.update_in(cx, |c, window, cx| c.test_save(window, cx));
    wait_for(cx, "the save", |cx| {
        config.read_with(cx, |c, cx| !c.test_busy() && !c.is_dirty(cx))
    });
    assert_eq!(
        env.fixture.config_file("workspace", "AGENTS.md").as_deref(),
        Some("my text")
    );

    // A new file that someone else created in the meantime gives the conflict as well.
    config.update_in(cx, |c, window, cx| c.test_new_file("NEW.md", window, cx));
    config.update_in(cx, |c, window, cx| c.test_type("mine", window, cx));
    env.fixture
        .change_config_file("workspace", "NEW.md", "theirs");
    config.update_in(cx, |c, window, cx| c.test_save(window, cx));
    wait_for(cx, "the create conflict", |cx| {
        config.read_with(cx, |c, _| c.test_conflict())
    });
    assert_eq!(
        env.fixture.config_file("workspace", "NEW.md").as_deref(),
        Some("theirs")
    );
    // Reload turns the editor into the editor of the existing file. The text stays, and the
    // next save replaces the file.
    config.update_in(cx, |c, window, cx| c.test_reload(window, cx));
    wait_for(cx, "the adopted file", |cx| {
        config.read_with(cx, |c, _| !c.test_conflict() && c.test_server_changed())
    });
    assert_eq!(config.read_with(cx, |c, cx| c.test_text(cx)), "mine");
    config.update_in(cx, |c, window, cx| c.test_save(window, cx));
    wait_for(cx, "the second save", |cx| {
        config.read_with(cx, |c, cx| !c.test_busy() && !c.is_dirty(cx))
    });
    assert_eq!(
        env.fixture.config_file("workspace", "NEW.md").as_deref(),
        Some("mine")
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_schedule_save_after_a_change_by_someone_else_keeps_the_form(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Schedules, cx);
    let schedules = pane.read_with(cx, |p, _| p.test_schedules()).unwrap();
    wait_for(cx, "schedules", |cx| {
        schedules.read_with(cx, |s, _| !s.test_names().is_empty())
    });
    schedules.update_in(cx, |s, window, cx| s.test_select_first(window, cx));
    schedules.update_in(cx, |s, window, cx| s.test_edit_name("My name", window, cx));

    env.fixture.change_schedule(1, "Their name");
    schedules.update_in(cx, |s, window, cx| s.test_submit(window, cx));
    wait_for(cx, "the conflict", |cx| {
        schedules.read_with(cx, |s, _| s.test_conflict())
    });
    // The form stays open with the text of the user.
    assert!(schedules.read_with(cx, |s, _| s.test_form_open()));
    assert_eq!(
        schedules.read_with(cx, |s, cx| s.test_form_name(cx)),
        "My name"
    );
    draw(cx);

    // Reload shows the new version in the form. The next save works.
    schedules.update_in(cx, |s, window, cx| s.test_reload_conflict(window, cx));
    wait_for(cx, "the new version", |cx| {
        schedules.read_with(cx, |s, cx| s.test_form_name(cx) == "Their name")
    });
    assert!(!schedules.read_with(cx, |s, _| s.test_conflict()));
    schedules.update_in(cx, |s, window, cx| s.test_edit_name("Final", window, cx));
    schedules.update_in(cx, |s, window, cx| s.test_submit(window, cx));
    wait_for(cx, "the save", |cx| {
        schedules.read_with(cx, |s, _| !s.test_form_open() && !s.test_busy())
    });
    wait_for(cx, "the new name", |cx| {
        schedules.read_with(cx, |s, _| s.test_names() == ["Final"])
    });
    env.store.shutdown();
}

#[gpui::test]
async fn a_run_event_shows_a_new_run_and_its_end_at_once(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Schedules, cx);
    let schedules = pane.read_with(cx, |p, _| p.test_schedules()).unwrap();
    wait_for(cx, "schedules", |cx| {
        schedules.read_with(cx, |s, _| !s.test_names().is_empty())
    });
    schedules.update_in(cx, |s, window, cx| s.test_select_first(window, cx));
    wait_for(cx, "runs", |cx| {
        schedules.read_with(cx, |s, _| s.test_runs().len() == 3)
    });
    // The server starts a run (a schedule fired). The view shows it with no reload.
    env.fixture.push_run(1, 5, None);
    wait_for(cx, "the live run", |cx| {
        schedules.read_with(cx, |s, _| {
            s.test_runs().len() == 4 && s.test_runs()[0] == "open"
        })
    });
    // The same run ends: the row changes, and there is no second row.
    env.fixture.push_run(1, 5, Some("success"));
    wait_for(cx, "the run end", |cx| {
        schedules.read_with(cx, |s, _| {
            s.test_runs().len() == 4 && s.test_runs()[0] == "success"
        })
    });
    // An event of a schedule that is not shown does not add a row here.
    env.fixture.push_run(2, 6, None);
    draw(cx);
    assert_eq!(schedules.read_with(cx, |s, _| s.test_runs().len()), 4);
    env.store.shutdown();
}

#[gpui::test]
async fn the_rebuilt_sections_draw_in_a_wide_and_a_narrow_window(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    for section in [
        Section::Members,
        Section::Projects,
        Section::Schedules,
        Section::Config,
        Section::Secrets,
    ] {
        show(&pane, section, cx);
        for width in [1280., 400.] {
            cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.)));
            draw(cx);
        }
    }
    env.store.shutdown();
}

// ---- WI-056: navigation, switcher and workspaces ----

use crate::model::mailbox::{WorkspaceKey, switcher_tree};
use crate::views::dialogs::NewWorkspaceDialog;
use crate::views::workspace_switcher::SwitcherAction;
use perry_protocol::rest::CreateWorkspaceRequest;

/// Make a second workspace on the fixture through the store, and wait until the store has it.
fn second_workspace(rt: &tokio::runtime::Runtime, env: &Env, name: &str) -> WorkspaceId {
    let slug = name.to_lowercase();
    let made = rt
        .block_on(env.store.create_workspace(
            env.server,
            CreateWorkspaceRequest {
                slug,
                name: name.to_owned(),
                runner_image: None,
                owner_id: None,
            },
        ))
        .unwrap();
    made.id
}

fn group_titles(pane: &Entity<SettingsPane>, cx: &mut VisualTestContext) -> Vec<String> {
    titles(pane, cx).into_iter().map(|g| g.0).collect()
}

fn current_settings(env: &Env, cx: &mut VisualTestContext) -> Entity<SettingsPane> {
    env.app
        .read_with(cx, |app, _| app.settings().cloned())
        .expect("a settings pane")
}

#[gpui::test]
async fn manage_servers_keeps_the_workspace_and_instance_groups(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    // From the sidebar, with no settings open.
    env.app
        .update_in(cx, |app, window, cx| app.open_manage_servers(window, cx));
    draw(cx);
    let pane = current_settings(&env, cx);
    assert_eq!(pane.read_with(cx, |p, _| p.target()), ws_target(&env));
    assert_eq!(pane.read_with(cx, |p, _| p.section()), Section::Servers);
    wait_for(cx, "instance group", |cx| {
        group_titles(&pane, cx).contains(&"Instance · T".to_owned())
    });
    assert_eq!(
        group_titles(&pane, cx),
        ["T workspace", "Instance · T", "Account · T", "App"]
    );
    // From the settings that are open: the same pane stays, and the section moves.
    show(&pane, Section::Members, cx);
    env.app
        .update_in(cx, |app, window, cx| app.open_manage_servers(window, cx));
    draw(cx);
    let same = current_settings(&env, cx);
    assert_eq!(same.entity_id(), pane.entity_id());
    assert_eq!(pane.read_with(cx, |p, _| p.section()), Section::Servers);
    // The switcher of the settings has the same entry.
    pane.update_in(cx, |p, window, cx| {
        p.test_switcher_action(SwitcherAction::ManageServers, window, cx)
    });
    assert_eq!(pane.read_with(cx, |p, _| p.section()), Section::Servers);
    env.store.shutdown();
}

#[gpui::test]
async fn the_settings_switcher_changes_the_workspace_and_keeps_the_section(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let second = second_workspace(rt, &env, "Docs");
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Members, cx);
    pane.update_in(cx, |p, window, cx| p.test_toggle_switcher(window, cx));
    draw(cx);
    assert!(pane.read_with(cx, |p, _| p.test_switcher_open()));
    let key = WorkspaceKey {
        server: env.server,
        workspace: second,
    };
    pane.update_in(cx, |p, window, cx| {
        p.test_switcher_action(SwitcherAction::Pick(key), window, cx)
    });
    draw(cx);
    let pane = current_settings(&env, cx);
    assert_eq!(
        pane.read_with(cx, |p, _| p.target()),
        SettingsTarget::Workspace(env.server, second)
    );
    assert_eq!(pane.read_with(cx, |p, _| p.section()), Section::Members);
    // The sidebar shows the same workspace, so that "Back" returns to it.
    assert_eq!(
        env.app.read_with(cx, |app, _| app.current_workspace()),
        Some(key)
    );
    // The global layer stays on the same server only.
    wait_for(cx, "admin", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(true))
    });
    show(&pane, Section::GlobalConfig, cx);
    assert_eq!(
        pane.read_with(cx, |p, _| p.section_after_pick(env.server)),
        Some(Section::GlobalConfig)
    );
    assert_eq!(
        pane.read_with(cx, |p, _| p.section_after_pick(ServerId(99))),
        None
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_pick_with_unsaved_config_text_asks_first(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let second = second_workspace(rt, &env, "Docs");
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Config, cx);
    let config = pane.read_with(cx, |p, _| p.test_config()).unwrap();
    wait_for(cx, "files", |cx| {
        config.read_with(cx, |c, _| !c.test_files().is_empty())
    });
    config.update_in(cx, |c, window, cx| c.test_select("AGENTS.md", window, cx));
    wait_for(cx, "editor", |cx| {
        config.read_with(cx, |c, cx| !c.test_text(cx).is_empty())
    });
    config.update_in(cx, |c, window, cx| c.test_type("changed", window, cx));
    let key = WorkspaceKey {
        server: env.server,
        workspace: second,
    };
    pane.update_in(cx, |p, window, cx| {
        p.test_switcher_action(SwitcherAction::Pick(key), window, cx)
    });
    draw(cx);
    // The guard asks. The pane and its text stay.
    assert!(env.app.read_with(cx, |app, _| app.test_has_modal()));
    assert_eq!(pane.read_with(cx, |p, _| p.target()), ws_target(&env));
    env.app
        .update_in(cx, |app, window, cx| app.test_close_modal(window, cx));
    draw(cx);
    assert_eq!(
        current_settings(&env, cx).read_with(cx, |p, _| p.target()),
        ws_target(&env)
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_new_workspace_from_the_dialog_shows_in_both_switchers(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    // The settings switcher asks the shell for the dialog.
    pane.update_in(cx, |p, window, cx| {
        p.test_switcher_action(SwitcherAction::NewWorkspace(env.server), window, cx)
    });
    draw(cx);
    let view = env
        .app
        .read_with(cx, |app, _| app.test_modal_view())
        .expect("the dialog");
    let dialog = view
        .downcast::<NewWorkspaceDialog>()
        .expect("a new workspace dialog");
    // The slug follows the name until the user edits it.
    dialog.update_in(cx, |d, window, cx| d.test_fill("My Docs", window, cx));
    assert_eq!(dialog.read_with(cx, |d, cx| d.test_slug(cx)), "my-docs");
    dialog.update_in(cx, |d, window, cx| d.test_set_slug("guides", window, cx));
    dialog.update_in(cx, |d, window, cx| d.test_fill("My Docs 2", window, cx));
    assert_eq!(dialog.read_with(cx, |d, cx| d.test_slug(cx)), "guides");
    // A bad slug shows an error and sends nothing.
    dialog.update_in(cx, |d, window, cx| d.test_set_slug("Bad Slug", window, cx));
    dialog.update(cx, |d, cx| d.test_submit(cx));
    assert!(dialog.read_with(cx, |d, _| d.test_error()).is_some());
    assert_eq!(env.store.workspaces(env.server).len(), 1);
    dialog.update_in(cx, |d, window, cx| d.test_set_slug("guides", window, cx));
    dialog.update(cx, |d, cx| d.test_submit(cx));
    wait_for(cx, "the new workspace", |_| {
        env.store.workspaces(env.server).len() == 2
    });
    draw(cx);
    // The shell shows the new workspace and opens its General page.
    let made = env
        .store
        .workspaces(env.server)
        .into_iter()
        .find(|w| w.slug == "guides")
        .unwrap();
    let pane = current_settings(&env, cx);
    wait_for(cx, "the new target", |cx| {
        pane.read_with(cx, |p, _| {
            p.target() == SettingsTarget::Workspace(env.server, made.id)
        })
    });
    assert_eq!(
        pane.read_with(cx, |p, _| p.section()),
        Section::WorkspaceGeneral
    );
    assert_eq!(group_titles(&pane, cx)[0], "My Docs 2");
    // Both switchers list it.
    let snapshot = env.app.read_with(cx, |app, cx| app.test_snapshot(cx));
    let tree = switcher_tree(&snapshot, "");
    let names: Vec<_> = tree[0].workspaces.iter().map(|w| w.name.clone()).collect();
    assert!(names.contains(&"My Docs 2".to_owned()), "{names:?}");
    assert_eq!(
        env.app.read_with(cx, |app, _| app.current_workspace()),
        Some(WorkspaceKey {
            server: env.server,
            workspace: made.id
        })
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_rename_shows_at_once_and_an_archive_moves_to_another_workspace(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let second = second_workspace(rt, &env, "Docs");
    let pane = open(&env, SettingsTarget::Workspace(env.server, second), cx);
    pane.update_in(cx, |p, window, cx| p.test_rename("Manuals", window, cx));
    wait_for(cx, "the new name", |cx| {
        group_titles(&pane, cx)[0] == "Manuals"
    });
    let snapshot = env.app.read_with(cx, |app, cx| app.test_snapshot(cx));
    let names: Vec<_> = switcher_tree(&snapshot, "")[0]
        .workspaces
        .iter()
        .map(|w| w.name.clone())
        .collect();
    assert!(names.contains(&"Manuals".to_owned()), "{names:?}");
    // The first press asks. The second archives.
    pane.update_in(cx, |p, window, cx| p.test_archive(window, cx));
    assert!(pane.read_with(cx, |p, _| p.test_confirm_archive()));
    assert!(
        env.store
            .workspaces(env.server)
            .iter()
            .all(|w| w.archived_at.is_none())
    );
    pane.update_in(cx, |p, window, cx| p.test_archive(window, cx));
    wait_for(cx, "the archive", |_| {
        env.store
            .workspaces(env.server)
            .iter()
            .any(|w| w.id == second && w.archived_at.is_some())
    });
    let next = current_settings(&env, cx);
    wait_for(cx, "the other workspace", |cx| {
        next.read_with(cx, |p, _| p.target() == ws_target(&env))
    });
    let snapshot = env.app.read_with(cx, |app, cx| app.test_snapshot(cx));
    assert_eq!(switcher_tree(&snapshot, "")[0].workspaces.len(), 1);
    env.store.shutdown();
}

#[gpui::test]
async fn a_viewer_cannot_rename_or_archive(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_role(Some("viewer")));
    let pane = open(&env, ws_target(&env), cx);
    pane.update_in(cx, |p, window, cx| p.test_rename("Nope", window, cx));
    pane.update_in(cx, |p, window, cx| p.test_archive(window, cx));
    assert!(!pane.read_with(cx, |p, _| p.test_confirm_archive()));
    draw(cx);
    assert_eq!(group_titles(&pane, cx)[0], "T workspace");
    env.store.shutdown();
}

#[gpui::test]
async fn a_server_without_a_workspace_shows_the_empty_state(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, SettingsTarget::Global(env.server), cx);
    // The workspace group has no items, and it has the "Make a workspace" row. The group of the
    // app stays.
    let groups = titles(&pane, cx);
    assert_eq!(groups[0], ("Workspace".into(), Vec::new()));
    assert_eq!(groups.last().unwrap().0, "App");
    // The row asks the shell for the dialog.
    pane.update(cx, |_, cx| {
        cx.emit(super::SettingsEvent::NewWorkspace(env.server))
    });
    draw(cx);
    assert!(env.app.read_with(cx, |app, _| app.test_has_modal()));
    env.store.shutdown();
}

#[test]
fn no_page_repeats_the_label_of_the_navigation() {
    // The pane header says "<workspace> · <page>". A page has no title of its own, and its
    // main list is a card without a title.
    for (name, source, label) in [
        ("members", include_str!("members.rs"), "Members"),
        ("projects", include_str!("projects.rs"), "Projects"),
        ("schedules", include_str!("schedules.rs"), "Schedules"),
        ("secrets", include_str!("secrets.rs"), "Secrets"),
        ("servers", include_str!("servers.rs"), "Servers"),
    ] {
        for call in [
            format!("title(\"{label}\")"),
            format!("section_card(\"{label}\""),
        ] {
            assert!(!source.contains(&call), "{name} repeats its label: {call}");
        }
    }
    let config = include_str!("config.rs");
    assert!(!config.contains("config layer"), "config repeats its label");
}

#[gpui::test]
async fn escape_closes_the_switcher_before_the_settings(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    pane.update_in(cx, |p, window, cx| p.test_toggle_switcher(window, cx));
    draw(cx);
    env.app.update_in(cx, |app, window, cx| {
        assert!(app.close_overlay(window, cx));
    });
    draw(cx);
    assert!(!pane.read_with(cx, |p, _| p.test_switcher_open()));
    assert!(env.app.read_with(cx, |app, _| app.settings().is_some()));
    // The next Escape closes the settings.
    env.app.update_in(cx, |app, window, cx| {
        assert!(app.close_overlay(window, cx));
    });
    draw(cx);
    assert!(env.app.read_with(cx, |app, _| app.settings().is_none()));
    env.store.shutdown();
}

#[gpui::test]
async fn escape_closes_the_schedule_form_before_the_settings(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    show(&pane, Section::Schedules, cx);
    let schedules = pane.read_with(cx, |p, _| p.test_schedules()).unwrap();
    wait_for(cx, "schedules", |cx| {
        schedules.read_with(cx, |s, _| s.test_names() == ["Nightly tests"])
    });
    schedules.update_in(cx, |s, window, cx| s.test_open_new_form(window, cx));
    draw(cx);
    assert!(schedules.read_with(cx, |s, _| s.test_form_open()));
    env.app
        .update_in(cx, |app, window, cx| assert!(app.close_overlay(window, cx)));
    draw(cx);
    assert!(!schedules.read_with(cx, |s, _| s.test_form_open()));
    assert!(env.app.read_with(cx, |app, _| app.settings().is_some()));
    env.app
        .update_in(cx, |app, window, cx| assert!(app.close_overlay(window, cx)));
    draw(cx);
    assert!(env.app.read_with(cx, |app, _| app.settings().is_none()));
    env.store.shutdown();
}

#[gpui::test]
async fn an_owner_turns_the_continue_after_a_restart_off_and_on(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_admin(true));
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(true))
    });
    draw(cx);
    // The default is on.
    assert_eq!(
        pane.read_with(cx, |p, cx| p.workspace(cx).map(|w| w.auto_continue)),
        Some(true)
    );
    pane.update_in(cx, |p, window, cx| p.test_toggle_auto_continue(window, cx));
    wait_for(cx, "the setting is off", |cx| {
        pane.read_with(cx, |p, cx| {
            p.workspace(cx).map(|w| w.auto_continue) == Some(false)
        })
    });
    pane.update_in(cx, |p, window, cx| p.test_toggle_auto_continue(window, cx));
    wait_for(cx, "the setting is on", |cx| {
        pane.read_with(cx, |p, cx| {
            p.workspace(cx).map(|w| w.auto_continue) == Some(true)
        })
    });
    env.store.shutdown();
}
