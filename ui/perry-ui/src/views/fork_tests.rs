//! Headless tests of "Fork from here" and "Edit and resend" (WI-064). They run the real views
//! with the real client store against the fixture server (`ui/fixture/src/fork.rs`).

use super::draft_tests::{Rig, runtime, wait_for};
use super::session::SessionPane;
use super::shell::PerryApp;
use crate::model::transcript::Row;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use perry_protocol::rest::CreateSessionRequest;

struct Setup {
    rig: Rig,
    app: Entity<PerryApp>,
    key: SessionKey,
}

fn start(cx: &mut TestAppContext, width: f32) -> (Setup, &mut VisualTestContext) {
    let rig = Rig::start(cx, |_| {});
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(900.)));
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
    let key = app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        let server = &snap.servers[0];
        // The session "Fix the build" has two entries (a user message and a reply).
        let session = server
            .sessions
            .iter()
            .find(|s| s.title.as_deref() == Some("Fix the build"))
            .expect("the first session");
        SessionKey::new(server.id, session.id)
    });
    app.update_in(cx, |app, window, cx| app.open_session(key, window, cx));
    (Setup { rig, app, key }, cx)
}

fn pane(s: &Setup, cx: &mut VisualTestContext) -> Entity<SessionPane> {
    s.app
        .read_with(cx, |app, _| app.pane().cloned())
        .expect("the pane")
}

fn rows(s: &Setup, cx: &mut VisualTestContext) -> Vec<Row> {
    pane(s, cx).read_with(cx, |p, _| p.transcript().rows.clone())
}

/// The user row of the first message has its entry id, and the hover buttons are on screen after
/// the pointer is over the row.
fn hover_first_row(s: &Setup, cx: &mut VisualTestContext) {
    wait_for(cx, "the user row with an entry id", |cx| {
        rows(s, cx).iter().any(|r| {
            matches!(
                r,
                Row::User {
                    entry_id: Some(_),
                    ..
                }
            )
        })
    });
    wait_for(cx, "the row on screen", |cx| {
        cx.debug_bounds("row-0").is_some()
    });
    let bounds = cx.debug_bounds("row-0").unwrap();
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn selected(s: &Setup, cx: &mut VisualTestContext) -> Option<SessionKey> {
    s.app.read_with(cx, |app, _| app.selected)
}

fn session_count(s: &Setup, cx: &mut VisualTestContext) -> usize {
    s.app.read_with(cx, |app, cx| {
        app.test_snapshot(cx).servers[0].sessions.len()
    })
}

#[gpui::test]
async fn fork_from_here_opens_a_new_session_with_an_empty_prompt(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, 1400.);
    let before = session_count(&s, cx);
    hover_first_row(&s, cx);
    click(cx, "fork-here-0");
    wait_for(cx, "the new session", |cx| selected(&s, cx) != Some(s.key));
    let new = selected(&s, cx).unwrap();
    wait_for(cx, "the new session in the list", |cx| {
        session_count(&s, cx) == before + 1
    });
    let snapshot = s.app.read_with(cx, |app, cx| app.test_snapshot(cx));
    let session = snapshot.session(new).unwrap();
    assert_eq!(session.forked_from, Some(s.key.id));
    assert_eq!(session.title.as_deref(), Some("Fork of Fix the build"));
    // The fork is before the first message: the transcript is empty and so is the prompt box.
    wait_for(cx, "the pane of the fork", |cx| {
        pane(&s, cx).read_with(cx, |p, _| p.test_key() == new)
    });
    assert!(rows(&s, cx).is_empty());
    assert_eq!(
        pane(&s, cx).read_with(cx, |p, cx| p.test_prompt_text(cx)),
        ""
    );
    assert!(s.app.read_with(cx, |app, _| app.test_notice()).is_none());
}

#[gpui::test]
async fn edit_and_resend_puts_the_text_in_the_prompt_box(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, 1400.);
    hover_first_row(&s, cx);
    click(cx, "fork-edit-0");
    wait_for(cx, "the new session", |cx| selected(&s, cx) != Some(s.key));
    wait_for(cx, "the text in the prompt box", |cx| {
        pane(&s, cx).read_with(cx, |p, cx| p.test_prompt_text(cx))
            == "The build fails. Please look."
    });
    assert!(rows(&s, cx).is_empty(), "the fork ends before the message");
}

#[gpui::test]
async fn an_entry_that_pi_refuses_shows_an_error_and_keeps_the_session(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, 1400.);
    let before = session_count(&s, cx);
    // The entry `e2` is the reply of the agent. Pi refuses to fork from it.
    pane(&s, cx).update(cx, |p, cx| p.request_fork("e2".into(), false, cx));
    wait_for(cx, "the error", |cx| {
        s.app.read_with(cx, |app, _| app.test_notice().is_some())
    });
    let (text, is_error) = s.app.read_with(cx, |app, _| app.test_notice()).unwrap();
    assert!(is_error);
    assert!(text.contains("cannot fork"), "{text}");
    assert_eq!(selected(&s, cx), Some(s.key));
    assert_eq!(session_count(&s, cx), before);
}

#[gpui::test]
async fn a_worktree_fork_tells_that_uncommitted_changes_stay_behind(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, 1400.);
    // A worktree session of the fixture, with one message.
    let (server, project) = s.rig.project(cx, 0);
    let created = runtime()
        .block_on(s.rig.store.create_session(
            server,
            project,
            CreateSessionRequest {
                mode: perry_protocol::SessionMode::Worktree,
                base_branch: None,
                title: Some("Work".into()),
                model: None,
                prompt: Some("change the file".into()),
                thinking: None,
                client_request_id: None,
            },
        ))
        .unwrap();
    let work = SessionKey::new(server, created.session.id);
    wait_for(cx, "the turn", |_| {
        s.rig.fixture.entry_count(&created.session.id.to_string()) >= 2
    });
    s.app
        .update_in(cx, |app, window, cx| app.open_session(work, window, cx));
    // The reply is long: a tall window keeps the first row on screen.
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(3000.)));
    hover_first_row(&s, cx);
    click(cx, "fork-here-0");
    wait_for(cx, "the new session", |cx| selected(&s, cx) != Some(work));
    let (text, is_error) = s.app.read_with(cx, |app, _| app.test_notice()).unwrap();
    assert!(!is_error);
    assert!(
        text.contains("Uncommitted changes do not come with it"),
        "{text}"
    );
    let new_key = selected(&s, cx).unwrap();
    wait_for(cx, "the new session in the list", |cx| {
        s.app.read_with(cx, |app, cx| {
            app.test_snapshot(cx).session(new_key).is_some()
        })
    });
    let snapshot = s.app.read_with(cx, |app, cx| app.test_snapshot(cx));
    let new = snapshot.session(new_key).unwrap();
    assert!(new.worktree.is_some());
    assert_ne!(
        new.worktree.as_ref().unwrap().id,
        snapshot
            .session(work)
            .unwrap()
            .worktree
            .as_ref()
            .unwrap()
            .id
    );
}

#[gpui::test]
async fn the_actions_show_only_for_messages_with_an_entry_id_at_phone_width(
    cx: &mut TestAppContext,
) {
    let (s, cx) = start(cx, 390.);
    hover_first_row(&s, cx);
    let here = cx.debug_bounds("fork-here-0").expect("Fork from here");
    let edit = cx.debug_bounds("fork-edit-0").expect("Edit and resend");
    // Both buttons fit in the window.
    assert!(here.left() >= gpui::px(0.));
    assert!(edit.right() <= gpui::px(390.), "{edit:?}");
    // A message from a live event has no entry id, so it has no actions.
    pane(&s, cx).update(cx, |p, cx| {
        assert!(p.transcript().rows.iter().all(|r| match r {
            Row::User { entry_id, .. } => entry_id.is_some(),
            _ => true,
        }));
        p.request_fork("e1".into(), false, cx)
    });
}

#[gpui::test]
async fn a_message_sent_in_this_session_gets_its_entry_id_after_the_turn(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, 1400.);
    wait_for(cx, "the first rows", |cx| rows(&s, cx).len() == 2);
    pane(&s, cx).update_in(cx, |p, window, cx| {
        p.test_set_text("one more question", window, cx);
        p.test_send(window, cx);
    });
    // The new message comes from a live event, so it has no id at first. When the turn ends,
    // the pane reads the entries and the message gets its id.
    wait_for(cx, "the id of the new message", |cx| {
        rows(&s, cx).iter().any(|r| {
            matches!(r, Row::User { text, entry_id: Some(_), .. } if text == "one more question")
        })
    });
}

#[test]
fn the_error_text_names_the_cause() {
    use super::fork::fork_error_text;
    use perry_client_core::Error;
    let api = |code: &str| Error::Api {
        status: 409,
        code: code.to_owned(),
        message: "the server text".to_owned(),
    };
    assert_eq!(
        fork_error_text(&api("fork_cancelled")),
        "An extension cancelled the fork."
    );
    assert!(fork_error_text(&api("invalid_entry")).contains("cannot fork"));
    assert!(fork_error_text(&api("runner_outdated")).contains("too old"));
    assert!(fork_error_text(&api("conflict")).contains("the server text"));
    assert!(fork_error_text(&Error::Network("down".into())).contains("down"));
}
