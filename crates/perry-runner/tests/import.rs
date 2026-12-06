//! Tests of the import of a session file (WI-129): the daemon runs in-process, the client
//! sends the requests over the WebSocket.
#![cfg(feature = "client")]

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use perry_protocol::runner::{ImportFile, ImportOp};
use perry_runner::client::{ClientConfig, ClientError, RunnerClient};
use perry_runner::{Daemon, DaemonConfig};
use tempfile::TempDir;

const TOKEN: &str = "test-token-123";
const ID: &str = "0190f4c0-7a6b-7c3d-8e2f-123456789abc";

struct Fixture {
    dir: TempDir,
    daemon: Daemon,
    client: RunnerClient,
}

impl Fixture {
    async fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mut config = DaemonConfig::new(TOKEN, &ws);
        config.ssh_root = dir.path().join("ssh");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let daemon = Daemon::new(config);
        let d = daemon.clone();
        tokio::spawn(async move {
            let _ = d.serve(listener).await;
        });
        let mut c = ClientConfig::new(format!("ws://{addr}"), TOKEN);
        c.connect_timeout = Duration::from_secs(5);
        let (client, _events) = RunnerClient::connect(c).await.unwrap();
        Self {
            dir,
            daemon,
            client,
        }
    }

    fn ws(&self) -> PathBuf {
        self.dir.path().join("ws")
    }

    async fn put(
        &self,
        file: ImportFile,
        offset: u64,
        data: &[u8],
        last: bool,
    ) -> Result<(), ClientError> {
        self.client
            .import_session(ImportOp::Put {
                import_id: ID.to_owned(),
                file,
                offset,
                data: base64::engine::general_purpose::STANDARD.encode(data),
                last,
                max_session_bytes: None,
            })
            .await
            .map(|answer| assert!(answer.is_none()))
    }

    async fn finish(self) {
        self.client.shutdown().await;
        self.daemon.shutdown().await;
    }
}

fn code(err: ClientError) -> String {
    match err {
        ClientError::Remote { code, .. } => code,
        other => panic!("expected a runner error, got {other}"),
    }
}

#[tokio::test]
async fn an_import_installs_the_file_for_the_new_cwd_and_an_abort_removes_it() {
    let fx = Fixture::new().await;
    let text = concat!(
        r#"{"type":"session","version":3,"id":"sess-1","timestamp":"2026-11-01T10:00:00.000Z","cwd":"/old","parentSession":"/old/p.jsonl"}"#,
        "\n",
        r#"{"type":"session_info","id":"00000001","parentId":null,"timestamp":"2026-11-01T10:00:00.000Z","name":"T"}"#,
        "\n"
    );
    let bytes = text.as_bytes();
    fx.put(ImportFile::Session, 0, &bytes[..40], false)
        .await
        .unwrap();
    fx.put(ImportFile::Session, 40, &bytes[40..], true)
        .await
        .unwrap();
    fx.put(
        ImportFile::Attachment {
            name: "a.txt".into(),
        },
        0,
        b"hi",
        true,
    )
    .await
    .unwrap();
    let (id, file) = fx
        .client
        .import_session(ImportOp::Commit {
            import_id: ID.to_owned(),
            cwd: "/ws/worktrees/app/w1".to_owned(),
            parent_session_file: None,
        })
        .await
        .unwrap()
        .expect("the commit answers with the file");
    assert_eq!(id, "sess-1");
    assert!(file.ends_with("_sess-1.jsonl"), "{file}");
    assert!(file.starts_with(&fx.ws().join("sessions").display().to_string()));
    let installed = std::fs::read_to_string(&file).unwrap();
    let header: serde_json::Value =
        serde_json::from_str(installed.lines().next().unwrap()).unwrap();
    assert_eq!(header["cwd"], "/ws/worktrees/app/w1");
    assert!(header.get("parentSession").is_none());
    assert_eq!(installed.lines().count(), 2);
    assert_eq!(
        std::fs::read(fx.ws().join(".perry/attachments").join(ID).join("a.txt")).unwrap(),
        b"hi"
    );
    // The same import id cannot be committed again: nothing was staged.
    let err = fx
        .client
        .import_session(ImportOp::Commit {
            import_id: ID.to_owned(),
            cwd: "/x".to_owned(),
            parent_session_file: None,
        })
        .await
        .unwrap_err();
    assert_eq!(code(err), "not_found");
    fx.client
        .import_session(ImportOp::Abort {
            import_id: ID.to_owned(),
            pi_session_file: Some(file.clone()),
        })
        .await
        .unwrap();
    assert!(!PathBuf::from(&file).exists());
    assert!(!fx.ws().join(".perry/attachments").join(ID).exists());
    fx.finish().await;
}

#[tokio::test]
async fn bad_requests_get_a_code_and_write_nothing_outside_the_workspace() {
    let fx = Fixture::new().await;
    let err = fx
        .client
        .import_session(ImportOp::Put {
            import_id: "../../etc".to_owned(),
            file: ImportFile::Session,
            offset: 0,
            data: String::new(),
            last: true,
            max_session_bytes: None,
        })
        .await
        .unwrap_err();
    assert_eq!(code(err), "invalid_id");
    let err = fx
        .put(
            ImportFile::Attachment {
                name: "../x".into(),
            },
            0,
            b"x",
            true,
        )
        .await
        .unwrap_err();
    assert_eq!(code(err), "invalid_name");
    let err = fx
        .put(ImportFile::Session, 5, b"x", true)
        .await
        .unwrap_err();
    assert_eq!(code(err), "bad_offset");
    let err = fx
        .client
        .import_session(ImportOp::Abort {
            import_id: ID.to_owned(),
            pi_session_file: Some("/etc/passwd".to_owned()),
        })
        .await
        .unwrap_err();
    assert_eq!(code(err), "invalid_input");
    fx.finish().await;
}
