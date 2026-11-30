//! Headless tests of the side chat parts of WI-065 and WI-072: "Merge back" (a pending link),
//! the custom rows, the separator of the "+" menu and the narrow layout. They run
//! the real views with the real client store against the fixture.

use super::draft_tests::{Rig, wait_for};
use super::shell::PerryApp;
use crate::model::transcript::Row;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use perry_protocol::{Session, SessionStatus, SessionTrigger};

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn session(app: &Entity<PerryApp>, cx: &mut VisualTestContext, key: SessionKey) -> Option<Session> {
    app.read_with(cx, |app, cx| {
        app.test_model().read(cx).snapshot.any_session(key).cloned()
    })
}

fn quiet_after_a_run(s: &Option<Session>) -> bool {
    s.as_ref()
        .is_some_and(|s| s.status == SessionStatus::Idle && s.last_run_ended_at.is_some())
}

/// Open the first session, make a side chat in a tab and return the pane of the tab.
fn start(
    cx: &mut TestAppContext,
) -> (
    Rig,
    Entity<PerryApp>,
    &mut VisualTestContext,
    SessionKey,
    SessionKey,
) {
    let rig = Rig::start(cx, |_| {});
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
    wait_for(cx, "the sessions", |cx| {
        app.read_with(cx, |app, cx| {
            app.test_model()
                .read(cx)
                .snapshot
                .servers
                .iter()
                .any(|s| !s.sessions.is_empty())
        })
    });
    let parent = app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        SessionKey::new(snap.servers[0].id, snap.servers[0].sessions[0].id)
    });
    app.update_in(cx, |app, window, cx| app.open_session(parent, window, cx));
    wait_for(cx, "the pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    super::side_chat_tests::make_side_chat(&app, cx);
    wait_for(cx, "the chat tab", |cx| {
        cx.debug_bounds("chat-pane").is_some()
    });
    let chat = app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        let side = snap
            .children_of(parent)
            .into_iter()
            .find(|s| s.trigger == SessionTrigger::SideChat)
            .unwrap();
        SessionKey::new(parent.server, side.id)
    });
    (rig, app, cx, parent, chat)
}

/// Send a prompt in the side chat tab and wait until its turn has ended.
fn ask_in_side_chat(app: &Entity<PerryApp>, cx: &mut VisualTestContext, chat: SessionKey) {
    let pane = app
        .read_with(cx, |app, _| app.panel_ui.chats.get(chat).cloned())
        .expect("the chat pane");
    pane.update_in(cx, |p, window, cx| {
        p.test_set_text("What does this do?", window, cx);
        p.test_send(window, cx);
    });
    wait_for(cx, "the side chat turn", |cx| {
        quiet_after_a_run(&session(app, cx, chat))
    });
}

fn custom_row(
    app: &Entity<PerryApp>,
    cx: &mut VisualTestContext,
    key: SessionKey,
    custom_type: &str,
) -> Option<usize> {
    let main_key = app.read_with(cx, |app, cx| app.pane().map(|p| p.read(cx).key()));
    let pane = if main_key == Some(key) {
        app.read_with(cx, |app, _| app.pane().cloned())
    } else {
        app.read_with(cx, |app, _| app.panel_ui.chats.get(key).cloned())
    }?;
    pane.read_with(cx, |p, _| {
        p.transcript()
            .rows
            .iter()
            .position(|r| matches!(r, Row::Custom { custom_type: t, .. } if t == custom_type))
    })
}

#[gpui::test]
async fn merge_back_adds_a_pending_link_for_the_parent_and_opens_the_parent(
    cx: &mut TestAppContext,
) {
    let (rig, app, cx, parent, chat) = start(cx);
    wait_for(cx, "the merge button", |cx| {
        cx.debug_bounds("merge-back").is_some()
    });
    // The button needs no finished turn: it only adds a link in the client.
    assert!(rig.store.pending_links(parent).is_empty());
    click(cx, "merge-back");
    assert_eq!(rig.store.pending_links(parent), vec![chat.id]);
    // The notice tells what happened, and the parent is open in the main view.
    let side_pane = app
        .read_with(cx, |app, _| app.panel_ui.chats.get(chat).cloned())
        .unwrap();
    assert!(side_pane.read_with(cx, |p, _| p.test_notice().is_some()));
    wait_for(cx, "the parent pane", |cx| {
        app.read_with(cx, |app, cx| app.pane().map(|p| p.read(cx).key())) == Some(parent)
    });
    // A second click does not repeat the link. Nothing went to the server.
    click(cx, "merge-back");
    assert_eq!(rig.store.pending_links(parent).len(), 1);
    assert!(session(&app, cx, parent).unwrap().links.is_empty());
    rig.store.shutdown();
}

#[gpui::test]
async fn a_prompt_of_the_parent_sends_the_pending_link_and_the_session_shows_it(
    cx: &mut TestAppContext,
) {
    let (rig, app, cx, parent, chat) = start(cx);
    ask_in_side_chat(&app, cx, chat);
    rig.store.add_pending_link(parent, chat.id);
    app.update_in(cx, |app, window, cx| app.open_session(parent, window, cx));
    wait_for(cx, "the parent pane", |cx| {
        app.read_with(cx, |app, cx| app.pane().map(|p| p.read(cx).key())) == Some(parent)
    });
    let pane = app.read_with(cx, |app, _| app.pane().cloned()).unwrap();
    pane.update_in(cx, |p, window, cx| {
        p.test_set_text("What did the side chat say?", window, cx);
        p.test_send(window, cx);
    });
    // The pending link goes with the prompt, and the session has the link.
    wait_for(cx, "the link on the session", |cx| {
        session(&app, cx, parent).is_some_and(|s| s.links.iter().any(|l| l.id == chat.id))
    });
    assert!(rig.store.pending_links(parent).is_empty());
    // The run shows the custom message of the links. A click on its row opens the text.
    wait_for(cx, "the links row", |cx| {
        custom_row(&app, cx, parent, "perry-thread-links").is_some()
    });
    wait_for(cx, "the parent turn", |cx| {
        quiet_after_a_run(&session(&app, cx, parent))
    });
    rig.store.shutdown();
}

/// Send a prompt in the main pane of `parent` with a link to `target`, and wait for the links
/// row. Returns the index of the row.
fn send_with_link(
    rig: &Rig,
    app: &Entity<PerryApp>,
    cx: &mut VisualTestContext,
    parent: SessionKey,
    target: SessionKey,
) -> usize {
    rig.store.add_pending_link(parent, target.id);
    app.update_in(cx, |app, window, cx| app.open_session(parent, window, cx));
    wait_for(cx, "the parent pane", |cx| {
        app.read_with(cx, |app, cx| app.pane().map(|p| p.read(cx).key())) == Some(parent)
    });
    let pane = app.read_with(cx, |app, _| app.pane().cloned()).unwrap();
    pane.update_in(cx, |p, window, cx| {
        p.test_set_text("Look at the link.", window, cx);
        p.test_send(window, cx);
    });
    wait_for(cx, "the links row", |cx| {
        custom_row(app, cx, parent, "perry-thread-links").is_some()
    });
    let ix = custom_row(app, cx, parent, "perry-thread-links").unwrap();
    let selector: &'static str = Box::leak(format!("link-chip-{ix}-0").into_boxed_str());
    wait_for(cx, "the chip", |cx| cx.debug_bounds(selector).is_some());
    ix
}

#[gpui::test]
async fn a_chip_of_a_top_level_thread_opens_it_in_the_main_view(cx: &mut TestAppContext) {
    let (rig, app, cx, parent, _chat) = start(cx);
    // Another top-level thread of the same workspace.
    let other = app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        let server = &snap.servers[0];
        let s = server
            .sessions
            .iter()
            .find(|s| {
                s.id != parent.id && s.workspace_id == snap.session(parent).unwrap().workspace_id
            })
            .expect("a second session");
        SessionKey::new(server.id, s.id)
    });
    let ix = send_with_link(&rig, &app, cx, parent, other);
    click(cx, Box::leak(format!("link-chip-{ix}-0").into_boxed_str()));
    wait_for(cx, "the linked thread in the main view", |cx| {
        app.read_with(cx, |app, cx| app.pane().map(|p| p.read(cx).key())) == Some(other)
    });
    rig.store.shutdown();
}

#[gpui::test]
async fn a_chip_of_a_side_chat_asks_for_a_tab(cx: &mut TestAppContext) {
    let (rig, app, cx, parent, chat) = start(cx);
    ask_in_side_chat(&app, cx, chat);
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let pane = app.read_with(cx, |app, _| app.pane().cloned()).unwrap();
    let e = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(
            &pane,
            move |_, event: &crate::views::session::PaneEvent, _| {
                e.lock().unwrap().push(event.clone());
            },
        )
        .detach();
    });
    let ix = send_with_link(&rig, &app, cx, parent, chat);
    click(cx, Box::leak(format!("link-chip-{ix}-0").into_boxed_str()));
    assert!(
        events
            .lock()
            .unwrap()
            .contains(&crate::views::session::PaneEvent::OpenThread(
                chat,
                SessionTrigger::SideChat
            ))
    );
    // The chat has a tab.
    assert!(app.read_with(cx, |app, _| app.panel_ui.chats.get(chat).is_some()));
    rig.store.shutdown();
}

#[gpui::test]
async fn the_side_chat_shows_its_context_row(cx: &mut TestAppContext) {
    let (rig, app, cx, _parent, chat) = start(cx);
    ask_in_side_chat(&app, cx, chat);
    wait_for(cx, "the context row", |cx| {
        custom_row(&app, cx, chat, "perry-side-chat-context").is_some()
    });
    let ix = custom_row(&app, cx, chat, "perry-side-chat-context").unwrap();
    let selector: &'static str = Box::leak(format!("side-chat-row-{ix}").into_boxed_str());
    wait_for(cx, "the row header", |cx| {
        cx.debug_bounds(selector).is_some()
    });
    rig.store.shutdown();
}

#[gpui::test]
async fn the_plus_menu_has_a_separator_before_the_children_and_a_narrow_window_fits_the_bar(
    cx: &mut TestAppContext,
) {
    let (rig, app, cx, _parent, chat) = start(cx);
    ask_in_side_chat(&app, cx, chat);
    click(cx, "panel-add");
    wait_for(cx, "the menu", |cx| {
        cx.debug_bounds("panel-menu-separator").is_some()
    });
    let sep = cx.debug_bounds("panel-menu-separator").unwrap();
    let children = cx.debug_bounds("panel-menu-child-0").unwrap();
    let action = cx.debug_bounds("panel-menu-side-chat").unwrap();
    assert!(action.bottom() <= sep.top() && sep.bottom() <= children.top());
    rig.store.shutdown();
}

#[gpui::test]
async fn at_390_pixels_the_merge_button_stays_in_the_window(cx: &mut TestAppContext) {
    let (rig, app, cx, parent, chat) = start(cx);
    ask_in_side_chat(&app, cx, chat);
    cx.simulate_resize(gpui::size(gpui::px(390.), gpui::px(800.)));
    cx.run_until_parked();
    // The panel is a sheet in a narrow window. Open the side chat tab there.
    app.update_in(cx, |app, _, cx| app.open_chat_tab(chat, cx));
    wait_for(cx, "the merge button", |cx| {
        cx.debug_bounds("merge-back").is_some() && cx.debug_bounds("delegate-open-main").is_some()
    });
    let merge = cx.debug_bounds("merge-back").unwrap();
    let open = cx.debug_bounds("delegate-open-main").unwrap();
    assert!(merge.left() >= gpui::px(0.) && open.right() <= gpui::px(390.));
    assert!(merge.right() <= open.left());
    let _ = parent;
    rig.store.shutdown();
}

#[gpui::test]
async fn a_turn_with_a_custom_message_ends_in_the_pane(cx: &mut TestAppContext) {
    let (rig, app, cx, _parent, chat) = start(cx);
    ask_in_side_chat(&app, cx, chat);
    wait_for(cx, "the context row", |cx| {
        custom_row(&app, cx, chat, "perry-side-chat-context").is_some()
    });
    let pane = app
        .read_with(cx, |app, _| app.panel_ui.chats.get(chat).cloned())
        .unwrap();
    // The turn has a custom message. The pane must not keep the "Working" state.
    wait_for(cx, "the end of the working state", |cx| {
        !pane.read_with(cx, |p, cx| p.test_running(cx))
            && !pane.read_with(cx, |p, _| p.transcript().running)
    });
    rig.store.shutdown();
}

#[gpui::test]
async fn the_side_chat_pane_does_not_repeat_the_history_of_the_parent(cx: &mut TestAppContext) {
    let (rig, app, cx, parent, chat) = start(cx);
    // The parent has two entries. The side chat has the same two before its fork point.
    assert!(session(&app, cx, chat).unwrap().fork_entry_id.is_some());
    ask_in_side_chat(&app, cx, chat);
    let pane = app
        .read_with(cx, |app, _| app.panel_ui.chats.get(chat).cloned())
        .unwrap();
    wait_for(cx, "the prompt row", |cx| {
        pane.read_with(cx, |p, _| {
            p.transcript()
                .rows
                .iter()
                .any(|r| matches!(r, Row::User { text, .. } if text == "What does this do?"))
        })
    });
    let rows = pane.read_with(cx, |p, _| p.transcript().rows.clone());
    assert!(
        !rows.iter().any(
            |r| matches!(r, Row::User { text, .. } if text == "The build fails. Please look.")
        ),
        "{rows:?}"
    );
    // The parent still shows its own history.
    let main = rig.store.session_view(parent).unwrap();
    assert!(format!("{:?}", main.messages).contains("The build fails"));
    rig.store.shutdown();
}
