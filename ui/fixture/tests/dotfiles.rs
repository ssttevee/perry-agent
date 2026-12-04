//! The dotfile routes of the fixture (WI-167). All content is synthetic.

use perry_fixture::{FixtureServer, TOKEN};
use serde_json::{Value, json};

const WS: &str = "0190b000-0000-7000-8000-000000000001";

async fn http(
    server: &FixtureServer,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> (u16, Option<String>, Value) {
    let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
    let mut rb = reqwest::Client::new()
        .request(method, format!("http://{}{path}", server.addr))
        .bearer_auth(TOKEN)
        .json(&body);
    for (k, v) in headers {
        rb = rb.header(*k, *v);
    }
    let response = rb.send().await.unwrap();
    let status = response.status().as_u16();
    let sync = response
        .headers()
        .get("x-perry-sync")
        .map(|v| v.to_str().unwrap().to_owned());
    (status, sync, response.json().await.unwrap_or(Value::Null))
}

#[tokio::test]
async fn rights_follow_the_server_for_reads_too() {
    let server = FixtureServer::start("A", 0).await;
    let global = "/api/v1/config/global/dotfiles";
    let ws = format!("/api/v1/workspaces/{WS}/dotfiles");
    // Not an admin: no instance level.
    assert_eq!(http(&server, "GET", global, &[], Value::Null).await.0, 403);
    assert_eq!(http(&server, "GET", &ws, &[], Value::Null).await.0, 200);
    // An editor cannot read the workspace level.
    server.set_role(Some("editor"));
    assert_eq!(http(&server, "GET", &ws, &[], Value::Null).await.0, 403);
    // An admin who is not a member reads both.
    server.set_admin(true);
    assert_eq!(http(&server, "GET", &ws, &[], Value::Null).await.0, 200);
    assert_eq!(http(&server, "GET", global, &[], Value::Null).await.0, 200);
    let other = "/api/v1/workspaces/0190b000-0000-7000-8000-000000000009/dotfiles";
    assert_eq!(http(&server, "GET", other, &[], Value::Null).await.0, 404);
}

#[tokio::test]
async fn effective_set_shows_sources_overrides_and_unset() {
    let server = FixtureServer::start("A", 0).await;
    server.set_dotfile("global", ".gitconfig", Some("[user]\n"));
    server.set_dotfile("global", ".npmrc", Some("a=1\n"));
    server.set_dotfile("global", ".ssh/config", Some("Host *\n"));
    server.set_dotfile("workspace", ".GITCONFIG", Some("[core]\n"));
    server.set_dotfile("workspace", ".npmrc", None);
    server.set_dotfile("workspace", ".zshrc", Some(""));
    let (status, _, all) = http(
        &server,
        "GET",
        &format!("/api/v1/workspaces/{WS}/dotfiles"),
        &[],
        Value::Null,
    )
    .await;
    assert_eq!(status, 200);
    let eff: Vec<(String, String, String)> = all["effective"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["path"].as_str().unwrap().to_owned(),
                e["content"].as_str().unwrap().to_owned(),
                e["source"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        eff,
        vec![
            (".GITCONFIG".into(), "[core]\n".into(), "workspace".into()),
            (".ssh/config".into(), "Host *\n".into(), "instance".into()),
            (".zshrc".into(), "".into(), "workspace".into()),
        ]
    );
    assert_eq!(all["items"].as_array().unwrap().len(), 3);
    assert_eq!(all["inherited"].as_array().unwrap().len(), 3);
    let unset = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["path"] == ".npmrc")
        .unwrap();
    assert_eq!(unset["unset"], true);
    assert!(unset.get("content").is_none());
}

#[tokio::test]
async fn conditions_codes_and_sync_header() {
    let server = FixtureServer::start("A", 0).await;
    server.set_admin(true);
    let base = format!("/api/v1/workspaces/{WS}/dotfiles");
    let file = format!("{base}/.config/tool/a.yml");
    let (s, sync, made) = http(
        &server,
        "PUT",
        &file,
        &[("if-none-match", "*")],
        json!({"content": "x"}),
    )
    .await;
    assert_eq!((s, sync.as_deref()), (200, Some("ok")));
    let rev = made["revision"].as_u64().unwrap();
    // Create again: 412. Wrong revision: 412. Right revision: ok.
    let again = http(
        &server,
        "PUT",
        &file,
        &[("if-none-match", "*")],
        json!({"content": "y"}),
    )
    .await;
    assert_eq!(again.0, 412);
    let wrong = http(
        &server,
        "PUT",
        &file,
        &[("if-match", &(rev + 5).to_string())],
        json!({"content": "y"}),
    )
    .await;
    assert_eq!(wrong.0, 412);
    server.set_sync_pending(true);
    let ok = http(
        &server,
        "PUT",
        &file,
        &[("if-match", &rev.to_string())],
        json!({"content": "y"}),
    )
    .await;
    assert_eq!((ok.0, ok.1.as_deref()), (200, Some("pending")));
    // Error codes.
    for (path, body, code) in [
        (
            format!("{base}/.config/gh/x"),
            json!({"content": "a"}),
            "reserved_path",
        ),
        (
            format!("{base}/a/..%2Fb"),
            json!({"content": "a"}),
            "invalid_path",
        ),
        (
            format!("{base}/.rc"),
            json!({"content": "a\u{0}b"}),
            "invalid_content",
        ),
        (
            format!("{base}/.rc"),
            json!({"content": "a", "unset": true}),
            "invalid_content",
        ),
        (
            format!("{base}/.config/tool"),
            json!({"content": "a"}),
            "path_conflict",
        ),
    ] {
        let (status, _, body) = http(&server, "PUT", &path, &[], body).await;
        assert_eq!(status, 400, "{path}");
        assert_eq!(body["code"], code, "{path}");
    }
    // An instance entry cannot be unset.
    let (status, _, _) = http(
        &server,
        "PUT",
        "/api/v1/config/global/dotfiles/.rc",
        &[],
        json!({"unset": true}),
    )
    .await;
    assert_eq!(status, 400);
    let (status, sync, _) = http(&server, "DELETE", &file, &[], Value::Null).await;
    assert_eq!((status, sync.as_deref()), (204, Some("pending")));
    assert!(!server.has_dotfile("workspace", ".config/tool/a.yml"));
}

#[tokio::test]
async fn old_server_modes() {
    let server = FixtureServer::start("A", 0).await;
    let ws = format!("/api/v1/workspaces/{WS}/dotfiles");
    server.set_dotfiles_old(Some(false));
    assert_eq!(http(&server, "GET", &ws, &[], Value::Null).await.0, 404);
    server.set_dotfiles_old(Some(true));
    assert_eq!(http(&server, "GET", &ws, &[], Value::Null).await.0, 405);
    server.set_dotfiles_old(None);
    assert_eq!(http(&server, "GET", &ws, &[], Value::Null).await.0, 200);
}
