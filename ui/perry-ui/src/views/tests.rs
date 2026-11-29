//! Headless render tests. They run the real views on the GPUI test platform, with a store
//! that has cached data and no reachable server. They check that layout and paint do not
//! panic, and that the views show the cached sessions.

use super::dialogs::{AddServerDialog, ModelDialog, NewSessionDialog, RenameDialog};
use super::shell::PerryApp;
use super::store_model::StoreModel;
use crate::host::{Host, HostGlobal};
use crate::model::selection::{Pos, Selection};
use crate::model::testutil::{project, session, workspace};
use crate::model::transcript::Row;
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
    assert!(matches!(&rows[0], Row::User { text } if text == "Please fix it"));
    assert!(matches!(&rows[1], Row::Assistant { blocks, .. } if blocks.len() == 5));
    assert!(matches!(&rows[2], Row::Tool { output, .. } if output == "file.txt"));
    assert_eq!(rows.len(), 3);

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
    let (store, key) = cached_store();
    cx.update(|cx| {
        cx.set_global(Theme::light());
        crate::widgets::input::bind_keys(cx);
    });
    let session = session(10, 1, 1, "running", "2026-03-01T00:00:00Z");
    let choices = {
        let snap = crate::model::snapshot::Snapshot::read(&store);
        crate::model::forms::project_choices(&snap)
    };
    assert_eq!(choices.len(), 1);
    let s = store.clone();
    let (_, cx) = cx.add_window_view(|window, cx| AddServerDialog::new(s, window, cx));
    draw(cx);
    let s = store.clone();
    let (_, cx) = cx.add_window_view(|window, cx| NewSessionDialog::new(s, choices, 0, window, cx));
    draw(cx);
    let s = store.clone();
    let (_, cx) = cx.add_window_view(|window, cx| RenameDialog::new(s, key, &session, window, cx));
    draw(cx);
    let s = store.clone();
    let (_, cx) = cx.add_window_view(|window, cx| ModelDialog::new(s, key, window, cx));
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

    // Press the left button on the text of the first reply, then sweep down the list.
    let x = px(700.);
    let mut start = None;
    let mut y = 40.;
    while y < 700. {
        cx.simulate_mouse_down(point(x, px(y)), MouseButton::Left, Modifiers::none());
        if selection.read_with(cx, |m, _| m.dragging) {
            start = Some(y);
            break;
        }
        cx.simulate_mouse_up(point(x, px(y)), MouseButton::Left, Modifiers::none());
        y += 4.;
    }
    let start = start.expect("a mouse down on the transcript text");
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
    let (store, key) = cached_store();
    cx.update(|cx| {
        cx.set_global(Theme::light());
        super::bind_keys(cx);
    });
    let session = session(10, 1, 1, "running", "2026-03-01T00:00:00Z");
    let choices = {
        let snap = crate::model::snapshot::Snapshot::read(&store);
        crate::model::forms::project_choices(&snap)
    };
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
    let (_, cx) = cx.add_window_view(|window, cx| NewSessionDialog::new(s, choices, 0, window, cx));
    check(cx, "new session");
    let s = store.clone();
    let (_, cx) = cx.add_window_view(|window, cx| RenameDialog::new(s, key, &session, window, cx));
    check(cx, "rename");
    let s = store.clone();
    let (_, cx) = cx.add_window_view(|window, cx| ModelDialog::new(s, key, window, cx));
    check(cx, "model");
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
    assert!(!app.read_with(cx, |app, _| app.test_sidebar_open()));
    app.update(cx, |app, cx| app.test_toggle_sidebar(cx));
    draw(cx);
    assert!(app.read_with(cx, |app, _| app.test_sidebar_open()));
    // Opening a session closes the panel.
    app.update_in(cx, |app, window, cx| app.select(key, window, cx));
    draw(cx);
    assert!(!app.read_with(cx, |app, _| app.test_sidebar_open()));
    // A wide window draws too.
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    draw(cx);
}
