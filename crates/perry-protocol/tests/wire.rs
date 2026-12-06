//! Wire format tests. Each case has one JSON fixture. The test checks both directions:
//! the value serializes to the fixture, and the fixture parses back to the value.

use perry_protocol::client_ws::*;
use perry_protocol::executor;
use perry_protocol::rest::*;
use perry_protocol::runner::*;
use perry_protocol::terminal::{TerminalResizeAt, TerminalSize};
use perry_protocol::workspace_links::*;
use perry_protocol::*;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const WS: &str = "018f6b2e-7c3a-7b1e-8a4d-3f2e1d0c9b8a";
const PROJECT: &str = "018f6b2e-7c3b-7000-8000-000000000001";
const SESSION: &str = "018f6b2e-7c3c-7000-8000-000000000002";
const USER: &str = "018f6b2e-7c3d-7000-8000-000000000003";
const SCHEDULE: &str = "018f6b2e-7c3e-7000-8000-000000000004";
const RUN: &str = "018f6b2e-7c3f-7000-8000-000000000005";
const WORKTREE: &str = "018f6b2e-7c40-7000-8000-000000000006";

fn ws() -> WorkspaceId {
    WS.parse().unwrap()
}
fn project() -> ProjectId {
    PROJECT.parse().unwrap()
}
fn session() -> SessionId {
    SESSION.parse().unwrap()
}
fn user() -> UserId {
    USER.parse().unwrap()
}

/// Check one value against one fixture, both ways.
#[track_caller]
fn check<T>(value: T, fixture: Value)
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    assert_eq!(serde_json::to_value(&value).unwrap(), fixture, "serialize");
    let parsed: T = serde_json::from_value(fixture).expect("deserialize");
    assert_eq!(parsed, value, "deserialize");
}

fn test_user() -> User {
    User {
        id: user(),
        email: Some("a@example.org".into()),
        display_name: Some("Ada".into()),
        is_admin: false,
        created_at: "2026-11-28T10:00:00Z".into(),
        last_seen_at: None,
    }
}

fn test_user_json() -> Value {
    json!({"id": USER, "email": "a@example.org", "display_name": "Ada", "is_admin": false,
           "created_at": "2026-11-28T10:00:00Z", "last_seen_at": null})
}

fn test_workspace() -> Workspace {
    Workspace {
        id: ws(),
        slug: "home".into(),
        name: "Home".into(),
        owner_id: user(),
        runner_state: RunnerState::Running,
        runner_image: None,
        image_override: None,
        cpus_override: None,
        memory_override: None,
        created_at: "2026-11-28T10:00:00Z".into(),
        archived_at: None,
        my_role: Some(Role::Owner),
        runner_image_outdated: None,
        data_place: None,
        auto_continue: true,
    }
}

fn test_workspace_json() -> Value {
    json!({"id": WS, "slug": "home", "name": "Home", "owner_id": USER, "runner_state": "running",
           "runner_image": null, "created_at": "2026-11-28T10:00:00Z", "archived_at": null,
           "my_role": "owner", "auto_continue": true})
}

fn test_worktree() -> Worktree {
    Worktree {
        id: WORKTREE.parse().unwrap(),
        project_id: project(),
        path: "/ws/worktrees/app/fix".into(),
        branch: "perry/fix".into(),
        base_branch: "main".into(),
        created_at: "2026-11-28T10:00:00Z".into(),
        removed_at: None,
    }
}

fn test_session() -> Session {
    Session {
        id: session(),
        workspace_id: ws(),
        project_id: Some(project()),
        pi_session_id: Some("pi-1".into()),
        title: Some("Fix bug".into()),
        cwd: "/ws/worktrees/app/fix".into(),
        worktree: Some(test_worktree()),
        model: None,
        status: SessionStatus::WaitingUi,
        trigger: SessionTrigger::Schedule,
        schedule_run_id: Some(RUN.parse().unwrap()),
        parent_session_id: None,
        created_by: Some(user()),
        private: false,
        created_at: "2026-11-28T10:00:00Z".into(),
        last_activity_at: None,
        archived_at: None,
        cost_usd: 0.5,
        tokens_in: 10,
        tokens_out: 20,
        activity_rev: 3,
        rev: 5,
        last_prompt_at: Some("2026-11-28T10:01:00Z".into()),
        last_run_ended_at: None,
        child_count: 2,
        fork_entry_id: None,
        forked_from: None,
        links: vec![],
        interruption: None,
    }
}

fn test_session_json() -> Value {
    json!({"id": SESSION, "workspace_id": WS, "project_id": PROJECT, "pi_session_id": "pi-1",
           "title": "Fix bug", "cwd": "/ws/worktrees/app/fix",
           "worktree": {"id": WORKTREE, "project_id": PROJECT, "path": "/ws/worktrees/app/fix",
                        "branch": "perry/fix", "base_branch": "main",
                        "created_at": "2026-11-28T10:00:00Z", "removed_at": null},
           "model": null, "status": "waiting_ui", "trigger": "schedule", "schedule_run_id": RUN,
           "created_by": USER, "created_at": "2026-11-28T10:00:00Z", "last_activity_at": null,
           "archived_at": null, "cost_usd": 0.5, "tokens_in": 10, "tokens_out": 20,
           "activity_rev": 3, "rev": 5, "last_prompt_at": "2026-11-28T10:01:00Z",
           "child_count": 2})
}

fn test_run() -> ScheduleRun {
    ScheduleRun {
        id: RUN.parse().unwrap(),
        schedule_id: SCHEDULE.parse().unwrap(),
        session_id: Some(session()),
        planned_at: "2026-11-29T03:00:00Z".into(),
        started_at: None,
        finished_at: None,
        outcome: Some("started".into()),
    }
}

fn test_run_json() -> Value {
    json!({"id": RUN, "schedule_id": SCHEDULE, "session_id": SESSION,
           "planned_at": "2026-11-29T03:00:00Z", "started_at": null, "finished_at": null,
           "outcome": "started"})
}

// ---- IDs and topics ----

#[test]
fn id_is_a_plain_string() {
    check(ws(), json!(WS));
}

#[test]
fn id_rejects_other_uuid_versions() {
    // Version 4 UUID.
    let v4 = json!("550e8400-e29b-41d4-a716-446655440000");
    assert!(serde_json::from_value::<WorkspaceId>(v4).is_err());
    assert!(serde_json::from_value::<WorkspaceId>(json!("not-a-uuid")).is_err());
    assert!(
        "550e8400-e29b-41d4-a716-446655440000"
            .parse::<SessionId>()
            .is_err()
    );
}

#[test]
fn id_rejects_wrong_variant() {
    // Version nibble is 7, but the variant bits are `110` (not RFC 4122).
    let bad = "018f6b2e-7c3a-7b1e-ca4d-3f2e1d0c9b8a";
    assert!(bad.parse::<WorkspaceId>().is_err());
    assert!(serde_json::from_value::<WorkspaceId>(json!(bad)).is_err());
}

#[test]
fn topic_wire_format() {
    check(Topic::Workspace(ws()), json!(format!("workspace:{WS}")));
    check(
        Topic::Session(session()),
        json!(format!("session:{SESSION}")),
    );
    assert!(serde_json::from_value::<Topic>(json!("project:x")).is_err());
    assert!(serde_json::from_value::<Topic>(json!("session:bad")).is_err());
}

#[test]
fn enum_wire_names() {
    check(SessionMode::Checkout, json!("checkout"));
    check(PromptBehavior::FollowUp, json!("follow_up"));
    check(WorktreeMode::FreshWorktree, json!("fresh_worktree"));
    check(WorktreeMode::FixedBranch, json!("fixed_branch"));
    check(CatchUpPolicy::RunOnce, json!("run_once"));
    check(SessionStatus::WaitingUi, json!("waiting_ui"));
    check(OverlapPolicy::Queue, json!("queue"));
    check(Role::Viewer, json!("viewer"));
    check(SessionTrigger::Manual, json!("manual"));
    check(SessionTrigger::Delegate, json!("delegate"));
}

#[test]
fn private_session_flag() {
    // A private session has the flag. A shared session leaves it out (`test_session_json`).
    let mut value = test_session();
    value.private = true;
    let mut fixture = test_session_json();
    fixture["private"] = json!(true);
    check(value, fixture);
    // An older server leaves the field out: the session is shared.
    let parsed: Session = serde_json::from_value(test_session_json()).unwrap();
    assert!(!parsed.private);
    // An older client ignores the field (a struct without it reads the same JSON).
    #[derive(serde::Deserialize)]
    struct Old {
        id: String,
    }
    let mut with_flag = test_session_json();
    with_flag["private"] = json!(true);
    assert_eq!(
        serde_json::from_value::<Old>(with_flag).unwrap().id,
        SESSION
    );
}

#[test]
fn session_with_a_parent() {
    let mut value = test_session();
    value.trigger = SessionTrigger::Delegate;
    value.parent_session_id = Some(session());
    let mut fixture = test_session_json();
    fixture["trigger"] = json!("delegate");
    fixture["parent_session_id"] = json!(SESSION);
    check(value, fixture);
    // An older server leaves the field out.
    let parsed: Session = serde_json::from_value(test_session_json()).unwrap();
    assert_eq!(parsed.parent_session_id, None);
}

#[test]
fn list_sessions_query_has_the_delegate_filters() {
    check(
        ListSessionsQuery {
            parent: Some(session()),
            include_delegates: Some(true),
            ..Default::default()
        },
        json!({"parent": SESSION, "include_delegates": true}),
    );
    check(ListSessionsQuery::default(), json!({}));
}

#[test]
fn runner_requests_and_responses() {
    check(
        RunnerToServer::Request {
            rid: "r-1".into(),
            body: RunnerRequest::CreateDelegate {
                delegate_key: format!("{SESSION}/call-1"),
                parent_session_id: session(),
                task: "do it".into(),
                title: None,
                model: Some("m".into()),
            },
        },
        json!({"type": "request", "rid": "r-1",
               "body": {"type": "create_delegate", "delegate_key": format!("{SESSION}/call-1"),
                        "parent_session_id": SESSION, "task": "do it", "model": "m"}}),
    );
    check(
        ServerToRunner::Response {
            rid: "r-1".into(),
            result: RunnerResponse::DelegateCreated {
                session_id: session(),
            },
        },
        json!({"type": "response", "rid": "r-1",
               "result": {"type": "delegate_created", "session_id": SESSION}}),
    );
    check(
        ServerToRunner::Response {
            rid: "r-2".into(),
            result: RunnerResponse::Error {
                code: "conflict".into(),
                message: "the parent is archived".into(),
            },
        },
        json!({"type": "response", "rid": "r-2",
               "result": {"type": "error", "code": "conflict", "message": "the parent is archived"}}),
    );
}

#[test]
fn constants() {
    assert_eq!(PROTOCOL_VERSION, 6);
    assert_eq!(RUNNER_PROTOCOL_VERSION, 6);
}

// ---- client WebSocket ----

#[test]
fn client_msg_all_variants() {
    let topics = vec![Topic::Workspace(ws()), Topic::Session(session())];
    let topics_json = json!([format!("workspace:{WS}"), format!("session:{SESSION}")]);
    check(
        ClientMsg::Subscribe {
            topics: topics.clone(),
        },
        json!({"type": "subscribe", "topics": topics_json}),
    );
    check(
        ClientMsg::Unsubscribe { topics },
        json!({"type": "unsubscribe", "topics": topics_json}),
    );
    check(
        ClientMsg::Resync {
            session_id: session(),
            last_seq: 41,
            epoch: None,
        },
        json!({"type": "resync", "session_id": SESSION, "last_seq": 41}),
    );
    check(
        ClientMsg::Resync {
            session_id: session(),
            last_seq: 41,
            epoch: Some("e1".into()),
        },
        json!({"type": "resync", "session_id": SESSION, "last_seq": 41, "epoch": "e1"}),
    );
    check(ClientMsg::Ping, json!({"type": "ping"}));
}

#[test]
fn server_msg_all_variants() {
    let event = json!({"type": "message_update", "delta": "hi"});
    check(
        ServerMsg::SessionEvent {
            session_id: session(),
            epoch: None,
            seq: 7,
            event: event.clone(),
        },
        json!({"type": "session_event", "session_id": SESSION, "seq": 7, "event": event}),
    );
    check(
        ServerMsg::SessionEvent {
            session_id: session(),
            epoch: Some("e1".into()),
            seq: 7,
            event: event.clone(),
        },
        json!({"type": "session_event", "session_id": SESSION, "epoch": "e1", "seq": 7, "event": event}),
    );
    check(
        ServerMsg::Gap {
            session_id: session(),
        },
        json!({"type": "gap", "session_id": SESSION}),
    );
    check(
        ServerMsg::SessionUpdated {
            session: test_session(),
        },
        json!({"type": "session_updated", "session": test_session_json()}),
    );
    check(
        ServerMsg::WorkspaceUpdated {
            workspace: test_workspace(),
        },
        json!({"type": "workspace_updated", "workspace": test_workspace_json()}),
    );
    let request = json!({"type": "extension_ui_request", "id": "r1", "method": "confirm"});
    check(
        ServerMsg::UiRequest {
            session_id: session(),
            request: request.clone(),
        },
        json!({"type": "ui_request", "session_id": SESSION, "request": request}),
    );
    check(
        ServerMsg::UiResolved {
            session_id: session(),
            request_id: "r1".into(),
        },
        json!({"type": "ui_resolved", "session_id": SESSION, "request_id": "r1"}),
    );
    check(
        ServerMsg::ScheduleRun { run: test_run() },
        json!({"type": "schedule_run", "run": test_run_json()}),
    );
    check(
        ServerMsg::SessionMarks {
            marks: SessionMarks {
                session_id: session(),
                settled_rev: Some(2),
                settled_at: Some("2026-11-28T10:02:00Z".into()),
                unsettled_at: None,
                seen_rev: None,
                version: 4,
            },
        },
        json!({"type": "session_marks", "marks": {"session_id": SESSION, "settled_rev": 2,
               "settled_at": "2026-11-28T10:02:00Z", "version": 4}}),
    );
    check(
        ServerMsg::ResyncResult {
            session_id: session(),
            status: ResyncStatus::Gap,
            last_seq: 90,
            epoch: Some("e1".into()),
        },
        json!({"type": "resync_result", "session_id": SESSION, "status": "gap", "last_seq": 90, "epoch": "e1"}),
    );
    check(
        ServerMsg::Error {
            code: "forbidden".into(),
            message: "no access".into(),
        },
        json!({"type": "error", "code": "forbidden", "message": "no access"}),
    );
    // The environment settings changed (design v9 section 11). `None` is the instance level.
    check(
        ServerMsg::EnvSettingsChanged {
            workspace_id: Some(ws()),
        },
        json!({"type": "env_settings_changed", "workspace_id": WS}),
    );
    check(
        ServerMsg::EnvSettingsChanged { workspace_id: None },
        json!({"type": "env_settings_changed"}),
    );
    check(ServerMsg::Pong, json!({"type": "pong"}));
}

#[test]
fn unknown_message_type_is_an_error() {
    assert!(serde_json::from_value::<ClientMsg>(json!({"type": "nope"})).is_err());
}

// ---- runner protocol ----

#[test]
fn server_to_runner_all_variants() {
    check(
        ServerToRunner::Hello {
            token: "secret".into(),
            protocol: 1,
        },
        json!({"type": "hello", "token": "secret", "protocol": 1}),
    );
    check(
        ServerToRunner::StartSession {
            id: RequestId(1),
            session_id: session(),
            cwd: "/ws/projects/app".into(),
            pi_session_file: None,
            model: Some("m".into()),
            env: BTreeMap::from([("KEY".to_owned(), "v".to_owned())]),
            delegate: false,
            fork_from: None,
            side_chat_of: None,
        },
        json!({"type": "start_session", "id": 1, "session_id": SESSION, "cwd": "/ws/projects/app",
               "model": "m", "env": {"KEY": "v"}}),
    );
    check(
        ServerToRunner::StartSession {
            id: RequestId(2),
            session_id: session(),
            cwd: "/x".into(),
            pi_session_file: Some("/ws/sessions/a.jsonl".into()),
            model: None,
            env: BTreeMap::new(),
            delegate: true,
            fork_from: None,
            side_chat_of: None,
        },
        json!({"type": "start_session", "id": 2, "session_id": SESSION, "cwd": "/x",
               "pi_session_file": "/ws/sessions/a.jsonl", "delegate": true}),
    );
    check(
        ServerToRunner::StartSession {
            id: RequestId(3),
            session_id: session(),
            cwd: "/x".into(),
            pi_session_file: None,
            model: None,
            env: BTreeMap::new(),
            delegate: true,
            fork_from: Some("/ws/sessions/parent.jsonl".into()),
            side_chat_of: None,
        },
        json!({"type": "start_session", "id": 3, "session_id": SESSION, "cwd": "/x",
               "delegate": true, "fork_from": "/ws/sessions/parent.jsonl"}),
    );
    check(
        ServerToRunner::StopSession {
            id: RequestId(3),
            session_id: session(),
        },
        json!({"type": "stop_session", "id": 3, "session_id": SESSION}),
    );
    check(
        ServerToRunner::Rpc {
            id: RequestId(4),
            session_id: session(),
            command: json!({"type": "prompt", "message": "hi"}),
        },
        json!({"type": "rpc", "id": 4, "session_id": SESSION,
               "command": {"type": "prompt", "message": "hi"}}),
    );
    check(
        ServerToRunner::UiResponse {
            id: RequestId(5),
            session_id: session(),
            request_id: "r1".into(),
            response: UiResponse {
                confirmed: Some(true),
                ..Default::default()
            },
        },
        json!({"type": "ui_response", "id": 5, "session_id": SESSION, "request_id": "r1",
               "response": {"confirmed": true}}),
    );
    check(
        ServerToRunner::Resync {
            id: RequestId(6),
            session_id: session(),
            since_seq: 12,
            epoch: Some("e1".into()),
        },
        json!({"type": "resync", "id": 6, "session_id": SESSION, "since_seq": 12, "epoch": "e1"}),
    );
    check(
        ServerToRunner::Resync {
            id: RequestId(6),
            session_id: session(),
            since_seq: 12,
            epoch: None,
        },
        json!({"type": "resync", "id": 6, "session_id": SESSION, "since_seq": 12}),
    );
    check(
        ServerToRunner::RemoveSession {
            id: RequestId(11),
            session_id: session(),
        },
        json!({"type": "remove_session", "id": 11, "session_id": SESSION}),
    );
    check(
        ServerToRunner::Git {
            id: RequestId(7),
            op: GitOp::Clone {
                url: "https://example.org/a.git".into(),
                path: "/ws/projects/a".into(),
                branch: None,
            },
        },
        json!({"type": "git", "id": 7,
               "op": {"op": "clone", "url": "https://example.org/a.git", "path": "/ws/projects/a"}}),
    );
    check(
        ServerToRunner::WriteLayers {
            id: RequestId(8),
            files: vec![
                LayerFile {
                    scope: ConfigScope::Global,
                    path: "AGENTS.md".into(),
                    content: Some("# hi".into()),
                },
                LayerFile {
                    scope: ConfigScope::Workspace,
                    path: "old.md".into(),
                    content: None,
                },
            ],
        },
        json!({"type": "write_layers", "id": 8, "files": [
            {"scope": "global", "path": "AGENTS.md", "content": "# hi"},
            {"scope": "workspace", "path": "old.md", "content": null}]}),
    );
    check(
        ServerToRunner::SyncConfig {
            id: RequestId(10),
            layers: vec![LayerFile {
                scope: ConfigScope::Global,
                path: "AGENTS.md".into(),
                content: Some("# hi".into()),
            }],
            secrets: perry_protocol::runner::RunnerSecrets {
                provider_keys: [("anthropic".to_owned(), "k".to_owned())].into(),
                git_credentials: vec![perry_protocol::runner::GitCredential {
                    host: "github.com".into(),
                    username: "x-access-token".into(),
                    password: "t".into(),
                }],
            },
            env: None,
        },
        json!({"type": "sync_config", "id": 10,
               "layers": [{"scope": "global", "path": "AGENTS.md", "content": "# hi"}],
               "secrets": {"provider_keys": {"anthropic": "k"},
                           "git_credentials": [{"host": "github.com", "username": "x-access-token", "password": "t"}]}}),
    );
    // The environment settings (WI-149): `None` is absent, an empty map is `{}`.
    check(
        ServerToRunner::SyncConfig {
            id: RequestId(11),
            layers: Vec::new(),
            secrets: Default::default(),
            env: Some(
                [(
                    "XDG_CACHE_HOME".to_owned(),
                    "${PERRY_CACHE_DIR}/xdg".to_owned(),
                )]
                .into(),
            ),
        },
        json!({"type": "sync_config", "id": 11, "layers": [], "secrets": {},
               "env": {"XDG_CACHE_HOME": "${PERRY_CACHE_DIR}/xdg"}}),
    );
    check(
        ServerToRunner::SyncConfig {
            id: RequestId(12),
            layers: Vec::new(),
            secrets: Default::default(),
            env: Some(Default::default()),
        },
        json!({"type": "sync_config", "id": 12, "layers": [], "secrets": {}, "env": {}}),
    );
    check(
        ServerToRunner::Ping { id: RequestId(9) },
        json!({"type": "ping", "id": 9}),
    );
}

#[test]
fn runner_to_server_all_variants() {
    check(
        RunnerToServer::HelloAck {
            runner_version: "0.1.0".into(),
            protocol: 1,
            boot_id: None,
            build: None,
        },
        json!({"type": "hello_ack", "runner_version": "0.1.0", "protocol": 1}),
    );
    check(
        RunnerToServer::HelloAck {
            runner_version: "0.1.0".into(),
            protocol: 1,
            boot_id: Some("b1".into()),
            build: Some("0.1.0+abc123".into()),
        },
        json!({"type": "hello_ack", "runner_version": "0.1.0", "protocol": 1, "boot_id": "b1", "build": "0.1.0+abc123"}),
    );
    check(
        RunnerToServer::Ack { id: RequestId(3) },
        json!({"type": "ack", "id": 3}),
    );
    check(
        RunnerToServer::SessionStarted {
            id: RequestId(1),
            session_id: session(),
            pi_session_id: Some("pi-1".into()),
            pi_session_file: Some("/ws/sessions/a.jsonl".into()),
            epoch: Some("e1".into()),
            last_seq: Some(0),
            fork_entry_id: None,
        },
        json!({"type": "session_started", "id": 1, "session_id": SESSION,
               "pi_session_id": "pi-1", "pi_session_file": "/ws/sessions/a.jsonl",
               "epoch": "e1", "last_seq": 0}),
    );
    check(
        RunnerToServer::RpcResult {
            id: RequestId(4),
            session_id: session(),
            response: json!({"type": "response", "success": true}),
            epoch: Some("e1".into()),
            last_seq: Some(9),
            queue: None,
        },
        json!({"type": "rpc_result", "id": 4, "session_id": SESSION,
               "response": {"type": "response", "success": true}, "epoch": "e1", "last_seq": 9}),
    );
    check(
        RunnerToServer::RpcResult {
            id: RequestId(5),
            session_id: session(),
            response: json!({"type": "response", "success": true}),
            epoch: Some("e1".into()),
            last_seq: Some(9),
            queue: Some(QueuedPrompts {
                steering: vec!["s".into()],
                follow_up: vec!["a".into(), "b".into()],
            }),
        },
        json!({"type": "rpc_result", "id": 5, "session_id": SESSION,
               "response": {"type": "response", "success": true}, "epoch": "e1", "last_seq": 9,
               "queue": {"steering": ["s"], "follow_up": ["a", "b"]}}),
    );
    check(
        RunnerToServer::SessionEvent {
            session_id: session(),
            epoch: Some("e1".into()),
            seq: 3,
            event: json!({"type": "agent_end"}),
            replay_of: None,
        },
        json!({"type": "session_event", "session_id": SESSION, "epoch": "e1", "seq": 3,
               "event": {"type": "agent_end"}}),
    );
    check(
        RunnerToServer::SessionEvent {
            session_id: session(),
            epoch: None,
            seq: 4,
            event: json!({"type": "agent_start"}),
            replay_of: Some(RequestId(6)),
        },
        json!({"type": "session_event", "session_id": SESSION, "seq": 4,
               "event": {"type": "agent_start"}, "replay_of": 6}),
    );
    check(
        RunnerToServer::SessionState {
            session_id: session(),
            status: SessionStatus::Running,
            process_alive: true,
            last_seq: 3,
            epoch: Some("e1".into()),
        },
        json!({"type": "session_state", "session_id": SESSION, "status": "running",
               "process_alive": true, "last_seq": 3, "epoch": "e1"}),
    );
    check(
        RunnerToServer::UiRequest {
            session_id: session(),
            request: json!({"id": "r1"}),
        },
        json!({"type": "ui_request", "session_id": SESSION, "request": {"id": "r1"}}),
    );
    check(
        RunnerToServer::ResyncResult {
            id: RequestId(6),
            session_id: session(),
            status: ResyncStatus::Replayed,
            last_seq: 20,
            epoch: Some("e1".into()),
        },
        json!({"type": "resync_result", "id": 6, "session_id": SESSION, "status": "replayed",
               "last_seq": 20, "epoch": "e1"}),
    );
    check(
        RunnerToServer::GitResult {
            id: RequestId(7),
            result: GitResult::Status {
                status: WorktreeStatus {
                    branch: "perry/fix".into(),
                    ahead: 2,
                    behind: 0,
                    changed_files: 1,
                },
            },
        },
        json!({"type": "git_result", "id": 7, "result": {"op": "status",
               "status": {"branch": "perry/fix", "ahead": 2, "behind": 0, "changed_files": 1}}}),
    );
    check(
        RunnerToServer::Error {
            id: Some(RequestId(2)),
            code: "spawn_failed".into(),
            message: "no pi".into(),
        },
        json!({"type": "error", "id": 2, "code": "spawn_failed", "message": "no pi"}),
    );
    check(
        RunnerToServer::Error {
            id: None,
            code: "internal".into(),
            message: "x".into(),
        },
        json!({"type": "error", "code": "internal", "message": "x"}),
    );
    check(
        RunnerToServer::Pong { id: RequestId(9) },
        json!({"type": "pong", "id": 9}),
    );
}

#[test]
fn git_ops_and_results() {
    check(
        GitOp::Init {
            path: "/ws/projects/a".into(),
            default_branch: "main".into(),
        },
        json!({"op": "init", "path": "/ws/projects/a", "default_branch": "main"}),
    );
    check(
        GitOp::WorktreeAdd {
            repo_path: "/r".into(),
            worktree_path: "/w".into(),
            branch: "perry/x".into(),
            base_branch: "main".into(),
        },
        json!({"op": "worktree_add", "repo_path": "/r", "worktree_path": "/w",
               "branch": "perry/x", "base_branch": "main"}),
    );
    check(
        GitOp::WorktreeRestore {
            repo_path: "/r".into(),
            worktree_path: "/w".into(),
            branch: "perry/x".into(),
            base_branch: "main".into(),
            base_commit: Some("abc123".into()),
        },
        json!({"op": "worktree_restore", "repo_path": "/r", "worktree_path": "/w",
               "branch": "perry/x", "base_branch": "main", "base_commit": "abc123"}),
    );
    check(
        GitOp::WorktreeRemove {
            repo_path: "/r".into(),
            worktree_path: "/w".into(),
            branch: "perry/x".into(),
            base_branch: "main".into(),
        },
        json!({"op": "worktree_remove", "repo_path": "/r", "worktree_path": "/w",
               "branch": "perry/x", "base_branch": "main"}),
    );
    check(
        GitOp::Status {
            worktree_path: "/w".into(),
            base_branch: "main".into(),
        },
        json!({"op": "status", "worktree_path": "/w", "base_branch": "main"}),
    );
    check(
        GitOp::InitialCommit {
            repo_path: "/r".into(),
        },
        json!({"op": "initial_commit", "repo_path": "/r"}),
    );
    check(
        GitOp::Checkout {
            repo_path: "/r".into(),
            branch: "release".into(),
        },
        json!({"op": "checkout", "repo_path": "/r", "branch": "release"}),
    );
    check(
        GitResult::Checkout {
            commit: "abc".into(),
        },
        json!({"op": "checkout", "commit": "abc"}),
    );
    check(
        GitResult::InitialCommit { created: true },
        json!({"op": "initial_commit", "created": true}),
    );
    check(
        InitialCommitResponse { created: false },
        json!({"created": false}),
    );
    check(
        GitResult::Clone {
            default_branch: "main".into(),
        },
        json!({"op": "clone", "default_branch": "main"}),
    );
    check(GitResult::Init, json!({"op": "init"}));
    check(
        GitResult::WorktreeAdd { base_commit: None },
        json!({"op": "worktree_add"}),
    );
    check(
        GitResult::WorktreeAdd {
            base_commit: Some("abc123".into()),
        },
        json!({"op": "worktree_add", "base_commit": "abc123"}),
    );
    // An older runner sends the result without `base_commit`.
    assert_eq!(
        serde_json::from_value::<GitResult>(json!({"op": "worktree_add"})).unwrap(),
        GitResult::WorktreeAdd { base_commit: None }
    );
    check(
        GitResult::WorktreeRestore {
            restored_from: RestoredFrom::BaseTip,
        },
        json!({"op": "worktree_restore", "restored_from": "base_tip"}),
    );
    check(
        GitResult::WorktreeRemove { branch_kept: true },
        json!({"op": "worktree_remove", "branch_kept": true}),
    );
}

// ---- REST ----

#[test]
fn rest_requests() {
    check(
        CreateSessionRequest {
            mode: SessionMode::Worktree,
            base_branch: Some("main".into()),
            title: None,
            model: None,
            prompt: Some("Fix it".into()),
            links: vec![],
            thinking: Some("high".into()),
            client_request_id: Some("018f6b2e-7c3a-7b1e-8a4d-3f2e1d0c9b8a".into()),
            attachments: vec![],
            private: false,
        },
        json!({"mode": "worktree", "base_branch": "main", "prompt": "Fix it",
               "thinking": "high", "client_request_id": "018f6b2e-7c3a-7b1e-8a4d-3f2e1d0c9b8a"}),
    );
    let mut response = test_session_json();
    response["prompt_error"] = json!("pi did not start");
    check(
        CreateSessionResponse {
            session: test_session(),
            prompt_error: Some("pi did not start".into()),
        },
        response,
    );
    check(
        CreateSessionResponse {
            session: test_session(),
            prompt_error: None,
        },
        test_session_json(),
    );
    check(
        PromptRequest {
            text: "go".into(),
            behavior: PromptBehavior::Steer,
            images: vec![],
            links: vec![],
            attachments: vec![],
        },
        json!({"text": "go", "behavior": "steer"}),
    );
    check(
        PromptRequest {
            text: "see".into(),
            behavior: PromptBehavior::Prompt,
            images: vec![ImageInput {
                mime_type: "image/png".into(),
                data: "AAAA".into(),
            }],
            links: vec![],
            attachments: vec![],
        },
        json!({"text": "see", "behavior": "prompt", "images": [{"mime_type": "image/png", "data": "AAAA"}]}),
    );
    check(
        PromptRequest {
            text: "read".into(),
            behavior: PromptBehavior::Prompt,
            images: vec![],
            links: vec![],
            attachments: vec!["a1".into()],
        },
        json!({"text": "read", "behavior": "prompt", "attachments": ["a1"]}),
    );
    check(
        AttachmentInfo {
            id: "a1".into(),
            name: "notes.txt".into(),
            size: 12,
            mime: "text/plain".into(),
            path: "/ws/.perry/attachments/a1/notes.txt".into(),
        },
        json!({"id": "a1", "name": "notes.txt", "size": 12, "mime": "text/plain",
               "path": "/ws/.perry/attachments/a1/notes.txt"}),
    );
    check(
        SetModelRequest {
            provider: "anthropic".into(),
            model_id: "m".into(),
            thinking: Some("high".into()),
        },
        json!({"provider": "anthropic", "model_id": "m", "thinking": "high"}),
    );
    check(
        UiResponseRequest {
            request_id: "r1".into(),
            response: UiResponse {
                value: Some("yes".into()),
                ..Default::default()
            },
        },
        json!({"request_id": "r1", "value": "yes"}),
    );
    check(
        UiResponseRequest {
            request_id: "r2".into(),
            response: UiResponse {
                cancelled: Some(true),
                ..Default::default()
            },
        },
        json!({"request_id": "r2", "cancelled": true}),
    );
    check(
        ListSessionsQuery {
            project: Some(project()),
            status: Some(SessionStatus::Idle),
            trigger: None,
            archived: Some(false),
            parent: None,
            include_delegates: None,
        },
        json!({"project": PROJECT, "status": "idle", "archived": false}),
    );
    check(
        PutSessionMarks {
            settled: Some(true),
            seen: Some(false),
        },
        json!({"settled": true, "seen": false}),
    );
    check(PutSessionMarks::default(), json!({}));
    check(
        CreateProjectRequest {
            slug: "app".into(),
            name: "App".into(),
            git_url: None,
            default_branch: None,
        },
        json!({"slug": "app", "name": "App"}),
    );
    check(
        AddMemberRequest {
            user_id: user(),
            role: Role::Editor,
        },
        json!({"user_id": USER, "role": "editor"}),
    );
    check(
        TokenRequest {
            code: "abc".into(),
            name: None,
            code_verifier: None,
        },
        json!({"code": "abc"}),
    );
}

#[test]
fn create_schedule_defaults_enabled() {
    let body = json!({"name": "Nightly", "cron": "0 3 * * *", "timezone": "UTC", "prompt": "Run tests",
                      "worktree_mode": "fresh_worktree", "overlap": "skip", "catch_up": "run_once"});
    let req: CreateScheduleRequest = serde_json::from_value(body).unwrap();
    assert!(req.enabled);
    assert_eq!(req.project_id, None);
}

#[test]
fn patch_distinguishes_missing_and_null() {
    let missing: UpdateScheduleRequest = serde_json::from_value(json!({"name": "x"})).unwrap();
    assert_eq!(missing.model, None);
    assert_eq!(
        serde_json::to_value(&missing).unwrap(),
        json!({"name": "x"})
    );

    let cleared: UpdateScheduleRequest = serde_json::from_value(json!({"model": null})).unwrap();
    assert_eq!(cleared.model, Some(None));
    assert_eq!(
        serde_json::to_value(&cleared).unwrap(),
        json!({"model": null})
    );

    let set: UpdateScheduleRequest =
        serde_json::from_value(json!({"project_id": PROJECT})).unwrap();
    assert_eq!(set.project_id, Some(Some(project())));
    assert_eq!(
        serde_json::to_value(&set).unwrap(),
        json!({"project_id": PROJECT})
    );
}

#[test]
fn rest_responses() {
    check(
        TokenResponse {
            token: "t".into(),
            expires_at: None,
            user: test_user(),
        },
        json!({"token": "t", "expires_at": null, "user": test_user_json()}),
    );
    check(
        MeResponse { user: test_user() },
        json!({"user": test_user_json()}),
    );
    check(
        VersionResponse::new("0.1.0"),
        json!({"service": "perry", "version": "0.1.0", "protocol": PROTOCOL_VERSION, "web_client": false}),
    );
    check(
        VersionResponse {
            build: Some("0.1.0+abc123.dirty".into()),
            ..VersionResponse::new("0.1.0")
        },
        json!({"service": "perry", "version": "0.1.0", "protocol": PROTOCOL_VERSION, "web_client": false, "build": "0.1.0+abc123.dirty"}),
    );
    // An old server sends no build id.
    let old: VersionResponse = serde_json::from_value(
        json!({"service": "perry", "version": "0.1.0", "protocol": PROTOCOL_VERSION}),
    )
    .unwrap();
    assert_eq!(old.build, None);
    let old_ack: RunnerToServer = serde_json::from_value(
        json!({"type": "hello_ack", "runner_version": "0.1.0", "protocol": 1}),
    )
    .unwrap();
    assert!(matches!(
        old_ack,
        RunnerToServer::HelloAck { build: None, .. }
    ));
    check(
        EntriesResponse {
            entries: vec![json!({"id": "e1"})],
            cursor: Some("e1".into()),
            next_before: None,
            paged: false,
            epoch: Some("ep".into()),
            last_seq: Some(12),
            queue: None,
        },
        json!({"entries": [{"id": "e1"}], "cursor": "e1", "epoch": "ep", "last_seq": 12}),
    );
    // A page of the history (WI-136).
    check(
        EntriesResponse {
            entries: vec![json!({"id": "e1"})],
            cursor: None,
            next_before: Some("e1".into()),
            paged: true,
            epoch: None,
            last_seq: None,
            queue: None,
        },
        json!({"entries": [{"id": "e1"}], "cursor": null, "next_before": "e1", "paged": true}),
    );
    check(
        EntriesResponse {
            entries: vec![],
            cursor: None,
            next_before: None,
            paged: false,
            epoch: Some("ep".into()),
            last_seq: Some(12),
            queue: Some(QueuedPrompts {
                steering: vec![],
                follow_up: vec!["next".into()],
            }),
        },
        json!({"entries": [], "cursor": null, "epoch": "ep", "last_seq": 12,
               "queue": {"steering": [], "follow_up": ["next"]}}),
    );
    check(
        List {
            items: vec![test_workspace()],
        },
        json!({"items": [test_workspace_json()]}),
    );
    check(
        ApiError {
            code: "not_found".into(),
            message: "gone".into(),
        },
        json!({"code": "not_found", "message": "gone"}),
    );
    check(Empty {}, json!({}));
    check(
        RunScheduleResponse { run: test_run() },
        json!({"run": test_run_json()}),
    );
    check(
        SecretInfo {
            scope: SecretScope::Workspace,
            name: "GH_TOKEN".into(),
            updated_at: "2026-11-28T10:00:00Z".into(),
        },
        json!({"scope": "workspace", "name": "GH_TOKEN", "updated_at": "2026-11-28T10:00:00Z"}),
    );
}

#[test]
fn schedule_entity() {
    check(
        Schedule {
            id: SCHEDULE.parse().unwrap(),
            workspace_id: ws(),
            project_id: None,
            name: "Nightly".into(),
            cron: "0 3 * * *".into(),
            timezone: "UTC".into(),
            prompt: "Run".into(),
            model: None,
            worktree_mode: WorktreeMode::Checkout,
            branch: None,
            overlap: OverlapPolicy::Skip,
            catch_up: CatchUpPolicy::Skip,
            enabled: true,
            next_run_at: Some("2026-11-29T03:00:00Z".into()),
            created_by: Some(user()),
            created_at: "2026-11-28T10:00:00Z".into(),
            revision: 2,
            private: false,
        },
        json!({"id": SCHEDULE, "workspace_id": WS, "project_id": null, "name": "Nightly",
               "cron": "0 3 * * *", "timezone": "UTC", "prompt": "Run", "model": null,
               "worktree_mode": "checkout", "branch": null, "overlap": "skip", "catch_up": "skip",
               "enabled": true, "next_run_at": "2026-11-29T03:00:00Z", "created_by": USER,
               "created_at": "2026-11-28T10:00:00Z", "revision": 2}),
    );
}

#[test]
fn project_member_config_entities() {
    check(
        Project {
            id: project(),
            workspace_id: ws(),
            slug: "app".into(),
            name: "App".into(),
            git_url: Some("https://example.org/a.git".into()),
            default_branch: "main".into(),
            path: "/ws/projects/app".into(),
            created_at: "2026-11-28T10:00:00Z".into(),
            archived_at: None,
        },
        json!({"id": PROJECT, "workspace_id": WS, "slug": "app", "name": "App",
               "git_url": "https://example.org/a.git", "default_branch": "main",
               "path": "/ws/projects/app", "created_at": "2026-11-28T10:00:00Z", "archived_at": null}),
    );
    check(
        Member {
            workspace_id: ws(),
            user: test_user(),
            role: Role::Owner,
            added_by: None,
            added_at: "2026-11-28T10:00:00Z".into(),
        },
        json!({"workspace_id": WS, "user": test_user_json(), "role": "owner", "added_by": null,
               "added_at": "2026-11-28T10:00:00Z"}),
    );
    check(
        ConfigFile {
            scope: ConfigScope::Workspace,
            workspace_id: Some(ws()),
            path: "AGENTS.md".into(),
            content: "# hi".into(),
            updated_by: None,
            updated_at: "2026-11-28T10:00:00Z".into(),
            revision: 3,
        },
        json!({"scope": "workspace", "workspace_id": WS, "path": "AGENTS.md", "content": "# hi",
               "updated_by": null, "updated_at": "2026-11-28T10:00:00Z", "revision": 3}),
    );
}

#[test]
fn runner_secrets_debug_hides_values() {
    let secrets = perry_protocol::runner::RunnerSecrets {
        provider_keys: [("anthropic".to_owned(), "SECRETKEY".to_owned())].into(),
        git_credentials: vec![perry_protocol::runner::GitCredential {
            host: "github.com".into(),
            username: "u".into(),
            password: "SECRETPASS".into(),
        }],
    };
    let text = format!("{secrets:?}");
    assert!(!text.contains("SECRETKEY") && !text.contains("SECRETPASS"));
    assert!(text.contains("anthropic") && text.contains("github.com"));
}

#[test]
fn old_messages_without_epoch_still_parse() {
    // A peer from before the epoch change sends none of the new fields.
    let m: ServerMsg = serde_json::from_value(
        json!({"type": "session_event", "session_id": SESSION, "seq": 1, "event": {}}),
    )
    .unwrap();
    assert!(matches!(m, ServerMsg::SessionEvent { epoch: None, .. }));
    let m: ServerMsg = serde_json::from_value(
        json!({"type": "resync_result", "session_id": SESSION, "status": "replayed", "last_seq": 3}),
    )
    .unwrap();
    assert!(matches!(m, ServerMsg::ResyncResult { epoch: None, .. }));
    let m: ClientMsg =
        serde_json::from_value(json!({"type": "resync", "session_id": SESSION, "last_seq": 3}))
            .unwrap();
    assert!(matches!(m, ClientMsg::Resync { epoch: None, .. }));
    let m: RunnerToServer = serde_json::from_value(json!({"type": "session_started", "id": 1,
        "session_id": SESSION, "pi_session_id": null, "pi_session_file": null}))
    .unwrap();
    assert!(matches!(
        m,
        RunnerToServer::SessionStarted {
            epoch: None,
            last_seq: None,
            ..
        }
    ));
    let e: EntriesResponse =
        serde_json::from_value(json!({"entries": [], "cursor": null})).unwrap();
    assert_eq!((e.epoch, e.last_seq), (None, None));
}

#[test]
fn files_runner_messages() {
    check(
        ServerToRunner::Fs {
            id: RequestId(3),
            cwd: "/ws/projects/app".to_owned(),
            op: FsOp::List {
                path: "src".to_owned(),
            },
        },
        json!({"type": "fs", "id": 3, "cwd": "/ws/projects/app", "op": {"op": "list", "path": "src"}}),
    );
    check(FsOp::Changes, json!({"op": "changes"}));
    check(
        FsOp::Diff {
            path: "a.rs".to_owned(),
        },
        json!({"op": "diff", "path": "a.rs"}),
    );
    check(
        RunnerToServer::FsResult {
            id: RequestId(3),
            result: FsResult::List {
                items: vec![FileEntry {
                    name: "main.rs".to_owned(),
                    kind: FileKind::File,
                    size: 10,
                }],
                truncated: false,
            },
        },
        json!({"type": "fs_result", "id": 3, "result": {"op": "list", "truncated": false,
            "items": [{"name": "main.rs", "kind": "file", "size": 10}]}}),
    );
    check(
        FsResult::Changes {
            items: vec![FileChange {
                path: "b.rs".to_owned(),
                status: ChangeStatus::Renamed,
                old_path: Some("a.rs".to_owned()),
                additions: Some(1),
                deletions: Some(2),
                binary: false,
            }],
        },
        json!({"op": "changes", "items": [{"path": "b.rs", "status": "renamed", "old_path": "a.rs",
            "additions": 1, "deletions": 2, "binary": false}]}),
    );
}

#[test]
fn files_rest_bodies() {
    check(
        FileContent {
            path: "a.bin".to_owned(),
            size: 4,
            binary: true,
            too_large: false,
            text: None,
        },
        json!({"path": "a.bin", "size": 4, "binary": true, "too_large": false}),
    );
    check(
        FileDiff {
            path: "a".to_owned(),
            diff: "x".to_owned(),
            truncated: true,
        },
        json!({"path": "a", "diff": "x", "truncated": true}),
    );
}

const TERMINAL: &str = "018f6b2e-7c3c-7000-8000-0000000000a1";

fn terminal() -> TerminalId {
    TERMINAL.parse().unwrap()
}

#[test]
fn terminal_topic_and_client_messages() {
    let topic: Topic = format!("terminal:{TERMINAL}").parse().unwrap();
    assert_eq!(topic, Topic::Terminal(terminal()));
    assert_eq!(topic.to_string(), format!("terminal:{TERMINAL}"));
    check(
        ClientMsg::TerminalInput {
            terminal_id: terminal(),
            data: "bHMK".into(),
        },
        json!({"type": "terminal_input", "terminal_id": TERMINAL, "data": "bHMK"}),
    );
    check(
        ClientMsg::TerminalResize {
            terminal_id: terminal(),
            cols: 80,
            rows: 24,
        },
        json!({"type": "terminal_resize", "terminal_id": TERMINAL, "cols": 80, "rows": 24}),
    );
    check(
        ServerMsg::TerminalReplay {
            terminal_id: terminal(),
            seq: 10,
            data: "aGk=".into(),
            start_size: None,
            resizes: Vec::new(),
        },
        json!({"type": "terminal_replay", "terminal_id": TERMINAL, "seq": 10, "data": "aGk="}),
    );
    check(
        ServerMsg::TerminalReplay {
            terminal_id: terminal(),
            seq: 10,
            data: "aGk=".into(),
            start_size: Some(TerminalSize { cols: 47, rows: 20 }),
            resizes: vec![TerminalResizeAt {
                offset: 11,
                cols: 30,
                rows: 10,
            }],
        },
        json!({"type": "terminal_replay", "terminal_id": TERMINAL, "seq": 10, "data": "aGk=",
               "start_size": {"cols": 47, "rows": 20},
               "resizes": [{"offset": 11, "cols": 30, "rows": 10}]}),
    );
    check(
        ServerMsg::TerminalResized {
            terminal_id: terminal(),
            seq: 12,
            cols: 47,
            rows: 20,
        },
        json!({"type": "terminal_resized", "terminal_id": TERMINAL, "seq": 12, "cols": 47,
               "rows": 20}),
    );
    check(
        ClientMsg::TerminalHidden {
            terminal_id: terminal(),
        },
        json!({"type": "terminal_hidden", "terminal_id": TERMINAL}),
    );
    check(
        ServerMsg::TerminalOutput {
            terminal_id: terminal(),
            seq: 12,
            data: "aGk=".into(),
        },
        json!({"type": "terminal_output", "terminal_id": TERMINAL, "seq": 12, "data": "aGk="}),
    );
    check(
        ServerMsg::TerminalGap {
            terminal_id: terminal(),
        },
        json!({"type": "terminal_gap", "terminal_id": TERMINAL}),
    );
    check(
        ServerMsg::TerminalExited {
            terminal_id: terminal(),
            code: None,
            reason: TerminalExitReason::RunnerRestarted,
        },
        json!({"type": "terminal_exited", "terminal_id": TERMINAL, "code": null,
               "reason": "runner_restarted"}),
    );
}

#[test]
fn terminal_runner_messages_and_rest_types() {
    check(
        ServerToRunner::TerminalOpen {
            id: RequestId(1),
            terminal_id: terminal(),
            session_id: session(),
            cwd: "/ws/projects/app".into(),
            cols: 80,
            rows: 24,
            title: None,
            created_by: None,
            created_at: None,
        },
        json!({"type": "terminal_open", "id": 1, "terminal_id": TERMINAL,
               "session_id": SESSION, "cwd": "/ws/projects/app", "cols": 80, "rows": 24}),
    );
    check(
        ServerToRunner::TerminalOpen {
            id: RequestId(1),
            terminal_id: terminal(),
            session_id: session(),
            cwd: "/ws".into(),
            cols: 80,
            rows: 24,
            title: Some("Terminal 2".into()),
            created_by: Some(user()),
            created_at: Some("2026-11-29T10:00:00Z".into()),
        },
        json!({"type": "terminal_open", "id": 1, "terminal_id": TERMINAL,
               "session_id": SESSION, "cwd": "/ws", "cols": 80, "rows": 24,
               "title": "Terminal 2", "created_by": USER, "created_at": "2026-11-29T10:00:00Z"}),
    );
    check(
        ServerToRunner::TerminalList { id: RequestId(2) },
        json!({"type": "terminal_list", "id": 2}),
    );
    check(
        RunnerToServer::TerminalListResult {
            id: RequestId(2),
            terminals: vec![Terminal {
                id: terminal(),
                session_id: session(),
                title: "Terminal 2".into(),
                created_by: Some(user()),
                created_at: "2026-11-29T10:00:00Z".into(),
                exited: false,
                executor_id: None,
                executor_name: None,
            }],
        },
        json!({"type": "terminal_list_result", "id": 2, "terminals": [{
            "id": TERMINAL, "session_id": SESSION, "title": "Terminal 2",
            "created_by": USER, "created_at": "2026-11-29T10:00:00Z", "exited": false}]}),
    );
    check(
        ServerToRunner::TerminalInput {
            terminal_id: terminal(),
            data: "bHMK".into(),
        },
        json!({"type": "terminal_input", "terminal_id": TERMINAL, "data": "bHMK"}),
    );
    check(
        ServerToRunner::TerminalResize {
            terminal_id: terminal(),
            cols: 100,
            rows: 30,
        },
        json!({"type": "terminal_resize", "terminal_id": TERMINAL, "cols": 100, "rows": 30}),
    );
    check(
        ServerToRunner::TerminalClose {
            id: RequestId(2),
            terminal_id: terminal(),
        },
        json!({"type": "terminal_close", "id": 2, "terminal_id": TERMINAL}),
    );
    check(
        ServerToRunner::TerminalSubscribe {
            id: RequestId(3),
            terminal_id: terminal(),
        },
        json!({"type": "terminal_subscribe", "id": 3, "terminal_id": TERMINAL}),
    );
    check(
        ServerToRunner::TerminalUnsubscribe {
            id: RequestId(4),
            terminal_id: terminal(),
        },
        json!({"type": "terminal_unsubscribe", "id": 4, "terminal_id": TERMINAL}),
    );
    check(
        RunnerToServer::TerminalReplay {
            id: RequestId(3),
            terminal_id: terminal(),
            offset: 7,
            data: "aGk=".into(),
            start_size: None,
            resizes: Vec::new(),
        },
        json!({"type": "terminal_replay", "id": 3, "terminal_id": TERMINAL, "offset": 7,
               "data": "aGk="}),
    );
    check(
        RunnerToServer::TerminalResized {
            terminal_id: terminal(),
            offset: 9,
            cols: 47,
            rows: 20,
        },
        json!({"type": "terminal_resized", "terminal_id": TERMINAL, "offset": 9, "cols": 47,
               "rows": 20}),
    );
    check(
        RunnerToServer::TerminalOutput {
            terminal_id: terminal(),
            offset: 9,
            data: "aGk=".into(),
        },
        json!({"type": "terminal_output", "terminal_id": TERMINAL, "offset": 9, "data": "aGk="}),
    );
    check(
        RunnerToServer::TerminalExited {
            terminal_id: terminal(),
            code: Some(3),
            reason: TerminalExitReason::Exited,
        },
        json!({"type": "terminal_exited", "terminal_id": TERMINAL, "code": 3, "reason": "exited"}),
    );
    check(
        CreateTerminalRequest {
            cols: 80,
            rows: 24,
            executor: None,
        },
        json!({"cols": 80, "rows": 24}),
    );
    check(
        Terminal {
            id: terminal(),
            session_id: session(),
            title: "Terminal 1".into(),
            created_by: Some(user()),
            created_at: "2026-11-28T10:00:00Z".into(),
            exited: false,
            executor_id: None,
            executor_name: None,
        },
        json!({"id": TERMINAL, "session_id": SESSION, "title": "Terminal 1",
               "created_by": USER, "created_at": "2026-11-28T10:00:00Z", "exited": false}),
    );
}

#[test]
fn models_messages() {
    check(
        ServerToRunner::Models {
            id: RequestId(4),
            cwd: "/ws/projects/app".to_owned(),
        },
        json!({"type": "models", "id": 4, "cwd": "/ws/projects/app"}),
    );
    let model = ModelInfo {
        provider: "strata".to_owned(),
        id: "iq3_s".to_owned(),
        name: "IQ3 S".to_owned(),
        reasoning: true,
        thinking_levels: vec!["off".to_owned(), "high".to_owned()],
        input: vec!["text".to_owned(), "image".to_owned()],
    };
    let model_json = json!({"provider": "strata", "id": "iq3_s", "name": "IQ3 S",
        "reasoning": true, "thinking_levels": ["off", "high"], "input": ["text", "image"]});
    check(
        RunnerToServer::ModelsResult {
            id: RequestId(4),
            models: vec![model.clone()],
        },
        json!({"type": "models_result", "id": 4, "models": [model_json.clone()]}),
    );
    check(
        ModelsResponse {
            items: vec![model],
            default: Some(DefaultModel {
                provider: "strata".to_owned(),
                id: "iq3_s".to_owned(),
                thinking: None,
            }),
        },
        json!({"items": [model_json], "default": {"provider": "strata", "id": "iq3_s"}}),
    );
    check(
        ModelsResponse {
            items: Vec::new(),
            default: None,
        },
        json!({"items": []}),
    );
}

#[test]
fn chat_session_has_no_project() {
    let mut value = test_session();
    value.project_id = None;
    value.worktree = None;
    value.cwd = "/ws/chats/s-1".into();
    let json = serde_json::to_value(&value).unwrap();
    assert_eq!(json["project_id"], Value::Null);
    let parsed: Session = serde_json::from_value(json).unwrap();
    assert_eq!(parsed, value);
    // A value without the field is a chat too.
    let mut fixture = test_session_json();
    fixture.as_object_mut().unwrap().remove("project_id");
    let parsed: Session = serde_json::from_value(fixture).unwrap();
    assert_eq!(parsed.project_id, None);
}

#[test]
fn create_chat_request_leaves_out_empty_fields() {
    check(CreateChatRequest::default(), json!({}));
    check(
        CreateChatRequest {
            title: Some("t".into()),
            prompt: Some("hi".into()),
            client_request_id: Some("c".into()),
            ..Default::default()
        },
        json!({"title": "t", "prompt": "hi", "client_request_id": "c"}),
    );
}

#[test]
fn side_chat_types() {
    use perry_protocol::rest::{CreateSideChatRequest, ListChildrenQuery};
    check(CreateSideChatRequest::default(), json!({}));
    check(
        CreateSideChatRequest {
            prompt: Some("why?".into()),
            client_request_id: Some("c".into()),
        },
        json!({"prompt": "why?", "client_request_id": "c"}),
    );
    check(ListChildrenQuery::default(), json!({}));
    check(
        ListChildrenQuery {
            archived: Some(true),
        },
        json!({"archived": true}),
    );
    check(SessionTrigger::SideChat, json!("side_chat"));
    // The fork point of a side chat (WI-063): sent when set, not sent when missing.
    let mut with_fork = test_session_json();
    with_fork["fork_entry_id"] = json!("e7");
    let parsed: Session = serde_json::from_value(with_fork.clone()).unwrap();
    assert_eq!(parsed.fork_entry_id.as_deref(), Some("e7"));
    assert_eq!(serde_json::to_value(&parsed).unwrap(), with_fork);
    let none: Session = serde_json::from_value(test_session_json()).unwrap();
    assert_eq!(none.fork_entry_id, None);
    assert!(
        serde_json::to_value(&none)
            .unwrap()
            .get("fork_entry_id")
            .is_none()
    );
    // The start of a side chat names its parent. An older runner message has no such field.
    let start = ServerToRunner::StartSession {
        id: RequestId(1),
        session_id: session(),
        cwd: "/w".into(),
        pi_session_file: None,
        model: None,
        env: Default::default(),
        delegate: true,
        fork_from: Some("/ws/sessions/p.jsonl".into()),
        side_chat_of: Some(perry_protocol::runner::SideChatOf {
            parent_session_id: session(),
            parent_pi_session_file: Some("/ws/sessions/p.jsonl".into()),
            fork_entry_id: Some("e7".into()),
        }),
    };
    check(start.clone(), serde_json::to_value(&start).unwrap());
    let mut plain = serde_json::to_value(&start).unwrap();
    plain.as_object_mut().unwrap().remove("side_chat_of");
    let parsed: ServerToRunner = serde_json::from_value(plain).unwrap();
    assert!(matches!(
        parsed,
        ServerToRunner::StartSession {
            side_chat_of: None,
            ..
        }
    ));
    let started = RunnerToServer::SessionStarted {
        id: RequestId(1),
        session_id: session(),
        pi_session_id: None,
        pi_session_file: None,
        epoch: None,
        last_seq: None,
        fork_entry_id: Some("e7".into()),
    };
    check(started.clone(), serde_json::to_value(&started).unwrap());
    // A Session without `child_count` (an older server) decodes as 0, and 0 is not sent.
    let mut fixture = test_session_json();
    fixture.as_object_mut().unwrap().remove("child_count");
    let parsed: Session = serde_json::from_value(fixture).unwrap();
    assert_eq!(parsed.child_count, 0);
    let out = serde_json::to_value(&parsed).unwrap();
    assert!(out.get("child_count").is_none());
}

#[test]
fn chat_dir_messages() {
    use perry_protocol::runner::ChatDirOp;
    check(
        ServerToRunner::ChatDir {
            id: RequestId(7),
            op: ChatDirOp::Create {
                slug: "s-1".to_owned(),
            },
        },
        json!({"type": "chat_dir", "id": 7, "op": {"op": "create", "slug": "s-1"}}),
    );
    check(
        ServerToRunner::ChatDir {
            id: RequestId(8),
            op: ChatDirOp::Remove {
                slug: "s-1".to_owned(),
            },
        },
        json!({"type": "chat_dir", "id": 8, "op": {"op": "remove", "slug": "s-1"}}),
    );
}

/// Thread links (WI-072): `links` on the session, the prompt and the create request are not sent
/// when empty. The links of a prompt have a fixed key and fixed field names. The old
/// `pending_merge` field of a server of an older version is ignored.
#[test]
fn thread_links_wire_shapes() {
    let mut with_links = test_session_json();
    with_links["links"] = json!([
        {"id": SESSION, "title": "Thread A", "kind": "side_chat", "archived": true},
        {"id": SESSION, "kind": "manual"}
    ]);
    let parsed: Session = serde_json::from_value(with_links).unwrap();
    assert_eq!(parsed.links.len(), 2);
    assert_eq!(parsed.links[0].title.as_deref(), Some("Thread A"));
    assert_eq!(parsed.links[0].kind, SessionTrigger::SideChat);
    assert!(parsed.links[0].archived);
    assert!(!parsed.links[1].archived, "archived defaults to false");
    assert_eq!(parsed.links[1].title, None);
    let none: Session = serde_json::from_value(test_session_json()).unwrap();
    assert!(none.links.is_empty());
    assert!(serde_json::to_value(&none).unwrap().get("links").is_none());
    let mut old = test_session_json();
    old["pending_merge"] = json!({"side_chat_id": SESSION, "created_at": "2026-11-29T10:00:00Z"});
    assert!(serde_json::from_value::<Session>(old).is_ok());

    check(
        PromptRequest {
            text: "see".into(),
            behavior: PromptBehavior::Prompt,
            images: vec![],
            links: vec![SESSION.parse().unwrap()],
            attachments: vec![],
        },
        json!({"text": "see", "behavior": "prompt", "links": [SESSION]}),
    );

    assert_eq!(THREAD_LINKS_COMMAND_KEY, "perry_thread_links");
    assert_eq!(THREAD_LINKS_CUSTOM_TYPE, "perry-thread-links");
    check(
        ThreadLinksContext {
            delivery_id: "d1".into(),
            links: vec![ThreadInfo {
                id: SESSION.parse().unwrap(),
                title: Some("T".into()),
                kind: "main".into(),
                status: "idle".into(),
                archived: false,
                relation: String::new(),
                session_file: None,
                workspace_id: None,
                workspace_name: None,
            }],
        },
        json!({"delivery_id": "d1", "links": [
            {"id": SESSION, "title": "T", "kind": "main", "status": "idle", "archived": false}]}),
    );
    // A link to a thread of another workspace names the workspace (WI-147). An old reader of
    // the context leaves the two fields out.
    check(
        ThreadLinksContext {
            delivery_id: "d2".into(),
            links: vec![ThreadInfo {
                id: SESSION.parse().unwrap(),
                title: None,
                kind: "main".into(),
                status: "idle".into(),
                archived: false,
                relation: String::new(),
                session_file: None,
                workspace_id: Some(WS.parse().unwrap()),
                workspace_name: Some("Fabrum".into()),
            }],
        },
        json!({"delivery_id": "d2", "links": [{"id": SESSION, "kind": "main", "status": "idle",
            "archived": false, "workspace_id": WS, "workspace_name": "Fabrum"}]}),
    );
    check(
        RunnerRequest::ReadableThreads {
            session_id: SESSION.parse().unwrap(),
        },
        json!({"type": "readable_threads", "session_id": SESSION}),
    );
    check(
        RunnerResponse::ReadableThreads {
            threads: vec![ThreadInfo {
                id: SESSION.parse().unwrap(),
                title: None,
                kind: "side_chat".into(),
                status: "stopped".into(),
                archived: true,
                relation: "linked".into(),
                session_file: Some("/ws/sessions/a.jsonl".into()),
                workspace_id: None,
                workspace_name: None,
            }],
        },
        json!({"type": "readable_threads", "threads": [{"id": SESSION, "kind": "side_chat",
            "status": "stopped", "archived": true, "relation": "linked",
            "session_file": "/ws/sessions/a.jsonl"}]}),
    );
}

#[test]
fn parity_runner_messages() {
    check(
        ServerToRunner::Commands {
            id: RequestId(5),
            cwd: "/ws/projects/app".to_owned(),
        },
        json!({"type": "commands", "id": 5, "cwd": "/ws/projects/app"}),
    );
    check(
        RunnerToServer::CommandsResult {
            id: RequestId(5),
            commands: vec![
                SlashCommand {
                    name: "review".to_owned(),
                    description: Some("Review".to_owned()),
                    source: CommandSource::Prompt,
                },
                SlashCommand {
                    name: "mcp".to_owned(),
                    description: None,
                    source: CommandSource::Builtin,
                },
            ],
        },
        json!({"type": "commands_result", "id": 5, "commands": [
            {"name": "review", "description": "Review", "source": "prompt"},
            {"name": "mcp", "source": "builtin"}]}),
    );
    check(
        ServerToRunner::ReadExport {
            id: RequestId(6),
            session_id: session(),
        },
        json!({"type": "read_export", "id": 6, "session_id": SESSION}),
    );
    check(
        RunnerToServer::ExportResult {
            id: RequestId(6),
            html: "<html></html>".to_owned(),
        },
        json!({"type": "export_result", "id": 6, "html": "<html></html>"}),
    );
    check(
        ServerToRunner::ReloadSession {
            id: RequestId(7),
            session_id: session(),
        },
        json!({"type": "reload_session", "id": 7, "session_id": SESSION}),
    );
}

#[test]
fn parity_rest_types() {
    check(
        CompactRequest {
            instructions: Some("short".to_owned()),
        },
        json!({"instructions": "short"}),
    );
    check(CompactRequest::default(), json!({}));
    check(
        BashRequest {
            command: "ls".to_owned(),
            exclude_from_context: true,
        },
        json!({"command": "ls", "exclude_from_context": true}),
    );
    // `exclude_from_context` is optional.
    let req: BashRequest = serde_json::from_value(json!({"command": "ls"})).unwrap();
    assert!(!req.exclude_from_context);
    check(
        StatsResponse {
            stats: Some(SessionStats {
                tokens: TokenStats {
                    input: 1,
                    output: 2,
                    cache_read: 3,
                    cache_write: 4,
                    total: 10,
                },
                cost: 0.5,
                context_percent: None,
                context_tokens: None,
                context_window: Some(1000),
                user_messages: 1,
                assistant_messages: 1,
                tool_calls: 0,
                total_messages: 2,
            }),
        },
        json!({"stats": {"tokens": {"input": 1, "output": 2, "cache_read": 3, "cache_write": 4, "total": 10},
            "cost": 0.5, "context_window": 1000, "user_messages": 1, "assistant_messages": 1,
            "tool_calls": 0, "total_messages": 2}}),
    );
    check(StatsResponse::default(), json!({}));
    check(
        ClearQueueResponse {
            steering: vec!["a".to_owned()],
            follow_up: vec!["b".to_owned()],
        },
        json!({"steering": ["a"], "follow_up": ["b"]}),
    );
}

#[test]
fn pi_schemas_messages() {
    check(
        ServerToRunner::PiSchemas { id: RequestId(5) },
        json!({"type": "pi_schemas", "id": 5}),
    );
    check(
        RunnerToServer::PiSchemasResult {
            id: RequestId(5),
            pi_version: "1.7.0".to_owned(),
            settings: json!({"type": "object"}),
            models: None,
        },
        json!({"type": "pi_schemas_result", "id": 5, "pi_version": "1.7.0",
            "settings": {"type": "object"}}),
    );
    check(
        RunnerToServer::PiSchemasResult {
            id: RequestId(5),
            pi_version: "1.7.0".to_owned(),
            settings: json!({"type": "object"}),
            models: Some(json!({"title": "models"})),
        },
        json!({"type": "pi_schemas_result", "id": 5, "pi_version": "1.7.0",
            "settings": {"type": "object"}, "models": {"title": "models"}}),
    );
}

/// WI-139: list the models of an endpoint. The key is optional.
#[test]
fn list_provider_models_messages() {
    check(
        ServerToRunner::ListProviderModels {
            id: RequestId(6),
            base_url: "http://llm.example.org/v1".to_owned(),
            api_key: None,
        },
        json!({"type": "list_provider_models", "id": 6, "base_url": "http://llm.example.org/v1"}),
    );
    check(
        ServerToRunner::ListProviderModels {
            id: RequestId(6),
            base_url: "http://llm.example.org/v1".to_owned(),
            api_key: Some(perry_protocol::runner::ApiKey("k".to_owned())),
        },
        json!({"type": "list_provider_models", "id": 6, "base_url": "http://llm.example.org/v1",
            "api_key": "k"}),
    );
    check(
        RunnerToServer::ListProviderModelsResult {
            id: RequestId(6),
            model_ids: vec!["a".to_owned(), "b".to_owned()],
        },
        json!({"type": "list_provider_models_result", "id": 6, "model_ids": ["a", "b"]}),
    );
}

#[test]
fn the_runner_api_key_does_not_show_in_debug() {
    let msg = ServerToRunner::ListProviderModels {
        id: RequestId(6),
        base_url: "http://llm.example.org/v1".to_owned(),
        api_key: Some(perry_protocol::runner::ApiKey("sk-secret".to_owned())),
    };
    assert!(!format!("{msg:?}").contains("sk-secret"));
}

/// WI-064: the fork request, its answer and the new session field.
#[test]
fn fork_from_message_types() {
    check(
        ServerToRunner::ForkSession {
            id: RequestId(3),
            session_id: session(),
            cwd: "/ws/chats/c-1".into(),
            parent_pi_session_file: "/ws/sessions/p.jsonl".into(),
            entry_id: "e9".into(),
            model: None,
            env: Default::default(),
        },
        json!({"type": "fork_session", "id": 3, "session_id": SESSION, "cwd": "/ws/chats/c-1",
               "parent_pi_session_file": "/ws/sessions/p.jsonl", "entry_id": "e9"}),
    );
    check(
        RunnerToServer::SessionForked {
            id: RequestId(3),
            session_id: session(),
            pi_session_id: Some("pi-2".into()),
            pi_session_file: Some("/ws/sessions/n.jsonl".into()),
            epoch: Some("e1".into()),
            last_seq: Some(0),
            text: "the prompt".into(),
        },
        json!({"type": "session_forked", "id": 3, "session_id": SESSION,
               "pi_session_id": "pi-2", "pi_session_file": "/ws/sessions/n.jsonl",
               "epoch": "e1", "last_seq": 0, "text": "the prompt"}),
    );
    check(
        GitOp::WorktreeFork {
            repo_path: "/ws/projects/app".into(),
            worktree_path: "/ws/worktrees/app/b".into(),
            branch: "perry/b".into(),
            from_worktree_path: "/ws/worktrees/app/a".into(),
        },
        json!({"op": "worktree_fork", "repo_path": "/ws/projects/app",
               "worktree_path": "/ws/worktrees/app/b", "branch": "perry/b",
               "from_worktree_path": "/ws/worktrees/app/a"}),
    );
    check(
        ForkSessionRequest {
            entry_id: "e9".into(),
        },
        json!({"entry_id": "e9"}),
    );
    let mut with_fork = test_session_json();
    with_fork["forked_from"] = json!(SESSION);
    let parsed: Session = serde_json::from_value(with_fork.clone()).unwrap();
    assert_eq!(
        parsed.forked_from.map(|id| id.to_string()).as_deref(),
        Some(SESSION)
    );
    assert_eq!(serde_json::to_value(&parsed).unwrap(), with_fork);
    let none: Session = serde_json::from_value(test_session_json()).unwrap();
    assert_eq!(none.forked_from, None);
    assert!(
        serde_json::to_value(&none)
            .unwrap()
            .get("forked_from")
            .is_none()
    );
    let response = ForkSessionResponse {
        session: parsed,
        text: "hello".into(),
    };
    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["text"], "hello");
    assert_eq!(value["id"], SESSION);
    let back: ForkSessionResponse = serde_json::from_value(value).unwrap();
    assert_eq!(back, response);
}

#[test]
fn extension_messages() {
    check(
        ServerToRunner::Extensions {
            id: RequestId(8),
            cwd: "/ws/projects/app".to_owned(),
        },
        json!({"type": "extensions", "id": 8, "cwd": "/ws/projects/app"}),
    );
    let info = ExtensionsInfo {
        extensions: vec![ExtensionInfo {
            path: "/fx/pkg/index.ts".into(),
            source: "/fx/pkg".into(),
            scope: "user".into(),
            bundled: false,
            flags: vec![
                ExtensionFlag {
                    name: "loud".into(),
                    kind: FlagKind::Boolean,
                    default: Some(json!(false)),
                    description: Some("Loud".into()),
                },
                ExtensionFlag {
                    name: "name".into(),
                    kind: FlagKind::String,
                    default: None,
                    description: None,
                },
            ],
            commands: vec![ExtensionItem {
                name: "hello".into(),
                description: None,
            }],
            tools: vec![],
            settings: Some(ExtensionSettings {
                key: "k".into(),
                schema: json!({"type": "object"}),
            }),
        }],
        packages: vec![PackageInfo {
            source: "npm:x@1".into(),
            scope: "user".into(),
            installed: false,
            version: None,
        }],
        errors: vec![ExtensionIssue {
            path: "/a.ts".into(),
            message: "bad".into(),
        }],
        warnings: vec![],
    };
    let wire = json!({
        "extensions": [{
            "path": "/fx/pkg/index.ts", "source": "/fx/pkg", "scope": "user", "bundled": false,
            "flags": [
                {"name": "loud", "type": "boolean", "default": false, "description": "Loud"},
                {"name": "name", "type": "string"}],
            "commands": [{"name": "hello"}], "tools": [],
            "settings": {"key": "k", "schema": {"type": "object"}}}],
        "packages": [{"source": "npm:x@1", "scope": "user", "installed": false}],
        "errors": [{"path": "/a.ts", "message": "bad"}],
        "warnings": []
    });
    check(info.clone(), wire.clone());
    let mut message = wire;
    message["type"] = json!("extensions_result");
    message["id"] = json!(8);
    // `info` is a nested field on the wire of the runner message.
    check(
        RunnerToServer::ExtensionsResult {
            id: RequestId(8),
            info,
        },
        json!({"type": "extensions_result", "id": 8, "info": {
            "extensions": message["extensions"], "packages": message["packages"],
            "errors": message["errors"], "warnings": message["warnings"]}}),
    );
    // An old or short answer still reads.
    let short: ExtensionsInfo =
        serde_json::from_value(json!({"extensions": [{"path": "p"}], "packages": []})).unwrap();
    assert!(short.errors.is_empty() && !short.extensions[0].bundled);
    assert_eq!(EXTENSION_FLAGS_KEY, "perryExtensionFlags");
}

// ---- executors (design-v6) ----

const EXECUTOR: &str = "018f6b2e-7c3c-7000-8000-0000000000e1";

fn executor_id() -> ExecutorId {
    EXECUTOR.parse().unwrap()
}

fn caps() -> executor::ExecutorCapabilities {
    executor::ExecutorCapabilities {
        os: "macos".into(),
        arch: "aarch64".into(),
        hostname: "mac-mini".into(),
        shell: Some("/bin/zsh".into()),
        git_version: Some("2.47.1".into()),
        docker: true,
        mise: false,
    }
}

fn caps_json() -> Value {
    json!({"os": "macos", "arch": "aarch64", "hostname": "mac-mini", "shell": "/bin/zsh",
           "git_version": "2.47.1", "docker": true, "mise": false})
}

fn executor_info() -> executor::ExecutorInfo {
    executor::ExecutorInfo {
        id: executor_id(),
        name: "mac-mini".into(),
        labels: [("os", "macos"), ("team", "ios")]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into(),
        user_labels: [("team".to_owned(), "ios".to_owned())].into(),
        workspaces: Some(vec![ws()]),
        status: executor::ExecutorStatus::Online,
        capabilities: Some(caps()),
        created_at: "2026-11-30T10:00:00Z".into(),
        last_seen_at: Some("2026-11-30T11:00:00Z".into()),
        last_address: Some("192.168.1.20:51000".into()),
        version: Some("0.1.0".into()),
        revoked_at: None,
    }
}

fn executor_info_json() -> Value {
    json!({"id": EXECUTOR, "name": "mac-mini", "labels": {"os": "macos", "team": "ios"},
           "user_labels": {"team": "ios"}, "workspaces": [WS], "status": "online",
           "capabilities": caps_json(), "created_at": "2026-11-30T10:00:00Z",
           "last_seen_at": "2026-11-30T11:00:00Z", "last_address": "192.168.1.20:51000",
           "version": "0.1.0"})
}

#[test]
fn executor_types() {
    check(caps(), caps_json());
    // Optional capability fields can be missing.
    let min: executor::ExecutorCapabilities =
        serde_json::from_value(json!({"os": "linux", "arch": "x86_64", "hostname": "h"})).unwrap();
    assert!(!min.docker && !min.mise && min.shell.is_none());
    check(executor_info(), executor_info_json());
    // `workspaces` missing or null means all workspaces.
    let all: executor::ExecutorInfo = serde_json::from_value(json!({
        "id": EXECUTOR, "name": "n", "labels": {}, "status": "offline",
        "created_at": "2026-11-30T10:00:00Z"}))
    .unwrap();
    assert!(all.workspaces.is_none() && all.capabilities.is_none());
    check(
        executor::ForcedFile {
            path: ".env".into(),
            data_base64: "QT0x".into(),
        },
        json!({"path": ".env", "data_base64": "QT0x"}),
    );
    assert_eq!(executor::EXECUTOR_PROTOCOL_VERSION, 1);
    assert_eq!(executor::EXECUTOR_PROTOCOL_MIN, 1);
    assert!(executor::protocol_supported(1));
    assert!(!executor::protocol_supported(0));
    assert!(!executor::protocol_supported(
        executor::EXECUTOR_PROTOCOL_VERSION + 1
    ));
    assert_eq!(executor::CHUNK_SIZE, 524288);
}

#[test]
fn server_to_executor_messages() {
    use executor::ServerToExecutor as S;
    check(
        S::Challenge {
            nonce: "AAEC".into(),
        },
        json!({"type": "challenge", "nonce": "AAEC"}),
    );
    check(
        S::HelloAck {
            executor_id: executor_id(),
            name: "mac-mini".into(),
            protocol: None,
        },
        json!({"type": "hello_ack", "executor_id": EXECUTOR, "name": "mac-mini"}),
    );
    check(
        S::HelloAck {
            executor_id: executor_id(),
            name: "mac-mini".into(),
            protocol: Some(1),
        },
        json!({"type": "hello_ack", "executor_id": EXECUTOR, "name": "mac-mini", "protocol": 1}),
    );
    check(
        S::ExecStart {
            id: RequestId(7),
            workspace_id: ws(),
            session_id: session(),
            bundle_chunks: 2,
            snapshot: "abc123".into(),
            forced_files: vec![executor::ForcedFile {
                path: ".env".into(),
                data_base64: "QT0x".into(),
            }],
            command: Some("cargo test".into()),
            timeout_s: 600,
            sync_back: true,
            env: [(
                "XDG_CACHE_HOME".to_owned(),
                "${PERRY_CACHE_DIR}/xdg".to_owned(),
            )]
            .into(),
        },
        json!({"type": "exec_start", "id": 7, "workspace_id": WS, "session_id": SESSION,
               "bundle_chunks": 2, "snapshot": "abc123",
               "forced_files": [{"path": ".env", "data_base64": "QT0x"}],
               "command": "cargo test", "timeout_s": 600, "sync_back": true,
               "env": {"XDG_CACHE_HOME": "${PERRY_CACHE_DIR}/xdg"}}),
    );
    // A sync only: no command, no forced files, no sync_back.
    check(
        S::ExecStart {
            id: RequestId(8),
            workspace_id: ws(),
            session_id: session(),
            bundle_chunks: 0,
            snapshot: "abc123".into(),
            forced_files: vec![],
            command: None,
            timeout_s: 0,
            sync_back: false,
            env: Default::default(),
        },
        json!({"type": "exec_start", "id": 8, "workspace_id": WS, "session_id": SESSION,
               "bundle_chunks": 0, "snapshot": "abc123", "timeout_s": 0}),
    );
    check(
        S::BundleChunk {
            id: RequestId(7),
            index: 1,
            data: "AAEC".into(),
        },
        json!({"type": "bundle_chunk", "id": 7, "index": 1, "data": "AAEC"}),
    );
    check(
        S::ExecCancel { id: RequestId(7) },
        json!({"type": "exec_cancel", "id": 7}),
    );
    check(
        S::CheckoutRemove {
            id: RequestId(9),
            workspace_id: ws(),
            session_id: session(),
        },
        json!({"type": "checkout_remove", "id": 9, "workspace_id": WS, "session_id": SESSION}),
    );
    check(
        S::Ping { id: RequestId(3) },
        json!({"type": "ping", "id": 3}),
    );
    check(
        S::TerminalOpen {
            id: RequestId(4),
            terminal_id: terminal(),
            workspace_id: ws(),
            session_id: session(),
            cols: 80,
            rows: 24,
            title: Some("Terminal 1".into()),
            created_by: Some(user()),
            created_at: Some("2026-11-30T10:00:00Z".into()),
            env: [("A".to_owned(), "1".to_owned())].into(),
        },
        json!({"type": "terminal_open", "id": 4, "terminal_id": TERMINAL, "workspace_id": WS,
               "session_id": SESSION, "cols": 80, "rows": 24, "title": "Terminal 1",
               "created_by": USER, "created_at": "2026-11-30T10:00:00Z",
               "env": {"A": "1"}}),
    );
    check(
        S::TerminalOpen {
            id: RequestId(4),
            terminal_id: terminal(),
            workspace_id: ws(),
            session_id: session(),
            cols: 80,
            rows: 24,
            title: None,
            created_by: None,
            created_at: None,
            env: Default::default(),
        },
        json!({"type": "terminal_open", "id": 4, "terminal_id": TERMINAL, "workspace_id": WS,
               "session_id": SESSION, "cols": 80, "rows": 24}),
    );
    check(
        S::TerminalList { id: RequestId(5) },
        json!({"type": "terminal_list", "id": 5}),
    );
    check(
        S::TerminalInput {
            terminal_id: terminal(),
            data: "bHMK".into(),
        },
        json!({"type": "terminal_input", "terminal_id": TERMINAL, "data": "bHMK"}),
    );
    check(
        S::TerminalResize {
            terminal_id: terminal(),
            cols: 100,
            rows: 30,
        },
        json!({"type": "terminal_resize", "terminal_id": TERMINAL, "cols": 100, "rows": 30}),
    );
    check(
        S::TerminalClose {
            id: RequestId(6),
            terminal_id: terminal(),
        },
        json!({"type": "terminal_close", "id": 6, "terminal_id": TERMINAL}),
    );
    check(
        S::TerminalSubscribe {
            id: RequestId(6),
            terminal_id: terminal(),
        },
        json!({"type": "terminal_subscribe", "id": 6, "terminal_id": TERMINAL}),
    );
    check(
        S::TerminalUnsubscribe {
            id: RequestId(6),
            terminal_id: terminal(),
        },
        json!({"type": "terminal_unsubscribe", "id": 6, "terminal_id": TERMINAL}),
    );
}

#[test]
fn executor_to_server_messages() {
    use executor::ExecutorToServer as E;
    check(
        E::Hello {
            executor_id: executor_id(),
            signature: "c2ln".into(),
            protocol: 1,
            version: "0.1.0".into(),
            capabilities: caps(),
        },
        json!({"type": "hello", "executor_id": EXECUTOR, "signature": "c2ln", "protocol": 1,
               "version": "0.1.0", "capabilities": caps_json()}),
    );
    check(
        E::ExecOutput {
            id: RequestId(7),
            seq: 12,
            data: "b2sK".into(),
        },
        json!({"type": "exec_output", "id": 7, "seq": 12, "data": "b2sK"}),
    );
    check(
        E::ExecExit {
            id: RequestId(7),
            code: Some(0),
            duration_ms: 1500,
            snapshot_applied: true,
            result_bundle_chunks: Some(1),
            result_commit: Some("def456".into()),
            error: None,
        },
        json!({"type": "exec_exit", "id": 7, "code": 0, "duration_ms": 1500,
               "snapshot_applied": true, "result_bundle_chunks": 1, "result_commit": "def456"}),
    );
    check(
        E::ExecExit {
            id: RequestId(7),
            code: None,
            duration_ms: 600000,
            snapshot_applied: true,
            result_bundle_chunks: None,
            result_commit: None,
            error: Some("timeout".into()),
        },
        json!({"type": "exec_exit", "id": 7, "code": null, "duration_ms": 600000,
               "snapshot_applied": true, "error": "timeout"}),
    );
    check(
        E::ResultChunk {
            id: RequestId(7),
            index: 0,
            data: "AAEC".into(),
        },
        json!({"type": "result_chunk", "id": 7, "index": 0, "data": "AAEC"}),
    );
    check(
        E::Pong { id: RequestId(3) },
        json!({"type": "pong", "id": 3}),
    );
    check(E::Ack { id: RequestId(4) }, json!({"type": "ack", "id": 4}));
    check(
        E::Error {
            id: Some(RequestId(4)),
            code: "no_checkout".into(),
            message: "no checkout".into(),
        },
        json!({"type": "error", "id": 4, "code": "no_checkout", "message": "no checkout"}),
    );
    check(
        E::TerminalReplay {
            id: RequestId(6),
            terminal_id: terminal(),
            offset: 0,
            data: "".into(),
            start_size: None,
            resizes: Vec::new(),
        },
        json!({"type": "terminal_replay", "id": 6, "terminal_id": TERMINAL, "offset": 0, "data": ""}),
    );
    check(
        E::TerminalReplay {
            id: RequestId(6),
            terminal_id: terminal(),
            offset: 0,
            data: "".into(),
            start_size: Some(TerminalSize { cols: 47, rows: 20 }),
            resizes: vec![TerminalResizeAt {
                offset: 3,
                cols: 30,
                rows: 10,
            }],
        },
        json!({"type": "terminal_replay", "id": 6, "terminal_id": TERMINAL, "offset": 0, "data": "",
               "start_size": {"cols": 47, "rows": 20},
               "resizes": [{"offset": 3, "cols": 30, "rows": 10}]}),
    );
    check(
        E::TerminalResized {
            terminal_id: terminal(),
            offset: 3,
            cols: 30,
            rows: 10,
        },
        json!({"type": "terminal_resized", "terminal_id": TERMINAL, "offset": 3, "cols": 30,
               "rows": 10}),
    );
    check(
        E::TerminalListResult {
            id: RequestId(5),
            terminals: vec![executor::ExecutorTerminal {
                id: terminal(),
                workspace_id: ws(),
                session_id: session(),
            }],
        },
        json!({"type": "terminal_list_result", "id": 5, "terminals": [
            {"id": TERMINAL, "workspace_id": WS, "session_id": SESSION}]}),
    );
    check(
        E::TerminalOutput {
            terminal_id: terminal(),
            offset: 5,
            data: "aGkK".into(),
        },
        json!({"type": "terminal_output", "terminal_id": TERMINAL, "offset": 5, "data": "aGkK"}),
    );
    check(
        E::TerminalExited {
            terminal_id: terminal(),
            code: None,
            reason: TerminalExitReason::ExecutorLost,
        },
        json!({"type": "terminal_exited", "terminal_id": TERMINAL, "code": null,
               "reason": "executor_lost"}),
    );
}

#[test]
fn runner_executor_messages() {
    check(
        RunnerToServer::Request {
            rid: "r-1".into(),
            body: RunnerRequest::ListExecutors {
                session_id: session(),
            },
        },
        json!({"type": "request", "rid": "r-1",
               "body": {"type": "list_executors", "session_id": SESSION}}),
    );
    check(
        ServerToRunner::Response {
            rid: "r-1".into(),
            result: RunnerResponse::Executors {
                executors: vec![executor_info()],
            },
        },
        json!({"type": "response", "rid": "r-1",
               "result": {"type": "executors", "executors": [executor_info_json()]}}),
    );
    check(
        RunnerToServer::Request {
            rid: "r-1b".into(),
            body: RunnerRequest::ResolveExecutor {
                session_id: session(),
                target: "os=linux".into(),
            },
        },
        json!({"type": "request", "rid": "r-1b", "body": {"type": "resolve_executor",
               "session_id": SESSION, "target": "os=linux"}}),
    );
    check(
        ServerToRunner::Response {
            rid: "r-1b".into(),
            result: RunnerResponse::Executor {
                executor: executor_info(),
            },
        },
        json!({"type": "response", "rid": "r-1b",
               "result": {"type": "executor", "executor": executor_info_json()}}),
    );
    check(
        RunnerToServer::Request {
            rid: "r-2".into(),
            body: RunnerRequest::ExecStart {
                session_id: session(),
                exec_id: "x-1".into(),
                target: "os=linux".into(),
                snapshot: "abc123".into(),
                base: Some("aaa111".into()),
                bundle_chunks: 1,
                forced_files: vec![executor::ForcedFile {
                    path: ".env".into(),
                    data_base64: "QT0x".into(),
                }],
                command: Some("uname -a".into()),
                timeout_s: 60,
                sync_back: true,
            },
        },
        json!({"type": "request", "rid": "r-2", "body": {"type": "exec_start",
               "session_id": SESSION, "exec_id": "x-1", "target": "os=linux",
               "snapshot": "abc123", "base": "aaa111", "bundle_chunks": 1,
               "forced_files": [{"path": ".env", "data_base64": "QT0x"}],
               "command": "uname -a", "timeout_s": 60, "sync_back": true}}),
    );
    // A sync only, as the home runner sends it for `executor_sync`.
    check(
        RunnerRequest::ExecStart {
            session_id: session(),
            exec_id: "x-2".into(),
            target: format!("id:{EXECUTOR}"),
            snapshot: "abc123".into(),
            base: None,
            bundle_chunks: 0,
            forced_files: vec![],
            command: None,
            timeout_s: 0,
            sync_back: false,
        },
        json!({"type": "exec_start", "session_id": SESSION, "exec_id": "x-2",
               "target": format!("id:{EXECUTOR}"), "snapshot": "abc123", "bundle_chunks": 0,
               "timeout_s": 0}),
    );
    check(
        ServerToRunner::Response {
            rid: "r-2".into(),
            result: RunnerResponse::ExecAccepted {
                executor: executor_info(),
            },
        },
        json!({"type": "response", "rid": "r-2",
               "result": {"type": "exec_accepted", "executor": executor_info_json()}}),
    );
    check(
        ServerToRunner::Response {
            rid: "r-2".into(),
            result: RunnerResponse::Error {
                code: "no_match".into(),
                message: "no executor matches".into(),
            },
        },
        json!({"type": "response", "rid": "r-2",
               "result": {"type": "error", "code": "no_match", "message": "no executor matches"}}),
    );
    check(
        RunnerToServer::ExecBundleChunk {
            exec_id: "x-1".into(),
            index: 0,
            data: "AAEC".into(),
        },
        json!({"type": "exec_bundle_chunk", "exec_id": "x-1", "index": 0, "data": "AAEC"}),
    );
    check(
        RunnerToServer::ExecCancel {
            exec_id: "x-1".into(),
        },
        json!({"type": "exec_cancel", "exec_id": "x-1"}),
    );
    check(
        ServerToRunner::ExecutorSync {
            id: RequestId(11),
            session_id: session(),
            executor_id: executor_id(),
        },
        json!({"type": "executor_sync", "id": 11, "session_id": SESSION,
               "executor_id": EXECUTOR}),
    );
    check(
        ServerToRunner::ExecFailed {
            exec_id: "x-1".into(),
            code: "executor_lost".into(),
            message: "the executor disconnected".into(),
        },
        json!({"type": "exec_failed", "exec_id": "x-1", "code": "executor_lost",
               "message": "the executor disconnected"}),
    );
    check(
        ServerToRunner::ExecOutput {
            exec_id: "x-1".into(),
            seq: 0,
            data: "b2sK".into(),
        },
        json!({"type": "exec_output", "exec_id": "x-1", "seq": 0, "data": "b2sK"}),
    );
    check(
        ServerToRunner::ExecExit {
            exec_id: "x-1".into(),
            code: Some(2),
            duration_ms: 900,
            snapshot_applied: true,
            result_commit: Some("def456".into()),
            result_chunks: Some(1),
            error: None,
        },
        json!({"type": "exec_exit", "exec_id": "x-1", "code": 2, "duration_ms": 900,
               "snapshot_applied": true, "result_commit": "def456", "result_chunks": 1}),
    );
    check(
        ServerToRunner::ExecExit {
            exec_id: "x-1".into(),
            code: None,
            duration_ms: 10,
            snapshot_applied: false,
            result_commit: None,
            result_chunks: None,
            error: Some("cancelled".into()),
        },
        json!({"type": "exec_exit", "exec_id": "x-1", "code": null, "duration_ms": 10,
               "snapshot_applied": false, "error": "cancelled"}),
    );
    check(
        ServerToRunner::ExecResultChunk {
            exec_id: "x-1".into(),
            index: 0,
            data: "AAEC".into(),
        },
        json!({"type": "exec_result_chunk", "exec_id": "x-1", "index": 0, "data": "AAEC"}),
    );
}

#[test]
fn executor_rest_and_events() {
    check(
        CreateTerminalRequest {
            cols: 80,
            rows: 24,
            executor: Some(executor_id()),
        },
        json!({"cols": 80, "rows": 24, "executor": EXECUTOR}),
    );
    check(
        Terminal {
            id: terminal(),
            session_id: session(),
            title: "Terminal on mac-mini".into(),
            created_by: None,
            created_at: "2026-11-30T10:00:00Z".into(),
            exited: false,
            executor_id: Some(executor_id()),
            executor_name: Some("mac-mini".into()),
        },
        json!({"id": TERMINAL, "session_id": SESSION, "title": "Terminal on mac-mini",
               "created_by": null, "created_at": "2026-11-30T10:00:00Z", "exited": false,
               "executor_id": EXECUTOR, "executor_name": "mac-mini"}),
    );
    check(
        CreateEnrollmentRequest {
            name: "mac-mini".into(),
        },
        json!({"name": "mac-mini"}),
    );
    check(
        Enrollment {
            token: "tok".into(),
            expires_at: "2026-11-30T11:00:00Z".into(),
            commands: EnrollmentCommands {
                macos: "perry-executor enroll https://p --token tok".into(),
                linux: "perry-executor enroll https://p --token tok".into(),
                windows: "perry-executor.exe enroll https://p --token tok".into(),
                docker: String::new(),
            },
            note: None,
        },
        json!({"token": "tok", "expires_at": "2026-11-30T11:00:00Z", "commands": {
            "macos": "perry-executor enroll https://p --token tok",
            "linux": "perry-executor enroll https://p --token tok",
            "windows": "perry-executor.exe enroll https://p --token tok"}}),
    );
    check(
        EnrollExecutorRequest {
            token: "tok".into(),
            public_key: "a2V5".into(),
            name: None,
            capabilities: caps(),
        },
        json!({"token": "tok", "public_key": "a2V5", "capabilities": caps_json()}),
    );
    check(
        EnrollExecutorResponse {
            executor_id: executor_id(),
            name: "mac-mini".into(),
        },
        json!({"executor_id": EXECUTOR, "name": "mac-mini"}),
    );
    check(
        ExecutorList {
            items: vec![executor_info()],
        },
        json!({"items": [executor_info_json()]}),
    );
    // The patch body: missing, `null` and a list for `workspaces`.
    check(UpdateExecutorRequest::default(), json!({}));
    check(
        UpdateExecutorRequest {
            name: Some("new".into()),
            labels: Some([("team".to_owned(), "ios".to_owned())].into()),
            workspaces: Some(None),
        },
        json!({"name": "new", "labels": {"team": "ios"}, "workspaces": null}),
    );
    check(
        UpdateExecutorRequest {
            name: None,
            labels: None,
            workspaces: Some(Some(vec![ws()])),
        },
        json!({"workspaces": [WS]}),
    );
    check(
        ServerMsg::ExecutorStatus {
            id: executor_id(),
            status: executor::ExecutorStatus::Offline,
            last_seen_at: Some("2026-11-30T11:00:00Z".into()),
        },
        json!({"type": "executor_status", "id": EXECUTOR, "status": "offline",
               "last_seen_at": "2026-11-30T11:00:00Z"}),
    );
}

#[test]
fn panel_tabs_wire_format() {
    let terminal: TerminalId = "018f6b2e-7c41-7000-8000-000000000007".parse().unwrap();
    let tabs = vec![
        PanelTab::Files,
        PanelTab::File("src/a.rs".into()),
        PanelTab::Delegate(session()),
        PanelTab::Chat(session()),
        PanelTab::Terminal(terminal),
    ];
    let tabs_json = json!([
        {"kind": "files"},
        {"kind": "file", "id": "src/a.rs"},
        {"kind": "delegate", "id": SESSION},
        {"kind": "chat", "id": SESSION},
        {"kind": "terminal", "id": "018f6b2e-7c41-7000-8000-000000000007"}
    ]);
    check(
        ServerMsg::PanelTabs {
            session_id: session(),
            tabs: tabs.clone(),
            rev: 3,
        },
        json!({"type": "panel_tabs", "session_id": SESSION, "tabs": tabs_json, "rev": 3}),
    );
    check(
        PutPanelTabs {
            tabs: tabs.clone(),
            rev: 2,
        },
        json!({"tabs": tabs_json, "rev": 2}),
    );
    check(
        PanelTabs { tabs, rev: 3 },
        json!({"tabs": tabs_json, "rev": 3}),
    );
}

#[test]
fn runner_update_messages() {
    check(
        RunnerToServer::Request {
            rid: "r-1".into(),
            body: RunnerRequest::StartUpdate {
                session_id: session(),
                tag: "dev-1a2b3c4".into(),
            },
        },
        json!({"type": "request", "rid": "r-1",
               "body": {"type": "start_update", "session_id": SESSION, "tag": "dev-1a2b3c4"}}),
    );
    check(
        ServerToRunner::Response {
            rid: "r-1".into(),
            result: RunnerResponse::UpdateStarted {
                update_id: "u1".into(),
            },
        },
        json!({"type": "response", "rid": "r-1",
               "result": {"type": "update_started", "update_id": "u1"}}),
    );
}

/// WI-172: the request to copy images into the Docker of the host, and its answer.
#[test]
fn runner_load_images_messages() {
    check(
        RunnerToServer::Request {
            rid: "r-1".into(),
            body: RunnerRequest::LoadImages {
                session_id: session(),
                images: vec!["perry-server:dev-1a2b3c4".into()],
            },
        },
        json!({"type": "request", "rid": "r-1",
               "body": {"type": "load_images", "session_id": SESSION,
                        "images": ["perry-server:dev-1a2b3c4"]}}),
    );
    check(
        ServerToRunner::Response {
            rid: "r-1".into(),
            result: RunnerResponse::ImagesLoaded {
                images: vec![perry_protocol::rest::LoadedImageInfo {
                    name: "perry-server:dev-1a2b3c4".into(),
                    id: "sha256:abc".into(),
                }],
            },
        },
        json!({"type": "response", "rid": "r-1",
               "result": {"type": "images_loaded",
                          "images": [{"name": "perry-server:dev-1a2b3c4", "id": "sha256:abc"}]}}),
    );
}

/// WI-129: the import requests and their answer.
#[test]
fn import_session_types() {
    check(
        ServerToRunner::ImportSession {
            id: RequestId(4),
            op: ImportOp::Put {
                import_id: SESSION.into(),
                file: ImportFile::Attachment {
                    name: "a.txt".into(),
                },
                offset: 3,
                data: "aGk=".into(),
                last: true,
                max_session_bytes: None,
            },
        },
        json!({"type": "import_session", "id": 4, "op": {"op": "put", "import_id": SESSION,
               "file": {"kind": "attachment", "name": "a.txt"}, "offset": 3, "data": "aGk=",
               "last": true}}),
    );
    // A session chunk can carry the limit of the session file (WI-135).
    check(
        ServerToRunner::ImportSession {
            id: RequestId(4),
            op: ImportOp::Put {
                import_id: SESSION.into(),
                file: ImportFile::Session,
                offset: 0,
                data: "aGk=".into(),
                last: true,
                max_session_bytes: Some(512 * 1024 * 1024),
            },
        },
        json!({"type": "import_session", "id": 4, "op": {"op": "put", "import_id": SESSION,
               "file": {"kind": "session"}, "offset": 0, "data": "aGk=",
               "last": true, "max_session_bytes": 536870912}}),
    );
    check(
        ServerToRunner::ImportSession {
            id: RequestId(5),
            op: ImportOp::Commit {
                import_id: SESSION.into(),
                cwd: "/ws/chats/c-1".into(),
                parent_session_file: None,
            },
        },
        json!({"type": "import_session", "id": 5,
               "op": {"op": "commit", "import_id": SESSION, "cwd": "/ws/chats/c-1"}}),
    );
    check(
        ServerToRunner::ImportSession {
            id: RequestId(5),
            op: ImportOp::Commit {
                import_id: SESSION.into(),
                cwd: "/ws/chats/c-1".into(),
                parent_session_file: Some("/ws/sessions/t_pi-1.jsonl".into()),
            },
        },
        json!({"type": "import_session", "id": 5,
               "op": {"op": "commit", "import_id": SESSION, "cwd": "/ws/chats/c-1",
                      "parent_session_file": "/ws/sessions/t_pi-1.jsonl"}}),
    );
    check(
        ServerToRunner::ImportSession {
            id: RequestId(6),
            op: ImportOp::Abort {
                import_id: SESSION.into(),
                pi_session_file: None,
            },
        },
        json!({"type": "import_session", "id": 6, "op": {"op": "abort", "import_id": SESSION}}),
    );
    check(
        RunnerToServer::SessionImported {
            id: RequestId(5),
            pi_session_id: "pi-2".into(),
            pi_session_file: "/ws/sessions/t_pi-2.jsonl".into(),
        },
        json!({"type": "session_imported", "id": 5, "pi_session_id": "pi-2",
               "pi_session_file": "/ws/sessions/t_pi-2.jsonl"}),
    );
    check(
        ImportResponse {
            sessions: vec![ImportedSession {
                key: "root".into(),
                session_id: session(),
            }],
            warnings: vec!["w".into()],
            source: ImportSource {
                app: "app".into(),
                version: "1".into(),
                exported_at: "2026-11-01T10:00:00Z".into(),
            },
            replaced: None,
            skipped: None,
        },
        json!({"sessions": [{"key": "root", "session_id": SESSION}], "warnings": ["w"],
               "source": {"app": "app", "version": "1", "exported_at": "2026-11-01T10:00:00Z"}}),
    );
    // WI-153: the answer of a replace request.
    check(
        ImportResponse {
            sessions: vec![],
            warnings: vec![],
            source: ImportSource {
                app: "app".into(),
                version: "1".into(),
                exported_at: "2026-11-01T10:00:00Z".into(),
            },
            replaced: Some(vec![ImportedSession {
                key: "root".into(),
                session_id: session(),
            }]),
            skipped: Some(vec![SkippedImport {
                key: "other".into(),
                session_id: session(),
                reason: SkipReason::SessionActive,
            }]),
        },
        json!({"sessions": [], "warnings": [],
               "source": {"app": "app", "version": "1", "exported_at": "2026-11-01T10:00:00Z"},
               "replaced": [{"key": "root", "session_id": SESSION}],
               "skipped": [{"key": "other", "session_id": SESSION, "reason": "session_active"}]}),
    );
}

/// WI-153: the new import operations. The old operations keep their wire form.
#[test]
fn import_replace_ops() {
    check(
        ServerToRunner::ImportSession {
            id: RequestId(7),
            op: ImportOp::CheckUnchanged {
                import_id: SESSION.into(),
                pi_session_file: "/ws/sessions/t_pi-1.jsonl".into(),
            },
        },
        json!({"type": "import_session", "id": 7,
               "op": {"op": "check_unchanged", "import_id": SESSION,
                      "pi_session_file": "/ws/sessions/t_pi-1.jsonl"}}),
    );
    check(
        ServerToRunner::ImportSession {
            id: RequestId(8),
            op: ImportOp::Replace {
                import_id: SESSION.into(),
                cwd: "/ws/chats/c-1".into(),
                pi_session_file: "/ws/sessions/t_pi-1.jsonl".into(),
                parent_session_file: None,
                linked: Default::default(),
            },
        },
        json!({"type": "import_session", "id": 8,
               "op": {"op": "replace", "import_id": SESSION, "cwd": "/ws/chats/c-1",
                      "pi_session_file": "/ws/sessions/t_pi-1.jsonl"}}),
    );
}

// ---- workspace links (WI-143, design-v9) ----

const LINK: &str = "018f6b2e-7c3e-7000-8000-000000000009";
const WS2: &str = "018f6b2e-7c3f-7000-8000-00000000000a";

#[test]
fn workspace_link_rest_types() {
    let link = WorkspaceLink {
        id: LINK.to_owned(),
        workspace: LinkedWorkspace {
            id: WS2.parse().unwrap(),
            name: "Fabrum".into(),
            slug: "fabrum".into(),
        },
        created_by: USER.parse().unwrap(),
        created_at: "2026-12-04T10:00:00.000Z".into(),
    };
    let json = json!({"id": LINK, "workspace": {"id": WS2, "name": "Fabrum", "slug": "fabrum"},
        "created_by": USER, "created_at": "2026-12-04T10:00:00.000Z"});
    check(link.clone(), json.clone());
    check(List { items: vec![link] }, json!({"items": [json]}));
    check(
        CreateWorkspaceLinkRequest {
            workspace_id: WS2.parse().unwrap(),
        },
        json!({"workspace_id": WS2}),
    );
}

#[test]
fn workspace_link_runner_messages() {
    check(
        RunnerRequest::LinkedSessions {
            session_id: SESSION.parse().unwrap(),
            workspace: None,
            limit: None,
        },
        json!({"type": "linked_sessions", "session_id": SESSION}),
    );
    check(
        RunnerRequest::LinkedSessions {
            session_id: SESSION.parse().unwrap(),
            workspace: Some("fabrum".into()),
            limit: Some(5),
        },
        json!({"type": "linked_sessions", "session_id": SESSION, "workspace": "fabrum", "limit": 5}),
    );
    check(
        RunnerRequest::MessageSession {
            session_id: SESSION.parse().unwrap(),
            target_session_id: Some(WS2.parse().unwrap()),
            text: "hi".into(),
            mode: MessageMode::Steer,
            project: None,
            workspace: None,
            title: None,
        },
        json!({"type": "message_session", "session_id": SESSION, "target_session_id": WS2,
            "text": "hi", "mode": "steer"}),
    );
    // A request without a mode is `auto`.
    let parsed: RunnerRequest = serde_json::from_value(json!({"type": "message_session",
        "session_id": SESSION, "target_session_id": WS2, "text": "hi"}))
    .unwrap();
    assert!(matches!(
        parsed,
        RunnerRequest::MessageSession {
            mode: MessageMode::Auto,
            ..
        }
    ));
    // WI-155: a start has a project and no target session.
    check(
        RunnerRequest::MessageSession {
            session_id: SESSION.parse().unwrap(),
            target_session_id: None,
            text: "hi".into(),
            mode: MessageMode::Auto,
            project: Some("ui".into()),
            workspace: Some("fabrum".into()),
            title: Some("Fix".into()),
        },
        json!({"type": "message_session", "session_id": SESSION, "text": "hi", "mode": "auto",
            "project": "ui", "workspace": "fabrum", "title": "Fix"}),
    );
    check(
        RunnerResponse::MessageDelivered {
            status: "idle".into(),
            session: Some(WS2.parse().unwrap()),
        },
        json!({"type": "message_delivered", "status": "idle", "session": WS2}),
    );
    // WI-158: an agent action. The runner adds the session. A request without `args` decodes.
    check(
        RunnerRequest::AgentAction {
            session_id: SESSION.parse().unwrap(),
            tool: "perry_session".into(),
            action: "list".into(),
            args: json!({"limit": 5}),
        },
        json!({"type": "agent_action", "session_id": SESSION, "tool": "perry_session",
            "action": "list", "args": {"limit": 5}}),
    );
    let parsed: RunnerRequest = serde_json::from_value(json!({"type": "agent_action",
        "session_id": SESSION, "tool": "perry_session", "action": "list"}))
    .unwrap();
    assert!(matches!(
        parsed,
        RunnerRequest::AgentAction {
            args: serde_json::Value::Null,
            ..
        }
    ));
    check(
        RunnerResponse::AgentActionResult {
            result: json!({"ok": true}),
        },
        json!({"type": "agent_action_result", "result": {"ok": true}}),
    );
    check(
        RunnerResponse::LinkedSessions {
            workspaces: vec![LinkedWorkspaceSessions {
                id: WS2.parse().unwrap(),
                name: "Fabrum".into(),
                slug: "fabrum".into(),
                sessions: vec![LinkedSession {
                    id: SESSION.parse().unwrap(),
                    title: None,
                    kind: "side_chat".into(),
                    status: "idle".into(),
                    last_activity_at: "2026-12-04T10:00:00.000Z".into(),
                    project: Some("ui".into()),
                }],
            }],
        },
        json!({"type": "linked_sessions", "workspaces": [{"id": WS2, "name": "Fabrum",
            "slug": "fabrum", "sessions": [{"id": SESSION, "kind": "side_chat", "status": "idle",
            "last_activity_at": "2026-12-04T10:00:00.000Z", "project": "ui"}]}]}),
    );
    check(
        RunnerResponse::MessageDelivered {
            status: "stopped".into(),
            session: None,
        },
        json!({"type": "message_delivered", "status": "stopped"}),
    );
    check(
        WorkspaceMessageContext {
            delivery_id: "d1".into(),
            content: "text".into(),
            details: WorkspaceMessageDetails {
                from_workspace_id: WS.parse().unwrap(),
                from_workspace_name: "Perry".into(),
                from_session_id: SESSION.parse().unwrap(),
                from_title: "Work".into(),
                sent_by: Some(json!({"id": USER, "name": "Ann"})),
            },
            deliver_as: Some(WorkspaceMessageDelivery::FollowUp),
        },
        json!({"delivery_id": "d1", "content": "text", "details": {"from_workspace_id": WS,
            "from_workspace_name": "Perry", "from_session_id": SESSION, "from_title": "Work",
            "sent_by": {"id": USER, "name": "Ann"}}, "deliver_as": "follow_up"}),
    );
}

#[test]
fn linked_read_and_search_messages() {
    check(
        ServerToRunner::ReadThreadFile {
            id: RequestId(8),
            file: "/ws/sessions/a.jsonl".into(),
            status: "idle".into(),
            before: None,
            limit: None,
            max_chars_per_item: None,
        },
        json!({"type": "read_thread_file", "id": 8, "file": "/ws/sessions/a.jsonl",
            "status": "idle"}),
    );
    check(
        ServerToRunner::ReadThreadFile {
            id: RequestId(8),
            file: "/ws/sessions/a.jsonl".into(),
            status: "running".into(),
            before: Some(5),
            limit: Some(10),
            max_chars_per_item: Some(100),
        },
        json!({"type": "read_thread_file", "id": 8, "file": "/ws/sessions/a.jsonl",
            "status": "running", "before": 5, "limit": 10, "max_chars_per_item": 100}),
    );
    check(
        ServerToRunner::SearchThreadFiles {
            id: RequestId(9),
            query: "\"a phrase\" word".into(),
            files: vec![SearchFile {
                thread_id: SESSION.parse().unwrap(),
                title: Some("Work".into()),
                file: "/ws/sessions/a.jsonl".into(),
            }],
            limit: 20,
        },
        json!({"type": "search_thread_files", "id": 9, "query": "\"a phrase\" word",
            "files": [{"thread_id": SESSION, "title": "Work", "file": "/ws/sessions/a.jsonl"}],
            "limit": 20}),
    );
    check(
        RunnerToServer::ThreadFileResult {
            id: RequestId(8),
            page: json!({"items": [], "total": 0}),
        },
        json!({"type": "thread_file_result", "id": 8, "page": {"items": [], "total": 0}}),
    );
    check(
        RunnerToServer::ThreadFilesSearchResult {
            id: RequestId(9),
            hits: vec![ThreadFileHit {
                thread_id: SESSION.parse().unwrap(),
                title: None,
                position: 3,
                role: "user".into(),
                timestamp: Some("2026-12-04T10:00:00.000Z".into()),
                snippet: "a phrase".into(),
            }],
            incomplete: true,
        },
        json!({"type": "thread_files_search_result", "id": 9, "incomplete": true,
            "hits": [{"thread_id": SESSION, "position": 3, "role": "user",
            "timestamp": "2026-12-04T10:00:00.000Z", "snippet": "a phrase"}]}),
    );
    check(
        RunnerRequest::ReadLinkedThread {
            session_id: SESSION.parse().unwrap(),
            thread_id: WS2.parse().unwrap(),
            before: Some(4),
            limit: None,
            max_chars_per_item: None,
        },
        json!({"type": "read_linked_thread", "session_id": SESSION, "thread_id": WS2,
            "before": 4}),
    );
    check(
        RunnerRequest::SearchThreads {
            session_id: SESSION.parse().unwrap(),
            query: "word".into(),
            workspace: Some("own".into()),
            thread: None,
            limit: Some(5),
        },
        json!({"type": "search_threads", "session_id": SESSION, "query": "word",
            "workspace": "own", "limit": 5}),
    );
    check(
        RunnerResponse::LinkedThreadPage {
            page: json!({"total": 0}),
        },
        json!({"type": "linked_thread_page", "page": {"total": 0}}),
    );
    check(
        ServerToRunner::ReadWorkspaceFiles {
            id: RequestId(10),
            root: "/ws/worktrees/app/x".into(),
            path: "src".into(),
            query: None,
            offset: None,
            limit: None,
        },
        json!({"type": "read_workspace_files", "id": 10, "root": "/ws/worktrees/app/x",
            "path": "src"}),
    );
    check(
        ServerToRunner::ReadWorkspaceFiles {
            id: RequestId(10),
            root: "/ws/worktrees/app/x".into(),
            path: "".into(),
            query: Some("needle".into()),
            offset: Some(5),
            limit: Some(50),
        },
        json!({"type": "read_workspace_files", "id": 10, "root": "/ws/worktrees/app/x",
            "path": "", "query": "needle", "offset": 5, "limit": 50}),
    );
    check(
        RunnerToServer::WorkspaceFilesResult {
            id: RequestId(10),
            result: json!({"kind": "dir", "entries": []}),
        },
        json!({"type": "workspace_files_result", "id": 10,
            "result": {"kind": "dir", "entries": []}}),
    );
    check(
        RunnerRequest::ReadWorkspaceFiles {
            session_id: SESSION.parse().unwrap(),
            thread: None,
            project: Some("app".into()),
            workspace: Some("lib".into()),
            path: "".into(),
            query: Some("word".into()),
            offset: None,
            limit: Some(10),
        },
        json!({"type": "read_workspace_files", "session_id": SESSION, "project": "app",
            "workspace": "lib", "path": "", "query": "word", "limit": 10}),
    );
    check(
        RunnerResponse::WorkspaceFiles {
            result: json!({"kind": "file"}),
        },
        json!({"type": "workspace_files", "result": {"kind": "file"}}),
    );
    let workspace = LinkedWorkspace {
        id: WS2.parse().unwrap(),
        name: "Fabrum".into(),
        slug: "fabrum".into(),
    };
    check(
        RunnerResponse::ThreadSearch {
            hits: vec![ThreadSearchHit {
                workspace: workspace.clone(),
                thread: ThreadRef {
                    id: SESSION.parse().unwrap(),
                    title: Some("Work".into()),
                },
                position: 1,
                role: "tool_result".into(),
                timestamp: None,
                snippet: "x".into(),
            }],
            notes: vec![SearchNote {
                workspace,
                code: "timeout".into(),
                message: "too slow".into(),
            }],
        },
        json!({"type": "thread_search",
            "hits": [{"workspace": {"id": WS2, "name": "Fabrum", "slug": "fabrum"},
                "thread": {"id": SESSION, "title": "Work"}, "position": 1,
                "role": "tool_result", "snippet": "x"}],
            "notes": [{"workspace": {"id": WS2, "name": "Fabrum", "slug": "fabrum"},
                "code": "timeout", "message": "too slow"}]}),
    );
    // A search answer without notes has no `notes` key.
    check(
        RunnerResponse::ThreadSearch {
            hits: Vec::new(),
            notes: Vec::new(),
        },
        json!({"type": "thread_search", "hits": []}),
    );
}

#[test]
fn private_sessions_wire() {
    // A private create sends the field. A shared create leaves it out.
    let request = CreateSessionRequest {
        mode: SessionMode::Checkout,
        base_branch: None,
        title: None,
        model: None,
        prompt: None,
        links: vec![],
        thinking: None,
        client_request_id: None,
        attachments: vec![],
        private: true,
    };
    check(request, json!({"mode": "checkout", "private": true}));
    let chat = CreateChatRequest {
        private: true,
        ..Default::default()
    };
    check(chat, json!({"private": true}));
    check(CreateChatRequest::default(), json!({}));
    // The switch to shared sends `private: false`, and nothing else.
    check(
        UpdateSessionRequest {
            private: Some(false),
            ..Default::default()
        },
        json!({"private": false}),
    );
    // An old server does not send the field: the session is shared.
    let old: Session = serde_json::from_value(test_session_json()).unwrap();
    assert!(!old.private);
    let mut json = test_session_json();
    json["private"] = json!(true);
    let session: Session = serde_json::from_value(json.clone()).unwrap();
    assert!(session.private);
    assert_eq!(serde_json::to_value(&session).unwrap()["private"], true);
    // The version answer of an old server has no flag.
    let old: VersionResponse =
        serde_json::from_value(json!({"service": "perry", "version": "0.1.0", "protocol": 6}))
            .unwrap();
    assert!(!old.private_sessions);
}

#[test]
fn the_data_place_of_a_workspace_is_optional_on_the_wire() {
    // An old answer has no field. It reads as unknown.
    let old: Workspace = serde_json::from_value(test_workspace_json()).unwrap();
    assert_eq!(old.data_place, None);
    // An unknown place is not written.
    let text = serde_json::to_value(test_workspace()).unwrap();
    assert!(text.get("data_place").is_none());
    // A folder is written as a word.
    let mut w = test_workspace();
    w.data_place = Some(DataPlace::Folder);
    let v = serde_json::to_value(&w).unwrap();
    assert_eq!(v["data_place"], "folder");
    let back: Workspace = serde_json::from_value(v).unwrap();
    assert_eq!(back.data_place, Some(DataPlace::Folder));
}

/// WI-164: SSH keys for the agents of the runner, and the unlock request.
#[test]
fn ssh_key_messages() {
    use perry_protocol::runner::{ApiKey, RunnerSshKey};
    let key = RunnerSshKey {
        id: "k1".to_owned(),
        scope: SecretScope::Workspace,
        name: "deploy".to_owned(),
        public_key: "ssh-ed25519 AAAA".to_owned(),
        fingerprint: "SHA256:abc".to_owned(),
        has_passphrase: false,
        private_key: ApiKey("PRIVATE-TEXT".to_owned()),
    };
    check(
        ServerToRunner::SetSshKeys {
            id: RequestId(4),
            keys: vec![key.clone()],
            unlock_ttl_secs: 3600,
        },
        json!({"type": "set_ssh_keys", "id": 4, "unlock_ttl_secs": 3600, "keys": [{
            "id": "k1", "scope": "workspace", "name": "deploy", "public_key": "ssh-ed25519 AAAA",
            "fingerprint": "SHA256:abc", "private_key": "PRIVATE-TEXT"}]}),
    );
    let with_passphrase = RunnerSshKey {
        has_passphrase: true,
        ..key.clone()
    };
    check(
        ServerToRunner::SetSessionSshKeys {
            id: RequestId(5),
            session_id: SESSION.parse().unwrap(),
            keys: vec![with_passphrase],
        },
        json!({"type": "set_session_ssh_keys", "id": 5, "session_id": SESSION, "keys": [{
            "id": "k1", "scope": "workspace", "name": "deploy", "public_key": "ssh-ed25519 AAAA",
            "fingerprint": "SHA256:abc", "has_passphrase": true,
            "private_key": "PRIVATE-TEXT"}]}),
    );
    check(
        RunnerRequest::SshUnlock {
            session_id: SESSION.parse().unwrap(),
            key_id: "k1".to_owned(),
            retry: false,
        },
        json!({"type": "ssh_unlock", "session_id": SESSION, "key_id": "k1"}),
    );
    check(
        RunnerRequest::SshUnlock {
            session_id: SESSION.parse().unwrap(),
            key_id: "k1".to_owned(),
            retry: true,
        },
        json!({"type": "ssh_unlock", "session_id": SESSION, "key_id": "k1", "retry": true}),
    );
    let answer = RunnerResponse::SshUnlockAnswer {
        passphrase: ApiKey("PASS-TEXT".to_owned()),
    };
    check(
        answer.clone(),
        json!({"type": "ssh_unlock_answer", "passphrase": "PASS-TEXT"}),
    );
    // `Debug` shows no private key and no passphrase.
    let shown = format!("{key:?} {answer:?}");
    assert!(!shown.contains("PRIVATE-TEXT") && !shown.contains("PASS-TEXT"));
}
