//! Headless tests of the prompt images (WI-062): attach, remove, send, paste, the limits,
//! `images.blockImages`, and the image row in the transcript. They run the real views with the
//! real client store against the fixture server.

use super::draft_tests::{Rig, wait_for};
use super::session::SessionPane;
use super::shell::PerryApp;
use crate::host::{Host, HostGlobal, PickedFile};
use crate::model::transcript::Row;
use futures::future::LocalBoxFuture;
use gpui::{ClipboardEntry, ClipboardItem, Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::{ClientStore, ServerId, SessionKey};
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;

/// A 1x1 PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0xf8, 0xcf, 0xc0,
    0xf0, 0x1f, 0x00, 0x05, 0x00, 0x02, 0x01, 0xa5, 0xf6, 0x45, 0x40, 0x00, 0x00, 0x00, 0x00, 0x49,
    0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// A host with a file chooser that gives the files in `files` (once).
#[derive(Default)]
struct PickHost {
    files: RefCell<Vec<PickedFile>>,
    picks: RefCell<u32>,
}

impl Host for Rc<PickHost> {
    fn sign_in(
        &self,
        _: ClientStore,
        _: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn open_url(&self, _: &str) {}
    fn pick_images(&self) -> Option<LocalBoxFuture<'static, Result<Vec<PickedFile>, String>>> {
        *self.picks.borrow_mut() += 1;
        let files = std::mem::take(&mut *self.files.borrow_mut());
        Some(Box::pin(async move { Ok(files) }))
    }
}

struct Setup {
    rig: Rig,
    pane: Entity<SessionPane>,
    host: Rc<PickHost>,
}

/// The selectors of the views are `&'static str`. A test leaks a few small strings.
fn has(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
        .is_some()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let bounds = cx
        .debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn start(
    cx: &mut TestAppContext,
    setup: impl FnOnce(&perry_fixture::FixtureServer),
) -> (Setup, Entity<PerryApp>, &mut VisualTestContext) {
    let rig = Rig::start(cx, setup);
    let host = Rc::new(PickHost::default());
    let for_global = host.clone();
    cx.update(|cx| cx.set_global(HostGlobal(Rc::new(for_global))));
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

fn names(s: &Setup, cx: &mut VisualTestContext) -> Vec<String> {
    s.pane.read_with(cx, |p, _| p.test_attachment_names())
}

fn attach(s: &Setup, cx: &mut VisualTestContext, files: Vec<PickedFile>) {
    *s.host.files.borrow_mut() = files;
    click(cx, "attach");
}

fn png(name: &str) -> PickedFile {
    (name.to_owned(), PNG.to_vec())
}

#[gpui::test]
async fn the_attach_button_adds_a_chip_and_its_x_removes_it(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, |_| {});
    attach(&s, cx, vec![png("one.png"), png("two.png")]);
    wait_for(cx, "the chips", |cx| names(&s, cx).len() == 2);
    assert_eq!(*s.host.picks.borrow(), 1);
    assert!(has(cx, "attachment-1"));
    assert!(has(cx, "attachment-preview-2"));
    click(cx, "attachment-remove-1");
    assert_eq!(names(&s, cx), vec!["two.png".to_owned()]);
    assert!(!has(cx, "attachment-1"));
}

#[gpui::test]
async fn a_send_has_the_images_in_the_request_and_the_row(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, |_| {});
    attach(&s, cx, vec![png("one.png")]);
    wait_for(cx, "the chip", |cx| names(&s, cx).len() == 1);
    s.pane.update_in(cx, |p, window, cx| {
        p.test_set_text("look at this", window, cx);
        p.test_send(window, cx);
    });
    wait_for(cx, "the request", |_| {
        !s.rig.fixture.prompt_bodies().is_empty()
    });
    let body = s.rig.fixture.prompt_bodies().pop().unwrap();
    assert_eq!(body["text"], "look at this");
    assert_eq!(body["images"][0]["mime_type"], "image/png");
    let data = body["images"][0]["data"].as_str().unwrap();
    assert!(data.starts_with("iVBORw0KGgo"), "base64 with no prefix");
    // The chips go after a good send.
    wait_for(cx, "the chips to go", |cx| names(&s, cx).is_empty());
    // The fixture shows the message with its image. The row has a preview, and a click on it
    // opens the large view. A click on the large view closes it.
    let ix = wait_for_image_row(&s, cx);
    click(cx, &format!("user-image-{ix}-0"));
    assert!(has(cx, "image-zoom"));
    click(cx, "image-zoom");
    assert!(!has(cx, "image-zoom"));
}

fn wait_for_image_row(s: &Setup, cx: &mut VisualTestContext) -> usize {
    wait_for(cx, "the image row", |cx| {
        s.pane.read_with(cx, |p, _| {
            p.transcript()
                .rows
                .iter()
                .any(|r| matches!(r, Row::User { images, .. } if !images.is_empty()))
        })
    });
    cx.run_until_parked();
    s.pane.read_with(cx, |p, _| {
        p.transcript()
            .rows
            .iter()
            .position(|r| matches!(r, Row::User { images, .. } if images.len() == 1))
            .expect("a user row with one image")
    })
}

#[gpui::test]
async fn a_prompt_with_only_images_can_be_sent(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, |_| {});
    attach(&s, cx, vec![png("one.png")]);
    wait_for(cx, "the chip", |cx| names(&s, cx).len() == 1);
    // The send button is on, with no text.
    click(cx, "send");
    wait_for(cx, "the request", |_| {
        !s.rig.fixture.prompt_bodies().is_empty()
    });
    let body = s.rig.fixture.prompt_bodies().pop().unwrap();
    assert_eq!(body["text"], "");
    assert_eq!(body["images"].as_array().unwrap().len(), 1);
    let ix = wait_for_image_row(&s, cx);
    s.pane.read_with(cx, |p, _| {
        assert!(matches!(&p.transcript().rows[ix], Row::User { text, .. } if text.is_empty()));
    });
}

#[gpui::test]
async fn a_pasted_image_becomes_a_chip_and_its_text_goes_into_the_box(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, |_| {});
    let item = ClipboardItem {
        entries: vec![
            ClipboardEntry::String(gpui::ClipboardString::new("some text".to_owned())),
            ClipboardEntry::Image(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                PNG.to_vec(),
            )),
        ],
    };
    s.pane
        .update_in(cx, |p, window, cx| p.test_paste(item, window, cx));
    cx.run_until_parked();
    assert_eq!(names(&s, cx), vec!["pasted-1.png".to_owned()]);
    assert_eq!(
        s.pane.read_with(cx, |p, cx| p.test_prompt_text(cx)),
        "some text"
    );
}

#[gpui::test]
async fn the_limits_hold_for_every_source(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, |_| {});
    // A file that is not an image shows an error and adds nothing.
    s.pane.update(cx, |p, cx| {
        p.test_add_images(vec![("notes.txt".to_owned(), b"hello".to_vec())], cx)
    });
    assert!(names(&s, cx).is_empty());
    assert!(
        s.pane
            .read_with(cx, |p, _| p.test_error().unwrap_or("").to_owned())
            .contains("notes.txt")
    );
    // The fifth image is refused. The first four stay.
    s.pane.update(cx, |p, cx| {
        p.test_add_images((1..=5).map(|n| png(&format!("{n}.png"))).collect(), cx)
    });
    assert_eq!(names(&s, cx).len(), 4);
    assert!(
        s.pane
            .read_with(cx, |p, _| p.test_error().unwrap_or("").to_owned())
            .contains("4 images")
    );
    // The attach button is off, and a click does not open the chooser.
    click(cx, "attach");
    assert_eq!(*s.host.picks.borrow(), 0);
    // An image of more than 5 MB is refused.
    let mut big = PNG.to_vec();
    big.resize(5 * 1024 * 1024 + 1, 0);
    click(cx, "attachment-remove-1");
    s.pane.update(cx, |p, cx| {
        p.test_add_images(vec![("big.png".into(), big)], cx)
    });
    assert_eq!(names(&s, cx).len(), 3);
    assert!(
        s.pane
            .read_with(cx, |p, _| p.test_error().unwrap_or("").to_owned())
            .contains("big.png")
    );
}

#[gpui::test]
async fn block_images_stops_every_source(cx: &mut TestAppContext) {
    let (s, _app, cx) = start(cx, |f| {
        f.set_workspace_pi_setting("images", json!({"blockImages": true}));
    });
    wait_for(cx, "the setting", |cx| {
        s.pane.read_with(cx, |p, cx| p.test_images_blocked(cx))
    });
    // The button is off: a click does not open the chooser.
    click(cx, "attach");
    assert_eq!(*s.host.picks.borrow(), 0, "the chooser stays closed");
    let item = ClipboardItem {
        entries: vec![ClipboardEntry::Image(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            PNG.to_vec(),
        ))],
    };
    s.pane
        .update_in(cx, |p, window, cx| p.test_paste(item, window, cx));
    cx.run_until_parked();
    assert!(names(&s, cx).is_empty());
    assert!(
        s.pane
            .read_with(cx, |p, _| p.test_error().unwrap_or("").to_owned())
            .contains("blockImages")
    );
}
