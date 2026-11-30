//! Tests of the shared panel tabs in the store (WI-097).

mod common;

use common::*;
use futures::StreamExt;
use perry_client_core::{Change, PanelTabsPut, SessionKey};
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::{PanelTab, PanelTabs};
use std::time::Duration;

fn file(p: &str) -> PanelTab {
    PanelTab::File(p.to_owned())
}

fn list(tabs: Vec<PanelTab>, rev: u64) -> PanelTabs {
    PanelTabs { tabs, rev }
}

async fn setup() -> (Fake, perry_client_core::ClientStore, SessionKey) {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("sessions", || !store.server_sessions(server).is_empty()).await;
    (fake, store, SessionKey::new(server, sid(10)))
}

#[tokio::test]
async fn load_put_and_events_keep_the_newest_list() {
    let (fake, store, key) = setup().await;
    assert_eq!(store.panel_tabs(key), None);
    fake.set_panel_tabs(&id(10), list(vec![PanelTab::Files], 4));
    assert_eq!(
        store.load_panel_tabs(key).await.unwrap(),
        list(vec![PanelTab::Files], 4)
    );

    // A write with the known revision is stored.
    let tabs = vec![PanelTab::Files, file("a.rs")];
    let done = store.put_panel_tabs(key, tabs.clone(), 4).await.unwrap();
    assert_eq!(done, PanelTabsPut::Saved(list(tabs.clone(), 5)));
    assert_eq!(store.panel_tabs(key), Some(list(tabs.clone(), 5)));

    // A write with an old revision gets the stored list, and the store keeps it.
    fake.set_panel_tabs(&id(10), list(vec![file("b.rs")], 9));
    let done = store.put_panel_tabs(key, tabs, 5).await.unwrap();
    assert_eq!(done, PanelTabsPut::Conflict(list(vec![file("b.rs")], 9)));
    assert_eq!(store.panel_tabs(key), Some(list(vec![file("b.rs")], 9)));
    assert_eq!(fake.panel_tab_puts().len(), 1);

    // An event with a newer revision replaces the list. An older one is dropped.
    let mut changes = store.subscribe();
    fake.send(ServerMsg::PanelTabs {
        session_id: sid(10),
        tabs: vec![PanelTab::Files],
        rev: 10,
    });
    wait_until("event", || {
        store.panel_tabs(key).is_some_and(|l| l.rev == 10)
    })
    .await;
    fake.send(ServerMsg::PanelTabs {
        session_id: sid(10),
        tabs: vec![],
        rev: 8,
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(store.panel_tabs(key), Some(list(vec![PanelTab::Files], 10)));
    let mut saw = false;
    while let Ok(Some(c)) = tokio::time::timeout(Duration::from_millis(200), changes.next()).await {
        saw |= c == Change::PanelTabs(key);
    }
    assert!(saw);
}

#[tokio::test]
async fn a_new_connection_loads_the_known_lists_again() {
    let (fake, store, key) = setup().await;
    fake.set_panel_tabs(&id(10), list(vec![PanelTab::Files], 1));
    store.load_panel_tabs(key).await.unwrap();
    // The server changes the list while the client is away.
    fake.set_panel_tabs(&id(10), list(vec![PanelTab::Files, file("x")], 2));
    fake.kick();
    wait_until("reload", || {
        store.panel_tabs(key).is_some_and(|l| l.rev == 2)
    })
    .await;
}
