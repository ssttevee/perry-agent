#!/usr/bin/env bash
# Make the keys, the certificates and the config files of the Perry stack.
#
#   deploy/setup.sh            make files in deploy/.generated (skips if they exist)
#   deploy/setup.sh --force    make all files again (new keys, new passwords)
#
# Settings (environment variables):
#   PERRY_DOMAIN        main host name.            Default: perry.localhost
#   PERRY_HTTPS_PORT    HTTPS port of the proxy.   Default: 8443
#   PERRY_GEN_DIR       output directory.          Default: deploy/.generated
#   PERRY_NETWORK       Docker network of Perry and the runners. Default: perry-net
#   PERRY_PROJECT       compose project name.      Default: perry
#   PERRY_RUNNER_IMAGE  runner image.              Default: perry-runner:dev
#   PERRY_SERVER_IMAGE  server image.              Default: perry-server:dev
#   AUTHELIA_IMAGE      Authelia image.
#
# The script uses Docker (the Authelia image) to make the hashes and the signing key.
# It uses openssl for the local CA. It installs nothing. It never prints a secret.
# The generated files are for tests and first trials. They are not committed.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
GEN="${PERRY_GEN_DIR:-$HERE/.generated}"
DOMAIN="${PERRY_DOMAIN:-perry.localhost}"
PORT="${PERRY_HTTPS_PORT:-8443}"
NETWORK="${PERRY_NETWORK:-perry-net}"
PROJECT="${PERRY_PROJECT:-perry}"
RUNNER_IMAGE="${PERRY_RUNNER_IMAGE:-perry-runner:dev}"
SERVER_IMAGE="${PERRY_SERVER_IMAGE:-perry-server:dev}"
AUTHELIA_IMAGE="${AUTHELIA_IMAGE:-authelia/authelia:4.39.28}"
CADDY_IMAGE="${CADDY_IMAGE:-caddy:2.11}"
force=0
[ "${1:-}" = "--force" ] && force=1

MAIN_HOST="$DOMAIN"
AUTH_HOST="auth.$DOMAIN"
APPS_DOMAIN="apps.$DOMAIN"
if [ "$PORT" = "443" ]; then suffix=""; else suffix=":$PORT"; fi
PERRY_URL="https://$MAIN_HOST$suffix"
AUTH_URL="https://$AUTH_HOST$suffix"

log() { echo "setup: $*" >&2; }

if [ -e "${GEN}/compose.env" ] && [ "$force" -ne 1 ]; then
    log "$GEN exists. Use --force to make new files."
    exit 0
fi

command -v openssl >/dev/null || { echo "openssl is needed" >&2; exit 1; }
command -v docker >/dev/null || { echo "docker is needed" >&2; exit 1; }

# Safety checks for the output directory.
# 1. Keep secrets out of the Docker build context: refuse a directory in the repository
#    unless git and Docker ignore it (the default and the e2e scratch directories).
ROOT="$(cd "$HERE/.." && pwd)"
mkdir -p "$(dirname "$GEN")"
GEN="$(cd "$(dirname "$GEN")" && pwd)/$(basename "$GEN")"
case "$GEN/" in
    "$HERE/.generated/"*|"$HERE/.e2e-"*) ;;
    "$ROOT/"*) echo "PERRY_GEN_DIR must be outside the repository (or deploy/.generated): $GEN" >&2; exit 1;;
esac
# 2. Never delete a directory that this script did not make.
if [ -e "$GEN" ] && [ -n "$(ls -A "$GEN")" ] && [ ! -e "$GEN/.perry-generated" ]; then
    echo "$GEN exists, is not empty and was not made by setup.sh. Use another directory." >&2
    exit 1
fi

rm -rf "$GEN"
umask 077
mkdir -p "$GEN/tls" "$GEN/authelia"
: > "$GEN/.perry-generated"

rand() { openssl rand -hex "$1"; }

# --- Secrets ---
rand 32 > "$GEN/perry-secrets.key"
oidc_secret="$(rand 24)"
printf '%s' "$oidc_secret" > "$GEN/oidc-client-secret"
alice_pw="$(rand 9)"
bob_pw="$(rand 9)"
printf 'alice %s\nbob %s\n' "$alice_pw" "$bob_pw" > "$GEN/passwords.txt"

# --- Local CA and the server certificate ---
# The certificate covers the main host, the Authelia host and the wildcard proxy hosts.
openssl genrsa -out "$GEN/tls/ca.key" 2048 2>/dev/null
openssl req -x509 -new -key "$GEN/tls/ca.key" -sha256 -days 30 \
    -subj "/CN=Perry local test CA" -out "$GEN/tls/ca.crt"
openssl genrsa -out "$GEN/tls/tls.key" 2048 2>/dev/null
openssl req -new -key "$GEN/tls/tls.key" -subj "/CN=$MAIN_HOST" -out "$GEN/tls/tls.csr"
cat > "$GEN/tls/ext.cnf" <<EXT
subjectAltName=DNS:$MAIN_HOST,DNS:$AUTH_HOST,DNS:*.$APPS_DOMAIN
basicConstraints=CA:FALSE
keyUsage=digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
EXT
openssl x509 -req -in "$GEN/tls/tls.csr" -CA "$GEN/tls/ca.crt" -CAkey "$GEN/tls/ca.key" \
    -CAcreateserial -sha256 -days 30 -extfile "$GEN/tls/ext.cnf" -out "$GEN/tls/tls.crt" 2>/dev/null
rm -f "$GEN/tls/tls.csr" "$GEN/tls/ext.cnf" "$GEN/tls/ca.srl"
chmod 0644 "$GEN/tls/ca.crt" "$GEN/tls/tls.crt"
# tls.key stays mode 0600. Caddy runs as root in its container and can read it.

# --- Hashes and the signing key (Authelia image) ---
authelia() { docker run --rm "$AUTHELIA_IMAGE" authelia "$@"; }
# The password goes to the container through the environment, not through the arguments
# of `docker run`. (Authelia has no stdin or file input for this command.)
hash_of() { # kind password [extra options]
    PERRY_HASH_PW="$2" docker run --rm -e PERRY_HASH_PW --entrypoint sh "$AUTHELIA_IMAGE" -c \
        "authelia crypto hash generate $1 ${3:-} --password \"\$PERRY_HASH_PW\"" \
        | sed -n 's/^Digest: //p'
}
log "make password hashes with $AUTHELIA_IMAGE"
alice_hash="$(hash_of argon2 "$alice_pw")"
bob_hash="$(hash_of argon2 "$bob_pw")"
client_hash="$(hash_of pbkdf2 "$oidc_secret" "--variant sha512")"
[ -n "$alice_hash" ] && [ -n "$bob_hash" ] && [ -n "$client_hash" ] || { echo "hash failed" >&2; exit 1; }
docker run --rm --user "$(id -u):$(id -g)" -v "$GEN/authelia:/out" "$AUTHELIA_IMAGE" \
    authelia crypto pair rsa generate --bits 2048 --directory /out >/dev/null
mv "$GEN/authelia/private.pem" "$GEN/jwks-private.pem"
rm -f "$GEN/authelia/public.pem"
jwks_key="$(sed 's/^/          /' "$GEN/jwks-private.pem")"

# --- Render the templates ---
render() { # template output
    local text
    text="$(cat "$1")"
    text="${text//@SESSION_SECRET@/$(rand 32)}"
    text="${text//@STORAGE_KEY@/$(rand 32)}"
    text="${text//@RESET_SECRET@/$(rand 32)}"
    text="${text//@HMAC_SECRET@/$(rand 32)}"
    text="${text//@AUTH_HOST@/$AUTH_HOST}"
    text="${text//@AUTH_URL@/$AUTH_URL}"
    text="${text//@PERRY_URL@/$PERRY_URL}"
    text="${text//@DOMAIN@/$DOMAIN}"
    text="${text//@CLIENT_SECRET_HASH@/$client_hash}"
    text="${text//@ALICE_HASH@/$alice_hash}"
    text="${text//@BOB_HASH@/$bob_hash}"
    text="${text//@JWKS_KEY@/$jwks_key}"
    printf '%s\n' "$text" > "$2"
}
render "$HERE/authelia/configuration.yml.tmpl" "$GEN/authelia/configuration.yml"
render "$HERE/authelia/users_database.yml.tmpl" "$GEN/authelia/users_database.yml"

cat > "$GEN/perry-server.toml" <<TOML
# Made by deploy/setup.sh.
listen = "0.0.0.0:8080"
base_url = "$PERRY_URL"
data_dir = "/data"
secrets_key_file = "/run/secrets/perry_secrets_key"

[auth]
mode = "oidc"
issuer = "$AUTH_URL"
client_id = "perry"
client_secret_file = "/run/secrets/perry_oidc_secret"
# The CA of this stack signed the Authelia certificate. Remove this line when Authelia
# has a certificate from a public CA.
ca_file = "/etc/perry/ca.crt"
admin_group = "perry-admins"

[docker]
runner_image = "$RUNNER_IMAGE"
network = "$NETWORK"

[proxy]
base_domain = "$APPS_DOMAIN"

[web]
# The web app files. The server image has them (docker/server/Dockerfile).
dir = "/usr/share/perry/web"
TOML

cat > "$GEN/compose.env" <<ENV
PERRY_PROJECT=$PROJECT
PERRY_NETWORK=$NETWORK
PERRY_HOST=$MAIN_HOST
PERRY_AUTH_HOST=$AUTH_HOST
PERRY_APPS_DOMAIN=$APPS_DOMAIN
PERRY_HTTPS_PORT=$PORT
PERRY_SERVER_IMAGE=$SERVER_IMAGE
AUTHELIA_IMAGE=$AUTHELIA_IMAGE
CADDY_IMAGE=$CADDY_IMAGE
PERRY_GEN_DIR=$GEN
ENV
log "done. Files are in $GEN"
log "sample users: alice (admin) and bob. Passwords: $GEN/passwords.txt"
log "open $PERRY_URL after you start the stack"
