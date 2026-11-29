//! Headless tests of the side chat tab, the children tab and the child count of the card. They
//! run the real views with the real client store against the fixture server. The fixture makes
//! a side chat that copies the transcript of its parent.

use super::draft_tests::{Rig, runtime, wait_for};
use super::shell::PerryApp;
use crate::model::mailbox::{WorkspaceKey, build_mailbox};
use crate::model::panel::PanelTab;
use crate::model::transcript::Row;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use perry_protocol::{PromptBehavior, SessionTrigger};

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

/// Start the fixture and open the first session in a wide window.
fn start(cx: &mut TestAppContext) -> (Rig, Entity<PerryApp>, &mut VisualTestContext, SessionKey) {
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
    (rig, app, cx, parent)
}

/// The side chats of a session in the snapshot.
fn side_chats(
    app: &Entity<PerryApp>,
    cx: &mut VisualTestContext,
    parent: SessionKey,
) -> Vec<SessionKey> {
    app.read_with(cx, |app, cx| {
        app.test_model()
            .read(cx)
            .snapshot
            .children_of(parent)
            .into_iter()
            .filter(|s| s.trigger == SessionTrigger::SideChat)
            .map(|s| SessionKey::new(parent.server, s.id))
            .collect()
    })
}

#[gpui::test]
async fn the_side_chat_button_opens_a_tab_that_takes_prompts_and_moves_to_the_main_view(
    cx: &mut TestAppContext,
) {
    let (rig, app, cx, parent) = start(cx);

    // The button makes a side chat and shows it in a `chat:` tab of the panel.
    wait_for(cx, "the side chat button", |cx| {
        cx.debug_bounds("side-chat-button").is_some()
    });
    click(cx, "side-chat-button");
    wait_for(cx, "the chat tab", |cx| {
        cx.debug_bounds("chat-pane").is_some()
    });
    let chat = side_chats(&app, cx, parent)[0];
    app.read_with(cx, |app, _| {
        assert!(app.panel().is_open());
        assert_eq!(
            app.panel().session(parent).unwrap().active,
            Some(PanelTab::Chat(chat))
        );
    });

    // The tab has a prompt box and the bar. A prompt in the tab goes to the side chat only.
    assert!(cx.debug_bounds("delegate-open-main").is_some());
    let pane = app
        .read_with(cx, |app, _| app.panel_ui.chats.get(chat).cloned())
        .expect("the chat pane");
    pane.update_in(cx, |p, window, cx| {
        p.test_set_text("What does this do?", window, cx);
        p.test_send(window, cx);
    });
    wait_for(cx, "the prompt in the side chat", |cx| {
        pane.read_with(cx, |p, _| {
            p.transcript()
                .rows
                .iter()
                .any(|r| matches!(r, Row::User { text, .. } if text == "What does this do?"))
        })
    });
    assert_eq!(
        pane.read_with(cx, |p, cx| p.test_prompt_text(cx)),
        "",
        "the text is gone after the send"
    );
    let parent_view = rig.store.session_view(parent).expect("the parent view");
    assert!(
        !format!("{:?}", parent_view.messages).contains("What does this do?"),
        "the parent does not get the prompt"
    );

    // Unsent text goes with the chat to the main view. The tab closes.
    pane.update_in(cx, |p, window, cx| {
        p.test_set_text("draft text", window, cx)
    });
    click(cx, "delegate-open-main");
    wait_for(cx, "the main view", |cx| {
        app.read_with(cx, |app, cx| {
            app.pane().map(|p| p.read(cx).key()) == Some(chat)
        })
    });
    app.read_with(cx, |app, cx| {
        assert!(app.panel_ui.chats.get(chat).is_none());
        assert!(
            !app.panel()
                .session(parent)
                .unwrap()
                .tabs
                .contains(&PanelTab::Chat(chat))
        );
        let main = app.pane().unwrap().read(cx);
        assert_eq!(main.test_prompt_text(cx), "draft text");
    });
    // A side chat has no Archive in the main view, and it links to its parent. It has no
    // "Side chat" button (a child has no children).
    wait_for(cx, "the header", |cx| {
        cx.debug_bounds("open-parent").is_some()
    });
    assert!(cx.debug_bounds("archive").is_none());
    assert!(cx.debug_bounds("side-chat-button").is_none());
    click(cx, "open-parent");
    wait_for(cx, "the parent", |cx| {
        app.read_with(cx, |app, cx| {
            app.pane().map(|p| p.read(cx).key()) == Some(parent)
        })
    });
    wait_for(cx, "the parent header", |cx| {
        cx.debug_bounds("archive").is_some()
    });
    rig.store.shutdown();
}

#[gpui::test]
async fn the_children_tab_lists_both_kinds_and_the_card_counts_them(cx: &mut TestAppContext) {
    let (rig, app, cx, parent) = start(cx);
    // A delegate (a prompt with the word `delegate`) and a side chat.
    runtime()
        .block_on(rig.store.send_prompt(
            parent,
            "please delegate this",
            PromptBehavior::Prompt,
            vec![],
        ))
        .unwrap();
    wait_for(cx, "the delegate", |cx| {
        app.read_with(cx, |app, cx| {
            !app.test_model()
                .read(cx)
                .snapshot
                .delegates_of(parent)
                .is_empty()
        })
    });
    wait_for(cx, "the side chat button", |cx| {
        cx.debug_bounds("side-chat-button").is_some()
    });
    click(cx, "side-chat-button");
    wait_for(cx, "the chat tab", |cx| {
        cx.debug_bounds("chat-pane").is_some()
    });
    let chat = side_chats(&app, cx, parent)[0];
    let delegate = app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        SessionKey::new(parent.server, snap.delegates_of(parent)[0].id)
    });

    // The card of the parent shows the count of the server: both children.
    wait_for(cx, "the child count", |cx| {
        app.read_with(cx, |app, cx| {
            app.test_model()
                .read(cx)
                .snapshot
                .session(parent)
                .is_some_and(|s| s.child_count == 2)
        })
    });
    let snap = app.read_with(cx, |app, cx| app.test_model().read(cx).snapshot.clone());
    let workspace = snap.session(parent).unwrap().workspace_id;
    let mailbox = build_mailbox(
        &snap,
        WorkspaceKey {
            server: parent.server,
            workspace,
        },
        &[],
        crate::host::system_now_ms() as i64,
    );
    let rows: Vec<_> = mailbox
        .active
        .iter()
        .chain(&mailbox.working)
        .chain(&mailbox.settled)
        .collect();
    assert!(rows.iter().all(|r| r.key != chat && r.key != delegate));
    assert_eq!(rows.iter().find(|r| r.key == parent).unwrap().children, 2);

    // The "+" menu opens the children tab. It has one row for each kind, newest first: the
    // side chat, then the delegate.
    click(cx, "panel-add");
    wait_for(cx, "the menu", |cx| {
        cx.debug_bounds("panel-menu-children").is_some()
    });
    click(cx, "panel-menu-children");
    wait_for(cx, "the children list", |cx| {
        cx.debug_bounds("child-row-1").is_some()
    });
    app.read_with(cx, |app, _| {
        assert_eq!(
            app.panel().session(parent).unwrap().active,
            Some(PanelTab::Children)
        );
    });
    assert!(cx.debug_bounds("child-row-2").is_none());

    // A click on a row opens the child in the tab of its kind.
    click(cx, "child-row-1");
    wait_for(cx, "the delegate tab", |cx| {
        cx.debug_bounds("delegate-pane").is_some()
    });
    app.read_with(cx, |app, _| {
        let tabs = app.panel().session(parent).unwrap();
        assert_eq!(tabs.active, Some(PanelTab::Delegate(delegate)));
        assert!(tabs.tabs.contains(&PanelTab::Children));
    });
    // The menu can open the children tab again (it is open already: it becomes active).
    click(cx, "panel-add");
    wait_for(cx, "the menu", |cx| {
        cx.debug_bounds("panel-menu-children").is_some()
    });
    click(cx, "panel-menu-children");
    wait_for(cx, "the children list", |cx| {
        cx.debug_bounds("child-row-0").is_some()
    });
    click(cx, "child-row-0");
    wait_for(cx, "the chat tab", |cx| {
        cx.debug_bounds("chat-pane").is_some()
    });
    app.read_with(cx, |app, _| {
        assert_eq!(
            app.panel().session(parent).unwrap().active,
            Some(PanelTab::Chat(chat))
        );
    });
    rig.store.shutdown();
}
