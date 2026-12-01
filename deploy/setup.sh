#!/usr/bin/env bash
# Make the keys, the certificates and the config files of the Perry stack.
#
#   deploy/setup.sh               check the host, pull the images, make files in
#                                 deploy/.generated (skips if they exist)
#   deploy/setup.sh --force       make all files again (new keys, new passwords)
#   deploy/setup.sh --check       run the host checks only, then stop
#   deploy/setup.sh --skip-pull   do not pull images (use images that are already local)
#   deploy/setup.sh --build       use the dev images (perry-server:dev, perry-workspace:dev,
#                                 perry-executor:dev) that you build from a checkout
#   deploy/setup.sh --dev         turn on the compose profile "dev": a local image registry
#                                 (perry-registry:5000 on the stack, localhost:5050 on the host).
#                                 For the dev workspace. See deploy/README.md, "Dev registry".
#   deploy/setup.sh --auth-url URL
#                                 use an existing OIDC provider (Authelia) at URL. The script
#                                 makes no Authelia config, no sample users and no passwords. It
#                                 makes the client secret and writes the client block for the
#                                 Authelia config to authelia-client.yml.
#   deploy/setup.sh --auth-ca FILE
#                                 with --auth-url: the PEM file of the private CA that signed
#                                 the certificate of the provider. Without it, the server trusts
#                                 the system CA store only.
#   deploy/setup.sh --external-proxy
#                                 use an existing reverse proxy that ends TLS. The stack has no
#                                 Caddy, no local CA and no certificates. The server publishes
#                                 its HTTP listener. Needs --auth-url.
#
# The modes (PERRY_MODE in compose.env): bundled (default), external-auth (--auth-url) and
# external (--auth-url --external-proxy). See deploy/README.md, "Use an existing Authelia and
# reverse proxy".
#
# The host checks: Docker, Compose v2, openssl, curl, free ports, privileged containers,
# free disk space. Each failed check prints one line with the fix.
#
# Settings (environment variables):
#   PERRY_VERSION       release of the images.    Default: deploy/VERSION (release archive),
#                                                 else the version of the checkout
#   PERRY_DOMAIN        main host name.            Default: perry.localhost
#   PERRY_HTTPS_PORT    HTTPS port of the proxy.   Default: 8443
#   PERRY_PUBLIC_PORT   with --external-proxy: the public HTTPS port of the proxy. Default: 443
#                       (no port in base_url).
#   PERRY_HTTP_BIND_ADDR  with --external-proxy: the host address of the HTTP listener of the
#                       server. Default: 127.0.0.1. Use the LAN address of the host when the
#                       proxy runs on another host.
#   PERRY_HTTP_PORT     with --external-proxy: the host port of that listener. Default: 8080
#   PERRY_APPS_DOMAIN   with --external-proxy: the domain of the workspace port proxy. Default:
#                       none (the proxy is off). The external proxy must serve *.<domain>.
#   PERRY_GEN_DIR       output directory.          Default: deploy/.generated
#   PERRY_NETWORK       Docker network of Perry and the workspace containers. Default: perry-net
#   PERRY_PROJECT       compose project name.      Default: perry
#   PERRY_WORKSPACE_IMAGE  workspace image.        Default: ghcr.io/ssttevee/perry-workspace:<version>
#                       PERRY_RUNNER_IMAGE is the old name and still works.
#   PERRY_SERVER_IMAGE  server image.              Default: ghcr.io/ssttevee/perry-server:<version>
#   PERRY_EXECUTOR_IMAGE executor image.           Default: ghcr.io/ssttevee/perry-executor:<version>
#   PERRY_EXECUTOR_PORT host port of the private executor listener. Default: 7443
#   PERRY_REGISTRY_PORT host port of the dev registry (loopback only). Default: 5050
#   PERRY_REGISTRY_IMAGE registry image of the dev profile. Default: registry:3.0.0
#   PERRY_MIN_DISK_GB   least free disk space (GB). Default: 10 (the advice is 20)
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
HTTP_BIND_ADDR="${PERRY_HTTP_BIND_ADDR:-127.0.0.1}"
HTTP_PORT="${PERRY_HTTP_PORT:-8080}"
NETWORK="${PERRY_NETWORK:-perry-net}"
PROJECT="${PERRY_PROJECT:-perry}"
AUTHELIA_IMAGE="${AUTHELIA_IMAGE:-authelia/authelia:4.39.28}"
CADDY_IMAGE="${CADDY_IMAGE:-caddy:2.11}"
force=0 check_only=0 skip_pull=0 dev_build=0 dev_profile=0 external_proxy=0
EXT_AUTH_URL="" AUTH_CA_FILE=""
while [ $# -gt 0 ]; do
    arg="$1"; shift
    case "$arg" in
        --force) force=1;;
        --check) check_only=1;;
        --skip-pull) skip_pull=1;;
        --build) dev_build=1;;
        --dev) dev_profile=1;;
        --external-proxy) external_proxy=1;;
        --auth-url|--auth-ca)
            [ $# -gt 0 ] || { echo "setup: $arg needs a value (try --help)" >&2; exit 2; }
            if [ "$arg" = "--auth-url" ]; then EXT_AUTH_URL="$1"; else AUTH_CA_FILE="$1"; fi
            shift;;
        --auth-url=*) EXT_AUTH_URL="${arg#*=}";;
        --auth-ca=*) AUTH_CA_FILE="${arg#*=}";;
        -h|--help) sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//'; exit 0;;
        *) echo "setup: unknown option $arg (try --help)" >&2; exit 2;;
    esac
done

# The mode. Bundled: Authelia and Caddy run in the stack. external-auth: only Authelia is
# external. external: Authelia and the reverse proxy are external.
usage_error() { echo "setup: $*" >&2; exit 2; }
EXT_AUTH_URL="${EXT_AUTH_URL%/}"
if [ -n "$EXT_AUTH_URL" ]; then
    case "$EXT_AUTH_URL" in
        https://*) ;;
        *) usage_error "--auth-url must start with https:// (got: $EXT_AUTH_URL)";;
    esac
    case "$EXT_AUTH_URL" in
        *[[:space:]]*|*"'"*|*'"'*) usage_error "--auth-url has a character that is not allowed";;
    esac
fi
[ -z "$AUTH_CA_FILE" ] || [ -n "$EXT_AUTH_URL" ] || usage_error "--auth-ca needs --auth-url"
if [ "$external_proxy" -eq 1 ] && [ -z "$EXT_AUTH_URL" ]; then
    usage_error "--external-proxy needs --auth-url. The bundled Authelia is served by the bundled Caddy."
fi
if [ -n "$AUTH_CA_FILE" ]; then
    [ -r "$AUTH_CA_FILE" ] || usage_error "cannot read the file of --auth-ca: $AUTH_CA_FILE"
    grep -q 'BEGIN CERTIFICATE' "$AUTH_CA_FILE" || usage_error "--auth-ca is not a PEM file with a certificate: $AUTH_CA_FILE"
fi
if [ "$external_proxy" -eq 1 ]; then MODE="external"
elif [ -n "$EXT_AUTH_URL" ]; then MODE="external-auth"
else MODE="bundled"; fi
[ "$external_proxy" -eq 0 ] || PORT="${PERRY_PUBLIC_PORT:-443}"

# The release version: the environment, then the file of a release archive, then the
# version of the checkout (workspace.package in the root Cargo.toml).
if [ -n "${PERRY_VERSION:-}" ]; then
    VERSION="$PERRY_VERSION"
elif [ -f "$HERE/VERSION" ]; then
    VERSION="$(tr -d '[:space:]' < "$HERE/VERSION")"
else
    VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$HERE/../Cargo.toml" 2>/dev/null | head -n 1)"
fi
[ -n "$VERSION" ] || { echo "setup: cannot find the version. Set PERRY_VERSION." >&2; exit 1; }
if [ "$dev_build" -eq 1 ]; then
    DEF_SERVER="perry-server:dev"; DEF_WORKSPACE="perry-workspace:dev"; DEF_EXECUTOR="perry-executor:dev"
else
    REG="ghcr.io/ssttevee"
    DEF_SERVER="$REG/perry-server:$VERSION"; DEF_WORKSPACE="$REG/perry-workspace:$VERSION"
    DEF_EXECUTOR="$REG/perry-executor:$VERSION"
fi
SERVER_IMAGE="${PERRY_SERVER_IMAGE:-$DEF_SERVER}"
WORKSPACE_IMAGE="${PERRY_WORKSPACE_IMAGE:-${PERRY_RUNNER_IMAGE:-$DEF_WORKSPACE}}"
EXECUTOR_IMAGE="${PERRY_EXECUTOR_IMAGE:-$DEF_EXECUTOR}"
EXECUTOR_PORT="${PERRY_EXECUTOR_PORT:-7443}"
REGISTRY_PORT="${PERRY_REGISTRY_PORT:-5050}"
REGISTRY_IMAGE="${PERRY_REGISTRY_IMAGE:-registry:3.0.0}"
MIN_DISK_GB="${PERRY_MIN_DISK_GB:-10}"

MAIN_HOST="$DOMAIN"
# With an external provider, AUTH_HOST is a local name that nothing uses: Caddy (external-auth)
# serves it and gives 502, and the certificate covers it.
AUTH_HOST="auth.$DOMAIN"
APPS_DOMAIN="apps.$DOMAIN"
[ "$external_proxy" -eq 0 ] || APPS_DOMAIN="${PERRY_APPS_DOMAIN:-}"
if [ "$PORT" = "443" ]; then suffix=""; else suffix=":$PORT"; fi
PERRY_URL="https://$MAIN_HOST$suffix"
if [ -n "$EXT_AUTH_URL" ]; then AUTH_URL="$EXT_AUTH_URL"; else AUTH_URL="https://$AUTH_HOST$suffix"; fi

# --- Host checks ---
# Each failed check prints one line that starts with "fix:". The script runs all checks,
# then stops if one failed.
failed=0
ok() { echo "  ok    $1" >&2; }
fail() { echo "  FAIL  $1" >&2; echo "        fix: $2" >&2; failed=1; }
warn() { echo "  warn  $1" >&2; echo "        advice: $2" >&2; }
port_in_use() { # port. True if something listens on it, or a container publishes it.
    docker ps --format '{{.Ports}}' 2>/dev/null | grep -Eq "(:|^)$1->" && return 0
    if command -v lsof >/dev/null 2>&1; then
        lsof -nP -iTCP:"$1" -sTCP:LISTEN >/dev/null 2>&1 && return 0
    fi
    if command -v nc >/dev/null 2>&1; then
        nc -z 127.0.0.1 "$1" >/dev/null 2>&1 && return 0
    fi
    return 1
}
# True when version $1 is $2 or newer (numbers separated by dots).
version_ge() {
    awk -v a="$1" -v b="$2" 'BEGIN {
        na = split(a, x, "."); nb = split(b, y, ".")
        for (i = 1; i <= 3; i++) {
            xv = (i <= na) ? x[i] + 0 : 0; yv = (i <= nb) ? y[i] + 0 : 0
            if (xv > yv) exit 0
            if (xv < yv) exit 1
        }
        exit 0 }'
}
# With an external provider: warn when it does not answer. The server needs the metadata at
# its start, and the host that runs the stack must resolve and reach the provider.
check_auth_url() {
    local args=(-fsS -m 8 -o /dev/null)
    [ -z "$AUTH_CA_FILE" ] || args+=(--cacert "$AUTH_CA_FILE")
    if curl "${args[@]}" "$EXT_AUTH_URL/.well-known/openid-configuration" 2>/dev/null; then
        ok "the OIDC provider answers at $EXT_AUTH_URL"
    else
        warn "the OIDC provider does not answer at $EXT_AUTH_URL/.well-known/openid-configuration" "the server cannot start without it. Check the DNS name, the route and the certificate of this host (use --auth-ca for a private CA)"
    fi
}
host_checks() {
    log "check the host"
    for tool in openssl curl; do
        if command -v "$tool" >/dev/null 2>&1; then ok "$tool is installed"
        else fail "$tool is not installed" "install $tool with your package manager (for example: apt install $tool, or brew install $tool)"; fi
    done
    if ! command -v docker >/dev/null 2>&1; then
        fail "docker is not installed" "install Docker Engine (https://docs.docker.com/engine/install/), Docker Desktop or OrbStack"
        return
    fi
    if docker info >/dev/null 2>&1; then
        ok "Docker is reachable"
    else
        fail "Docker is not reachable" "start Docker (Docker Desktop, OrbStack, or: sudo systemctl start docker), or add your user to the docker group, or set DOCKER_HOST"
        return
    fi
    local server_major compose_version
    server_major="$(docker version --format '{{.Server.Version}}' 2>/dev/null | cut -d. -f1)"
    if [ "${server_major:-0}" -ge 24 ] 2>/dev/null; then ok "Docker Engine $server_major (24 or newer)"
    else fail "Docker Engine is older than 24 (found: ${server_major:-unknown})" "update Docker Engine to 24 or newer"; fi
    compose_version="$(docker compose version --short 2>/dev/null || true)"
    compose_version="${compose_version#v}"
    case "$compose_version" in
        [2-9]*|[1-9][0-9]*)
            # compose.yaml uses `include`: Compose 2.20.3 or newer.
            if version_ge "$compose_version" 2.20.3; then ok "Docker Compose $compose_version"
            else fail "Docker Compose $compose_version is older than 2.20.3 (compose.yaml needs the include element)" "update the Compose plugin (https://docs.docker.com/compose/install/)"; fi;;
        *) fail "Docker Compose v2 is not installed (found: ${compose_version:-none})" "install the Compose plugin (https://docs.docker.com/compose/install/), and use 'docker compose', not 'docker-compose'";;
    esac
    if [ "$external_proxy" -eq 1 ]; then
        if port_in_use "$HTTP_PORT"; then
            fail "the HTTP port $HTTP_PORT is in use" "stop the program that uses it, or choose another port: PERRY_HTTP_PORT=8081 ./setup.sh --external-proxy ..."
        else ok "the HTTP port $HTTP_PORT is free"; fi
        if [ "$HTTP_BIND_ADDR" = "127.0.0.1" ]; then
            warn "the HTTP listener is on the loopback (127.0.0.1:$HTTP_PORT)" "a reverse proxy on another host cannot reach it. Set PERRY_HTTP_BIND_ADDR to the LAN address of this host"
        fi
    elif port_in_use "$PORT"; then
        fail "the HTTPS port $PORT is in use" "stop the program that uses it, or choose another port: PERRY_HTTPS_PORT=8444 ./setup.sh"
    else ok "the HTTPS port $PORT is free"; fi
    if port_in_use "$EXECUTOR_PORT"; then
        fail "the executor port $EXECUTOR_PORT is in use" "stop the program that uses it, or choose another port: PERRY_EXECUTOR_PORT=7444 ./setup.sh"
    else ok "the executor port $EXECUTOR_PORT is free"; fi
    if [ "$dev_profile" -eq 1 ]; then
        if port_in_use "$REGISTRY_PORT"; then
            fail "the dev registry port $REGISTRY_PORT is in use" "stop the program that uses it, or choose another port: PERRY_REGISTRY_PORT=5051 ./setup.sh --dev"
        else ok "the dev registry port $REGISTRY_PORT is free"; fi
    fi
    [ -z "$EXT_AUTH_URL" ] || ! command -v curl >/dev/null 2>&1 || check_auth_url
    # The workspace container runs Docker inside. It needs a privileged container.
    if docker run --rm --privileged "$PRIV_IMAGE" true >/dev/null 2>&1; then
        ok "privileged containers work"
    else
        fail "a privileged container did not start" "use a rootful Docker Engine that allows 'docker run --privileged' (rootless Docker and some managed hosts do not), and check that the image $PRIV_IMAGE can be pulled"
    fi
    local dir free_gb
    dir="$(docker info --format '{{.DockerRootDir}}' 2>/dev/null || true)"
    [ -d "$dir" ] || dir="$(dirname "$GEN")"
    [ -d "$dir" ] || dir="$HOME"
    free_gb="$(df -Pk "$dir" 2>/dev/null | awk 'NR==2 {printf "%d", $4/1048576}')"
    if [ -z "$free_gb" ]; then warn "cannot read the free disk space" "keep 20 GB free"
    elif [ "$free_gb" -lt "$MIN_DISK_GB" ]; then
        fail "only $free_gb GB of disk space is free (in $dir)" "free at least $MIN_DISK_GB GB (20 GB is better): docker system prune, or remove files"
    elif [ "$free_gb" -lt 20 ]; then
        warn "$free_gb GB of disk space is free" "keep 20 GB free for the images and the workspaces"
    else ok "$free_gb GB of disk space is free"; fi
}
PRIV_IMAGE="${PERRY_CHECK_IMAGE:-busybox:1.37}"

log() { echo "setup: $*" >&2; }

if [ "$check_only" -eq 1 ]; then
    host_checks
    [ "$failed" -eq 0 ] || { log "a check failed. Fix the problem and run again."; exit 1; }
    log "all checks passed"
    exit 0
fi

if [ -e "${GEN}/compose.env" ] && [ "$force" -ne 1 ]; then
    log "$GEN exists. Use --force to make new files."
    exit 0
fi

host_checks
[ "$failed" -eq 0 ] || { log "a check failed. Fix the problem and run again."; exit 1; }

# --- Pull the images ---
# An image that is already local is not pulled again (a local dev image has no registry).
pull_images() {
    local img
    # The Authelia image also makes the hashes, so it is needed in each mode.
    local images=("$SERVER_IMAGE" "$WORKSPACE_IMAGE" "$AUTHELIA_IMAGE")
    [ "$external_proxy" -eq 1 ] || images+=("$CADDY_IMAGE")
    [ "$dev_profile" -eq 1 ] && images+=("$REGISTRY_IMAGE")
    for img in "${images[@]}"; do
        # A dev image has no registry. The developer builds it (README, section 1a).
        if [ "$dev_build" -eq 1 ] && [ "$img" = "$DEF_SERVER" -o "$img" = "$DEF_WORKSPACE" ]; then
            log "dev image $img: build it yourself, no pull"
            continue
        fi
        if docker image inspect "$img" >/dev/null 2>&1; then
            log "image $img is local"
            continue
        fi
        log "pull $img"
        docker pull "$img" >&2 || {
            echo "setup: cannot pull $img." >&2
            echo "       fix: check the network and the image name. For a build from a checkout, run: docker build ... and use ./setup.sh --build --skip-pull" >&2
            exit 1
        }
    done
}
if [ "$skip_pull" -eq 1 ]; then log "skip the image pull"; else pull_images; fi

# Safety checks for the output directory.
# 1. Keep secrets out of the Docker build context: refuse a directory in the repository
#    unless git and Docker ignore it (the default and the e2e scratch directories).
ROOT="$(cd "$HERE/.." && pwd)"
mkdir -p "$(dirname "$GEN")"
GEN="$(cd "$(dirname "$GEN")" && pwd)/$(basename "$GEN")"
# Only a checkout has a Docker build context. A release archive has none.
[ -f "$ROOT/docker/server/Dockerfile" ] || ROOT="/nonexistent-no-checkout"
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
mkdir -p "$GEN/update"
[ "$external_proxy" -eq 1 ] || mkdir -p "$GEN/tls"
[ -z "$EXT_AUTH_URL" ] || mkdir -p "$GEN/auth-ca"
[ -n "$EXT_AUTH_URL" ] || mkdir -p "$GEN/authelia"
: > "$GEN/.perry-generated"

rand() { openssl rand -hex "$1"; }

# --- Secrets ---
rand 32 > "$GEN/perry-secrets.key"
oidc_secret="$(rand 24)"
printf '%s' "$oidc_secret" > "$GEN/oidc-client-secret"
if [ -z "$EXT_AUTH_URL" ]; then
    alice_pw="$(rand 9)"
    bob_pw="$(rand 9)"
    printf 'alice %s\nbob %s\n' "$alice_pw" "$bob_pw" > "$GEN/passwords.txt"
fi

# --- Local CA and the server certificate ---
# Only with the bundled Caddy. The certificate covers the main host, the Authelia host and
# the wildcard proxy hosts.
if [ "$external_proxy" -eq 0 ]; then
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
fi

# The CA of an external provider. The server container reads it from the directory auth-ca.
if [ -n "$AUTH_CA_FILE" ]; then
    cp "$AUTH_CA_FILE" "$GEN/auth-ca/ca.pem"
    chmod 0644 "$GEN/auth-ca/ca.pem"
fi
[ -z "$EXT_AUTH_URL" ] || chmod 0755 "$GEN/auth-ca"

# --- Hashes and the signing key (Authelia image) ---
# The password goes to the container through the environment, not through the arguments
# of `docker run`. (Authelia has no stdin or file input for this command.)
hash_of() { # kind password [extra options]
    PERRY_HASH_PW="$2" docker run --rm -e PERRY_HASH_PW --entrypoint sh "$AUTHELIA_IMAGE" -c \
        "authelia crypto hash generate $1 ${3:-} --password \"\$PERRY_HASH_PW\"" \
        | sed -n 's/^Digest: //p'
}
log "make password hashes with $AUTHELIA_IMAGE"
client_hash="$(hash_of pbkdf2 "$oidc_secret" "--variant sha512")"
[ -n "$client_hash" ] || { echo "hash failed" >&2; exit 1; }
if [ -z "$EXT_AUTH_URL" ]; then
    alice_hash="$(hash_of argon2 "$alice_pw")"
    bob_hash="$(hash_of argon2 "$bob_pw")"
    [ -n "$alice_hash" ] && [ -n "$bob_hash" ] || { echo "hash failed" >&2; exit 1; }
    docker run --rm --user "$(id -u):$(id -g)" -v "$GEN/authelia:/out" "$AUTHELIA_IMAGE" \
        authelia crypto pair rsa generate --bits 2048 --directory /out >/dev/null
    mv "$GEN/authelia/private.pem" "$GEN/jwks-private.pem"
    rm -f "$GEN/authelia/public.pem"
    jwks_key="$(sed 's/^/          /' "$GEN/jwks-private.pem")"
fi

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
    text="${text//@ALICE_HASH@/${alice_hash:-}}"
    text="${text//@BOB_HASH@/${bob_hash:-}}"
    text="${text//@JWKS_KEY@/${jwks_key:-}}"
    printf '%s\n' "$text" > "$2"
}
if [ -z "$EXT_AUTH_URL" ]; then
    render "$HERE/authelia/configuration.yml.tmpl" "$GEN/authelia/configuration.yml"
    render "$HERE/authelia/users_database.yml.tmpl" "$GEN/authelia/users_database.yml"
else
    # The client block for the Authelia of the user. The user adds it to the Authelia config.
    render "$HERE/authelia/client.yml.tmpl" "$GEN/authelia-client.yml"
fi

# The settings that depend on the mode.
case "$MODE" in
    bundled) CA_LINES='# The CA of this stack signed the Authelia certificate. Remove this line when Authelia
# has a certificate from a public CA.
ca_file = "/etc/perry/ca.crt"
';;
    *) if [ -n "$AUTH_CA_FILE" ]; then
           CA_LINES='# The private CA of the OIDC provider (setup.sh --auth-ca). The server trusts it and
# the system CA store.
ca_file = "/etc/perry/auth-ca/ca.pem"
'
       else CA_LINES=''; fi;;
esac
PROXY_BLOCK=''
if [ -n "$APPS_DOMAIN" ]; then
    PROXY_BLOCK="
[proxy]
base_domain = \"$APPS_DOMAIN\"
"
fi

cat > "$GEN/perry-server.toml" <<TOML
# Made by deploy/setup.sh (mode $MODE).
listen = "0.0.0.0:8080"
base_url = "$PERRY_URL"
data_dir = "/data"
secrets_key_file = "/run/secrets/perry_secrets_key"

[auth]
mode = "oidc"
issuer = "$AUTH_URL"
client_id = "perry"
client_secret_file = "/run/secrets/perry_oidc_secret"
${CA_LINES}admin_group = "perry-admins"

[docker]
workspace_image = "$WORKSPACE_IMAGE"
network = "$NETWORK"
$PROXY_BLOCK
[web]
# The web app files. The server image has them (docker/server/Dockerfile).
dir = "/usr/share/perry/web"
TOML

cat > "$GEN/compose.env" <<ENV
PERRY_MODE=$MODE
PERRY_PROJECT=$PROJECT
PERRY_NETWORK=$NETWORK
PERRY_HOST=$MAIN_HOST
PERRY_AUTH_HOST=$AUTH_HOST
PERRY_APPS_DOMAIN=$APPS_DOMAIN
PERRY_HTTPS_PORT=$PORT
PERRY_PUBLIC_URL=$PERRY_URL
PERRY_VERSION=$VERSION
PERRY_SERVER_IMAGE=$SERVER_IMAGE
PERRY_EXECUTOR_IMAGE=$EXECUTOR_IMAGE
AUTHELIA_IMAGE=$AUTHELIA_IMAGE
CADDY_IMAGE=$CADDY_IMAGE
PERRY_GEN_DIR=$GEN
PERRY_EXECUTOR_PORT=$EXECUTOR_PORT
ENV
if [ "$external_proxy" -eq 1 ]; then
    printf 'PERRY_HTTP_BIND_ADDR=%s\nPERRY_HTTP_PORT=%s\n' "$HTTP_BIND_ADDR" "$HTTP_PORT" >> "$GEN/compose.env"
fi
# PERRY_DEPLOY_DIR is the absolute deploy directory on the host. The updater of the
# self-update (WI-114) mounts it at the same path.
echo "PERRY_DEPLOY_DIR=$HERE" >> "$GEN/compose.env"
if [ "$dev_profile" -eq 1 ]; then
    cat >> "$GEN/compose.env" <<ENV
COMPOSE_PROFILES=dev
PERRY_REGISTRY_IMAGE=$REGISTRY_IMAGE
PERRY_REGISTRY_PORT=$REGISTRY_PORT
PERRY_DEV_REGISTRY=perry-registry:5000
PERRY_UPDATE_REGISTRY=localhost:$REGISTRY_PORT
ENV
    log "dev profile is on: registry perry-registry:5000 (host: localhost:$REGISTRY_PORT)"
fi
log "done. Files are in $GEN (mode $MODE)"
if [ -z "$EXT_AUTH_URL" ]; then
    log "sample users: alice (admin) and bob. Passwords: $GEN/passwords.txt"
else
    log "next: add the client block in $GEN/authelia-client.yml to the config of"
    log "      $EXT_AUTH_URL, add your admins to the group perry-admins, and restart Authelia."
fi
if [ "$external_proxy" -eq 1 ]; then
    log "next: make the reverse proxy send $PERRY_URL to http://<this host>:$HTTP_PORT"
    log "      (the HTTP listener is on $HTTP_BIND_ADDR). See deploy/README.md."
fi
log "open $PERRY_URL after you start the stack"
