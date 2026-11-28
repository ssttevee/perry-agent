//! The OIDC client: discovery, the authorization URL and the code exchange.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointMaybeSet, EndpointNotSet,
    EndpointSet, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, RequestTokenError, Scope, TokenResponse,
};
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

pub(crate) struct OidcClient {
    client: Client,
    http: reqwest::Client,
    userinfo_endpoint: Option<Url>,
    scopes: Vec<String>,
    admin_group: Option<String>,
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
        // The OIDC specification says to not follow redirects from the provider endpoints.
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .map_err(|e| AuthError::Discovery(e.to_string()))?;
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
        let issuer = claims.issuer().as_str().to_owned();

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
