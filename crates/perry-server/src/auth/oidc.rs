//! The OIDC client: discovery, the authorization URL and the code exchange.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointMaybeSet, EndpointNotSet,
    EndpointSet, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, RequestTokenError, Scope, TokenResponse,
};
use std::path::Path;

use url::Url;

use super::config::AuthConfig;
use super::error::AuthError;
use crate::db::OidcLogin;

type Client = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

/// The values of a started authorization request.
pub(crate) struct AuthorizeStart {
    pub url: Url,
    pub state: CsrfToken,
    pub nonce: Nonce,
    pub verifier: PkceCodeVerifier,
}

/// Build the HTTP client for the OIDC provider.
///
/// It trusts the system roots. If `ca_file` is set, it also trusts each certificate of that
/// PEM bundle. No other client of the server uses these certificates. A file that cannot be
/// read, or that has no valid certificate, is an error, so a wrong path stops the start.
pub(crate) fn build_http_client(ca_file: Option<&Path>) -> Result<reqwest::Client, AuthError> {
    // The OIDC specification says to not follow redirects from the provider endpoints.
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15));
    if let Some(path) = ca_file {
        let pem = std::fs::read(path)
            .map_err(|e| AuthError::Config(format!("ca_file {}: {e}", path.display())))?;
        let certs = reqwest::Certificate::from_pem_bundle(&pem)
            .map_err(|e| AuthError::Config(format!("ca_file {}: {e}", path.display())))?;
        if certs.is_empty() {
            return Err(AuthError::Config(format!(
                "ca_file {} has no certificate",
                path.display()
            )));
        }
        for cert in certs {
            builder = builder.add_root_certificate(cert);
        }
    }
    builder
        .build()
        .map_err(|e| AuthError::Discovery(e.to_string()))
}

pub(crate) struct OidcClient {
    client: Client,
    http: reqwest::Client,
    userinfo_endpoint: Option<Url>,
    scopes: Vec<String>,
    admin_group: Option<String>,
    identity_issuer: Option<String>,
}

impl OidcClient {
    /// Read the provider metadata from the issuer URL and build the client.
    pub(crate) async fn discover(
        cfg: &AuthConfig,
        redirect_url: &str,
        secret: String,
    ) -> Result<Self, AuthError> {
        let issuer = cfg.issuer.clone().expect("checked by the caller");
        let client_id = cfg.client_id.clone().expect("checked by the caller");
        let http = build_http_client(cfg.ca_file.as_deref())?;
        let issuer =
            IssuerUrl::new(issuer).map_err(|e| AuthError::Config(format!("issuer: {e}")))?;
        let metadata = CoreProviderMetadata::discover_async(issuer, &http)
            .await
            .map_err(|e| AuthError::Discovery(e.to_string()))?;
        let userinfo_endpoint = metadata
            .userinfo_endpoint()
            .and_then(|u| Url::parse(u.as_str()).ok());
        let client = CoreClient::from_provider_metadata(
            metadata,
            ClientId::new(client_id),
            Some(ClientSecret::new(secret)),
        )
        .set_redirect_uri(
            RedirectUrl::new(redirect_url.to_owned())
                .map_err(|e| AuthError::Config(format!("base_url: {e}")))?,
        );
        Ok(Self {
            client,
            http,
            userinfo_endpoint,
            scopes: cfg.scopes.clone(),
            admin_group: cfg.admin_group.clone(),
            identity_issuer: cfg.identity_issuer.clone(),
        })
    }

    /// Build the authorization URL with PKCE (S256), a state and a nonce.
    pub(crate) fn start(&self) -> AuthorizeStart {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut req = self.client.authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        );
        for scope in &self.scopes {
            req = req.add_scope(Scope::new(scope.clone()));
        }
        let (url, state, nonce) = req.set_pkce_challenge(challenge).url();
        AuthorizeStart {
            url,
            state,
            nonce,
            verifier,
        }
    }

    /// Exchange the code, verify the ID token and build the login data.
    pub(crate) async fn complete(
        &self,
        code: String,
        verifier: PkceCodeVerifier,
        nonce: &Nonce,
    ) -> Result<OidcLogin, AuthError> {
        let token = self
            .client
            .exchange_code(AuthorizationCode::new(code))
            .map_err(|e| AuthError::Internal(format!("token endpoint: {e}")))?
            .set_pkce_verifier(verifier)
            .request_async(&self.http)
            .await
            .map_err(|e| {
                // Do not log the error text. The provider can put secrets in it.
                let kind = match e {
                    RequestTokenError::ServerResponse(_) => "provider rejected the code",
                    RequestTokenError::Request(_) => "request failed",
                    RequestTokenError::Parse(..) => "answer not valid",
                    RequestTokenError::Other(_) => "other",
                };
                tracing::warn!(kind, "OIDC code exchange failed");
                AuthError::Unauthorized("the sign-in could not be completed")
            })?;
        let id_token = token
            .id_token()
            .ok_or(AuthError::Unauthorized("the provider sent no ID token"))?;
        let claims = id_token
            .claims(&self.client.id_token_verifier(), nonce)
            .map_err(|e| {
                tracing::warn!(error = %e, "ID token verification failed");
                AuthError::Unauthorized("the ID token is not valid")
            })?;

        let sub = claims.subject().as_str().to_owned();
        let email = claims.email().map(|e| e.as_str().to_owned());
        let display_name = claims
            .name()
            .and_then(|n| n.get(None))
            .map(|n| n.as_str().to_owned())
            .or_else(|| claims.preferred_username().map(|n| n.as_str().to_owned()));
        // The verifier has checked the issuer of the token against the discovered issuer.
        // `identity_issuer` only changes the value in the user key.
        let issuer = self
            .identity_issuer
            .clone()
            .unwrap_or_else(|| claims.issuer().as_str().to_owned());

        let is_admin = match &self.admin_group {
            None => false,
            Some(group) => {
                // The signature of the ID token is verified, so its payload can be read.
                let jwt = serde_json::to_value(id_token)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                let mut groups = groups_from_jwt(&jwt);
                if groups.is_none() {
                    groups = self
                        .groups_from_userinfo(token.access_token().secret(), &sub)
                        .await;
                }
                groups.is_some_and(|g| g.iter().any(|x| x == group))
            }
        };

        Ok(OidcLogin {
            issuer,
            sub,
            email,
            display_name,
            is_admin,
        })
    }

    /// Read the `groups` claim from the userinfo endpoint. The `sub` must match.
    async fn groups_from_userinfo(&self, access_token: &str, sub: &str) -> Option<Vec<String>> {
        let url = self.userinfo_endpoint.clone()?;
        let body: serde_json::Value = self
            .http
            .get(url)
            .bearer_auth(access_token)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json()
            .await
            .ok()?;
        if body.get("sub")?.as_str()? != sub {
            return None;
        }
        groups_from_value(&body)
    }
}

fn groups_from_jwt(jwt: &str) -> Option<Vec<String>> {
    let payload = jwt.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    groups_from_value(&value)
}

fn groups_from_value(value: &serde_json::Value) -> Option<Vec<String>> {
    let list = value.get("groups")?.as_array()?;
    Some(
        list.iter()
            .filter_map(|g| g.as_str().map(str::to_owned))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::rustls::pki_types::PrivateKeyDer;
    use tokio_rustls::rustls::{ServerConfig, crypto::ring};

    use super::*;

    /// A test CA: the certificate PEM, and a way to sign a leaf for `localhost`.
    struct TestCa {
        cert: rcgen::Certificate,
        key: KeyPair,
    }

    impl TestCa {
        fn new(name: &str) -> Self {
            let mut params = CertificateParams::new(Vec::new()).unwrap();
            params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            params
                .distinguished_name
                .push(rcgen::DnType::CommonName, name);
            let key = KeyPair::generate().unwrap();
            let cert = params.self_signed(&key).unwrap();
            Self { cert, key }
        }

        fn pem(&self) -> String {
            self.cert.pem()
        }

        /// Start a TLS server on 127.0.0.1 with a leaf certificate of this CA. It answers
        /// each connection with a short HTTP response. Returns the port.
        async fn serve(&self) -> u16 {
            let leaf_key = KeyPair::generate().unwrap();
            let leaf = CertificateParams::new(vec!["localhost".to_owned()])
                .unwrap()
                .signed_by(&leaf_key, &self.cert, &self.key)
                .unwrap();
            let key = PrivateKeyDer::try_from(leaf_key.serialize_der()).unwrap();
            let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![leaf.der().clone()], key)
                .unwrap();
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                loop {
                    let Ok((tcp, _)) = listener.accept().await else {
                        return;
                    };
                    let acceptor = acceptor.clone();
                    tokio::spawn(async move {
                        let Ok(mut tls) = acceptor.accept(tcp).await else {
                            return;
                        };
                        let mut buf = [0u8; 1024];
                        let _ = tls.read(&mut buf).await;
                        let _ = tls
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                            )
                            .await;
                        let _ = tls.shutdown().await;
                    });
                }
            });
            port
        }
    }

    fn write(dir: &tempfile::TempDir, name: &str, text: &str) -> std::path::PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    async fn get(client: &reqwest::Client, port: u16) -> Result<String, reqwest::Error> {
        client
            .get(format!("https://localhost:{port}/"))
            .send()
            .await?
            .text()
            .await
    }

    #[tokio::test]
    async fn ca_file_is_trusted() {
        let ca = TestCa::new("Perry test CA");
        let port = ca.serve().await;
        let dir = tempfile::tempdir().unwrap();
        let file = write(&dir, "ca.pem", &ca.pem());
        let client = build_http_client(Some(&file)).unwrap();
        assert_eq!(get(&client, port).await.unwrap(), "ok");
    }

    #[tokio::test]
    async fn bundle_with_many_certificates_is_trusted() {
        let other = TestCa::new("Other CA");
        let ca = TestCa::new("Perry test CA");
        let port = ca.serve().await;
        let dir = tempfile::tempdir().unwrap();
        let file = write(&dir, "ca.pem", &format!("{}\n{}", other.pem(), ca.pem()));
        let client = build_http_client(Some(&file)).unwrap();
        assert_eq!(get(&client, port).await.unwrap(), "ok");
    }

    #[tokio::test]
    async fn without_the_file_the_private_ca_is_not_trusted() {
        let ca = TestCa::new("Perry test CA");
        let port = ca.serve().await;
        let client = build_http_client(None).unwrap();
        assert!(get(&client, port).await.is_err());
    }

    #[tokio::test]
    async fn another_ca_in_the_file_does_not_help() {
        let ca = TestCa::new("Perry test CA");
        let other = TestCa::new("Other CA");
        let port = ca.serve().await;
        let dir = tempfile::tempdir().unwrap();
        let file = write(&dir, "ca.pem", &other.pem());
        let client = build_http_client(Some(&file)).unwrap();
        assert!(get(&client, port).await.is_err());
    }

    #[tokio::test]
    async fn the_ca_does_not_reach_other_clients() {
        let ca = TestCa::new("Perry test CA");
        let port = ca.serve().await;
        let dir = tempfile::tempdir().unwrap();
        let file = write(&dir, "ca.pem", &ca.pem());
        let _oidc = build_http_client(Some(&file)).unwrap();
        // A client that the server builds for another purpose does not trust the file.
        let plain = reqwest::Client::new();
        assert!(get(&plain, port).await.is_err());
    }

    #[test]
    fn bad_ca_files_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.pem");
        let empty = write(&dir, "empty.pem", "");
        let text = write(&dir, "text.pem", "not a certificate\n");
        let broken = write(
            &dir,
            "broken.pem",
            "-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n",
        );
        for path in [missing, empty, text, broken] {
            let err = build_http_client(Some(&path)).unwrap_err();
            assert!(matches!(err, AuthError::Config(_)), "{}", path.display());
        }
    }

    #[test]
    fn ca_file_is_read_from_the_config() {
        let cfg: AuthConfig = toml::from_str("ca_file = \"/etc/perry/ca.crt\"").unwrap();
        assert_eq!(cfg.ca_file.as_deref(), Some(Path::new("/etc/perry/ca.crt")));
        assert!(AuthConfig::default().ca_file.is_none());
    }
}
