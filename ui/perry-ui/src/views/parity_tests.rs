//! Headless tests of the pi parity features in the session view (WI-061). They run the real
//! views with the real client store against the fixture server (`ui/fixture/src/parity.rs`).

use super::draft_tests::{Rig, wait_for};
use super::session::SessionPane;
use super::shell::PerryApp;
use crate::host::{Host, HostGlobal};
use crate::model::transcript::Row;
use futures::future::LocalBoxFuture;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::{ClientStore, ServerId, SessionKey};
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// A host that keeps the files that the app saves.
#[derive(Default)]
struct SaveHost {
    saved: RefCell<Vec<(String, usize)>>,
}

impl Host for Rc<SaveHost> {
    fn sign_in(
        &self,
        _: ClientStore,
        _: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn open_url(&self, _: &str) {}
    fn save_file(&self, name: &str, _: &str, bytes: Vec<u8>) -> Result<String, String> {
        self.saved.borrow_mut().push((name.to_owned(), bytes.len()));
        Ok(format!("Saved {name}"))
    }
}

struct Setup {
    rig: Rig,
    pane: Entity<SessionPane>,
    host: Rc<SaveHost>,
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

/// Start the fixture, open the first session in a window of `width` pixels.
fn start(cx: &mut TestAppContext, width: f32) -> (Setup, Entity<PerryApp>, &mut VisualTestContext) {
    let rig = Rig::start(cx, |_| {});
    let host = Rc::new(SaveHost::default());
    let for_global = host.clone();
    cx.update(|cx| cx.set_global(HostGlobal(Rc::new(for_global))));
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
        SessionKey::new(snap.servers[0].id, snap.servers[0].sessions[0].id)
    });
    app.update_in(cx, |app, window, cx| app.open_session(key, window, cx));
    wait_for(cx, "the pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    let pane = app
        .read_with(cx, |app, _| app.pane().cloned())
        .expect("the pane");
    pane.update_in(cx, |p, window, cx| p.test_focus_input(window, cx));
    (Setup { rig, pane, host }, app, cx)
}

fn set_text(s: &Setup, cx: &mut VisualTestContext, text: &str) {
    s.pane
        .update_in(cx, |p, window, cx| p.test_set_text(text, window, cx));
    cx.run_until_parked();
}

fn send(s: &Setup, cx: &mut VisualTestContext, text: &str) {
    s.pane.update_in(cx, |p, window, cx| {
        p.test_set_text(text, window, cx);
        p.test_send(window, cx);
    });
    cx.run_until_parked();
}

fn rows(s: &Setup, cx: &mut VisualTestContext) -> Vec<Row> {
    s.pane.read_with(cx, |p, _| p.transcript().rows.clone())
}

fn text(s: &Setup, cx: &mut VisualTestContext) -> String {
    s.pane.read_with(cx, |p, cx| p.test_prompt_text(cx))
}

fn calls(s: &Setup) -> Vec<(String, Value)> {
    s.rig.fixture.parity_calls()
}

fn has_call(s: &Setup, call: &str) -> bool {
    calls(s).iter().any(|(c, _)| c == call)
}

#[gpui::test]
async fn the_slash_menu_filters_picks_and_closes_with_escape(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    set_text(&s, cx, "/");
    wait_for(cx, "the commands", |cx| {
        s.pane.read_with(cx, |p, _| p.test_menu_loaded())
    });
    assert!(cx.debug_bounds("command-menu").is_some());
    // Five Perry actions and four commands of the fixture.
    assert_eq!(s.pane.read_with(cx, |p, _| p.test_menu().items().len()), 9);

    // The filter keeps "reload" and "review". Down moves to "review". Enter fills the text.
    set_text(&s, cx, "/re");
    let names: Vec<String> = s.pane.read_with(cx, |p, _| {
        p.test_menu().items().into_iter().map(|i| i.name).collect()
    });
    assert_eq!(names, ["reload", "review"]);
    cx.simulate_keystrokes("down");
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&s, cx), "/review ");
    assert!(cx.debug_bounds("command-menu").is_none(), "the menu closes");
    assert!(
        !has_call(&s, "POST prompt (queued)"),
        "Enter did not send the text"
    );

    // Escape closes the menu and keeps the text.
    set_text(&s, cx, "/co");
    assert!(cx.debug_bounds("command-menu").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("command-menu").is_none());
    assert_eq!(text(&s, cx), "/co");

    // A click on an action runs it: `/compact` calls the compact endpoint.
    set_text(&s, cx, "/comp");
    click(cx, "command-item-0");
    wait_for(cx, "the compact call", |_| has_call(&s, "POST compact"));
    assert_eq!(text(&s, cx), "");
}

#[gpui::test]
async fn a_bang_runs_a_shell_command_with_a_live_row(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    send(&s, cx, "!ls");
    wait_for(cx, "the output row", |cx| {
        rows(&s, cx).iter().any(|r| {
            matches!(r, Row::Bash { command, output, .. }
                if command == "ls" && output == "file-a\nfile-b\n")
        })
    });
    let bash = calls(&s)
        .into_iter()
        .find(|(c, _)| c == "POST bash")
        .unwrap()
        .1;
    assert_eq!(bash["command"], "ls");
    assert_eq!(bash["exclude_from_context"], false);
    wait_for(cx, "the empty box", |cx| text(&s, cx).is_empty());
    send(&s, cx, "!!pwd");
    wait_for(cx, "the second call", |_| {
        calls(&s)
            .iter()
            .any(|(c, b)| c == "POST bash" && b["exclude_from_context"] == true)
    });
}

#[gpui::test]
async fn a_long_command_shows_a_live_row_that_stops(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    send(&s, cx, "!sleep 30");
    wait_for(cx, "the live row", |cx| {
        rows(&s, cx)
            .iter()
            .any(|r| matches!(r, Row::LiveBash { output } if output.contains("waiting")))
    });
    click(cx, "stop-bash");
    wait_for(cx, "the stop call", |_| has_call(&s, "POST bash/abort"));
    wait_for(cx, "the end of the row", |cx| {
        let rows = rows(&s, cx);
        !rows.iter().any(|r| matches!(r, Row::LiveBash { .. }))
            && rows.iter().any(|r| matches!(r, Row::Bash { .. }))
    });
}

#[gpui::test]
async fn alt_enter_steers_and_clear_brings_the_queue_back(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    // The word "ask" keeps the fixture turn open, so the session runs.
    send(&s, cx, "please ask me");
    wait_for(cx, "a running session", |cx| {
        s.pane.read_with(cx, |p, cx| p.test_running(cx))
    });
    set_text(&s, cx, "steer one");
    cx.simulate_keystrokes("alt-enter");
    wait_for(cx, "the steer call", |_| {
        calls(&s)
            .iter()
            .any(|(c, b)| c == "POST prompt (queued)" && b["behavior"] == "steer")
    });
    // Enter queues a follow-up, as before.
    // The pane ignores a send while the steer call runs. Send again until the call is there.
    let follow_up = || {
        calls(&s)
            .iter()
            .any(|(c, b)| c == "POST prompt (queued)" && b["behavior"] == "follow_up")
    };
    for _ in 0..100 {
        if follow_up() {
            break;
        }
        send(&s, cx, "follow one");
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
    }
    wait_for(cx, "the follow-up call", |_| follow_up());
    wait_for(cx, "the queue cards", |cx| {
        cx.debug_bounds("queue-cards").is_some()
    });
    // "Clear" puts the texts back before the draft.
    set_text(&s, cx, "draft");
    click(cx, "queue-clear");
    wait_for(cx, "the texts in the box", |cx| {
        text(&s, cx) == "steer one\n\nfollow one\n\ndraft"
    });
    wait_for(cx, "no queue cards", |cx| {
        cx.debug_bounds("queue-cards").is_none()
    });
}

#[gpui::test]
async fn compaction_shows_a_status_row_and_a_collapsed_summary(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    s.rig.fixture.set_compact_hold(true);
    send(&s, cx, "/compact");
    wait_for(cx, "the compacting row", |cx| {
        rows(&s, cx)
            .iter()
            .any(|r| matches!(r, Row::Compacting { .. }))
            && cx.debug_bounds("compacting-row").is_some()
    });
    s.rig.fixture.set_compact_hold(false);
    wait_for(cx, "the summary row", |cx| {
        let rows = rows(&s, cx);
        rows.iter().any(|r| matches!(r, Row::Compaction { .. }))
            && !rows.iter().any(|r| matches!(r, Row::Compacting { .. }))
    });
    let id = rows(&s, cx)
        .into_iter()
        .find_map(|r| match r {
            Row::Compaction { id, summary, .. } => {
                assert!(summary.contains("The user asked"));
                Some(id)
            }
            _ => None,
        })
        .unwrap();
    assert!(!s.pane.read_with(cx, |p, _| p.test_expanded(&id)));
    let selector: &'static str = Box::leak(format!("summary:{id}").into_boxed_str());
    click(cx, selector);
    assert!(s.pane.read_with(cx, |p, _| p.test_expanded(&id)));
}

#[gpui::test]
async fn a_custom_message_shows_with_its_type_and_a_hidden_one_does_not(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    send(&s, cx, "make a custom message");
    wait_for(cx, "the custom row", |cx| {
        rows(&s, cx).iter().any(|r| matches!(r, Row::Custom { .. }))
    });
    let customs: Vec<(String, String)> = rows(&s, cx)
        .into_iter()
        .filter_map(|r| match r {
            Row::Custom {
                custom_type,
                blocks,
                ..
            } => Some((custom_type, blocks[0].plain().to_owned())),
            _ => None,
        })
        .collect();
    assert_eq!(
        customs,
        [("note".to_owned(), "Hello from an extension".to_owned())]
    );
    let ix = rows(&s, cx)
        .iter()
        .position(|r| matches!(r, Row::Custom { .. }))
        .unwrap();
    let selector: &'static str = Box::leak(format!("custom-row-{ix}").into_boxed_str());
    wait_for(cx, "the row on screen", |cx| {
        cx.debug_bounds(selector).is_some()
    });
}

#[gpui::test]
async fn extensions_show_a_toast_a_chip_a_widget_and_an_error(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    send(&s, cx, "notify me, exterror");
    wait_for(cx, "the toast", |cx| cx.debug_bounds("toast").is_some());
    let toasts = s.pane.read_with(cx, |p, _| p.test_toasts().to_vec());
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts[0].message, "Build finished");
    wait_for(cx, "the chip and the widget", |cx| {
        cx.debug_bounds("status-build").is_some() && cx.debug_bounds("widget-todo").is_some()
    });
    wait_for(cx, "the error row", |cx| {
        rows(&s, cx)
            .iter()
            .any(|r| matches!(r, Row::ExtensionError { text, .. } if text.contains("lint failed")))
            && cx.debug_bounds("extension-error-row").is_some()
    });
    // The toast goes away after a while, and it does not come back.
    cx.executor().advance_clock(Duration::from_secs(9));
    cx.run_until_parked();
    assert!(s.pane.read_with(cx, |p, _| p.test_toasts().is_empty()));
    // A click on the close button also removes a toast. A second prompt gives a new notice.
    send(&s, cx, "notify again");
    wait_for(cx, "the second toast", |cx| {
        cx.debug_bounds("toast").is_some()
    });
    assert_eq!(s.pane.read_with(cx, |p, _| p.test_toasts().len()), 1);
}

#[gpui::test]
async fn set_editor_text_fills_the_prompt_box(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    send(&s, cx, "use the editor");
    wait_for(cx, "the text from the extension", |cx| {
        text(&s, cx) == "Text from an extension"
    });
}

#[gpui::test]
async fn the_stats_command_opens_a_popover_that_escape_closes(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    assert!(
        cx.debug_bounds("context-meter").is_none(),
        "no meter in the pane"
    );
    send(&s, cx, "hello");
    wait_for(cx, "a reply", |cx| {
        rows(&s, cx)
            .iter()
            .any(|r| matches!(r, Row::Assistant { live: false, .. }))
    });
    send(&s, cx, "/stats");
    wait_for(cx, "the popover", |cx| {
        s.pane.read_with(cx, |p, _| p.test_stats_open())
    });
    assert!(cx.debug_bounds("stats-popover").is_some());
    // Escape closes the popover.
    s.pane.update(cx, |p, cx| {
        assert!(p.dismiss_dialog(cx));
    });
    assert!(!s.pane.read_with(cx, |p, _| p.test_stats_open()));
}

#[gpui::test]
async fn a_phone_width_has_no_strip_and_the_details_sheet_fills_the_width(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 390.);
    send(&s, cx, "hello");
    wait_for(cx, "a reply", |cx| {
        rows(&s, cx)
            .iter()
            .any(|r| matches!(r, Row::Assistant { live: false, .. }))
    });
    // The bar under the title is gone.
    assert!(cx.debug_bounds("session-menu").is_none());
    assert!(cx.debug_bounds("archive").is_none());
    assert!(cx.debug_bounds("worktree-status").is_none());
    let button = cx.debug_bounds("details-button").unwrap();
    assert!(
        button.right() <= gpui::px(390.),
        "the button is in the window"
    );
    click(cx, "details-button");
    let sheet = cx.debug_bounds("details-popover").expect("the sheet");
    assert_eq!(sheet.left(), gpui::px(0.));
    assert_eq!(sheet.right(), gpui::px(390.));
}

#[gpui::test]
async fn the_details_popover_exports_and_has_no_copy_last_answer(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    send(&s, cx, "hello");
    wait_for(cx, "a reply", |cx| {
        rows(&s, cx)
            .iter()
            .any(|r| matches!(r, Row::Assistant { live: false, .. }))
    });
    click(cx, "details-button");
    assert!(cx.debug_bounds("copy-last-answer").is_none());
    click(cx, "more-button");
    super::details_tests::pick_more(&_app, cx, "Export as HTML");
    wait_for(cx, "the saved file", |_| !s.host.saved.borrow().is_empty());
    assert!(has_call(&s, "POST export") && has_call(&s, "GET export.html"));
    let (name, size) = s.host.saved.borrow()[0].clone();
    assert!(name.ends_with(".html") && size > 0, "{name} {size}");
}

#[gpui::test]
async fn the_stats_popover_stays_open_after_the_stats_answer(cx: &mut TestAppContext) {
    let (s, app, cx) = start(cx, 1400.);
    send(&s, cx, "hello");
    wait_for(cx, "a reply", |cx| {
        rows(&s, cx)
            .iter()
            .any(|r| matches!(r, Row::Assistant { live: false, .. }))
    });
    send(&s, cx, "/stats");
    wait_for(cx, "the stats call", |_| has_call(&s, "GET stats"));
    // Let the answer of the stats call reach the view and the pane.
    for _ in 0..20 {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // The shell must still show the same pane (a new pane would lose the popover).
    let now = app.read_with(cx, |app, _| app.pane().map(|p| p.entity_id()));
    assert_eq!(now, Some(s.pane.entity_id()));
    assert!(s.pane.read_with(cx, |p, _| p.test_stats_open()));
    assert!(cx.debug_bounds("stats-popover").is_some());
}

#[gpui::test]
async fn the_live_row_ends_from_the_answer_when_pi_sends_no_message(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    send(&s, cx, "!ls noevent");
    wait_for(cx, "the finished row", |cx| {
        let rows = rows(&s, cx);
        rows.iter()
            .any(|r| matches!(r, Row::Bash { command, .. } if command == "ls noevent"))
            && !rows.iter().any(|r| matches!(r, Row::LiveBash { .. }))
    });
    assert!(cx.debug_bounds("live-bash-row").is_none());
    assert!(cx.debug_bounds("stop-bash").is_none());
    // A second run of the same command gives a second row.
    send(&s, cx, "!ls noevent");
    wait_for(cx, "two rows", |cx| {
        rows(&s, cx)
            .iter()
            .filter(|r| matches!(r, Row::Bash { .. }))
            .count()
            == 2
    });
}

fn dialog(s: &Setup, cx: &mut VisualTestContext) -> Option<(String, Option<bool>)> {
    s.pane.read_with(cx, |p, cx| p.test_dialog(cx))
}

#[gpui::test]
async fn a_password_dialog_hides_the_input_and_sends_the_value_once(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    send(&s, cx, "use the passphrase");
    wait_for(cx, "the dialog", |cx| dialog(&s, cx).is_some());
    let (title, masked) = dialog(&s, cx).unwrap();
    assert!(title.contains("Passphrase for SSH key"));
    assert_eq!(
        masked,
        Some(true),
        "the input of a password dialog is hidden"
    );
    s.pane.update_in(cx, |p, window, cx| {
        p.test_dialog_type("test-pass-phrase", window, cx)
    });
    assert_eq!(
        s.pane
            .read_with(cx, |p, cx| p.test_dialog_text(cx))
            .unwrap(),
        "test-pass-phrase"
    );
    click(cx, "ui-send");
    wait_for(cx, "the answer", |_| {
        s.rig.fixture.last_unlock_answer_equals("test-pass-phrase")
    });
    wait_for(cx, "the end of the dialog", |cx| dialog(&s, cx).is_none());
    // The answer is not in the transcript, and the input is gone.
    wait_for(cx, "the reply", |cx| {
        rows(&s, cx)
            .iter()
            .any(|r| format!("{r:?}").contains("The passphrase arrived."))
    });
    assert!(
        !rows(&s, cx)
            .iter()
            .any(|r| format!("{r:?}").contains("test-pass-phrase"))
    );
}

#[gpui::test]
async fn a_password_dialog_can_be_cancelled(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, 1400.);
    send(&s, cx, "use the passphrase");
    wait_for(cx, "the dialog", |cx| dialog(&s, cx).is_some());
    s.pane.update_in(cx, |p, window, cx| {
        p.test_dialog_type("test-pass-phrase", window, cx)
    });
    click(cx, "ui-cancel");
    // The typed passphrase is gone from the dialog at once, before the answer comes.
    assert_eq!(s.pane.read_with(cx, |p, cx| p.test_dialog_text(cx)), None);
    wait_for(cx, "the cancel", |_| s.rig.fixture.last_unlock_cancelled());
    // A cancel sends no value.
    assert!(!s.rig.fixture.last_unlock_answer_equals("test-pass-phrase"));
    wait_for(cx, "the end of the dialog", |cx| dialog(&s, cx).is_none());
}
