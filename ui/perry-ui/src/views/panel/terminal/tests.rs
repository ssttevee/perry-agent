//! GPUI tests with the echo terminal of the fixture server.

use super::*;
use crate::host::{Host, HostGlobal};
use crate::model::panel::PanelTab;
use crate::theme::Theme;
use crate::views::store_model::StoreModel;
use futures::future::LocalBoxFuture;
use gpui::{TestAppContext, VisualTestContext, WindowAppearance};
use perry_client_core::{ClientStore, MemoryCache, MemoryCredentials, Options};
use perry_fixture::{FixtureServer, TOKEN};
use std::rc::Rc;
use std::sync::Arc;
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

pub(in crate::views::panel) struct Env {
    pub(in crate::views::panel) fixture: FixtureServer,
    pub(in crate::views::panel) app: Entity<PerryApp>,
    pub(in crate::views::panel) session: SessionKey,
}

/// A tokio runtime that lives to the end of the process (see the settings tests).
pub(in crate::views::panel) fn runtime() -> &'static tokio::runtime::Runtime {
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

pub(in crate::views::panel) fn wait_for(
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

/// Start a fixture, open the app, open the first session and the panel.
pub(in crate::views::panel) fn start(
    cx: &mut TestAppContext,
    setup: impl FnOnce(&FixtureServer),
) -> (Env, &mut VisualTestContext) {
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
        crate::views::bind_keys(cx);
    });
    let s = store.clone();
    let (app, cx) = cx.add_window_view(move |window, cx| {
        let model = cx.new(|cx| StoreModel::new(s, cx));
        PerryApp::new(model, window, cx)
    });
    let session = SessionKey::new(
        server,
        FixtureServer::session_id(10).parse().expect("session id"),
    );
    let st = store.clone();
    wait_for(cx, "the session", move |_| {
        st.server_sessions(server)
            .iter()
            .any(|s| s.id == session.id)
    });
    app.update_in(cx, |app, window, cx| {
        app.select(session, window, cx);
        app.set_panel_open(true, cx);
    });
    // The rights need the workspace of the session in the lists.
    wait_for(cx, "the workspace", |cx| {
        app.read_with(cx, |app, cx| {
            app.model.read(cx).snapshot.locate(session).is_some()
        })
    });
    (
        Env {
            fixture,
            app,
            session,
        },
        cx,
    )
}

pub(in crate::views::panel) fn keys(env: &Env, cx: &mut VisualTestContext) -> Vec<TerminalKey> {
    env.app.read_with(cx, |app, _| {
        app.panel_ui.terminals.entries.keys().copied().collect()
    })
}

pub(in crate::views::panel) fn view(
    env: &Env,
    key: TerminalKey,
    cx: &mut VisualTestContext,
) -> Entity<TerminalView> {
    env.app.read_with(cx, |app, _| {
        app.panel_ui.terminals.entries[&key].view.clone()
    })
}

fn screen(v: &Entity<TerminalView>, cx: &mut VisualTestContext) -> String {
    v.read_with(cx, |v, _| v.model().screen_text().unwrap_or_default())
}

pub(in crate::views::panel) fn tabs(env: &Env, cx: &mut VisualTestContext) -> Vec<PanelTab> {
    env.app.read_with(cx, |app, _| {
        app.panel()
            .session(env.session)
            .map(|s| s.tabs.clone())
            .unwrap_or_default()
    })
}

/// Make a terminal and wait for its first prompt.
pub(in crate::views::panel) fn open_terminal(env: &Env, cx: &mut VisualTestContext) -> TerminalKey {
    let before = keys(env, cx).len();
    env.app
        .update_in(cx, |app, window, cx| app.new_terminal(window, cx));
    wait_for(cx, "a terminal tab", |cx| keys(env, cx).len() == before + 1);
    let key = *keys(env, cx).last().unwrap();
    let v = view(env, key, cx);
    wait_for(cx, "the prompt", |cx| {
        screen(&v, cx).contains("Perry fixture terminal")
    });
    key
}

#[gpui::test]
async fn a_terminal_opens_echoes_typed_text_and_closes(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    let key = open_terminal(&env, cx);
    // The tab is the active tab and has the title of the server.
    assert_eq!(tabs(&env, cx), vec![PanelTab::Terminal(key.id.to_string())]);
    let label = env.app.read_with(cx, |app, _| {
        app.panel_ui.terminals.label(&key.id.to_string())
    });
    assert_eq!(label.as_ref(), "Terminal 1");
    let v = view(&env, key, cx);
    assert!(screen(&v, cx).contains("Perry fixture terminal"));

    // A paste is input: the fixture echoes the line.
    v.update(cx, |v, cx| v.paste_text("hello\r", cx));
    wait_for(cx, "the echo", |cx| screen(&v, cx).contains("echo: hello"));

    // The size that the server has is the size of the view.
    let size = v.read_with(cx, |v, _| v.model().size());
    wait_for(cx, "the size", |_| {
        env.fixture
            .terminals()
            .iter()
            .any(|(_, c, r)| (*c, *r) == size)
    });

    // The "x" of a running terminal asks first. "Keep open" keeps it.
    env.app.update(cx, |app, cx| {
        app.close_tab_request(PanelTab::Terminal(key.id.to_string()), cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("terminal-overlay").is_some());
    env.app.update(cx, |app, cx| {
        app.panel_ui.terminals.overlay = None;
        cx.notify();
    });
    assert_eq!(tabs(&env, cx).len(), 1);
    assert_eq!(env.fixture.terminals().len(), 1);

    // Confirm: the server closes the terminal and the tab goes.
    env.app.update(cx, |app, cx| {
        app.close_tab_request(PanelTab::Terminal(key.id.to_string()), cx);
        app.close_terminal_now(key, cx);
    });
    wait_for(cx, "the close", |cx| tabs(&env, cx).is_empty());
    assert!(env.fixture.terminals().is_empty());
    assert!(keys(&env, cx).is_empty());
}

#[gpui::test]
async fn a_size_goes_to_the_server_only_from_the_visible_tab(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    let key = open_terminal(&env, cx);
    let size = view(&env, key, cx).read_with(cx, |v, _| v.model().size());
    let server_size = |env: &Env| {
        let (_, c, r) = env.fixture.terminals().remove(0);
        (c, r)
    };
    // The visible tab sends the size of its view.
    wait_for(cx, "the size", |_| server_size(&env) == size);
    let store = env.app.read_with(cx, |app, cx| app.store(cx));
    // The panel closes: the tab is hidden. A size event of the view does not go out.
    env.app.update(cx, |app, cx| app.set_panel_open(false, cx));
    env.app.update(cx, |app, cx| {
        app.on_terminal_view_event(
            key,
            &TerminalEvent::Resize {
                cols: 120,
                rows: 40,
            },
            cx,
        )
    });
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(server_size(&env), size);
    // Another client changes the size. The tab shows again and sends its own size.
    store.terminal_resize(key, 90, 30).unwrap();
    wait_for(cx, "the other size", |_| server_size(&env).0 == 90);
    env.app.update(cx, |app, cx| app.set_panel_open(true, cx));
    wait_for(cx, "the size again", |_| server_size(&env) == size);
}

/// The bytes that bash writes for a prompt that fills a line of 47 columns (WI-098), and then
/// the typed `ls`. A line that has the prompt and `space CR` shows `ls` on the line below at
/// 47 columns, and on top of the prompt at 120 columns.
fn exact_width_prompt() -> Vec<u8> {
    let mut prompt = b"root@295033ad90e8:/ws/worktrees/hello/s-4734dca3# ".to_vec();
    assert_eq!(prompt.len(), 50, "the text of the prompt");
    prompt.truncate(47);
    let mut bytes = b"\x1b[?2004h".to_vec();
    bytes.extend_from_slice(&prompt);
    bytes.extend_from_slice(b" \r");
    bytes.extend_from_slice(b"ls");
    bytes
}

fn new_view(cx: &mut VisualTestContext, cols: u16, rows: u16) -> Entity<TerminalView> {
    cx.update(|_, cx| {
        cx.new(|cx| {
            let mut v = TerminalView::new(cols, rows, cx).expect("a model");
            v.set_shared_size(true);
            v
        })
    })
}

#[gpui::test]
async fn a_replay_with_sizes_gives_the_screen_of_the_live_stream(cx: &mut TestAppContext) {
    let (_env, cx) = start(cx, |_| {});
    let bytes = exact_width_prompt();
    // The client that watched from the start: the PTY has 47 columns all the time.
    let live = new_view(cx, 120, 20);
    live.update(cx, |v, cx| {
        v.set_grid(47, 20, cx);
        v.feed(&bytes, cx);
    });
    let live_screen = screen(&live, cx);
    assert!(
        live_screen.contains("\nls"),
        "ls is on the line below: {live_screen:?}"
    );
    // A client at 120 columns that feeds the bytes without the size shows a broken line.
    let broken = new_view(cx, 120, 20);
    broken.update(cx, |v, cx| v.feed(&bytes, cx));
    assert!(screen(&broken, cx).starts_with("lsot@"));
    // The replay has the start size: the same screen as the live client.
    let late = new_view(cx, 120, 20);
    late.update(cx, |v, cx| v.replay_sized(&bytes, Some((47, 20)), &[], cx));
    assert_eq!(screen(&late, cx), live_screen);
    assert_eq!(late.read_with(cx, |v, _| v.model().size()), (47, 20));
    // A resize inside the replay: the terminal had 120 columns for the first bytes and 47
    // for the rest. The late client applies it at the same place as the live client.
    let split = 9;
    let live2 = new_view(cx, 80, 20);
    live2.update(cx, |v, cx| {
        v.set_grid(120, 20, cx);
        v.feed(&bytes[..split], cx);
        v.set_grid(47, 20, cx);
        v.feed(&bytes[split..], cx);
    });
    let late2 = new_view(cx, 80, 20);
    late2.update(cx, |v, cx| {
        v.replay_sized(&bytes, Some((120, 20)), &[(split, 47, 20)], cx)
    });
    assert_eq!(screen(&late2, cx), screen(&live2, cx));
    assert_eq!(late2.read_with(cx, |v, _| v.model().size()), (47, 20));
}

#[gpui::test]
async fn the_grid_follows_the_pty_size_and_not_the_size_of_the_view(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    let key = open_terminal(&env, cx);
    let v = view(&env, key, cx);
    let fit = v.read_with(cx, |v, _| v.fit_size()).expect("a fit size");
    wait_for(cx, "the size of the view", |_| {
        env.fixture.terminals()[0].1 == fit.0 && env.fixture.terminals()[0].2 == fit.1
    });
    // A second client with a small view shows the terminal. The PTY gets the smallest size.
    let store2 = ClientStore::new(
        Arc::new(MemoryCache::new()),
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    let server2 = runtime()
        .block_on(store2.add_server("T", &env.fixture.url(), Some(TOKEN)))
        .unwrap();
    let key2 = TerminalKey::new(server2, key.id);
    store2.watch_terminal(key2).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let small = (fit.0.min(30) - 1, fit.1.min(8) - 1);
    store2.terminal_resize(key2, small.0, small.1).unwrap();
    wait_for(cx, "the grid has the small size", |cx| {
        v.read_with(cx, |v, _| v.model().size()) == small
    });
    // The view is larger than the grid, and the fit size of the view did not change.
    assert_eq!(v.read_with(cx, |v, _| v.fit_size()), Some(fit));
    // The small client hides: the grid grows back to the size of this view.
    store2.terminal_hidden(key2).unwrap();
    wait_for(cx, "the grid grows back", |cx| {
        v.read_with(cx, |v, _| v.model().size()) == fit
    });
    store2.shutdown();
}

#[gpui::test]
async fn a_hidden_page_or_a_closed_panel_stops_to_count_and_a_new_show_counts_again(
    cx: &mut TestAppContext,
) {
    let (env, cx) = start(cx, |_| {});
    let key = open_terminal(&env, cx);
    let v = view(&env, key, cx);
    let fit = v.read_with(cx, |v, _| v.fit_size()).expect("a fit size");
    let server_size = |env: &Env| {
        let (_, c, r) = env.fixture.terminals().remove(0);
        (c, r)
    };
    wait_for(cx, "the fit", |_| server_size(&env) == fit);
    // A second client with a small fit: the PTY is small.
    let store2 = ClientStore::new(
        Arc::new(MemoryCache::new()),
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    let server2 = runtime()
        .block_on(store2.add_server("T", &env.fixture.url(), Some(TOKEN)))
        .unwrap();
    let key2 = TerminalKey::new(server2, key.id);
    store2.watch_terminal(key2).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let big = (fit.0 + 40, fit.1 + 10);
    store2.terminal_resize(key2, big.0, big.1).unwrap();
    // This view is smaller, so it keeps deciding.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(server_size(&env), fit);
    // The page is hidden: this view does not count, so the other client decides.
    env.app
        .update(cx, |app, cx| app.on_page_visibility(false, cx));
    wait_for(cx, "the other size", |_| server_size(&env) == big);
    // The page shows again: the view counts again and the size is small again.
    env.app
        .update(cx, |app, cx| app.on_page_visibility(true, cx));
    wait_for(cx, "the fit again", |_| server_size(&env) == fit);
    // The same for a closed panel.
    env.app.update(cx, |app, cx| app.set_panel_open(false, cx));
    wait_for(cx, "the other size again", |_| server_size(&env) == big);
    env.app.update(cx, |app, cx| app.set_panel_open(true, cx));
    wait_for(cx, "the fit once more", |_| server_size(&env) == fit);
    store2.shutdown();
}

#[gpui::test]
async fn a_viewer_cannot_make_type_or_close_on_the_server(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |f| f.set_role(Some("viewer")));
    // The role comes with the workspace list.
    wait_for(cx, "no right", |cx| {
        env.app
            .read_with(cx, |app, cx| !app.can_edit_terminal(env.session, cx))
    });
    env.app
        .update_in(cx, |app, window, cx| app.new_terminal(window, cx));
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(200));
    assert!(env.fixture.terminals().is_empty());
    assert!(tabs(&env, cx).is_empty());
}

#[gpui::test]
async fn the_tab_closes_when_the_shell_exits(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    let key = open_terminal(&env, cx);
    let v = view(&env, key, cx);
    // The fixture shell exits after "exit", as a shell does after Ctrl-D.
    v.update(cx, |v, cx| v.paste_text("exit\r", cx));
    wait_for(cx, "the tab close", |cx| tabs(&env, cx).is_empty());
    assert!(keys(&env, cx).is_empty());
    assert!(
        env.app
            .read_with(cx, |app, _| app.panel_ui.terminals.overlay.is_none()),
        "no question and no error"
    );
}

#[gpui::test]
async fn a_close_on_another_client_closes_the_tab_here(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    let key = open_terminal(&env, cx);
    let store = env.app.read_with(cx, |app, cx| app.store(cx));
    // Another client sends the delete.
    runtime().block_on(store.close_terminal(key)).unwrap();
    wait_for(cx, "the tab close", |cx| tabs(&env, cx).is_empty());
    assert!(keys(&env, cx).is_empty());
}

#[gpui::test]
async fn a_terminal_that_ended_while_away_closes_its_tab_after_a_refresh(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    let key = open_terminal(&env, cx);
    // The server forgets the terminal without an event for this client.
    env.fixture.forget_terminals();
    env.app
        .update(cx, |app, cx| app.refresh_terminals(env.session, cx));
    wait_for(cx, "the tab close", |cx| tabs(&env, cx).is_empty());
    assert!(!keys(&env, cx).contains(&key));
}

#[gpui::test]
async fn closing_several_tabs_ends_all_shells_without_a_question(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    open_terminal(&env, cx);
    open_terminal(&env, cx);
    assert_eq!(env.fixture.terminals().len(), 2);
    let target = tabs(&env, cx)[0].clone();
    env.app.update(cx, |app, cx| {
        app.close_tabs(crate::model::panel::CloseScope::All, target, cx)
    });
    wait_for(cx, "the tabs close", |cx| tabs(&env, cx).is_empty());
    wait_for(cx, "the shells end", |_| env.fixture.terminals().is_empty());
    assert!(
        env.app
            .read_with(cx, |app, _| app.panel_ui.terminals.overlay.is_none())
    );
}

#[gpui::test]
async fn mod_j_shows_the_terminal_and_makes_one_if_none_exists(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    env.app
        .update_in(cx, |app, window, cx| app.show_terminal(window, cx));
    wait_for(cx, "the first terminal", |cx| tabs(&env, cx).len() == 1);
    // A second press shows the same tab and makes no new one.
    env.app
        .update_in(cx, |app, window, cx| app.show_terminal(window, cx));
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(tabs(&env, cx).len(), 1);
    assert_eq!(env.fixture.terminals().len(), 1);
}

#[gpui::test]
async fn mod_j_opens_a_terminal_that_another_client_made(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    // The server has a terminal that this client has not listed yet.
    let store = env.app.read_with(cx, |app, cx| app.store(cx));
    runtime()
        .block_on(store.create_terminal(env.session, 80, 24))
        .unwrap();
    env.app
        .update_in(cx, |app, window, cx| app.show_terminal(window, cx));
    wait_for(cx, "the tab", |cx| tabs(&env, cx).len() == 1);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(env.fixture.terminals().len(), 1);
}

#[gpui::test]
async fn the_terminal_colors_follow_the_theme(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    let key = open_terminal(&env, cx);
    let v = view(&env, key, cx);
    cx.update(|_, cx| {
        crate::theme::apply(
            crate::theme::ThemeChoice::Light,
            WindowAppearance::Light,
            cx,
        )
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let light = crate::theme::Theme::light().terminal_palette();
    assert_eq!(v.read_with(cx, |v, _| *v.palette()), light);
    // A change to the dark theme reaches the open terminal at once.
    cx.update(|_, cx| {
        crate::theme::apply(crate::theme::ThemeChoice::Dark, WindowAppearance::Light, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let dark = crate::theme::Theme::dark().terminal_palette();
    assert_eq!(v.read_with(cx, |v, _| *v.palette()), dark);
    assert_ne!(light.bg, dark.bg);
}

#[gpui::test]
async fn the_first_click_on_the_plus_button_works_while_a_terminal_has_focus(
    cx: &mut TestAppContext,
) {
    let (env, cx) = start(cx, |_| {});
    let key = open_terminal(&env, cx);
    let v = view(&env, key, cx);
    // Give the focus to the terminal, as a click in it does.
    cx.update(|window, cx| {
        let handle = v.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let focused = cx.update(|window, cx| v.read(cx).focus_handle(cx).is_focused(window));
    assert!(focused);
    let add = cx.debug_bounds("panel-add").expect("the + button");
    assert!(cx.debug_bounds("panel-menu").is_none());
    cx.simulate_click(add.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        cx.debug_bounds("panel-menu").is_some(),
        "the first click opened the menu"
    );
}

/// Type a mix of key events and text commits. The echo has the same order.
#[gpui::test]
async fn keys_and_text_commits_reach_the_terminal_in_order(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler;
    let (env, cx) = start(cx, |_| {});
    let key = open_terminal(&env, cx);
    let v = view(&env, key, cx);
    v.update_in(cx, |v, window, cx| {
        let handle = v.focus_handle(cx);
        window.focus(&handle, cx);
    });
    let key_down = |cx: &mut VisualTestContext, text: &str| {
        for source in text.chars() {
            cx.simulate_keystrokes(&source.to_string());
        }
    };
    let commit = |cx: &mut VisualTestContext, text: &str| {
        v.update_in(cx, |v, window, cx| {
            v.replace_text_in_range(None, text, window, cx)
        });
    };
    key_down(cx, "ab");
    commit(cx, "日本");
    key_down(cx, "c");
    commit(cx, "┌─\"'");
    key_down(cx, "d");
    // A dead key: the accent is marked and the next key commits the composed character.
    v.update_in(cx, |v, window, cx| {
        v.replace_and_mark_text_in_range(None, "´", None, window, cx)
    });
    assert_eq!(
        v.read_with(cx, |v, _| v.preedit().map(str::to_owned)),
        Some("´".to_owned())
    );
    cx.run_until_parked();
    assert!(!screen(&v, cx).contains("´"), "the preedit is not input");
    commit(cx, "é");
    assert_eq!(v.read_with(cx, |v, _| v.preedit().map(str::to_owned)), None);
    // An IME composition: preedit updates send nothing, the commit sends the text.
    for pre in ["に", "にほ", "にほんご"] {
        v.update_in(cx, |v, window, cx| {
            v.replace_and_mark_text_in_range(None, pre, None, window, cx)
        });
    }
    commit(cx, "日本語");
    // A platform that accepts the preedit as it is (`unmark_text`) commits it.
    v.update_in(cx, |v, window, cx| {
        v.replace_and_mark_text_in_range(None, "ん", None, window, cx);
        v.unmark_text(window, cx);
    });
    v.update(cx, |v, cx| v.paste_text("!\r", cx));
    wait_for(cx, "the echo", |cx| {
        screen(&v, cx).contains("echo: ab日本c┌─\"'dé日本語ん!")
    });
}

/// A tap on a key of the bar sends the bytes of the key, a sticky modifier applies to the
/// next typed key, and the terminal keeps the focus.
#[gpui::test]
async fn a_bar_key_sends_its_bytes_and_keeps_the_focus(cx: &mut TestAppContext) {
    use perry_terminal::keybar::BarKey;
    let (env, cx) = start(cx, |_| {});
    let key = open_terminal(&env, cx);
    let v = view(&env, key, cx);
    let sent = Rc::new(std::cell::RefCell::new(Vec::<u8>::new()));
    let _sub = cx.update(|_, cx| {
        let sent = sent.clone();
        cx.subscribe(&v, move |_, event: &TerminalEvent, _| {
            if let TerminalEvent::Input(bytes) = event {
                sent.borrow_mut().extend_from_slice(bytes);
            }
        })
    });
    v.update_in(cx, |v, window, cx| {
        let handle = v.focus_handle(cx);
        window.focus(&handle, cx);
        v.set_key_bar(false, true, cx);
    });
    let tap =
        |cx: &mut VisualTestContext, key: BarKey| v.update(cx, |v, cx| v.tap_bar_key(key, cx));
    tap(cx, BarKey::Tab);
    tap(cx, BarKey::Up);
    tap(cx, BarKey::Ctrl);
    cx.simulate_keystrokes("c");
    tap(cx, BarKey::Esc);
    assert_eq!(sent.borrow().as_slice(), b"\t\x1b[A\x03\x1b");
    // A modifier that text with no key cannot use is cleared, so it does not leak.
    sent.borrow_mut().clear();
    tap(cx, BarKey::Ctrl);
    v.update_in(cx, |v, window, cx| {
        use gpui::EntityInputHandler;
        v.replace_text_in_range(None, "日本", window, cx)
    });
    cx.simulate_keystrokes("c");
    assert_eq!(sent.borrow().as_slice(), "日本c".as_bytes());
    let focused = v.update_in(cx, |v, window, cx| v.focus_handle(cx).is_focused(window));
    assert!(focused, "a tap on the bar keeps the focus");
}

fn open_plus_menu(cx: &mut VisualTestContext) {
    let add = cx.debug_bounds("panel-add").expect("the + button");
    cx.simulate_click(add.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

#[gpui::test]
async fn the_plus_menu_lists_the_online_runners_and_opens_a_terminal_on_one(
    cx: &mut TestAppContext,
) {
    let (env, cx) = start(cx, |_| {});
    open_plus_menu(cx);
    // The fixture has an online macOS runner and an offline Linux runner.
    wait_for(cx, "the runner entry", |cx| {
        cx.debug_bounds("panel-menu-runner-0").is_some()
    });
    assert!(cx.debug_bounds("panel-menu-runner-1").is_none());
    let entry = cx.debug_bounds("panel-menu-runner-0").unwrap();
    cx.simulate_click(entry.center(), gpui::Modifiers::none());
    wait_for(cx, "a terminal tab", |cx| keys(&env, cx).len() == 1);
    let label = env.app.read_with(cx, |app, _| {
        let id = match &app.panel().session(env.session).unwrap().tabs[0] {
            PanelTab::Terminal(id) => id.clone(),
            other => panic!("not a terminal: {other:?}"),
        };
        app.panel_ui.terminals.label(&id).to_string()
    });
    assert!(label.starts_with("mac-mini"), "the tab title: {label}");
}

#[gpui::test]
async fn the_plus_menu_groups_the_terminals_and_lists_no_terminal_without_a_tab(
    cx: &mut TestAppContext,
) {
    let (env, cx) = start(cx, |_| {});
    // A terminal without a tab on the server.
    let store = env.app.read_with(cx, |app, cx| app.store(cx));
    runtime()
        .block_on(store.create_terminal(env.session, 80, 24))
        .unwrap();
    open_plus_menu(cx);
    wait_for(cx, "the runner entry", |cx| {
        cx.debug_bounds("panel-menu-runner-0").is_some()
    });
    let terminal = cx
        .debug_bounds("panel-menu-item-terminal")
        .unwrap()
        .origin
        .y;
    let runner = cx.debug_bounds("panel-menu-runner-0").unwrap().origin.y;
    let chat = cx.debug_bounds("panel-menu-side-chat").map(|b| b.origin.y);
    assert!(terminal < runner, "the runner entry follows Terminal");
    assert!(chat.is_none_or(|c| runner < c), "Side chat comes last");
    // The old list of terminals without a tab is gone.
    assert!(cx.debug_bounds("panel-menu-terminal-0").is_none());
}

#[gpui::test]
async fn an_offline_runner_gives_a_clear_error_and_no_tab(cx: &mut TestAppContext) {
    let (env, cx) = start(cx, |_| {});
    open_plus_menu(cx);
    wait_for(cx, "the runner entry", |cx| {
        cx.debug_bounds("panel-menu-runner-0").is_some()
    });
    // The runner goes offline after the menu loaded: a click gets the 409.
    let mac = env
        .app
        .read_with(cx, |app, cx| app.online_runners(env.session, cx))
        .remove(0);
    env.fixture.set_executor_status("mac-mini", false);
    // Use the stale entry, as a click in the old menu does.
    env.app
        .update_in(cx, |app, window, cx| app.new_terminal_on(mac, window, cx));
    wait_for(cx, "the error", |cx| {
        env.app.read_with(cx, |app, _| {
            matches!(&app.panel_ui.terminals.overlay, Some(Overlay::Error(t)) if t.contains("offline"))
        })
    });
    assert!(keys(&env, cx).is_empty());
    let text = env
        .app
        .read_with(cx, |app, _| format!("{:?}", app.panel_ui.terminals.overlay));
    assert!(text.contains("mac-mini"), "{text}");
    // After the event, the menu has no runner entry.
    wait_for(cx, "no online runner", |cx| {
        env.app
            .read_with(cx, |app, cx| app.online_runners(env.session, cx).is_empty())
    });
}

#[test]
fn a_new_terminal_starts_with_the_size_of_the_view() {
    let cell = gpui::size(px(7.8), px(17.));
    // A phone, 412 px wide, with the key bar: the view is 412 - 17 = 395 px wide.
    assert_eq!(start_grid(412., 844., true, cell), (50, 41));
    // The same phone without the key bar has more rows and the same columns.
    assert_eq!(start_grid(412., 844., false, cell), (50, 46));
    // A narrower phone.
    assert_eq!(start_grid(390., 844., true, cell).0, 47);
    // A docked panel on a desktop has no key bar.
    assert_eq!(start_grid(640., 900., false, cell), (79, 49));
}

#[test]
fn the_start_size_keeps_to_the_limits_of_the_protocol() {
    let cell = gpui::size(px(1.), px(1.));
    let (cols, rows) = start_grid(9000., 9000., false, cell);
    assert!(size_is_valid(cols, rows), "{cols}x{rows}");
    // A panel with no room still gives a valid size.
    let (cols, rows) = start_grid(0., 0., true, gpui::size(px(8.), px(17.)));
    assert!(size_is_valid(cols, rows), "{cols}x{rows}");
}
