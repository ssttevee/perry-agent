# syntax=docker/dockerfile:1.7
# Perry server image (design sections 4 and 8).
# Build from the repository root:
#   docker build -f docker/server/Dockerfile -t perry-server:dev .

ARG RUST_VERSION=1.100.0
ARG DEBIAN_VERSION=bookworm

# ---- Build stage: build the perry-server binary ----
FROM rust:${RUST_VERSION}-${DEBIAN_VERSION} AS build
ARG RUST_VERSION
# SERVER_NATIVE_ROOTS=1 makes the server trust the CA files of the system
# (and SSL_CERT_FILE). Use it when Authelia has a certificate from a private CA.
# The crate uses the webpki roots only. See the follow-ups of WI-020.
# This switch edits the Cargo.toml inside the build stage and drops --locked.
# It does not change the repository.
ARG SERVER_NATIVE_ROOTS=0
# Use the toolchain of the base image. This stops rustup from reading
# rust-toolchain.toml and from downloading the wasm32 target.
ENV RUSTUP_TOOLCHAIN=${RUST_VERSION}
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    set -eu; \
    if [ "${SERVER_NATIVE_ROOTS}" = "1" ]; then \
        sed -i 's/"rustls-tls"/"rustls-tls-native-roots"/' crates/perry-server/Cargo.toml; \
        grep -q 'rustls-tls-native-roots' crates/perry-server/Cargo.toml; \
        locked=""; \
    else \
        locked="--locked"; \
    fi; \
    cargo build ${locked} --release -p perry-server \
    && install -D target/release/perry-server /out/perry-server

# ---- Runtime stage ----
FROM debian:${DEBIAN_VERSION}-slim AS runtime
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl tini \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/perry-server /usr/local/bin/perry-server

# The config file, the secrets key and the data directory come from the
# deployment. The server needs the Docker socket to manage runner containers.
VOLUME ["/data"]
EXPOSE 8080
HEALTHCHECK --interval=5s --timeout=3s --start-period=10s --retries=12 \
    CMD curl -fsS http://127.0.0.1:8080/api/v1/version >/dev/null || exit 1
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/perry-server"]
CMD ["--config", "/etc/perry/perry-server.toml"]
