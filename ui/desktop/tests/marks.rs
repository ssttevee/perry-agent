//! The fixture server and the store with session marks (WI-030): the load, the command, the
//! `session_marks` event and the `activity_rev` counter.

use perry_client_core::auth::BrowserOpener;
use perry_client_core::{
    ClientStore, ConnectionStatus, MailboxGroup, MemoryCache, MemoryCredentials, Options,
    SessionKey, mailbox_state,
};
use perry_fixture::FixtureServer;
use perry_protocol::PromptBehavior;
use perry_protocol::rest::PutSessionMarks;
use std::sync::Arc;
use std::time::Duration;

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn marks_follow_the_activity_of_a_fixture_session() {
    let fixture = FixtureServer::start("A", 0).await;
    let store = ClientStore::new(
        Arc::new(MemoryCache::new()),
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    let server = store.add_server("A", &fixture.url(), None).await.unwrap();
    wait_until("sign-in needed", || {
        store.connection_status(server) == Some(ConnectionStatus::AuthRequired)
    })
    .await;
    store
        .sign_in(server, &FollowLogin, Duration::from_secs(10))
        .await
        .unwrap();
    wait_until("listed", || store.server_sessions(server).len() == 3).await;
    let key = SessionKey::new(server, FixtureServer::session_id(10).parse().unwrap());
    let rev = |store: &ClientStore| {
        store
            .server_sessions(server)
            .into_iter()
            .find(|s| s.id == key.id)
            .unwrap()
            .activity_rev
    };
    assert_eq!(rev(&store), 0);
    assert!(store.marks_of(key).is_none());

    // Settle and see. The event and the command answer both reach the store.
    let marks = store
        .put_session_marks(
            key,
            PutSessionMarks {
                settled: Some(true),
                seen: Some(true),
            },
        )
        .await
        .unwrap();
    assert_eq!(marks.settled_rev, Some(0));
    assert_eq!(marks.seen_rev, Some(0));
    assert_eq!(store.marks_of(key), Some(marks));

    // A prompt is activity: the settle no longer holds. The run end adds one more.
    store
        .send_prompt(key, "hello", PromptBehavior::Prompt, vec![])
        .await
        .unwrap();
    wait_until("prompt and run end", || rev(&store) >= 2).await;
    wait_until("idle", || {
        store
            .server_sessions(server)
            .iter()
            .any(|s| s.id == key.id && s.status == perry_protocol::SessionStatus::Idle)
    })
    .await;
    let session = store
        .server_sessions(server)
        .into_iter()
        .find(|s| s.id == key.id)
        .unwrap();
    assert!(session.last_prompt_at.is_some());
    assert!(session.last_run_ended_at.is_some());
    let marks = store.marks_of(key).unwrap();
    let far_later = 1_900_000_000_000;
    let state = mailbox_state(&session, Some(&marks), far_later);
    assert_eq!(state.group, MailboxGroup::Settled); // quiet for 7 days by then
    assert!(state.auto_settled);
    let soon =
        perry_client_core::mailbox::parse_time_ms(session.last_run_ended_at.as_ref().unwrap())
            .unwrap()
            + 60_000;
    let state = mailbox_state(&session, Some(&marks), soon);
    assert_eq!(state.group, MailboxGroup::Active);
    assert!(state.done_unread);
}
