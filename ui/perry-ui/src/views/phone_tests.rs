//! Headless tests of the phone shell (WI-068): the visible area, the tab close button on a
//! phone, the tab menu (right-click and long press), the drawer and the kept tabs. They run on
//! the GPUI test platform with the fixture server on 127.0.0.1.

use super::shell::{PerryApp, clamp_visible};
use super::store_model::StoreModel;
use crate::host::{Host, HostGlobal, LocalSettingsGlobal};
use crate::model::local_settings::LocalSettings;
use crate::model::panel::PanelTab;
use crate::theme::Theme;
use futures::future::LocalBoxFuture;
use gpui::{
    AppContext as _, Bounds, Entity, GestureTuning, Modifiers, MouseButton, TestAppContext,
    TouchEvent, TouchId, TouchPhase, VisualTestContext, point, px, size,
};
use perry_client_core::{
    ClientStore, MemoryCache, MemoryCredentials, Options, ServerId, SessionKey,
};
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

struct Env {
    _fixture: FixtureServer,
    store: ClientStore,
    key: SessionKey,
    app: Entity<PerryApp>,
}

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

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

fn wait_for(cx: &mut VisualTestContext, what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..600 {
        draw(cx);
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timeout: {what}");
}

/// A phone-width window (390 px) with the first session open and the panel open.
fn start<'a>(
    rt: &tokio::runtime::Runtime,
    cx: &'a mut TestAppContext,
) -> (Env, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let fixture = rt.block_on(FixtureServer::start("T", 0));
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
        cx.set_global(LocalSettingsGlobal(LocalSettings::in_memory()));
        crate::views::bind_keys(cx);
    });
    let s = store.clone();
    let (app, cx) = cx.add_window_view(move |window, cx| {
        let model = cx.new(|cx| StoreModel::new(s, cx));
        PerryApp::new(model, window, cx)
    });
    cx.simulate_resize(size(px(390.), px(844.)));
    let st = store.clone();
    wait_for(cx, "the sessions", move || {
        !st.server_sessions(server).is_empty()
    });
    let key = SessionKey::new(server, store.server_sessions(server)[0].id);
    app.update_in(cx, |app, window, cx| {
        app.open_session(key, window, cx);
        app.set_panel_open(true, cx);
        for tab in tabs() {
            app.panel_open_tab_for_test(tab, cx);
        }
    });
    draw(cx);
    (
        Env {
            _fixture: fixture,
            store,
            key,
            app,
        },
        cx,
    )
}

fn tabs() -> Vec<PanelTab> {
    ["a.rs", "b.rs", "c.rs", "d.rs"]
        .into_iter()
        .map(|p| PanelTab::File(p.to_owned()))
        .collect()
}

fn file(p: &str) -> PanelTab {
    PanelTab::File(p.to_owned())
}

fn open_tabs(env: &Env, cx: &mut VisualTestContext) -> Vec<PanelTab> {
    env.app.read_with(cx, |app, _| {
        app.panel()
            .session(env.key)
            .map(|s| s.tabs.clone())
            .unwrap_or_default()
    })
}

fn active(env: &Env, cx: &mut VisualTestContext) -> Option<PanelTab> {
    env.app.read_with(cx, |app, _| {
        app.panel().session(env.key).and_then(|s| s.active.clone())
    })
}

fn menu_open(env: &Env, cx: &mut VisualTestContext) -> bool {
    env.app.read_with(cx, |app, _| app.context_menu.is_some())
}

fn center(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Point<gpui::Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element {selector}"))
        .center()
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = center(cx, selector);
    cx.simulate_click(at, Modifiers::none());
}

fn touch(cx: &mut VisualTestContext, id: u64, phase: TouchPhase, at: gpui::Point<gpui::Pixels>) {
    cx.simulate_event(TouchEvent {
        id: TouchId(id),
        phase,
        position: at,
        predicted_position: None,
        force: None,
    });
}

#[gpui::test]
async fn the_visible_area_is_clamped_to_the_window(_cx: &mut TestAppContext) {
    let window = size(px(390.), px(844.));
    // A keyboard: the visual viewport is shorter.
    let kb = Bounds::new(point(px(0.), px(0.)), size(px(390.), px(500.)));
    assert_eq!(clamp_visible(kb, window), kb);
    // An empty area gives the whole window.
    let empty = Bounds::new(point(px(0.), px(0.)), size(px(390.), px(0.)));
    assert_eq!(
        clamp_visible(empty, window),
        Bounds::new(point(px(0.), px(0.)), window)
    );
    // An area that goes beyond the window is cut.
    let big = Bounds::new(point(px(0.), px(100.)), size(px(500.), px(900.)));
    let cut = clamp_visible(big, window);
    assert_eq!(f32::from(cut.size.width), 390.);
    assert_eq!(f32::from(cut.size.height), 744.);
}

#[gpui::test]
async fn the_close_button_of_the_active_tab_works_on_a_phone(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    // The last opened tab is active: index 3.
    assert_eq!(active(&env, cx), Some(file("d.rs")));
    let at = center(cx, "panel-tab-close-3");
    cx.simulate_click(at, Modifiers::none());
    draw(cx);
    assert_eq!(
        open_tabs(&env, cx),
        vec![file("a.rs"), file("b.rs"), file("c.rs")]
    );
    assert_eq!(active(&env, cx), Some(file("c.rs")));
}

#[gpui::test]
async fn a_right_click_opens_the_tab_menu_and_escape_closes_it(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let at = center(cx, "panel-tab-1");
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    draw(cx);
    assert!(menu_open(&env, cx));
    assert!(cx.debug_bounds("context-menu").is_some());
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(!menu_open(&env, cx));
}

#[gpui::test]
async fn a_click_outside_closes_the_menu(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let at = center(cx, "panel-tab-1");
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    draw(cx);
    assert!(menu_open(&env, cx));
    cx.simulate_click(point(px(5.), px(700.)), Modifiers::none());
    draw(cx);
    assert!(!menu_open(&env, cx));
    // The click did not reach the view below: all tabs are open.
    assert_eq!(open_tabs(&env, cx).len(), 4);
}

#[gpui::test]
async fn the_tab_menu_closes_tabs(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    // Close others of "b".
    let at = center(cx, "panel-tab-1");
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    draw(cx);
    let item = center(cx, "context-menu-item-1");
    cx.simulate_click(item, Modifiers::none());
    draw(cx);
    assert!(!menu_open(&env, cx));
    assert_eq!(open_tabs(&env, cx), vec![file("b.rs")]);
    assert_eq!(active(&env, cx), Some(file("b.rs")));
    // The only tab: Close others and Close to the right are off, and a click does nothing.
    let at = center(cx, "panel-tab-0");
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    draw(cx);
    let item = center(cx, "context-menu-item-2");
    cx.simulate_click(item, Modifiers::none());
    draw(cx);
    assert_eq!(open_tabs(&env, cx), vec![file("b.rs")]);
    // Close all (index 4: after the separator).
    let item = center(cx, "context-menu-item-4");
    cx.simulate_click(item, Modifiers::none());
    draw(cx);
    assert!(open_tabs(&env, cx).is_empty());
    assert!(!menu_open(&env, cx));
}

#[gpui::test]
async fn close_to_the_right_and_close_from_the_menu(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let at = center(cx, "panel-tab-1");
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    draw(cx);
    click(cx, "context-menu-item-2");
    draw(cx);
    assert_eq!(open_tabs(&env, cx), vec![file("a.rs"), file("b.rs")]);
    assert_eq!(active(&env, cx), Some(file("b.rs")));
    let at = center(cx, "panel-tab-0");
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    draw(cx);
    click(cx, "context-menu-item-0");
    draw(cx);
    assert_eq!(open_tabs(&env, cx), vec![file("b.rs")]);
}

#[gpui::test]
async fn a_long_press_opens_the_tab_menu(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let long = GestureTuning::default().long_press_duration;
    let at = center(cx, "panel-tab-2");
    touch(cx, 3, TouchPhase::Started, at);
    cx.executor()
        .advance_clock(long + Duration::from_millis(50));
    cx.run_until_parked();
    assert!(menu_open(&env, cx));
    touch(cx, 3, TouchPhase::Ended, at);
    draw(cx);
    // The menu stays after the finger lifts, and the tabs did not change.
    assert!(menu_open(&env, cx));
    assert_eq!(open_tabs(&env, cx).len(), 4);
}

#[gpui::test]
async fn a_short_touch_does_not_open_the_menu(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let long = GestureTuning::default().long_press_duration;
    let at = center(cx, "panel-tab-2");
    touch(cx, 1, TouchPhase::Started, at);
    cx.executor().advance_clock(long / 2);
    cx.run_until_parked();
    touch(cx, 1, TouchPhase::Ended, at);
    draw(cx);
    cx.executor().advance_clock(long * 2);
    cx.run_until_parked();
    assert!(!menu_open(&env, cx));
    // The tap activated the tab.
    assert_eq!(active(&env, cx), Some(file("c.rs")));
}

#[gpui::test]
async fn a_touch_that_moves_does_not_open_the_menu(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let long = GestureTuning::default().long_press_duration;
    let at = center(cx, "panel-tab-2");
    let moved = point(at.x + px(30.), at.y);
    touch(cx, 2, TouchPhase::Started, at);
    touch(cx, 2, TouchPhase::Moved, moved);
    cx.executor()
        .advance_clock(long + Duration::from_millis(50));
    cx.run_until_parked();
    touch(cx, 2, TouchPhase::Ended, moved);
    draw(cx);
    assert!(!menu_open(&env, cx));
}

#[gpui::test]
async fn the_tabs_stay_after_a_new_window(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    env.app.update(cx, |app, cx| {
        app.panel_mut().activate(env.key, &file("b.rs"));
        cx.notify();
    });
    // A new window with the same local settings, and the same store.
    let store = env.store.clone();
    let (app2, cx2) = cx.add_window_view(move |window, cx| {
        let model = cx.new(|cx| StoreModel::new(store, cx));
        PerryApp::new(model, window, cx)
    });
    let kept = app2.read_with(cx2, |app, _| app.panel().session(env.key).cloned());
    let kept = kept.expect("the tabs of the session");
    assert_eq!(kept.tabs, tabs());
    assert_eq!(kept.active, Some(file("b.rs")));
}
