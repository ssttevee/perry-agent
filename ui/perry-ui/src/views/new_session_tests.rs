//! Headless tests of the new session view and the message actions (WI-080).

use super::draft::{DraftEvent, DraftPane, FILES_ONLY_PROMPT};
use super::draft_tests::{Rig, wait_for};
use super::prompt_popover_tests::{click, has};
use gpui::{ClipboardEntry, ClipboardItem, Entity, TestAppContext, VisualTestContext};
use std::sync::{Arc, Mutex};

fn start(cx: &mut TestAppContext) -> (Rig, Entity<DraftPane>, &mut VisualTestContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
    cx.update(|window, _| window.activate_window());
    (rig, draft, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
        .unwrap_or_else(|| panic!("no element {selector}"))
}

#[gpui::test]
async fn the_selectors_are_in_the_middle_and_the_prompt_box_has_the_session_controls(
    cx: &mut TestAppContext,
) {
    let (rig, draft, cx) = start(cx);
    wait_for(cx, "the draft", |cx| has(cx, "draft-setup"));
    // Worktree mode shows the branch button too.
    draft.update(cx, |d, cx| {
        d.test_set_mode(perry_protocol::SessionMode::Worktree, cx)
    });
    wait_for(cx, "the branch button", |cx| has(cx, "draft-branch-picker"));
    let setup = bounds(cx, "draft-setup");
    // The three controls are in one column, in this order.
    let project = bounds(cx, "draft-project-picker");
    let mode = bounds(cx, "draft-mode");
    let branch = bounds(cx, "draft-branch-picker");
    assert!(project.bottom() <= mode.top(), "{project:?} {mode:?}");
    assert!(mode.bottom() <= branch.top(), "{mode:?} {branch:?}");
    for b in [project, mode, branch] {
        assert!(b.top() >= setup.top() && b.bottom() <= setup.bottom());
        assert!((b.center().x - setup.center().x).abs() < gpui::px(1.));
    }
    for id in ["draft-mode-local", "draft-mode-worktree"] {
        let b = bounds(cx, id);
        assert!(b.top() >= mode.top() && b.bottom() <= mode.bottom());
    }
    // A local checkout has no base branch.
    draft.update(cx, |d, cx| {
        d.test_set_mode(perry_protocol::SessionMode::Checkout, cx)
    });
    cx.run_until_parked();
    assert!(!has(cx, "draft-branch-picker"));
    draft.update(cx, |d, cx| {
        d.test_set_mode(perry_protocol::SessionMode::Worktree, cx)
    });
    cx.run_until_parked();
    let setup = bounds(cx, "draft-setup");
    // The prompt box has the controls of a session, in the same order: attach, link, model,
    // send. The selectors are above it.
    let attach = bounds(cx, "attach");
    let link = bounds(cx, "link-thread");
    let model = bounds(cx, "draft-model-picker");
    let send = bounds(cx, "send");
    assert!(attach.right() <= link.left());
    assert!(link.right() <= model.left());
    assert!(model.right() <= send.left());
    assert!(
        setup.bottom() < attach.top(),
        "the selectors are above the box"
    );
    assert!(
        setup.center().x > px_f(400.),
        "the row is in the middle of the view"
    );
    rig.store.shutdown();
}

fn px_f(v: f32) -> gpui::Pixels {
    gpui::px(v)
}

#[gpui::test]
async fn the_selector_dialogs_open_centered_and_do_not_focus_the_search(cx: &mut TestAppContext) {
    let (rig, draft, cx) = start(cx);
    wait_for(cx, "the draft", |cx| has(cx, "draft-project-picker"));
    let window = cx.update(|window, _| window.viewport_size());
    for (button, dialog) in [
        ("draft-project-picker", "draft-project-dialog"),
        ("draft-branch-picker", "draft-branch-dialog"),
    ] {
        click(cx, button);
        wait_for(cx, "the dialog", |cx| has(cx, dialog));
        let b = bounds(cx, dialog);
        assert!(
            (b.center().x - window.width / 2.).abs() < gpui::px(2.),
            "{b:?} {window:?}"
        );
        assert!(
            (b.center().y - window.height / 2.).abs() < gpui::px(2.),
            "{b:?} {window:?}"
        );
        // The dialog has the focus, not its search input.
        assert!(
            draft.update_in(cx, |d, window, cx| d.test_dialog_focused(window)
                && !d.test_search_focused(window, cx))
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!has(cx, dialog));
    }
    // A pick in the project dialog sets the project.
    click(cx, "draft-project-picker");
    click(cx, "draft-project-0");
    assert!(!has(cx, "draft-project-dialog"));
    assert!(draft.read_with(cx, |d, _| d.project().is_some()));
    rig.store.shutdown();
}

#[gpui::test]
async fn a_drop_of_files_adds_a_chip_and_no_text(cx: &mut TestAppContext) {
    let (rig, draft, cx) = start(cx);
    wait_for(cx, "the draft", |cx| has(cx, "attach"));
    // What `gpui_web` gives for a drop: file names only, no string entry.
    let item = ClipboardItem {
        entries: vec![ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
            vec![std::path::PathBuf::from("report.pdf")].into(),
        ))],
    };
    draft.update_in(cx, |d, window, cx| d.test_paste(item, window, cx));
    cx.run_until_parked();
    assert_eq!(draft.read_with(cx, |d, cx| d.test_text(cx)), "");
    // A paste that has a string and file names keeps the string only.
    let item = ClipboardItem {
        entries: vec![
            ClipboardEntry::String(gpui::ClipboardString::new("hello".to_owned())),
            ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                vec![std::path::PathBuf::from("a.txt")].into(),
            )),
        ],
    };
    draft.update_in(cx, |d, window, cx| d.test_paste(item, window, cx));
    cx.run_until_parked();
    assert_eq!(draft.read_with(cx, |d, cx| d.test_text(cx)), "hello");
    rig.store.shutdown();
}

#[gpui::test]
async fn a_draft_with_only_a_file_sends_the_default_text(cx: &mut TestAppContext) {
    let (rig, draft, cx) = start(cx);
    wait_for(cx, "the draft", |cx| has(cx, "attach"));
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&draft, move |_, event: &DraftEvent, _| {
            e.lock().unwrap().push(event.clone());
        })
        .detach();
    });
    // No file and no text: nothing is sent.
    draft.update(cx, |d, cx| d.test_send_input(cx));
    cx.run_until_parked();
    assert!(rig.fixture.creates().is_empty());
    draft.update(cx, |d, cx| {
        d.test_add_files(vec![("a.txt".to_owned(), b"hello".to_vec())], cx)
    });
    wait_for(cx, "the upload", |cx| {
        let chips = draft.read_with(cx, |d, _| d.test_file_chips());
        chips.len() == 1 && chips[0].1 == "ready"
    });
    // The send button is on, and the send works with an empty field.
    click(cx, "send");
    wait_for(cx, "the session", |_| !events.lock().unwrap().is_empty());
    let create = rig.fixture.creates().remove(0);
    assert_eq!(create["prompt"], FILES_ONLY_PROMPT);
    assert_eq!(create["attachments"].as_array().unwrap().len(), 1);
    rig.store.shutdown();
}

/// The shell with an open draft, at the given window size.
fn start_shell(
    cx: &mut TestAppContext,
    width: f32,
) -> (Rig, Entity<DraftPane>, &mut VisualTestContext) {
    let rig = Rig::start(cx, |_| {});
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(900.)));
    cx.update(|window, _| window.activate_window());
    wait_for(cx, "the sessions", |cx| {
        app.read_with(cx, |app, cx| {
            !app.test_model().read(cx).snapshot.servers.is_empty()
        })
    });
    app.update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
    wait_for(cx, "the draft", |cx| has(cx, "draft-project-picker"));
    let draft = app.read_with(cx, |app, _| app.draft_pane().cloned().expect("the draft"));
    (rig, draft, cx)
}

#[gpui::test]
async fn the_dialogs_center_over_the_whole_window_with_the_sidebar_open(cx: &mut TestAppContext) {
    let (rig, draft, cx) = start_shell(cx, 1400.);
    let window = cx.update(|window, _| window.viewport_size());
    // The draft pane is narrower than the window (the sidebar is beside it).
    let setup = bounds(cx, "draft-setup");
    assert!((setup.center().x - window.width / 2.).abs() > gpui::px(20.));
    for (button, dialog) in [
        ("draft-project-picker", "draft-project-dialog"),
        ("draft-branch-picker", "draft-branch-dialog"),
    ] {
        click(cx, button);
        wait_for(cx, "the dialog", |cx| has(cx, dialog));
        let b = bounds(cx, dialog);
        assert!((b.center().x - window.width / 2.).abs() < gpui::px(2.));
        assert!((b.center().y - window.height / 2.).abs() < gpui::px(2.));
        assert!(
            draft.update_in(cx, |d, window, cx| d.test_dialog_focused(window)
                && !d.test_search_focused(window, cx))
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!has(cx, dialog));
    }
    rig.store.shutdown();
}

#[gpui::test]
async fn the_dialogs_work_in_the_narrow_layout(cx: &mut TestAppContext) {
    let (rig, draft, cx) = start_shell(cx, 390.);
    let window = cx.update(|window, _| window.viewport_size());
    click(cx, "draft-project-picker");
    wait_for(cx, "the dialog", |cx| has(cx, "draft-project-dialog"));
    let b = bounds(cx, "draft-project-dialog");
    assert!(
        b.left() >= gpui::px(0.) && b.right() <= window.width,
        "{b:?}"
    );
    assert!((b.center().x - window.width / 2.).abs() < gpui::px(2.));
    // Down and Enter pick the first row (the chat row is first, then the projects).
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert!(!has(cx, "draft-project-dialog"));
    assert!(!draft.read_with(cx, |d, _| d.is_chat()));
    click(cx, "draft-branch-picker");
    wait_for(cx, "the rows", |cx| has(cx, "branch-row-0"));
    let b = bounds(cx, "draft-branch-dialog");
    assert!(
        b.left() >= gpui::px(0.) && b.right() <= window.width,
        "{b:?}"
    );
    click(cx, "branch-row-0");
    assert!(!has(cx, "draft-branch-dialog"));
    assert!(!draft.read_with(cx, |d, _| d.test_base_text()).is_empty());
    rig.store.shutdown();
}

#[gpui::test]
async fn the_project_dialog_has_keyboard_selection(cx: &mut TestAppContext) {
    let (rig, draft, cx) = start(cx);
    wait_for(cx, "the draft", |cx| has(cx, "draft-project-picker"));
    // Up and Down from the dialog focus. The chat row is first. Enter picks it.
    click(cx, "draft-project-picker");
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(draft.read_with(cx, |d, _| d.is_chat()));
    // The filter narrows the rows. Enter picks the chosen row.
    click(cx, "draft-project-picker");
    draft.update_in(cx, |d, window, cx| {
        d.test_set_project_filter("zzz", window, cx)
    });
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(has(cx, "draft-project-dialog"), "no row, no pick");
    draft.update_in(cx, |d, window, cx| {
        d.test_set_project_filter("", window, cx)
    });
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert!(!has(cx, "draft-project-dialog"));
    assert!(!draft.read_with(cx, |d, _| d.is_chat()));
    rig.store.shutdown();
}
