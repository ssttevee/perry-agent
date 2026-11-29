//! Headless test of the "Make first commit" repair in the New session dialog. It runs the real
//! dialog with the real client store against the fixture server on 127.0.0.1.

use super::dialogs::{DialogEvent, NewSessionDialog};
use crate::model::forms::project_choices;
use crate::model::snapshot::Snapshot;
use crate::theme::Theme;
use gpui::{TestAppContext, VisualTestContext};
use perry_client_core::{ClientStore, MemoryCache, MemoryCredentials, Options};
use perry_fixture::{FixtureServer, TOKEN};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn runtime() -> &'static tokio::runtime::Runtime {
    let rt: &'static tokio::runtime::Runtime = Box::leak(Box::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap(),
    ));
    std::mem::forget(rt.enter());
    rt
}

fn wait_for(
    cx: &mut VisualTestContext,
    what: &str,
    mut cond: impl FnMut(&mut VisualTestContext) -> bool,
) {
    for _ in 0..600 {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if cond(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timeout: {what}");
}

#[gpui::test]
async fn a_project_without_a_commit_can_be_repaired_in_the_dialog(cx: &mut TestAppContext) {
    let rt = runtime();
    cx.executor().allow_parking();
    let fixture = rt.block_on(FixtureServer::start("T", 0));
    fixture.set_project_unborn(1, true);
    let store = ClientStore::new(
        Arc::new(MemoryCache::new()),
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    let server = rt
        .block_on(store.add_server("T", &fixture.url(), Some(TOKEN)))
        .unwrap();
    cx.update(|cx| {
        cx.set_global(Theme::light());
        crate::widgets::input::bind_keys(cx);
    });
    let st = store.clone();
    wait_for_store(&st, server);
    let choices = project_choices(&Snapshot::read(&store));
    assert_eq!(choices.len(), 2);
    let s = store.clone();
    let (dialog, cx) =
        cx.add_window_view(move |window, cx| NewSessionDialog::new(s, choices, 0, window, cx));
    let created = Arc::new(Mutex::new(0));
    let c = created.clone();
    cx.update(|_, cx| {
        cx.subscribe(&dialog, move |_, event: &DialogEvent, _| {
            if matches!(event, DialogEvent::SessionCreated(_)) {
                *c.lock().unwrap() += 1;
            }
        })
        .detach();
    });

    // The worktree session fails with the hint. The dialog offers the repair.
    dialog.update(cx, |d, cx| d.test_submit(cx));
    wait_for(cx, "the error", |cx| {
        dialog.read_with(cx, |d, _| d.test_error().is_some())
    });
    dialog.read_with(cx, |d, _| {
        let error = d.test_error().unwrap();
        assert!(error.contains("does not name a commit"), "{error}");
        assert!(error.contains("first commit"), "{error}");
        assert!(d.test_repair_offered());
    });
    assert_eq!(*created.lock().unwrap(), 0);

    // Another project has no offer.
    dialog.update(cx, |d, _| d.test_select(1));
    assert!(!dialog.read_with(cx, |d, _| d.test_repair_offered()));
    dialog.update(cx, |d, _| d.test_select(0));
    dialog.update(cx, |d, cx| d.test_submit(cx));
    wait_for(cx, "the second error", |cx| {
        dialog.read_with(cx, |d, _| d.test_repair_offered() && !d.test_busy())
    });

    // A project change during a request is ignored. The offer stays with its project.
    dialog.update(cx, |d, cx| {
        d.test_submit(cx);
        d.test_select(1);
        assert_eq!(d.test_selected(), 0);
    });
    wait_for(cx, "the third error", |cx| {
        dialog.read_with(cx, |d, _| d.test_repair_offered() && !d.test_busy())
    });

    // The repair makes the commit. The user can create the session at once.
    dialog.update(cx, |d, cx| d.test_make_first_commit(cx));
    wait_for(cx, "the repair", |cx| {
        dialog.read_with(cx, |d, _| d.test_notice().is_some())
    });
    assert!(!fixture.project_is_unborn(1));
    dialog.read_with(cx, |d, _| {
        assert!(!d.test_repair_offered());
        assert!(d.test_error().is_none());
    });
    dialog.update(cx, |d, cx| d.test_submit(cx));
    wait_for(cx, "the session", |_| *created.lock().unwrap() == 1);
    store.shutdown();
}

fn wait_for_store(store: &ClientStore, server: perry_client_core::ServerId) {
    for _ in 0..600 {
        if !store.projects(server).is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timeout: projects");
}
