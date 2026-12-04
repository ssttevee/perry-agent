//! The settings calls against a small in-process server that records each request.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use perry_client_core::{
    ClientStore, ConfigTarget, ConfigWrite, MemoryCache, MemoryCredentials, Options, ServerId,
    SyncState,
};
use perry_protocol::rest::{CreateProjectRequest, UpdateScheduleRequest};
use perry_protocol::{Role, ScheduleId, WorkspaceId};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

fn id(n: u64) -> String {
    format!("018f6b2e-7c3a-7b1e-8a4d-{n:012x}")
}

#[derive(Default)]
struct Recorded {
    /// Method, URI (as sent, with the encoding) and body.
    requests: Vec<(String, String, String)>,
    /// What to answer. The key is `METHOD path`.
    answers: Vec<(String, u16, Option<&'static str>, Value)>,
    /// The request headers and the full URI (with the query) of each request.
    sent: Vec<(HeaderMap, String)>,
}

type Shared = Arc<Mutex<Recorded>>;

async fn any(
    State(sh): State<Shared>,
    method: Method,
    uri: Uri,
    h: HeaderMap,
    body: Bytes,
) -> Response {
    let key = format!("{method} {}", uri.path());
    let mut rec = sh.lock().unwrap();
    rec.sent.push((h, uri.to_string()));
    rec.requests.push((
        method.to_string(),
        uri.path().to_owned(),
        String::from_utf8_lossy(&body).into_owned(),
    ));
    let Some((_, status, sync, json)) = rec.answers.iter().find(|a| a.0 == key).cloned() else {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"code": "not_found", "message": "no answer"})),
        )
            .into_response();
    };
    let mut response = if status == 204 {
        StatusCode::NO_CONTENT.into_response()
    } else {
        (StatusCode::from_u16(status).unwrap(), axum::Json(json)).into_response()
    };
    if let Some(sync) = sync {
        response
            .headers_mut()
            .insert("x-perry-sync", HeaderValue::from_static(sync));
    }
    response
}

struct Setup {
    store: ClientStore,
    server: ServerId,
    shared: Shared,
    _task: tokio::task::JoinHandle<()>,
}

async fn setup(answers: Vec<(&str, u16, Option<&'static str>, Value)>) -> Setup {
    let shared: Shared = Arc::new(Mutex::new(Recorded {
        requests: vec![],
        sent: vec![],
        answers: answers
            .into_iter()
            .map(|(k, s, h, v)| (k.to_owned(), s, h, v))
            .collect(),
    }));
    let app = Router::new().fallback(any).with_state(shared.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let cache = Arc::new(MemoryCache::new());
    let config = cache_add(&cache, addr);
    let store = ClientStore::new(
        cache,
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    Setup {
        store,
        server: config,
        shared,
        _task: task,
    }
}

fn cache_add(cache: &MemoryCache, addr: std::net::SocketAddr) -> ServerId {
    use perry_client_core::Cache;
    cache.add_server("T", &format!("http://{addr}")).unwrap().id
}

fn ws() -> WorkspaceId {
    id(1).parse().unwrap()
}

fn user_id() -> perry_protocol::UserId {
    id(7).parse().unwrap()
}

fn last(s: &Setup) -> (String, String, String) {
    s.shared.lock().unwrap().requests.last().cloned().unwrap()
}

fn config_file(path: &str, content: &str) -> Value {
    json!({"scope": "workspace", "workspace_id": id(1), "path": path, "content": content,
           "updated_by": id(7), "updated_at": "2026-01-01T00:00:00Z"})
}

#[tokio::test]
async fn config_put_keeps_the_sync_header_and_encodes_the_path() {
    let path = format!(
        "PUT /api/v1/workspaces/{}/config/files/skills/a%20b/SKILL.md",
        id(1)
    );
    let s = setup(vec![(
        &path,
        200,
        Some("pending"),
        config_file("skills/a b/SKILL.md", "hi"),
    )])
    .await;
    let saved = s
        .store
        .put_config_file(
            s.server,
            ConfigTarget::Workspace(ws()),
            "skills/a b/SKILL.md",
            "hi",
            ConfigWrite::Any,
        )
        .await
        .unwrap();
    assert_eq!(saved.sync, SyncState::Pending);
    assert_eq!(saved.value.content, "hi");
    let (method, uri, body) = last(&s);
    assert_eq!(method, "PUT");
    assert!(
        uri.ends_with("/config/files/skills/a%20b/SKILL.md"),
        "{uri}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"content": "hi"})
    );
}

#[tokio::test]
async fn config_delete_accepts_204_and_reads_the_header() {
    let s = setup(vec![
        (
            "DELETE /api/v1/config/global/files/AGENTS.md",
            204,
            Some("ok"),
            Value::Null,
        ),
        (
            "DELETE /api/v1/config/global/files/x.md",
            204,
            None,
            Value::Null,
        ),
    ])
    .await;
    let sync = s
        .store
        .delete_config_file(s.server, ConfigTarget::Global, "AGENTS.md")
        .await
        .unwrap();
    assert_eq!(sync, SyncState::Ok);
    let sync = s
        .store
        .delete_config_file(s.server, ConfigTarget::Global, "x.md")
        .await
        .unwrap();
    assert_eq!(sync, SyncState::Unknown);
}

#[tokio::test]
async fn a_bad_layer_returns_the_400_message() {
    let s = setup(vec![(
        "PUT /api/v1/config/global/files/settings.json",
        400,
        None,
        json!({"code": "bad_request", "message": "settings.json is not valid JSON"}),
    )])
    .await;
    let err = s
        .store
        .put_config_file(
            s.server,
            ConfigTarget::Global,
            "settings.json",
            "{",
            ConfigWrite::Any,
        )
        .await
        .unwrap_err();
    match err {
        perry_client_core::Error::Api {
            status, message, ..
        } => {
            assert_eq!(status, 400);
            assert_eq!(message, "settings.json is not valid JSON");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn secrets_send_only_the_value_in_the_body_and_list_names() {
    let list = format!("GET /api/v1/workspaces/{}/secrets", id(1));
    let put = format!("PUT /api/v1/workspaces/{}/secrets/provider.openai", id(1));
    let s = setup(vec![
        (
            &list,
            200,
            None,
            json!({"items": [{"scope": "workspace", "name": "provider.openai", "updated_at": "2026-01-01T00:00:00Z"}]}),
        ),
        (
            &put,
            200,
            Some("ok"),
            json!({"scope": "workspace", "name": "provider.openai", "updated_at": "2026-01-02T00:00:00Z"}),
        ),
    ])
    .await;
    let saved = s
        .store
        .put_secret(s.server, ws(), "provider.openai", "sk-test")
        .await
        .unwrap();
    assert_eq!(saved.sync, SyncState::Ok);
    assert_eq!(saved.value.name, "provider.openai");
    let (_, _, body) = last(&s);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"value": "sk-test"})
    );
    // The info type has no value field, so a value cannot leak through the list.
    let names = s.store.secrets(s.server, ws()).await.unwrap();
    assert_eq!(names.len(), 1);
    assert!(!format!("{names:?}").contains("sk-test"));
}

fn schedule_id() -> ScheduleId {
    id(5).parse().unwrap()
}

fn run_json() -> Value {
    json!({"id": id(6), "schedule_id": id(5), "session_id": null,
           "planned_at": "2026-01-01T00:00:00Z", "started_at": null, "finished_at": null,
           "outcome": null})
}

#[tokio::test]
async fn run_now_returns_the_run_and_a_409_is_an_api_error() {
    let ok = format!("POST /api/v1/schedules/{}/run", id(5));
    let s = setup(vec![(&ok, 200, None, json!({"run": run_json()}))]).await;
    let run = s.store.run_schedule(s.server, schedule_id()).await.unwrap();
    assert!(run.outcome.is_none());

    let s = setup(vec![(
        &ok,
        409,
        None,
        json!({"code": "conflict", "message": "a run is open"}),
    )])
    .await;
    let err = s
        .store
        .run_schedule(s.server, schedule_id())
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        perry_client_core::Error::Api { status: 409, .. }
    ));
}

#[tokio::test]
async fn a_schedule_patch_sends_null_to_clear_and_leaves_other_fields_out() {
    let path = format!("PATCH /api/v1/schedules/{}", id(5));
    let s = setup(vec![(
        &path,
        200,
        None,
        json!({"id": id(5), "workspace_id": id(1), "project_id": id(2), "name": "n",
               "cron": "0 3 * * *", "timezone": "UTC", "prompt": "p", "model": null,
               "worktree_mode": "checkout", "branch": null, "overlap": "skip",
               "catch_up": "skip", "enabled": true, "next_run_at": null, "created_by": null,
               "created_at": "2026-01-01T00:00:00Z"}),
    )])
    .await;
    let request = UpdateScheduleRequest {
        model: Some(None),
        enabled: Some(false),
        ..Default::default()
    };
    s.store
        .update_schedule(s.server, schedule_id(), request, None)
        .await
        .unwrap();
    let (_, _, body) = last(&s);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"model": null, "enabled": false})
    );
}

#[tokio::test]
async fn a_new_project_updates_the_project_list_of_the_store() {
    let create = format!("POST /api/v1/workspaces/{}/projects", id(1));
    let list = format!("GET /api/v1/workspaces/{}/projects", id(1));
    let project = perry_client_core_project(2, "api");
    let s = setup(vec![
        (&create, 201, None, project.clone()),
        (&list, 200, None, json!({"items": [project]})),
    ])
    .await;
    assert!(s.store.projects(s.server).is_empty());
    let created = s
        .store
        .create_project(
            s.server,
            ws(),
            CreateProjectRequest {
                slug: "api".into(),
                name: "api".into(),
                git_url: Some("https://git.example/api.git".into()),
                default_branch: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(created.slug, "api");
    assert_eq!(s.store.projects(s.server).len(), 1);
    let (_, _, _) = last(&s);
    let sent: Value = {
        let rec = s.shared.lock().unwrap();
        let post = rec.requests.iter().find(|r| r.0 == "POST").unwrap();
        serde_json::from_str(&post.2).unwrap()
    };
    assert_eq!(
        sent,
        json!({"slug": "api", "name": "api", "git_url": "https://git.example/api.git"})
    );
}

fn perry_client_core_project(n: u64, name: &str) -> Value {
    json!({"id": id(n), "workspace_id": id(1), "slug": name, "name": name, "git_url": null,
           "default_branch": "main", "path": format!("/ws/projects/{name}"),
           "created_at": "2026-01-01T00:00:00Z", "archived_at": null})
}

#[tokio::test]
async fn a_role_change_reloads_the_workspaces_and_me_reads_the_admin_flag() {
    let patch = format!("PATCH /api/v1/workspaces/{}/members/{}", id(1), id(7));
    let s = setup(vec![
        (
            &patch,
            200,
            None,
            json!({"workspace_id": id(1),
                   "user": {"id": id(7), "email": null, "display_name": "Sam", "is_admin": false,
                            "created_at": "2026-01-01T00:00:00Z", "last_seen_at": null},
                   "role": "viewer", "added_by": null, "added_at": "2026-01-01T00:00:00Z"}),
        ),
        (
            "GET /api/v1/workspaces",
            200,
            None,
            json!({"items": [{"id": id(1), "slug": "w", "name": "w", "owner_id": id(900),
                              "runner_state": "running", "runner_image": null,
                              "created_at": "2026-01-01T00:00:00Z", "archived_at": null,
                              "my_role": "viewer"}]}),
        ),
        (
            "GET /api/v1/me",
            200,
            None,
            json!({"user": {"id": id(7), "email": null, "display_name": "Sam", "is_admin": true,
                            "created_at": "2026-01-01T00:00:00Z", "last_seen_at": null}}),
        ),
    ])
    .await;
    let member = s
        .store
        .set_member_role(s.server, ws(), user_id(), Role::Viewer)
        .await
        .unwrap();
    assert_eq!(member.role, Role::Viewer);
    let workspaces = s.store.workspaces(s.server);
    assert_eq!(workspaces[0].my_role, Some(Role::Viewer));
    assert!(s.store.me(s.server).await.unwrap().is_admin);
}

fn link_json(link: &str, other: u64, name: &str) -> Value {
    json!({"id": link,
           "workspace": {"id": id(other), "name": name, "slug": name.to_lowercase()},
           "created_by": id(7), "created_at": "2026-12-04T10:00:00Z"})
}

#[tokio::test]
async fn workspace_links_list_create_and_remove() {
    let base = format!("/api/v1/workspaces/{}/links", id(1));
    let s = setup(vec![
        (
            &format!("GET {base}"),
            200,
            None,
            json!({"items": [link_json("l-1", 2, "Fabrum")]}),
        ),
        (
            &format!("POST {base}"),
            201,
            None,
            link_json("l-2", 3, "Docs"),
        ),
        (&format!("DELETE {base}/l-2"), 204, None, json!({})),
    ])
    .await;
    let links = s.store.workspace_links(s.server, ws()).await.unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].workspace.name, "Fabrum");
    assert_eq!(links[0].created_by.to_string(), id(7));

    let other: WorkspaceId = id(3).parse().unwrap();
    let made = s
        .store
        .create_workspace_link(s.server, ws(), other)
        .await
        .unwrap();
    assert_eq!(made.id, "l-2");
    let (method, _, body) = last(&s);
    assert_eq!(method, "POST");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"workspace_id": id(3)})
    );

    s.store
        .remove_workspace_link(s.server, ws(), "l-2")
        .await
        .unwrap();
    assert_eq!(last(&s).0, "DELETE");
}

#[tokio::test]
async fn workspace_link_errors_keep_status_and_code() {
    let base = format!("/api/v1/workspaces/{}/links", id(1));
    let s = setup(vec![
        (
            &format!("POST {base}"),
            409,
            None,
            json!({"code": "already_linked", "message": "already linked"}),
        ),
        (
            &format!("DELETE {base}/l-1"),
            403,
            None,
            json!({"code": "forbidden", "message": "no"}),
        ),
    ])
    .await;
    let other: WorkspaceId = id(3).parse().unwrap();
    let err = s
        .store
        .create_workspace_link(s.server, ws(), other)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        perry_client_core::Error::Api { status: 409, ref code, .. } if code == "already_linked"
    ));
    let err = s
        .store
        .remove_workspace_link(s.server, ws(), "l-1")
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        perry_client_core::Error::Api { status: 403, .. }
    ));
    // An older server has no route and answers 404.
    let err = s.store.workspace_links(s.server, ws()).await.unwrap_err();
    assert!(matches!(
        err,
        perry_client_core::Error::Api { status: 404, .. }
    ));
}

#[tokio::test]
async fn calls_on_an_unknown_server_fail() {
    let s = setup(vec![]).await;
    let err = s.store.me(ServerId(999)).await.unwrap_err();
    assert!(matches!(err, perry_client_core::Error::UnknownServer(_)));
}

#[tokio::test]
async fn config_writes_send_the_condition_and_a_412_is_a_distinct_error() {
    let path = format!("PUT /api/v1/workspaces/{}/config/files/AGENTS.md", id(1));
    let s = setup(vec![(
        &path,
        412,
        None,
        json!({"code": "precondition_failed", "message": "changed by someone else"}),
    )])
    .await;
    let target = ConfigTarget::Workspace(ws());
    for (when, name, value) in [
        (ConfigWrite::Replace(7), "if-match", "7"),
        (ConfigWrite::Create, "if-none-match", "*"),
    ] {
        let err = s
            .store
            .put_config_file(s.server, target, "AGENTS.md", "x", when)
            .await
            .unwrap_err();
        assert!(err.is_precondition_failed(), "{err}");
        let sent = s.shared.lock().unwrap().sent.last().cloned().unwrap().0;
        assert_eq!(sent.get(name).unwrap(), value);
    }
    // No condition: no header.
    let _ = s
        .store
        .put_config_file(s.server, target, "AGENTS.md", "x", ConfigWrite::Any)
        .await;
    let sent = s.shared.lock().unwrap().sent.last().cloned().unwrap().0;
    assert!(sent.get("if-match").is_none() && sent.get("if-none-match").is_none());
}

#[tokio::test]
async fn schedule_update_sends_the_revision_and_user_lookup_sends_the_query() {
    let s = setup(vec![
        (
            &format!("PATCH /api/v1/schedules/{}", id(5001)),
            412,
            None,
            json!({"code": "precondition_failed", "message": "changed"}),
        ),
        (
            "GET /api/v1/users",
            200,
            None,
            json!({"items": [{"id": id(7), "email": "a@x.test", "display_name": "A", "is_admin": false,
                              "created_at": "2026-01-01T00:00:00Z", "last_seen_at": null}]}),
        ),
    ])
    .await;
    let err = s
        .store
        .update_schedule(
            s.server,
            id(5001).parse().unwrap(),
            UpdateScheduleRequest::default(),
            Some(4),
        )
        .await
        .unwrap_err();
    assert!(err.is_precondition_failed());
    let sent = s.shared.lock().unwrap().sent.last().cloned().unwrap().0;
    assert_eq!(sent.get("if-match").unwrap(), "4");

    let users = s.store.search_users(s.server, "a b&c").await.unwrap();
    assert_eq!(users.len(), 1);
    let uri = s.shared.lock().unwrap().sent.last().cloned().unwrap().1;
    assert!(
        uri.ends_with("/api/v1/users?query=a+b%26c")
            || uri.ends_with("/api/v1/users?query=a%20b%26c"),
        "{uri}"
    );
}

#[tokio::test]
async fn environment_settings_send_the_revision_and_keep_the_error_codes() {
    let global = "/api/v1/config/global/env";
    let ws_path = format!("/api/v1/workspaces/{}/env", id(1));
    let s = setup(vec![
        (
            &format!("GET {global}"),
            200,
            None,
            json!({"items": [{"name": "A", "value": "1"}], "revision": 4}),
        ),
        (
            &format!("PUT {global}"),
            409,
            None,
            json!({"code": "conflict", "message": "old revision"}),
        ),
        (
            &format!("GET {ws_path}"),
            200,
            None,
            json!({"items": [{"name": "B", "unset": true}],
                   "inherited": [{"name": "A", "value": "1"}],
                   "effective": [{"name": "A", "value": "1", "source": "instance"}],
                   "revision": 2}),
        ),
        (
            &format!("PUT {ws_path}"),
            400,
            None,
            json!({"code": "reserved_name", "message": "reserved"}),
        ),
    ])
    .await;
    let got = s.store.global_env(s.server).await.unwrap();
    assert_eq!((got.items.len(), got.revision), (1, 4));
    let put = perry_protocol::env_settings::PutGlobalEnv {
        items: got.items,
        revision: got.revision,
    };
    let err = s.store.put_global_env(s.server, &put).await.unwrap_err();
    assert!(
        matches!(&err, perry_client_core::Error::Api { status: 409, code, .. } if code == "conflict")
    );
    let (method, _, body) = last(&s);
    assert_eq!(method, "PUT");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"items": [{"name": "A", "value": "1"}], "revision": 4})
    );

    let w = s.store.workspace_env(s.server, ws()).await.unwrap();
    assert!(w.items[0].unset && w.items[0].value.is_none());
    assert_eq!(w.inherited.len(), 1);
    assert_eq!(
        w.effective[0].source,
        perry_protocol::env_settings::EnvSource::Instance
    );
    let put = perry_protocol::env_settings::PutWorkspaceEnv {
        items: w.items,
        revision: w.revision,
    };
    let err = s
        .store
        .put_workspace_env(s.server, ws(), &put)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, perry_client_core::Error::Api { status: 400, code, .. } if code == "reserved_name")
    );
    let (_, _, body) = last(&s);
    // An unset row sends no value.
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"items": [{"name": "B", "unset": true}], "revision": 2})
    );
}

#[tokio::test]
async fn environment_routes_of_an_older_server_answer_404() {
    let s = setup(vec![]).await;
    for err in [
        s.store.global_env(s.server).await.unwrap_err(),
        s.store.workspace_env(s.server, ws()).await.unwrap_err(),
    ] {
        assert!(
            matches!(err, perry_client_core::Error::Api { status: 404, .. }),
            "{err}"
        );
    }
}

fn key_json(scope: &str, name: &str, passphrase: bool) -> Value {
    json!({"scope": scope, "name": name, "key_type": "ssh-ed25519",
           "public_key": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAItestonly",
           "fingerprint": "SHA256:testonly", "has_passphrase": passphrase,
           "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"})
}

#[tokio::test]
async fn ssh_key_routes_of_the_three_levels() {
    use perry_client_core::http::SshKeyLevel;
    let levels = [
        (
            SshKeyLevel::Global,
            "/api/v1/config/global/ssh-keys".to_owned(),
            "global",
        ),
        (
            SshKeyLevel::Workspace(ws()),
            format!("/api/v1/workspaces/{}/ssh-keys", id(1)),
            "workspace",
        ),
        (
            SshKeyLevel::User,
            "/api/v1/users/me/ssh-keys".to_owned(),
            "user",
        ),
    ];
    for (level, base, scope) in levels {
        let s = setup(vec![
            (
                &format!("GET {base}"),
                200,
                None,
                json!({"items": [key_json(scope, "deploy", true)]}),
            ),
            (
                &format!("POST {base}/generate"),
                201,
                Some("pending"),
                key_json(scope, "g", false),
            ),
            (
                &format!("POST {base}/import"),
                201,
                Some("ok"),
                key_json(scope, "i", true),
            ),
            (
                &format!("DELETE {base}/deploy%20key"),
                204,
                Some("ok"),
                Value::Null,
            ),
        ])
        .await;
        let list = s.store.ssh_keys(s.server, level).await.unwrap();
        assert_eq!(list.len(), 1);
        assert!(list[0].has_passphrase);
        assert_eq!(list[0].fingerprint, "SHA256:testonly");

        let made = s
            .store
            .generate_ssh_key(s.server, level, "g", Some("test-pass-phrase"))
            .await
            .unwrap();
        assert_eq!(made.sync, SyncState::Pending);
        let (method, path, body) = last(&s);
        assert_eq!(
            (method.as_str(), path.as_str()),
            ("POST", format!("{base}/generate").as_str())
        );
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({"name": "g", "passphrase": "test-pass-phrase"})
        );

        // No passphrase: the field is absent.
        s.store
            .generate_ssh_key(s.server, level, "g", None)
            .await
            .unwrap();
        let (_, _, body) = last(&s);
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({"name": "g"})
        );

        let imported = s
            .store
            .import_ssh_key(s.server, level, "i", "-----BEGIN TEST KEY-----")
            .await
            .unwrap();
        assert_eq!(imported.sync, SyncState::Ok);
        let (_, _, body) = last(&s);
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({"name": "i", "private_key": "-----BEGIN TEST KEY-----"})
        );

        let sync = s
            .store
            .delete_ssh_key(s.server, level, "deploy key")
            .await
            .unwrap();
        assert_eq!(sync, SyncState::Ok);
        let (method, path, _) = last(&s);
        assert_eq!(method, "DELETE");
        assert_eq!(path, format!("{base}/deploy%20key"));
    }
}

#[tokio::test]
async fn ssh_key_errors_are_api_errors_and_do_not_show_the_secret() {
    use perry_client_core::http::SshKeyLevel;
    let post = "POST /api/v1/users/me/ssh-keys/import";
    let s = setup(vec![(
        post,
        409,
        None,
        json!({"code": "conflict", "message": "A key with this name exists."}),
    )])
    .await;
    let err = s
        .store
        .import_ssh_key(s.server, SshKeyLevel::User, "dup", "test-private-key-text")
        .await
        .unwrap_err();
    match &err {
        perry_client_core::Error::Api { status, code, .. } => {
            assert_eq!(*status, 409);
            assert_eq!(code, "conflict");
        }
        other => panic!("{other:?}"),
    }
    assert!(!format!("{err} {err:?}").contains("test-private-key-text"));
}

#[test]
fn ssh_key_request_debug_hides_the_secret() {
    let g = perry_protocol::rest::GenerateSshKeyRequest {
        name: "n".into(),
        passphrase: Some("test-pass-phrase".into()),
    };
    let i = perry_protocol::rest::ImportSshKeyRequest {
        name: "n".into(),
        private_key: "test-private-key-text".into(),
    };
    let text = format!("{g:?} {i:?}");
    assert!(!text.contains("test-pass-phrase") && !text.contains("test-private-key-text"));
}

fn dotfile_json(path: &str, content: &str, revision: u64) -> Value {
    json!({"path": path, "content": content, "revision": revision,
           "updated_at": "2026-01-01T00:00:00Z"})
}

#[tokio::test]
async fn dotfile_routes_encode_the_path_and_send_the_conditions() {
    use perry_client_core::http::DotfileLevel;
    let levels = [
        (
            DotfileLevel::Global,
            "/api/v1/config/global/dotfiles".to_owned(),
        ),
        (
            DotfileLevel::Workspace(ws()),
            format!("/api/v1/workspaces/{}/dotfiles", id(1)),
        ),
    ];
    for (level, base) in levels {
        let file = format!("{base}/.config/my%20tool/a.yml");
        let s = setup(vec![
            (
                &format!("PUT {file}"),
                200,
                Some("pending"),
                dotfile_json(".config/my tool/a.yml", "x", 3),
            ),
            (&format!("DELETE {file}"), 204, Some("ok"), Value::Null),
        ])
        .await;
        let path = ".config/my tool/a.yml";
        let cases = [
            (ConfigWrite::Any, None, None),
            (ConfigWrite::Create, None, Some("*")),
            (ConfigWrite::Replace(7), Some("7"), None),
        ];
        for (when, if_match, if_none) in cases {
            let saved = s
                .store
                .put_dotfile(s.server, level, path, "", when)
                .await
                .unwrap();
            assert_eq!(saved.sync, SyncState::Pending);
            assert_eq!(saved.value.revision, 3);
            let (method, uri, body) = last(&s);
            assert_eq!(method, "PUT");
            assert!(uri.ends_with("/.config/my%20tool/a.yml"));
            // An empty file is a file: `content` is present and empty.
            assert_eq!(
                serde_json::from_str::<Value>(&body).unwrap(),
                json!({"content": "", "unset": false})
            );
            let sent = s.shared.lock().unwrap().sent.last().unwrap().0.clone();
            assert_eq!(sent.get("if-match").map(|v| v.to_str().unwrap()), if_match);
            assert_eq!(
                sent.get("if-none-match").map(|v| v.to_str().unwrap()),
                if_none
            );
        }
        let sync = s.store.delete_dotfile(s.server, level, path).await.unwrap();
        assert_eq!(sync, SyncState::Ok);
    }
}

#[tokio::test]
async fn dotfile_unset_lists_and_a_412() {
    let base = format!("/api/v1/workspaces/{}/dotfiles", id(1));
    let s = setup(vec![
        (
            &format!("GET {base}"),
            200,
            None,
            json!({"items": [{"path": ".npmrc", "unset": true, "revision": 2,
                              "updated_at": "2026-01-01T00:00:00Z"}],
                   "inherited": [{"path": ".npmrc", "content": "a"}],
                   "effective": [{"path": ".gitconfig", "content": "b", "source": "instance"}]}),
        ),
        (
            &format!("PUT {base}/.npmrc"),
            412,
            None,
            json!({"code": "precondition_failed", "message": "revision"}),
        ),
        (
            "GET /api/v1/config/global/dotfiles",
            200,
            None,
            json!({"items": [dotfile_json(".gitconfig", "b", 1)]}),
        ),
    ])
    .await;
    let all = s.store.workspace_dotfiles(s.server, ws()).await.unwrap();
    assert!(all.items[0].unset && all.items[0].content.is_none());
    assert_eq!(all.inherited.len(), 1);
    assert_eq!(
        all.effective[0].source,
        perry_protocol::dotfiles::DotfileSource::Instance
    );
    assert_eq!(s.store.global_dotfiles(s.server).await.unwrap().len(), 1);

    let err = s
        .store
        .unset_dotfile(s.server, ws(), ".npmrc", ConfigWrite::Replace(1))
        .await
        .unwrap_err();
    assert!(err.is_precondition_failed());
    let (_, _, body) = last(&s);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"content": null, "unset": true})
    );
}
