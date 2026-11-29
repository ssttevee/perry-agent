//! Desktop demo: a local shell on a PTY in a GPUI window.
//!
//! The PTY is for this example only. The real PTY lives in the runner (WI-039).
//!
//! Run: `cargo run -p perry-terminal --example shell` (Zig 0.17 must be on PATH at build time).
//! `PERRY_TERMINAL_SMOKE_MS=3000` closes the window after 3 seconds.

use anyhow::{Context as _, Result};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use perry_terminal::{TerminalEvent, TerminalView};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::{cell::RefCell, io::Read as _, io::Write as _, rc::Rc, time::Duration};

fn main() -> Result<()> {
    let pty = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .context("cannot open a PTY")?;
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
    let mut cmd = CommandBuilder::new(shell);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    let mut child = pty
        .slave
        .spawn_command(cmd)
        .context("cannot start the shell")?;
    drop(pty.slave);

    let mut reader = pty
        .master
        .try_clone_reader()
        .context("cannot read the PTY")?;
    let writer = Rc::new(RefCell::new(
        pty.master.take_writer().context("cannot write the PTY")?,
    ));
    let master = Rc::new(RefCell::new(pty.master));

    // The reader thread sends the output to the UI thread. The handles of the terminal are `!Send`.
    let (tx, mut rx) = mpsc::unbounded::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.unbounded_send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    let smoke = std::env::var("PERRY_TERMINAL_SMOKE_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok());
    gpui_platform::application().run(move |cx| {
        if let Err(e) = cx.text_system().add_fonts(vec![std::borrow::Cow::Borrowed(
            perry_terminal::DEFAULT_FONT_BYTES,
        )]) {
            eprintln!("cannot load the font: {e}");
        }
        perry_terminal::bind_keys(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(900.), px(560.)), cx);
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |window, cx| {
                    let view = cx.new(|cx| TerminalView::new(80, 24, cx).expect("terminal"));
                    window.focus(&gpui::Focusable::focus_handle(&view, cx), cx);
                    view
                },
            )
            .expect("window");
        let view = window.entity(cx).expect("view");
        cx.subscribe(&view, move |_, event: &TerminalEvent, _cx| match event {
            TerminalEvent::Input(bytes) => {
                let mut w = writer.borrow_mut();
                let _ = w.write_all(bytes);
                let _ = w.flush();
            }
            TerminalEvent::Resize { cols, rows } => {
                let _ = master.borrow().resize(PtySize {
                    rows: *rows,
                    cols: *cols,
                    pixel_width: 0,
                    pixel_height: 0,
                });
            }
            TerminalEvent::Title(_) => {}
        })
        .detach();
        let feed_view = view.clone();
        cx.spawn(async move |cx| {
            while let Some(chunk) = rx.next().await {
                feed_view.update(cx, |v, cx| v.feed(&chunk, cx));
            }
            // The shell ended: close the window.
            cx.update(|cx| cx.quit());
        })
        .detach();
        if let Some(ms) = smoke {
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(ms))
                    .await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        }
        cx.activate(true);
    });
    let _ = child.kill();
    Ok(())
}
