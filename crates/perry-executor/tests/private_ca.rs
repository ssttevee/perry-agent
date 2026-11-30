//! An enroll against a TLS server with an unknown CA gives the cause and a hint.

use std::sync::Arc;

use perry_executor::config;
use perry_executor::enroll::{EnrollOptions, enroll};
use perry_executor::tls::TlsOptions;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;

/// Start a TLS server with a fresh self-signed certificate that no client trusts.
async fn start_untrusted_server() -> u16 {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                // The client stops the handshake, because it does not trust the certificate.
                if let Ok(mut tls) = acceptor.accept(tcp).await {
                    let mut buf = [0u8; 64];
                    let _ = tls.read(&mut buf).await;
                }
            });
        }
    });
    port
}

#[tokio::test]
async fn enroll_with_an_unknown_ca_shows_the_cause_and_the_hint() {
    let port = start_untrusted_server().await;
    let dir = tempfile::tempdir().unwrap();
    let opts = EnrollOptions {
        url: format!("https://localhost:{port}"),
        token: "token".into(),
        name: None,
        root: Some(dir.path().join("root")),
        tls: TlsOptions::default(),
        shell: None,
    };
    let error = enroll(dir.path(), &opts).await.unwrap_err().to_string();
    assert!(error.contains("cannot reach the server"), "{error}");
    assert!(error.contains("UnknownIssuer"), "{error}");
    assert!(
        error.contains(
            "the server uses a CA that this machine does not trust; pass --ca-cert <file>"
        ),
        "{error}"
    );
    // The failed enroll leaves no key behind.
    assert!(!config::key_path(dir.path()).exists());
}
