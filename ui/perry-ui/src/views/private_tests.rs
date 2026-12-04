//! Headless tests of private sessions (WI-157, design v10 section 2.3): the switch of the
//! draft, the lock icon, and "Make shared". They run the real views with the real client store
//! against the fixture server. All data is synthetic.

use super::details_tests::{more_labels, open_more, pick_more};
use super::draft::{DraftEvent, DraftPane};
use super::draft_tests::{Rig, runtime, wait_for};
use super::shell::PerryApp;
use crate::host::LocalSettingsGlobal;
use crate::model::local_settings::LocalSettings;
use gpui::{Entity, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use perry_protocol::rest::CreateSessionRequest;
use std::sync::{Arc, Mutex};

fn shown(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.debug_bounds(selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    wait_for(cx, selector, |cx| cx.debug_bounds(selector).is_some());
    let bounds = cx.debug_bounds(selector).unwrap();
    cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    cx.run_until_parked();
}

fn capture(cx: &mut VisualTestContext, draft: &Entity<DraftPane>) -> Arc<Mutex<Vec<DraftEvent>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(draft, move |_, event: &DraftEvent, _| {
            e.lock().unwrap().push(event.clone());
        })
        .detach();
    });
    events
}

#[gpui::test]
async fn the_private_switch_makes_a_private_session_and_a_private_chat(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let events = capture(cx, &draft);
    // The server has private sessions: the switch shows, and it is off.
    assert!(shown(cx, "draft-private"));
    assert!(!draft.read_with(cx, |d, cx| d.test_private_on(cx)));

    // On: a project session is private.
    click(cx, "draft-private");
    assert!(draft.read_with(cx, |d, cx| d.test_private_on(cx)));
    draft.update(cx, |d, cx| d.test_send("Secret one", cx));
    wait_for(cx, "the private session", |_| {
        !events.lock().unwrap().is_empty()
    });
    assert_eq!(rig.fixture.creates()[0]["private"], true);
    let DraftEvent::Created { key, .. } = events.lock().unwrap()[0].clone() else {
        panic!("no session")
    };
    let sessions = rig.store.server_sessions(key.server);
    assert!(sessions.iter().find(|s| s.id == key.id).unwrap().private);
    rig.store.shutdown();
}

#[gpui::test]
async fn a_draft_with_the_switch_off_makes_a_shared_session(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let events = capture(cx, &draft);
    draft.update(cx, |d, cx| d.test_send("Shared one", cx));
    wait_for(cx, "the shared session", |_| {
        !events.lock().unwrap().is_empty()
    });
    // The request has no field, and the session is shared.
    assert!(rig.fixture.creates()[0].get("private").is_none());
    let DraftEvent::Created { key, .. } = events.lock().unwrap()[0].clone() else {
        panic!("no session")
    };
    let sessions = rig.store.server_sessions(key.server);
    assert!(!sessions.iter().find(|s| s.id == key.id).unwrap().private);
    rig.store.shutdown();
}

#[gpui::test]
async fn the_private_switch_also_makes_a_private_chat(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let events = capture(cx, &draft);
    draft.update(cx, |d, cx| d.test_set_chat(cx));
    // The switch is also on the chat draft.
    assert!(shown(cx, "draft-private"));
    click(cx, "draft-private");
    draft.update_in(cx, |d, window, cx| {
        d.test_set_text("Secret chat", window, cx)
    });
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the private chat", |_| {
        !events.lock().unwrap().is_empty()
    });
    let creates = rig.fixture.creates();
    assert_eq!(creates[0]["private"], true);
    assert!(creates[0].get("mode").is_none());
    let DraftEvent::Created { key, .. } = events.lock().unwrap()[0].clone() else {
        panic!("no chat")
    };
    let sessions = rig.store.server_sessions(key.server);
    let chat = sessions.iter().find(|s| s.id == key.id).unwrap();
    assert!(chat.private && chat.project_id.is_none());
    rig.store.shutdown();
}

// An old server ignores `private` on create and would make a shared session. So the client
// hides the switch, and the request never claims privacy. The user cannot ask for a privacy
// that the server does not give.
#[gpui::test]
async fn an_old_server_has_no_switch_and_the_request_has_no_field(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |fixture| fixture.set_no_private_sessions(true));
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let events = capture(cx, &draft);
    assert!(!shown(cx, "draft-private"));
    assert!(!draft.read_with(cx, |d, cx| d.test_private_available(cx)));
    // A switch that was on before cannot leak into the request either.
    draft.update(cx, |d, cx| d.test_toggle_private(cx));
    assert!(!draft.read_with(cx, |d, cx| d.test_private_on(cx)));
    // The draft does not send a shared session without a word: it turns the switch off, says
    // why and sends nothing. The next send makes the shared session.
    draft.update(cx, |d, cx| d.test_send("Hello", cx));
    cx.run_until_parked();
    assert!(rig.fixture.creates().is_empty());
    assert!(draft.read_with(cx, |d, _| {
        d.test_error().is_some_and(|e| e.contains("no private"))
    }));
    draft.update(cx, |d, cx| d.test_send("Hello", cx));
    wait_for(cx, "the session", |_| !events.lock().unwrap().is_empty());
    assert!(rig.fixture.creates()[0].get("private").is_none());
    let DraftEvent::Created { key, .. } = events.lock().unwrap()[0].clone() else {
        panic!("no session")
    };
    let sessions = rig.store.server_sessions(key.server);
    assert!(!sessions.iter().find(|s| s.id == key.id).unwrap().private);
    rig.store.shutdown();
}

fn start(
    cx: &mut TestAppContext,
    tree: bool,
) -> (Rig, Entity<PerryApp>, &mut VisualTestContext, SessionKey) {
    let rig = Rig::start(cx, |_| {});
    cx.update(|cx| cx.set_global(LocalSettingsGlobal(LocalSettings::in_memory())));
    let (app, cx) = rig.app(cx);
    if !tree {
        cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
    }
    let server = rig.store.servers()[0].config.id;
    let project = rig.store.projects(server)[0].id;
    let created = runtime()
        .block_on(rig.store.create_session(
            server,
            project,
            CreateSessionRequest {
                mode: perry_protocol::SessionMode::Checkout,
                base_branch: None,
                title: Some("Secret plan".into()),
                model: None,
                prompt: None,
                links: vec![],
                thinking: None,
                client_request_id: None,
                attachments: vec![],
                private: true,
            },
        ))
        .unwrap();
    let key = SessionKey::new(server, created.session.id);
    wait_for(cx, "the session in the app", |cx| {
        app.read_with(cx, |app, cx| {
            app.test_model()
                .read(cx)
                .snapshot
                .any_session(key)
                .is_some()
        })
    });
    wait_for(cx, "the sidebar workspace", |cx| {
        app.read_with(cx, |app, _| app.current_workspace().is_some())
    });
    // The tree opens the path of the session that opens after it shows.
    app.update(cx, |app, cx| {
        app.set_tree_view(tree, cx);
        // The new session has no prompt, so the mailbox calls it settled.
        app.set_show_settled(true, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    app.update_in(cx, |app, window, cx| app.open_session(key, window, cx));
    wait_for(cx, "the pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    (rig, app, cx, key)
}

#[gpui::test]
async fn a_private_session_shows_a_lock_and_make_shared_removes_it(cx: &mut TestAppContext) {
    let (rig, app, cx, key) = start(cx, false);
    // The lock is in the header and in the sidebar.
    wait_for(cx, "the header lock", |cx| {
        cx.debug_bounds("header-private").is_some()
    });
    assert!(shown(cx, "private-lock"));
    // The More menu has "Make shared".
    wait_for(cx, "the more button", |cx| {
        cx.debug_bounds("more-button").is_some()
    });
    open_more(cx);
    assert!(more_labels(&app, cx).contains(&"Make shared".to_owned()));
    pick_more(&app, cx, "Make shared");
    // The dialog asks first. A cancel keeps the session private.
    assert!(app.read_with(cx, |app, _| app.test_has_modal()));
    app.update_in(cx, |app, window, cx| app.test_close_modal(window, cx));
    cx.run_until_parked();
    assert!(
        rig.store
            .server_sessions(key.server)
            .iter()
            .find(|s| s.id == key.id)
            .unwrap()
            .private
    );
    assert!(shown(cx, "header-private"));
    // Ask again and confirm.
    open_more(cx);
    pick_more(&app, cx, "Make shared");
    let dialog = app
        .read_with(cx, |app, _| app.test_modal_view())
        .expect("a confirm dialog")
        .downcast::<super::dialogs::ConfirmDialog>()
        .expect("a confirm dialog");
    let text = dialog.read_with(cx, |d, _| d.test_text());
    assert!(text.contains("All members"), "{text}");
    assert!(text.contains("cannot undo"), "{text}");
    dialog.update(cx, |_, cx| cx.emit(super::dialogs::DialogEvent::Confirmed));
    let store = rig.store.clone();
    wait_for(cx, "the session is shared", move |_| {
        store
            .server_sessions(key.server)
            .iter()
            .find(|s| s.id == key.id)
            .is_some_and(|s| !s.private)
    });
    // The locks are gone, and the menu has no "Make shared" any more.
    wait_for(cx, "no header lock", |cx| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds("header-private").is_none()
    });
    assert!(!shown(cx, "private-lock"));
    open_more(cx);
    assert!(!more_labels(&app, cx).contains(&"Make shared".to_owned()));
    rig.store.shutdown();
}

#[gpui::test]
async fn the_tree_row_has_a_lock_and_its_menu_makes_the_session_shared(cx: &mut TestAppContext) {
    let (rig, app, cx, key) = start(cx, true);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // The project of the open session is open in the tree.
    wait_for(cx, "the tree row", |cx| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds("tree-thread-Secret plan").is_some()
    });
    wait_for(cx, "the tree lock", |cx| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds("private-lock").is_some()
    });
    let at = cx
        .debug_bounds("tree-thread-Secret plan")
        .expect("the row")
        .center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(
        app.read_with(cx, |app, _| app.test_menu_labels())
            .contains(&"Make shared".to_owned())
    );
    pick_more(&app, cx, "Make shared");
    let dialog = app
        .read_with(cx, |app, _| app.test_modal_view())
        .expect("a confirm dialog")
        .downcast::<super::dialogs::ConfirmDialog>()
        .expect("a confirm dialog");
    dialog.update(cx, |_, cx| cx.emit(super::dialogs::DialogEvent::Confirmed));
    let store = rig.store.clone();
    wait_for(cx, "the session is shared", move |_| {
        store
            .server_sessions(key.server)
            .iter()
            .find(|s| s.id == key.id)
            .is_some_and(|s| !s.private)
    });
    wait_for(cx, "no tree lock", |cx| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds("private-lock").is_none()
    });
    rig.store.shutdown();
}
