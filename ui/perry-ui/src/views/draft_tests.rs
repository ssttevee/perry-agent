//! Headless tests of the draft session and of the transcript and prompt box views. They run the
//! real views with the real client store against the fixture server on 127.0.0.1.

use super::draft::{DraftEvent, DraftPane};
use super::router::MainView;
use super::shell::PerryApp;
use super::store_model::StoreModel;
use crate::host::{Host, HostGlobal};
use crate::model::snapshot::Snapshot;
use crate::theme::Theme;
use futures::future::LocalBoxFuture;
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use perry_client_core::{ClientStore, MemoryCache, MemoryCredentials, Options, ServerId};
use perry_fixture::{FailCreate, FixtureServer, TOKEN};
use perry_protocol::ProjectId;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct NoHost;

impl Host for NoHost {
    fn sign_in(
        &self,
        _: ClientStore,
        _: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn open_url(&self, _: &str) {}
}

pub(super) fn runtime() -> &'static tokio::runtime::Runtime {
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

pub(super) fn wait_for(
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

/// A fixture server, a store that is signed in to it, and the theme and host globals.
pub(super) struct Rig {
    pub fixture: FixtureServer,
    pub store: ClientStore,
}

impl Rig {
    pub fn start(cx: &mut TestAppContext, setup: impl FnOnce(&FixtureServer)) -> Self {
        let rt = runtime();
        cx.executor().allow_parking();
        let fixture = rt.block_on(FixtureServer::start("T", 0));
        setup(&fixture);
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
            cx.set_global(HostGlobal(Rc::new(NoHost)));
            super::bind_keys(cx);
        });
        for _ in 0..600 {
            if !store.projects(server).is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!store.projects(server).is_empty(), "timeout: projects");
        Rig { fixture, store }
    }

    pub fn model(&self, cx: &mut TestAppContext) -> Entity<StoreModel> {
        let store = self.store.clone();
        cx.new(|cx| StoreModel::new(store, cx))
    }

    /// The project with this index in the list of choices.
    pub fn project(&self, cx: &mut VisualTestContext, index: usize) -> (ServerId, ProjectId) {
        let _ = cx;
        let choices = crate::model::forms::project_choices(&Snapshot::read(&self.store));
        (choices[index].server, choices[index].project.id)
    }

    /// A draft pane in a window.
    pub fn draft<'a>(
        &self,
        cx: &'a mut TestAppContext,
        model: Entity<StoreModel>,
        index: usize,
    ) -> (Entity<DraftPane>, &'a mut VisualTestContext) {
        let choices = crate::model::forms::project_choices(&Snapshot::read(&self.store));
        let project = (choices[index].server, choices[index].project.id);
        cx.add_window_view(move |window, cx| DraftPane::new(model, Some(project), window, cx))
    }

    pub fn app<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<PerryApp>, &'a mut VisualTestContext) {
        let store = self.store.clone();
        cx.add_window_view(move |window, cx| {
            let model = cx.new(|cx| StoreModel::new(store, cx));
            PerryApp::new(model, window, cx)
        })
    }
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
async fn a_send_in_the_draft_makes_a_session_with_the_chosen_fields(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let events = capture(cx, &draft);
    let before = rig.fixture.session_count();
    // An empty text sends nothing.
    draft.update(cx, |d, cx| d.test_send("   ", cx));
    cx.run_until_parked();
    assert!(rig.fixture.creates().is_empty());

    draft.update(cx, |d, cx| d.test_send("Please look", cx));
    wait_for(cx, "the session", |_| !events.lock().unwrap().is_empty());
    let creates = rig.fixture.creates();
    assert_eq!(creates.len(), 1);
    assert_eq!(creates[0]["mode"], "worktree");
    assert_eq!(creates[0]["prompt"], "Please look");
    assert!(creates[0]["client_request_id"].as_str().unwrap().len() >= 32);
    assert_eq!(rig.fixture.session_count(), before + 1);
    let DraftEvent::Created { restore, .. } = events.lock().unwrap()[0].clone();
    assert!(restore.is_none());
    rig.store.shutdown();
}

#[gpui::test]
async fn a_failed_create_keeps_the_text_and_a_lost_answer_reuses_the_id(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let events = capture(cx, &draft);
    draft.update_in(cx, |d, window, cx| d.test_set_text("Keep me", window, cx));
    let id = draft.read_with(cx, |d, _| d.test_request_id().to_owned());
    let base = rig.fixture.session_count();

    // The request fails before the server made a session: the text stays, the error shows.
    rig.fixture.fail_next_create(FailCreate::Before);
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the error", |cx| {
        draft.read_with(cx, |d, _| d.test_error().is_some() && !d.test_busy())
    });
    assert_eq!(draft.read_with(cx, |d, cx| d.test_text(cx)), "Keep me");
    assert!(events.lock().unwrap().is_empty());
    assert_eq!(rig.fixture.session_count(), base);

    // The server makes the session, but the answer is lost.
    rig.fixture.fail_next_create(FailCreate::LostAnswer);
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the lost answer", |cx| {
        draft.read_with(cx, |d, _| d.test_error().is_some() && !d.test_busy())
    });
    let error = draft.read_with(cx, |d, _| d.test_error().unwrap().to_owned());
    assert!(error.contains("Send again"), "{error}");
    assert_eq!(draft.read_with(cx, |d, cx| d.test_text(cx)), "Keep me");
    assert_eq!(rig.fixture.session_count(), base + 1);
    assert!(events.lock().unwrap().is_empty());

    // The retry has the same id. The fixture returns the same session, and makes no second one.
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the retry", |_| !events.lock().unwrap().is_empty());
    assert_eq!(rig.fixture.session_count(), base + 1);
    let ids: Vec<_> = rig
        .fixture
        .creates()
        .iter()
        .map(|c| c["client_request_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.iter().all(|i| *i == id), "{ids:?} {id}");
    rig.store.shutdown();
}

#[gpui::test]
async fn a_prompt_error_opens_the_session_with_the_text_in_the_prompt_box(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(800.)));
    wait_for(cx, "the lists", |cx| {
        app.read_with(cx, |app, cx| {
            !app.test_model().read(cx).snapshot.servers.is_empty()
        })
    });
    app.update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
    wait_for(cx, "the draft", |cx| {
        app.read_with(cx, |app, _| app.draft_pane().is_some())
    });
    let draft = app.read_with(cx, |app, _| app.draft_pane().cloned().unwrap());
    draft.update_in(cx, |d, window, cx| {
        d.test_set_text("Do the thing", window, cx)
    });
    rig.fixture.fail_next_create(FailCreate::PromptError);
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the session pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    let pane = app.read_with(cx, |app, _| app.pane().cloned().unwrap());
    assert_eq!(
        pane.read_with(cx, |p, cx| p.test_prompt_text(cx)),
        "Do the thing"
    );
    let error = pane.read_with(cx, |p, _| p.test_error().unwrap().to_owned());
    assert!(error.contains("prompt was not sent"), "{error}");
    assert!(app.read_with(cx, |app, cx| matches!(
        app.main_view(cx),
        Some(MainView::Session(_))
    )));
    assert!(app.read_with(cx, |app, _| app.draft_pane().is_none()));
    // The fixture did not run the prompt: no prompt reached the session.
    assert!(rig.fixture.prompts().is_empty());
    rig.store.shutdown();
}

#[gpui::test]
async fn the_stop_button_aborts_a_running_session(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(800.)));
    wait_for(cx, "the lists", |cx| {
        app.read_with(cx, |app, cx| {
            !app.test_model().read(cx).snapshot.servers.is_empty()
        })
    });
    app.update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
    wait_for(cx, "the draft", |cx| {
        app.read_with(cx, |app, _| app.draft_pane().is_some())
    });
    let draft = app.read_with(cx, |app, _| app.draft_pane().cloned().unwrap());
    // "ask" makes the fixture wait for an answer, so the session runs for a while.
    draft.update_in(cx, |d, window, cx| {
        d.test_set_text("please ask me", window, cx)
    });
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the session pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    wait_for(cx, "the stop button", |cx| {
        cx.debug_bounds("stop-button").is_some()
    });
    let bounds = cx.debug_bounds("stop-button").unwrap();
    cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    wait_for(cx, "the abort", |_| !rig.fixture.aborted().is_empty());
    rig.store.shutdown();
}

#[gpui::test]
async fn an_edit_during_the_request_goes_to_the_new_session(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let events = capture(cx, &draft);
    draft.update_in(cx, |d, window, cx| d.test_set_text("first", window, cx));
    draft.update(cx, |d, cx| d.test_send_input(cx));
    // The request runs. The user types more text in the field.
    draft.update_in(cx, |d, window, cx| {
        d.test_set_text("first and more", window, cx)
    });
    wait_for(cx, "the session", |_| !events.lock().unwrap().is_empty());
    let DraftEvent::Created { restore, .. } = events.lock().unwrap()[0].clone();
    assert_eq!(restore, Some(("first and more".to_owned(), None)));
    assert_eq!(rig.fixture.creates()[0]["prompt"], "first");
    rig.store.shutdown();
}

/// Click the element with this debug selector.
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    wait_for(cx, selector, |cx| cx.debug_bounds(selector).is_some());
    let bounds = cx.debug_bounds(selector).unwrap();
    cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    cx.run_until_parked();
}

fn shown(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.debug_bounds(selector).is_some()
}

#[gpui::test]
async fn the_draft_sends_the_picked_model_and_thinking_level(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let events = capture(cx, &draft);
    let picker = draft.read_with(cx, |d, _| d.test_picker());
    // Before any choice the chip says "default model" and the request has no model.
    assert_eq!(picker.read_with(cx, |p, _| p.label()), "default model");
    click(cx, "draft-model-picker");
    click(cx, "model-row-deep/d2");
    click(cx, "think-xhigh");
    assert_eq!(rig.fixture.models_requests(), 1);
    assert_eq!(picker.read_with(cx, |p, _| p.label()), "Deep Two · xhigh");
    draft.update_in(cx, |d, window, cx| d.test_set_text("go", window, cx));
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the session", |_| !events.lock().unwrap().is_empty());
    let create = rig.fixture.creates().remove(0);
    assert_eq!(create["model"], "deep/d2");
    assert_eq!(create["thinking"], "xhigh");
    rig.store.shutdown();
}

#[gpui::test]
async fn a_thinking_level_alone_sends_the_default_model_with_it(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let events = capture(cx, &draft);
    click(cx, "draft-model-picker");
    // The fixture default is deep/d1. Its levels show before a pick.
    click(cx, "think-high");
    draft.update_in(cx, |d, window, cx| d.test_set_text("go", window, cx));
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the session", |_| !events.lock().unwrap().is_empty());
    let create = rig.fixture.creates().remove(0);
    assert_eq!(create["model"], "deep/d1");
    assert_eq!(create["thinking"], "high");
    rig.store.shutdown();
}

#[gpui::test]
async fn a_model_without_reasoning_shows_only_off(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let events = capture(cx, &draft);
    click(cx, "draft-model-picker");
    click(cx, "model-row-deep/d2");
    click(cx, "think-medium");
    assert!(shown(cx, "think-medium") && shown(cx, "think-default"));
    // A model without reasoning: only "off", and the old level is dropped.
    click(cx, "model-row-fast/f1");
    assert!(shown(cx, "think-off"));
    assert!(!shown(cx, "think-low") && !shown(cx, "think-default"));
    draft.update_in(cx, |d, window, cx| d.test_set_text("go", window, cx));
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the session", |_| !events.lock().unwrap().is_empty());
    let create = rig.fixture.creates().remove(0);
    assert_eq!(create["model"], "fast/f1");
    assert!(create.get("thinking").is_none(), "{create}");
    rig.store.shutdown();
}

#[gpui::test]
async fn the_filter_narrows_the_list(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    click(cx, "draft-model-picker");
    wait_for(cx, "the rows", |cx| {
        cx.debug_bounds("model-row-fast/f1").is_some()
    });
    assert!(shown(cx, "model-row-deep/d1"));
    let picker = draft.read_with(cx, |d, _| d.test_picker());
    picker.update_in(cx, |p, window, cx| p.test_set_filter("TWO", window, cx));
    wait_for(cx, "the filter", |cx| !shown(cx, "model-row-fast/f1"));
    assert!(shown(cx, "model-row-deep/d2"));
    assert!(!shown(cx, "model-row-deep/d1"));
    rig.store.shutdown();
}

#[gpui::test]
async fn a_list_error_shows_a_retry_and_a_missing_default_is_named(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |f| {
        f.set_models_fail(true);
        f.set_models_missing_default(true);
    });
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let picker = draft.read_with(cx, |d, _| d.test_picker());
    click(cx, "draft-model-picker");
    wait_for(cx, "the error", |cx| shown(cx, "models-retry"));
    assert!(picker.read_with(cx, |p, _| p.test_failed()));
    assert_eq!(picker.read_with(cx, |p, _| p.label()), "default model");
    rig.fixture.set_models_fail(false);
    click(cx, "models-retry");
    wait_for(cx, "the list", |cx| {
        picker.read_with(cx, |p, _| p.test_loaded())
    });
    assert_eq!(rig.fixture.models_requests(), 2);
    assert_eq!(
        picker.read_with(cx, |p, _| p.label()),
        "default model (not found)"
    );
    assert!(shown(cx, "model-row-fast/f1"));
    rig.store.shutdown();
}

#[gpui::test]
async fn a_live_session_sends_the_model_call_with_the_pick(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(800.)));
    wait_for(cx, "the lists", |cx| {
        app.read_with(cx, |app, cx| {
            !app.test_model().read(cx).snapshot.servers.is_empty()
        })
    });
    app.update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
    wait_for(cx, "the draft", |cx| {
        app.read_with(cx, |app, _| app.draft_pane().is_some())
    });
    let draft = app.read_with(cx, |app, _| app.draft_pane().cloned().unwrap());
    draft.update_in(cx, |d, window, cx| d.test_set_text("hello", window, cx));
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the session pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    click(cx, "model-picker");
    click(cx, "model-row-deep/d1");
    wait_for(cx, "the model call", |_| {
        rig.fixture.model_sets().len() == 1
    });
    let set = rig.fixture.model_sets().remove(0);
    assert_eq!(set["provider"], "deep");
    assert_eq!(set["model_id"], "d1");
    assert!(set.get("thinking").is_none(), "{set}");
    // A thinking level of the model in effect goes with the same model.
    click(cx, "think-high");
    wait_for(cx, "the second call", |_| {
        rig.fixture.model_sets().len() == 2
    });
    let set = rig.fixture.model_sets().remove(1);
    assert_eq!(
        (set["provider"].as_str(), set["model_id"].as_str()),
        (Some("deep"), Some("d1"))
    );
    assert_eq!(set["thinking"], "high");
    assert_eq!(set["session"], rig.fixture.model_sets()[0]["session"]);
    // A model without reasoning shows only "off".
    click(cx, "model-row-fast/f1");
    wait_for(cx, "the third call", |_| {
        rig.fixture.model_sets().len() == 3
    });
    assert!(shown(cx, "think-off") && !shown(cx, "think-high"));
    rig.store.shutdown();
}

#[gpui::test]
async fn a_model_change_from_outside_drops_the_level_of_the_old_model(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let picker = draft.read_with(cx, |d, _| d.test_picker());
    click(cx, "draft-model-picker");
    click(cx, "model-row-deep/d2");
    click(cx, "think-high");
    assert_eq!(
        picker.read_with(cx, |p, _| p.thinking().map(str::to_owned)),
        Some("high".to_owned())
    );
    picker.update(cx, |p, cx| p.set_current(Some("fast/f1".to_owned()), cx));
    assert_eq!(
        picker.read_with(cx, |p, _| p.thinking().map(str::to_owned)),
        None
    );
    assert_eq!(picker.read_with(cx, |p, _| p.label()), "Fast One");
    rig.store.shutdown();
}

#[gpui::test]
async fn a_user_message_shows_the_name_of_its_sender(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(800.)));
    wait_for(cx, "the lists", |cx| {
        app.read_with(cx, |app, cx| {
            !app.test_model().read(cx).snapshot.servers.is_empty()
        })
    });
    let server = rig.store.servers()[0].config.id;
    wait_for(cx, "the sessions", |_| {
        !rig.store.server_sessions(server).is_empty()
    });
    let key = perry_client_core::SessionKey::new(server, rig.store.server_sessions(server)[0].id);
    app.update_in(cx, |app, window, cx| app.open_session(key, window, cx));
    wait_for(cx, "the pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    // The fixture keeps the sender of each prompt that it gets. A prompt that came from the
    // fixture history (no record) has no sender.
    let store = rig.store.clone();
    let task = cx.update(|_, cx| {
        cx.spawn(async move |_| {
            store
                .send_prompt(
                    key,
                    "hello sender",
                    perry_protocol::PromptBehavior::Prompt,
                    vec![],
                )
                .await
        })
    });
    wait_for(cx, "the sender", |cx| {
        let pane = app.read_with(cx, |app, _| app.pane().cloned().unwrap());
        let senders = pane.read_with(cx, |p, _| p.test_row_senders());
        senders.iter().any(|(_, n)| n == "Fixture user")
    });
    drop(task);
    rig.store.shutdown();
}

#[gpui::test]
async fn a_restore_from_the_base_tip_shows_a_note(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(800.)));
    wait_for(cx, "the lists", |cx| {
        app.read_with(cx, |app, cx| {
            !app.test_model().read(cx).snapshot.servers.is_empty()
        })
    });
    app.update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
    wait_for(cx, "the draft", |cx| {
        app.read_with(cx, |app, _| app.draft_pane().is_some())
    });
    let draft = app.read_with(cx, |app, _| app.draft_pane().cloned().unwrap());
    draft.update_in(cx, |d, window, cx| d.test_set_text("Hi", window, cx));
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the session pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    let pane = app.read_with(cx, |app, _| app.pane().cloned().unwrap());

    // A restore of a session without a stored base commit shows a note.
    let server = rig.store.servers()[0].config.id;
    let archived = |rig: &Rig| {
        rig.store
            .server_sessions(server)
            .iter()
            .any(|s| s.archived_at.is_some())
    };
    rig.fixture.set_restored_from(Some("base_tip"));
    pane.update(cx, |p, cx| p.test_archive(true, cx));
    wait_for(cx, "archived", |_| archived(&rig));
    pane.update(cx, |p, cx| p.test_archive(false, cx));
    wait_for(cx, "the note", |cx| {
        pane.read_with(cx, |p, _| {
            p.test_notice().is_some() || p.test_error().is_some()
        })
    });
    let error = pane.read_with(cx, |p, _| p.test_error().map(str::to_owned));
    assert_eq!(error, None);
    let note = pane.read_with(cx, |p, _| p.test_notice().unwrap().to_owned());
    assert!(note.contains("current base branch"), "{note}");
    assert!(pane.read_with(cx, |p, _| p.test_error().is_none()));

    // A restore from the kept branch shows no note.
    rig.fixture.set_restored_from(Some("branch"));
    pane.update(cx, |p, cx| p.test_archive(true, cx));
    wait_for(cx, "archived again", |_| archived(&rig));
    pane.update(cx, |p, cx| p.test_archive(false, cx));
    wait_for(cx, "the note is gone", |cx| {
        pane.read_with(cx, |p, _| p.test_notice().is_none())
    });
    rig.store.shutdown();
}

#[gpui::test]
async fn the_top_bar_shows_the_worktree_status_and_loads_it_again_after_a_tool_call(
    cx: &mut TestAppContext,
) {
    let rig = Rig::start(cx, |f| f.set_worktree_counts(2, 1, 3));
    let (app, cx) = rig.app(cx);
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(800.)));
    wait_for(cx, "the lists", |cx| {
        app.read_with(cx, |app, cx| {
            !app.test_model().read(cx).snapshot.servers.is_empty()
        })
    });
    app.update_in(cx, |app, window, cx| app.open_draft(None, window, cx));
    wait_for(cx, "the draft", |cx| {
        app.read_with(cx, |app, _| app.draft_pane().is_some())
    });
    let draft = app.read_with(cx, |app, _| app.draft_pane().cloned().unwrap());
    draft.update(cx, |d, cx| {
        d.test_set_mode(perry_protocol::SessionMode::Worktree, cx)
    });
    draft.update_in(cx, |d, window, cx| {
        d.test_set_text("run a tool", window, cx)
    });
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the session pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    let key = app.read_with(cx, |app, _| app.selected.unwrap());
    let label =
        |cx: &mut VisualTestContext| app.read_with(cx, |app, cx| app.test_worktree_label(key, cx));

    // The first status comes when the session opens.
    wait_for(cx, "the first status", |cx| {
        label(cx).as_deref() == Some("↑2 ↓1 · 3 changed")
    });
    // The agent ends its `bash` call about a second later. The status is asked again.
    rig.fixture.set_worktree_counts(0, 0, 5);
    wait_for(cx, "the status after the tool call", |cx| {
        label(cx).as_deref() == Some("↑0 ↓0 · 5 changed")
    });
    assert_eq!(rig.fixture.worktree_status_requests(), 2);
    rig.store.shutdown();
}

#[gpui::test]
async fn the_draft_starts_a_chat_from_the_project_list(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let events = capture(cx, &draft);
    // The project list has "No project (chat)" at the top.
    assert!(shown(cx, "draft-mode-worktree"));
    click(cx, "draft-project-picker");
    click(cx, "draft-project-chat");
    assert!(draft.read_with(cx, |d, _| d.is_chat()));
    // A chat has no mode and no base branch.
    assert!(!shown(cx, "draft-mode-local"));
    assert!(!shown(cx, "draft-mode-worktree"));

    let before = rig.fixture.session_count();
    draft.update_in(cx, |d, window, cx| {
        d.test_set_text("Hello chat", window, cx)
    });
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the chat", |_| !events.lock().unwrap().is_empty());
    let creates = rig.fixture.creates();
    assert_eq!(creates.len(), 1);
    assert_eq!(creates[0]["prompt"], "Hello chat");
    assert!(creates[0].get("mode").is_none(), "{}", creates[0]);
    assert!(creates[0]["client_request_id"].as_str().unwrap().len() >= 32);
    assert_eq!(rig.fixture.session_count(), before + 1);
    let DraftEvent::Created { key, restore } = events.lock().unwrap()[0].clone();
    assert!(restore.is_none());
    let session = rig.store.server_sessions(key.server);
    let chat = session
        .iter()
        .find(|s| s.id == key.id)
        .expect("in the store");
    assert_eq!(chat.project_id, None);
    assert!(chat.worktree.is_none());

    // A project in the list ends the chat mode.
    click(cx, "draft-project-picker");
    draft.update(cx, |d, cx| {
        let project = d.project().unwrap();
        d.test_set_project(project, cx)
    });
    assert!(!draft.read_with(cx, |d, _| d.is_chat()));
    assert!(shown(cx, "draft-mode-worktree"));
    rig.store.shutdown();
}

#[gpui::test]
async fn a_failed_chat_create_keeps_the_text_and_reuses_the_id(cx: &mut TestAppContext) {
    let rig = Rig::start(cx, |_| {});
    let model = rig.model(cx);
    let (draft, cx) = rig.draft(cx, model, 0);
    let events = capture(cx, &draft);
    draft.update(cx, |d, cx| d.test_set_chat(cx));
    draft.update_in(cx, |d, window, cx| d.test_set_text("Keep me", window, cx));
    let id = draft.read_with(cx, |d, _| d.test_request_id().to_owned());
    let base = rig.fixture.session_count();
    rig.fixture.fail_next_create(FailCreate::LostAnswer);
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the lost answer", |cx| {
        draft.read_with(cx, |d, _| d.test_error().is_some() && !d.test_busy())
    });
    assert_eq!(draft.read_with(cx, |d, cx| d.test_text(cx)), "Keep me");
    assert_eq!(rig.fixture.session_count(), base + 1);
    draft.update(cx, |d, cx| d.test_send_input(cx));
    wait_for(cx, "the retry", |_| !events.lock().unwrap().is_empty());
    assert_eq!(rig.fixture.session_count(), base + 1);
    assert!(
        rig.fixture
            .creates()
            .iter()
            .all(|c| c["client_request_id"] == id.as_str())
    );
    rig.store.shutdown();
}
