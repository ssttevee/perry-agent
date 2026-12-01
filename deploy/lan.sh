#!/usr/bin/env bash
# Turn LAN mode of the Perry stack on or off. LAN mode lets a phone on the home network
# open the stack.
#
#   deploy/lan.sh on       use the LAN name, publish the ports on the LAN address
#   deploy/lan.sh off      go back to the local name, publish on loopback only
#   deploy/lan.sh status   show the mode, the URLs and the listeners
#
# Settings (environment variables):
#   PERRY_LAN_IFACE    network interface to read the LAN address from. Default: en0
#   PERRY_LAN_IP       use this IPv4 address and skip the interface check
#   PERRY_LAN_DOMAIN   LAN host name. Default: perry.<ip with dashes>.sslip.io
#                      Use a name in your router DNS if you like. The names
#                      auth.<name> and *.apps.<name> must resolve to the same address.
#   PERRY_LAN_BIND     address to publish the ports on. Default: the LAN address.
#                      Use 0.0.0.0 to listen on all interfaces.
#   PERRY_CA_HOST_PORT plain HTTP port on the host for the CA certificate. Default: 9080
#   PERRY_GEN_DIR      directory that setup.sh made. Default: deploy/.generated
#
# One stack answers one name at a time. The script keeps the CA, the secrets, the
# database and the users. The identity of each user stays the same, because the server
# setting `auth.identity_issuer` keeps the old issuer in the user key.
# The script never prints a secret.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
GEN="${PERRY_GEN_DIR:-$HERE/.generated}"
ENVF="$GEN/compose.env"
TOML="$GEN/perry-server.toml"
AUTHCFG="$GEN/authelia/configuration.yml"
STATE="$GEN/lan.state"
BEGIN="# perry-lan-begin"
END="# perry-lan-end"

log() { echo "lan: $*" >&2; }
die() { echo "lan: $*" >&2; exit 1; }

# Compose lets exported shell variables win over the env file. Remove the Perry variables, so
# that only $ENVF decides the names and the bind address.
compose() {
    env -u PERRY_PROJECT -u PERRY_NETWORK -u PERRY_HOST -u PERRY_AUTH_HOST -u PERRY_APPS_DOMAIN \
        -u PERRY_HTTPS_PORT -u PERRY_SERVER_IMAGE -u AUTHELIA_IMAGE -u CADDY_IMAGE \
        -u PERRY_GEN_DIR -u PERRY_BIND_ADDR -u PERRY_CA_HOST_PORT -u PERRY_CA_PORT \
        -u PERRY_EXECUTOR_CA_URL -u PERRY_MODE -u PERRY_PUBLIC_URL -u PERRY_VERSION -u PERRY_EXECUTOR_IMAGE -u PERRY_EXECUTOR_PORT \
        docker compose -f "$HERE/compose.yaml" --env-file "$ENVF" "$@"
}
env_get() { sed -n "s/^$2=//p" "$1" | head -n 1; }

# LAN mode edits the bundled Authelia and the bundled Caddy. It does not work with an
# existing Authelia or an existing reverse proxy (PERRY_MODE other than bundled).
if [ -f "$ENVF" ]; then
    stack_mode="$(env_get "$ENVF" PERRY_MODE)"
    [ -z "$stack_mode" ] || [ "$stack_mode" = bundled ] \
        || die "LAN mode needs the bundled Authelia and Caddy. This stack has PERRY_MODE=$stack_mode."
fi

usage() {
    sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//' >&2
    exit 2
}

need_generated() {
    [ -f "$ENVF" ] && [ -f "$TOML" ] && [ -f "$AUTHCFG" ] \
        || die "no generated files in $GEN. Run deploy/setup.sh first."
}

# Remove the LAN block from the Authelia config.
strip_auth_block() {
    local tmp="$AUTHCFG.tmp"
    sed "/$BEGIN/,/$END/d" "$AUTHCFG" > "$tmp"
    cat "$tmp" > "$AUTHCFG"
    rm -f "$tmp"
}

# Add a session cookie domain and a redirect URI for the LAN name.
add_auth_block() { # auth-host auth-url callback-url
    local tmp="$AUTHCFG.tmp"
    awk -v begin="$BEGIN" -v end="$END" -v host="$1" -v aurl="$2" -v cb="$3" '
        { print }
        !cookie && /^      authelia_url:/ {
            print "    " begin
            print "    - domain: '\''" host "'\''"
            print "      authelia_url: '\''" aurl "'\''"
            print "    " end
            cookie = 1
        }
        !redirect && /^        redirect_uris:/ {
            print "          " begin
            print "          - '\''" cb "'\''"
            print "          " end
            redirect = 1
        }
        END { if (!cookie || !redirect) exit 3 }
    ' "$AUTHCFG" > "$tmp" || { rm -f "$tmp"; die "the Authelia config has an unexpected layout"; }
    cat "$tmp" > "$AUTHCFG"
    rm -f "$tmp"
}

lan_ip() {
    local ip="${PERRY_LAN_IP:-}"
    if [ -z "$ip" ]; then
        local iface="${PERRY_LAN_IFACE:-en0}"
        if command -v ipconfig >/dev/null 2>&1; then
            ip="$(ipconfig getifaddr "$iface" 2>/dev/null || true)"
        elif command -v ip >/dev/null 2>&1; then
            ip="$(ip -4 -o addr show dev "$iface" 2>/dev/null | awk '{print $4}' | cut -d/ -f1 | head -n 1)"
        fi
        [ -n "$ip" ] || die "no IPv4 address on interface $iface. Set PERRY_LAN_IFACE or PERRY_LAN_IP."
    fi
    [[ "$ip" =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}$ ]] || die "not an IPv4 address: $ip"
    echo "$ip"
}

valid_domain() {
    [[ "$1" =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$ ]]
}

urls() { # domain port
    local suffix=":$2"
    [ "$2" = "443" ] && suffix=""
    MAIN_URL="https://$1$suffix"
    AUTH_URL="https://auth.$1$suffix"
}

# Make a new server certificate from the existing CA. It covers the local names and the LAN names.
make_leaf() { # local-domain lan-domain
    local tls="$GEN/tls" ext="$GEN/tls/ext.cnf"
    [ -f "$tls/ca.key" ] && [ -f "$tls/ca.crt" ] || die "the CA files are missing in $tls"
    if ! openssl x509 -in "$tls/ca.crt" -noout -checkend 172800 >/dev/null; then
        die "the local CA expires in less than 2 days (or has expired). Run deploy/setup.sh --force to make a new CA. This resets the keys and users."
    fi
    local old_umask
    old_umask="$(umask)"
    umask 077
    openssl genrsa -out "$tls/tls.key.new" 2048 2>/dev/null
    openssl req -new -key "$tls/tls.key.new" -subj "/CN=$2" -out "$tls/tls.csr"
    cat > "$ext" <<EXT
subjectAltName=DNS:$1,DNS:auth.$1,DNS:*.apps.$1,DNS:$2,DNS:auth.$2,DNS:*.apps.$2
basicConstraints=CA:FALSE
keyUsage=digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
EXT
    openssl x509 -req -in "$tls/tls.csr" -CA "$tls/ca.crt" -CAkey "$tls/ca.key" \
        -CAcreateserial -sha256 -days 30 -extfile "$ext" -out "$tls/tls.crt.new" 2>/dev/null
    umask "$old_umask"
    mv "$tls/tls.key.new" "$tls/tls.key"
    mv "$tls/tls.crt.new" "$tls/tls.crt"
    chmod 0644 "$tls/tls.crt"
    rm -f "$tls/tls.csr" "$ext" "$tls/ca.srl"
}

# Start the stack, then check that the HTTPS port has the wanted bind address.
apply() { # expected-bind-address
    compose up -d --force-recreate --no-build --wait --wait-timeout 120 >&2 || return 1
    local port got
    port="$(env_get "$ENVF" PERRY_HTTPS_PORT)"
    got="$(compose port caddy "$port" 2>/dev/null | head -n 1)"
    got="${got%:*}"
    if [ "$got" != "$1" ] && ! { [ "$1" = "0.0.0.0" ] && [ "$got" = "::" ]; }; then
        log "the HTTPS port listens on '$got', not on $1"
        return 1
    fi
}

# Restore the files from the snapshot of this run. The EXIT trap runs it after any failure.
ROLLBACK_DIR=""
CREATED_LOCAL=0
rollback() {
    [ -n "$ROLLBACK_DIR" ] || return 0
    local prev="$ROLLBACK_DIR"
    ROLLBACK_DIR=""
    log "the switch failed. Restore the previous files."
    cp -p "$prev/compose.env" "$ENVF"
    cp -p "$prev/perry-server.toml" "$TOML"
    cp -p "$prev/configuration.yml" "$AUTHCFG"
    cp -p "$prev/tls.crt" "$GEN/tls/tls.crt"
    cp -p "$prev/tls.key" "$GEN/tls/tls.key"
    if [ -f "$prev/lan.state" ]; then cp -p "$prev/lan.state" "$STATE"; else rm -f "$STATE"; fi
    if [ "$CREATED_LOCAL" = 1 ]; then rm -f "$ENVF.local" "$TOML.local"; fi
    local bind
    bind="$(env_get "$ENVF" PERRY_BIND_ADDR)"
    apply "${bind:-127.0.0.1}" || log "the stack did not start with the previous files. Check: docker compose logs. The ports can be open: run deploy/lan.sh off or docker compose down."
    rm -rf "$prev"
}

cmd_on() {
    need_generated
    command -v openssl >/dev/null || die "openssl is needed"
    command -v docker >/dev/null || die "docker is needed"
    local ip domain bind ca_port port
    ip="$(lan_ip)"
    domain="${PERRY_LAN_DOMAIN:-perry.${ip//./-}.sslip.io}"
    valid_domain "$domain" || die "not a valid lower case host name: $domain"
    bind="${PERRY_LAN_BIND:-$ip}"
    ca_port="${PERRY_CA_HOST_PORT:-9080}"

    # Keep a copy of the current files. The EXIT trap rolls back to it after any failure.
    local prev="$GEN/.lan-prev"
    rm -rf "$prev"
    mkdir -p "$prev"
    cp -p "$ENVF" "$TOML" "$AUTHCFG" "$GEN/tls/tls.crt" "$GEN/tls/tls.key" "$prev/"
    [ ! -f "$STATE" ] || cp -p "$STATE" "$prev/lan.state"
    ROLLBACK_DIR="$prev"
    trap rollback EXIT

    # The first "on" keeps the local files. "off" restores them.
    if [ ! -f "$ENVF.local" ] || [ ! -f "$TOML.local" ]; then
        cp -p "$ENVF" "$ENVF.local"
        cp -p "$TOML" "$TOML.local"
        CREATED_LOCAL=1
    fi
    local local_domain local_main
    local_main="$(env_get "$ENVF.local" PERRY_HOST)"
    port="$(env_get "$ENVF.local" PERRY_HTTPS_PORT)"
    [ -n "$local_main" ] && [ -n "$port" ] || die "$ENVF.local is not complete"
    local_domain="$local_main"
    [ "$domain" != "$local_domain" ] || die "the LAN name must differ from the local name"
    urls "$local_domain" "$port"
    local local_auth_url="$AUTH_URL"
    urls "$domain" "$port"

    log "make the server certificate for $domain"
    make_leaf "$local_domain" "$domain"

    log "edit the Authelia config (it keeps the local name and adds the LAN name)"
    strip_auth_block
    add_auth_block "auth.$domain" "$AUTH_URL" "$MAIN_URL/api/v1/auth/callback"

    log "write the server config and the compose settings"
    sed -E \
        -e "s|^base_url = .*|base_url = \"$MAIN_URL\"|" \
        -e "s|^issuer = .*|issuer = \"$AUTH_URL\"\\
identity_issuer = \"$local_auth_url\"|" \
        -e "s|^base_domain = .*|base_domain = \"apps.$domain\"|" \
        "$TOML.local" > "$TOML.tmp"
    cat "$TOML.tmp" > "$TOML"
    rm -f "$TOML.tmp"
    sed -E \
        -e "s|^PERRY_HOST=.*|PERRY_HOST=$domain|" \
        -e "s|^PERRY_AUTH_HOST=.*|PERRY_AUTH_HOST=auth.$domain|" \
        -e "s|^PERRY_APPS_DOMAIN=.*|PERRY_APPS_DOMAIN=apps.$domain|" \
        -e "s|^PERRY_PUBLIC_URL=.*|PERRY_PUBLIC_URL=$MAIN_URL|" \
        -e "/^PERRY_BIND_ADDR=/d" -e "/^PERRY_CA_HOST_PORT=/d" -e "/^PERRY_EXECUTOR_CA_URL=/d" \
        "$ENVF.local" > "$ENVF.tmp"
    # Executors download the CA from the plain HTTP port. The enrollment commands use this URL.
    # The port listens on the bind address. With 0.0.0.0 it also listens on the LAN address.
    local ca_host="$bind"
    [ "$ca_host" != "0.0.0.0" ] || ca_host="$ip"
    printf 'PERRY_BIND_ADDR=%s\nPERRY_CA_HOST_PORT=%s\nPERRY_EXECUTOR_CA_URL=http://%s:%s/perry-ca.crt\n' \
        "$bind" "$ca_port" "$ca_host" "$ca_port" >> "$ENVF.tmp"
    cat "$ENVF.tmp" > "$ENVF"
    rm -f "$ENVF.tmp"
    printf 'mode=on\nip=%s\ndomain=%s\nbind=%s\nca_port=%s\nport=%s\n' \
        "$ip" "$domain" "$bind" "$ca_port" "$port" > "$STATE"

    log "start the stack (this can take a minute)"
    apply "$bind" || die "the start failed."
    ROLLBACK_DIR=""
    rm -rf "$prev"

    log "check the HTTPS site and the CA download"
    local ok=1 target="$bind"
    [ "$bind" != "0.0.0.0" ] || target="$ip"
    # The site answers 401 without a session. Any HTTP answer proves that TLS and routing work.
    curl -sS -o /dev/null --max-time 15 --cacert "$GEN/tls/ca.crt" \
        --resolve "$domain:$port:$target" "$MAIN_URL/" || ok=0
    curl -fsS -o /dev/null --max-time 15 "http://$target:$ca_port/perry-ca.crt" || ok=0
    [ "$ok" = 1 ] || log "warning: a check failed. Run: deploy/lan.sh status"

    print_info "$domain" "$port" "$ip" "$ca_port" "$bind"
}

print_info() { # domain port ip ca_port bind
    urls "$1" "$2"
    local fp
    fp="$(openssl x509 -in "$GEN/tls/ca.crt" -noout -fingerprint -sha256 | sed 's/^.*=//')"
    cat <<INFO

LAN mode is on.
  Open on the phone:   $MAIN_URL
  CA certificate:      http://$3:$4/perry-ca.crt
  CA SHA-256:          $fp
  Ports are open on:   $5 (HTTPS $2, HTTP $4)
Install the CA certificate on the phone and compare the fingerprint. Then sign in.
Use "deploy/lan.sh off" when you finish. See deploy/README.md, "Test on a phone".
INFO
}

cmd_off() {
    need_generated
    if [ ! -f "$ENVF.local" ] || [ ! -f "$TOML.local" ]; then
        log "LAN mode is not on. Nothing to do."
        return 0
    fi
    cp -p "$ENVF.local" "$ENVF"
    cp -p "$TOML.local" "$TOML"
    strip_auth_block
    log "start the stack with the local settings"
    local bind
    bind="$(env_get "$ENVF" PERRY_BIND_ADDR)"
    if ! apply "${bind:-127.0.0.1}"; then
        log "WARNING: the start failed. The LAN ports can still be open."
        die "LAN mode state is kept. Fix the problem and run deploy/lan.sh off again, or run docker compose down."
    fi
    rm -f "$STATE" "$ENVF.local" "$TOML.local"
    log "LAN mode is off. The ports listen on loopback only."
    local host port
    host="$(env_get "$ENVF" PERRY_HOST)"
    port="$(env_get "$ENVF" PERRY_HTTPS_PORT)"
    urls "$host" "$port"
    log "open $MAIN_URL"
}

cmd_status() {
    need_generated
    if [ -f "$STATE" ]; then
        local ip domain port ca_port bind
        ip="$(env_get "$STATE" ip)"; domain="$(env_get "$STATE" domain)"
        port="$(env_get "$STATE" port)"; ca_port="$(env_get "$STATE" ca_port)"
        bind="$(env_get "$STATE" bind)"
        echo "LAN mode: on"
        urls "$domain" "$port"
        echo "  URL:        $MAIN_URL"
        echo "  CA file:    http://$ip:$ca_port/perry-ca.crt"
        echo "  Bind:       $bind"
    else
        echo "LAN mode: off"
        urls "$(env_get "$ENVF" PERRY_HOST)" "$(env_get "$ENVF" PERRY_HTTPS_PORT)"
        echo "  URL:        $MAIN_URL"
    fi
    echo "Published ports:"
    compose ps --format '  {{.Service}}: {{.Ports}}' 2>/dev/null || echo "  (the stack is not running)"
}

case "${1:-}" in
    on) cmd_on ;;
    off) cmd_off ;;
    status) cmd_status ;;
    *) usage ;;
esac
