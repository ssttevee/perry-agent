//! Headless tests of the find bar and the rows of WI-076. They run the real views with the real
//! client store against the fixture server.

use super::draft_tests::{Rig, wait_for};
use super::session::SessionPane;
use super::shell::PerryApp;
use gpui::{Entity, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;

fn start(cx: &mut TestAppContext) -> (Rig, Entity<PerryApp>, &mut VisualTestContext) {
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
    let key = app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        let server = &snap.servers[0];
        let session = server
            .sessions
            .iter()
            .find(|s| s.title.as_deref() == Some("Fix the build"))
            .expect("the first session");
        SessionKey::new(server.id, session.id)
    });
    app.update_in(cx, |app, window, cx| app.open_session(key, window, cx));
    wait_for(cx, "the rows", |cx| {
        pane(&app, cx).read_with(cx, |p, _| p.transcript().rows.len() >= 2)
    });
    (rig, app, cx)
}

fn pane(app: &Entity<PerryApp>, cx: &mut VisualTestContext) -> Entity<SessionPane> {
    app.read_with(cx, |app, _| app.pane().cloned())
        .expect("the pane")
}

fn find_state(app: &Entity<PerryApp>, cx: &mut VisualTestContext) -> (bool, usize, Option<usize>) {
    pane(app, cx).read_with(cx, |p, _| p.test_find())
}

#[gpui::test]
async fn ctrl_f_opens_enter_moves_and_escape_closes(cx: &mut TestAppContext) {
    let (_rig, app, cx) = start(cx);
    // The focus is in the prompt box.
    pane(&app, cx).update_in(cx, |p, window, cx| p.test_focus_input(window, cx));
    assert!(!find_state(&app, cx).0);
    cx.simulate_keystrokes("secondary-f");
    assert!(find_state(&app, cx).0, "the bar opens");
    assert!(cx.debug_bounds("find-bar").is_some());
    // The query "l" is in "fails", "Please" and "look" (twice) at least.
    pane(&app, cx).update_in(cx, |p, window, cx| p.test_find_query("l", window, cx));
    cx.run_until_parked();
    let (_, count, current) = find_state(&app, cx);
    assert!(count >= 4, "{count}");
    assert_eq!(current, Some(0));
    cx.simulate_keystrokes("enter");
    assert_eq!(find_state(&app, cx).2, Some(1));
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(find_state(&app, cx).2, Some(0));
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(find_state(&app, cx).2, Some(count - 1), "it wraps");
    cx.simulate_keystrokes("escape");
    let (open, count, current) = find_state(&app, cx);
    assert!(!open);
    assert_eq!((count, current), (0, None));
    assert!(cx.debug_bounds("find-bar").is_none());
}

#[gpui::test]
async fn a_query_with_no_match_shows_zero_of_zero(cx: &mut TestAppContext) {
    let (_rig, app, cx) = start(cx);
    pane(&app, cx).update_in(cx, |p, window, cx| p.test_focus_input(window, cx));
    cx.simulate_keystrokes("secondary-f");
    pane(&app, cx).update_in(cx, |p, window, cx| p.test_find_query("zzzqqq", window, cx));
    cx.run_until_parked();
    let (open, count, current) = find_state(&app, cx);
    assert!(open);
    assert_eq!((count, current), (0, None));
}

#[gpui::test]
async fn the_gap_under_a_user_bubble_is_six_pixels(_cx: &mut TestAppContext) {
    assert_eq!(super::session::USER_ACTIONS_GAP, 6.);
}

#[gpui::test]
async fn a_message_with_files_shows_chips_and_not_the_files_block(cx: &mut TestAppContext) {
    let (rig, app, cx) = start(cx);
    let key = pane(&app, cx).read_with(cx, |p, _| p.test_key());
    let workspace = app.read_with(cx, |app, cx| {
        app.test_model()
            .read(cx)
            .snapshot
            .session(key)
            .unwrap()
            .workspace_id
    });
    let store = rig.store.clone();
    let file = super::draft_tests::runtime()
        .block_on(store.upload_attachment(
            key.server,
            workspace,
            "notes.txt",
            "text/plain",
            b"hello".to_vec(),
        ))
        .unwrap();
    super::draft_tests::runtime()
        .block_on(store.send_prompt_with_files(
            key,
            "Read the notes.",
            perry_protocol::PromptBehavior::Prompt,
            Vec::new(),
            vec![file.id.clone()],
        ))
        .unwrap();
    // The chip shows when the user row and its prompt are both known.
    wait_for(cx, "the file chip", |cx| {
        let users = pane(&app, cx).read_with(cx, |p, _| {
            p.transcript()
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| matches!(r, crate::model::transcript::Row::User { .. }))
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
        });
        users.last().is_some_and(|ix| {
            let selector: &'static str = Box::leak(format!("file-chip-{ix}-0").into_boxed_str());
            cx.debug_bounds(selector).is_some()
        })
    });
    // The block "Attached files:" is not in the shown text, so the search does not find it.
    pane(&app, cx).update_in(cx, |p, window, cx| {
        p.test_focus_input(window, cx);
    });
    cx.simulate_keystrokes("secondary-f");
    pane(&app, cx).update_in(cx, |p, window, cx| {
        p.test_find_query("Attached", window, cx)
    });
    cx.run_until_parked();
    assert_eq!(find_state(&app, cx).1, 0);
    rig.store.shutdown();
}

#[cfg(target_os = "macos")]
#[gpui::test]
async fn ctrl_f_also_opens_the_bar_on_macos(cx: &mut TestAppContext) {
    let (_rig, app, cx) = start(cx);
    pane(&app, cx).update_in(cx, |p, window, cx| p.test_focus_input(window, cx));
    cx.simulate_keystrokes("ctrl-f");
    assert!(find_state(&app, cx).0, "Ctrl-F opens the bar");
}

#[gpui::test]
async fn a_click_in_the_transcript_gives_the_pane_the_focus_for_the_find_key(
    cx: &mut TestAppContext,
) {
    let (_rig, app, cx) = start(cx);
    // The focus is not in the pane: it is in the prompt box.
    pane(&app, cx).update_in(cx, |p, window, cx| p.test_focus_input(window, cx));
    let area = cx.debug_bounds("transcript-area").expect("the transcript");
    cx.simulate_click(area.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    let pane_entity = pane(&app, cx);
    let (pane_focus, _) = cx.update(|window, cx| pane_entity.read(cx).focus_for_test(window, cx));
    assert!(pane_focus, "the click focuses the transcript");
    cx.simulate_keystrokes("secondary-f");
    assert!(find_state(&app, cx).0, "the find key opens the bar");
}
