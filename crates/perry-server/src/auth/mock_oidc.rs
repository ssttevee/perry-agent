//! A small in-process OIDC provider for tests. It listens on 127.0.0.1.
//!
//! It serves discovery, JWKS, authorize, token and userinfo. It checks PKCE (S256), the client
//! secret and the redirect URI. It signs ID tokens with RS256 and a fixed test key.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use rsa::RsaPrivateKey;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::signature::{SignatureEncoding, Signer};
use rsa::traits::PublicKeyParts;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const CLIENT_ID: &str = "perry";
pub const CLIENT_SECRET: &str = "s3cret";
const KID: &str = "test-key";

/// Where the mock puts the `groups` claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupsIn {
    IdToken,
    Userinfo,
    Nowhere,
}

/// The user that signs in.
#[derive(Debug, Clone)]
pub struct MockUser {
    pub sub: String,
    pub email: String,
    pub name: String,
    pub groups: Vec<String>,
    pub groups_in: GroupsIn,
}

impl MockUser {
    pub fn new(sub: &str) -> Self {
        Self {
            sub: sub.to_owned(),
            email: format!("{sub}@example.com"),
            name: format!("User {sub}"),
            groups: Vec::new(),
            groups_in: GroupsIn::IdToken,
        }
    }
}

/// Ways to break the ID token.
#[derive(Debug, Default, Clone)]
pub struct Tweaks {
    pub bad_signature: bool,
    pub nonce: Option<String>,
    pub audience: Option<String>,
    pub expired: bool,
}

struct Issued {
    nonce: String,
    challenge: String,
    redirect_uri: String,
    user: MockUser,
}

struct Inner {
    base: String,
    key: RsaPrivateKey,
    user: Mutex<MockUser>,
    tweaks: Mutex<Tweaks>,
    codes: Mutex<HashMap<String, Issued>>,
    access: Mutex<HashMap<String, MockUser>>,
    counter: Mutex<u64>,
}

#[derive(Clone)]
pub struct MockIssuer {
    inner: Arc<Inner>,
}

impl MockIssuer {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let pem = include_str!("test_key.pem");
        let pem = &pem[pem.find("-----BEGIN").unwrap()..];
        let key = RsaPrivateKey::from_pkcs8_pem(pem).unwrap();
        let this = Self {
            inner: Arc::new(Inner {
                base,
                key,
                user: Mutex::new(MockUser::new("alice")),
                tweaks: Mutex::new(Tweaks::default()),
                codes: Mutex::new(HashMap::new()),
                access: Mutex::new(HashMap::new()),
                counter: Mutex::new(0),
            }),
        };
        let app = Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/jwks", get(jwks))
            .route("/authorize", get(authorize))
            .route("/token", post(token))
            .route("/userinfo", get(userinfo))
            .with_state(this.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        this
    }

    pub fn issuer(&self) -> String {
        self.inner.base.clone()
    }

    pub fn set_user(&self, user: MockUser) {
        *self.inner.user.lock().unwrap() = user;
    }

    pub fn set_tweaks(&self, tweaks: Tweaks) {
        *self.inner.tweaks.lock().unwrap() = tweaks;
    }

    fn next_id(&self, prefix: &str) -> String {
        let mut c = self.inner.counter.lock().unwrap();
        *c += 1;
        format!("{prefix}-{}", *c)
    }

    fn sign(&self, claims: &Value, bad: bool) -> String {
        let header = json!({"alg": "RS256", "typ": "JWT", "kid": KID});
        let enc = |v: &Value| URL_SAFE_NO_PAD.encode(serde_json::to_vec(v).unwrap());
        let input = format!("{}.{}", enc(&header), enc(claims));
        let signer = SigningKey::<Sha256>::new(self.inner.key.clone());
        let mut sig = signer.sign(input.as_bytes()).to_vec();
        if bad {
            sig[0] ^= 0xff;
        }
        format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig))
    }
}

async fn discovery(State(m): State<MockIssuer>) -> Json<Value> {
    let b = &m.inner.base;
    Json(json!({
        "issuer": b,
        "authorization_endpoint": format!("{b}/authorize"),
        "token_endpoint": format!("{b}/token"),
        "userinfo_endpoint": format!("{b}/userinfo"),
        "jwks_uri": format!("{b}/jwks"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["RS256"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"],
    }))
}

async fn jwks(State(m): State<MockIssuer>) -> Json<Value> {
    let pubkey = m.inner.key.to_public_key();
    Json(json!({"keys": [{
        "kty": "RSA", "use": "sig", "alg": "RS256", "kid": KID,
        "n": URL_SAFE_NO_PAD.encode(pubkey.n().to_bytes_be()),
        "e": URL_SAFE_NO_PAD.encode(pubkey.e().to_bytes_be()),
    }]}))
}

#[derive(Deserialize)]
struct AuthorizeQuery {
    client_id: String,
    redirect_uri: String,
    state: String,
    nonce: String,
    code_challenge: String,
    code_challenge_method: String,
    response_type: String,
}

/// The browser step. The mock signs the user in at once.
async fn authorize(State(m): State<MockIssuer>, Query(q): Query<AuthorizeQuery>) -> Response {
    if q.client_id != CLIENT_ID || q.response_type != "code" || q.code_challenge_method != "S256" {
        return (StatusCode::BAD_REQUEST, "bad authorize request").into_response();
    }
    let code = m.next_id("code");
    let user = m.inner.user.lock().unwrap().clone();
    m.inner.codes.lock().unwrap().insert(
        code.clone(),
        Issued {
            nonce: q.nonce,
            challenge: q.code_challenge,
            redirect_uri: q.redirect_uri.clone(),
            user,
        },
    );
    let mut url = url::Url::parse(&q.redirect_uri).unwrap();
    url.query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("state", &q.state);
    Redirect::to(url.as_str()).into_response()
}

#[derive(Deserialize)]
struct TokenForm {
    grant_type: String,
    code: String,
    redirect_uri: String,
    code_verifier: String,
    client_id: Option<String>,
    client_secret: Option<String>,
}

fn invalid_grant(why: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error": "invalid_grant", "error_description": why})),
    )
        .into_response()
}

async fn token(
    State(m): State<MockIssuer>,
    headers: HeaderMap,
    Form(f): Form<TokenForm>,
) -> Response {
    let (id, secret) = match headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
    {
        Some(b64) => {
            let raw =
                String::from_utf8(STANDARD.decode(b64).unwrap_or_default()).unwrap_or_default();
            let (i, s) = raw.split_once(':').unwrap_or_default();
            (i.to_owned(), s.to_owned())
        }
        None => (
            f.client_id.clone().unwrap_or_default(),
            f.client_secret.clone().unwrap_or_default(),
        ),
    };
    if id != CLIENT_ID || secret != CLIENT_SECRET {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid_client"})),
        )
            .into_response();
    }
    if f.grant_type != "authorization_code" {
        return invalid_grant("grant_type");
    }
    // A code works once.
    let Some(issued) = m.inner.codes.lock().unwrap().remove(&f.code) else {
        return invalid_grant("unknown code");
    };
    if issued.redirect_uri != f.redirect_uri {
        return invalid_grant("redirect_uri");
    }
    if URL_SAFE_NO_PAD.encode(Sha256::digest(f.code_verifier.as_bytes())) != issued.challenge {
        return invalid_grant("pkce");
    }
    let tweaks = m.inner.tweaks.lock().unwrap().clone();
    let now = chrono::Utc::now().timestamp();
    let user = &issued.user;
    let mut claims = json!({
        "iss": m.inner.base,
        "sub": user.sub,
        "aud": tweaks.audience.clone().unwrap_or_else(|| CLIENT_ID.to_owned()),
        "iat": now,
        "exp": if tweaks.expired { now - 3600 } else { now + 300 },
        "nonce": tweaks.nonce.clone().unwrap_or(issued.nonce),
        "email": user.email,
        "name": user.name,
    });
    if user.groups_in == GroupsIn::IdToken {
        claims["groups"] = json!(user.groups);
    }
    let id_token = m.sign(&claims, tweaks.bad_signature);
    let access = m.next_id("at");
    m.inner
        .access
        .lock()
        .unwrap()
        .insert(access.clone(), issued.user);
    Json(json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": 300,
        "id_token": id_token,
    }))
    .into_response()
}

async fn userinfo(State(m): State<MockIssuer>, headers: HeaderMap) -> Response {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    let Some(user) = m.inner.access.lock().unwrap().get(token).cloned() else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let mut body = json!({"sub": user.sub, "email": user.email, "name": user.name});
    if user.groups_in == GroupsIn::Userinfo {
        body["groups"] = json!(user.groups);
    }
    Json(body).into_response()
}
