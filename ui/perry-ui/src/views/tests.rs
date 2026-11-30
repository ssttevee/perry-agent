//! Headless render tests. They run the real views on the GPUI test platform, with a store
//! that has cached data and no reachable server. They check that layout and paint do not
//! panic, and that the views show the cached sessions.

use super::dialogs::{AddServerDialog, RenameDialog};
use super::shell::PerryApp;
use super::store_model::StoreModel;
use crate::host::{Host, HostGlobal};
use crate::model::selection::{Pos, Selection};
use crate::model::testutil::{project, session, workspace};
use crate::model::transcript::{Row, WorkKind};
use crate::theme::Theme;
use futures::future::LocalBoxFuture;
use gpui::{
    AppContext as _, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size,
};
use perry_client_core::{
    Cache, ClientStore, MemoryCache, MemoryCredentials, Options, ServerId, SessionKey,
};
use serde_json::json;
use std::rc::Rc;
use std::sync::Arc;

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

fn cached_store() -> (ClientStore, SessionKey) {
    let cache = Arc::new(MemoryCache::new());
    // Nothing listens on port 1, so the store stays offline and shows the cache.
    let server = cache.add_server("Offline", "http://127.0.0.1:1").unwrap();
    cache
        .replace_workspaces(server.id, &[workspace(1, "team")])
        .unwrap();
    cache
        .replace_projects(
            server.id,
            project(1, 1, "api").workspace_id,
            &[project(1, 1, "api")],
        )
        .unwrap();
    let s = session(10, 1, 1, "running", "2026-03-01T00:00:00Z");
    cache
        .replace_sessions(server.id, s.workspace_id, std::slice::from_ref(&s))
        .unwrap();
    let entries = vec![
        json!({"role": "user", "text": "Please fix it", "timestamp": 1.0}),
        json!({"role": "assistant", "model": "m", "stop_reason": "stop", "timestamp": 2.0,
               "blocks": [
                   {"kind": "text", "text": "# Plan\n\nRun `cargo test` and read **this**.\n\n- one\n- two\n\n```rust\nfn main() {}\n```"},
                   {"kind": "tool_call", "id": "c1", "name": "bash", "arguments": {"command": "ls"}}]}),
        json!({"role": "tool_result", "tool_call_id": "c1", "tool_name": "bash",
               "text": "file.txt", "is_error": false, "timestamp": 3.0}),
    ];
    cache.save_entries(server.id, s.id, &entries).unwrap();
    let store = ClientStore::new(
        cache,
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    (store, SessionKey::new(server.id, s.id))
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    // The store model collects changes for 33 ms before it tells the views.
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

#[gpui::test]
async fn the_app_renders_cached_sessions_and_opens_one(cx: &mut TestAppContext) {
    // The client store starts its actors with `tokio::spawn`.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let _enter = runtime.enter();
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    cx.update(|cx| {
        cx.set_global(Theme::light());
        cx.set_global(HostGlobal(Rc::new(NoHost)));
        super::bind_keys(cx);
    });
    let (app, cx) = cx.add_window_view(|window, cx| {
        let model = cx.new(|cx| StoreModel::new(store.clone(), cx));
        PerryApp::new(model, window, cx)
    });
    draw(cx);

    // The tree has the server, and the cache gave the session list.
    assert!(store.connection_status(key.server).is_some());
    assert_eq!(store.server_sessions(key.server).len(), 1);

    // Open the session. The pane builds rows from the cached entries and paints them.
    app.update_in(cx, |app, window, cx| app.select(key, window, cx));
    draw(cx);
    let pane = app
        .read_with(cx, |app, _| app.pane().cloned())
        .expect("a pane");
    let rows = pane.read_with(cx, |p, _| p.transcript().rows.clone());
    // The session runs: the user text, the reply, then one group for the tool call.
    assert!(matches!(&rows[0], Row::User { text, .. } if text == "Please fix it"));
    assert!(matches!(&rows[1], Row::Assistant { blocks, .. } if blocks.len() == 5));
    assert!(matches!(
        &rows[2],
        Row::Work {
            kind: WorkKind::Group,
            ..
        }
    ));
    assert_eq!(rows.len(), 3);
    let tools = pane.read_with(cx, |p, _| {
        p.transcript()
            .tool_rows()
            .map(|t| t.output.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(tools, vec!["file.txt".to_owned()]);

    // A second draw must work with the same rows.
    draw(cx);

    // Select text from the heading to the middle of the paragraph. Paint and copy work.
    let selection = pane.read_with(cx, |p, _| p.selection_model());
    selection.update(cx, |m, _| {
        m.selection = Some(Selection {
            anchor: Pos {
                block: 1,
                offset: 2,
            },
            head: Pos {
                block: 2,
                offset: 7,
            },
        });
    });
    draw(cx);
    pane.update_in(cx, |p, window, cx| p.copy_for_test(window, cx));
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert_eq!(copied, "an\n\nRun car");
    store.shutdown();
}

#[gpui::test]
async fn the_dialogs_render(cx: &mut TestAppContext) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let _enter = runtime.enter();
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    cx.update(|cx| {
        cx.set_global(Theme::light());
        crate::widgets::input::bind_keys(cx);
    });
    let session = session(10, 1, 1, "running", "2026-03-01T00:00:00Z");
    let s = store.clone();
    let (_, cx) = cx.add_window_view(|window, cx| AddServerDialog::new(s, window, cx));
    draw(cx);
    let s = store.clone();
    let (_, cx) = cx.add_window_view(|window, cx| RenameDialog::new(s, key, &session, window, cx));
    draw(cx);
    store.shutdown();
}

#[gpui::test]
async fn a_mouse_selection_in_the_transcript_copies_with_the_copy_key(cx: &mut TestAppContext) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let _enter = runtime.enter();
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    cx.update(|cx| {
        cx.set_global(Theme::light());
        cx.set_global(HostGlobal(Rc::new(NoHost)));
        super::bind_keys(cx);
    });
    let (app, cx) = cx.add_window_view(|window, cx| {
        let model = cx.new(|cx| StoreModel::new(store.clone(), cx));
        PerryApp::new(model, window, cx)
    });
    draw(cx);
    app.update_in(cx, |app, window, cx| app.select(key, window, cx));
    draw(cx);
    let pane = app
        .read_with(cx, |app, _| app.pane().cloned())
        .expect("a pane");
    let selection = pane.read_with(cx, |p, _| p.selection_model());

    let focus = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| pane.read(cx).focus_for_test(window, cx))
    };
    // The prompt input has the focus when the pane opens.
    assert_eq!(focus(cx), (false, true));

    // Press the left button on the text of the first reply, then sweep down the list. The text
    // column is centered and has a limited width, so the scan also moves in x.
    let mut found = None;
    'scan: for x in [800., 900., 1000., 1100., 1200., 1300.] {
        let mut y = 40.;
        while y < 700. {
            cx.simulate_mouse_down(point(px(x), px(y)), MouseButton::Left, Modifiers::none());
            if selection.read_with(cx, |m, _| m.dragging) {
                found = Some((x, y));
                break 'scan;
            }
            cx.simulate_mouse_up(point(px(x), px(y)), MouseButton::Left, Modifiers::none());
            y += 4.;
        }
    }
    let (x, start) = found.expect("a mouse down on the transcript text");
    let x = px(x);
    let mut y = start;
    while y < 700. {
        cx.simulate_mouse_move(point(x, px(y)), None, Modifiers::none());
        y += 4.;
    }
    cx.simulate_mouse_up(point(x, px(y)), MouseButton::Left, Modifiers::none());
    draw(cx);
    assert!(selection.read_with(cx, |m, _| m.selection.is_some_and(|s| !s.is_empty())));

    assert_eq!(focus(cx), (true, false));
    // The mouse down moved the focus to the pane. Cmd+C (Ctrl+C elsewhere) copies.
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("old".into()));
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert_ne!(copied, "old");
    assert!(!copied.is_empty());

    // A click on the prompt input gives the focus back to the input.
    let bounds = cx.update(|window, _| window.viewport_size());
    let mut y = f32::from(bounds.height) - 10.;
    // Click right of the footer chips, which open dialogs.
    let x = px(1100.);
    while y > 0. && focus(cx) != (false, true) {
        cx.simulate_click(point(x, px(y)), Modifiers::none());
        y -= 8.;
    }
    assert_eq!(focus(cx), (false, true));

    // The input still copies its own selection.
    let (all, copy) = if cfg!(target_os = "macos") {
        ("cmd-a", "cmd-c")
    } else {
        ("ctrl-a", "ctrl-c")
    };
    cx.simulate_input("prompt text");
    cx.simulate_keystrokes(all);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("old".into()));
    cx.simulate_keystrokes(copy);
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert_eq!(copied, "prompt text");
    store.shutdown();
}

#[gpui::test]
async fn the_dialogs_keep_their_buttons_inside_a_small_window(cx: &mut TestAppContext) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let _enter = runtime.enter();
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    cx.update(|cx| {
        cx.set_global(Theme::light());
        super::bind_keys(cx);
    });
    let session = session(10, 1, 1, "running", "2026-03-01T00:00:00Z");
    let window = size(px(800.), px(500.));
    let check = |cx: &mut VisualTestContext, name: &str| {
        cx.simulate_resize(window);
        draw(cx);
        let footer = cx
            .debug_bounds("modal-footer")
            .unwrap_or_else(|| panic!("{name}: no footer"));
        assert!(footer.top() >= px(0.), "{name}: footer above the window");
        assert!(
            footer.bottom() <= window.height,
            "{name}: footer {footer:?} is below the window"
        );
    };
    let s = store.clone();
    let (_, cx) = cx.add_window_view(|window, cx| AddServerDialog::new(s, window, cx));
    check(cx, "add server");
    let s = store.clone();
    let (_, cx) = cx.add_window_view(|window, cx| RenameDialog::new(s, key, &session, window, cx));
    check(cx, "rename");
    store.shutdown();
}

#[test]
fn the_narrow_layout_starts_below_700_px() {
    assert!(super::shell::is_narrow(412.));
    assert!(super::shell::is_narrow(699.9));
    assert!(!super::shell::is_narrow(700.));
    assert!(!super::shell::is_narrow(1280.));
}

#[gpui::test]
async fn the_sidebar_panel_opens_and_closes_in_a_narrow_window(cx: &mut TestAppContext) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let _enter = runtime.enter();
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    cx.update(|cx| {
        cx.set_global(Theme::light());
        cx.set_global(HostGlobal(Rc::new(NoHost)));
        super::bind_keys(cx);
    });
    let (app, cx) = cx.add_window_view(|window, cx| {
        let model = cx.new(|cx| StoreModel::new(store.clone(), cx));
        PerryApp::new(model, window, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(412.), gpui::px(800.)));
    draw(cx);
    // The thread list is the first view.
    assert!(app.read_with(cx, |app, _| app.test_sidebar_open()));
    // Opening a session shows the thread view.
    app.update_in(cx, |app, window, cx| app.select(key, window, cx));
    draw(cx);
    assert!(!app.read_with(cx, |app, _| app.test_sidebar_open()));
    // Back shows the thread list again.
    app.update_in(cx, |app, window, cx| app.nav_up(window, cx));
    draw(cx);
    assert!(app.read_with(cx, |app, _| app.test_sidebar_open()));
    // A wide window draws too.
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    draw(cx);
}

// ---- Shell v2: theme, panel frame, settings route, narrow layouts ----

use crate::host::LocalSettingsGlobal;
use crate::model::local_settings::LocalSettings;
use crate::model::panel::{PanelOpenSetting, PanelTab, PanelWidthSetting};
use crate::theme::{ThemeChoice, ThemeSetting};
use crate::views::router::MainView;
use crate::views::{CloseSettings, OpenSettings, ToggleRightPanel};

/// A window with the app, the keys, a local settings store in memory and the cached session.
/// The caller keeps the runtime alive.
fn shell<'a>(
    cx: &'a mut TestAppContext,
    store: &ClientStore,
) -> (
    gpui::Entity<PerryApp>,
    &'a mut VisualTestContext,
    LocalSettings,
) {
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let settings = LocalSettings::in_memory();
    let s = settings.clone();
    cx.update(|cx| {
        cx.set_global(Theme::light());
        cx.set_global(HostGlobal(Rc::new(NoHost)));
        cx.set_global(LocalSettingsGlobal(s));
        super::bind_keys(cx);
    });
    let store = store.clone();
    let (app, cx) = cx.add_window_view(|window, cx| {
        let model = cx.new(|cx| StoreModel::new(store, cx));
        PerryApp::new(model, window, cx)
    });
    (app, cx, settings)
}

fn test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

#[gpui::test]
async fn the_theme_choice_changes_the_tokens_and_is_stored(cx: &mut TestAppContext) {
    let runtime = test_runtime();
    let _enter = runtime.enter();
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let (store, _) = cached_store();
    let (app, cx, settings) = shell(cx, &store);
    draw(cx);
    let dark = |cx: &mut VisualTestContext| cx.update(|_, cx| crate::theme::theme(cx).dark);

    cx.update(|window, cx| super::set_theme_choice(ThemeChoice::Dark, window, cx));
    draw(cx);
    assert!(dark(cx));
    assert_eq!(settings.get::<ThemeSetting>(), ThemeChoice::Dark);
    cx.update(|window, cx| super::set_theme_choice(ThemeChoice::Light, window, cx));
    assert!(!dark(cx));

    // System follows the appearance that the platform reports, and a fixed choice does not.
    // (The test window cannot change its appearance, so the test calls `apply` as the
    // observer of the window does.)
    use gpui::WindowAppearance::{Dark, Light};
    cx.update(|_, cx| crate::theme::apply(ThemeChoice::System, Dark, cx));
    assert!(dark(cx), "System follows the OS to dark");
    cx.update(|_, cx| crate::theme::apply(ThemeChoice::System, Light, cx));
    assert!(!dark(cx), "System follows the OS to light");
    cx.update(|_, cx| crate::theme::apply(ThemeChoice::Light, Dark, cx));
    assert!(!dark(cx), "a fixed choice ignores the OS");
    assert_eq!(
        cx.update(|_, cx| crate::theme::choice(cx)),
        ThemeChoice::Light
    );
    draw(cx);
    drop(app);
    store.shutdown();
}

#[gpui::test]
async fn the_panel_opens_closes_and_keeps_tabs_for_each_session(cx: &mut TestAppContext) {
    // The Files tab asks the (offline) server for the changes, so a tokio thread wakes a task.
    cx.executor().allow_parking();
    let runtime = test_runtime();
    let _enter = runtime.enter();
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    let other = SessionKey::new(key.server, crate::model::testutil::id(99).parse().unwrap());
    let (app, cx, settings) = shell(cx, &store);
    cx.simulate_resize(size(px(1280.), px(800.)));
    app.update_in(cx, |app, window, cx| app.select(key, window, cx));
    draw(cx);

    // The panel starts closed and the key opens it.
    assert!(cx.debug_bounds("right-panel").is_none());
    cx.dispatch_action(ToggleRightPanel);
    draw(cx);
    assert!(app.read_with(cx, |app, _| app.panel().is_open()));
    assert!(settings.get::<PanelOpenSetting>());
    assert!(cx.debug_bounds("right-panel").is_some());

    // Tabs belong to the session.
    app.update(cx, |app, _| {
        app.panel_mut().open_tab(key, PanelTab::Files);
        app.panel_mut()
            .open_tab(key, PanelTab::Terminal("t1".into()));
        app.panel_mut()
            .open_tab(other, PanelTab::File("a.rs".into()));
    });
    draw(cx);
    app.read_with(cx, |app, _| {
        assert_eq!(app.panel().session(key).unwrap().tabs.len(), 2);
        assert_eq!(app.panel().session(other).unwrap().tabs.len(), 1);
    });

    // The "+" menu opens a Files tab for the open session only.
    app.update(cx, |app, _| {
        app.panel_mut().close_tab(key, &PanelTab::Files)
    });
    let add = cx.debug_bounds("panel-add").expect("the + button");
    cx.simulate_click(add.center(), Modifiers::none());
    draw(cx);
    let menu = cx.debug_bounds("panel-menu-item-0");
    assert!(menu.is_none(), "menu items have no selector, the menu has");
    app.read_with(cx, |app, _| assert!(app.panel_menu_open_for_test()));
    app.update(cx, |app, cx| {
        app.panel_open_tab_for_test(PanelTab::Files, cx)
    });
    app.read_with(cx, |app, _| {
        let tabs = app.panel().session(key).unwrap();
        assert!(tabs.tabs.contains(&PanelTab::Files));
        assert_eq!(app.panel().session(other).unwrap().tabs.len(), 1);
    });

    // The toggle button and the key close it. The key does nothing outside a session.
    cx.dispatch_action(ToggleRightPanel);
    draw(cx);
    assert!(!app.read_with(cx, |app, _| app.panel().is_open()));
    assert!(!settings.get::<PanelOpenSetting>());
    app.update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
    cx.dispatch_action(ToggleRightPanel);
    assert!(!app.read_with(cx, |app, _| app.panel().is_open()));
    store.shutdown();
}

#[gpui::test]
async fn a_session_opens_with_the_panel_closed_at_phone_width(cx: &mut TestAppContext) {
    let runtime = test_runtime();
    let _enter = runtime.enter();
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    let other = SessionKey::new(key.server, crate::model::testutil::id(99).parse().unwrap());
    let (app, cx, settings) = shell(cx, &store);
    // A wide window keeps the open panel when the session changes.
    cx.simulate_resize(size(px(1280.), px(800.)));
    app.update_in(cx, |app, window, cx| {
        app.select(key, window, cx);
        app.set_panel_open(true, cx);
        app.select(other, window, cx);
    });
    draw(cx);
    assert!(app.read_with(cx, |app, _| app.panel().is_open()));

    // A phone-width window closes the sheet, but the stored flag stays.
    cx.simulate_resize(size(px(390.), px(844.)));
    app.update_in(cx, |app, window, cx| app.select(key, window, cx));
    draw(cx);
    assert!(!app.read_with(cx, |app, _| app.panel().is_open()));
    assert!(settings.get::<PanelOpenSetting>());
    assert!(cx.debug_bounds("right-panel").is_none());

    // The user can open the sheet again.
    app.update_in(cx, |app, _, cx| app.set_panel_open(true, cx));
    draw(cx);
    assert!(app.read_with(cx, |app, _| app.panel().is_open()));

    // A tap on the session that is already open closes the sheet too.
    app.update_in(cx, |app, window, cx| app.select(key, window, cx));
    draw(cx);
    assert!(!app.read_with(cx, |app, _| app.panel().is_open()));
}

#[gpui::test]
async fn the_panel_width_stays_inside_the_limits_and_is_stored(cx: &mut TestAppContext) {
    let runtime = test_runtime();
    let _enter = runtime.enter();
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    let (app, cx, settings) = shell(cx, &store);
    cx.simulate_resize(size(px(1280.), px(800.)));
    app.update_in(cx, |app, window, cx| {
        app.select(key, window, cx);
        app.set_panel_open(true, cx);
    });
    draw(cx);
    let width =
        |cx: &mut VisualTestContext| f32::from(cx.debug_bounds("right-panel").unwrap().size.width);
    assert_eq!(width(cx), 540.);

    // Drag the handle with the mouse to the left: the panel gets wider, up to 70 %. The layer
    // over the window takes the moves after the first draw.
    let handle = cx.debug_bounds("panel-handle").unwrap().center();
    cx.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(handle.x - px(100.), handle.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    draw(cx);
    assert_eq!(width(cx), 640.);
    cx.simulate_mouse_move(
        point(px(0.), handle.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    draw(cx);
    assert_eq!(width(cx), 896.);
    // To the right: down to 360 px.
    cx.simulate_mouse_move(
        point(px(1279.), handle.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    draw(cx);
    assert_eq!(width(cx), 360.);
    assert_eq!(
        settings.get::<PanelWidthSetting>(),
        540.,
        "stored at the end of the drag"
    );
    cx.simulate_mouse_up(
        point(px(1279.), handle.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    assert_eq!(settings.get::<PanelWidthSetting>(), 360.);
    assert!(!app.read_with(cx, |app, _| app.is_resizing_panel()));

    // A move after the release changes nothing.
    cx.simulate_mouse_move(point(px(100.), handle.y), None, Modifiers::none());
    draw(cx);
    assert_eq!(width(cx), 360.);

    // A lost release ends the drag at the next move without a button.
    let handle = cx.debug_bounds("panel-handle").unwrap().center();
    cx.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
    assert!(app.read_with(cx, |app, _| app.is_resizing_panel()));
    cx.simulate_mouse_move(point(px(10.), handle.y), None, Modifiers::none());
    assert!(!app.read_with(cx, |app, _| app.is_resizing_panel()));
    store.shutdown();
}

#[gpui::test]
async fn the_panel_is_a_sheet_in_a_narrow_window(cx: &mut TestAppContext) {
    let runtime = test_runtime();
    let _enter = runtime.enter();
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    let (app, cx, _) = shell(cx, &store);
    app.update_in(cx, |app, window, cx| {
        app.select(key, window, cx);
        app.set_panel_open(true, cx);
    });
    let check = |cx: &mut VisualTestContext, w: f32| {
        cx.simulate_resize(size(px(w), px(800.)));
        draw(cx);
        let panel = cx.debug_bounds("right-panel").unwrap();
        let main = cx.debug_bounds("top-bar").unwrap();
        (
            f32::from(panel.size.width),
            f32::from(main.size.width),
            f32::from(panel.right()),
        )
    };
    // Docked: the panel and the main column share the window next to the sidebar.
    let (panel, main, _) = check(cx, 1280.);
    assert_eq!(panel, 540.);
    assert_eq!(main, 1280. - 256. - 540.);
    // Overlay below 980 px: the main column keeps its width and the sheet is over it.
    let (panel, main, right) = check(cx, 900.);
    assert_eq!(panel, 540.);
    assert_eq!(main, 900. - 256.);
    assert_eq!(right, 900.);
    // Full screen below 700 px.
    let (panel, _, _) = check(cx, 600.);
    assert_eq!(panel, 600.);
    assert!(cx.debug_bounds("panel-handle").is_none());
    // The close button closes the sheet.
    let close = cx.debug_bounds("panel-close").unwrap();
    cx.simulate_click(close.center(), Modifiers::none());
    draw(cx);
    assert!(cx.debug_bounds("right-panel").is_none());
    store.shutdown();
}

#[gpui::test]
async fn the_settings_open_with_a_key_hide_the_sidebar_and_go_back_with_escape(
    cx: &mut TestAppContext,
) {
    let runtime = test_runtime();
    let _enter = runtime.enter();
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    // The settings pane loads data with real requests, so a tokio thread can wake its tasks.
    cx.executor().allow_parking();
    let (app, cx, _) = shell(cx, &store);
    cx.simulate_resize(size(px(1280.), px(800.)));
    app.update_in(cx, |app, window, cx| app.select(key, window, cx));
    draw(cx);
    assert!(cx.debug_bounds("sidebar").is_some());
    let view = |cx: &mut VisualTestContext| app.read_with(cx, |app, cx| app.main_view(cx));

    // The settings key opens the settings of the workspace of the session.
    cx.dispatch_action(OpenSettings);
    draw(cx);
    assert!(matches!(view(cx), Some(MainView::Settings { .. })));
    assert!(
        cx.debug_bounds("sidebar").is_none(),
        "the sidebar is hidden"
    );
    // Escape goes back to the session.
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(view(cx), Some(MainView::Session(key)));
    assert!(cx.debug_bounds("sidebar").is_some());
    // Escape does nothing outside the settings.
    cx.dispatch_action(CloseSettings);
    assert_eq!(view(cx), Some(MainView::Session(key)));

    // The button at the bottom of the sidebar, the same route, and the key from the empty state.
    app.update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
    draw(cx);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    });
    draw(cx);
    assert!(matches!(view(cx), Some(MainView::Settings { .. })));
    cx.simulate_keystrokes("escape");
    draw(cx);
    // The draft starts with the project of the session that was open.
    assert!(matches!(view(cx), Some(MainView::Draft(Some(_)))));
    store.shutdown();
}

#[gpui::test]
async fn back_from_the_settings_skips_a_session_that_is_gone(cx: &mut TestAppContext) {
    let runtime = test_runtime();
    let _enter = runtime.enter();
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    cx.executor().allow_parking();
    let (app, cx, _) = shell(cx, &store);
    cx.simulate_resize(size(px(1280.), px(800.)));
    app.update_in(cx, |app, window, cx| app.select(key, window, cx));
    draw(cx);
    cx.dispatch_action(OpenSettings);
    draw(cx);
    // The session is gone from the lists while the settings are open.
    let gone = SessionKey::new(key.server, crate::model::testutil::id(98).parse().unwrap());
    app.update(cx, |app, _| {
        app.set_back_for_test(Some(MainView::Session(gone)))
    });
    cx.simulate_keystrokes("escape");
    draw(cx);
    let view = app.read_with(cx, |app, cx| app.main_view(cx));
    assert_eq!(view, None, "no pane for a missing session");
    store.shutdown();
}

#[gpui::test]
async fn a_work_log_expands_and_a_code_block_copies(cx: &mut TestAppContext) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let _enter = runtime.enter();
    // An open session asks the server for the senders of its prompts (a real request).
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    cx.update(|cx| {
        cx.set_global(Theme::light());
        cx.set_global(HostGlobal(Rc::new(NoHost)));
        super::bind_keys(cx);
    });
    let (app, cx) = cx.add_window_view(|window, cx| {
        let model = cx.new(|cx| StoreModel::new(store.clone(), cx));
        PerryApp::new(model, window, cx)
    });
    cx.simulate_resize(size(px(1280.), px(900.)));
    draw(cx);
    app.update_in(cx, |app, window, cx| app.select(key, window, cx));
    draw(cx);
    let pane = app
        .read_with(cx, |app, _| app.pane().cloned())
        .expect("a pane");

    // The group of the running turn is closed: its tool row is not on the screen.
    let group = cx.debug_bounds("work:group:c1").expect("the group row");
    assert!(cx.debug_bounds("tool:c1").is_none());
    cx.simulate_click(group.center(), Modifiers::none());
    draw(cx);
    assert!(pane.read_with(cx, |p, _| p.test_expanded("group:c1")));
    // The tool row shows. A click opens its output.
    let tool = cx.debug_bounds("tool:c1").expect("the tool row");
    assert!(!pane.read_with(cx, |p, _| p.test_expanded("c1")));
    cx.simulate_click(tool.center(), Modifiers::none());
    draw(cx);
    assert!(pane.read_with(cx, |p, _| p.test_expanded("c1")));
    // A click on the group closes the log again.
    let group = cx.debug_bounds("work:group:c1").expect("the group row");
    cx.simulate_click(group.center(), Modifiers::none());
    draw(cx);
    assert!(cx.debug_bounds("tool:c1").is_none());

    // The copy button of the code block writes the code to the clipboard.
    let copy = cx
        .debug_bounds("copy-code-5")
        .expect("the code copy button");
    cx.simulate_click(copy.center(), Modifiers::none());
    draw(cx);
    let clip = cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(clip.as_deref(), Some("fn main() {}"));
    store.shutdown();
}

/// A host that records the depth of the narrow layout and sends back steps.
struct NavHost {
    depths: std::cell::RefCell<Vec<usize>>,
    pops: std::cell::RefCell<Option<futures::channel::mpsc::UnboundedReceiver<usize>>>,
}

impl Host for NavHost {
    fn sign_in(
        &self,
        _: ClientStore,
        _: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn open_url(&self, _: &str) {}
    fn set_nav_depth(&self, depth: usize) {
        self.depths.borrow_mut().push(depth);
    }
    fn nav_pops(&self) -> Option<futures::channel::mpsc::UnboundedReceiver<usize>> {
        self.pops.borrow_mut().take()
    }
}

#[gpui::test]
async fn the_narrow_layout_is_a_stack_of_views_with_back_steps(cx: &mut TestAppContext) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let _enter = runtime.enter();
    cx.executor().allow_parking();
    let (store, key) = cached_store();
    let (tx, rx) = futures::channel::mpsc::unbounded();
    let host = Rc::new(NavHost {
        depths: Default::default(),
        pops: std::cell::RefCell::new(Some(rx)),
    });
    let h = host.clone();
    cx.update(|cx| {
        cx.set_global(Theme::light());
        cx.set_global(HostGlobal(h));
        super::bind_keys(cx);
    });
    let (app, cx) = cx.add_window_view(|window, cx| {
        let model = cx.new(|cx| StoreModel::new(store.clone(), cx));
        PerryApp::new(model, window, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(390.), gpui::px(800.)));
    draw(cx);
    let depth = |cx: &mut gpui::VisualTestContext| app.read_with(cx, |app, _| app.nav_depth());
    let last = || host.depths.borrow().last().copied();
    // The list is the first view.
    assert_eq!(depth(cx), 0);
    assert_eq!(last(), Some(0));
    // A tap on a thread opens the thread view: one level.
    app.update_in(cx, |app, window, cx| app.open_session(key, window, cx));
    draw(cx);
    assert_eq!(depth(cx), 1);
    assert_eq!(last(), Some(1));
    // The panel is a second level. A back step of the host closes it.
    app.update_in(cx, |app, _, cx| app.set_panel_open(true, cx));
    draw(cx);
    assert_eq!(depth(cx), 2);
    assert_eq!(last(), Some(2));
    tx.unbounded_send(1).unwrap();
    draw(cx);
    assert_eq!(depth(cx), 1);
    assert!(!app.read_with(cx, |app, _| app.panel().is_open()));
    // Settings that the thread opened are a second level. Back returns to the thread.
    app.update_in(cx, |app, window, cx| app.open_default_settings(window, cx));
    draw(cx);
    assert_eq!(depth(cx), 2);
    app.update_in(cx, |app, window, cx| app.nav_up(window, cx));
    draw(cx);
    assert_eq!(depth(cx), 1);
    assert!(app.read_with(cx, |app, cx| matches!(
        app.main_view(cx),
        Some(super::router::MainView::Session(k)) if k == key
    )));
    // A back step of the host from the thread shows the list.
    tx.unbounded_send(0).unwrap();
    draw(cx);
    assert_eq!(depth(cx), 0);
    assert_eq!(last(), Some(0));
    // Settings that the list opened are one level. Back returns to the list.
    app.update_in(cx, |app, window, cx| app.open_default_settings(window, cx));
    draw(cx);
    assert_eq!(depth(cx), 1);
    app.update_in(cx, |app, window, cx| app.nav_up(window, cx));
    draw(cx);
    assert_eq!(depth(cx), 0);
    // A wide window has no levels.
    app.update_in(cx, |app, window, cx| app.open_session(key, window, cx));
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    draw(cx);
    assert_eq!(depth(cx), 0);
    assert_eq!(last(), Some(0));
}
