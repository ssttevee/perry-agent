# syntax=docker/dockerfile:1.7
# Perry server image (design sections 4 and 8).
# Build from the repository root:
#   docker build -f docker/server/Dockerfile -t perry-server:dev .

ARG RUST_VERSION=1.100.0
ARG DEBIAN_VERSION=bookworm
# The suffix of the BuildKit cache ids of the target directories. Use one value for each
# branch, so that two branches do not share a stale target cache.
ARG CACHE_SUFFIX=main

# ---- Build stage: build the perry-server binary ----
FROM rust:${RUST_VERSION}-${DEBIAN_VERSION} AS build
ARG RUST_VERSION
ARG CACHE_SUFFIX
ARG TARGETARCH
# The build id. `.git` is not in the build context, so the caller gives it. Without it,
# the binary reports `<version>+unknown`. See build/build_id.rs.
ARG PERRY_BUILD_ID=
ENV PERRY_BUILD_ID=${PERRY_BUILD_ID}
# Use the toolchain of the base image. This stops rustup from reading
# rust-toolchain.toml and from downloading the wasm32 target.
ENV RUSTUP_TOOLCHAIN=${RUST_VERSION}
WORKDIR /src
COPY . .
RUN --mount=type=cache,id=perry-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=perry-cargo-git,target=/usr/local/cargo/git \
    --mount=type=cache,id=perry-server-target-${CACHE_SUFFIX}-${TARGETARCH},target=/src/target \
    cargo build --locked --release -p perry-server \
    && install -D target/release/perry-server /out/perry-server

# ---- Web stage: build the web app (ui/web, wasm32 and gpui_web) ----
# The UI workspace has its own lock file and toolchain. The script ui/web/build-web.sh
# installs wasm-bindgen-cli and wasm-opt into ui/web/.tools, so no tool is global. Zig 0.17
# builds libghostty-vt for the terminal (WI-040).
# The output is wasm, the same for each platform. So the stage runs on the platform of the build
# machine: Zig does not run under the x86_64 emulation (Rosetta) of an arm64 Mac.
FROM --platform=$BUILDPLATFORM rust:${RUST_VERSION}-${DEBIAN_VERSION} AS web
ARG RUST_VERSION
ARG CACHE_SUFFIX
ARG BUILDARCH
ENV RUSTUP_TOOLCHAIN=${RUST_VERSION}
RUN rustup target add wasm32-unknown-unknown --toolchain ${RUST_VERSION}
# Zig 0.17: libghostty-vt (the terminal of ui/terminal) builds with Zig. The build checks the
# SHA-256 sum of the archive. The sums are from https://ziglang.org/download/index.json.
ARG ZIG_VERSION=0.17.0
ARG ZIG_SHA256_AMD64=1cbe9df9f27e6b78d14ccbca43b6703a404ef79ef1c463de901d7f088d4e2026
ARG ZIG_SHA256_ARM64=9e8d11661d4ae3bd57702a3832781e23ad151dde5798e16a5ccd503f65234ff8
RUN set -eux; \
    apt-get update && apt-get install -y --no-install-recommends xz-utils \
    && rm -rf /var/lib/apt/lists/*; \
    case "${BUILDARCH:-$(dpkg --print-architecture)}" in \
      amd64) zig_arch=x86_64; zig_sha=${ZIG_SHA256_AMD64} ;; \
      arm64) zig_arch=aarch64; zig_sha=${ZIG_SHA256_ARM64} ;; \
      *) echo "unsupported architecture" >&2; exit 1 ;; \
    esac; \
    curl -fsSL -o /tmp/zig.tar.xz "https://ziglang.org/download/${ZIG_VERSION}/zig-${zig_arch}-linux-${ZIG_VERSION}.tar.xz"; \
    echo "${zig_sha}  /tmp/zig.tar.xz" | sha256sum -c -; \
    mkdir -p /opt/zig && tar -xJf /tmp/zig.tar.xz -C /opt/zig --strip-components=1; \
    rm /tmp/zig.tar.xz; \
    ln -s /opt/zig/zig /usr/local/bin/zig; \
    zig version
WORKDIR /src
COPY . .
RUN --mount=type=cache,id=perry-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=perry-cargo-git,target=/usr/local/cargo/git \
    --mount=type=cache,id=perry-ui-target-${CACHE_SUFFIX}-${BUILDARCH},target=/src/ui/target \
    --mount=type=cache,id=perry-ui-tools-${CACHE_SUFFIX}-${BUILDARCH},target=/src/ui/web/.tools \
    ui/web/build-web.sh release \
    && mkdir -p /out && cp -r ui/web/dist /out/web

# ---- Runtime stage ----
# The server trusts the system roots (the ca-certificates package) and the file of
# `auth.ca_file`, if you set it.
FROM debian:${DEBIAN_VERSION}-slim AS runtime
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl tini \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/perry-server /usr/local/bin/perry-server
# The web app. The server serves it by default. Set `PERRY_WEB_DIR=` (empty) to run the
# server headless, without the web client (design-v7 section 2).
COPY --from=web /out/web /usr/share/perry/web
ENV PERRY_WEB_DIR=/usr/share/perry/web
# Without a config file, the data directory is /data. The server keeps perry.db and the
# secrets key (secrets.key) there. The image does not set PERRY_DATA_DIR, because a variable
# would replace the data_dir of a mounted config file.

# OCI labels. These build arguments change on each build, so keep them at the end of the
# runtime stage. A change then does not invalidate the layers above.
ARG VERSION=dev
ARG REVISION=unknown
ARG CREATED=unknown
LABEL org.opencontainers.image.title="perry-server" \
      org.opencontainers.image.description="The Perry server: the API, the web client, the sign-in and the database." \
      org.opencontainers.image.source="https://github.com/ssttevee/perry-agent" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}" \
      org.opencontainers.image.created="${CREATED}"

# The data directory comes from a volume. The server needs the Docker socket to manage the
# workspace containers. The config file is optional: the server reads
# /etc/perry/perry-server.toml when it exists (the Compose stack mounts it). Without that
# file, it reads the PERRY_* environment variables (docs/install-manual.md).
VOLUME ["/data"]
EXPOSE 8080
HEALTHCHECK --interval=5s --timeout=3s --start-period=10s --retries=12 \
    CMD curl -fsS http://127.0.0.1:8080/api/v1/version >/dev/null || exit 1
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/perry-server"]
