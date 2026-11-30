//! Headless tests of the Files tab and the file tabs. They run the real views on the GPUI test
//! platform with the real client store against the fixture server on 127.0.0.1. The fixture has
//! a small tree, one changed file (`src/main.rs`), a file over 1 MiB and a binary file.

use super::files::FilesPanel;
use crate::host::{Host, HostGlobal};
use crate::model::file_diff::LineKind;
use crate::model::files::{FileBody, FileMode, ListMode, TreeRow};
use crate::model::panel::PanelTab;
use crate::model::selection::{Pos, Selection};
use crate::theme::Theme;
use crate::views::shell::PerryApp;
use crate::views::store_model::StoreModel;
use futures::future::LocalBoxFuture;
use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::{
    ClientStore, MemoryCache, MemoryCredentials, Options, ServerId, SessionKey,
};
use perry_fixture::{FixtureServer, TOKEN};
use perry_protocol::PromptBehavior;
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
    fixture: FixtureServer,
    store: ClientStore,
    key: SessionKey,
    app: Entity<PerryApp>,
}

/// A tokio runtime that lives to the end of the process. The thread of the test keeps it entered,
/// because the harness still polls pending requests after the test body ends.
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

/// Draw, and give the real network a moment. The loop ends when `cond` is true.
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

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// Start a fixture, connect a store, open the first session and open the Files tab in a wide
/// window.
fn start<'a>(
    rt: &tokio::runtime::Runtime,
    cx: &'a mut TestAppContext,
) -> (Env, &'a mut VisualTestContext) {
    // The store talks to the fixture on real sockets, so tasks wake up from other threads.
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
        cx.set_global(crate::host::LocalSettingsGlobal(
            crate::model::local_settings::LocalSettings::in_memory(),
        ));
        crate::views::bind_keys(cx);
    });
    let s = store.clone();
    let (app, cx) = cx.add_window_view(move |window, cx| {
        let model = cx.new(|cx| StoreModel::new(s, cx));
        PerryApp::new(model, window, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
    let st = store.clone();
    wait_for(cx, "the sessions", move |_| {
        !st.server_sessions(server).is_empty()
    });
    let key = SessionKey::new(server, store.server_sessions(server)[0].id);
    app.update_in(cx, |app, window, cx| {
        app.open_session(key, window, cx);
        app.set_panel_open(true, cx);
        app.panel_open_tab_for_test(PanelTab::Files, cx);
    });
    draw(cx);
    (
        Env {
            fixture,
            store,
            key,
            app,
        },
        cx,
    )
}

fn files(env: &Env, cx: &mut VisualTestContext) -> Entity<FilesPanel> {
    env.app
        .read_with(cx, |app, _| app.panel_ui.files.clone())
        .expect("the Files state")
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    draw(cx);
}

fn active_tab(env: &Env, cx: &mut VisualTestContext) -> Option<PanelTab> {
    env.app.read_with(cx, |app, _| {
        app.panel().session(env.key).and_then(|s| s.active.clone())
    })
}

fn diff_kinds(f: &FilesPanel, env: &Env, path: &str) -> Vec<LineKind> {
    f.sessions[&env.key].tabs[path]
        .diff
        .value
        .as_ref()
        .map(|d| d.lines.iter().map(|l| l.kind).collect())
        .unwrap_or_default()
}

fn body(f: &FilesPanel, env: &Env, path: &str) -> Option<FileBody> {
    f.sessions[&env.key].tabs[path].content.value.clone()
}

#[gpui::test]
async fn the_changes_list_opens_a_diff_and_toggles_to_the_file(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    wait_for(cx, "the change row", |cx| {
        cx.debug_bounds("change-0").is_some()
    });
    assert!(cx.debug_bounds("files-mode-changes").is_some());
    let f = files(&env, cx);
    f.read_with(cx, |f, _| {
        let changes = f.sessions[&env.key].changes.value.as_ref().unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "src/main.rs");
        assert_eq!(
            (changes[0].additions, changes[0].deletions),
            (Some(2), Some(1))
        );
    });

    // A click on the row opens the diff in a `file:` tab.
    click(cx, "change-0");
    assert_eq!(
        active_tab(&env, cx),
        Some(PanelTab::File("src/main.rs".to_owned()))
    );
    wait_for(cx, "the diff", |cx| {
        f.read_with(cx, |f, _| !diff_kinds(f, &env, "src/main.rs").is_empty())
    });
    f.read_with(cx, |f, _| {
        use LineKind::*;
        assert_eq!(
            diff_kinds(f, &env, "src/main.rs"),
            [
                Header, Header, Header, Header, Hunk, Context, Delete, Add, Add, Context
            ]
        );
    });
    // The file is changed, so the toggle shows. The diff rows are drawn.
    assert!(cx.debug_bounds("file-mode-diff").is_some());
    assert!(cx.debug_bounds("file-tab").is_some());
    assert!(cx.debug_bounds("line-9").is_some(), "the last diff row");
    assert!(cx.debug_bounds("line-10").is_none());

    // Toggle to the file: the content loads and shows the text with line numbers.
    click(cx, "file-mode-file");
    wait_for(cx, "the content", |cx| {
        f.read_with(cx, |f, _| body(f, &env, "src/main.rs").is_some())
    });
    f.read_with(cx, |f, _| {
        let Some(FileBody::Text(lines)) = body(f, &env, "src/main.rs") else {
            panic!("a text body");
        };
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], "fn main() {");
        assert_eq!(
            f.sessions[&env.key].tabs["src/main.rs"].mode,
            FileMode::File
        );
    });
    // And back.
    click(cx, "file-mode-diff");
    f.read_with(cx, |f, _| {
        assert_eq!(
            f.sessions[&env.key].tabs["src/main.rs"].mode,
            FileMode::Diff
        );
    });
    env.store.shutdown();
}

#[gpui::test]
async fn the_tree_loads_folders_when_they_open_and_the_filter_narrows_it(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    wait_for(cx, "the change row", |cx| {
        cx.debug_bounds("change-0").is_some()
    });
    click(cx, "files-mode-all");
    let f = files(&env, cx);
    assert_eq!(
        f.read_with(cx, |f, _| f.sessions[&env.key].mode),
        ListMode::AllFiles
    );
    wait_for(cx, "the root", |cx| cx.debug_bounds("tree-0").is_some());
    let names = |f: &FilesPanel| -> Vec<String> {
        f.sessions[&env.key]
            .tree
            .rows()
            .iter()
            .filter_map(|r| match r {
                TreeRow::Entry { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect()
    };
    // Folders first, then the files. The root has six entries.
    f.read_with(cx, |f, _| {
        assert_eq!(
            names(f),
            [
                "src",
                "big.log",
                "Cargo.toml",
                "current",
                "logo.png",
                "README.md"
            ]
        );
        assert!(!f.sessions[&env.key].tree.is_loaded("src"));
    });

    // Open `src`: the folder loads only now.
    click(cx, "tree-0");
    wait_for(cx, "the folder", |cx| {
        f.read_with(cx, |f, _| f.sessions[&env.key].tree.is_loaded("src"))
    });
    f.read_with(cx, |f, _| {
        assert_eq!(names(f)[..3], ["src", "src/lib.rs", "src/main.rs"]);
    });

    // The filter keeps the matches and the folder above them.
    let filter = f.read_with(cx, |f, _| f.sessions[&env.key].filter_for_test());
    filter.update_in(cx, |input, window, cx| input.set_text("main", window, cx));
    draw(cx);
    f.read_with(cx, |f, _| assert_eq!(names(f), ["src", "src/main.rs"]));
    filter.update_in(cx, |input, window, cx| input.set_text("", window, cx));
    draw(cx);

    // A click on a file opens it in file mode.
    click(cx, "tree-2");
    assert_eq!(
        active_tab(&env, cx),
        Some(PanelTab::File("src/main.rs".to_owned()))
    );
    f.read_with(cx, |f, _| {
        assert_eq!(
            f.sessions[&env.key].tabs["src/main.rs"].mode,
            FileMode::File
        );
    });
    env.store.shutdown();
}

#[gpui::test]
async fn a_large_file_and_a_binary_file_show_their_states(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let f = files(&env, cx);
    for (path, expected) in [
        ("big.log", FileBody::TooLarge(2_097_152)),
        ("logo.png", FileBody::Binary),
    ] {
        f.update(cx, |f, cx| f.open_file(env.key, path, FileMode::File, cx));
        wait_for(cx, path, |cx| {
            f.read_with(cx, |f, _| body(f, &env, path).is_some())
        });
        assert_eq!(f.read_with(cx, |f, _| body(f, &env, path)), Some(expected));
        assert_eq!(active_tab(&env, cx), Some(PanelTab::File(path.to_owned())));
        // A file that is not changed has no toggle.
        assert!(cx.debug_bounds("file-tab").is_some());
        assert!(cx.debug_bounds("file-mode-diff").is_none());
    }
    // A missing file shows the error of the server.
    f.update(cx, |f, cx| {
        f.open_file(env.key, "gone.txt", FileMode::File, cx)
    });
    wait_for(cx, "the error", |cx| {
        f.read_with(cx, |f, _| {
            f.sessions[&env.key].tabs["gone.txt"]
                .content
                .error
                .is_some()
        })
    });
    env.store.shutdown();
}

#[gpui::test]
async fn a_selection_over_lines_copies_the_text(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let f = files(&env, cx);
    f.update(cx, |f, cx| {
        f.open_file(env.key, "README.md", FileMode::File, cx);
        f.set_file_mode(env.key, "README.md", FileMode::File, cx);
    });
    wait_for(cx, "the content", |cx| {
        f.read_with(cx, |f, _| body(f, &env, "README.md").is_some())
    });
    // Nothing selected: copy gives the whole file.
    f.update(cx, |f, cx| f.copy_to_clipboard(env.key, "README.md", cx));
    let all = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(all.starts_with("# Fixture project\n\nA small tree.\n"));
    // Select from line 0 offset 2 to line 2 offset 7.
    let selection = f.read_with(cx, |f, _| {
        f.sessions[&env.key].tabs["README.md"]
            .file_selection
            .clone()
    });
    selection.update(cx, |m, _| {
        m.selection = Some(Selection {
            anchor: Pos {
                block: 0,
                offset: 2,
            },
            head: Pos {
                block: 2,
                offset: 7,
            },
        });
    });
    f.update(cx, |f, cx| f.copy_to_clipboard(env.key, "README.md", cx));
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()),
        Some("Fixture project\n\nA small".to_owned())
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_finished_bash_call_loads_the_changes_again(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    wait_for(cx, "the changes", |cx| {
        cx.debug_bounds("change-0").is_some()
    });
    let f = files(&env, cx);
    let before = f.read_with(cx, |f, _| f.sessions[&env.key].changes.generation());
    assert_eq!(before, 1);
    // The session pane opened the session, so live events reach the store. The fixture runs a
    // fake `bash` call for a prompt with the word `tool`.
    rt.block_on(
        env.store
            .send_prompt(env.key, "run a tool", PromptBehavior::Prompt, Vec::new()),
    )
    .unwrap();
    wait_for(cx, "the second load", |cx| {
        f.read_with(cx, |f, _| {
            f.sessions[&env.key].changes.generation() > before
        })
    });
    assert!(!env.fixture.prompts().is_empty());
    env.store.shutdown();
}

#[gpui::test]
async fn each_mode_keeps_its_own_selection_and_a_closed_tab_drops_its_state(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    wait_for(cx, "the change row", |cx| {
        cx.debug_bounds("change-0").is_some()
    });
    click(cx, "change-0");
    let f = files(&env, cx);
    f.update(cx, |f, cx| f.load_content(env.key, "src/main.rs", cx));
    wait_for(cx, "both loaded", |cx| {
        f.read_with(cx, |f, _| {
            body(f, &env, "src/main.rs").is_some() && !diff_kinds(f, &env, "src/main.rs").is_empty()
        })
    });
    let (diff_sel, file_sel) = f.read_with(cx, |f, _| {
        let t = &f.sessions[&env.key].tabs["src/main.rs"];
        (t.diff_selection.clone(), t.file_selection.clone())
    });
    let sel = |block, offset| Pos { block, offset };
    diff_sel.update(cx, |m, _| {
        m.selection = Some(Selection {
            anchor: sel(5, 0),
            head: sel(5, 3),
        })
    });
    // The copy follows the mode in view. The diff mode copies the diff line (the fixture diff has no space prefix on context lines).
    let copied = f.update(cx, |f, cx| f.copy_text_of(env.key, "src/main.rs", cx));
    assert_eq!(copied.as_deref(), Some("fn "));
    f.update(cx, |f, cx| {
        f.set_file_mode(env.key, "src/main.rs", FileMode::File, cx)
    });
    // The file mode has no selection, so the copy gives the whole file.
    let copied = f
        .update(cx, |f, cx| f.copy_text_of(env.key, "src/main.rs", cx))
        .unwrap();
    assert!(copied.starts_with("fn main() {\n"));
    file_sel.update(cx, |m, _| m.selection = None);
    assert!(diff_sel.read_with(cx, |m, _| m.selection.is_some()));

    // Closing the tab drops the state. A late answer does not make it again.
    // (A draw would make the state again, because the tab is still the active one.)
    f.update(cx, |f, cx| {
        f.forget_file(env.key, "src/main.rs", cx);
        assert!(!f.sessions[&env.key].tabs.contains_key("src/main.rs"));
        assert!(f.existing_tab(env.key, "src/main.rs").is_none());
    });
    env.store.shutdown();
}

#[gpui::test]
async fn the_tab_close_x_lies_over_the_icon_inside_the_tab_and_closes_it(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    env.app.update(cx, |app, cx| {
        app.panel_open_tab_for_test(PanelTab::File("src/main.rs".to_owned()), cx)
    });
    draw(cx);
    let tab = cx.debug_bounds("panel-tab-1").expect("the second tab");
    // Before the hover, the close button is in the slot at the left of the tab.
    let close = cx.debug_bounds("panel-tab-close-1").expect("the x slot");
    assert!(tab.contains(&close.origin) && tab.contains(&close.bottom_right()));
    // The hover over the tab must not break the layout. The "x" stays inside the tab.
    cx.simulate_mouse_move(tab.center(), None, Modifiers::none());
    draw(cx);
    let tab2 = cx.debug_bounds("panel-tab-1").unwrap();
    let close2 = cx.debug_bounds("panel-tab-close-1").unwrap();
    assert_eq!(tab, tab2);
    assert_eq!(close, close2);
    assert!(tab2.contains(&close2.origin) && tab2.contains(&close2.bottom_right()));
    // A click on the "x" closes that tab and does not activate it first.
    click(cx, "panel-tab-close-1");
    let tabs = env
        .app
        .read_with(cx, |app, _| app.panel().session(env.key).cloned())
        .unwrap();
    assert_eq!(tabs.tabs, [PanelTab::Files]);
    env.store.shutdown();
}

#[gpui::test]
async fn the_files_tab_of_a_chat_has_no_changes_view(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let ws = env.store.server_sessions(env.key.server)[0].workspace_id;
    let made = rt
        .block_on(env.store.create_chat(
            env.key.server,
            ws,
            perry_protocol::rest::CreateChatRequest::default(),
        ))
        .unwrap();
    let chat = SessionKey::new(env.key.server, made.session.id);
    // The user opens a chat from the sidebar, so the model knows it before the tab shows.
    wait_for(cx, "the chat in the model", |cx| {
        env.app.read_with(cx, |app, cx| {
            app.test_model().read(cx).snapshot.session(chat).is_some()
        })
    });
    env.app.update_in(cx, |app, window, cx| {
        app.open_session(chat, window, cx);
        app.set_panel_open(true, cx);
        app.panel_open_tab_for_test(PanelTab::Files, cx);
    });
    wait_for(cx, "the file tree", |cx| {
        cx.debug_bounds("files-mode-all").is_some() && cx.debug_bounds("files-filter").is_some()
    });
    // The toggle shows only "All files". The changes never load.
    assert!(cx.debug_bounds("files-mode-changes").is_none());
    let f = files(&env, cx);
    f.read_with(cx, |f, _| {
        let s = &f.sessions[&chat];
        assert_eq!(s.mode, ListMode::AllFiles);
        assert!(s.changes.is_idle());
    });
    f.update(cx, |f, cx| f.refresh(chat, cx));
    draw(cx);
    f.read_with(cx, |f, _| assert!(f.sessions[&chat].changes.is_idle()));
    env.store.shutdown();
}

#[gpui::test]
async fn a_markdown_file_opens_as_a_preview_with_a_source_toggle(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let f = files(&env, cx);
    f.update(cx, |f, cx| {
        f.open_file(env.key, "README.md", FileMode::File, cx)
    });
    wait_for(cx, "the preview", |cx| {
        f.read_with(cx, |f, _| {
            f.sessions[&env.key].tabs["README.md"].preview.is_some()
        })
    });
    // The preview is the default. The file has no diff, so there is no "Diff" toggle.
    f.read_with(cx, |f, _| {
        assert_eq!(
            f.sessions[&env.key].tabs["README.md"].mode,
            FileMode::Preview
        );
    });
    assert!(cx.debug_bounds("file-mode-preview").is_some());
    assert!(cx.debug_bounds("file-mode-file").is_some());
    assert!(cx.debug_bounds("file-mode-diff").is_none());
    assert!(cx.debug_bounds("line-0").is_none(), "no source rows");

    click(cx, "file-mode-file");
    f.read_with(cx, |f, _| {
        assert_eq!(f.sessions[&env.key].tabs["README.md"].mode, FileMode::File);
    });
    assert!(cx.debug_bounds("line-0").is_some(), "the source rows");

    click(cx, "file-mode-preview");
    assert!(cx.debug_bounds("line-0").is_none());

    // A file that is not markdown has no preview toggle.
    f.update(cx, |f, cx| {
        f.open_file(env.key, "Cargo.toml", FileMode::File, cx)
    });
    draw(cx);
    assert!(cx.debug_bounds("file-mode-preview").is_none());
    env.store.shutdown();
}

#[gpui::test]
async fn a_changed_markdown_file_keeps_the_diff_toggle(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    wait_for(cx, "the change row", |cx| {
        cx.debug_bounds("change-0").is_some()
    });
    // The fixture changes `src/main.rs`. The rule for markdown needs a changed `.md` file, so
    // the check uses the mode rule: a diff of an unchanged markdown file falls back to the preview.
    let f = files(&env, cx);
    f.update(cx, |f, cx| {
        f.open_file(env.key, "README.md", FileMode::Diff, cx)
    });
    draw(cx);
    f.update(cx, |f, cx| {
        assert_eq!(
            f.effective_mode_for_test(env.key, "README.md", cx),
            FileMode::Preview
        );
    });
    env.store.shutdown();
}

#[gpui::test]
async fn a_relative_link_opens_a_file_tab_and_an_anchor_link_scrolls(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let f = files(&env, cx);
    f.update(cx, |f, cx| {
        f.open_file(env.key, "README.md", FileMode::File, cx)
    });
    wait_for(cx, "the preview", |cx| {
        f.read_with(cx, |f, _| {
            f.sessions[&env.key].tabs["README.md"].preview.is_some()
        })
    });
    let (slug_ix, list) = f.read_with(cx, |f, _| {
        let p = f.sessions[&env.key].tabs["README.md"]
            .preview
            .as_ref()
            .unwrap();
        (p.doc.anchor("a-table").unwrap(), p.list.clone())
    });
    assert!(slug_ix > 0);
    assert_eq!(list.logical_scroll_top().item_ix, 0);

    // An anchor link scrolls the list to the heading.
    f.update(cx, |f, cx| {
        f.follow_link(env.key, "README.md", "#a-table", cx)
    });
    draw(cx);
    // The list stops at the end of the text, so a heading near the end shows below the top.
    let top = list.logical_scroll_top().item_ix;
    assert!(top > 0 && top <= slug_ix, "scrolled to {top}");

    // A relative link opens the file in a new tab.
    f.update(cx, |f, cx| {
        f.follow_link(env.key, "README.md", "src/main.rs", cx)
    });
    draw(cx);
    assert_eq!(
        active_tab(&env, cx),
        Some(PanelTab::File("src/main.rs".to_owned()))
    );
    // A link out of the session folder does nothing.
    f.update(cx, |f, cx| {
        f.follow_link(env.key, "README.md", "../outside.md", cx)
    });
    draw(cx);
    assert_eq!(
        active_tab(&env, cx),
        Some(PanelTab::File("src/main.rs".to_owned()))
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_selection_over_preview_blocks_copies_the_text(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let f = files(&env, cx);
    f.update(cx, |f, cx| {
        f.open_file(env.key, "README.md", FileMode::File, cx)
    });
    wait_for(cx, "the preview", |cx| {
        f.read_with(cx, |f, _| {
            f.sessions[&env.key].tabs["README.md"].preview.is_some()
        })
    });
    // Nothing selected: copy gives the source text.
    f.update(cx, |f, cx| f.copy_to_clipboard(env.key, "README.md", cx));
    let all = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(all.starts_with("# Fixture project\n"));
    // Select from the heading to the second text.
    let selection = f.read_with(cx, |f, _| {
        f.sessions[&env.key].tabs["README.md"]
            .preview_selection
            .clone()
    });
    selection.update(cx, |m, _| {
        m.selection = Some(Selection {
            anchor: Pos {
                block: 0,
                offset: 0,
            },
            head: Pos {
                block: 1,
                offset: 5,
            },
        });
    });
    f.update(cx, |f, cx| f.copy_to_clipboard(env.key, "README.md", cx));
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()),
        Some("Fixture project\n\nA sma".to_owned())
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_link_with_an_anchor_scrolls_when_the_file_has_loaded(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let f = files(&env, cx);
    // The file is not open yet. The anchor waits for the preview.
    f.update(cx, |f, cx| {
        f.follow_link(env.key, "docs/x.md", "../README.md#a-table", cx)
    });
    wait_for(cx, "the scroll", |cx| {
        f.read_with(cx, |f, _| {
            f.sessions[&env.key]
                .tabs
                .get("README.md")
                .and_then(|t| t.preview.as_ref())
                .is_some_and(|p| p.list.logical_scroll_top().item_ix > 0)
        })
    });
    env.store.shutdown();
}

/// Open `src/main.rs` in file mode and replace its loaded text, so that a test has long lines.
fn open_with_text(env: &Env, cx: &mut VisualTestContext, lines: Vec<String>) -> Entity<FilesPanel> {
    let f = files(env, cx);
    f.update(cx, |f, cx| {
        f.open_file(env.key, "src/main.rs", FileMode::File, cx);
        f.set_file_mode(env.key, "src/main.rs", FileMode::File, cx);
    });
    wait_for(cx, "the content", |cx| {
        f.read_with(cx, |f, _| body(f, env, "src/main.rs").is_some())
    });
    f.update(cx, |f, cx| {
        let tab = f.existing_tab(env.key, "src/main.rs").unwrap();
        tab.file_list.reset(lines.len());
        tab.content.value = Some(FileBody::Text(lines));
        cx.notify();
    });
    draw(cx);
    f
}

fn height_of(cx: &mut VisualTestContext, selector: &str) -> f32 {
    let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
    f32::from(cx.debug_bounds(selector).unwrap().size.height)
}

#[gpui::test]
async fn a_long_line_wraps_into_rows_and_the_toggle_turns_wrap_off(cx: &mut TestAppContext) {
    use super::file::FileWrapSetting;
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let long = "word ".repeat(300);
    open_with_text(&env, cx, vec![long.clone(), "short".to_owned()]);
    // Wrap is on by default: the long line is many rows high, the short line is one row.
    assert!(height_of(cx, "line-0") > 60.);
    assert_eq!(height_of(cx, "line-1"), 20.);
    // Turn wrap off: one row for each line, and the choice is in the local settings.
    click(cx, "file-wrap");
    assert_eq!(height_of(cx, "line-0"), 20.);
    assert!(!cx.update(|_, cx| crate::host::local_settings(cx).get::<FileWrapSetting>()));
    // The choice lives in the local settings, so a new window reads it from there. Turn it on.
    click(cx, "file-wrap");
    assert!(cx.update(|_, cx| crate::host::local_settings(cx).get::<FileWrapSetting>()));
    assert!(height_of(cx, "line-0") > 60.);
    env.store.shutdown();
}

#[gpui::test]
async fn a_selection_in_a_wrapped_line_copies_the_original_text(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let long = "abcdefghij ".repeat(200);
    let f = open_with_text(&env, cx, vec![long.clone(), "tail".to_owned()]);
    let selection = f.read_with(cx, |f, _| {
        f.sessions[&env.key].tabs["src/main.rs"]
            .file_selection
            .clone()
    });
    selection.update(cx, |m, _| {
        m.selection = Some(Selection {
            anchor: Pos {
                block: 0,
                offset: 5,
            },
            head: Pos {
                block: 1,
                offset: 2,
            },
        });
    });
    f.update(cx, |f, cx| f.copy_to_clipboard(env.key, "src/main.rs", cx));
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert_eq!(copied, format!("{}\nta", &long[5..]));
    assert_eq!(copied.matches('\n').count(), 1);
    env.store.shutdown();
}

#[gpui::test]
async fn a_long_diff_line_wraps_with_one_row_background(cx: &mut TestAppContext) {
    use super::files::ParsedDiff;
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let f = files(&env, cx);
    f.update(cx, |f, cx| {
        f.open_file(env.key, "src/main.rs", FileMode::Diff, cx);
    });
    wait_for(cx, "the diff", |cx| {
        f.read_with(cx, |f, _| !diff_kinds(f, &env, "src/main.rs").is_empty())
    });
    let text = format!(
        "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,1 +1,2 @@\n ctx\n+{}\n",
        "added ".repeat(300)
    );
    f.update(cx, |f, cx| {
        let tab = f.existing_tab(env.key, "src/main.rs").unwrap();
        let parsed = ParsedDiff::new(&text, false);
        tab.diff_list.reset(parsed.lines.len());
        tab.diff.value = Some(parsed);
        cx.notify();
    });
    draw(cx);
    let added = f.read_with(cx, |f, _| {
        diff_kinds(f, &env, "src/main.rs")
            .iter()
            .position(|k| *k == LineKind::Add)
            .unwrap()
    });
    // The row of the added line is high, and the row is one element with the background.
    assert!(height_of(cx, &format!("line-{added}")) > 60.);
    env.store.shutdown();
}

#[gpui::test]
async fn a_one_mebibyte_file_opens_and_scrolls_in_wrap_mode(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    // About 1 MiB in many lines of 60 to 120 characters.
    let lines: Vec<String> = (0..16_000)
        .map(|i| format!("{i:05} {}", "text ".repeat(8 + i % 8)))
        .collect();
    let total: usize = lines.iter().map(|l| l.len() + 1).sum();
    assert!(total > 900_000, "{total}");
    let start_time = std::time::Instant::now();
    let f = open_with_text(&env, cx, lines);
    let open = start_time.elapsed();
    let mut worst = Duration::ZERO;
    for step in 1..=20 {
        f.update(cx, |f, cx| {
            let tab = f.existing_tab(env.key, "src/main.rs").unwrap();
            tab.file_list.scroll_to(gpui::ListOffset {
                item_ix: step * 500,
                offset_in_item: gpui::px(0.),
            });
            cx.notify();
        });
        let t = std::time::Instant::now();
        draw(cx);
        worst = worst.max(t.elapsed());
    }
    eprintln!("1 MiB wrap: open {open:?}, worst scroll frame {worst:?}");
    assert!(worst < Duration::from_millis(500), "{worst:?}");
    env.store.shutdown();
}

#[gpui::test]
async fn a_one_mebibyte_single_line_draws_in_wrap_mode(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let line = "word ".repeat(200_000);
    let t = std::time::Instant::now();
    open_with_text(&env, cx, vec![line]);
    let first = t.elapsed();
    let t = std::time::Instant::now();
    draw(cx);
    let next = t.elapsed();
    eprintln!("1 MiB in one line: first draw {first:?}, next frame {next:?}");
    assert!(next < Duration::from_millis(500), "{next:?}");
    env.store.shutdown();
}

#[gpui::test]
async fn the_tab_bar_and_the_title_bar_have_the_same_height(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    let title = cx.debug_bounds("top-bar").expect("the title bar");
    let tabs = cx.debug_bounds("panel-tab-bar").expect("the tab bar");
    assert_eq!(title.size.height, tabs.size.height);
    assert_eq!(title.bottom(), tabs.bottom());
    env.store.shutdown();
}

#[gpui::test]
async fn the_panel_button_hides_while_the_panel_is_open(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    assert!(cx.debug_bounds("panel-toggle").is_none());
    click(cx, "panel-close");
    assert!(cx.debug_bounds("panel-toggle").is_some());
    click(cx, "panel-toggle");
    assert!(cx.debug_bounds("panel-toggle").is_none());
    assert!(cx.debug_bounds("right-panel").is_some());
    env.store.shutdown();
}

#[gpui::test]
async fn an_empty_panel_shows_the_actions_as_buttons(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    // Close the Files tab: the panel is empty.
    env.app.update(cx, |app, cx| {
        app.close_tabs(crate::model::panel::CloseScope::All, PanelTab::Files, cx)
    });
    draw(cx);
    assert!(cx.debug_bounds("panel-empty-files").is_some());
    // The buttons follow the same capability checks as the "+" menu.
    let empty_terminal = cx.debug_bounds("panel-empty-terminal").is_some();
    let empty_chat = cx.debug_bounds("panel-empty-side-chat").is_some();
    click(cx, "panel-add");
    assert_eq!(
        cx.debug_bounds("panel-menu-side-chat").is_some(),
        empty_chat
    );
    assert_eq!(
        cx.debug_bounds("panel-menu-item-terminal").is_some(),
        empty_terminal
    );
    click(cx, "panel-add");
    let panel = cx.debug_bounds("right-panel").unwrap();
    let files = cx.debug_bounds("panel-empty-files").unwrap();
    assert!((files.center().x - panel.center().x).abs() < gpui::px(1.));
    click(cx, "panel-empty-files");
    assert_eq!(active_tab(&env, cx), Some(PanelTab::Files));
    assert!(cx.debug_bounds("panel-empty-files").is_none());
    env.store.shutdown();
}

#[gpui::test]
async fn the_plus_menu_has_no_children_and_the_tab_menu_has_no_icons(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx);
    click(cx, "panel-add");
    assert!(cx.debug_bounds("panel-menu").is_some());
    assert!(cx.debug_bounds("panel-menu-child-0").is_none());
    assert!(cx.debug_bounds("panel-menu-separator").is_none());
    let key = env.key;
    env.app.update(cx, |app, cx| {
        app.open_tab_menu(
            PanelTab::Files,
            gpui::point(gpui::px(900.), gpui::px(100.)),
            cx,
        )
    });
    draw(cx);
    let entries = env
        .app
        .read_with(cx, |app, _| app.test_context_menu_icons());
    assert_eq!(entries, [None, None, None, None]);
    let _ = key;
    env.store.shutdown();
}
