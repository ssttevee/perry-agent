//! An end-to-end test without a window. Two fixture servers, the real client store and the
//! view model of `perry-ui`. It checks what the views show: the tree, the merged lists, the
//! transcript of a streaming session, a UI request, abort and the session commands.

use perry_client_core::auth::BrowserOpener;
use perry_client_core::session::SyncStatus;
use perry_client_core::{
    ClientStore, ConnectionStatus, MemoryCache, MemoryCredentials, Options, ServerId, SessionKey,
};
use perry_fixture::FixtureServer;
use perry_protocol::rest::CreateSessionRequest;
use perry_protocol::{PromptBehavior, SessionMode, SessionStatus};
use perry_ui::model::dialog::{self, DialogKind};
use perry_ui::model::merged;
use perry_ui::model::snapshot::Snapshot;
use perry_ui::model::transcript::{Row, ToolState, Transcript};
use perry_ui::model::tree::{NodeId, build_tree};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// A "browser" that follows the login URL. The fixture redirects it to the loopback URL.
struct FollowLogin;

impl BrowserOpener for FollowLogin {
    fn open(&self, url: &str) -> std::io::Result<()> {
        let url = url.to_owned();
        tokio::spawn(async move {
            let _ = reqwest::get(url).await;
        });
        Ok(())
    }
}

async fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timeout while waiting for: {what}");
}

fn key(server: ServerId, n: u64) -> SessionKey {
    SessionKey::new(server, FixtureServer::session_id(n).parse().unwrap())
}

fn status(store: &ClientStore, k: SessionKey) -> SessionStatus {
    Snapshot::read(store).session(k).unwrap().status
}

fn transcript(store: &ClientStore, k: SessionKey) -> Transcript {
    Transcript::build(&store.session_view(k).unwrap())
}

async fn connect(store: &ClientStore, name: &str, fixture: &FixtureServer) -> ServerId {
    let id = store.add_server(name, &fixture.url(), None).await.unwrap();
    wait_until("sign-in needed", || {
        store.connection_status(id) == Some(ConnectionStatus::AuthRequired)
    })
    .await;
    store
        .sign_in(id, &FollowLogin, Duration::from_secs(10))
        .await
        .unwrap();
    wait_until("connected and listed", || {
        store.connection_status(id) == Some(ConnectionStatus::Connected)
            && store.server_sessions(id).len() == 3
    })
    .await;
    id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_servers_one_sidebar_and_a_full_session_flow() {
    let fa = FixtureServer::start("A", 0).await;
    let fb = FixtureServer::start("B", 0).await;
    let store = ClientStore::new(
        Arc::new(MemoryCache::new()),
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    let a = connect(&store, "Server A", &fa).await;
    let b = connect(&store, "Server B", &fb).await;

    // The sidebar tree and the merged views show both servers. The same session IDs on both
    // servers stay apart.
    let snap = Snapshot::read(&store);
    let tree = build_tree(&snap, &HashSet::new(), false);
    assert_eq!(tree.iter().filter(|r| r.depth == 0).count(), 2);
    assert_eq!(tree.iter().filter(|r| r.status.is_some()).count(), 6);
    let recent = merged::recent(&snap, 50);
    assert_eq!(recent.len(), 6);
    assert!(recent.iter().any(|r| r.key == key(a, 10)));
    assert!(recent.iter().any(|r| r.key == key(b, 10)));
    let server_roots: Vec<_> = tree
        .iter()
        .filter(|r| matches!(r.node, NodeId::Server(_)))
        .map(|r| r.label.clone())
        .collect();
    assert_eq!(server_roots, ["Server A", "Server B"]);

    // Open a stored session: user message, then an assistant message with a code block.
    let k = key(a, 10);
    store.open_session(k).await.unwrap();
    wait_until("live", || {
        store
            .session_view(k)
            .is_some_and(|v| v.sync == SyncStatus::Live)
    })
    .await;
    let t = transcript(&store, k);
    assert!(matches!(&t.rows[0], Row::User { text, .. } if text.contains("build fails")));
    assert!(t.blocks.iter().any(|b| b.contains("println!")));
    assert!(t.blocks.iter().any(|b| b.contains("日本語")));

    // A prompt with a tool call and a UI request. The session waits, the Active view lists it,
    // and the dialog decodes.
    store
        .send_prompt(k, "use a tool and ask me", PromptBehavior::Prompt, vec![])
        .await
        .unwrap();
    wait_until("waiting for the UI", || {
        status(&store, k) == SessionStatus::WaitingUi
    })
    .await;
    wait_until("ui request", || {
        dialog::current(&store.ui_requests(k)).is_some()
    })
    .await;
    let d = dialog::current(&store.ui_requests(k)).unwrap();
    assert!(matches!(d.kind, DialogKind::Confirm { .. }));
    assert_eq!(d.title, "Run the build?");
    let active = merged::active(&Snapshot::read(&store));
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].key, k);
    // The tool call finished before the question.
    let t = transcript(&store, k);
    assert!(
        t.tool_rows()
            .any(|r| r.state == ToolState::Done && r.output.contains("Cargo.toml"))
    );

    store
        .answer_ui_request(k, &d.id, dialog::confirmed(true))
        .await
        .unwrap();
    assert!(store.ui_requests(k).is_empty());
    wait_until("idle again", || status(&store, k) == SessionStatus::Idle).await;
    wait_until("final text", || {
        transcript(&store, k)
            .blocks
            .iter()
            .any(|b| b.contains("You said yes"))
    })
    .await;
    let t = transcript(&store, k);
    // No streaming row stays after the turn.
    assert!(
        !t.rows
            .iter()
            .any(|r| matches!(r, Row::Assistant { live: true, .. }))
    );
    assert!(
        fa.prompts()
            .iter()
            .any(|(_, text)| text.contains("use a tool"))
    );
    assert!(fb.prompts().is_empty());

    // Abort a turn that waits for an answer, on the other server (same session number).
    let kb = key(b, 10);
    store.open_session(kb).await.unwrap();
    store
        .send_prompt(kb, "please ask", PromptBehavior::Prompt, vec![])
        .await
        .unwrap();
    wait_until("b waits", || status(&store, kb) == SessionStatus::WaitingUi).await;
    // Server A is not affected.
    assert_eq!(status(&store, k), SessionStatus::Idle);
    store.abort_session(kb).await.unwrap();
    wait_until("b idle", || status(&store, kb) == SessionStatus::Idle).await;
    wait_until("aborted text", || {
        transcript(&store, kb)
            .blocks
            .iter()
            .any(|b| b.contains("(aborted)"))
    })
    .await;
    assert!(store.ui_requests(kb).is_empty());

    // Rename, model and archive.
    store.rename_session(kb, "Renamed").await.unwrap();
    store
        .set_model(kb, "anthropic", "other-model", Some("high".into()))
        .await
        .unwrap();
    let snap = Snapshot::read(&store);
    let s = snap.session(kb).unwrap();
    assert_eq!(s.title.as_deref(), Some("Renamed"));
    assert_eq!(s.model.as_deref(), Some("other-model"));
    store.archive_session(kb, true).await.unwrap();
    let snap = Snapshot::read(&store);
    assert!(
        !build_tree(&snap, &HashSet::new(), false)
            .iter()
            .any(|r| r.node == NodeId::Session(kb))
    );
    assert_eq!(merged::recent(&snap, 50).len(), 5);

    // A new worktree session with a first prompt.
    let projects = store.projects(a);
    let created = store
        .create_session(
            a,
            projects[0].id,
            CreateSessionRequest {
                mode: SessionMode::Worktree,
                base_branch: Some("dev".into()),
                title: Some("From the test".into()),
                model: None,
                prompt: Some("hello".into()),
                thinking: None,
                client_request_id: None,
            },
        )
        .await
        .unwrap();
    let created = created.session;
    let wt = created.worktree.expect("a worktree");
    assert_eq!(wt.base_branch, "dev");
    let nk = SessionKey::new(a, created.id);
    store.open_session(nk).await.unwrap();
    wait_until("new session answer", || {
        store.session_view(nk).is_some_and(|v| {
            Transcript::build(&v)
                .blocks
                .iter()
                .any(|b| b.contains("You said: hello"))
        })
    })
    .await;

    store.shutdown();
}
