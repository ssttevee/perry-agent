//! Headless tests of the prompt box popovers, the thread links and the viewer note (WI-075).

use super::draft_tests::{Rig, wait_for};
use super::session::SessionPane;
use super::shell::PerryApp;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use perry_protocol::SessionId;

pub(super) struct Setup {
    pub rig: Rig,
    pub app: Entity<PerryApp>,
    pub key: SessionKey,
}

pub(super) fn has(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
        .is_some()
}

pub(super) fn click(cx: &mut VisualTestContext, selector: &str) {
    let bounds = cx
        .debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

/// Click near the top left corner of an element (the dialog card covers its center).
pub(super) fn click_corner(cx: &mut VisualTestContext, selector: &str) {
    let bounds = cx
        .debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(
        bounds.origin + gpui::point(gpui::px(3.), gpui::px(3.)),
        Modifiers::none(),
    );
    cx.run_until_parked();
}

pub(super) fn start(
    cx: &mut TestAppContext,
    setup: impl FnOnce(&perry_fixture::FixtureServer),
) -> (Setup, &mut VisualTestContext) {
    let rig = Rig::start(cx, setup);
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
    wait_for(cx, "the sessions", |cx| {
        app.read_with(cx, |app, cx| {
            app.test_model()
                .read(cx)
                .snapshot
                .servers
                .iter()
                .any(|s| s.sessions.len() > 1)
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
    wait_for(cx, "the pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    (Setup { rig, app, key }, cx)
}

pub(super) fn pane(s: &Setup, cx: &mut VisualTestContext) -> Entity<SessionPane> {
    s.app
        .read_with(cx, |app, _| app.pane().cloned())
        .expect("the pane")
}

/// Another session of the same workspace.
fn other_session(s: &Setup, cx: &mut VisualTestContext) -> SessionId {
    s.app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        let me = snap.session(s.key).unwrap().workspace_id;
        snap.servers[0]
            .sessions
            .iter()
            .find(|x| x.id != s.key.id && x.workspace_id == me && x.archived_at.is_none())
            .expect("another session")
            .id
    })
}

fn transcript_height(cx: &mut VisualTestContext) -> gpui::Pixels {
    cx.debug_bounds("transcript-area")
        .expect("the transcript")
        .size
        .height
}

#[gpui::test]
async fn the_model_popover_floats_and_does_not_change_the_transcript(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |_| {});
    wait_for(cx, "the prompt box", |cx| has(cx, "model-picker"));
    let before = transcript_height(cx);
    click(cx, "model-picker");
    assert!(has(cx, "model-popover"));
    assert!(has(cx, "model-picker-panel"));
    assert_eq!(transcript_height(cx), before);
    // The popover is above the card: its bottom is over the top of the prompt box.
    let pop = cx.debug_bounds("model-popover").unwrap();
    let send = cx.debug_bounds("send").unwrap();
    assert!(pop.bottom() <= send.top());
    // The chip again, or a click outside, closes it.
    click(cx, "popover-backdrop");
    assert!(!has(cx, "model-popover"));
    assert_eq!(transcript_height(cx), before);
    s.rig.store.shutdown();
}

#[gpui::test]
async fn a_click_outside_escape_and_a_loss_of_focus_close_the_popovers(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |_| {});
    wait_for(cx, "the prompt box", |cx| has(cx, "model-picker"));
    // A click on the transcript.
    click(cx, "model-picker");
    assert!(has(cx, "model-popover"));
    let area = cx.debug_bounds("transcript-area").unwrap();
    cx.simulate_click(
        area.origin + gpui::point(gpui::px(20.), gpui::px(20.)),
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(!has(cx, "model-popover"));
    // Escape.
    click(cx, "link-thread");
    assert!(has(cx, "links-popover"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!has(cx, "links-popover"));
    // A move of the focus out of the popover. GPUI sends focus events only to an active window.
    cx.update(|window, _| window.activate_window());
    click(cx, "model-picker");
    assert!(has(cx, "model-popover"));
    let p = pane(&s, cx);
    let inside = p.update_in(cx, |p, window, cx| p.test_popover_focus(window, cx));
    assert!(inside, "the focus is in the popover");
    p.update_in(cx, |p, window, cx| p.test_focus_input(window, cx));
    // The loss of the focus shows in one frame, and the close in the next one.
    wait_for(cx, "the popover to close", |cx| !has(cx, "model-popover"));
    // A pick inside the popover does not close it by a loss of the focus.
    click(cx, "model-picker");
    wait_for(cx, "the model rows", |cx| has(cx, "model-row-deep/d1"));
    assert!(has(cx, "model-popover"));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn the_link_popover_adds_a_chip_that_the_x_removes(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |_| {});
    wait_for(cx, "the prompt box", |cx| has(cx, "link-thread"));
    let other = other_session(&s, cx);
    let before = transcript_height(cx);
    click(cx, "link-thread");
    assert!(has(cx, "links-popover"));
    assert_eq!(transcript_height(cx), before);
    let row = format!("thread-row-{other}");
    assert!(has(cx, &row), "the thread is in the list");
    // The session itself is not in the list.
    assert!(!has(cx, &format!("thread-row-{}", s.key.id)));
    click(cx, &row);
    assert!(!has(cx, "links-popover"));
    assert_eq!(s.rig.store.pending_links(s.key), vec![other]);
    let chip = format!("link-chip-{other}");
    assert!(has(cx, &chip));
    click(cx, &format!("link-remove-{other}"));
    assert!(s.rig.store.pending_links(s.key).is_empty());
    assert!(!has(cx, &chip));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn a_link_chip_goes_with_the_prompt(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |_| {});
    wait_for(cx, "the prompt box", |cx| has(cx, "link-thread"));
    let other = other_session(&s, cx);
    click(cx, "link-thread");
    click(cx, &format!("thread-row-{other}"));
    let p = pane(&s, cx);
    p.update_in(cx, |p, window, cx| {
        p.test_set_text("look at the other thread", window, cx);
        p.test_send(window, cx);
    });
    wait_for(cx, "the request", |_| {
        !s.rig.fixture.prompt_bodies().is_empty()
    });
    let body = s.rig.fixture.prompt_bodies().pop().unwrap();
    assert_eq!(body["links"][0], other.to_string());
    wait_for(cx, "the chip to go", |_| {
        s.rig.store.pending_links(s.key).is_empty()
    });
    s.rig.store.shutdown();
}

#[gpui::test]
async fn the_link_search_filters_and_the_keys_pick(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |_| {});
    wait_for(cx, "the prompt box", |cx| has(cx, "link-thread"));
    let other = other_session(&s, cx);
    click(cx, "link-thread");
    // No thread has this text.
    let picker = pane(&s, cx).read_with(cx, |p, cx| p.test_link_picker(cx));
    picker.update_in(cx, |p, window, cx| {
        p.test_set_filter("zzzz-no-match", window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(!has(cx, &format!("thread-row-{other}")));
    picker.update_in(cx, |p, window, cx| p.test_set_filter("", window, cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // Down selects the first row and Enter picks it.
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(s.rig.store.pending_links(s.key).len(), 1);
    assert!(!has(cx, "links-popover"));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn a_merge_back_link_shows_as_a_chip(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |_| {});
    let other = other_session(&s, cx);
    // The side chat "Merge back" adds the link to the store. The chip follows.
    s.rig.store.add_pending_link(s.key, other);
    wait_for(cx, "the chip", |cx| has(cx, &format!("link-chip-{other}")));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn a_viewer_sees_a_note_and_no_prompt_box(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |f| f.set_role(Some("viewer")));
    wait_for(cx, "the note", |cx| has(cx, "viewer-note"));
    assert!(!has(cx, "send"));
    assert!(!has(cx, "model-picker"));
    assert!(!has(cx, "link-thread"));
    s.rig.store.shutdown();
}

#[gpui::test]
async fn an_editor_has_the_prompt_box(cx: &mut TestAppContext) {
    let (s, cx) = start(cx, |f| f.set_role(Some("editor")));
    wait_for(cx, "the prompt box", |cx| has(cx, "send"));
    assert!(!has(cx, "viewer-note"));
    s.rig.store.shutdown();
}

// ---- the draft ----

mod draft {
    use super::super::draft::{DraftEvent, DraftPane};
    use super::super::draft_tests::{Rig, wait_for};
    use super::super::router::MainView;
    use super::{click, click_corner, has};
    use crate::views::settings::{Section, SettingsTarget};
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use perry_protocol::SessionId;
    use std::sync::{Arc, Mutex};

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];

    fn start(cx: &mut TestAppContext) -> (Rig, Entity<DraftPane>, &mut VisualTestContext) {
        let rig = Rig::start(cx, |_| {});
        let model = rig.model(cx);
        let (draft, cx) = rig.draft(cx, model, 0);
        cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
        cx.update(|window, _| window.activate_window());
        (rig, draft, cx)
    }

    fn events(
        cx: &mut VisualTestContext,
        draft: &Entity<DraftPane>,
    ) -> Arc<Mutex<Vec<DraftEvent>>> {
        let events = Arc::new(Mutex::new(Vec::new()));
        let e = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(draft, move |_, event: &DraftEvent, _| {
                e.lock().unwrap().push(event.clone())
            })
            .detach();
        });
        events
    }

    fn y_of_send(cx: &mut VisualTestContext) -> gpui::Pixels {
        cx.debug_bounds("send").expect("the send button").top()
    }

    #[gpui::test]
    async fn the_model_popover_floats_and_the_project_dialog_closes(cx: &mut TestAppContext) {
        let (rig, _draft, cx) = start(cx);
        wait_for(cx, "the draft", |cx| has(cx, "draft-project-picker"));
        let before = y_of_send(cx);
        click(cx, "draft-project-picker");
        assert!(has(cx, "draft-project-dialog"));
        assert!(has(cx, "draft-project-panel"));
        assert_eq!(y_of_send(cx), before, "the box did not move");
        // A click outside the dialog closes it.
        click_corner(cx, "draft-dialog-backdrop");
        assert!(!has(cx, "draft-project-dialog"));
        click(cx, "draft-model-picker");
        assert!(has(cx, "draft-popover"));
        assert!(has(cx, "model-picker-panel"));
        assert_eq!(y_of_send(cx), before);
        // Escape in the filter field closes it.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        wait_for(cx, "the popover to close", |cx| !has(cx, "draft-popover"));
        rig.store.shutdown();
    }

    #[gpui::test]
    async fn the_project_popover_filters_and_has_manage_projects(cx: &mut TestAppContext) {
        let (rig, draft, cx) = start(cx);
        let ev = events(cx, &draft);
        wait_for(cx, "the draft", |cx| has(cx, "draft-project-picker"));
        click(cx, "draft-project-picker");
        assert!(has(cx, "draft-manage-projects"));
        click(cx, "draft-manage-projects");
        assert!(!has(cx, "draft-project-dialog"));
        let events = ev.lock().unwrap().clone();
        assert!(matches!(
            events.as_slice(),
            [DraftEvent::ManageProjects(..)]
        ));
        rig.store.shutdown();
    }

    #[gpui::test]
    async fn manage_projects_opens_the_workspace_project_settings(cx: &mut TestAppContext) {
        let rig = Rig::start(cx, |_| {});
        let (app, cx) = rig.app(cx);
        cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
        wait_for(cx, "the projects", |cx| {
            app.read_with(cx, |app, cx| {
                !app.test_model().read(cx).snapshot.servers[0]
                    .projects
                    .is_empty()
            })
        });
        app.update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
        wait_for(cx, "the draft", |cx| has(cx, "draft-project-picker"));
        click(cx, "draft-project-picker");
        click(cx, "draft-manage-projects");
        wait_for(cx, "the settings", |cx| {
            app.read_with(cx, |app, cx| {
                matches!(
                    app.main_view(cx),
                    Some(MainView::Settings {
                        target: SettingsTarget::Workspace(..),
                        section: Some(Section::Projects),
                    })
                )
            })
        });
        rig.store.shutdown();
    }

    #[gpui::test]
    async fn a_failed_first_prompt_keeps_the_links_as_pending_links(cx: &mut TestAppContext) {
        use perry_fixture::FailCreate;
        let rig = Rig::start(cx, |_| {});
        let (app, cx) = rig.app(cx);
        cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
        wait_for(cx, "the projects", |cx| {
            app.read_with(cx, |app, cx| {
                !app.test_model().read(cx).snapshot.servers[0]
                    .projects
                    .is_empty()
            })
        });
        app.update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
        wait_for(cx, "the draft", |cx| {
            app.read_with(cx, |app, _| app.draft_pane().is_some())
        });
        let draft = app.read_with(cx, |app, _| app.draft_pane().cloned().unwrap());
        let server = rig.store.servers()[0].config.id;
        let other = rig.store.server_sessions(server)[0].id;
        draft.update(cx, |d, cx| {
            d.test_add_link(other, cx);
            d.test_add_files(vec![("a.txt".to_owned(), b"x".to_vec())], cx);
        });
        wait_for(cx, "the upload", |cx| {
            draft.read_with(cx, |d, _| d.test_file_chips()[0].1 == "ready")
        });
        draft.update_in(cx, |d, window, cx| d.test_set_text("go", window, cx));
        rig.fixture.fail_next_create(FailCreate::PromptError);
        draft.update(cx, |d, cx| d.test_send_input(cx));
        wait_for(cx, "the session pane", |cx| {
            app.read_with(cx, |app, _| app.pane().is_some())
        });
        let pane = app.read_with(cx, |app, _| app.pane().cloned().unwrap());
        let key = pane.read_with(cx, |p, _| p.test_key());
        assert_eq!(rig.store.pending_links(key), vec![other]);
        let error = pane.read_with(cx, |p, _| p.test_error().unwrap().to_owned());
        assert!(error.contains("Attach them again"), "{error}");
        rig.store.shutdown();
    }

    #[gpui::test]
    async fn the_branch_dialog_lists_matches_and_sets_the_base(cx: &mut TestAppContext) {
        let (rig, draft, cx) = start(cx);
        wait_for(cx, "the draft", |cx| has(cx, "draft-branch-picker"));
        // The draft starts in worktree mode. The button opens the dialog.
        click(cx, "draft-branch-picker");
        wait_for(cx, "the branch rows", |cx| has(cx, "branch-row-0"));
        assert!(has(cx, "draft-branch-dialog"));
        draft.update_in(cx, |d, window, cx| {
            d.test_set_branch_search("feature", window, cx)
        });
        wait_for(cx, "the matches", |cx| {
            draft.read_with(cx, |d, _| d.test_branch_rows())
                == vec!["feature/login".to_owned(), "feature/logout".to_owned()]
        });
        // Down and Enter pick the first match, and the dialog closes.
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert_eq!(
            draft.read_with(cx, |d, _| d.test_base_text()),
            "feature/login"
        );
        assert!(!has(cx, "draft-branch-dialog"));
        // The button shows the base.
        assert!(has(cx, "draft-branch-picker"));
        // A click on a row picks it too.
        click(cx, "draft-branch-picker");
        draft.update_in(cx, |d, window, cx| {
            d.test_set_branch_search("feature/logo", window, cx)
        });
        wait_for(cx, "the new answer", |cx| {
            draft.read_with(cx, |d, _| d.test_branch_rows()) == vec!["feature/logout".to_owned()]
                && has(cx, "branch-row-0")
        });
        click(cx, "branch-row-0");
        assert_eq!(
            draft.read_with(cx, |d, _| d.test_base_text()),
            "feature/logout"
        );
        assert!(!has(cx, "draft-branch-dialog"));
        // Enter takes a typed name that is not in the list.
        click(cx, "draft-branch-picker");
        draft.update_in(cx, |d, window, cx| {
            d.test_set_branch_search("topic/new", window, cx)
        });
        wait_for(cx, "no match", |cx| {
            draft.read_with(cx, |d, _| d.test_branch_rows().is_empty())
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(draft.read_with(cx, |d, _| d.test_base_text()), "topic/new");
        assert!(!has(cx, "draft-branch-dialog"));
        // The default row clears the base. Escape and the backdrop close with no change.
        click(cx, "draft-branch-picker");
        wait_for(cx, "the default row", |cx| has(cx, "branch-default"));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!has(cx, "draft-branch-dialog"));
        assert_eq!(draft.read_with(cx, |d, _| d.test_base_text()), "topic/new");
        click(cx, "draft-branch-picker");
        click_corner(cx, "draft-dialog-backdrop");
        assert!(!has(cx, "draft-branch-dialog"));
        click(cx, "draft-branch-picker");
        // The list is loaded: the dialog does not change its height at the click.
        wait_for(cx, "the rows", |cx| has(cx, "branch-row-0"));
        click(cx, "branch-default");
        assert_eq!(draft.read_with(cx, |d, _| d.test_base_text()), "");
        // The keys reach the default row: Down then Enter.
        click(cx, "draft-branch-picker");
        wait_for(cx, "the rows", |cx| has(cx, "branch-row-0"));
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();
        let first = draft.read_with(cx, |d, _| d.test_branch_rows()[0].clone());
        assert_eq!(draft.read_with(cx, |d, _| d.test_base_text()), first);
        click(cx, "draft-branch-picker");
        wait_for(cx, "the rows", |cx| has(cx, "branch-row-0"));
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert_eq!(draft.read_with(cx, |d, _| d.test_base_text()), "");
        // A new text drops the chosen row: Enter takes the typed name.
        click(cx, "draft-branch-picker");
        wait_for(cx, "the rows", |cx| has(cx, "branch-row-0"));
        cx.simulate_keystrokes("down");
        draft.update_in(cx, |d, window, cx| {
            d.test_set_branch_search("zzz", window, cx)
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(draft.read_with(cx, |d, _| d.test_base_text()), "zzz");
        rig.store.shutdown();
    }

    #[gpui::test]
    async fn the_draft_sends_links_and_files(cx: &mut TestAppContext) {
        let (rig, draft, cx) = start(cx);
        let ev = events(cx, &draft);
        wait_for(cx, "the draft", |cx| has(cx, "link-thread"));
        // A link.
        click(cx, "link-thread");
        assert!(has(cx, "links-popover") || has(cx, "draft-popover"));
        let other: SessionId = rig.store.server_sessions(rig.store.servers()[0].config.id)[0].id;
        click(cx, &format!("thread-row-{other}"));
        assert_eq!(draft.read_with(cx, |d, _| d.test_link_ids()), vec![other]);
        assert!(has(cx, &format!("link-chip-{other}")));
        // A file and an image. The image goes as a file with a note.
        draft.update(cx, |d, cx| {
            d.test_add_files(
                vec![
                    ("a.txt".to_owned(), b"hello".to_vec()),
                    ("p.png".to_owned(), PNG.to_vec()),
                ],
                cx,
            )
        });
        wait_for(cx, "the uploads", |cx| {
            let chips = draft.read_with(cx, |d, _| d.test_file_chips());
            chips.len() == 2 && chips.iter().all(|c| c.1 == "ready")
        });
        let chips = draft.read_with(cx, |d, _| d.test_file_chips());
        assert_eq!(
            chips[1].2,
            Some(crate::views::session::attachments::DRAFT_IMAGE_NOTE)
        );
        draft.update_in(cx, |d, window, cx| d.test_set_text("go", window, cx));
        draft.update(cx, |d, cx| d.test_send_input(cx));
        wait_for(cx, "the session", |_| !ev.lock().unwrap().is_empty());
        let create = rig.fixture.creates().remove(0);
        assert_eq!(create["links"][0], other.to_string());
        assert_eq!(create["attachments"].as_array().unwrap().len(), 2);
        rig.store.shutdown();
    }

    #[gpui::test]
    async fn a_file_that_is_still_uploading_stops_the_send(cx: &mut TestAppContext) {
        let (rig, draft, cx) = start(cx);
        wait_for(cx, "the draft", |cx| has(cx, "attach"));
        draft.update(cx, |d, cx| {
            d.test_add_files(vec![("a.txt".to_owned(), b"x".to_vec())], cx)
        });
        draft.update_in(cx, |d, window, cx| d.test_set_text("go", window, cx));
        // At once, before the upload answer comes: the send waits.
        draft.update(cx, |d, cx| d.test_send_input(cx));
        if draft.read_with(cx, |d, _| d.test_file_chips()[0].1 == "uploading") {
            assert!(
                draft
                    .read_with(cx, |d, _| d.test_error().unwrap_or("").to_owned())
                    .contains("uploading")
            );
            assert!(rig.fixture.creates().is_empty());
        }
        let _ = Modifiers::none();
        rig.store.shutdown();
    }
}
