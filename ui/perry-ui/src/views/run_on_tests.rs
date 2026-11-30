//! Headless tests of the `run_on` tool row (WI-091). A prompt with the word `run_on` makes the
//! fixture call two fake `run_on` tools: `cargo test` on `mac-mini` (exit 0) and `make check`
//! on the selector `os=linux` (exit 2).

use super::draft_tests::{Rig, runtime, wait_for};
use super::shell::PerryApp;
use crate::model::transcript::{Row, ToolRow, WorkItem};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use perry_client_core::SessionKey;
use perry_protocol::PromptBehavior;

fn run_on_rows(app: &Entity<PerryApp>, cx: &mut VisualTestContext) -> Vec<ToolRow> {
    let Some(pane) = app.read_with(cx, |app, _| app.pane().cloned()) else {
        return Vec::new();
    };
    pane.read_with(cx, |p, _| {
        p.transcript()
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Work { items, .. } => Some(items),
                _ => None,
            })
            .flatten()
            .filter_map(|i| match i {
                WorkItem::Tool(t) if t.name == "run_on" => Some(t.clone()),
                _ => None,
            })
            .collect()
    })
}

fn work_id(app: &Entity<PerryApp>, cx: &mut VisualTestContext) -> Option<String> {
    let pane = app.read_with(cx, |app, _| app.pane().cloned())?;
    pane.read_with(cx, |p, _| {
        p.transcript().rows.iter().find_map(|r| match r {
            Row::Work { id, .. } => Some(id.clone()),
            _ => None,
        })
    })
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: String) {
    let bounds = bounds(cx, &selector).unwrap_or_else(|| panic!("no element {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn show_rows(app: &Entity<PerryApp>, cx: &mut VisualTestContext) {
    wait_for(cx, "the work log", |cx| work_id(app, cx).is_some());
    if bounds(cx, "run-on-row:call-run-on-1").is_none() {
        let id = work_id(app, cx).unwrap();
        click(cx, format!("work:{id}"));
    }
    wait_for(cx, "the run_on rows", |cx| {
        bounds(cx, "run-on-row:call-run-on-1").is_some()
            && bounds(cx, "run-on-row:call-run-on-2").is_some()
    });
}

fn start(cx: &mut TestAppContext, width: f32) -> (Rig, Entity<PerryApp>, &mut VisualTestContext) {
    let rig = Rig::start(cx, |_| {});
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
    let session = app.read_with(cx, |app, cx| {
        let snap = &app.test_model().read(cx).snapshot;
        SessionKey::new(snap.servers[0].id, snap.servers[0].sessions[0].id)
    });
    app.update_in(cx, |app, window, cx| app.open_session(session, window, cx));
    wait_for(cx, "the pane", |cx| {
        app.read_with(cx, |app, _| app.pane().is_some())
    });
    runtime()
        .block_on(rig.store.send_prompt(
            session,
            "please run_on the runners",
            PromptBehavior::Prompt,
            vec![],
        ))
        .unwrap();
    wait_for(cx, "both calls", |cx| {
        run_on_rows(&app, cx)
            .iter()
            .all(|r| r.run_on.as_ref().is_some_and(|x| x.result.is_some()))
            && run_on_rows(&app, cx).len() == 2
    });
    (rig, app, cx)
}

#[gpui::test]
async fn a_run_on_call_reads_its_target_command_exit_code_and_duration(cx: &mut TestAppContext) {
    let (_rig, app, cx) = start(cx, 1400.);
    let rows = run_on_rows(&app, cx);
    let first = rows[0].run_on.as_ref().unwrap();
    assert_eq!(first.target, "mac-mini");
    assert_eq!(first.command, "cargo test");
    let result = first.result.as_ref().unwrap();
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.duration.as_deref(), Some("12.3s"));
    assert!(result.output.starts_with("running 2 tests"));
    let second = rows[1].run_on.as_ref().unwrap();
    assert_eq!(second.selector_os(), Some("linux"));
    assert!(second.sync_back);
    assert_eq!(second.result.as_ref().unwrap().exit_code, Some(2));
    assert_eq!(second.runner(), "linux-box");
}

#[gpui::test]
async fn the_run_on_row_shows_and_folds_the_output(cx: &mut TestAppContext) {
    let (_rig, app, cx) = start(cx, 1400.);
    show_rows(&app, cx);
    // The output is folded until a click.
    assert!(bounds(cx, "run-on-body:call-run-on-1").is_none());
    click(cx, "run-on-row:call-run-on-1".to_owned());
    wait_for(cx, "the output", |cx| {
        bounds(cx, "run-on-body:call-run-on-1").is_some()
    });
    click(cx, "run-on-row:call-run-on-1".to_owned());
    wait_for(cx, "the fold", |cx| {
        bounds(cx, "run-on-body:call-run-on-1").is_none()
    });
}

#[gpui::test]
async fn the_run_on_row_draws_at_a_phone_width(cx: &mut TestAppContext) {
    let (_rig, app, cx) = start(cx, 390.);
    show_rows(&app, cx);
    let row = bounds(cx, "run-on-row:call-run-on-2").unwrap();
    assert!(f32::from(row.size.width) <= 390.0);
}

#[gpui::test]
async fn a_run_on_call_with_unknown_arguments_uses_the_normal_row(_cx: &mut TestAppContext) {
    use serde_json::json;
    // The parser needs `target` and `command` as text.
    assert!(
        crate::model::runners::run_on_info(&json!({"target": 1, "command": "x"}), None, "", false)
            .is_none()
    );
}
