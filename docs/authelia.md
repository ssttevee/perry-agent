# Sign-in with Authelia

Perry is a confidential OIDC client. Authelia is the identity provider. This page shows the setup for both. It also describes how the sign-in works, so you can find faults.

## 1. Authelia client

Add this client to the Authelia configuration. Change the URLs and the secret.

```yaml
identity_providers:
  oidc:
    # hmac_secret and jwks are not shown. Set them as the Authelia documentation says.
    claims_policies:
      perry:
        # Authelia 4.39 and later: put these claims into the ID token.
        id_token: ['email', 'preferred_username', 'name', 'groups']
    clients:
      - client_id: 'perry'
        client_name: 'Perry'
        # A hash made with: authelia crypto hash generate pbkdf2 --variant sha512
        client_secret: '$pbkdf2-sha512$310000$...'
        public: false
        authorization_policy: 'two_factor'
        claims_policy: 'perry'
        require_pkce: true
        pkce_challenge_method: 'S256'
        redirect_uris:
          - 'https://perry.example.com/api/v1/auth/callback'
        scopes: ['openid', 'profile', 'email', 'groups']
        response_types: ['code']
        grant_types: ['authorization_code']
        token_endpoint_auth_method: 'client_secret_basic'
```

Notes:

- The only redirect URI is the callback of the Perry server: `<base_url>/api/v1/auth/callback`.
- The desktop app is not a client in Authelia. It uses the Perry server (section 4).
- Authelia can put `groups` in the ID token or only in the userinfo answer. Perry reads both. It tries the ID token first.
- Make a group for admins, for example `perry-admins`. Add the users to it in Authelia.

If Authelia already runs and the Perry stack does not include it, `deploy/setup.sh --auth-url <url>` writes this client for you (section 8).

## 2. Perry configuration

```toml
base_url = "https://perry.example.com"

[auth]
mode = "oidc"                       # "dev" turns OIDC off (section 5)
issuer = "https://auth.example.com"
client_id = "perry"
client_secret_file = "/run/secrets/perry_oidc_secret"   # or client_secret = "..."
admin_group = "perry-admins"        # optional
# identity_issuer = "https://old.example"   # user key issuer, when the provider has two names (deploy/lan.sh)
# scopes = ["profile", "email", "groups"]   # "openid" is always sent
# cookie_name = "perry_session"
# cookie_secure = true              # default: true when base_url is https
# allowed_origins = ["http://localhost:5173"]   # other web origins, for development
# login_ttl_secs = 300              # time to finish a sign-in
# code_ttl_secs = 60                # life of the desktop one-time code
# session_ttl_secs = 604800         # web session, 7 days
# desktop_token_ttl_secs = 7776000  # desktop token, 90 days. 0 means no expiry
```

Each key has an environment variable (the manual install uses them, with no config file; see [install-manual.md](install-manual.md)). A variable replaces the value of the file.

| TOML key | Environment variable |
|---|---|
| `base_url` | `PERRY_BASE_URL` |
| `auth.issuer` | `PERRY_AUTH_ISSUER` |
| `auth.identity_issuer` | `PERRY_AUTH_IDENTITY_ISSUER` |
| `auth.client_id` | `PERRY_AUTH_CLIENT_ID` (default `perry` without a config file) |
| `auth.client_secret` | `PERRY_AUTH_CLIENT_SECRET` |
| `auth.client_secret_file` | `PERRY_AUTH_CLIENT_SECRET_FILE` |
| `auth.ca_file` | `PERRY_AUTH_CA_FILE` |
| `auth.scopes` | `PERRY_AUTH_SCOPES` (separated by commas) |
| `auth.admin_group` | `PERRY_AUTH_ADMIN_GROUP` |

The other `[auth]` keys have no variable. Use a config file for them.

Rules:

- The server reads the provider metadata at start. It fails to start if Authelia does not answer.
- Use `client_secret` or `client_secret_file`, not both. Prefer the file.
- `base_url` must be the URL that the browser uses. The server builds the callback URL from it.
- The `Secure` cookie flag follows `base_url`. `cookie_secure = false` is only valid for a loopback host (for example `http://localhost:8080`).
- The admin flag follows `admin_group` at each sign-in. A user that leaves the group loses the flag at the next sign-in.

## 3. Web sign-in

1. The browser opens `GET /api/v1/auth/login?client=web&redirect=/some/path`. `redirect` is optional. It must be a path on the server.
2. The server stores the PKCE verifier, the nonce, the return path and a random binder. It sets the binder in a `perry_login_<id>` cookie (one per login). It redirects to Authelia.
3. Authelia sends the browser to `/api/v1/auth/callback?code=…&state=…`.
4. The server finds the stored login by `state` and removes it. It compares the binder cookie with the stored binder. A login that started in another browser fails.
5. The server exchanges the code (with the PKCE verifier) and checks the ID token: signature, issuer, audience, expiry and nonce.
6. The server creates or updates the user. The key is the pair issuer and subject.
7. The server creates a `web_session` token. It sets the cookie `perry_session` (`HttpOnly`, `SameSite=Lax`, `Path=/`, `Secure` on https). It redirects to the return path.

CSRF rules for requests with the session cookie:

- A request with an `Origin` header must come from `base_url` or `allowed_origins`.
- A request with a method other than GET, HEAD or OPTIONS also needs `Origin`, or a `Referer` from an allowed origin.
- Requests with a bearer token do not use these rules.

## 4. Desktop sign-in

1. The desktop app starts a listener on `127.0.0.1:<port>`.
2. It opens `/api/v1/auth/login?client=desktop&redirect=http://127.0.0.1:<port>/cb&state=<random>` in the system browser.
3. The server accepts only `http://127.0.0.1:<port>/…` and `http://localhost:<port>/…`. The port is required. User info and fragments are not allowed. `state` is required.
4. After the OIDC steps, the server redirects the browser to the loopback URL with `code` (one-time) and the same `state`.
5. The app must check that `state` is the value that it sent.
6. The app calls `POST /api/v1/auth/token` with `{"code": "…", "name": "my-laptop"}`.
7. The server answers `{token, expires_at, user}`. The token starts with `pry_`.
8. The app stores the token in the OS keychain. It sends `Authorization: Bearer <token>`.

The one-time code is valid for 60 seconds and works once. The server keeps only its hash in memory.

## 5. Tokens

- Format: `pry_` and 43 characters of base64url (256 random bits).
- The database stores only the SHA-256 hash. The raw token is shown once.
- `POST /api/v1/auth/logout` deletes the token of the request. Delete the row to revoke a token at any time.
- Expiry is checked at each request. A cookie works only with a `web_session` token. A bearer header works only with a `desktop` or `cli` token.
- `last_used_at` changes at most once every 5 minutes.

## 6. Dev mode

Set `auth.mode = "dev"` for local work. The server does not call Authelia. The header `X-Perry-Dev-User: <name>` selects the user. The server creates the user at the first request. The name can have letters, digits and `. _ - @` (64 characters at most). Never use dev mode on a shared network.

## 7. Limits

- Pending sign-ins and one-time codes are in memory. A server restart cancels them. Run one server instance.
- The server does not limit the rate of sign-ins. Put a reverse proxy in front of it.
- Anyone can start logins. A flood fills the store (10 000 entries) until the entries expire. Limit the rate in the reverse proxy.
- A local process that reads the loopback redirect can redeem the one-time code before the app. The `state` check does not prevent this.

## 8. An existing Authelia

The Perry stack in `deploy/` can use an Authelia that it does not run (`deploy/README.md`, section 1d). Run the setup with `--auth-url`:

```sh
PERRY_DOMAIN=perry.example.com deploy/setup.sh --auth-url https://auth.example.com --external-proxy
```

The script makes the client secret (`.generated/oidc-client-secret`) and its PBKDF2 hash. It writes the client block to `.generated/authelia-client.yml`: the `claims_policies.perry` entry, and the client `perry` with `two_factor`, PKCE `S256`, the redirect URI `<base_url>/api/v1/auth/callback` and the scopes `openid profile email groups`. It makes no Authelia config and no sample users.

What you do:

1. Merge the two blocks into `identity_providers.oidc` of your Authelia configuration.
2. Make the group `perry-admins` and add your admins. Perry sets the admin flag from the group at each sign-in.
3. Restart Authelia. It reads the configuration at start only.
4. Make sure that the host of Perry resolves and reaches the Authelia URL. The server reads the metadata at its start and calls the token endpoint. If Authelia has a certificate from a private CA, run the setup with `--auth-ca <pem>`. The server then trusts that CA and the system CA store (`auth.ca_file`).

Do not put Perry behind the forward-auth of Authelia. Perry does its own sign-in. The executors and the desktop app have no browser session. The paths `/executor/connect`, `POST /api/v1/executors/enroll`, `/api/v1/auth/*` and the bearer API must pass.

The Perry client needs a second factor with `two_factor`. The user needs a registered device, and Authelia needs a notifier for the first setup of it.

