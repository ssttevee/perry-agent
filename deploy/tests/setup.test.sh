#!/usr/bin/env bash
# Test of deploy/setup.sh in the three modes, with a fake `docker` and `curl` on the PATH
# (WI-123). No network and no real Docker are used. Run it: bash deploy/tests/setup.test.sh
set -u
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SETUP="$HERE/../setup.sh"
fail=0
pass=0

check() { # description, condition result (0 = ok)
    if [ "$2" -eq 0 ]; then pass=$((pass + 1)); else fail=$((fail + 1)); echo "FAIL: $1" >&2; fi
}
has() { grep -qF -- "$2" "$1" 2> /dev/null; }
lacks() { ! grep -qF -- "$2" "$1" 2> /dev/null; }

SB="$(mktemp -d)"
trap '[ -n "${KEEP:-}" ] || rm -rf "$SB"' EXIT
BIN="$SB/bin"
mkdir -p "$BIN" "$SB/dockerroot"
cat > "$BIN/docker" <<'FAKE'
#!/bin/sh
echo "$*" >> "$SB/docker.log"
case "$1" in
    info) echo "$SB/dockerroot"; exit 0;;
    version) echo 27.5.1; exit 0;;
    compose) echo "${FAKE_COMPOSE_VERSION:-2.32.1}"; exit 0;;
    ps) exit 0;;
    image) exit 0;;
    run)
        case " $* " in
            *" --privileged "*) exit 0;;
            *"pair rsa generate"*)
                # The -v value is <dir>:/out.
                prev=""
                for a in "$@"; do
                    if [ "$prev" = "-v" ]; then dir="${a%%:*}"; fi
                    prev="$a"
                done
                printf -- '-----BEGIN PRIVATE KEY-----\nfake\n-----END PRIVATE KEY-----\n' > "$dir/private.pem"
                echo pub > "$dir/public.pem"
                exit 0;;
            *argon2*) echo 'Digest: $argon2id$fake'; exit 0;;
            *pbkdf2*) echo 'Digest: $pbkdf2-sha512$fake'; exit 0;;
        esac
        exit 0;;
esac
exit 0
FAKE
cat > "$BIN/curl" <<'FAKE'
#!/bin/sh
echo "$*" >> "$SB/curl.log"
[ -z "${CURL_FAILS:-}" ]
FAKE
chmod +x "$BIN/docker" "$BIN/curl"
export SB PATH="$BIN:$PATH"
export PERRY_EXECUTOR_PORT=27443 PERRY_REGISTRY_PORT=27050 PERRY_VERSION=9.9.9 PERRY_MIN_DISK_GB=0 PERRY_CHECK_IMAGE=busybox:test

# Run setup.sh in a new directory. The first argument is the name. The rest are options.
run_setup() {
    name="$1"; shift
    GENDIR="$SB/gen-$name"
    PERRY_GEN_DIR="$GENDIR" bash "$SETUP" --skip-pull "$@" > "$SB/$name.out" 2> "$SB/$name.err"
    echo $? > "$SB/$name.rc"
}
rc() { cat "$SB/$1.rc"; }

# --- Mode external: --auth-url and --external-proxy ---
PERRY_DOMAIN=perry.home.test PERRY_HTTP_BIND_ADDR=192.0.2.10 PERRY_HTTP_PORT=18080 \
    run_setup ext --auth-url https://auth.home.test/ --external-proxy
G="$SB/gen-ext"
check "external: setup.sh succeeds" "$(rc ext)"
check "external: no authelia directory" "$([ ! -e "$G/authelia" ]; echo $?)"
check "external: no tls directory" "$([ ! -e "$G/tls" ]; echo $?)"
check "external: no passwords.txt" "$([ ! -e "$G/passwords.txt" ]; echo $?)"
check "external: no jwks key" "$([ ! -e "$G/jwks-private.pem" ]; echo $?)"
check "external: client secret exists" "$([ -s "$G/oidc-client-secret" ]; echo $?)"
check "external: secrets key exists" "$([ -s "$G/perry-secrets.key" ]; echo $?)"
check "external: client block redirect URI" "$(has "$G/authelia-client.yml" "- 'https://perry.home.test/api/v1/auth/callback'"; echo $?)"
check "external: client block two_factor" "$(has "$G/authelia-client.yml" "authorization_policy: 'two_factor'"; echo $?)"
check "external: client block PKCE S256" "$(has "$G/authelia-client.yml" "pkce_challenge_method: 'S256'"; echo $?)"
check "external: client block claims policy" "$(has "$G/authelia-client.yml" "claims_policy: 'perry'"; echo $?)"
check "external: client block hash" "$(has "$G/authelia-client.yml" 'pbkdf2-sha512$fake'; echo $?)"
check "external: client block has no secret" "$(lacks "$G/authelia-client.yml" "$(cat "$G/oidc-client-secret")"; echo $?)"
check "external: base_url has no port" "$(has "$G/perry-server.toml" 'base_url = "https://perry.home.test"'; echo $?)"
check "external: issuer" "$(has "$G/perry-server.toml" 'issuer = "https://auth.home.test"'; echo $?)"
check "external: no ca_file" "$(lacks "$G/perry-server.toml" ca_file; echo $?)"
check "external: no proxy section" "$(lacks "$G/perry-server.toml" '[proxy]'; echo $?)"
check "external: admin group" "$(has "$G/perry-server.toml" 'admin_group = "perry-admins"'; echo $?)"
check "external: mode" "$(has "$G/compose.env" 'PERRY_MODE=external'; echo $?)"
check "external: public URL" "$(has "$G/compose.env" 'PERRY_PUBLIC_URL=https://perry.home.test'; echo $?)"
check "external: bind address" "$(has "$G/compose.env" 'PERRY_HTTP_BIND_ADDR=192.0.2.10'; echo $?)"
check "external: HTTP port" "$(has "$G/compose.env" 'PERRY_HTTP_PORT=18080'; echo $?)"
check "external: no dev profile" "$(lacks "$G/compose.env" COMPOSE_PROFILES; echo $?)"
check "external: the provider is checked" "$(has "$SB/curl.log" 'https://auth.home.test/.well-known/openid-configuration'; echo $?)"
check "external: the HTTPS port is not checked" "$(lacks "$SB/ext.err" 'HTTPS port'; echo $?)"
check "external: the HTTP port is checked" "$(has "$SB/ext.err" 'the HTTP port 18080 is free'; echo $?)"
check "external: no hash for sample users" "$(lacks "$SB/docker.log" argon2; echo $?)"

# --- Mode external with a private CA, apps domain, --dev and --build ---
printf -- '-----BEGIN CERTIFICATE-----\nfake\n-----END CERTIFICATE-----\n' > "$SB/auth-ca.pem"
PERRY_DOMAIN=perry.home.test PERRY_PUBLIC_PORT=8443 PERRY_APPS_DOMAIN=apps.perry.home.test \
    PERRY_REGISTRY_PORT=15050 \
    run_setup ext2 --auth-url https://auth.home.test --auth-ca "$SB/auth-ca.pem" --external-proxy --dev --build
G="$SB/gen-ext2"
check "external+dev: setup.sh succeeds" "$(rc ext2)"
check "external+dev: CA file copied" "$(has "$G/auth-ca/ca.pem" 'BEGIN CERTIFICATE'; echo $?)"
check "external+dev: ca_file" "$(has "$G/perry-server.toml" 'ca_file = "/etc/perry/auth-ca/ca.pem"'; echo $?)"
check "external+dev: proxy section" "$(has "$G/perry-server.toml" 'base_domain = "apps.perry.home.test"'; echo $?)"
check "external+dev: base_url has the port" "$(has "$G/perry-server.toml" 'base_url = "https://perry.home.test:8443"'; echo $?)"
check "external+dev: provider checked with the CA" "$(has "$SB/curl.log" "--cacert $SB/auth-ca.pem"; echo $?)"
check "external+dev: dev profile" "$(has "$G/compose.env" 'COMPOSE_PROFILES=dev'; echo $?)"
check "external+dev: registry port" "$(has "$G/compose.env" 'PERRY_REGISTRY_PORT=15050'; echo $?)"
check "external+dev: dev server image" "$(has "$G/compose.env" 'PERRY_SERVER_IMAGE=perry-server:dev'; echo $?)"
check "external+dev: dev executor image" "$(has "$G/compose.env" 'PERRY_EXECUTOR_IMAGE=perry-executor:dev'; echo $?)"
check "external+dev: default bind address" "$(has "$G/compose.env" 'PERRY_HTTP_BIND_ADDR=127.0.0.1'; echo $?)"
check "external+dev: default HTTP port" "$(has "$G/compose.env" 'PERRY_HTTP_PORT=8080'; echo $?)"
check "external+dev: warns about the loopback" "$(has "$SB/ext2.err" 'PERRY_HTTP_BIND_ADDR'; echo $?)"

# --- Mode external-auth: external provider, bundled Caddy ---
PERRY_DOMAIN=perry.localhost PERRY_HTTPS_PORT=18443 run_setup exa --auth-url https://auth.home.test
G="$SB/gen-exa"
check "external-auth: setup.sh succeeds" "$(rc exa)"
check "external-auth: mode" "$(has "$G/compose.env" 'PERRY_MODE=external-auth'; echo $?)"
check "external-auth: local CA exists" "$([ -s "$G/tls/ca.crt" ] && [ -s "$G/tls/tls.key" ]; echo $?)"
check "external-auth: no authelia directory" "$([ ! -e "$G/authelia" ]; echo $?)"
check "external-auth: client block" "$(has "$G/authelia-client.yml" "- 'https://perry.localhost:18443/api/v1/auth/callback'"; echo $?)"
check "external-auth: no ca_file" "$(lacks "$G/perry-server.toml" ca_file; echo $?)"
check "external-auth: proxy section" "$(has "$G/perry-server.toml" 'base_domain = "apps.perry.localhost"'; echo $?)"
check "external-auth: the HTTPS port is checked" "$(has "$SB/exa.err" 'the HTTPS port 18443 is free'; echo $?)"
check "external-auth: auth-ca directory exists" "$([ -d "$G/auth-ca" ]; echo $?)"

# --- Mode bundled (the default) ---
PERRY_DOMAIN=perry.localhost PERRY_HTTPS_PORT=18443 run_setup bun
G="$SB/gen-bun"
check "bundled: setup.sh succeeds" "$(rc bun)"
check "bundled: mode" "$(has "$G/compose.env" 'PERRY_MODE=bundled'; echo $?)"
check "bundled: Authelia config" "$([ -s "$G/authelia/configuration.yml" ] && [ -s "$G/authelia/users_database.yml" ]; echo $?)"
check "bundled: passwords" "$([ -s "$G/passwords.txt" ]; echo $?)"
check "bundled: local CA" "$([ -s "$G/tls/ca.crt" ] && [ -s "$G/tls/tls.crt" ]; echo $?)"
check "bundled: no client block file" "$([ ! -e "$G/authelia-client.yml" ]; echo $?)"
check "bundled: ca_file" "$(has "$G/perry-server.toml" 'ca_file = "/etc/perry/ca.crt"'; echo $?)"
check "bundled: issuer with the auth host" "$(has "$G/perry-server.toml" 'issuer = "https://auth.perry.localhost:18443"'; echo $?)"
check "bundled: proxy section" "$(has "$G/perry-server.toml" 'base_domain = "apps.perry.localhost"'; echo $?)"
check "bundled: no HTTP listener settings" "$(lacks "$G/compose.env" PERRY_HTTP_PORT; echo $?)"
check "bundled: no auth-ca directory" "$([ ! -e "$G/auth-ca" ]; echo $?)"

# --- Option errors ---
run_setup e1 --external-proxy
check "error: --external-proxy needs --auth-url" "$([ "$(rc e1)" = 2 ]; echo $?)"
run_setup e2 --auth-ca "$SB/auth-ca.pem"
check "error: --auth-ca needs --auth-url" "$([ "$(rc e2)" = 2 ]; echo $?)"
run_setup e3 --auth-url http://auth.home.test
check "error: --auth-url needs https" "$([ "$(rc e3)" = 2 ]; echo $?)"
run_setup e4 --auth-url https://auth.home.test --auth-ca "$SB/missing.pem"
check "error: the CA file must exist" "$([ "$(rc e4)" = 2 ]; echo $?)"
FAKE_COMPOSE_VERSION=2.19.0 run_setup e5
check "error: old Compose" "$([ "$(rc e5)" = 1 ]; echo $?)"
check "error: old Compose message" "$(has "$SB/e5.err" '2.20.3'; echo $?)"

# --- The provider does not answer: a warning, not a failure ---
CURL_FAILS=1 run_setup w1 --auth-url https://auth.home.test --external-proxy
check "warning: setup.sh still succeeds" "$(rc w1)"
check "warning: it says so" "$(has "$SB/w1.err" 'does not answer'; echo $?)"

echo "setup.test.sh: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
