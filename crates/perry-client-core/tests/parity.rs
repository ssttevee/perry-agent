//! The pi parity state and calls (WI-060): the new message types, the events, and the store
//! commands against a small in-process server.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use perry_client_core::pi_parity::{NoticeLevel, WidgetPlacement};
use perry_client_core::session::Message;
use perry_client_core::{
    Cache, ClientStore, MemoryCache, MemoryCredentials, Options, SessionKey, SessionView,
};
use perry_protocol::{SessionId, WorkspaceId};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

fn view_with(events: &[Value]) -> SessionView {
    let mut v = SessionView::default();
    for (i, e) in events.iter().enumerate() {
        v.apply_event(i as u64 + 1, e);
    }
    v
}

fn ui(method: &str, extra: Value) -> Value {
    let mut e = json!({"type": "extension_ui_request", "id": "u1", "method": method});
    for (k, v) in extra.as_object().unwrap() {
        e[k] = v.clone();
    }
    e
}

#[test]
fn custom_messages_arrive_from_events_and_entries() {
    let custom = json!({"role": "custom", "customType": "note", "content": "hello",
        "display": true, "timestamp": 10.0});
    let v = view_with(&[
        json!({"type": "message_start", "message": custom}),
        json!({"type": "message_end", "message": custom}),
        // The same message again does nothing.
        json!({"type": "message_end", "message": custom}),
    ]);
    assert_eq!(v.messages.len(), 1);
    assert!(
        matches!(&v.messages[0], Message::Custom { custom_type, text, display: true, .. }
        if custom_type == "note" && text == "hello")
    );
    assert!(v.unknown_events.is_empty());

    let entries = [
        json!({"type": "session", "id": "s"}),
        json!({"type": "custom_message", "customType": "x", "content": "hidden",
            "display": false, "timestamp": "2026-01-01T00:00:00.000Z"}),
        json!({"type": "compaction", "summary": "older work", "tokensBefore": 500,
            "firstKeptEntryId": "e1", "timestamp": "2026-01-01T00:01:00.000Z"}),
        json!({"type": "branch_summary", "summary": "other branch", "fromId": "f1",
            "timestamp": "2026-01-01T00:02:00.000Z"}),
        json!({"type": "message", "message": {"role": "user", "content": "hi", "timestamp": 1.0}}),
        json!({"type": "label", "targetId": "e1", "label": "x"}),
    ];
    let v = SessionView::from_entries(&entries);
    assert_eq!(v.messages.len(), 4);
    assert!(matches!(
        &v.messages[0],
        Message::Custom { display: false, .. }
    ));
    assert!(matches!(
        &v.messages[1],
        Message::CompactionSummary {
            tokens_before: 500,
            ..
        }
    ));
    assert!(matches!(&v.messages[2], Message::BranchSummary { from_id: Some(f), .. } if f == "f1"));
    // The cache keeps the new messages.
    let cached = SessionView::from_cache_entries(&v.to_cache_entries());
    assert_eq!(cached.messages, v.messages);
}

#[test]
fn compaction_events_set_the_status_and_add_the_summary_once() {
    let end = json!({"type": "compaction_end", "reason": "manual", "aborted": false,
        "willRetry": false, "result": {"summary": "short", "firstKeptEntryId": "e", "tokensBefore": 90}});
    let mut v = view_with(&[json!({"type": "compaction_start", "reason": "threshold"})]);
    assert_eq!(v.parity.compacting.as_deref(), Some("threshold"));
    v.apply_event(2, &end);
    assert_eq!(v.parity.compacting, None);
    assert_eq!(v.messages.len(), 1);
    // A message event for the same summary does not add a second row.
    v.apply_event(
        3,
        &json!({"type": "message_end", "message": {"role": "compactionSummary",
            "summary": "short", "tokensBefore": 90, "timestamp": 5.0}}),
    );
    assert_eq!(v.messages.len(), 1);
    assert!(v.unknown_events.is_empty());
    // An aborted compaction has no summary.
    v.apply_event(
        4,
        &json!({"type": "compaction_end", "reason": "manual", "aborted": true, "willRetry": false}),
    );
    assert_eq!(v.messages.len(), 1);
}

#[test]
fn retry_stats_errors_and_names() {
    let mut v = view_with(&[
        json!({"type": "auto_retry_start", "attempt": 2, "maxAttempts": 5,
        "delayMs": 4000, "errorMessage": "overloaded"}),
    ]);
    let retry = v.parity.retry.clone().unwrap();
    assert_eq!(
        (retry.attempt, retry.max_attempts, retry.delay_ms),
        (2, 5, 4000)
    );
    assert_eq!(retry.error_message, "overloaded");
    v.apply_event(
        2,
        &json!({"type": "auto_retry_end", "success": true, "attempt": 2}),
    );
    assert!(v.parity.retry.is_none());

    v.apply_event(
        3,
        &json!({"type": "stats", "tokens": {"input": 1, "output": 2, "cache_read": 0,
            "cache_write": 0, "total": 3}, "cost": 0.5, "context_window": 1000}),
    );
    let stats = v.parity.stats.clone().unwrap();
    assert_eq!(stats.tokens.total, 3);
    assert_eq!(
        stats.context_percent, None,
        "a missing percent stays unknown"
    );

    v.apply_event(
        4,
        &json!({"type": "extension_error", "extensionPath": "/x.ts", "event": "tool_call",
            "error": "boom"}),
    );
    assert_eq!(v.parity.errors[0].error, "boom");
    assert_eq!(v.parity.errors[0].seq, 4);
    v.apply_event(5, &json!({"type": "session_info_changed", "name": "Plan"}));
    assert_eq!(v.parity.session_name.as_deref(), Some("Plan"));
    assert!(v.unknown_events.is_empty());
}

#[test]
fn user_bash_streams_then_the_message_ends_it() {
    let mut v = view_with(&[
        json!({"type": "bash_execution_update", "id": "b1", "delta": "a\n"}),
        json!({"type": "bash_execution_update", "id": "b1", "delta": "b\n"}),
    ]);
    assert_eq!(v.parity.bash.as_ref().unwrap().output, "a\nb\n");
    // A new command starts with an empty output.
    v.apply_event(
        3,
        &json!({"type": "bash_execution_update", "id": "b2", "delta": "c"}),
    );
    assert_eq!(v.parity.bash.as_ref().unwrap().output, "c");
    v.apply_event(
        4,
        &json!({"type": "message_end", "message": {"role": "bashExecution", "command": "ls",
            "output": "c", "exitCode": 0, "cancelled": false, "truncated": false,
            "timestamp": 9.0}}),
    );
    assert!(v.parity.bash.is_none());
    assert!(matches!(&v.messages[0], Message::Bash { command, .. } if command == "ls"));
}

#[test]
fn extension_ui_requests_without_a_dialog() {
    let mut v = view_with(&[
        ui(
            "notify",
            json!({"message": "careful", "notifyType": "warning"}),
        ),
        ui(
            "setStatus",
            json!({"statusKey": "k", "statusText": "working"}),
        ),
        ui(
            "setWidget",
            json!({"widgetKey": "w", "widgetLines": ["a", "b"], "widgetPlacement": "belowEditor"}),
        ),
        ui("setTitle", json!({"title": "T"})),
        ui("set_editor_text", json!({"text": "draft"})),
    ]);
    assert_eq!(v.parity.notices[0].message, "careful");
    assert_eq!(v.parity.notices[0].level, NoticeLevel::Warning);
    assert_eq!(v.parity.statuses["k"], "working");
    assert_eq!(v.parity.widgets["w"].lines, ["a", "b"]);
    assert_eq!(
        v.parity.widgets["w"].placement,
        WidgetPlacement::BelowEditor
    );
    assert_eq!(v.parity.extension_title.as_deref(), Some("T"));
    let editor = v.parity.editor_request.clone().unwrap();
    assert_eq!((editor.seq, editor.text.as_str()), (5, "draft"));
    assert!(v.unknown_events.is_empty());
    // An undefined text or undefined lines remove the entry.
    v.apply_event(6, &ui("setStatus", json!({"statusKey": "k"})));
    v.apply_event(7, &ui("setWidget", json!({"widgetKey": "w"})));
    assert!(v.parity.statuses.is_empty() && v.parity.widgets.is_empty());
    // A dialog is not a parity event.
    v.apply_event(8, &ui("confirm", json!({"title": "Sure?", "message": "?"})));
    assert_eq!(v.unknown_events.len(), 1);
    // A process stop clears the extension state.
    v.apply_event(
        9,
        &ui("setStatus", json!({"statusKey": "k", "statusText": "x"})),
    );
    v.apply_event(
        10,
        &json!({"type": "perry_session_stopped", "reason": "idle"}),
    );
    assert!(v.parity.statuses.is_empty());
}

#[test]
fn notices_are_capped() {
    let events: Vec<Value> = (0..30)
        .map(|i| ui("notify", json!({"message": format!("n{i}")})))
        .collect();
    let v = view_with(&events);
    assert_eq!(v.parity.notices.len(), 20);
    assert_eq!(v.parity.notices[0].message, "n10");
}

#[test]
fn an_old_cache_without_parity_still_loads() {
    let v: SessionView = serde_json::from_value(json!({"messages": [], "streaming": null,
        "tools": {}, "running": false, "last_seq": 0, "sync": "cached", "unknown_events": []}))
    .unwrap();
    assert!(v.parity.stats.is_none());
}

#[derive(Clone, Default)]
struct Server {
    seen: Arc<Mutex<Vec<(String, String, String)>>>,
}

async fn any(State(s): State<Server>, method: Method, uri: Uri, body: Bytes) -> Response {
    let path = uri.path().to_owned();
    let query = uri.query().unwrap_or_default().to_owned();
    s.seen.lock().unwrap().push((
        method.to_string(),
        format!("{path}?{query}"),
        String::from_utf8_lossy(&body).into_owned(),
    ));
    let json = |v: Value| axum::Json(v).into_response();
    match path.rsplit('/').next().unwrap_or_default() {
        "commands" => json(json!({"items": [{"name": "review", "source": "prompt"}]})),
        "compact" => json(json!({"summary": "s", "tokens_before": 7})),
        "stats" => json(json!({"stats": {"tokens": {"total": 4}, "cost": 1.5,
            "context_percent": 12.0}})),
        "bash" => json(json!({"output": "x", "exit_code": 0})),
        "clear" => json(json!({"steering": ["a"], "follow_up": ["b"]})),
        "export" => json(json!({"path": "/ws/.perry/exports/s.html"})),
        "export.html" => (StatusCode::OK, "<html></html>").into_response(),
        "reload" => (
            StatusCode::CONFLICT,
            axum::Json(json!({"code": "busy", "message": "busy"})),
        )
            .into_response(),
        _ => json(json!({})),
    }
}

async fn store_with_server() -> (ClientStore, perry_client_core::ServerId, Server) {
    let server = Server::default();
    let app = Router::new().fallback(any).with_state(server.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let cache = Arc::new(MemoryCache::new());
    let id = cache.add_server("T", &format!("http://{addr}")).unwrap().id;
    let store = ClientStore::new(
        cache,
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    (store, id, server)
}

#[tokio::test]
async fn store_commands_use_the_new_endpoints() {
    let (store, server_id, server) = store_with_server().await;
    let ws: WorkspaceId = "018f6b2e-7c3c-7000-8000-000000000001".parse().unwrap();
    let sid: SessionId = "018f6b2e-7c3c-7000-8000-000000000002".parse().unwrap();
    let key = SessionKey::new(server_id, sid);

    let commands = store.commands(server_id, ws, None).await.unwrap();
    assert_eq!(commands.items[0].name, "review");
    let project = "018f6b2e-7c3c-7000-8000-000000000003".parse().unwrap();
    store.commands(server_id, ws, Some(project)).await.unwrap();

    let compact = store.compact(key, Some("keep code".into())).await.unwrap();
    assert_eq!(
        (compact.summary.as_str(), compact.tokens_before),
        ("s", Some(7))
    );

    // The stats go into the view.
    assert!(
        store
            .session_view(key)
            .is_none_or(|v| v.parity.stats.is_none())
    );
    let stats = store.refresh_stats(key).await.unwrap().unwrap();
    assert_eq!(stats.tokens.total, 4);
    assert_eq!(
        store
            .session_view(key)
            .unwrap()
            .parity
            .stats
            .unwrap()
            .context_percent,
        Some(12.0)
    );

    let bash = store.run_bash(key, "ls", true).await.unwrap();
    assert_eq!(bash.output, "x");
    store.abort_bash(key).await.unwrap();
    store.abort_retry(key).await.unwrap();
    let cleared = store.clear_queue(key).await.unwrap();
    assert_eq!(
        (cleared.steering, cleared.follow_up),
        (vec!["a".to_owned()], vec!["b".to_owned()])
    );
    assert_eq!(
        store.export_session(key).await.unwrap().path,
        "/ws/.perry/exports/s.html"
    );
    assert_eq!(store.download_export(key).await.unwrap(), b"<html></html>");
    let err = store.reload_session(key).await.unwrap_err();
    assert!(
        matches!(err, perry_client_core::Error::Api { status: 409, ref code, .. } if code == "busy")
    );

    let seen = server.seen.lock().unwrap().clone();
    let line = |i: usize| (seen[i].0.as_str(), seen[i].1.as_str());
    assert_eq!(
        line(0),
        (
            "GET",
            "/api/v1/workspaces/018f6b2e-7c3c-7000-8000-000000000001/commands?"
        )
    );
    assert!(
        seen[1]
            .1
            .ends_with("/commands?project=018f6b2e-7c3c-7000-8000-000000000003")
    );
    let body = |i: usize| serde_json::from_str::<Value>(&seen[i].2).unwrap();
    assert_eq!(body(2), json!({"instructions": "keep code"}));
    let bash_call = seen.iter().find(|c| c.1.contains("/bash?")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&bash_call.2).unwrap(),
        json!({"command": "ls", "exclude_from_context": true})
    );
    for path in [
        "/bash/abort",
        "/retry/abort",
        "/queue/clear",
        "/export",
        "/reload",
    ] {
        assert!(
            seen.iter()
                .any(|c| c.0 == "POST" && c.1.contains(&format!("{path}?"))),
            "{path}"
        );
    }
}
