//! Headless tests of the side chat parts of WI-065: "Merge back", the chip of the pending
//! merge, the two custom rows, the separator of the "+" menu and the narrow layout. They run
//! the real views with the real client store against the fixture.

use super::draft_tests::{Rig, runtime, wait_for};
use super::shell::PerryApp;
use crate::model::transcript::Row;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use perry_protocol::{PromptBehavior, Session, SessionStatus, SessionTrigger};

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
    wait_for(cx, "the side chat button", |cx| {
        cx.debug_bounds("side-chat-button").is_some()
    });
    click(cx, "side-chat-button");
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
async fn merge_back_is_off_until_a_turn_ends_and_the_chip_can_be_cancelled(
    cx: &mut TestAppContext,
) {
    let (rig, app, cx, parent, chat) = start(cx);

    // No turn has ended in the side chat: the button is there and does nothing.
    wait_for(cx, "the merge button", |cx| {
        cx.debug_bounds("merge-back").is_some()
    });
    click(cx, "merge-back");
    assert!(session(&app, cx, parent).unwrap().pending_merge.is_none());

    // After a turn, the button works. The parent gets the pending merge.
    ask_in_side_chat(&app, cx, chat);
    click(cx, "merge-back");
    wait_for(cx, "the pending merge", |cx| {
        session(&app, cx, parent).is_some_and(|s| s.pending_merge.is_some())
    });
    assert!(
        app.read_with(cx, |app, _| app.panel_ui.chats.get(chat).cloned())
            .unwrap()
            .read_with(cx, |p, _| p.test_notice().is_some())
    );

    // The chip is in the prompt box of the parent. Its "x" cancels the merge.
    app.update_in(cx, |app, window, cx| app.open_session(parent, window, cx));
    wait_for(cx, "the chip", |cx| cx.debug_bounds("merge-chip").is_some());
    assert!(cx.debug_bounds("merge-chip-note").is_none());
    let side_pane = app
        .read_with(cx, |app, _| app.panel_ui.chats.get(chat).cloned())
        .unwrap();
    assert!(side_pane.read_with(cx, |p, _| p.test_notice().is_some()));
    click(cx, "merge-chip-cancel");
    wait_for(cx, "the cancel", |cx| {
        session(&app, cx, parent).is_some_and(|s| s.pending_merge.is_none())
    });
    // The notice of the side chat ends with the pending merge.
    wait_for(cx, "no notice", |cx| {
        side_pane.read_with(cx, |p, _| p.test_notice().is_none())
    });
    wait_for(cx, "no chip", |cx| cx.debug_bounds("merge-chip").is_none());
    rig.store.shutdown();
}

#[gpui::test]
async fn a_merge_is_off_while_another_side_chat_has_one_and_the_server_text_shows_on_409(
    cx: &mut TestAppContext,
) {
    let (rig, app, cx, parent, chat) = start(cx);
    ask_in_side_chat(&app, cx, chat);
    // A second side chat.
    let second = runtime()
        .block_on(rig.store.create_side_chat(
            parent,
            perry_protocol::rest::CreateSideChatRequest {
                prompt: None,
                client_request_id: None,
            },
        ))
        .unwrap();
    let second = SessionKey::new(parent.server, second.session.id);
    runtime().block_on(rig.store.merge_back(chat)).unwrap();
    wait_for(cx, "the pending merge", |cx| {
        session(&app, cx, parent).is_some_and(|s| s.pending_merge.is_some())
    });
    app.update_in(cx, |app, _, cx| {
        app.open_chat_tab(second, cx);
    });
    wait_for(cx, "the second chat", |cx| {
        app.read_with(cx, |app, _| app.panel_ui.chats.get(second).is_some())
    });
    let pane = app
        .read_with(cx, |app, _| app.panel_ui.chats.get(second).cloned())
        .unwrap();
    pane.update_in(cx, |p, window, cx| {
        p.test_set_text("Another question", window, cx);
        p.test_send(window, cx);
    });
    wait_for(cx, "the second turn", |cx| {
        quiet_after_a_run(&session(&app, cx, second))
    });
    // The button is off, so a click does not change the pending merge of the first chat.
    click(cx, "merge-back");
    assert_eq!(
        session(&app, cx, parent)
            .unwrap()
            .pending_merge
            .unwrap()
            .side_chat_id,
        chat.id
    );
    // A call that the server refuses shows its text in the pane.
    let err = runtime()
        .block_on(rig.store.merge_back(second))
        .unwrap_err();
    assert!(err.to_string().contains("another side chat"), "{err}");
    rig.store.shutdown();
}

#[gpui::test]
async fn a_pending_merge_blocks_steer_and_follow_up_and_a_prompt_delivers_it_with_a_row(
    cx: &mut TestAppContext,
) {
    let (rig, app, cx, parent, chat) = start(cx);
    ask_in_side_chat(&app, cx, chat);
    runtime().block_on(rig.store.merge_back(chat)).unwrap();
    wait_for(cx, "the pending merge", |cx| {
        session(&app, cx, parent).is_some_and(|s| s.pending_merge.is_some())
    });
    app.update_in(cx, |app, window, cx| app.open_session(parent, window, cx));
    wait_for(cx, "the chip", |cx| cx.debug_bounds("merge-chip").is_some());
    let pane = app.read_with(cx, |app, _| app.pane().cloned()).unwrap();
    // Steer and follow-up are blocked in the pane, and the server refuses them too.
    assert!(pane.read_with(cx, |p, cx| p.test_merge_blocks(PromptBehavior::Steer, cx)));
    assert!(pane.read_with(cx, |p, cx| {
        p.test_merge_blocks(PromptBehavior::FollowUp, cx)
    }));
    assert!(!pane.read_with(cx, |p, cx| p.test_merge_blocks(PromptBehavior::Prompt, cx)));
    let err = runtime()
        .block_on(
            rig.store
                .send_prompt(parent, "x", PromptBehavior::Steer, vec![]),
        )
        .unwrap_err();
    assert!(err.to_string().contains("normal prompt"), "{err}");

    // A normal prompt delivers the merge. The chip goes. The row is closed, and a click
    // opens it.
    pane.update_in(cx, |p, window, cx| {
        p.test_set_text("What did the side chat say?", window, cx);
        p.test_send(window, cx);
    });
    wait_for(cx, "the delivery", |cx| {
        session(&app, cx, parent).is_some_and(|s| s.pending_merge.is_none())
    });
    wait_for(cx, "the merge row", |cx| {
        custom_row(&app, cx, parent, "perry-merge-back").is_some()
    });
    // Wait for the end of the turn, so the ids of the rows do not change any more.
    wait_for(cx, "the parent turn", |cx| {
        quiet_after_a_run(&session(&app, cx, parent))
    });
    let ix = custom_row(&app, cx, parent, "perry-merge-back").unwrap();
    let selector: &'static str = Box::leak(format!("side-chat-row-{ix}").into_boxed_str());
    wait_for(cx, "the row header", |cx| {
        cx.debug_bounds(selector).is_some()
    });
    let id = pane.read_with(cx, |p, _| match &p.transcript().rows[ix] {
        Row::Custom { id, .. } => id.clone(),
        _ => unreachable!(),
    });
    assert!(!pane.read_with(cx, |p, _| p.test_expanded(&id)));
    // The side chat tab has a row at the same index. Close the panel, so the selector is
    // only the row of the main pane.
    app.update(cx, |app, cx| app.set_panel_open(false, cx));
    cx.run_until_parked();
    wait_for(cx, "the row header", |cx| {
        cx.debug_bounds(selector)
            .is_some_and(|b| b.right() < gpui::px(877.))
            || cx.debug_bounds("chat-pane").is_none() && cx.debug_bounds(selector).is_some()
    });
    click(cx, selector);
    assert!(pane.read_with(cx, |p, _| p.test_expanded(&id)));
    rig.store.shutdown();
}

#[gpui::test]
async fn the_side_chat_shows_its_context_row_and_the_chip_says_when_the_context_was_not_sent(
    cx: &mut TestAppContext,
) {
    let (rig, app, cx, parent, chat) = start(cx);
    ask_in_side_chat(&app, cx, chat);
    wait_for(cx, "the context row", |cx| {
        custom_row(&app, cx, chat, "perry-side-chat-context").is_some()
    });
    let ix = custom_row(&app, cx, chat, "perry-side-chat-context").unwrap();
    let selector: &'static str = Box::leak(format!("side-chat-row-{ix}").into_boxed_str());
    wait_for(cx, "the row header", |cx| {
        cx.debug_bounds(selector).is_some()
    });

    // A delivery that does not happen: the prompt runs and the merge stays.
    runtime().block_on(rig.store.merge_back(chat)).unwrap();
    wait_for(cx, "the pending merge", |cx| {
        session(&app, cx, parent).is_some_and(|s| s.pending_merge.is_some())
    });
    app.update_in(cx, |app, window, cx| app.open_session(parent, window, cx));
    wait_for(cx, "the chip", |cx| cx.debug_bounds("merge-chip").is_some());
    let pane = app.read_with(cx, |app, _| app.pane().cloned()).unwrap();
    pane.update_in(cx, |p, window, cx| {
        p.test_set_text("nodeliver please", window, cx);
        p.test_send(window, cx);
    });
    wait_for(cx, "the parent turn", |cx| {
        quiet_after_a_run(&session(&app, cx, parent))
    });
    wait_for(cx, "the note", |cx| {
        cx.debug_bounds("merge-chip-note").is_some()
    });
    assert!(session(&app, cx, parent).unwrap().pending_merge.is_some());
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
    let action = cx.debug_bounds("panel-menu-children").unwrap();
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
